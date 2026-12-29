//! Behaviour tests of the History chart (Phase 1 track H2) through AccessKit, in dark and light themes: the legend
//! (UIR-03), zoom, pan, selection and back on the time axis (UIR-15), the cursor read-out (UIR-14) and the CPU chart
//! with its heat strip (UIR-13). Pointer input is injected; the plot's bounds are read from egui_plot's memory.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use common::*;
use eframe::egui;
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};
use perfy::ui::app::App;
use perfy::ui::pages::history::{
    FIT_PX, GAPS_NAME, OVERVIEW_HEIGHT, OVERVIEW_INSET, OVERVIEW_NAME, OVERVIEW_REFRESH_S, plot_id,
};
use perfy::ui::source::Command;
use perfy::ui::source::session::{Feed, InlineFeed};
use perfy::ui::source::trace::TraceSource;
use perfy_model::time::Timestamp;
use perfy_wire::ui::SeriesQuery;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

/// UIR-03 (UIF-04, BC-165): the plot draws no legend of its own. Its entries were checkboxes named after the
/// series, and an entry merged a series' band and line (one name) and lost its colour; the legend table under the
/// chart is the only legend.
#[test]
fn the_plot_has_no_legend_of_its_own_in_both_themes() {
    for look in [DARK, LIGHT] {
        let mut h = source_harness(fixture_source(), look);
        open(&mut h, "Measurements");
        h.run();
        let names: Vec<String> = h
            .state()
            .model
            .series
            .values()
            .map(|s| {
                format!(
                    "{} {}",
                    s.entity_label,
                    perfy::ui::pages::history::in_sentence(&s.metric_label)
                )
            })
            .collect();
        let entries = h
            .query_all_by_role(egui::accesskit::Role::CheckBox)
            .filter(|n| {
                n.accesskit_node()
                    .label()
                    .is_some_and(|l| names.contains(&l))
            })
            .count();
        assert_eq!(entries, 0, "in-plot legend entries");
        // The legend table names the CPU load series instead.
        assert!(h.query_by_label("Show CPU package 0: Load").is_some());
    }
}

/// The transform of History chart `index`'s plot, from egui_plot's memory.
fn transform(h: &Harness<'static, App>, index: usize) -> egui_plot::PlotTransform {
    egui_plot::PlotMemory::load(&h.ctx, plot_id(index))
        .unwrap_or_else(|| panic!("chart {index} has no plot memory"))
        .transform()
}

/// The value bounds of History chart `index`.
fn y_bounds(h: &Harness<'static, App>, index: usize) -> (f64, f64) {
    let b = *transform(h, index).bounds();
    (b.min()[1], b.max()[1])
}

/// The time bounds of History chart `index`.
fn x_bounds(h: &Harness<'static, App>, index: usize) -> (f64, f64) {
    let b = *transform(h, index).bounds();
    (b.min()[0], b.max()[0])
}

/// The timestamp of a screen position on chart `index`, as the chart converts it.
fn time_at(h: &Harness<'static, App>, index: usize, pos: egui::Pos2) -> Timestamp {
    let x = transform(h, index).value_from_position(pos).x;
    Timestamp::from_micros((x * 1e6).round() as i64)
}

/// UIR-16: the temperature chart is bounded out to multiples of 5 °C around its data, in both themes.
#[test]
fn the_temperature_chart_is_bounded_on_multiples_of_5_degrees_in_both_themes() {
    for look in [DARK, LIGHT] {
        let mut h = source_harness(fixture_source(), look);
        open(&mut h, "Measurements");
        h.run();
        // The default charts: CPU load first, CPU temperatures second.
        assert!(has_value(
            &h,
            "Measurements CPU package 0: Tctl, Ryzen Master SDK max"
        ));
        let index = 1;
        let (lo, hi) = y_bounds(&h, index);
        assert_eq!((lo % 5.0, hi % 5.0), (0.0, 0.0), "{lo} to {hi}");
        // The fixture's temperatures lie between 50 and 80 °C, so the lower bound stays within 5 °C of them; the
        // HTC limit, a dashed line at 95 °C (UIR-22), lies under the upper bound, not on the frame (BC-261).
        assert!((45.0..=60.0).contains(&lo) && hi == 100.0, "{lo} to {hi}");
    }
}

/// The index of the History chart titled `title`: the plot whose frame lies in the chart's node.
fn chart_index(h: &Harness<'static, App>, title: &str) -> usize {
    let node = h
        .get_by_label(&format!("Measurements {title} chart"))
        .rect();
    (0..16)
        .find(|i| {
            egui_plot::PlotMemory::load(&h.ctx, plot_id(*i))
                .is_some_and(|m| node.contains(m.transform().frame().center()))
        })
        .unwrap_or_else(|| panic!("no plot for {title}"))
}

/// LA-02: a chart none of whose series has a sample in the range counts one gap over the whole range and has a
/// 0-based axis; it showed "-250 fps" to "250 fps" and the page's gap of a few seconds, as if it held data. In both
/// themes.
#[test]
fn a_chart_without_samples_is_one_gap_over_the_range_on_a_0_based_axis() {
    let mut trace = fixture_trace();
    let ids: Vec<_> = trace
        .header
        .series
        .iter()
        .filter(|s| s.desc.key.source.as_str() == "presentmon")
        .map(|s| s.id)
        .collect();
    for f in &mut trace.frames {
        f.samples.retain(|(id, _)| !ids.contains(id));
    }
    for look in [DARK, LIGHT] {
        let mut h = source_harness(TraceSource::new(trace.clone()), look);
        open(&mut h, "Measurements");
        h.run();
        let gaps = value_of(&h, "Measurements Frame rate: gaps");
        let page = value_of(&h, GAPS_NAME);
        assert!(gaps.starts_with("Gaps in range: 1 no data ("), "{gaps}");
        assert_ne!(gaps, page);
        let (lo, hi) = y_bounds(&h, chart_index(&h, "Frame rate"));
        // 0 to 1 within egui_plot's 5 % margin; it was symmetric around 0.
        assert!(
            (-0.1..=0.0).contains(&lo) && (1.0..=1.1).contains(&hi),
            "{lo} to {hi}"
        );
    }
}

/// A feed over a trace that records the History queries it forwards: every `QuerySeries` (the navigator asks
/// `QuerySeriesMeans` since item 295, so these are the charts' and the picker's).
struct RecordingFeed {
    inner: InlineFeed<TraceSource>,
    queries: Queries,
}

type Queries = Arc<Mutex<Vec<SeriesQuery>>>;

impl Feed for RecordingFeed {
    fn send(&mut self, command: Command) {
        if let Command::Query { query, .. } = &command {
            self.queries.lock().expect("lock").push(query.clone());
        }
        self.inner.send(command);
    }

    fn poll(&mut self) -> Vec<perfy::ui::source::Event> {
        self.inner.poll()
    }
}

/// History over `source` with its first chart alone (the other default charts and the lanes item removed), and the
/// queries sent.
fn first_chart_alone(source: TraceSource, look: Look) -> (Harness<'static, App>, Queries) {
    let queries: Queries = Arc::default();
    let feed = RecordingFeed {
        inner: InlineFeed::new(source),
        queries: Arc::clone(&queries),
    };
    let mut h = harness(app(Box::new(feed), look, None, None));
    h.run();
    open(&mut h, "Measurements");
    h.run();
    // Through AccessKit: a pointer left on a button that the page then moves could rest on a plot and set a cursor.
    while h.query_by_label("Remove chart 2").is_some() {
        h.get_by_label("Remove chart 2").click_accesskit();
        h.run();
    }
    // Item 298: the Overview starts with the Bottlenecks lanes, an item of the list that is no chart.
    if h.query_by_label("Remove lanes").is_some() {
        h.get_by_label("Remove lanes").click_accesskit();
        h.run();
    }
    assert!(h.query_by_label("Remove chart 1").is_some());
    (h, queries)
}

/// A primary drag on the page from `a` to `b`.
fn drag(h: &mut Harness<'static, App>, a: egui::Pos2, b: egui::Pos2) {
    let button = |pos, pressed| egui::Event::PointerButton {
        pos,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: egui::Modifiers::NONE,
    };
    h.event(egui::Event::PointerMoved(a));
    h.event(button(a, true));
    h.event(egui::Event::PointerMoved(a + (b - a) / 4.0));
    h.event(egui::Event::PointerMoved(a + (b - a) / 2.0));
    h.event(egui::Event::PointerMoved(b));
    h.event(button(b, false));
    h.run_steps(4);
}

/// A double-click at `p`, then 0.75 s without clicks (egui counts clicks within 0.6 s of a double-click as a triple
/// click).
fn double_click(h: &mut Harness<'static, App>, p: egui::Pos2) {
    h.event(egui::Event::PointerMoved(p));
    for _ in 0..2 {
        for pressed in [true, false] {
            h.event(egui::Event::PointerButton {
                pos: p,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: egui::Modifiers::NONE,
            });
        }
    }
    h.run_steps(45);
}

/// The middle of chart 0's plot area.
fn plot_centre(h: &Harness<'static, App>) -> egui::Pos2 {
    transform(h, 0).frame().center()
}

/// A wheel step of `lines` lines with `modifiers` held.
fn wheel(h: &mut Harness<'static, App>, lines: f32, modifiers: egui::Modifiers) {
    h.event_modifiers(
        egui::Event::MouseWheel {
            unit: egui::MouseWheelUnit::Line,
            delta: egui::vec2(0.0, lines),
            phase: egui::TouchPhase::Move,
            source: egui::MouseWheelSource::Unknown,
            modifiers,
        },
        modifiers,
    );
}

/// UIR-15: Ctrl + wheel zooms the time axis around the pointer, leaves a ratio chart at 0-100 % and sends exactly
/// one query once the wheel settles, at the same width as before (the plot width), in both themes.
#[test]
fn ctrl_wheel_zooms_time_only_and_queries_once_in_both_themes() {
    for look in [DARK, LIGHT] {
        let (mut h, queries) = first_chart_alone(trace_source(), look);
        let before = queries.lock().expect("lock").len();
        let (x0, x1) = x_bounds(&h, 0);
        assert_eq!(y_bounds(&h, 0), (0.0, 100.0));
        let frame_width = transform(&h, 0).frame().width();
        h.event(egui::Event::PointerMoved(plot_centre(&h)));
        wheel(&mut h, 2.0, egui::Modifiers::CTRL);
        h.run_steps(60);
        let all = queries.lock().expect("lock").clone();
        let sent: Vec<SeriesQuery> = all[before..].to_vec();
        assert_eq!(sent.len(), 1, "{sent:?}");
        // The chart's previous query: the one of its range.
        let off = |q: &SeriesQuery| {
            (q.from.micros() as f64 / 1e6 - x0).abs() + (q.to.micros() as f64 / 1e6 - x1).abs()
        };
        let px = all[..before]
            .iter()
            .filter(|q| q.ids == sent[0].ids)
            .min_by(|a, b| off(a).total_cmp(&off(b)))
            .expect("the chart's earlier query")
            .px;
        assert_eq!(sent[0].px, px);
        assert!(f32::from(px) >= frame_width, "{px} for {frame_width}");
        let (z0, z1) = x_bounds(&h, 0);
        assert!(z0 > x0 && z1 < x1, "{x0}..{x1} -> {z0}..{z1}");
        let (q0, q1) = (
            sent[0].from.micros() as f64 / 1e6,
            sent[0].to.micros() as f64 / 1e6,
        );
        assert!(
            (q0 - z0).abs() < 1e-3 && (q1 - z1).abs() < 1e-3,
            "{q0}..{q1}"
        );
        assert_eq!(y_bounds(&h, 0), (0.0, 100.0));
        assert!(!value_of(&h, "Measurements range").contains("updating"));
    }
}

/// UIR-15: a primary drag selects a span, which becomes the range line; Shift + wheel pans it without changing its
/// length; double-clicks go back through the previous ranges to the preset, in both themes.
#[test]
fn drag_selects_a_range_and_double_click_goes_back_in_both_themes() {
    for look in [DARK, LIGHT] {
        let (mut h, _) = first_chart_alone(trace_source(), look);
        let preset = value_of(&h, "Measurements range");
        let frame = *transform(&h, 0).frame();
        let a = egui::pos2(frame.left() + frame.width() * 0.25, frame.center().y);
        let b = egui::pos2(frame.left() + frame.width() * 0.75, frame.center().y);
        let (from, to) = (time_at(&h, 0, a), time_at(&h, 0, b));
        drag(&mut h, a, b);
        let p = profile(look);
        let selected = format!("{} to {} (", p.date_time(from), p.time(to));
        let range = value_of(&h, "Measurements range");
        assert!(range.starts_with(&selected), "{range}");
        let (s0, s1) = x_bounds(&h, 0);
        assert!((s0 - from.micros() as f64 / 1e6).abs() < 1e-3, "{s0}");
        assert!((s1 - to.micros() as f64 / 1e6).abs() < 1e-3, "{s1}");
        // Shift + wheel: the same length, later or earlier.
        h.event(egui::Event::PointerMoved(plot_centre(&h)));
        wheel(&mut h, -2.0, egui::Modifiers::SHIFT);
        h.run_steps(60);
        let (p0, p1) = x_bounds(&h, 0);
        assert!((p0 - s0).abs() > 1.0, "panned: {s0} -> {p0}");
        assert!(((p1 - p0) - (s1 - s0)).abs() < 1e-3, "same length");
        // Double-clicks: back to the selection, then to the preset.
        let c = plot_centre(&h);
        double_click(&mut h, c);
        let range = value_of(&h, "Measurements range");
        assert!(range.starts_with(&selected), "{range}");
        let c = plot_centre(&h);
        double_click(&mut h, c);
        assert_eq!(value_of(&h, "Measurements range"), preset);
    }
}

