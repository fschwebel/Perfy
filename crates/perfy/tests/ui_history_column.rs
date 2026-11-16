//! The time column of Measurements (DEC-214 step 5, item 293) through AccessKit and egui_plot's memory, in dark and
//! light themes: every chart's plot, the estimated wall power chart's included (item 294), starts and ends at the
//! same x, whether it is in view or not, so that the column stays where it is when the page is scrolled; with no data
//! and with absurd values it stays finite and bounded.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use common::*;
use eframe::egui;
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use perfy::ui::app::App;
use perfy::ui::prefs::PrefsStore;
use perfy::ui::source::session::InlineFeed;
use perfy::ui::source::trace::TraceSource;
use perfy_model::identity::EntityKey;
use perfy_model::time::Timestamp;

/// The window widths of the tests: the narrowest window, a 1 920-pixel screen at 175 % and the review's captures.
const WIDTHS: [f32; 3] = [640.0, 1090.0, 2213.0];

/// The window height: short enough that the last chart is out of view at the top of the page.
const HEIGHT: f32 = 640.0;

/// The source of `metric` in the scenarios: `source`, else the catalogue's first.
fn source_of<'a>(metric: &str, source: &'a str) -> &'a str {
    if source.is_empty() {
        perfy_model::metrics::rows(metric)
            .next()
            .expect("catalogued")
            .source
    } else {
        source
    }
}

/// The last 100 s of the committed trace with `series` (metric, entity, source or "" for the catalogue's first, and
/// a constant value).
fn scenario(
    name: &'static str,
    series: Vec<(&str, EntityKey, &str, f64)>,
) -> perfy_replay::trace::Trace {
    use perfy_model::metrics::desc;
    use perfy_replay::scenario::{ScenarioBuilder, Signal};
    let end = trace().frames.last().expect("frames").tick;
    let start = Timestamp::from_micros((end.micros() / 1_000_000 - 100) * 1_000_000);
    let group = perfy_model::frame::GroupId(7);
    let mut b = ScenarioBuilder::new(name, "constant series", start, 100).expect("scenario");
    b.group(group, 1_000_000).expect("group");
    for (metric, entity, source, value) in series {
        b.series(
            group,
            desc(metric, entity, source_of(metric, source)).expect("catalogued"),
            Signal::constant(value),
        )
        .expect("series");
    }
    b.build().expect("trace")
}

