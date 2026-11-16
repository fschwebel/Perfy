//! The time column of Measurements (DEC-214 step 5, item 293) through AccessKit and egui_plot's memory, in dark and
//! light themes: every chart's plot starts and ends at the same x, whether it is in view or not, so that the column
//! stays where it is when the page is scrolled; with no data and with absurd values it stays finite and bounded.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use common::*;
use eframe::egui;
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use perfy::ui::app::App;
use perfy::ui::source::trace::TraceSource;
use perfy_model::time::Timestamp;

/// The window widths of the tests: the narrowest window, a 1 920-pixel screen at 175 % and the review's captures.
const WIDTHS: [f32; 3] = [640.0, 1090.0, 2213.0];

/// The window height: short enough that the last chart is out of view at the top of the page.
const HEIGHT: f32 = 640.0;

/// The last 100 s of the committed trace: the CPU package at 40 % Load, 20 GB of memory used and a drive reading
/// 4 GB/s. The default charts are CPU load (marks up to "100 %"), Memory ("15 GiB") and, last, Disk throughput
/// ("4 000 MB/s"), whose marks are the widest.
fn column_trace() -> perfy_replay::trace::Trace {
    use perfy_model::identity::EntityKey;
    use perfy_model::metrics::{desc, rows};
    use perfy_replay::scenario::{ScenarioBuilder, Signal};
    let end = trace().frames.last().expect("frames").tick;
    let start = Timestamp::from_micros((end.micros() / 1_000_000 - 100) * 1_000_000);
    let group = perfy_model::frame::GroupId(7);
    let mut b = ScenarioBuilder::new(
        "ui_time_column",
        "charts of narrow and wide marks",
        start,
        100,
    )
    .expect("scenario");
    b.group(group, 1_000_000).expect("group");
    let drive = EntityKey::disk("Test NVMe 4TB", "S1").expect("key");
    let series = [
        ("cpu.busy", EntityKey::cpu_package(0), "pdh-cpu", 0.4),
        ("mem.used", EntityKey::memory(), "", 2.0e10),
        ("disk.read.bytes", drive.clone(), "pdh", 4.0e9),
        ("disk.write.bytes", drive, "pdh", 1.0e8),
    ];
    for (metric, entity, source, value) in series {
        let source = if source.is_empty() {
            rows(metric).next().expect("catalogued").source
        } else {
            source
        };
        b.series(
            group,
            desc(metric, entity, source).expect("catalogued"),
            Signal::constant(value),
        )
        .expect("series");
    }
    b.build().expect("trace")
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

/// Measurements over `trace` in a window `width` points wide, at the top of the page.
fn page(trace: perfy_replay::trace::Trace, look: Look, width: f32) -> Harness<'static, App> {
    let mut h = source_harness(TraceSource::new(trace), look);
    h.set_size(egui::vec2(width, HEIGHT));
    h.run();
    open(&mut h, "Measurements");
    h.run_steps(6);
    h
}

/// The left edge of the page: its heading's.
fn page_left(h: &Harness<'static, App>) -> f32 {
    h.get_by_role_and_label(egui::accesskit::Role::Label, "Measurements")
        .rect()
        .left()
}

/// The plot frame of the chart titled `title`.
fn frame_of(h: &Harness<'static, App>, title: &str) -> egui::Rect {
    h.get_by_label(&format!("Measurements {title} chart"))
        .rect()
}

/// Asserts that every plot of the page has the left and right edges of `expected`, and returns them.
fn assert_one_column(
    h: &Harness<'static, App>,
    expected: Option<(f32, f32)>,
    what: &str,
) -> (f32, f32) {
    let frames = history_plot_frames(h);
    assert!(frames.len() >= 3, "{what}: {frames:?}");
    let (left, right) = expected.unwrap_or((frames[0].left(), frames[0].right()));
    for f in &frames {
        assert!(
            f.is_finite() && (f.left() - left).abs() < 0.5 && (f.right() - right).abs() < 0.5,
            "{what}: plots {frames:?}, expected {left} to {right}"
        );
    }
    (left, right)
}