/// The plot x (seconds since 1970) of a timestamp.
fn x_of(t: Timestamp) -> f64 {
    t.micros() as f64 / 1e6
}

/// UIR-14: with the pointer over a column that holds one sample of the package load, the legend table's "at
/// cursor" cell reads that sample and the chart's node gives the cursor time; once the pointer leaves the plot,
/// the cursor is cleared, in both themes.
#[test]
fn the_cursor_reads_the_sample_under_the_pointer_in_both_themes() {
    let trace = trace();
    let busy = trace
        .header
        .series
        .iter()
        .find(|s| s.desc.key.metric.as_str() == "cpu.busy")
        .expect("cpu.busy")
        .id;
    let samples: Vec<(Timestamp, f64)> = trace
        .frames
        .iter()
        .filter_map(|f| {
            f.samples
                .iter()
                .find(|(id, _)| *id == busy)
                .and_then(|(_, s)| s.value.map(|v| (f.tick, v)))
        })
        .collect();
    let (tick, value) = samples[samples.len() / 2];
    for look in [DARK, LIGHT] {
        let (mut h, queries) = first_chart_alone(trace_source(), look);
        assert_eq!(
            value_of(&h, "Measurements CPU package 0: Load at cursor"),
            "\u{2013}"
        );
        let q = queries
            .lock()
            .expect("lock")
            .last()
            .expect("a query")
            .clone();
        // The middle of the column that holds the sample, as the answer splits the range.
        let span = i128::from(q.to.micros_since(q.from));
        let px = i128::from(q.px);
        let col = i128::from(tick.micros_since(q.from)) * px / span;
        let middle =
            q.from.micros() + i64::try_from((2 * col + 1) * span / (2 * px)).expect("fits");
        let t = transform(&h, 0);
        let p = t.position_from_point(&egui_plot::PlotPoint::new(middle as f64 / 1e6, 50.0));
        h.event(egui::Event::PointerMoved(p));
        h.run_steps(2);
        let shown = profile(look).quantity(
            perfy_model::units::Unit::Ratio,
            "cpu.busy",
            f64::from(value as f32),
        );
        assert_eq!(
            value_of(&h, "Measurements CPU package 0: Load at cursor"),
            shown
        );
        // One line: no tooltip of the highest values.
        assert!(!has_value(&h, "Measurements cursor top 1"));
        let cursor = time_at(&h, 0, p);
        assert!((x_of(cursor) - middle as f64 / 1e6).abs() < 0.01);
        let chart = h.get_by_label("Measurements CPU load chart");
        assert_eq!(
            chart.value().as_deref(),
            Some(format!("cursor {}", profile(look).time(cursor)).as_str())
        );
        h.event(egui::Event::PointerGone);
        h.run_steps(2);
        // LD-11: the cursor stays on the second the pointer left, its value and the chart's named cursor with
        // it; before, the "at cursor" value fell back to a dash and the chart named no cursor.
        assert_eq!(
            value_of(&h, "Measurements CPU package 0: Load at cursor"),
            shown
        );
        assert_eq!(
            h.get_by_label("Measurements CPU load chart")
                .value()
                .as_deref(),
            Some(format!("cursor {}", profile(look).time(cursor)).as_str())
        );
    }
}

/// A CPU of 2 CCDs of 8 cores with 2 SMT siblings each (CPU 2k and 2k + 1 on core k), over the last 100 s of the
/// committed trace: logical processor n at a constant 1 + 3n % Load, the CCDs and the package at their means, and
/// the busiest thread at 62 %.
fn cpu_source() -> TraceSource {
    use perfy_model::identity::EntityKey;
    use perfy_model::metrics::desc;
    use perfy_replay::scenario::{ScenarioBuilder, Signal};
    let end = trace().frames.last().expect("frames").tick;
    let start = Timestamp::from_micros((end.micros() / 1_000_000 - 100) * 1_000_000);
    let group = perfy_model::frame::GroupId(7);
    let mut b = ScenarioBuilder::new(
        "ui_cpu_chart",
        "test topology of 32 logical processors",
        start,
        100,
    )
    .expect("scenario");
    b.group(group, 1_000_000).expect("group");
    let load = |lp: u16| 0.01 + 0.03 * f64::from(lp);
    let mut add = |entity: EntityKey, v: f64| {
        b.series(
            group,
            desc("cpu.busy", entity, "pdh-cpu").expect("catalogued"),
            Signal::constant(v),
        )
        .expect("series");
    };
    for lp in 0..32u16 {
        let core = lp / 2;
        add(EntityKey::cpu_logical(0, core / 8, core, lp), load(lp));
    }
    for ccd in 0..2u16 {
        add(
            EntityKey::cpu_ccd(0, ccd),
            (16 * ccd..16 * ccd + 16).map(load).sum::<f64>() / 16.0,
        );
    }
    add(
        EntityKey::cpu_package(0),
        (0..32).map(load).sum::<f64>() / 32.0,
    );
    b.series(
        group,
        desc("cpu.thread.max_busy", EntityKey::system(), "nt-proc").expect("catalogued"),
        Signal::constant(0.62),
    )
    .expect("series");
    TraceSource::new(b.build().expect("trace"))
}

/// The legend rows of the page (its "Show ..." checkboxes), in order.
fn legend_rows(h: &Harness<'static, App>) -> Vec<String> {
    h.query_all_by_role(egui::accesskit::Role::CheckBox)
        .filter_map(|n| n.accesskit_node().label())
        .filter(|l| l.starts_with("Show "))
        .collect()
}

/// UIR-13: the default CPU chart draws the package, the two CCDs, the busiest thread and the band across logical
/// processors, five legend rows (at most six); the band reads the logical processors' range, in both themes.
#[test]
fn the_cpu_chart_has_package_ccd_busiest_and_band_rows_in_both_themes() {
    for look in [DARK, LIGHT] {
        let mut h = source_harness(cpu_source(), look);
        open(&mut h, "Measurements");
        h.run();
        assert!(h.query_by_label("Remove chart 2").is_none(), "one chart");
        let rows = legend_rows(&h);
        assert_eq!(
            rows,
            [
                "Show CPU package 0: Load",
                "Show CCD 0: Load",
                "Show CCD 1: Load",
                "Show System: Busiest thread",
                "Show Range across logical processors",
            ]
        );
        assert!(rows.len() <= 6);
        let p = profile(look);
        assert_eq!(
            value_of(&h, "Measurements Range across logical processors"),
            format!(
                "{}\u{2013}{}\u{a0}% over the range",
                p.number(1.0, 1),
                p.number(94.0, 1)
            )
        );
        assert_eq!(
            value_of(&h, "Measurements System: Busiest thread max"),
            p.quantity(
                perfy_model::units::Unit::Ratio,
                "cpu.thread.max_busy",
                f64::from(0.62f32)
            )
        );
        // The heat strip's summary names the busiest logical processor; its caption says what a cell holds.
        let strip = h.get_by_label("Measurements CPU load: heat strip");
        let summary = strip.value().expect("a summary");
        assert!(
            summary.starts_with("busiest: CPU 31, 94\u{a0}% at "),
            "{summary}"
        );
        assert!(
            h.query_by_label_contains("column maximum, raw samples")
                .is_some(),
            "caption"
        );
    }
}

/// The screen position of logical processor row `row` (strip order) in the middle of the plot's width.
fn strip_row(h: &Harness<'static, App>, row: usize) -> egui::Pos2 {
    let strip = h.get_by_label("Measurements CPU load: heat strip").rect();
    let frame = *transform(h, 0).frame();
    // Rows of 4 points, a 1-point separator after the 16 rows of CCD 0.
    let y = strip.top() + 4.0 * row as f32 + if row >= 16 { 1.0 } else { 0.0 } + 2.0;
    egui::pos2(frame.center().x, y)
}

/// A primary click at `p`.
fn click_at(h: &mut Harness<'static, App>, p: egui::Pos2) {
    h.event(egui::Event::PointerMoved(p));
    for pressed in [true, false] {
        h.event(egui::Event::PointerButton {
            pos: p,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        });
    }
    h.run_steps(4);
}

/// UIR-13: a click on a heat-strip row adds that logical processor's line with a legend row and a remove button;
/// a second click on the row removes it, and so does the button, in both themes.
#[test]
fn a_click_on_a_strip_row_adds_its_line_in_both_themes() {
    for look in [DARK, LIGHT] {
        let mut h = source_harness(cpu_source(), look);
        open(&mut h, "Measurements");
        h.run();
        // Row 11 is CPU 11 (core 5, SMT 1).
        let p = strip_row(&h, 11);
        h.event(egui::Event::PointerMoved(p));
        h.run_steps(2);
        click_at(&mut h, p);
        assert!(legend_rows(&h).contains(&"Show CPU 11: Load".to_owned()));
        assert_eq!(
            value_of(&h, "Measurements CPU 11: Load max"),
            profile(look).quantity(
                perfy_model::units::Unit::Ratio,
                "cpu.busy",
                f64::from(0.34f32)
            )
        );
        assert!(h.query_by_label("Remove CPU 11 line").is_some());
        // The cursor follows the pointer on the strip too.
        assert_ne!(
            value_of(&h, "Measurements CPU package 0: Load at cursor"),
            "\u{2013}"
        );
        // A second click on the row removes the line; a row of CCD 1 is added and removed with its button.
        click_at(&mut h, p);
        assert!(!legend_rows(&h).contains(&"Show CPU 11: Load".to_owned()));
        let q = strip_row(&h, 16);
        click_at(&mut h, q);
        assert!(legend_rows(&h).contains(&"Show CPU 16: Load".to_owned()));
        click_in_view(&mut h, "Remove CPU 16 line");
        assert!(!legend_rows(&h).contains(&"Show CPU 16: Load".to_owned()));
        assert_eq!(legend_rows(&h).len(), 5);
    }
}

/// UIR-13: a line added from the strip shows even when the legend table hid every other series (Ctrl + click),
/// and the band can be hidden with its own checkbox.
#[test]
fn an_added_line_shows_after_an_isolate_and_the_band_hides() {
    let mut h = source_harness(cpu_source(), DARK);
    open(&mut h, "Measurements");
    h.run();
    h.get_by_label("Show CCD 0: Load")
        .click_modifiers(egui::Modifiers::CTRL);
    h.run();
    let p = strip_row(&h, 3);
    click_at(&mut h, p);
    let shown = |h: &Harness<'static, App>, name: &str| {
        h.get_by_label(name).accesskit_node().toggled() == Some(egui::accesskit::Toggled::True)
    };
    assert!(shown(&h, "Show CPU 3: Load"));
    assert!(shown(&h, "Show CCD 0: Load"));
    assert!(!shown(&h, "Show CCD 1: Load"));
    assert!(shown(&h, "Show Range across logical processors"));
    click_in_view(&mut h, "Show Range across logical processors");
    assert!(!shown(&h, "Show Range across logical processors"));
}

/// Five disks with long model names, each with its read and write rates (ten series in one chart), over the last
/// 100 s of the committed trace.
fn long_disks_source() -> TraceSource {
    use perfy_model::identity::EntityKey;
    use perfy_model::metrics::desc;
    use perfy_replay::scenario::{ScenarioBuilder, Signal};
    let end = trace().frames.last().expect("frames").tick;
    let start = Timestamp::from_micros((end.micros() / 1_000_000 - 100) * 1_000_000);
    let group = perfy_model::frame::GroupId(7);
    let mut b = ScenarioBuilder::new(
        "ui_long_disks",
        "ten disk series with long names",
        start,
        100,
    )
    .expect("scenario");
    b.group(group, 1_000_000).expect("group");
    for n in 0..5 {
        let model = format!(
            "Generic External Storage Enclosure Bridge Controller With A Very Long Model Name, Firmware Revision And Port Number {n}"
        );
        let entity = EntityKey::disk(&model, &format!("S{n}")).expect("key");
        for metric in ["disk.read.bytes", "disk.write.bytes"] {
            b.series(
                group,
                desc(metric, entity.clone(), "pdh").expect("catalogued"),
                Signal::square(1e6, 2e8, 3.0, 2.0, 0.0),
            )
            .expect("series");
        }
    }
    TraceSource::new(b.build().expect("trace"))
}