/// The last 100 s of the committed trace: the CPU package at 40 % Load, 20 GB of memory used and a drive reading
/// 4 GB/s. The default charts are CPU load (marks up to "100 %"), Memory ("15 GiB") and, last, Disk throughput
/// ("4 000 MB/s"), whose marks are the widest.
fn column_trace() -> perfy_replay::trace::Trace {
    let drive = EntityKey::disk("Test NVMe 4TB", "S1").expect("key");
    scenario(
        "ui_time_column",
        vec![
            ("cpu.busy", EntityKey::cpu_package(0), "pdh-cpu", 0.4),
            ("mem.used", EntityKey::memory(), "", 2.0e10),
            ("disk.read.bytes", drive.clone(), "pdh", 4.0e9),
            ("disk.write.bytes", drive, "pdh", 1.0e8),
        ],
    )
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

/// The stored key of a series (UIR-37): "metric entity source", with the catalogue's first source of the metric.
fn stored(metric: &str, entity: &EntityKey) -> String {
    format!("{metric} {} {}", entity.as_str(), source_of(metric, ""))
}

/// Measurements over `trace` with `charts` (their series by stored key) stored in the window's preferences under
/// `dir`, as a former session leaves them, in a window `width` points wide, at the top of the page.
fn stored_page(
    trace: perfy_replay::trace::Trace,
    charts: &[Vec<String>],
    look: Look,
    width: f32,
    dir: &TempDir,
) -> Harness<'static, App> {
    let path = dir.0.join("Perfy").join("ui.toml");
    std::fs::create_dir_all(path.parent().expect("folder")).expect("folder");
    let mut text = format!("[history]\ncharts = {}\n", charts.len());
    for (i, chart) in charts.iter().enumerate() {
        let series: Vec<String> = chart.iter().map(|s| format!("\"{s}\"")).collect();
        text.push_str(&format!("chart_{i} = [{}]\n", series.join(", ")));
    }
    std::fs::write(&path, text).expect("stored charts");
    let feed = Box::new(InlineFeed::new(TraceSource::new(trace)));
    let mut h = harness(app(feed, look, Some(PrefsStore::at(&path)), None));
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

/// The stored key of the estimated wall power chart (DEC-214, `prefs::SeriesRef::wall_power`).
const WALL_POWER: &str = "power.wall window estimate";

/// Item 294 with item 293 (DEC-214 step 5, BC-2964): the estimated wall power chart stands in the page's time
/// column. On a page of the CPU package's Load ("100 %"), its Tctl and, last, the power chart of a 1 900 W package
/// and four 1 900 W graphics cards, whose marks ("10 000 W") are the widest: at the top of the page, with the power
/// chart out of view, every plot, the power chart's included, already has the left and right edges it keeps once
/// the page is scrolled to that chart, and the power chart's marks end before its plot and start in the page.
/// Before, the column's pre-pass read the series answers only and skipped the power chart: the column was the
/// least one and "10 000 W" started 4 points before the page. At 640, 1 090 and 2 213 points, in both themes.
#[test]
fn the_power_chart_stands_in_the_time_column_in_both_themes() {
    let package = EntityKey::cpu_package(0);
    let mut series = vec![
        ("cpu.ppt", package.clone(), "", 1900.0),
        ("cpu.busy", package.clone(), "", 0.4),
        ("cpu.tctl", package.clone(), "", 45.0),
    ];
    for card in ["0008", "0010", "0018", "0020"] {
        let pnp = format!("PCI\\VEN_1002&DEV_7550&SUBSYS_0&REV_C0\\4&0&0&{card}");
        series.push((
            "gpu.power.board",
            EntityKey::gpu(&pnp).expect("key"),
            "",
            1900.0,
        ));
    }
    let trace = scenario("ui_power_column", series);
    let charts = [
        vec![stored("cpu.busy", &package)],
        vec![stored("cpu.tctl", &package)],
        vec![WALL_POWER.to_owned()],
    ];
    let title = perfy::ui::pages::history::POWER_TITLE;
    for look in [DARK, LIGHT] {
        for width in WIDTHS {
            let dir = TempDir::new("power-column");
            let mut h = stored_page(trace.clone(), &charts, look, width, &dir);
            h.run_steps(6);
            let what = format!("{width} points, {:?}", look.theme);
            let power = frame_of(&h, title);
            assert!(
                power.top() > HEIGHT,
                "{what}: the power chart is in view: {power:?}"
            );
            let top = assert_one_column(&h, None, &what);
            h.get_by_label(&format!("Measurements {title} chart"))
                .scroll_to_me();
            h.run_steps(6);
            let power = frame_of(&h, title);
            assert!(power.bottom() <= HEIGHT, "{what}: not scrolled: {power:?}");
            assert_one_column(&h, Some(top), &format!("{what}, scrolled"));
            let marks = left_marks(&h, power);
            assert!(
                marks.iter().any(|(t, _)| t.ends_with("\u{a0}W")),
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

/// Asserts that the page of `h` draws every chart and has one finite column, bounded: the plots start 64 to 200 points
/// after the page's left edge.
fn assert_bounded(h: &Harness<'static, App>, what: &str) {
    // The page's guard (BC-760) did not have to catch a failure: every chart is drawn.
    assert!(
        h.query_by_label_contains("could not be drawn").is_none(),
        "{what}: the page failed"
    );
    let (left, right) = assert_one_column(h, None, what);
    let page = page_left(h);
    assert!(
        left - page >= 64.0 - 0.5 && left - page <= 200.0 + 0.5,
        "{what}: the column starts {} points after the page",
        left - page
    );
    assert!(right > left, "{what}");
}

/// Asserts that the page over `trace` has one finite column at every width, bounded ([`assert_bounded`]).
fn assert_bounded_column(name: &str, trace: &perfy_replay::trace::Trace, look: Look) {
    for width in WIDTHS {
        let h = page(trace.clone(), look, width);
        assert_bounded(&h, &format!("{name} at {width} points, {:?}", look.theme));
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

/// BC-2962, AGENTS.md section 15: charts of two units stored by a former session, PPT with Tctl and Tctl with the CPU
/// package's Load, whose Tctl reads `f32::MAX` in every column, are drawn with both axes, and the column stays finite,
/// the same for every plot and bounded, at 640, 1 090 and 2 213 points, in both themes. Before, the flat range of the
/// °C axis had no height at that magnitude and the exponent of its step overflowed: the page's guard caught the panic
/// and Measurements "could not be drawn".
#[test]
fn two_unit_charts_of_a_flat_absurd_value_keep_a_finite_bounded_column_in_both_themes() {
    let package = EntityKey::cpu_package(0);
    let trace = scenario(
        "ui_two_units_absurd",
        vec![
            ("cpu.ppt", package.clone(), "", 80.0),
            ("cpu.tctl", package.clone(), "", f64::from(f32::MAX)),
            ("cpu.busy", package.clone(), "", 0.4),
            ("mem.used", EntityKey::memory(), "", 2.0e10),
        ],
    );
    let (ppt, tctl, load) = (
        stored("cpu.ppt", &package),
        stored("cpu.tctl", &package),
        stored("cpu.busy", &package),
    );
    let charts = [
        vec![ppt, tctl.clone()],
        vec![tctl, load],
        vec![stored("mem.used", &EntityKey::memory())],
    ];
    for look in [DARK, LIGHT] {
        for width in WIDTHS {
            let dir = TempDir::new("two-units-absurd");
            let h = stored_page(trace.clone(), &charts, look, width, &dir);
            let what = format!("two units at {width} points, {:?}", look.theme);
            assert_bounded(&h, &what);
            assert_eq!(
                h.query_all_by_label_contains(": right axis").count(),
                2,
                "{what}: both charts keep their right axis"
            );
        }
    }
}

/// Item 293, LA-02: with a chart without data (the frame rate of a trace without frame timing) the column stays
/// finite, the same for every plot and bounded, at 640, 1 090 and 2 213 points, in both themes.
#[test]
fn a_chart_without_data_keeps_a_finite_bounded_column_in_both_themes() {
    for look in [DARK, LIGHT] {
        assert_bounded_column("no data", &without_frames(), look);
    }
}
