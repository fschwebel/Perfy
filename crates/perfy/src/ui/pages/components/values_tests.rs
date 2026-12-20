//! Item 515: Components reads its key values from the tiles of Now's kept strip (`now::KeptStrip`), once per pass: a
//! pass without new data builds no tile, a second of data builds them again, and every values line is the one that
//! tiles built afresh from the live model give, also while Now is paused and draws the values held at the click.
//!
//! The tests count the builds of the tiles (`now::tile_builds`) as a release build makes them: the fresh strip that
//! debug builds, so every test, compute at each use of the kept one to compare them (`ui::kept`) is left out.

use super::*;
use crate::ui::app::{App, AppConfig, Page};
use crate::ui::pages::components::{SECTIONS, values_name};
use crate::ui::pages::now::{self, Strip};
use crate::ui::source::Event;
use eframe::egui;
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use perfy_model::frame::GroupFrame;
use perfy_model::time::{ManualClock, Timestamp};
use perfy_replay::trace::Trace;
use std::sync::Arc;

const TRACE: &[u8] =
    include_bytes!("../../../../../../tests/fixtures/traces/e2e-native-20261004.ptrace");

const SECOND: i64 = 1_000_000;

/// The rows whose key values are read from a tile.
const TILE_ROWS: [&str; 6] = ["CPU", "GPU", "Memory", "Frame timing", "Storage", "Network"];

/// The committed trace with the vendor-source fixture overlaid and the placeholder game in the foreground, so that
/// every row of a tile has values.
fn trace() -> Trace {
    let base = Trace::read(TRACE).expect("the trace reads");
    let merged = crate::ui::fixture::overlay(base).expect("the fixture overlays the trace");
    crate::ui::fixture::with_foreground(merged, Timestamp::from_micros(0))
}

/// The window on Components over [`trace`], its clock at the trace's end, and the frames of the trace's last minute,
/// which [`Window::second`] replays as the seconds after it.
struct Window {
    h: Harness<'static, App>,
    clock: Arc<ManualClock>,
    cycle: Vec<GroupFrame>,
    /// The trace's last tick, µs.
    end: i64,
    /// Seconds replayed after the trace's end.
    played: i64,
}

impl Window {
    fn new() -> Window {
        let trace = trace();
        let end = trace.frames.last().expect("frames").tick.micros();
        let cycle: Vec<GroupFrame> = trace
            .frames
            .iter()
            .filter(|f| f.tick.micros() > end - 60 * SECOND)
            .cloned()
            .collect();
        let clock = Arc::new(ManualClock::new(Timestamp::from_micros(end)));
        let mut app = App::new(AppConfig {
            feed: Box::new(crate::ui::source::session::InlineFeed::new(
                crate::ui::source::trace::TraceSource::new(trace),
            )),
            clock: clock.clone(),
            zone: crate::ui::tz::TimeZone::by_windows_name("W. Europe Standard Time"),
            prefs_store: None,
            prefs: crate::ui::prefs::Prefs::default(),
            local: Box::new(crate::ui::local::FixedLocal::default()),
            endpoint: None,
            reconnector: None,
        });
        app.page = Page::Components;
        // Tall enough for every row, so that each values line is in the accessibility tree.
        let mut h = Harness::builder()
            .with_size(egui::vec2(1280.0, 2000.0))
            .with_pixels_per_point(1.0)
            .build_ui_state(|ui, app: &mut App| app.ui(ui), app);
        h.run();
        Window {
            h,
            clock,
            cycle,
            end,
            played: 0,
        }
    }

    /// Applies the frames of one more second, as the collector sends them, and moves the clock to their end.
    fn second(&mut self) {
        let lo = self.end - 60 * SECOND + (self.played % 60) * SECOND;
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
        let model = &mut self.h.state_mut().model;
        for f in frames {
            model.apply(Event::Frame(f));
        }
        self.played += 1;
        self.clock.advance_micros(SECOND);
    }