/// Five drives, each with its read and write rates (ten series in one chart), over the last 100 s of the committed
/// trace: the first four idle (0 B/s), the last one busy.
fn idle_disks_source() -> TraceSource {
    use perfy_model::identity::EntityKey;
    use perfy_model::metrics::desc;
    use perfy_replay::scenario::{ScenarioBuilder, Signal};
    let end = trace().frames.last().expect("frames").tick;
    let start = Timestamp::from_micros((end.micros() / 1_000_000 - 100) * 1_000_000);
    let group = perfy_model::frame::GroupId(7);
    let mut b = ScenarioBuilder::new(
        "ui_idle_disks",
        "four idle drives and a busy one",
        start,
        100,
    )
    .expect("scenario");
    b.group(group, 1_000_000).expect("group");
    for n in 0..5 {
        let entity = EntityKey::disk(&format!("Drive {n}"), &format!("S{n}")).expect("key");
        for metric in ["disk.read.bytes", "disk.write.bytes"] {
            let signal = if n == 4 {
                Signal::square(1e6, 2e8, 3.0, 2.0, 0.0)
            } else {
                Signal::constant(0.0)
            };
            b.series(
                group,
                desc(metric, entity.clone(), "pdh").expect("catalogued"),
                signal,
            )
            .expect("series");
        }
    }
    TraceSource::new(b.build().expect("trace"))
}

/// PA-09: a legend table shows eight rows before it scrolls, the active drive's rows first. Before, the table was
/// 150 points high: it showed six rows, and the busy drive, fifth in chart order, was scrolled out of view.
#[test]
fn the_legend_table_shows_eight_rows_with_the_active_drive_first_in_both_themes() {
    for look in [DARK, LIGHT] {
        let mut h = source_harness(idle_disks_source(), look);
        open(&mut h, "Measurements");
        h.run();
        let rows = legend_rows(&h);
        assert_eq!(rows.len(), 10, "{rows:?}");
        assert_eq!(
            rows[..2],
            ["Show Drive 4: Read", "Show Drive 4: Write"],
            "{rows:?}"
        );
        // The table's viewport: the vertical scroll bar beside the first row.
        let first = h.get_by_label(&rows[0]).rect();
        let bar = h
            .query_all_by_role(egui::accesskit::Role::ScrollBar)
            .map(|n| n.rect())
            .find(|r| {
                r.height() > r.width()
                    && r.top() <= first.top() + 25.0
                    && r.bottom() > first.bottom()
            })
            .expect("the table scrolls");
        let visible: Vec<&String> = rows
            .iter()
            .filter(|r| {
                let rect = h.get_by_label(r.as_str()).rect();
                rect.top() >= bar.top() - 0.5 && rect.bottom() <= bar.bottom() + 0.5
            })
            .collect();
        assert_eq!(visible.len(), 8, "{visible:?} in {bar:?}");
    }
}

/// Review 623 (A-18, BC-3794): the scroll bar of a legend table that scrolls carries the table's name, which
/// `widgets::name_scroll_bars` sets from egui's own bar ids: a change of those ids would leave it unnamed. In both
/// themes.
#[test]
fn a_legend_table_that_scrolls_names_its_scroll_bar_in_both_themes() {
    for look in [DARK, LIGHT] {
        let mut h = source_harness(idle_disks_source(), look);
        open(&mut h, "Measurements");
        h.run();
        let names: Vec<String> = h
            .query_all_by_role(egui::accesskit::Role::ScrollBar)
            .map(|n| n.accesskit_node().label().unwrap_or_default())
            .collect();
        assert!(
            names.iter().any(|n| n == "Legend table") && names.iter().all(|n| !n.is_empty()),
            "{names:?}"
        );
    }
}

/// UIR-14 (BC-137): ten series with long names made the legend table wider than a 1 280-point window; its value
/// columns ran off the right edge. The series column is bounded and the names are cut with the full name on hover,
/// so the table and the plot stay inside the window, in both themes.
#[test]
fn the_legend_table_of_long_names_fits_the_window_in_both_themes() {
    for look in [DARK, LIGHT] {
        let mut h = source_harness(long_disks_source(), look);
        open(&mut h, "Measurements");
        h.run();
        let frame = *transform(&h, 0).frame();
        // The cursor in the middle of the chart fills the "At cursor" column.
        h.event(egui::Event::PointerMoved(frame.center()));
        h.run_steps(3);
        let name = "Generic External Storage Enclosure Bridge Controller With A Very Long Model Name, Firmware Revision And Port Number 4";
        let max = h
            .get_by_label(&format!("Measurements {name}: Write max"))
            .rect();
        // BC-176: the table's two blank header cells add no empty label.
        let empty = h
            .query_all_by_role(egui::accesskit::Role::Label)
            .filter(|n| {
                n.value().unwrap_or_default().trim().is_empty()
                    && n.accesskit_node()
                        .label()
                        .unwrap_or_default()
                        .trim()
                        .is_empty()
            })
            .count();
        assert_eq!(empty, 0, "empty labels");
        // The cut name keeps the full name for AccessKit.
        assert!(h.query_by_label(&format!("{name}: Write")).is_some());
        assert!(max.right() <= SIZE[0], "Max ends at {}", max.right());
        let cursor = h
            .get_by_label(&format!("Measurements {name}: Write at cursor"))
            .rect();
        assert!(
            cursor.right() <= SIZE[0],
            "At cursor ends at {}",
            cursor.right()
        );
        let frame = *transform(&h, 0).frame();
        assert!(
            frame.right() <= SIZE[0],
            "the plot ends at {}",
            frame.right()
        );
    }
}