/// The texts painted left of `frame`, right-aligned at most 12 points from it beside it: its value marks, with
/// their rectangles.
fn left_marks(h: &Harness<'static, App>, frame: egui::Rect) -> Vec<(String, egui::Rect)> {
    h.output()
        .shapes
        .iter()
        .filter_map(|c| match &c.shape {
            egui::Shape::Text(t) => {
                let r = t.visual_bounding_rect();
                let beside = r.right() <= frame.left() + 0.5
                    && r.right() >= frame.left() - 12.0
                    && frame.y_range().expand(12.0).contains(r.center().y);
                beside.then(|| (t.galley.text().to_owned(), r))
            }
            _ => None,
        })
        .collect()
}

/// Item 293 (E2 of the review, BC-601): at the top of the page, with the disk chart and its widest marks
/// ("4 000 MB/s") out of view, every plot already has the left and right edges it keeps once the page is scrolled to
/// that chart; its marks fit the column. Before, the column was the widest axis egui_plot had measured in view: 64
/// points at the top, wider once the disk chart came into view. At 640, 1 090 and 2 213 points, in both themes.
#[test]
fn the_time_column_stays_when_the_page_scrolls_in_both_themes() {
    for look in [DARK, LIGHT] {
        for width in WIDTHS {
            let mut h = page(column_trace(), look, width);
            let what = format!("{width} points, {:?}", look.theme);
            let disk = frame_of(&h, "Disk throughput");
            assert!(
                disk.top() > HEIGHT,
                "{what}: the disk chart is in view: {disk:?}"
            );
            let top = assert_one_column(&h, None, &what);
            h.get_by_label("Measurements Disk throughput chart")
                .scroll_to_me();
            h.run_steps(6);
            let disk = frame_of(&h, "Disk throughput");
            assert!(disk.bottom() <= HEIGHT, "{what}: not scrolled: {disk:?}");
            assert_one_column(&h, Some(top), &format!("{what}, scrolled"));
            // The disk chart's marks, the widest, end before its plot and start in the page.
            let marks = left_marks(&h, disk);
            assert!(
                marks.iter().any(|(t, _)| t.contains("MB/s")),
                "{what}: {marks:?}"
            );
            let left = page_left(&h);
            for (text, r) in &marks {
                assert!(
                    r.left() >= left - 0.5,
                    "{what}: {text} from {} before the page at {left}",
                    r.left()
                );
            }
        }
    }
}

/// The fixture trace without its frame-timing samples: its Frame rate chart has no data in the range.
fn without_frames() -> perfy_replay::trace::Trace {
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
    trace
}

/// Asserts that the page over `trace` has one finite column at every width, bounded: the plots start 64 to 200 points
/// after the page's left edge.
fn assert_bounded_column(name: &str, trace: &perfy_replay::trace::Trace, look: Look) {
    for width in WIDTHS {
        let h = page(trace.clone(), look, width);
        let what = format!("{name} at {width} points, {:?}", look.theme);
        // The page's guard (BC-760) did not have to catch a failure: every chart is drawn.
        assert!(
            h.query_by_label_contains("could not be drawn").is_none(),
            "{what}: the page failed"
        );
        let (left, right) = assert_one_column(&h, None, &what);
        let page = page_left(&h);
        assert!(
            left - page >= 64.0 - 0.5 && left - page <= 200.0 + 0.5,
            "{what}: the column starts {} points after the page",
            left - page
        );
        assert!(right > left, "{what}");
    }
}

/// Item 293, AGENTS.md section 15: with absurd values (every sample times 1e30, or times -1e30: marks wider than a
/// gutter holds, and charts of no height at that magnitude, BC-2962) every chart is drawn and the column stays finite,
/// the same for every plot and bounded, at 640, 1 090 and 2 213 points; one sign in each theme.
#[test]
fn absurd_values_keep_a_finite_bounded_column_in_both_themes() {
    assert_bounded_column("huge", &mapped(fixture_trace(), |v| v * 1e30), DARK);
    assert_bounded_column(
        "huge negative",
        &mapped(fixture_trace(), |v| -v * 1e30),
        LIGHT,
    );
}

/// Item 293, LA-02: with a chart without data (the frame rate of a trace without frame timing) the column stays
/// finite, the same for every plot and bounded, at 640, 1 090 and 2 213 points, in both themes.
#[test]
fn a_chart_without_data_keeps_a_finite_bounded_column_in_both_themes() {
    for look in [DARK, LIGHT] {
        assert_bounded_column("no data", &without_frames(), look);
    }
}