    /// The strip Now's kept strip holds now.
    fn kept(&self) -> Arc<Strip> {
        self.h
            .state()
            .now_strip
            .kept()
            .expect("the page keeps Now's strip")
    }

    /// The text of each values line drawn, by row.
    fn shown(&self) -> Vec<(&'static str, String)> {
        SECTIONS
            .iter()
            .filter_map(|s| {
                let name = values_name(s.title);
                let node = self
                    .h
                    .query_by_role_and_label(egui::accesskit::Role::Unknown, &name)?;
                Some((s.title, node.value().unwrap_or_default()))
            })
            .collect()
    }

    /// Asserts that every values line drawn is the one that tiles built afresh from the live model give, and that
    /// each row of a tile has one; returns the lines.
    fn assert_as_fresh(&self) -> Vec<(&'static str, String)> {
        let app = self.h.state();
        let fresh = now::tiles(&app.model, &app.profile);
        let shown = self.shown();
        for (title, text) in &shown {
            let want = key_values(&app.model, &app.profile, title, &fresh).expect("a live row");
            assert_eq!(*text, joined(&want), "{title}");
        }
        for title in TILE_ROWS {
            let has = shown
                .iter()
                .any(|(t, text)| *t == title && !text.is_empty());
            assert!(has, "{title} has no values line: {shown:?}");
        }
        shown
    }
}

/// A pass without new data (the pointer, a tooltip, a second repaint) builds no tile: the rows read the tiles kept by
/// the pass before and show what tiles built afresh show. Before item 515 each row with live values built the six
/// tiles at each pass (eight rows here, so 160 builds in these 20 passes).
#[test]
fn a_pass_without_new_data_builds_no_tile() {
    let mut w = Window::new();
    w.assert_as_fresh();
    let built = now::tile_builds(|| w.h.run_steps(20));
    assert_eq!(built, 0, "tiles built in 20 passes without new data");
    w.assert_as_fresh();
}

/// A second of data builds the tiles again, once for all the rows, and the rows show its values; the passes after it
/// build none.
#[test]
fn a_second_of_data_builds_the_tiles_again() {
    let mut w = Window::new();
    let before = w.assert_as_fresh();
    w.second();
    let built = now::tile_builds(|| w.h.run_steps(1));
    assert_eq!(built, 1, "tiles built in the pass of the new second");
    let after = w.assert_as_fresh();
    assert_ne!(before, after, "the values of the new second");
    let again = now::tile_builds(|| w.h.run_steps(10));
    assert_eq!(again, 0, "tiles built in the 10 passes after it");
}

/// While Now is paused, Now draws the tiles of the model it holds and Components those of the live model: each page
/// builds the strip of its own model in its first pass, and Components shows the live values.
#[test]
fn while_now_is_paused_components_shows_the_live_values() {
    let mut w = Window::new();
    w.h.state_mut().page = Page::Now;
    w.h.run();
    w.h.get_by_label("Pause").click();
    w.h.run();
    assert!(w.h.state().now_pause.is_some(), "Now is paused");
    for _ in 0..3 {
        w.second();
    }
    w.h.run_steps(1);
    let held = w.kept();
    w.h.state_mut().page = Page::Components;
    w.h.run_steps(1);
    let live = w.kept();
    assert!(
        !Arc::ptr_eq(&held, &live),
        "Components built the live tiles"
    );
    let shown = w.assert_as_fresh();
    // What the rows would show from the held tiles: other values, so that the check above tells the two apart.
    let app = w.h.state();
    let from_held: Vec<(&str, String)> = shown
        .iter()
        .map(|(title, _)| {
            let values = key_values(&app.model, &app.profile, title, &held.tiles);
            (*title, joined(&values.expect("a live row")))
        })
        .collect();
    assert_ne!(shown, from_held, "the held values are not the live ones");
    w.h.state_mut().page = Page::Now;
    w.h.run_steps(1);
    let again = w.kept();
    assert!(
        !Arc::ptr_eq(&again, &live) && *again == *held,
        "Now draws the held tiles again"
    );
}