/// UIR-27 (UIR-D20): while the range follows live data, the time axis ends at the clock and keeps its length
/// between two queries, in both themes.
#[test]
fn a_following_chart_ends_at_the_clock_between_queries_in_both_themes() {
    for look in [DARK, LIGHT] {
        let end = last_tick(&trace());
        let clock = Arc::new(perfy_model::time::ManualClock::new(end));
        let app = App::new(perfy::ui::app::AppConfig {
            feed: Box::new(InlineFeed::new(trace_source())),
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
        let mut h = harness(app);
        h.run();
        open(&mut h, "Measurements");
        h.run();
        let (x0, x1) = x_bounds(&h, 0);
        // The range ends just after the newest tick (`App::range_end`), then at the clock once it is later.
        assert!((x1 - (x_of(end) + 1.0)).abs() < 1e-3, "{x1}");
        assert!(((x1 - x0) - 900.0).abs() < 1e-3, "{x0}..{x1}");
        clock.advance_micros(5_000_000);
        h.run();
        let (y0, y1) = x_bounds(&h, 0);
        assert!((y1 - (x_of(end) + 5.0)).abs() < 1e-3, "{y1}");
        assert!(((y1 - y0) - 900.0).abs() < 1e-3, "{y0}..{y1}");
    }
}

/// BC-221: "Refresh" queries the charts again even when the range has not moved (a span, or a preset at an unchanged
/// clock); the new round equalled the answered one, so no query was sent, in both themes.
#[test]
fn refresh_queries_the_charts_again_on_an_unchanged_range_in_both_themes() {
    for look in [DARK, LIGHT] {
        let (mut h, queries) = first_chart_alone(trace_source(), look);
        // A range that does not follow live data, so that no periodic query is due.
        h.get_by_label("7 days").click();
        h.run_steps(4);
        let before = queries.lock().expect("lock").len();
        h.get_by_label("Refresh").click();
        h.run_steps(4);
        assert_eq!(
            queries.lock().expect("lock").len(),
            before + 1,
            "one query for the one chart"
        );
        // A span chosen on the chart.
        h.get_by_label("Earlier").click();
        h.run_steps(4);
        let before = queries.lock().expect("lock").len();
        h.get_by_label("Refresh").click();
        h.run_steps(4);
        assert_eq!(
            queries.lock().expect("lock").len(),
            before + 1,
            "the span again"
        );
    }
}

/// BC-220: F5 on History queries the charts again, as "Refresh" does. UIR-09 made F5 the current page's refresh
/// (`App::take_page_refresh`), but History never read it, in both themes.
#[test]
fn f5_queries_the_history_charts_again_in_both_themes() {
    for look in [DARK, LIGHT] {
        let (mut h, queries) = first_chart_alone(trace_source(), look);
        // A range that does not follow live data, so that no periodic query is due.
        h.get_by_label("7 days").click();
        h.run_steps(4);
        let before = queries.lock().expect("lock").len();
        h.run_steps(4);
        assert_eq!(
            queries.lock().expect("lock").len(),
            before,
            "no query without F5"
        );
        h.key_press(egui::Key::F5);
        h.run_steps(4);
        assert_eq!(
            queries.lock().expect("lock").len(),
            before + 1,
            "one query for the one chart"
        );
    }
}

/// The bars of the overview of the whole history (item 295): the top [`OVERVIEW_HEIGHT`] points of its node (the
/// marks and their labels are under them), less the room kept at each end for the brush's handles.
fn overview_track(h: &Harness<'static, App>) -> egui::Rect {
    let node = h.get_by_label(OVERVIEW_NAME).rect();
    egui::Rect::from_min_max(
        egui::pos2(node.left() + OVERVIEW_INSET, node.top()),
        egui::pos2(node.right() - OVERVIEW_INSET, node.top() + OVERVIEW_HEIGHT),
    )
}

/// Opens the overview of the whole history from the range row.
fn open_overview(h: &mut Harness<'static, App>) {
    if h.query_by_label(OVERVIEW_NAME).is_none() {
        h.get_by_label("Whole history overview").click();
        h.run_steps(4);
    }
}

/// UIR-27, item 295: on the overview of the whole history, dragging the brush pans the range and keeps its length,
/// dragging its start's handle resizes it, and a click outside it centres the range there; the range applies on
/// release, and it no longer follows live data, in both themes.
#[test]
fn the_overviews_brush_pans_resizes_and_centres_the_range_in_both_themes() {
    let button = |pos, pressed| egui::Event::PointerButton {
        pos,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: egui::Modifiers::NONE,
    };
    for look in [DARK, LIGHT] {
        let (mut h, _) = first_chart_alone(trace_source(), look);
        // Half the range earlier: the 15-minute range ends 450 s before the overview's end.
        h.get_by_label("Earlier").click();
        h.run_steps(6);
        open_overview(&mut h);
        let track = overview_track(&h);
        let (x0, x1) = x_bounds(&h, 0);
        // The overview spans the range's start less a quarter of its length (the trace holds only 90 s) to the end.
        let end = x1 + 450.0;
        let lo = x0 - 225.0;
        let seconds_per_point = (end - lo) / f64::from(track.width());
        let x_at = |t: f64| track.left() + ((t - lo) / seconds_per_point) as f32;
        // Pan: from the middle of the brush, 100 points to the right; nothing changes before the release.
        let range = value_of(&h, "Measurements range");
        let a = egui::pos2(x_at((x0 + x1) / 2.0), track.center().y);
        let b = a + egui::vec2(100.0, 0.0);
        h.event(egui::Event::PointerMoved(a));
        h.event(button(a, true));
        h.event(egui::Event::PointerMoved(a + egui::vec2(50.0, 0.0)));
        h.event(egui::Event::PointerMoved(b));
        h.run_steps(2);
        assert_eq!(
            value_of(&h, "Measurements range"),
            range,
            "before the release"
        );
        assert_ne!(
            value_of(&h, OVERVIEW_NAME),
            "",
            "the overview names its span and range"
        );
        h.event(button(b, false));
        h.run_steps(6);
        let (p0, p1) = x_bounds(&h, 0);
        assert!(((p1 - p0) - 900.0).abs() < 1e-3, "{p0}..{p1}");
        let moved = p0 - x0;
        assert!(
            (moved - 100.0 * seconds_per_point).abs() < 2.0 * seconds_per_point,
            "{moved}"
        );
        assert!(!ticked(&h, "Follow live"));
        assert_ne!(value_of(&h, "Measurements range"), range);
        // Resize: the handle at the brush's start, 50 points to the left.
        let lo = p0 - 225.0;
        let seconds_per_point = (end - lo) / f64::from(track.width());
        let a = egui::pos2(
            track.left() + ((p0 - lo) / seconds_per_point) as f32,
            track.center().y,
        );
        drag(&mut h, a, a - egui::vec2(50.0, 0.0));
        h.run_steps(4);
        let (r0, r1) = x_bounds(&h, 0);
        assert!((r1 - p1).abs() < 1e-3, "the end stays");
        assert!(
            ((p0 - r0) - 50.0 * seconds_per_point).abs() < 2.0 * seconds_per_point,
            "{r0}"
        );
        // A click outside the brush, near the overview's start, centres the range there, as far as the span allows.
        let lo = r0 - (r1 - r0) / 4.0;
        let seconds_per_point = (end - lo) / f64::from(track.width());
        let c = egui::pos2(track.left() + 3.0, track.center().y);
        h.event(egui::Event::PointerMoved(c));
        h.event(button(c, true));
        h.event(button(c, false));
        h.run_steps(6);
        let (c0, c1) = x_bounds(&h, 0);
        assert!(((c1 - c0) - (r1 - r0)).abs() < 1e-3, "the length stays");
        assert!(
            (c0 - lo).abs() < 2.0 * seconds_per_point,
            "starts at the overview's start: {c0} for {lo}"
        );
    }
}

/// Item 295: the range row's "Whole history overview" toggle opens the overview of the whole history under the row, above
/// the View row and as wide as the page, and closes it; closed by default; the toggle is a Tab stop that Space
/// opens and closes; its node names the stored span and the page range, in both themes.
#[test]
fn whole_history_opens_and_closes_the_overview_under_the_range_row_in_both_themes() {
    for look in [DARK, LIGHT] {
        let (mut h, _) = first_chart_alone(trace_source(), look);
        assert!(
            h.query_by_label(OVERVIEW_NAME).is_none(),
            "closed by default"
        );
        assert!(!ticked(&h, "Whole history overview"));
        h.get_by_label("Whole history overview").click();
        h.run_steps(4);
        assert!(ticked(&h, "Whole history overview"));
        let overview = h.get_by_label(OVERVIEW_NAME).rect();
        let toggle = h.get_by_label("Whole history overview").rect();
        let view = h
            .get_by_role_and_label(egui::accesskit::Role::RadioButton, "Overview")
            .rect();
        assert!(
            overview.top() >= toggle.bottom() && overview.bottom() <= view.top(),
            "{overview:?} between {toggle:?} and {view:?}"
        );
        let frame = transform(&h, 0).frame().width();
        assert!(overview.width() >= frame, "{overview:?} for {frame}");
        // "<start> to <end>, range <from> to <to>": the stored span, then the page range on it.
        let p = profile(look);
        let (x0, x1) = x_bounds(&h, 0);
        let at = |x: f64| Timestamp::from_micros((x * 1e6).round() as i64);
        let named = value_of(&h, OVERVIEW_NAME);
        assert!(
            named.contains(&format!(", range {} to ", p.date_time(at(x0)))),
            "{named}"
        );
        assert!(named.ends_with(&p.date_time(at(x1))), "{named}");
        // The keyboard: the toggle takes the focus and Space closes the overview, then opens it again.
        h.get_by_label("Whole history overview").focus();
        h.run();
        h.key_press(egui::Key::Space);
        h.run_steps(3);
        assert!(h.query_by_label(OVERVIEW_NAME).is_none(), "closed by Space");
        h.key_press(egui::Key::Space);
        h.run_steps(3);
        assert!(h.query_by_label(OVERVIEW_NAME).is_some(), "opened by Space");
        // Bottlenecks keeps its range row without the toggle.
        open(&mut h, "Bottlenecks");
        h.run();
        assert!(h.query_by_label("Earlier").is_some());
        assert!(h.query_by_label("Whole history overview").is_none());
    }
}

/// Item 295: the overview's open state is kept in ui.toml's `[sections]`, so that the next session opens it as it
/// was left.
#[test]
fn the_overviews_state_is_kept_for_the_next_session() {
    use perfy::ui::prefs::PrefsStore;
    let dir = TempDir::new("history-overview");
    let path = dir.0.join("Perfy").join("ui.toml");
    let new = || {
        let feed = Box::new(InlineFeed::new(trace_source()));
        let mut h = harness(app(feed, DARK, Some(PrefsStore::at(&path)), None));
        h.run();
        open(&mut h, "Measurements");
        h.run();
        h
    };
    let mut h = new();
    open_overview(&mut h);
    h.state_mut().save_view();
    let stored = std::fs::read_to_string(&path).expect("ui.toml");
    assert!(stored.contains("history_overview = true"), "{stored}");
    let h2 = new();
    assert!(h2.query_by_label(OVERVIEW_NAME).is_some(), "open again");
}

/// The detail of [`FailingMeans`]' error: longer than the overview at any window width (BC-3249).
const FAILED_MEANS: &str = "column means: the service cannot answer this query for the range asked; it answers \
    again once the recording of the range has been read back from the store, which takes a few seconds after a start";

/// A feed over the trace whose `QuerySeriesMeans` fail (a service that cannot answer them), the rest answered.
struct FailingMeans {
    inner: InlineFeed<TraceSource>,
    failed: Vec<perfy::ui::source::Event>,
}

impl Feed for FailingMeans {
    fn send(&mut self, command: Command) {
        use perfy::ui::source::{ErrorKind, Event, SourceError};
        match command {
            Command::QueryMeans { request, .. } => self.failed.push(Event::SeriesMeans {
                request,
                result: Err(SourceError::new(ErrorKind::Unsupported, FAILED_MEANS)),
            }),
            other => self.inner.send(other),
        }
    }

    fn poll(&mut self) -> Vec<perfy::ui::source::Event> {
        let mut out = self.inner.poll();
        out.append(&mut self.failed);
        out
    }
}

/// Item 295, BC-305: at the window's narrowest width (640 points) the open overview lies within the window and the
/// page has no layout fault; with an error answer or absurd loads (NaN, infinities, negatives, huge numbers) it keeps
/// its height and the page keeps rendering, in both themes.
#[test]
fn the_overview_fits_the_narrowest_window_and_any_answer_in_both_themes() {
    for look in [DARK, LIGHT] {
        let (mut h, _) = first_chart_alone(trace_source(), look);
        open_overview(&mut h);
        let height = h.get_by_label(OVERVIEW_NAME).rect().height();
        h.set_size(egui::vec2(640.0, SIZE[1]));
        h.run_steps(4);
        let overview = h.get_by_label(OVERVIEW_NAME).rect();
        let window = h.ctx.viewport_rect();
        assert!(
            overview.left() >= window.left() && overview.right() <= window.right(),
            "{overview:?} in {window:?}"
        );
        assert_eq!(overview.height(), height);
        let faults = common::layout::faults(&h);
        assert!(faults.is_empty(), "{faults:#?}");
        // Absurd loads: the overview draws them clamped, with its height.
        let mut trace = trace();
        let busy: Vec<_> = trace
            .header
            .series
            .iter()
            .filter(|s| s.desc.key.metric.as_str() == "cpu.busy")
            .map(|s| s.id)
            .collect();
        for (i, f) in trace.frames.iter_mut().enumerate() {
            for (id, s) in &mut f.samples {
                if busy.contains(id) {
                    s.value = Some(common::hostile::ABSURD[i % common::hostile::ABSURD.len()]);
                }
            }
        }
        let (mut h, _) = first_chart_alone(TraceSource::new(trace), look);
        open_overview(&mut h);
        h.set_size(egui::vec2(640.0, SIZE[1]));
        h.run_steps(4);
        assert_eq!(h.get_by_label(OVERVIEW_NAME).rect().height(), height);
        assert!(has_value(&h, "Measurements range"), "the page renders");
        // An error answer: said in the overview, which keeps its height.
        let feed = FailingMeans {
            inner: InlineFeed::new(trace_source()),
            failed: Vec::new(),
        };
        let mut h = harness(app(Box::new(feed), look, None, None));
        h.run();
        open(&mut h, "Measurements");
        h.run();
        open_overview(&mut h);
        let failed = h.get_by_label(OVERVIEW_NAME);
        assert!(
            failed
                .value()
                .is_some_and(|v| v.starts_with("Not available: ") && v.ends_with("after a start")),
            "{:?}",
            failed.value()
        );
        assert_eq!(failed.rect().height(), height);
        // BC-3249: the cause, longer than the overview, is cut to it with an ellipsis instead of running past both
        // ends of the page.
        let overview = failed.rect();
        let cut = h.output().shapes.iter().find_map(|c| match &c.shape {
            egui::Shape::Text(t) if t.galley.text().starts_with("Not available: ") => {
                Some((t.visual_bounding_rect(), t.galley.text().to_owned()))
            }
            _ => None,
        });
        let (drawn, text) = cut.expect("the cause is drawn");
        assert!(
            drawn.left() >= overview.left() - 0.5 && drawn.right() <= overview.right() + 0.5,
            "{look:?}: {drawn:?} past {overview:?}"
        );
        assert!(text.ends_with('\u{2026}'), "{text}");
    }
}

/// A feed over the trace that refuses the overview's fitting passes (the `QuerySeriesMeans` at [`FIT_PX`] columns: the
/// first look back and the passes after it) while `refuse` is set, and counts them; everything else is answered.
struct RefusingLookBack {
    inner: InlineFeed<TraceSource>,
    refuse: Arc<AtomicBool>,
    looks: Arc<AtomicUsize>,
    refused: Vec<perfy::ui::source::Event>,
}

impl Feed for RefusingLookBack {
    fn send(&mut self, command: Command) {
        use perfy::ui::source::{ErrorKind, Event, SourceError};
        match command {
            Command::QueryMeans { request, query } if query.px == FIT_PX => {
                self.looks.fetch_add(1, Ordering::SeqCst);
                if self.refuse.load(Ordering::SeqCst) {
                    self.refused.push(Event::SeriesMeans {
                        request,
                        result: Err(SourceError::new(
                            ErrorKind::Server,
                            "BadRequest: the range was refused",
                        )),
                    });
                } else {
                    self.inner.send(Command::QueryMeans { request, query });
                }
            }
            other => self.inner.send(other),
        }
    }

    fn poll(&mut self) -> Vec<perfy::ui::source::Event> {
        let mut out = self.inner.poll();
        out.append(&mut self.refused);
        out
    }
}

/// Measurements with the overview open over a [`RefusingLookBack`] feed whose first look back was refused, the clock
/// the test moves, the switch of the refusals and the count of the fitting passes asked.
fn refused_overview(
    look: Look,
) -> (
    Harness<'static, App>,
    Arc<perfy_model::time::ManualClock>,
    Arc<AtomicBool>,
    Arc<AtomicUsize>,
) {
    let refuse = Arc::new(AtomicBool::new(true));
    let looks = Arc::new(AtomicUsize::new(0));
    let feed = RefusingLookBack {
        inner: InlineFeed::new(trace_source()),
        refuse: Arc::clone(&refuse),
        looks: Arc::clone(&looks),
        refused: Vec::new(),
    };
    let clock = Arc::new(perfy_model::time::ManualClock::new(last_tick(&trace())));
    let app = App::new(perfy::ui::app::AppConfig {
        feed: Box::new(feed),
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
    let mut h = harness(app);
    h.run();
    open(&mut h, "Measurements");
    h.run();
    open_overview(&mut h);
    let value = value_of(&h, OVERVIEW_NAME);
    assert!(value.starts_with("Not available: "), "{value}");
    assert_eq!(looks.load(Ordering::SeqCst), 1, "the first look back");
    (h, clock, refuse, looks)
}

/// Whether the overview draws the history: its value names its span and the page range on it.
fn overview_drawn(h: &Harness<'static, App>) -> bool {
    let value = value_of(h, OVERVIEW_NAME);
    !value.starts_with("Not available") && value.contains(", range ")
}

/// Item 310: a refused first look back of the overview is not asked again at every frame; it is asked again once the
/// overview's refresh is due, 5 minutes after it was sent, and the overview then draws the history. Before, only a
/// query that was not a fitting pass set the refresh time, and the refusal stayed until the window was closed. In
/// both themes.
#[test]
fn a_refused_overview_is_asked_again_once_its_refresh_is_due_in_both_themes() {
    for look in [DARK, LIGHT] {
        let (mut h, clock, refuse, looks) = refused_overview(look);
        h.run_steps(10);
        assert_eq!(looks.load(Ordering::SeqCst), 1, "not at every frame");
        refuse.store(false, Ordering::SeqCst);
        clock.advance_micros((OVERVIEW_REFRESH_S - 10) * 1_000_000);
        h.run_steps(4);
        assert_eq!(looks.load(Ordering::SeqCst), 1, "not before its time");
        clock.advance_micros(20_000_000);
        h.run_steps(6);
        assert!(looks.load(Ordering::SeqCst) > 1, "asked again");
        assert!(overview_drawn(&h), "{}", value_of(&h, OVERVIEW_NAME));
    }
}

/// Item 310: "Refresh" and F5 on Measurements ask a refused overview again at once; before, they asked the charts and
/// the Timeline again but not the overview. In both themes.
#[test]
fn refresh_and_f5_ask_a_refused_overview_again_in_both_themes() {
    for look in [DARK, LIGHT] {
        let (mut h, _clock, refuse, looks) = refused_overview(look);
        refuse.store(false, Ordering::SeqCst);
        h.get_by_label("Refresh").click();
        h.run_steps(6);
        assert!(looks.load(Ordering::SeqCst) > 1, "asked again");
        assert!(overview_drawn(&h), "{}", value_of(&h, OVERVIEW_NAME));
        let (mut h, _clock, refuse, looks) = refused_overview(look);
        refuse.store(false, Ordering::SeqCst);
        h.key_press(egui::Key::F5);
        h.run_steps(6);
        assert!(looks.load(Ordering::SeqCst) > 1, "asked again by F5");
        assert!(overview_drawn(&h), "{}", value_of(&h, OVERVIEW_NAME));
    }
}

/// Item 310: a new connection asks a refused overview again (the refusal belonged to the connection before) the next
/// time Measurements is drawn: not while About is shown, at once when Measurements is opened again; in both themes.
#[test]
fn a_new_connection_asks_a_refused_overview_again_in_both_themes() {
    for look in [DARK, LIGHT] {
        let (mut h, clock, refuse, looks) = refused_overview(look);
        refuse.store(false, Ordering::SeqCst);
        // Another connection, a second later on the window's clock.
        clock.advance_micros(1_000_000);
        open(&mut h, "About");
        h.get_by_role_and_label(egui::accesskit::Role::Button, "Reconnect")
            .scroll_to_me();
        h.run();
        h.get_by_role_and_label(egui::accesskit::Role::Button, "Reconnect")
            .click();
        h.run_steps(4);
        assert_eq!(
            looks.load(Ordering::SeqCst),
            1,
            "asked on Measurements only"
        );
        open(&mut h, "Measurements");
        h.run_steps(6);
        assert!(looks.load(Ordering::SeqCst) > 1, "asked again");
        assert!(overview_drawn(&h), "{}", value_of(&h, OVERVIEW_NAME));
    }
}

/// Item 310 (BC-155): the overview's refresh time is read on the wall clock. A clock set back an hour while the service
/// records (the trace's latest tick, which holds the range end, ahead of the clock) asks a refused overview again at
/// once. Before, the time was read on the range end, and the refusal stayed until the clock had come back to it, 65
/// minutes after the refusal instead of 5. In both themes.
#[test]
fn a_clock_set_back_asks_a_refused_overview_again_in_both_themes() {
    for look in [DARK, LIGHT] {
        let (mut h, clock, refuse, looks) = refused_overview(look);
        refuse.store(false, Ordering::SeqCst);
        clock.step_utc_micros(-3_600_000_000);
        h.run_steps(6);
        assert!(looks.load(Ordering::SeqCst) > 1, "asked again");
        assert!(overview_drawn(&h), "{}", value_of(&h, OVERVIEW_NAME));
    }
}

/// The ranges of the overview's fitting passes asked (`QuerySeriesMeans` at [`FIT_PX`] columns), in order.
type Looks = Arc<Mutex<Vec<(Timestamp, Timestamp)>>>;

/// A feed over the trace that holds back the answers of the overview's fitting passes while `hold` is set, and
/// records their ranges; everything else is answered at once.
struct HoldingLookBack {
    inner: InlineFeed<TraceSource>,
    hold: Arc<AtomicBool>,
    looks: Looks,
    requests: Vec<u64>,
    held: Vec<perfy::ui::source::Event>,
}

impl Feed for HoldingLookBack {
    fn send(&mut self, command: Command) {
        if let Command::QueryMeans { request, query } = &command
            && query.px == FIT_PX
        {
            self.looks
                .lock()
                .expect("lock")
                .push((query.from, query.to));
            self.requests.push(*request);
        }
        self.inner.send(command);
    }

    fn poll(&mut self) -> Vec<perfy::ui::source::Event> {
        use perfy::ui::source::Event;
        let hold = self.hold.load(Ordering::SeqCst);
        let mut out = Vec::new();
        for event in self.inner.poll() {
            match &event {
                Event::SeriesMeans { request, .. } if hold && self.requests.contains(request) => {
                    self.held.push(event);
                }
                _ => out.push(event),
            }
        }
        if !hold {
            out.append(&mut self.held);
        }
        out
    }
}

/// Item 310 (BC-3394): the answer of the overview's first look back, taken while Bottlenecks is shown, keeps the next
/// pass for Measurements; F5 a day later, then Measurements, asks that pass up to the clock. Before, the pass was sent
/// with the end of the look back, a day old, and the overview drew the day since without data until its next refresh.
/// In both themes.
#[test]
fn a_pass_kept_while_away_is_asked_up_to_the_clock_after_f5_in_both_themes() {
    for look in [DARK, LIGHT] {
        let hold = Arc::new(AtomicBool::new(true));
        let looks: Looks = Arc::default();
        let feed = HoldingLookBack {
            inner: InlineFeed::new(trace_source()),
            hold: Arc::clone(&hold),
            looks: Arc::clone(&looks),
            requests: Vec::new(),
            held: Vec::new(),
        };
        let clock = Arc::new(perfy_model::time::ManualClock::new(last_tick(&trace())));
        let app = App::new(perfy::ui::app::AppConfig {
            feed: Box::new(feed),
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
        let mut h = harness(app);
        h.run();
        open(&mut h, "Measurements");
        h.run_steps(4);
        let first = looks.lock().expect("lock").clone();
        assert_eq!(first.len(), 1, "the first look back, its answer held");
        open(&mut h, "Bottlenecks");
        hold.store(false, Ordering::SeqCst);
        h.run_steps(4);
        assert_eq!(
            looks.lock().expect("lock").len(),
            1,
            "asked on Measurements only"
        );
        clock.advance_micros(86_400_000_000);
        let day_later = Timestamp::from_micros(last_tick(&trace()).micros() + 86_400_000_000);
        h.key_press(egui::Key::F5);
        h.run();
        open(&mut h, "Measurements");
        h.run_steps(4);
        let asked = looks.lock().expect("lock").clone();
        let (from, to) = *asked.get(1).expect("the pass kept");
        assert!(from > first[0].0, "from the data found: {asked:?}");
        assert!(to >= day_later, "up to the clock: {asked:?}");
    }
}

/// Item 295 (BC-2967): the overview of a range that reaches more than a year back marks the starts of months (the
/// steps past a week) on a wide and on the narrowest window, in both themes: at its height, within the window and
/// without a layout fault.
#[test]
fn the_overview_of_more_than_a_year_renders_at_any_width_in_both_themes() {
    for look in [DARK, LIGHT] {
        let (mut h, _) = first_chart_alone(trace_source(), look);
        h.get_by_label("30 days").click();
        h.run_steps(4);
        for _ in 0..4 {
            h.get_by_label("Zoom out").click();
            h.run_steps(4);
        }
        let (x0, x1) = x_bounds(&h, 0);
        assert!(x1 - x0 > 366.0 * 86_400.0, "{x0}..{x1}");
        open_overview(&mut h);
        let height = h.get_by_label(OVERVIEW_NAME).rect().height();
        for width in [2_400.0, 640.0] {
            h.set_size(egui::vec2(width, SIZE[1]));
            h.run_steps(4);
            let overview = h.get_by_label(OVERVIEW_NAME).rect();
            let window = h.ctx.viewport_rect();
            assert!(
                overview.left() >= window.left() && overview.right() <= window.right(),
                "{overview:?} in {window:?}"
            );
            assert_eq!(overview.height(), height, "at {width}");
            let faults = common::layout::faults(&h);
            assert!(faults.is_empty(), "at {width}: {faults:#?}");
        }
    }
}

/// Whether the check box `name` is ticked.
fn ticked(h: &Harness<'static, App>, name: &str) -> bool {
    h.get_by_label(name).accesskit_node().toggled() == Some(egui::accesskit::Toggled::True)
}

/// UIR-28: inside a gap, the cursor read-out names its cause, its span and its duration, in both themes. The sleep is
/// in every series, as the store reports it.
#[test]
fn the_cursor_in_a_gap_reads_its_cause_span_and_duration_in_both_themes() {
    let trace = trace();
    // Within the 15-minute range, before the trace's first sample.
    let end = last_tick(&trace);
    let at = |s: i64| end.checked_add_micros(-s * 1_000_000).expect("in range");
    let gap = perfy_wire::ui::Gap {
        from: at(600),
        to: at(300),
        reason: perfy_wire::ui::GapReason::Suspend,
    };
    for look in [DARK, LIGHT] {
        let (mut h, _) = first_chart_alone(with_collector_gap(trace_source(), &trace, gap), look);
        let t = transform(&h, 0);
        let p = t.position_from_point(&egui_plot::PlotPoint::new(x_of(at(450)), 50.0));
        h.event(egui::Event::PointerMoved(p));
        h.run_steps(2);
        let pf = profile(look);
        assert_eq!(
            value_of(&h, "Measurements CPU package 0: Load at cursor"),
            format!(
                "no data (sleep {}\u{2013}{}, 5\u{a0}min\u{a0}00\u{a0}s)",
                pf.time(at(600)),
                pf.time(at(300))
            )
        );
    }
}

/// Item 311: a hole of the Load around a sleep, which the store sends in parts that touch (no data, the sleep, no
/// data), reads at the cursor by part, no data before and after the sleep and the sleep inside it, and the CPU load
/// chart's line counts the no data and the sleep apart, in both themes. The Load's envelope holds the three parts
/// alone: the trace source gives no gap of its own to a hole that the added gaps cover (`TraceSource::envelope`).
/// Before, the store sent the hole as one sleep of its whole length, and the window joined touching gaps under the
/// most specific cause: the line read "1 no data (13 min 29 s), 1 sleep (1 min 00 s)", the hole as one sleep.
#[test]
fn a_hole_around_a_sleep_reads_by_part_in_both_themes() {
    use perfy_model::identity::EntityKey;
    use perfy_wire::ui::{Gap, GapReason};
    let mut trace = trace();
    let end = last_tick(&trace);
    let at = |s: i64| end.checked_add_micros(-s * 1_000_000).expect("in range");
    let load = trace
        .header
        .series
        .iter()
        .find(|s| {
            s.desc.key.metric.as_str() == "cpu.busy"
                && s.desc.key.entity == EntityKey::cpu_package(0)
        })
        .expect("the package's Load")
        .id;
    // No Load from 80 s to 20 s before the end; asleep from 55 s to 50 s before it.
    for f in &mut trace.frames {
        if f.tick >= at(80) && f.tick < at(20) {
            f.samples.retain(|(id, _)| *id != load);
        }
    }
    let gap = |from: i64, to: i64, reason| Gap {
        from: at(from),
        to: at(to),
        reason,
    };
    for look in [DARK, LIGHT] {
        let sleep = gap(55, 50, GapReason::Suspend);
        let source = with_collector_gap(TraceSource::new(trace.clone()), &trace, sleep)
            .with_gap(load, gap(80, 55, GapReason::Unknown))
            .with_gap(load, gap(50, 20, GapReason::Unknown));
        let (mut h, _) = first_chart_alone(source, look);
        let pf = profile(look);
        let mut read_at = |s: i64| {
            let p =
                transform(&h, 0).position_from_point(&egui_plot::PlotPoint::new(x_of(at(s)), 50.0));
            h.event(egui::Event::PointerMoved(p));
            h.run_steps(2);
            value_of(&h, "Measurements CPU package 0: Load at cursor")
        };
        let read = [read_at(65), read_at(52), read_at(30)];
        let part = |cause: &str, from: i64, to: i64, seconds: f64| {
            format!(
                "no data ({cause} {}\u{2013}{}, {})",
                pf.time(at(from)),
                pf.time(at(to)),
                pf.duration(seconds)
            )
        };
        assert_eq!(
            read,
            [
                part("no data", 80, 55, 25.0),
                part("sleep", 55, 50, 5.0),
                part("no data", 50, 20, 30.0)
            ]
        );
        let line = value_of(&h, "Measurements CPU load: gaps");
        assert!(
            line.starts_with("Gaps in range: 3 no data (")
                && line.ends_with(", 1 sleep (5\u{a0}s)"),
            "{line}"
        );
    }
}

/// UIR-28: the page's gap line counts the collector's own gaps (where its witness series all lack data: a sleep, which
/// the store reports in every series) per cause once for the whole page, in both themes.
#[test]
fn the_page_gap_line_counts_the_collectors_gaps_once_in_both_themes() {
    let trace = trace();
    let end = last_tick(&trace);
    let at = |s: i64| end.checked_add_micros(-s * 1_000_000).expect("in range");
    let gap = perfy_wire::ui::Gap {
        from: at(40),
        to: at(30),
        reason: perfy_wire::ui::GapReason::Suspend,
    };
    for look in [DARK, LIGHT] {
        let (h, _) = first_chart_alone(with_collector_gap(trace_source(), &trace, gap), look);
        let gaps = value_of(&h, GAPS_NAME);
        assert!(gaps.contains("1 sleep (10\u{a0}s)"), "{gaps}");
        assert_eq!(h.query_all_by_label(GAPS_NAME).count(), 1);
    }
}

/// The nodes of the status line (item 296), in its order.
const STATUS: [&str; 4] = [
    "Measurements range",
    GAPS_NAME,
    "Measurements cursor",
    "What limited this?",
];

/// The rectangles of the status line's nodes.
fn status_shape(h: &Harness<'static, App>) -> Vec<common::shape::Shape> {
    common::shape::snapshot(h)
        .into_iter()
        .filter(|s| STATUS.contains(&s.label.as_str()))
        .collect()
}

/// Item 296 (BC-600): the status line keeps its shape across data sets: without a gap and with a sleep, before a
/// cursor and with one, its cells and its button keep their rectangles while their texts change; it is the one line
/// between the View row and the chart, in both themes.
#[test]
fn the_status_line_keeps_its_shape_across_data_sets_in_both_themes() {
    let trace = trace();
    let end = last_tick(&trace);
    let at = |s: i64| end.checked_add_micros(-s * 1_000_000).expect("in range");
    let sleep = perfy_wire::ui::Gap {
        from: at(40),
        to: at(30),
        reason: perfy_wire::ui::GapReason::Suspend,
    };
    for look in [DARK, LIGHT] {
        let (h, _) = first_chart_alone(trace_source(), look);
        let before = status_shape(&h);
        assert_eq!(before.len(), STATUS.len(), "{before:?}");
        let quiet = value_of(&h, GAPS_NAME);
        // On the page, nothing but the status line between the View row and the chart's header.
        let range = h.get_by_label("Measurements range").rect();
        let view = h
            .get_by_role_and_label(egui::accesskit::Role::RadioGroup, "View")
            .rect();
        let header = h.get_by_label("Remove chart 1").rect();
        let between: Vec<String> = h
            .query_all_by_label_contains("")
            .filter_map(|n| {
                let r = n.rect();
                let label = n.accesskit_node().label()?;
                (r.left() >= range.left()
                    && r.top() > view.bottom()
                    && r.bottom() < header.top()
                    && !STATUS.contains(&label.as_str()))
                .then_some(label)
            })
            .collect();
        assert!(between.is_empty(), "{between:?}");
        assert!(range.top() > view.bottom() && range.bottom() < header.top());
        let (mut h, _) = first_chart_alone(with_collector_gap(trace_source(), &trace, sleep), look);
        let p =
            transform(&h, 0).position_from_point(&egui_plot::PlotPoint::new(x_of(at(60)), 50.0));
        h.event(egui::Event::PointerMoved(p));
        h.run_steps(2);
        assert_ne!(value_of(&h, GAPS_NAME), quiet);
        assert_ne!(
            value_of(&h, "Measurements cursor"),
            perfy::ui::pages::history::NO_CURSOR
        );
        let after = status_shape(&h);
        let moved = common::shape::differences(&before, &after);
        assert!(moved.is_empty(), "{moved:#?}");
    }
}

/// Item 296 (CH14 of the 2026-11-16 review note): a chart's gap line counts its value series only, not the HTC limit
/// drawn with Tctl, and shows only where it differs from the status line's: a gap of the HTC limit alone leaves the
/// CPU temperatures chart's line as it is without it (the vendor fixture's series start at the trace's first
/// multiple of 10 s, a few seconds after the page's data, which the line counts, BC-2974), a gap of Tctl adds one, and
/// the charts of the trace's own series, whose gaps are the page's, have none, in both themes. Before, the limit's gap
/// was the chart's, and every chart repeated the page's line.
#[test]
fn a_chart_gap_line_counts_its_values_and_shows_only_where_it_differs_in_both_themes() {
    let trace = fixture_trace();
    let first = trace.frames.first().expect("frames").tick;
    let at = |s: i64| first.checked_add_micros(s * 1_000_000).expect("in range");
    let id = |metric: &str, source: &str| {
        trace
            .header
            .series
            .iter()
            .find(|s| s.desc.key.metric.as_str() == metric && s.desc.key.source.as_str() == source)
            .unwrap_or_else(|| panic!("{metric} from {source}"))
            .id
    };
    let (tctl, htc) = (id("cpu.tctl", "rmsdk"), id("cpu.htc.limit", "rmsdk"));
    let gap = perfy_wire::ui::Gap {
        from: at(20),
        to: at(30),
        reason: perfy_wire::ui::GapReason::Unknown,
    };
    let line = |source: TraceSource| {
        let mut h = source_harness(source, DARK);
        open(&mut h, "Measurements");
        h.run();
        value_of(&h, "Measurements CPU temperatures: gaps")
    };
    // The CPU temperatures chart's own start (the vendor fixture's first multiple of 10 s), a few seconds after the
    // page's data, is its line without any gap.
    let without = line(TraceSource::new(trace.clone()));
    assert!(
        without.starts_with("Gaps in range: 1 no data ("),
        "{without}"
    );
    for look in [DARK, LIGHT] {
        let mut h = source_harness(TraceSource::new(trace.clone()).with_gap(htc, gap), look);
        open(&mut h, "Measurements");
        h.run();
        assert_eq!(value_of(&h, "Measurements CPU temperatures: gaps"), without);
        let mut h = source_harness(TraceSource::new(trace.clone()).with_gap(tctl, gap), look);
        open(&mut h, "Measurements");
        h.run();
        let chart = value_of(&h, "Measurements CPU temperatures: gaps");
        let page = value_of(&h, GAPS_NAME);
        assert!(chart.starts_with("Gaps in range: 2 no data ("), "{chart}");
        assert!(page.starts_with("Gaps in range: 1 no data ("), "{page}");
        for title in ["CPU load", "Memory"] {
            assert!(
                !has_value(&h, &format!("Measurements {title}: gaps")),
                "{title}"
            );
        }
    }
}

/// Item 296 (BC-2974): a chart whose series start after the page's data counts the span before its first sample in
/// its gap line, as its plot shades it: the frame rate starts a few seconds after the trace (the vendor fixture's
/// series start at its first multiple of 10 s), and captured from 30 s into the trace it starts later still; each
/// time the Frame rate chart's line is one "no data" span from the range's start to its first sample, longer than the
/// status line's, while the charts of the trace's own series, which start with the page's data, have none, in both
/// themes. Before, the line counted only the gaps the series reported, so it equalled the status line's and was left
/// out while the plot shaded those seconds.
#[test]
fn a_chart_counts_the_span_before_its_first_sample_in_both_themes() {
    let trace = fixture_trace();
    let first = trace.frames.first().expect("frames").tick;
    let fps = trace
        .header
        .series
        .iter()
        .find(|s| s.desc.key.metric.as_str() == "frame.fps")
        .expect("frame.fps")
        .id;
    let start = first.checked_add_micros(30_000_000).expect("in range");
    let mut late = trace.clone();
    for frame in &mut late.frames {
        if frame.tick < start {
            frame.samples.retain(|(id, _)| *id != fps);
        }
    }
    for look in [DARK, LIGHT] {
        let mut lines = Vec::new();
        for t in [&trace, &late] {
            let mut h = source_harness(TraceSource::new(t.clone()), look);
            open(&mut h, "Measurements");
            h.run();
            let page = value_of(&h, GAPS_NAME);
            assert!(page.starts_with("Gaps in range: 1 no data ("), "{page}");
            let chart = value_of(&h, "Measurements Frame rate: gaps");
            assert!(chart.starts_with("Gaps in range: 1 no data ("), "{chart}");
            assert_ne!(chart, page);
            for title in ["CPU load", "Memory"] {
                assert!(
                    !has_value(&h, &format!("Measurements {title}: gaps")),
                    "{title}"
                );
            }
            lines.push(chart);
        }
        assert_ne!(lines[0], lines[1], "the later start is counted");
    }
}

/// Item 296 (AGENTS.md section 15, BC-2974): a hole in the processors' Load alone is no gap of the page: while the
/// memory and the other series sample through it, the status line counts what it counts without the hole, the CPU
/// load chart's line names the hole, and the other charts have no line and draw their values there (the Memory
/// legend reads a value at a cursor inside the hole), in both themes. Before, the page's gaps were those of the Load
/// alone, so its hole was the status line's "no data" and every chart's line counted it.
#[test]
fn a_hole_in_the_load_alone_is_no_gap_of_the_page_in_both_themes() {
    let trace = fixture_trace();
    let first = trace.frames.first().expect("frames").tick;
    let at = |s: i64| first.checked_add_micros(s * 1_000_000).expect("in range");
    let busy = trace
        .header
        .series
        .iter()
        .find(|s| s.desc.key.metric.as_str() == "cpu.busy")
        .expect("cpu.busy")
        .id;
    let mut holed = trace.clone();
    for frame in &mut holed.frames {
        if frame.tick >= at(30) && frame.tick < at(60) {
            frame.samples.retain(|(id, _)| *id != busy);
        }
    }
    for look in [DARK, LIGHT] {
        let mut h = source_harness(TraceSource::new(trace.clone()), look);
        open(&mut h, "Measurements");
        h.run();
        let quiet = value_of(&h, GAPS_NAME);
        let mut h = source_harness(TraceSource::new(holed.clone()), look);
        open(&mut h, "Measurements");
        h.run();
        assert_eq!(value_of(&h, GAPS_NAME), quiet);
        let cpu = value_of(&h, "Measurements CPU load: gaps");
        assert!(cpu.starts_with("Gaps in range: 2 no data ("), "{cpu}");
        assert!(!has_value(&h, "Measurements Memory: gaps"));
        // A cursor inside the hole: the Load has no value there, the memory has one.
        let p =
            transform(&h, 0).position_from_point(&egui_plot::PlotPoint::new(x_of(at(45)), 50.0));
        h.event(egui::Event::PointerMoved(p));
        h.run_steps(2);
        let load = value_of(&h, "Measurements CPU package 0: Load at cursor");
        assert!(load.starts_with("no data"), "{load}");
        let used = value_of(&h, "Measurements Memory: Used at cursor");
        assert!(!used.starts_with("no data") && used != "\u{2013}", "{used}");
    }
}

/// Item 296 (BC-2974): a witness of the collector without a sample in the range is left out of the page's gaps,
/// whatever gap the store answers for it (a service before item 311: one gap over the whole range, named after any
/// event in it): the memory in use without a sample, with a sleep over the whole range, leaves the status line as it
/// reads without that gap, in both themes. Before, the page took every gap of the collector's causes from any witness,
/// so the status line read one sleep over the whole range.
#[test]
fn a_witness_without_samples_is_no_gap_of_the_page_in_both_themes() {
    let mut trace = fixture_trace();
    let used = trace
        .header
        .series
        .iter()
        .find(|s| s.desc.key.metric.as_str() == "mem.used")
        .expect("mem.used")
        .id;
    for frame in &mut trace.frames {
        frame.samples.retain(|(id, _)| *id != used);
    }
    let first = trace.frames.first().expect("frames").tick;
    let last = trace.frames.last().expect("frames").tick;
    let day = 86_400_000_000;
    let whole = perfy_wire::ui::Gap {
        from: first.checked_add_micros(-day).expect("in range"),
        to: last.checked_add_micros(day).expect("in range"),
        reason: perfy_wire::ui::GapReason::Suspend,
    };
    for look in [DARK, LIGHT] {
        let mut h = source_harness(TraceSource::new(trace.clone()), look);
        open(&mut h, "Measurements");
        h.run();
        let quiet = value_of(&h, GAPS_NAME);
        let mut h = source_harness(TraceSource::new(trace.clone()).with_gap(used, whole), look);
        open(&mut h, "Measurements");
        h.run();
        let gaps = value_of(&h, GAPS_NAME);
        assert_eq!(gaps, quiet);
        assert!(!gaps.contains("sleep"), "{gaps}");
    }
}

/// Item 296 (E5 of the 2026-11-16 review note): the page's gaps are the collector's own, whatever the charts shown: a
/// stop of the frame-rate capture is the Frame rate chart's gap, not the page's, with every default chart and with
/// the Frame rate chart alone, in both themes. Before, the page counted the gaps every charted series shared, so
/// that with the Frame rate chart alone its stop became the page's.
#[test]
fn the_page_gaps_do_not_depend_on_the_charts_shown_in_both_themes() {
    let trace = fixture_trace();
    let first = trace.frames.first().expect("frames").tick;
    let at = |s: i64| first.checked_add_micros(s * 1_000_000).expect("in range");
    let fps = trace
        .header
        .series
        .iter()
        .find(|s| s.desc.key.metric.as_str() == "frame.fps")
        .expect("frame.fps")
        .id;
    let stop = perfy_wire::ui::Gap {
        from: at(40),
        to: at(60),
        reason: perfy_wire::ui::GapReason::Unknown,
    };
    for look in [DARK, LIGHT] {
        let mut h = source_harness(TraceSource::new(trace.clone()).with_gap(fps, stop), look);
        open(&mut h, "Measurements");
        h.run();
        let page = value_of(&h, GAPS_NAME);
        while chart_titles(&h).first().map(String::as_str) != Some("Frame rate") {
            h.get_by_label("Remove chart 1").click_accesskit();
            h.run();
        }
        while h.query_by_label("Remove chart 2").is_some() {
            h.get_by_label("Remove chart 2").click_accesskit();
            h.run();
        }
        assert_eq!(chart_titles(&h), ["Frame rate"]);
        assert_eq!(value_of(&h, GAPS_NAME), page);
        assert_ne!(value_of(&h, "Measurements Frame rate: gaps"), page);
    }
}

/// Item 296, AGENTS.md §15: without the collector's own gaps (a service that cannot answer column means) the status
/// line counts the gaps the charts share, as before, and the page keeps rendering, in both themes.
#[test]
fn without_the_collectors_gaps_the_status_line_counts_the_charts_in_both_themes() {
    for look in [DARK, LIGHT] {
        let feed = FailingMeans {
            inner: InlineFeed::new(trace_source()),
            failed: Vec::new(),
        };
        let mut h = harness(app(Box::new(feed), look, None, None));
        h.run();
        open(&mut h, "Measurements");
        h.run();
        let gaps = value_of(&h, GAPS_NAME);
        assert!(gaps.starts_with("Gaps in range: 1 no data ("), "{gaps}");
        assert!(value_of(&h, "Measurements range").contains("raw samples"));
        assert!(h.query_by_label("Remove chart 1").is_some());
    }
}

/// The items of the range bar after its presets, in their order.
const RANGE_ITEMS: [&str; 9] = [
    "Custom",
    "Whole history overview",
    "Earlier",
    "Later",
    "Zoom out",
    "Back",
    "Now",
    "Follow live",
    "Refresh",
];

/// The range bar of the page shown, row by row: the left edge of each row after the caption's that starts with one of
/// [`RANGE_ITEMS`] (a row of wrapped presets starts after the caption), and the bar's left edge, the caption's (the
/// label "Range:", which kittest leaves out unless asked, as it labels the presets' group).
fn range_rows(h: &Harness<'static, App>) -> (Vec<f32>, f32) {
    let caption = h
        .root()
        .query_all(egui_kittest::kittest::by().label("Range:").include_labels())
        .map(|n| n.rect())
        .reduce(|a, b| if a.left() <= b.left() { a } else { b })
        .expect("the range bar's caption");
    let last = h
        .query_all_by_label("Refresh")
        .map(|n| n.rect())
        .find(|r| r.left() >= caption.left() - 1.0)
        .expect("the range bar's Refresh");
    let in_bar = |r: egui::Rect| {
        r.left() >= caption.left() - 1.0
            && r.center().y >= caption.top() - 2.0
            && r.center().y <= last.bottom()
    };
    // (rect, whether it is one of RANGE_ITEMS)
    let mut items: Vec<(egui::Rect, bool)> = h
        .query_all_by_role(egui::accesskit::Role::RadioButton)
        .map(|n| (n.rect(), false))
        .chain(
            RANGE_ITEMS
                .iter()
                .flat_map(|l| h.query_all_by_label(l))
                .map(|n| (n.rect(), true)),
        )
        .filter(|(r, _)| in_bar(*r))
        .collect();
    items.sort_by(|(a, _), (b, _)| a.center().y.total_cmp(&b.center().y));
    // Rows of items whose centres lie within 4 points of the row's first, the caption's row first.
    let mut rows: Vec<(f32, Vec<(egui::Rect, bool)>)> = vec![(caption.center().y, Vec::new())];
    for (r, item) in items {
        match rows.last_mut() {
            Some((y, row)) if (r.center().y - *y).abs() <= 4.0 => row.push((r, item)),
            _ => rows.push((r.center().y, vec![(r, item)])),
        }
    }
    let starts = rows
        .into_iter()
        .skip(1)
        .filter_map(|(_, row)| {
            row.into_iter()
                .min_by(|(a, _), (b, _)| a.left().total_cmp(&b.left()))
                .filter(|(_, item)| *item)
                .map(|(r, _)| r.left())
        })
        .collect();
    (starts, caption.left())
}

/// Item 295 (BC-2994): the range bar of Measurements and of Bottlenecks wraps between its groups without a separator
/// at the start of a row: every row after the first starts at the bar's left edge, at window widths from the
/// narrowest (640 points) to 1 600 points every 10 points, in both themes. Before, a row started 14 points in, after
/// a separator, at 660 points ("| Follow live").
#[test]
fn no_separator_starts_a_row_of_the_range_bar_at_any_width_in_both_themes() {
    for look in [DARK, LIGHT] {
        for page in ["Measurements", "Bottlenecks"] {
            let mut h = trace_harness(look);
            open(&mut h, page);
            h.run();
            let mut wrapped = 0;
            for width in (640..=1600).step_by(10) {
                h.set_size(egui::vec2(width as f32, SIZE[1]));
                h.run_steps(3);
                let (starts, left) = range_rows(&h);
                wrapped += starts.len();
                for start in starts {
                    assert!(
                        (start - left).abs() < 1.0,
                        "{page} at {width}: a row starts at {start}, the bar at {left}"
                    );
                }
            }
            assert!(wrapped > 0, "{page}: the bar never wrapped");
        }
    }
}

/// Item 296: "Add series" ends the View row: after its options, on their first row, whether they take one row (a
/// 2 000-point window) or wrap (1 280 and 640 points), and within the window, in both themes.
#[test]
fn add_series_ends_the_view_row_in_both_themes() {
    for look in [DARK, LIGHT] {
        let (mut h, _) = first_chart_alone(trace_source(), look);
        for width in [2000.0, SIZE[0], 640.0] {
            h.set_size(egui::vec2(width, SIZE[1]));
            h.run_steps(4);
            let add = h.get_by_label("Add series").rect();
            let view = h
                .get_by_role_and_label(egui::accesskit::Role::RadioGroup, "View")
                .rect();
            let first = h
                .get_by_role_and_label(egui::accesskit::Role::RadioButton, "Overview")
                .rect();
            assert!(
                (add.center().y - first.center().y).abs() < 1.0
                    && add.left() >= view.right()
                    && add.right() <= width,
                "{width}: {add:?} after {view:?}"
            );
        }
    }
}

/// Opens chart `n`'s menu and clicks `item`.
fn menu_item(h: &mut Harness<'static, App>, n: usize, item: &str) {
    h.get_by_label(&format!("Chart {n} menu")).click();
    h.run();
    h.get_by_label(item).click();
    h.run();
    h.run();
}

/// The titles of the chart nodes ("Measurements <title> chart") from the top of the page down.
fn chart_titles(h: &Harness<'static, App>) -> Vec<String> {
    let mut charts: Vec<(f32, String)> = h
        .query_all_by_label_contains("Measurements ")
        .filter_map(|n| {
            let label = n.accesskit_node().label()?;
            let title = label
                .strip_prefix("Measurements ")?
                .strip_suffix(" chart")?;
            Some((n.rect().top(), title.to_owned()))
        })
        .collect();
    charts.sort_by(|a, b| a.0.total_cmp(&b.0));
    charts.into_iter().map(|(_, t)| t).collect()
}

/// UIR-30: the default charts carry their titles; a chart moves up from its menu, in both themes.
#[test]
fn default_charts_are_titled_and_move_from_their_menu_in_both_themes() {
    for look in [DARK, LIGHT] {
        let mut h = source_harness(fixture_source(), look);
        open(&mut h, "Measurements");
        h.run();
        let titles = chart_titles(&h);
        assert_eq!(titles[..2], ["CPU load", "CPU temperatures"], "{titles:?}");
        menu_item(&mut h, 2, "Move chart 2 up");
        assert_eq!(chart_titles(&h)[..2], ["CPU temperatures", "CPU load"]);
    }
}

/// UIR-30: S, M and L set a chart's height to 120, 170 or 260 points (the time axis takes the same part of each), in
/// both themes.
#[test]
fn a_chart_takes_the_height_of_its_size_in_both_themes() {
    for look in [DARK, LIGHT] {
        let mut h = source_harness(fixture_source(), look);
        open(&mut h, "Measurements");
        // The whole chart in the window: an axis outside it is not laid out at its full thickness.
        tall(&mut h);
        let height = |h: &Harness<'static, App>| transform(h, 1).frame().height();
        let medium = height(&h);
        for (size, points) in [("L", 260.0), ("S", 120.0), ("M", 170.0)] {
            h.get_by_label(&format!("Chart 2 size {size}")).click();
            h.run();
            h.run();
            let d = height(&h) - medium;
            assert!((d - (points - 170.0)).abs() < 1.0, "{size}: {d}");
        }
    }
}

/// UIR-30: a chart is renamed from its menu, duplicated, and collapsed to its title and cursor row, in both themes.
#[test]
fn a_chart_is_renamed_duplicated_and_collapsed_in_both_themes() {
    for look in [DARK, LIGHT] {
        let mut h = source_harness(fixture_source(), look);
        open(&mut h, "Measurements");
        h.run();
        menu_item(&mut h, 2, "Rename chart 2");
        let field = "Title of chart 2:";
        h.get_by_role_and_label(egui::accesskit::Role::TextInput, field)
            .click();
        h.run();
        h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::A);
        h.run();
        h.get_by_role_and_label(egui::accesskit::Role::TextInput, field)
            .type_text("Heat");
        h.run();
        h.get_by_label("Done renaming chart 2").click();
        h.run();
        assert_eq!(chart_titles(&h)[1], "Heat");
        let before = h.query_all_by_label_contains("Remove chart").count();
        menu_item(&mut h, 2, "Duplicate chart 2");
        assert_eq!(chart_titles(&h)[1..3], ["Heat", "Heat"]);
        assert!(h.query_all_by_label_contains("Remove chart").count() > before);
        menu_item(&mut h, 2, "Collapse chart 2");
        // LD-11: gone, the pointer leaves its cursor behind (it crossed the plots on its way to the menus), so
        // the collapsed row gives each series at that second ("At ...", values or "no data"), not the last
        // values; the "Last:" form is what a page without a cursor reads (legend::cursor_row).
        h.event(egui::Event::PointerGone);
        h.run();
        let row = value_of(&h, "Measurements Heat: cursor row");
        assert!(
            row.starts_with("At ") && row.contains(": CPU package 0: Tctl, Ryzen Master SDK "),
            "{row}"
        );
        assert!(
            row.contains("CPU CCD 0: Temperature") && row.contains("CPU CCD 1: Temperature"),
            "{row}"
        );
        assert_eq!(chart_titles(&h)[1], "Heat", "the duplicate keeps its plot");
        menu_item(&mut h, 2, "Expand chart 2");
        assert_eq!(chart_titles(&h)[1..3], ["Heat", "Heat"]);
    }
}

/// UIR-21, UIR-30: "Show all sources" adds the other sources of a chart's quantities, and "One source per quantity"
/// takes them away again, in both themes.
#[test]
fn show_all_sources_adds_the_other_sources_in_both_themes() {
    for look in [DARK, LIGHT] {
        let mut h = source_harness(fixture_source(), look);
        open(&mut h, "Measurements");
        h.run();
        let pawnio = "Measurements CPU package 0: Tctl, Board sensors (PawnIO) max";
        assert!(!has_value(&h, pawnio));
        menu_item(&mut h, 2, "Show all sources in chart 2");
        assert!(has_value(&h, pawnio));
        menu_item(&mut h, 2, "One source per quantity in chart 2");
        assert!(!has_value(&h, pawnio));
        assert!(has_value(
            &h,
            "Measurements CPU package 0: Tctl, Ryzen Master SDK max"
        ));
    }
}

/// UIR-30: "Per core" shows the CPU chart as 16 small charts, one per core, and back, in both themes.
#[test]
fn per_core_shows_one_small_chart_per_core_in_both_themes() {
    for look in [DARK, LIGHT] {
        let mut h = source_harness(cpu_source(), look);
        open(&mut h, "Measurements");
        h.run();
        let cores = |h: &Harness<'static, App>| {
            h.query_all_by_label_contains("Measurements CPU load core ")
                .count()
        };
        assert_eq!(cores(&h), 0);
        assert!(h.query_by_label("Measurements CPU load chart").is_some());
        h.get_by_label("Chart 1 per core").click();
        h.run();
        h.run();
        assert_eq!(cores(&h), 16);
        for core in [0, 7, 8, 15] {
            assert!(
                h.query_by_label(&format!("Measurements CPU load core {core} chart"))
                    .is_some(),
                "core {core}"
            );
        }
        assert!(h.query_by_label("Measurements CPU load chart").is_none());
        // The legend table stays.
        assert!(h.query_by_label("Show CCD 0: Load").is_some());
        h.get_by_label("Chart 1 per core").click();
        h.run();
        h.run();
        assert_eq!(cores(&h), 0);
    }
}

/// BC-601 (HIST-ALIGN): every History plot has the same left and right edge whatever its data and whether its legend
/// table stands beside it or under it, at several window widths, in both themes. The table beside a chart was sized
/// from its own widest measure, so charts whose tables differed in width differed in plot width.
#[test]
fn every_history_plot_has_the_same_left_and_right_edges_in_both_themes() {
    type Make = fn() -> TraceSource;
    let sources: [(&str, Make); 4] = [
        ("trace", trace_source),
        ("cpu", cpu_source),
        ("long disks", long_disks_source),
        ("wide and narrow tables", wide_and_narrow_tables_source),
    ];
    for look in [DARK, LIGHT] {
        for (name, source) in sources {
            for width in [1280.0, 1560.0, 1800.0, 2400.0] {
                let mut h = source_harness(source(), look);
                open(&mut h, "Measurements");
                h.set_size(egui::vec2(width, 1600.0));
                h.run_steps(8);
                let frames = history_plot_frames(&h);
                assert!(!frames.is_empty(), "{name} at {width}: no plot");
                for f in &frames {
                    assert!(
                        (f.left() - frames[0].left()).abs() < 0.5
                            && (f.right() - frames[0].right()).abs() < 0.5,
                        "{name} at {width}: plots {frames:?}"
                    );
                }
            }
        }
    }
}

/// Two charts whose legend tables differ in width: the drives with very long names, and the memory.
fn wide_and_narrow_tables_source() -> TraceSource {
    use perfy_model::identity::EntityKey;
    use perfy_model::metrics::desc;
    use perfy_replay::scenario::{ScenarioBuilder, Signal};
    let end = trace().frames.last().expect("frames").tick;
    let start = Timestamp::from_micros((end.micros() / 1_000_000 - 100) * 1_000_000);
    let group = perfy_model::frame::GroupId(7);
    let mut b = ScenarioBuilder::new("ui_mixed_tables", "long drive names and memory", start, 100)
        .expect("scenario");
    b.group(group, 1_000_000).expect("group");
    for n in 0..5 {
        let model = format!(
            "Generic External Storage Enclosure Bridge Controller With A Very Long Model Name, Firmware Revision And Port Number {n}"
        );
        let entity = EntityKey::disk(&model, &format!("S{n}")).expect("key");
        for metric in ["disk.read.bytes", "disk.write.bytes"] {
            b.series(
                group,
                desc(metric, entity.clone(), "pdh").expect("catalogued"),
                Signal::square(1e6, 2e8, 3.0, 2.0, 0.0),
            )
            .expect("series");
        }
    }
    let memory = EntityKey::parse("mem").expect("key");
    let source = perfy_model::metrics::rows("mem.used")
        .next()
        .expect("catalogued")
        .source;
    b.series(
        group,
        desc("mem.used", memory, source).expect("catalogued"),
        Signal::constant(2e10),
    )
    .expect("series");
    TraceSource::new(b.build().expect("trace"))
}

/// `trace` with every sample mapped through `f`.
fn mapped(
    mut trace: perfy_replay::trace::Trace,
    f: impl Fn(f64) -> f64,
) -> perfy_replay::trace::Trace {
    for frame in &mut trace.frames {
        for (_, sample) in &mut frame.samples {
            sample.value = sample.value.map(&f);
        }
    }
    trace
}

/// The shape of History over `trace` at `width` points, with the pointer over the first chart when `cursor`.
fn history_shape(
    trace: perfy_replay::trace::Trace,
    look: Look,
    width: f32,
    cursor: bool,
) -> Vec<common::shape::Shape> {
    let mut h = source_harness(TraceSource::new(trace), look);
    h.set_size(egui::vec2(width, 2400.0));
    // One frame at the new width first: the side bar may become a rail (DEC-174), which moves its entries.
    h.run();
    open(&mut h, "Measurements");
    h.run();
    if cursor {
        h.event(egui::Event::PointerMoved(plot_centre(&h)));
        h.run();
    }
    common::shape::snapshot_all(&h)
}

/// BC-766 (CPU-CORE-WIDTH, the History legend): the legend tables keep their columns and rows when the values change
/// from one second to the next, with and without the pointer on a chart; the "At cursor", "Min", "Mean" and "Max"
/// cells are live cells of a fixed width, not labels that size their column to the widest text.
#[test]
fn the_history_legend_keeps_its_shape_as_values_change() {
    for look in [DARK, LIGHT] {
        for width in [1400.0, 700.0] {
            for cursor in [false, true] {
                let low = history_shape(mapped(fixture_trace(), |v| v / 10.0), look, width, cursor);
                let high = history_shape(mapped(fixture_trace(), |v| v * 1.3), look, width, cursor);
                assert!(
                    low.iter().any(|s| s.label.ends_with(" max")),
                    "legend cells in the snapshot"
                );
                assert_eq!(
                    common::shape::differences(&low, &high),
                    Vec::<String>::new(),
                    "{width} points, cursor {cursor}"
                );
            }
        }
    }
}

/// The "at cursor" cells of the legend tables, as (name, value).
fn at_cursor_cells(h: &Harness<'static, App>) -> Vec<(String, String)> {
    h.query_all_by_label_contains(" at cursor")
        .filter_map(|n| {
            let label = n.accesskit_node().label()?;
            Some((label, n.value().unwrap_or_default()))
        })
        .filter(|(l, _)| l.starts_with("Measurements ") && l.ends_with(" at cursor"))
        .collect()
}

/// LD-11: a cursor set on a chart, by a click or by pointing, stays when the pointer leaves the charts, as the one
/// "Show in Measurements" sets: the readout names its second and the legend tables keep their "At cursor" values.
/// Before, the readout kept "Cursor: hh:mm:ss" while the line went and every "At cursor" cell read "–". In both
/// themes.
#[test]
fn a_cursor_set_on_a_chart_stays_drawn_and_filled_when_the_pointer_leaves_in_both_themes() {
    for look in [DARK, LIGHT] {
        let mut h = source_harness(fixture_source(), look);
        open(&mut h, "Measurements");
        h.run();
        let frame = *transform(&h, 0).frame();
        h.event(egui::Event::PointerMoved(frame.center()));
        h.run_steps(2);
        h.event(egui::Event::PointerButton {
            pos: frame.center(),
            button: egui::PointerButton::Primary,
            pressed: true,
            modifiers: egui::Modifiers::NONE,
        });
        h.run_steps(1);
        h.event(egui::Event::PointerButton {
            pos: frame.center(),
            button: egui::PointerButton::Primary,
            pressed: false,
            modifiers: egui::Modifiers::NONE,
        });
        h.run_steps(3);
        let on_chart = at_cursor_cells(&h);
        assert!(
            on_chart.iter().any(|(_, v)| v != "\u{2013}"),
            "values at the cursor on the chart: {on_chart:?}"
        );
        let readout = value_of(&h, "Measurements cursor");
        // Away from every chart.
        h.event(egui::Event::PointerMoved(egui::pos2(2.0, 2.0)));
        h.run_steps(3);
        assert_eq!(value_of(&h, "Measurements cursor"), readout);
        assert_eq!(at_cursor_cells(&h), on_chart, "the cells keep their values");
        // The plots draw it: each chart's node names its cursor, the readout's second.
        let second = readout.trim_start_matches("Cursor: ");
        let charts: Vec<String> = h
            .query_all_by_label_contains(" chart")
            .filter(|n| {
                n.accesskit_node()
                    .label()
                    .is_some_and(|l| l.starts_with("Measurements ") && l.ends_with(" chart"))
            })
            .map(|n| n.value().unwrap_or_default())
            .collect();
        assert!(!charts.is_empty());
        for value in &charts {
            assert_eq!(value, &format!("cursor {second}"));
        }
    }
}

/// LE-12 (BC-2670): the query asks one column per physical pixel, so a 1 s series leaves empty columns between its
/// samples, and "At cursor" read "no data" at many pointer positions; it now reads the nearest sample within one
/// sample period. Swept pixel by pixel over the end of the range, where the trace has a sample every second. In both
/// themes.
#[test]
fn at_cursor_reads_a_value_at_every_pixel_where_the_series_has_samples_in_both_themes() {
    for look in [DARK, LIGHT] {
        let mut h = source_harness(fixture_source(), look);
        open(&mut h, "Measurements");
        h.run();
        let frame = *transform(&h, 0).frame();
        let mut empty = Vec::new();
        let mut cells = 0usize;
        for dx in 3..40u8 {
            let pos = egui::pos2(frame.right() - f32::from(dx), frame.center().y);
            h.event(egui::Event::PointerMoved(pos));
            h.run_steps(2);
            for (name, value) in at_cursor_cells(&h) {
                cells += 1;
                if value == "no data" {
                    empty.push((dx, name));
                }
            }
        }
        assert!(cells > 100, "{cells} cells read");
        assert!(empty.is_empty(), "{empty:?}");
    }
}

/// A SATA drive's temperature from SMART (source `ata`, read every 10 minutes): three samples 5 minutes apart in the
/// last 15 minutes of the committed trace, on the group's grid; 5 minutes are about 330 columns of a chart of 15
/// minutes.
fn smart_source() -> TraceSource {
    use perfy_model::identity::EntityKey;
    use perfy_replay::scenario::{ScenarioBuilder, Signal};
    let end = trace().frames.last().expect("frames").tick;
    let start_s = (end.micros() / 1_000_000 - 900 + 299).div_euclid(300) * 300;
    let start = Timestamp::from_micros(start_s * 1_000_000);
    let group = perfy_model::frame::GroupId(8);
    let mut b = ScenarioBuilder::new(
        "ui_smart_chart",
        "a slow source of SMART readings",
        start,
        900,
    )
    .expect("scenario");
    b.group(group, 300_000_000).expect("group");
    let drive = EntityKey::disk("Test HDD", "0000000000000011").expect("disk key");
    b.series(
        group,
        perfy_model::metrics::desc("disk.temp", drive, "ata").expect("catalogued"),
        Signal::constant(40.0),
    )
    .expect("series");
    TraceSource::new(b.build().expect("trace"))
}

/// N4-UI-05 (BC-2670): a SATA drive's temperature, read every 10 minutes, reads a value at every pointer position
/// between its two samples on "Is it running hot?" over 15 minutes; with a reach of at most 64 columns it read "no
/// data" farther than 64 pixels from a sample. Swept every 10 pixels over the 10 minutes. In both themes.
#[test]
fn a_smart_temperature_reads_a_value_between_its_samples_in_both_themes() {
    for look in [DARK, LIGHT] {
        let source = smart_source();
        let (first, last) = source.span().expect("frames");
        let mut h = source_harness(source, look);
        open(&mut h, "Measurements");
        h.run();
        h.get_by_label("Is it running hot?").click();
        h.run();
        h.run();
        let plot = transform(&h, 0);
        let frame = *plot.frame();
        let x_of = |t: Timestamp| {
            plot.position_from_point(&egui_plot::PlotPoint::new(t.micros() as f64 / 1e6, 0.0))
                .x
        };
        let mut empty = Vec::new();
        let mut cells = 0usize;
        let mut x = x_of(first).ceil() + 1.0;
        while x < x_of(last).min(frame.right()) - 1.0 {
            h.event(egui::Event::PointerMoved(egui::pos2(x, frame.center().y)));
            h.run_steps(2);
            for (name, value) in at_cursor_cells(&h) {
                if name.contains("Test HDD") {
                    cells += 1;
                    if value == "no data" {
                        empty.push(x);
                    }
                }
            }
            x += 10.0;
        }
        assert!(cells > 10, "{cells} cells read");
        assert!(empty.is_empty(), "{} of {cells}: {empty:?}", empty.len());
    }
}

/// Item 585 (BC-3546, BC-977): a block of the processors' Load whose stored data do not decode (a service of protocol
/// 11 answers its time as a gap of no data and as a span not read) is told apart from time without data: the CPU load
/// chart's gap line counts it as "1 not read (30 s)" beside the "no data" of the chart's start, and the Load's value at
/// a cursor inside it reads "not read (the stored data do not decode, ...)", in both themes. Before, it was one more
/// "no data" in the line and "no data (no data ...)" at the cursor, as a service of protocol 10 still gives it.
#[test]
fn a_block_that_does_not_decode_is_named_not_read_on_its_chart_in_both_themes() {
    let trace = fixture_trace();
    let first = trace.frames.first().expect("frames").tick;
    let at = |s: i64| first.checked_add_micros(s * 1_000_000).expect("in range");
    let busy = trace
        .header
        .series
        .iter()
        .find(|s| s.desc.key.metric.as_str() == "cpu.busy")
        .expect("cpu.busy")
        .id;
    let mut holed = trace.clone();
    for frame in &mut holed.frames {
        if frame.tick >= at(30) && frame.tick < at(60) {
            frame.samples.retain(|(id, _)| *id != busy);
        }
    }
    let gap = perfy_wire::ui::Gap {
        from: at(30),
        to: at(60),
        reason: perfy_wire::ui::GapReason::Unknown,
    };
    let span = perfy_wire::timeline::NotReadSpan {
        from: at(30),
        to: at(60),
        cause: perfy_wire::timeline::NotReadCause::Undecodable,
    };
    let older = || TraceSource::new(holed.clone()).with_gap(busy, gap);
    for look in [DARK, LIGHT] {
        let read = |source: TraceSource| {
            let mut h = source_harness(source, look);
            open(&mut h, "Measurements");
            h.run();
            let line = value_of(&h, "Measurements CPU load: gaps");
            let p = transform(&h, 0)
                .position_from_point(&egui_plot::PlotPoint::new(x_of(at(45)), 50.0));
            h.event(egui::Event::PointerMoved(p));
            h.run_steps(2);
            (
                line,
                value_of(&h, "Measurements CPU package 0: Load at cursor"),
            )
        };
        let (line, load) = read(older().with_series_not_read(busy, span));
        assert!(line.starts_with("Gaps in range: 1 no data ("), "{line}");
        assert!(line.ends_with(", 1 not read (30\u{a0}s)"), "{line}");
        assert!(
            load.starts_with("not read (the stored data do not decode, "),
            "{load}"
        );
        let (line, load) = read(older());
        assert!(line.starts_with("Gaps in range: 2 no data ("), "{line}");
        assert!(!line.contains("not read"), "{line}");
        assert!(load.starts_with("no data"), "{load}");
    }
}

/// Item 585 (AGENTS.md section 15): not-read spans as no service sends them (reversed, empty, overlapping, outside the
/// range, at absurd times, a thousand of them, with any count left out) keep every chart of Measurements drawing, with
/// no failure notice, in both themes.
#[test]
fn hostile_not_read_spans_keep_the_charts_drawing() {
    let trace = fixture_trace();
    let first = trace.frames.first().expect("frames").tick;
    let last = trace.frames.last().expect("frames").tick;
    let ids: Vec<perfy_model::identity::SeriesId> =
        trace.header.series.iter().map(|s| s.id).collect();
    perfy_testkit::check("history-hostile-chart-not-read", 6, |rng, case| {
        let look = if rng.chance(0.5) { DARK } else { LIGHT };
        let left_out = common::hostile::not_read_left_out(rng);
        let source = common::hostile::not_read(rng, Some((first, last)))
            .into_iter()
            .fold(TraceSource::new(trace.clone()), |s, span| {
                let id = ids[rng.below(ids.len() as u64) as usize];
                s.with_series_not_read(id, span)
            })
            .with_series_not_read_as_sent(left_out);
        let mut h = source_harness(source, look);
        open(&mut h, "Measurements");
        h.run();
        let p = transform(&h, 0).position_from_point(&egui_plot::PlotPoint::new(
            x_of(first.checked_add_micros(45_000_000).unwrap_or(first)),
            50.0,
        ));
        h.event(egui::Event::PointerMoved(p));
        h.run_steps(2);
        let faults = h.state().faults_on(perfy::ui::app::Page::History).len();
        if faults > 0 {
            return Err(format!("case {case}: {faults} failure notices"));
        }
        if history_plot_frames(&h).is_empty() {
            return Err(format!("case {case}: no chart"));
        }
        Ok(())
    });
}
