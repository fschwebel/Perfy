//! Behaviour tests of History through AccessKit, in dark and light themes: the per-series summaries with gap causes,
//! range presets and chart removal on the recorded E2E trace; and the vendor sources (M5.13): the default temperature
//! and frame-rate charts, a series added from the picker, units in the summaries, and a gap where a source stopped,
//! with the vendor-source fixture of `perfy::ui::fixture` as the data.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use common::*;
use eframe::egui;
use egui_kittest::kittest::{NodeT, Queryable};
use perfy::ui::pages::history::GAPS_NAME;
use perfy::ui::source::trace::TraceSource;
use perfy_model::identity::SeriesId;
use perfy_replay::trace::Trace;
use perfy_wire::ui::{Gap, GapReason};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

/// The id of the series of `metric` from `source` in `trace`.
fn id_of(trace: &Trace, metric: &str, source: &str) -> SeriesId {
    trace
        .header
        .series
        .iter()
        .find(|s| s.desc.key.metric.as_str() == metric && s.desc.key.source.as_str() == source)
        .unwrap_or_else(|| panic!("{metric} from {source}"))
        .id
}

/// The values of a series in the History range: ranges end at the clock (UIR-07), and at least 1 s after the
/// newest tick, so the whole trace is in the range.
fn range_values(trace: &Trace, id: SeriesId) -> Vec<f32> {
    trace
        .frames
        .iter()
        .flat_map(|f| f.samples.iter())
        .filter(|(sid, s)| *sid == id && s.value.is_some())
        .map(|(_, s)| s.value.unwrap_or_default() as f32)
        .collect()
}

/// `min` and `max` of a series over the History range, formatted as History does (f32 envelopes).
fn expected_min_max(trace: &Trace, id: SeriesId, look: Look) -> (String, String) {
    let info = trace.header.series(id).expect("series");
    let values = range_values(trace, id);
    let p = profile(look);
    let q = |v: f32| p.quantity(info.desc.unit, info.desc.key.metric.as_str(), f64::from(v));
    let min = values.iter().copied().fold(f32::INFINITY, f32::min);
    let max = values.iter().copied().fold(f32::NEG_INFINITY, f32::max);
    (q(min), q(max))
}

/// The `min` and `max` cells of a legend-table row (UIR-14).
fn min_max(
    h: &egui_kittest::Harness<'static, perfy::ui::app::App>,
    caption: &str,
) -> (String, String) {
    (
        value_of(h, &format!("Measurements {caption} min")),
        value_of(h, &format!("Measurements {caption} max")),
    )
}

#[test]
fn temperatures_and_the_frame_rate_are_charted_by_default_in_both_themes() {
    let trace = fixture_trace();
    for look in [DARK, LIGHT] {
        let mut h = source_harness(fixture_source(), look);
        open(&mut h, "Measurements");
        h.run();
        let gpu = h
            .state()
            .model
            .series
            .values()
            .find(|s| s.desc.key.source.as_str() == "adlx")
            .expect("adlx")
            .entity_label
            .clone();
        for (name, metric, source) in [
            ("CPU package 0: Tctl, Ryzen Master SDK", "cpu.tctl", "rmsdk"),
            (&format!("{gpu}: Edge temperature"), "gpu.temp", "adlx"),
            (
                &format!("{gpu}: Hotspot temperature"),
                "gpu.temp.hotspot",
                "adlx",
            ),
            ("System: Frame rate", "frame.fps", "presentmon"),
        ] {
            assert_eq!(
                min_max(&h, name),
                expected_min_max(&trace, id_of(&trace, metric, source), look),
                "{name}"
            );
        }
        assert!(value_of(&h, "Measurements CPU CCD 1: Temperature max").contains("\u{a0}°C"));
        // UIR-21: one source per quantity, the one Now shows; PawnIO's Tctl is not charted by default.
        assert!(!has_value(
            &h,
            "Measurements CPU package 0: Tctl, Board sensors (PawnIO) max"
        ));
        assert!(value_of(&h, "Measurements System: Frame rate max").contains("\u{a0}fps"));
    }
}

/// Opens the series picker from "Add series" and searches `words`.
fn search(h: &mut egui_kittest::Harness<'static, perfy::ui::app::App>, words: &str) {
    if h.query_by_label("Search:").is_none() {
        h.get_by_label("Add series").click();
        h.run();
        h.run();
    }
    retype(h, "Search:", words);
    h.run();
}

/// Checks the picker's check box `name`.
fn tick(h: &mut egui_kittest::Harness<'static, perfy::ui::app::App>, name: &str) {
    h.get_by_role_and_label(egui::accesskit::Role::CheckBox, name)
        .scroll_to_me();
    h.run();
    h.get_by_role_and_label(egui::accesskit::Role::CheckBox, name)
        .click();
    h.run();
}

/// Clicks the picker's "Add n series".
fn add(h: &mut egui_kittest::Harness<'static, perfy::ui::app::App>, n: usize) {
    let text = if n == 1 {
        "Add 1 series".to_owned()
    } else {
        format!("Add {n} series")
    };
    h.get_by_label(&text).click();
    h.run();
    h.run();
    h.run();
}

#[test]
fn a_vendor_series_is_added_from_the_picker_with_its_unit() {
    let trace = fixture_trace();
    let mut h = source_harness(fixture_source(), LIGHT);
    open(&mut h, "Measurements");
    assert!(!has_value(&h, "Measurements Kraken: Pump max"));
    search(&mut h, "kraken pump");
    tick(&mut h, "Kraken: Pump (rpm)");
    add(&mut h, 1);
    let pump = min_max(&h, "Kraken: Pump");
    assert_eq!(
        pump,
        expected_min_max(&trace, id_of(&trace, "cooler.pump.speed", "kraken"), LIGHT)
    );
    assert!(pump.1.contains("\u{a0}rpm"), "{pump:?}");
}

/// H2-08: the series list of the picker takes the height of its window; it was a fixed 380 points (about 18 rows).
/// In a tall screen the list, measured from the Target row to the "Add 0 series" button, is taller. In both themes.
/// 284: the picker is a dialog closed by its X: it has no collapse toggle (egui names a window's toggle "Hide" while
/// the window is open), and the X closes it.
#[test]
fn the_picker_cannot_be_collapsed_and_closes_with_its_x() {
    for look in [DARK, LIGHT] {
        let mut h = source_harness(fixture_source(), look);
        open(&mut h, "Measurements");
        h.get_by_label("Add series").click();
        h.run();
        h.run();
        assert!(h.query_by_label("Search:").is_some(), "the picker is open");
        assert!(
            h.query_by_role_and_label(egui::accesskit::Role::Button, "Hide")
                .is_none(),
            "the picker has a collapse toggle"
        );
        h.get_by_label("Close window").click();
        h.run();
        h.run();
        assert!(
            h.query_by_label("Search:").is_none(),
            "the X did not close it"
        );
    }
}

#[test]
fn the_picker_list_is_taller_than_the_old_fixed_height_in_a_big_window() {
    for look in [DARK, LIGHT] {
        let mut h = source_harness(fixture_source(), look);
        open(&mut h, "Measurements");
        tall(&mut h);
        h.get_by_label("Add series").click();
        h.run();
        h.run();
        let top = h.get_by_label("Target:").rect().bottom();
        let bottom = h.get_by_label("Add 0 series").rect().top();
        assert!(
            bottom - top > 400.0,
            "the list is {} points high",
            bottom - top
        );
    }
}

#[test]
fn the_picker_lists_the_vendor_series_by_section_with_their_units() {
    let mut h = source_harness(fixture_source(), DARK);
    open(&mut h, "Measurements");
    for (words, section, item) in [
        (
            "fan0 duty",
            "Board and fans",
            "Board fan0 (CPU_FAN1): Duty (%)",
        ),
        ("pump", "Cooler", "Kraken: Pump (rpm)"),
        ("p99", "Frame timing", "System: Frame time p99 (ms)"),
        ("frame rate", "Frame timing", "System: Frame rate (fps)"),
        ("game mode", "Session", "System: Game Mode"),
        ("ppt", "CPU", "CPU package 0: PPT (W)"),
        ("tdc", "CPU", "CPU package 0: TDC (A)"),
        ("core voltage", "CPU", "CPU package 0: Core voltage (V)"),
        ("dimm 0x51", "Memory", "DIMM 0x51: Temperature (°C)"),
    ] {
        search(&mut h, words);
        assert!(h.query_all_by_label(section).next().is_some(), "{section}");
        assert!(
            h.query_by_role_and_label(egui::accesskit::Role::CheckBox, item)
                .is_some(),
            "{item}"
        );
    }
    search(&mut h, "vram used");
    let gpu_vram = h
        .query_all_by_label_contains(": VRAM used (MiB, GiB)")
        .count();
    assert_eq!(gpu_vram, 1);
}

/// Item 300 (BC-286): the picker leaves out the board inputs that are not connected, the inputs without a name in the
/// board's profile that read exactly 0 over the 15 minutes (temp4 and temp7 of the fixture's NCT6687D-R), as Now and
/// Components leave them out; it keeps the connected inputs and a named header that reads 0 (a fan stopped), in both
/// themes. Before, it listed temp4 to temp15 of an NCT6687D-R board, always 0.
#[test]
fn the_picker_leaves_out_the_unconnected_board_inputs_in_both_themes() {
    for look in [DARK, LIGHT] {
        let mut h = source_harness(fixture_source(), look);
        open(&mut h, "Measurements");
        let boxes = |h: &egui_kittest::Harness<'static, perfy::ui::app::App>| -> Vec<String> {
            h.query_all_by_role(egui::accesskit::Role::CheckBox)
                .filter_map(|n| n.accesskit_node().label())
                .collect()
        };
        search(&mut h, "board temperature");
        let temperatures = boxes(&h);
        assert!(
            temperatures
                .iter()
                .any(|b| b == "Board temp0 (CPU): Temperature (°C)"),
            "{temperatures:?}"
        );
        for input in ["temp4", "temp7"] {
            assert!(
                !temperatures.iter().any(|b| b.contains(input)),
                "{input}: {temperatures:?}"
            );
        }
        search(&mut h, "fan2");
        let fans = boxes(&h);
        assert!(
            fans.iter()
                .any(|b| b.starts_with("Board fan2 (SYS_FAN1): Speed")),
            "{fans:?}"
        );
    }
}

/// UIR-31: the search matches words in any order in the series' names, units and sources: "gpu hot" finds the
/// hotspot temperature and leaves out the CPU, in both themes.
#[test]
fn gpu_hot_finds_the_hotspot_temperature_in_both_themes() {
    for look in [DARK, LIGHT] {
        let mut h = source_harness(fixture_source(), look);
        open(&mut h, "Measurements");
        search(&mut h, "gpu hot");
        let hits: Vec<String> = h
            .query_all_by_role(egui::accesskit::Role::CheckBox)
            .filter_map(|n| n.accesskit_node().label())
            .filter(|l| l.ends_with(" (°C)"))
            .collect();
        assert!(
            hits.iter().any(|l| l.contains(": Hotspot temperature")),
            "{hits:?}"
        );
        assert!(hits.iter().all(|l| l.contains("Hotspot")), "{hits:?}");
        search(&mut h, "HOT gpu");
        assert!(
            h.query_by_label_contains(": Hotspot temperature (°C)")
                .is_some()
        );
    }
}

/// 285: the picker's search reads synonyms: "processor" lists the CPU's series and no GPU series, "storage" the
/// drives' series (the "Disks" section, a plural).
#[test]
fn the_picker_search_reads_synonyms() {
    let mut h = source_harness(fixture_source(), DARK);
    open(&mut h, "Measurements");
    search(&mut h, "processor");
    let hits: Vec<String> = h
        .query_all_by_role(egui::accesskit::Role::CheckBox)
        .filter_map(|n| n.accesskit_node().label())
        .collect();
    assert!(
        hits.iter().any(|l| l.starts_with("CPU package 0")),
        "{hits:?}"
    );
    assert!(hits.iter().all(|l| !l.starts_with("GPU")), "{hits:?}");
    search(&mut h, "storage");
    let hits: Vec<String> = h
        .query_all_by_role(egui::accesskit::Role::CheckBox)
        .filter_map(|n| n.accesskit_node().label())
        .collect();
    assert!(
        hits.iter()
            .any(|l| l.starts_with("WD_BLACK SN850X 4000GB: Read")),
        "{hits:?}"
    );
    assert!(hits.iter().all(|l| !l.starts_with("CPU")), "{hits:?}");
}

/// UIR-31: three checked series go to one new chart, with their limits, in both themes.
#[test]
fn three_checked_series_go_to_one_chart_in_both_themes() {
    for look in [DARK, LIGHT] {
        let mut h = source_harness(fixture_source(), look);
        open(&mut h, "Measurements");
        let before = h.query_all_by_label_contains("Remove chart").count();
        search(&mut h, "cpu package");
        for name in [
            "CPU package 0: PPT (W)",
            "CPU package 0: TDC (A)",
            "CPU package 0: EDC (A)",
        ] {
            tick(&mut h, name);
        }
        add(&mut h, 3);
        assert!(h.query_by_label("Search:").is_none(), "the picker closes");
        // The new chart is the last one: scroll it into view.
        h.get_by_label(&format!("Remove chart {}", before + 1))
            .scroll_to_me();
        h.run();
        assert!(
            h.query_by_label(&format!("Remove chart {}", before + 2))
                .is_none()
        );
        for row in ["PPT", "TDC", "EDC", "PPT limit", "TDC limit", "EDC limit"] {
            assert!(
                has_value(&h, &format!("Measurements CPU package 0: {row} max")),
                "{row}"
            );
        }
        // W on the left, A on the right (UIR-30).
        assert_eq!(
            value_of(&h, "Measurements PPT: right axis"),
            "A (dashed lines)"
        );
    }
}

/// UIR-31, UIR-D14: a selection that would give a chart a third unit is refused with the reason, and the picker
/// stays open; "+ Series" targets its chart, in both themes.
#[test]
fn a_third_unit_is_refused_and_plus_series_targets_its_chart_in_both_themes() {
    for look in [DARK, LIGHT] {
        let mut h = source_harness(fixture_source(), look);
        open(&mut h, "Measurements");
        h.run();
        h.get_by_label("Add series to chart 2").click();
        h.run();
        h.run();
        let target = h
            .get_by_role_and_label(egui::accesskit::Role::ComboBox, "Target:")
            .value();
        assert_eq!(target.as_deref(), Some("Add to CPU temperatures (chart 2)"));
        retype(&mut h, "Search:", "cpu package");
        tick(&mut h, "CPU package 0: PPT (W)");
        tick(&mut h, "CPU package 0: Core voltage (V)");
        add(&mut h, 2);
        let note = value_of(&h, "Measurements picker note");
        assert!(
            note.starts_with(
                "A chart takes at most two units: CPU temperatures has °C and W; not added: "
            ),
            "{note}"
        );
        assert!(note.contains("CPU package 0: Core voltage (V)"), "{note}");
        assert!(
            h.query_by_label("Search:").is_some(),
            "the picker stays open"
        );
        assert!(!has_value(&h, "Measurements CPU package 0: PPT max"));
        // Without the voltage the chart takes PPT on its right axis.
        tick(&mut h, "CPU package 0: Core voltage (V)");
        add(&mut h, 1);
        assert!(has_value(&h, "Measurements CPU package 0: PPT max"));
        assert_eq!(
            value_of(&h, "Measurements CPU temperatures: right axis"),
            "W (dashed lines)"
        );
    }
}

/// Checks the axis keys of the two-unit "CPU temperatures" chart (chart 2, °C and W): each names its unit and line
/// style and stands over its axis, above the plot; the one-unit "CPU load" chart has none; nothing on the page
/// overlaps or reaches past the window. `when` names the state checked.
fn check_axis_keys(h: &mut egui_kittest::Harness<'static, perfy::ui::app::App>, when: &str) {
    h.get_by_label("Measurements CPU temperatures: right axis")
        .scroll_to_me();
    h.run();
    h.run();
    assert_eq!(
        value_of(h, "Measurements CPU temperatures: left axis"),
        "°C (solid lines)",
        "{when}"
    );
    assert_eq!(
        value_of(h, "Measurements CPU temperatures: right axis"),
        "W (dashed lines)",
        "{when}"
    );
    let keyed: Vec<String> = h
        .query_all_by_label_contains(" axis")
        .filter_map(|n| n.accesskit_node().label())
        .filter(|l| l.starts_with("Measurements "))
        .collect();
    assert_eq!(
        keyed,
        [
            "Measurements CPU temperatures: left axis",
            "Measurements CPU temperatures: right axis"
        ],
        "{when}: the one-unit charts have no axis keys"
    );
    let frame = *egui_plot::PlotMemory::load(&h.ctx, perfy::ui::pages::history::plot_id(1))
        .expect("plot memory")
        .transform()
        .frame();
    let left = h
        .get_by_label("Measurements CPU temperatures: left axis")
        .rect();
    let right = h
        .get_by_label("Measurements CPU temperatures: right axis")
        .rect();
    assert!(
        left.bottom() <= frame.top() && right.bottom() <= frame.top(),
        "{when}: keys {left:?} {right:?} above the plot {frame:?}"
    );
    assert!(
        left.right() <= frame.left() && right.left() >= frame.right(),
        "{when}: keys {left:?} {right:?} over the axes of {frame:?}"
    );
    let window = h.ctx.viewport_rect();
    assert!(
        left.left() >= window.left() && right.right() <= window.right(),
        "{when}: keys {left:?} {right:?} in {window:?}"
    );
    let faults = common::layout::faults(h);
    assert!(faults.is_empty(), "{when}: {faults:#?}");
}

/// UIR-30: a chart with two units keys its axes, over the left one its unit with a solid line sample and over the
/// right one its unit with a dashed sample; the keys stay after a switch to the light theme and fit the narrowest
/// window (640 and 680 points) in both themes.
#[test]
fn a_two_unit_chart_keys_its_axes_in_both_themes_and_the_narrowest_window() {
    let mut h = source_harness(fixture_source(), DARK);
    open(&mut h, "Measurements");
    h.run();
    h.get_by_label("Add series to chart 2").click();
    h.run();
    h.run();
    retype(&mut h, "Search:", "cpu package");
    tick(&mut h, "CPU package 0: PPT (W)");
    add(&mut h, 1);
    for theme in ["Dark", "Light"] {
        if theme == "Light" {
            open(&mut h, "Settings");
            h.get_by_label("Light").click();
            h.run();
            open(&mut h, "Measurements");
            h.run();
            assert_eq!(h.ctx.theme(), egui::Theme::Light);
        }
        h.set_size(egui::Vec2::from(SIZE));
        h.run_steps(3);
        check_axis_keys(&mut h, theme);
        for width in [640.0, 680.0] {
            h.set_size(egui::vec2(width, SIZE[1]));
            h.run_steps(3);
            check_axis_keys(&mut h, &format!("{theme}, {width} points"));
        }
    }
}

/// UIR-31: a series without data in the page range is greyed and named so, in both themes.
#[test]
fn a_series_without_data_in_the_range_says_so_in_both_themes() {
    let mut trace = fixture_trace();
    let pump = id_of(&trace, "cooler.pump.speed", "kraken");
    for f in &mut trace.frames {
        f.samples.retain(|(id, _)| *id != pump);
    }
    for look in [DARK, LIGHT] {
        let mut h = source_harness(TraceSource::new(trace.clone()), look);
        open(&mut h, "Measurements");
        search(&mut h, "kraken");
        h.run();
        assert!(
            h.query_by_role_and_label(
                egui::accesskit::Role::CheckBox,
                "Kraken: Pump (rpm), no data in range"
            )
            .is_some()
        );
        assert!(
            h.query_by_role_and_label(
                egui::accesskit::Role::CheckBox,
                "Kraken: Liquid temperature (°C)"
            )
            .is_some()
                || h.query_all_by_role(egui::accesskit::Role::CheckBox)
                    .filter_map(|n| n.accesskit_node().label())
                    .any(|l| l.starts_with("Kraken: ") && !l.ends_with("no data in range"))
        );
    }
}

/// A capture that stopped for 20 s in the middle of the trace: a gap in the frame-rate chart.
#[test]
fn a_stopped_capture_is_a_gap_in_the_frame_rate() {
    let mut trace = fixture_trace();
    let first = trace.frames[0].tick;
    let (from, to) = (
        first.checked_add_micros(40_000_000).expect("in range"),
        first.checked_add_micros(60_000_000).expect("in range"),
    );
    let fps = id_of(&trace, "frame.fps", "presentmon");
    for f in trace
        .frames
        .iter_mut()
        .filter(|f| f.tick >= from && f.tick < to)
    {
        f.samples.retain(|(id, _)| *id != fps);
    }
    for look in [DARK, LIGHT] {
        let mut h = source_harness(TraceSource::new(trace.clone()), look);
        open(&mut h, "Measurements");
        h.run();
        // The capture's stop and, as on every chart (PA-10), the range before the trace's first tick.
        let gaps = value_of(&h, "Measurements Frame rate: gaps");
        assert!(gaps.starts_with("Gaps in range: 2 no data ("), "{gaps}");
    }
}

#[test]
fn history_tabulates_each_series_and_names_gap_causes() {
    let trace = trace();
    let first = trace.frames.first().expect("frames").tick;
    let busy = trace
        .header
        .series
        .iter()
        .find(|s| s.desc.key.metric.as_str() == "cpu.busy")
        .expect("cpu.busy")
        .id;
    let gap = Gap {
        from: first.checked_add_micros(10_000_000).expect("in range"),
        to: first.checked_add_micros(12_000_000).expect("in range"),
        reason: GapReason::Suspend,
    };
    // A sleep, which the store reports in every series.
    let mut h = source_harness(with_collector_gap(trace_source(), &trace, gap), DARK);
    open(&mut h, "Measurements");
    h.run();
    let p = profile(DARK);
    let values = range_values(&trace, busy);
    let q = |v: f32| p.quantity(perfy_model::units::Unit::Ratio, "cpu.busy", f64::from(v));
    let min = values.iter().copied().fold(f32::INFINITY, f32::min);
    let max = values.iter().copied().fold(f32::NEG_INFINITY, f32::max);
    assert_eq!(min_max(&h, "CPU package 0: Load"), (q(min), q(max)));
    // The range starts before the trace's first tick (PA-10: that time is a gap too). The sleep leaves the collector's
    // witnesses (the package's Load, the memory in use) without data: it is the page's, in the status line, and the
    // CPU load chart, whose line would repeat it, has none (item 296).
    let gaps = value_of(&h, GAPS_NAME);
    assert!(gaps.starts_with("Gaps in range: 1 no data ("), "{gaps}");
    assert!(gaps.ends_with("), 1 sleep (2\u{a0}s)"), "{gaps}");
    assert!(!has_value(&h, "Measurements CPU load: gaps"));
    assert!(value_of(&h, "Measurements range").contains("raw samples"));
}

/// UIR-02 (UIF-35, BC-140): the gaps of all series of a chart are one line, counted per cause, whatever their order.
#[test]
fn a_chart_counts_its_gaps_per_cause_on_one_line_in_both_themes() {
    let trace = fixture_trace();
    let first = trace.frames.first().expect("frames").tick;
    let at = |s: i64| first.checked_add_micros(s * 1_000_000).expect("in range");
    // Tctl, Ryzen Master SDK and a CCD temperature: PawnIO's Tctl is not on the default chart (UIR-21).
    let tctl = [
        id_of(&trace, "cpu.tctl", "rmsdk"),
        id_of(&trace, "cpu.temp.ccd", "pawnio"),
    ];
    let gap = |from: i64, to: i64, reason: GapReason| Gap {
        from: at(from),
        to: at(to),
        reason,
    };
    // Causes in the order no data, sleep, no data: `dedup` on that list read "no data, sleep, no data".
    let source = || {
        TraceSource::new(trace.clone())
            .with_gap(tctl[0], gap(10, 14, GapReason::Unknown))
            .with_gap(tctl[0], gap(20, 22, GapReason::Suspend))
            .with_gap(tctl[1], gap(30, 31, GapReason::Unknown))
    };
    for look in [DARK, LIGHT] {
        let mut h = source_harness(source(), look);
        open(&mut h, "Measurements");
        h.run();
        // The two no-data gaps and the range before the first sample of the chart's series (PA-10, item 296), then
        // the sleep; a chart of the trace's own series counts the range before the trace's first tick only, as the
        // page's line, which it does not repeat (item 296). The vendor fixture's series start at the trace's first
        // multiple of 10 s (`fixture::overlay`), so the CPU temperatures chart's first no data is a little longer
        // than the page's (BC-2974).
        let gaps = value_of(&h, "Measurements CPU temperatures: gaps");
        assert!(gaps.starts_with("Gaps in range: 3 no data ("), "{gaps}");
        assert!(gaps.ends_with("), 1 sleep (2\u{a0}s)"), "{gaps}");
        let page = value_of(&h, GAPS_NAME);
        assert!(page.starts_with("Gaps in range: 1 no data ("), "{page}");
        assert!(!has_value(&h, "Measurements Memory: gaps"));
    }
}

/// PA-10, item 296: the page's gap line (the status line's) and each chart's count the same gaps over the page range,
/// the time before the first sample included: a sleep the collector reports for every series, and the start of the
/// range before the trace's first tick, are the page's, and no chart repeats them in a line of its own. Before item
/// 296 every chart repeated the page's line (at 7 days, 3 of 6 lines, E5 of the 2026-11-16 review note); before
/// PA-10, the navigator counted its own series over the retained span and the lines disagreed for the same window.
#[test]
fn the_page_and_every_chart_count_the_same_gaps_in_both_themes() {
    let trace = trace();
    let end = trace.frames.last().expect("frames").tick;
    let at = |s: i64| end.checked_add_micros(-s * 1_000_000).expect("in range");
    let sleep = Gap {
        from: at(40),
        to: at(30),
        reason: GapReason::Suspend,
    };
    let source = || {
        trace
            .header
            .series
            .iter()
            .fold(trace_source(), |s, info| s.with_gap(info.id, sleep))
    };
    for look in [DARK, LIGHT] {
        let mut h = source_harness(source(), look);
        open(&mut h, "Measurements");
        h.run();
        let overview = value_of(&h, GAPS_NAME);
        assert!(overview.contains("1 sleep (10\u{a0}s)"), "{overview}");
        assert!(overview.contains("1 no data ("), "{overview}");
        let charts: Vec<(String, String)> = h
            .query_all_by_label_contains(": gaps")
            .filter_map(|n| Some((n.accesskit_node().label()?, n.value().unwrap_or_default())))
            .collect();
        assert!(charts.is_empty(), "{charts:?}");
        assert!(
            h.query_all_by_label_contains("Measurements ")
                .filter_map(|n| n.accesskit_node().label())
                .filter(|l| l.ends_with(" chart"))
                .count()
                >= 3
        );
    }
}

#[test]
fn history_range_presets_and_chart_removal_requery() {
    let mut h = trace_harness(LIGHT);
    open(&mut h, "Measurements");
    let before = value_of(&h, "Measurements range");
    h.get_by_label("All").click();
    h.run();
    h.run();
    let all = value_of(&h, "Measurements range");
    assert_ne!(before, all);
    // "All" narrows to the data: 90 s of trace.
    assert!(
        all.contains("1\u{a0}min\u{a0}3") || all.contains("1\u{a0}min\u{a0}2"),
        "{all}"
    );
    let charts = h.query_all_by_label_contains("Remove chart").count();
    h.get_by_label("Remove chart 1").click();
    h.run();
    assert_eq!(
        h.query_all_by_label_contains("Remove chart").count(),
        charts - 1
    );
}

/// A feed over a trace that reports a lost connection once `drop` is set, then stays silent; with
/// `unanswered`, queries get no answer.
struct DroppingFeed {
    inner: perfy::ui::source::session::InlineFeed<TraceSource>,
    drop: Arc<AtomicBool>,
    dropped: bool,
    unanswered: bool,
}

impl DroppingFeed {
    fn new(source: TraceSource, drop: &Arc<AtomicBool>) -> DroppingFeed {
        DroppingFeed {
            inner: perfy::ui::source::session::InlineFeed::new(source),
            drop: Arc::clone(drop),
            dropped: false,
            unanswered: false,
        }
    }
}

impl perfy::ui::source::session::Feed for DroppingFeed {
    fn send(&mut self, command: perfy::ui::source::Command) {
        let query = matches!(command, perfy::ui::source::Command::Query { .. });
        if !self.dropped && !(query && self.unanswered) {
            self.inner.send(command);
        }
    }

    fn poll(&mut self) -> Vec<perfy::ui::source::Event> {
        if self.dropped {
            return Vec::new();
        }
        if self.drop.load(Ordering::Relaxed) {
            self.dropped = true;
            return vec![perfy::ui::source::Event::Disconnected {
                error: perfy::ui::source::SourceError::new(
                    perfy::ui::source::ErrorKind::NotRunning,
                    "test",
                ),
                retry_in: std::time::Duration::from_secs(5),
            }];
        }
        self.inner.poll()
    }
}

/// UIR-07: after the connection is lost, the charts keep their answers and say they are from before.
#[test]
fn charts_from_before_a_disconnection_say_so_in_both_themes() {
    for look in [DARK, LIGHT] {
        let drop = Arc::new(AtomicBool::new(false));
        let feed = DroppingFeed::new(trace_source(), &drop);
        let mut h = harness(app(Box::new(feed), look, None, None));
        h.run();
        open(&mut h, "Measurements");
        h.run();
        assert!(!has_value(&h, "Measurements note"));
        let range = value_of(&h, "Measurements range");
        drop.store(true, Ordering::Relaxed);
        h.run();
        assert_eq!(
            value_of(&h, "Measurements note"),
            "From before the disconnection. The Perfy service is not running."
        );
        assert_eq!(value_of(&h, "Measurements range"), range);
    }
}

/// UIR-07 (UIF-05): a range ending now ends at the wall clock, not at the newest sample, so a stalled collector
/// shows as an empty right edge.
#[test]
fn a_range_ending_now_ends_at_the_clock_not_at_the_newest_sample() {
    let trace = trace();
    let later = last_tick(&trace)
        .checked_add_micros(600_000_000)
        .expect("in range");
    let app = perfy::ui::app::App::new(perfy::ui::app::AppConfig {
        feed: Box::new(perfy::ui::source::session::InlineFeed::new(trace_source())),
        clock: Arc::new(perfy_model::time::ManualClock::new(later)),
        zone: zone(),
        prefs_store: None,
        prefs: perfy::ui::prefs::Prefs {
            theme: DARK.theme,
            number_style: DARK.numbers,
        },
        local: Box::new(perfy::ui::local::FixedLocal::default()),
        endpoint: None,
        reconnector: None,
    });
    let mut h = harness(app);
    h.run();
    open(&mut h, "Measurements");
    h.run();
    let range = value_of(&h, "Measurements range");
    let to = profile(DARK).time(later);
    assert!(
        range.contains(&format!(" to {to} (15\u{a0}min\u{a0}00\u{a0}s")),
        "{range}"
    );
}

/// UIR-07: when the clock reads the newest tick's own second, the range ends just after that tick
/// (`App::range_end`, the end Compare uses too), so that the newest sample stays inside it, in both themes.
#[test]
fn a_range_ending_now_keeps_the_newest_tick_in_both_themes() {
    for look in [DARK, LIGHT] {
        let mut h = trace_harness(look);
        open(&mut h, "Measurements");
        h.run();
        let end = last_tick(&trace())
            .checked_add_micros(1_000_000)
            .expect("in range");
        let range = value_of(&h, "Measurements range");
        let to = profile(look).time(end);
        assert!(
            range.contains(&format!(" to {to} (15\u{a0}min\u{a0}00\u{a0}s")),
            "{range}"
        );
    }
}

/// UIR-18: without the service and without earlier answers, History says it needs the service.
#[test]
fn history_without_the_collector_says_it_needs_it_in_both_themes() {
    for look in [DARK, LIGHT] {
        let drop = Arc::new(AtomicBool::new(true));
        let mut h = harness(app(
            Box::new(DroppingFeed::new(trace_source(), &drop)),
            look,
            None,
            None,
        ));
        h.run();
        open(&mut h, "Measurements");
        assert_eq!(
            value_of(&h, "Measurements state"),
            "Not connected: Measurements needs the service"
        );
    }
}

/// UIR-18: a collector without series yet.
#[test]
fn history_without_series_says_none_is_recorded_yet_in_both_themes() {
    let mut empty = trace();
    empty.header.series.clear();
    empty.header.groups.clear();
    empty.frames.clear();
    empty.processes.clear();
    for look in [DARK, LIGHT] {
        let mut h = source_harness(TraceSource::new(empty.clone()), look);
        open(&mut h, "Measurements");
        assert_eq!(
            value_of(&h, "Measurements state"),
            "No series recorded yet: the service writes its first samples within a few seconds of starting"
        );
    }
}

/// UIR-18: "Loading" only while a query is pending, with its range.
#[test]
fn history_says_loading_with_the_range_while_a_query_is_pending() {
    let trace = trace();
    let drop = Arc::new(AtomicBool::new(false));
    let mut feed = DroppingFeed::new(trace_source(), &drop);
    feed.unanswered = true;
    let mut h = harness(app(Box::new(feed), DARK, None, None));
    h.run();
    open(&mut h, "Measurements");
    h.run();
    // The range ends 1 s after the newest tick, where the harness clock stands.
    let end = last_tick(&trace)
        .checked_add_micros(1_000_000)
        .expect("in range");
    let from = end
        .checked_add_micros(-15 * 60 * 1_000_000)
        .expect("in range");
    let p = profile(DARK);
    assert_eq!(
        value_of(&h, "Measurements state"),
        format!("Loading {} to {}", p.date_time(from), p.time(end))
    );
}

/// UIR-18: without charts, History says so and restores the default charts on request (item 298: with the lanes item
/// at their top; the page shows its lanes item alone until that is removed too).
#[test]
fn removing_every_chart_offers_the_default_charts_in_both_themes() {
    for look in [DARK, LIGHT] {
        let mut h = trace_harness(look);
        open(&mut h, "Measurements");
        let charts = h.query_all_by_label_contains("Remove chart").count();
        assert!(charts > 0);
        // Charts below the window have no node until they scroll into view: remove the first until none is left.
        while h.query_by_label("Remove chart 1").is_some() {
            h.get_by_label("Remove chart 1").click();
            h.run();
        }
        assert!(!has_value(&h, "Measurements state"), "the lanes item stays");
        h.get_by_label("Remove lanes").click();
        h.run();
        assert_eq!(
            value_of(&h, "Measurements state"),
            perfy::ui::pages::history::no_chart_text()
        );
        h.get_by_label("Restore default charts").click();
        h.run();
        h.run();
        assert_eq!(
            h.query_all_by_label_contains("Remove chart").count(),
            charts
        );
        assert!(h.query_by_label("Remove lanes").is_some());
        assert!(!has_value(&h, "Measurements state"));
    }
}

/// Bug class BC-325 (LUI-15): a window closed while the catalogue was empty stored `charts = 0`, and every later
/// start applied that empty list as the user's choice: History opened with "No chart". A stored empty list keeps
/// the default charts.
#[test]
fn a_stored_empty_chart_list_opens_the_default_charts_in_both_themes() {
    for look in [DARK, LIGHT] {
        let dir = TempDir::new("empty-charts");
        let path = dir.0.join("Perfy").join("ui.toml");
        std::fs::create_dir_all(path.parent().expect("folder")).expect("folder");
        std::fs::write(
            &path,
            "[history]
charts = 0
",
        )
        .expect("stored view");
        let feed = Box::new(perfy::ui::source::session::InlineFeed::new(trace_source()));
        let mut h = harness(app(
            feed,
            look,
            Some(perfy::ui::prefs::PrefsStore::at(&path)),
            None,
        ));
        h.run();
        open(&mut h, "Measurements");
        h.run();
        assert!(
            h.query_all_by_label_contains("Remove chart").count() > 0,
            "the default charts"
        );
        assert!(!has_value(&h, "Measurements state"));
    }
}

/// LUI-15: without a chart the range bar has nothing to act on: its presets, "Follow live" and "Refresh" are
/// disabled until a chart is back, in both themes.
#[test]
fn the_range_bar_is_disabled_while_there_is_no_chart_in_both_themes() {
    let disabled = |h: &egui_kittest::Harness<'static, perfy::ui::app::App>, name: &str| {
        h.get_by_label(name).accesskit_node().is_disabled()
    };
    for look in [DARK, LIGHT] {
        let mut h = trace_harness(look);
        open(&mut h, "Measurements");
        for name in ["1 h", "Follow live", "Refresh"] {
            assert!(!disabled(&h, name), "{name} with charts");
        }
        while h.query_by_label("Remove chart 1").is_some() {
            h.get_by_label("Remove chart 1").click();
            h.run();
        }
        // Item 298: the lanes item, which follows the range too.
        h.get_by_label("Remove lanes").click();
        h.run();
        for name in ["1 h", "Follow live", "Refresh"] {
            assert!(disabled(&h, name), "{name} without a chart");
        }
        h.get_by_label("Restore default charts").click();
        h.run();
        assert!(!disabled(&h, "Refresh"), "Refresh with the charts back");
    }
}

/// UIR-14: the legend table hides a series on a click and shows one series alone on Ctrl + click, in both themes.
#[test]
fn the_legend_table_hides_and_isolates_series_in_both_themes() {
    for look in [DARK, LIGHT] {
        let mut h = source_harness(fixture_source(), look);
        open(&mut h, "Measurements");
        h.run();
        let rmsdk = "Show CPU package 0: Tctl, Ryzen Master SDK";
        let ccd = "Show CPU CCD 0: Temperature";
        let checked = |h: &egui_kittest::Harness<'static, perfy::ui::app::App>, name: &str| {
            h.get_by_label(name).accesskit_node().toggled() == Some(egui::accesskit::Toggled::True)
        };
        assert!(checked(&h, rmsdk) && checked(&h, ccd));
        // The legend table is under the chart, below the fold of the 900-point window with DEC-174's sizes.
        tall(&mut h);
        h.get_by_label(rmsdk).click();
        h.run();
        assert!(!checked(&h, rmsdk) && checked(&h, ccd));
        // The values stay in the table while the line is hidden.
        assert!(
            value_of(&h, "Measurements CPU package 0: Tctl, Ryzen Master SDK max")
                .contains("\u{a0}°C")
        );
        h.get_by_label(rmsdk).click_modifiers(egui::Modifiers::CTRL);
        h.run();
        assert!(checked(&h, rmsdk) && !checked(&h, ccd));
        let temperature_rows = h
            .query_all_by_label_contains("Show CPU ")
            .filter(|n| {
                n.accesskit_node()
                    .label()
                    .is_some_and(|l| l.contains("Tctl") || l.contains("Temperature"))
            })
            .filter(|n| n.accesskit_node().toggled() == Some(egui::accesskit::Toggled::True))
            .count();
        assert_eq!(temperature_rows, 1, "one visible series in the chart");
    }
}

/// UIR-14: without a cursor on a chart, the "at cursor" cells are empty.
#[test]
fn at_cursor_cells_are_empty_without_a_cursor() {
    let mut h = trace_harness(DARK);
    open(&mut h, "Measurements");
    assert_eq!(
        value_of(&h, "Measurements CPU package 0: Load at cursor"),
        "\u{2013}"
    );
}

/// UIR-27, UIR-D17: the range line carries the UTC offset; UIR-D16 (iii): on hover it explains that the line is the
/// last sample of each column and the band its range, in both themes.
#[test]
fn the_range_line_has_the_utc_offset_and_explains_the_line_on_hover_in_both_themes() {
    for look in [DARK, LIGHT] {
        let mut h = trace_harness(look);
        open(&mut h, "Measurements");
        h.run();
        let range = value_of(&h, "Measurements range");
        assert!(range.ends_with("), UTC+02:00, raw samples"), "{range}");
        assert!(h.query_by_label_contains("Line: the last sample").is_none());
        h.get_by_label("Measurements range").hover();
        h.run_steps(60);
        let hint = h.get_by_label_contains("Line: the last sample in each column.");
        let label = hint.value().unwrap_or_default();
        assert!(
            label.contains("Band: the lowest to the highest sample"),
            "{label}"
        );
    }
}

/// Whether the check box `name` is ticked.
fn ticked(h: &egui_kittest::Harness<'static, perfy::ui::app::App>, name: &str) -> bool {
    h.get_by_label(name).accesskit_node().toggled() == Some(egui::accesskit::Toggled::True)
}

/// UIR-27 (UIR-D20): "Follow live" is ticked for the presets of 24 h or less and not for longer ones; a selection on
/// a chart unticks it, and ticking it again keeps the range following, in both themes.
#[test]
fn follow_live_is_on_for_presets_of_a_day_or_less_in_both_themes() {
    for look in [DARK, LIGHT] {
        let mut h = trace_harness(look);
        open(&mut h, "Measurements");
        h.run();
        assert!(ticked(&h, "Follow live"), "15 min");
        h.get_by_label("7 days").click();
        h.run();
        assert!(!ticked(&h, "Follow live"), "7 days");
        h.get_by_label("24 h").click();
        h.run();
        assert!(ticked(&h, "Follow live"), "24 h");
        h.get_by_label("Follow live").click();
        h.run();
        assert!(!ticked(&h, "Follow live"));
        h.get_by_label("Follow live").click();
        h.run();
        assert!(ticked(&h, "Follow live"));
    }
}

/// The start of the range line ("<date> <time> to ") for `from`, as `look` writes it.
fn starts(look: Look, from: perfy_model::time::Timestamp) -> String {
    format!("{} to ", profile(look).date_time(from))
}

/// UIR-27: "Earlier" moves the range by half its length; the keys `]`, `-` and End move it later, double it and
/// return it to now; "Back" undoes the last step, in both themes.
#[test]
fn the_range_bar_and_its_keys_step_zoom_out_and_return_to_now_in_both_themes() {
    for look in [DARK, LIGHT] {
        let mut h = trace_harness(look);
        open(&mut h, "Measurements");
        h.run();
        let end = last_tick(&trace())
            .checked_add_micros(1_000_000)
            .expect("in range");
        let at = |s: i64| end.checked_add_micros(s * 1_000_000).expect("in range");
        assert!(value_of(&h, "Measurements range").starts_with(&starts(look, at(-900))));
        assert!(
            h.get_by_label("Later").accesskit_node().is_disabled(),
            "the range ends now"
        );
        h.get_by_label("Earlier").click();
        h.run();
        h.run();
        let range = value_of(&h, "Measurements range");
        assert!(range.starts_with(&starts(look, at(-1350))), "{range}");
        assert!(!ticked(&h, "Follow live"));
        h.event(egui::Event::Text("]".into()));
        h.run();
        h.run();
        let range = value_of(&h, "Measurements range");
        assert!(range.starts_with(&starts(look, at(-900))), "{range}");
        h.event(egui::Event::Text("-".into()));
        h.run();
        h.run();
        let range = value_of(&h, "Measurements range");
        assert!(range.starts_with(&starts(look, at(-1800))), "{range}");
        assert!(range.contains("(30\u{a0}min\u{a0}00\u{a0}s)"), "{range}");
        h.get_by_label("Back").click();
        h.run();
        h.run();
        let range = value_of(&h, "Measurements range");
        assert!(range.contains("(15\u{a0}min\u{a0}00\u{a0}s)"), "{range}");
        h.get_by_label("Earlier").click();
        h.run();
        h.key_press(egui::Key::End);
        h.run();
        h.run();
        let range = value_of(&h, "Measurements range");
        assert!(range.starts_with(&starts(look, at(-900))), "{range}");
        assert!(ticked(&h, "Follow live"));
    }
}

/// Replaces the text of the field `name` with `text`.
fn retype(h: &mut egui_kittest::Harness<'static, perfy::ui::app::App>, name: &str, text: &str) {
    let role = egui::accesskit::Role::TextInput;
    h.get_by_role_and_label(role, name).click();
    h.run();
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::A);
    h.run();
    h.get_by_role_and_label(role, name).type_text(text);
    h.run();
}

/// UIR-27: "Custom" opens two fields with the range shown; a valid local range becomes the range line, an invalid
/// one is refused with its reason and the range stays, in both themes.
#[test]
fn a_custom_range_is_shown_or_refused_with_its_reason_in_both_themes() {
    for look in [DARK, LIGHT] {
        let mut h = trace_harness(look);
        open(&mut h, "Measurements");
        h.run();
        h.get_by_label("Custom").click();
        h.run();
        let role = egui::accesskit::Role::TextInput;
        let end = last_tick(&trace())
            .checked_add_micros(1_000_000)
            .expect("in range");
        let start = end.checked_add_micros(-900_000_000).expect("in range");
        let field = |h: &egui_kittest::Harness<'static, perfy::ui::app::App>, name: &str| {
            h.get_by_role_and_label(role, name)
                .value()
                .unwrap_or_default()
        };
        let text =
            |t: perfy_model::time::Timestamp| perfy::ui::pages::history::custom_text(&zone(), t);
        assert_eq!(field(&h, "From"), text(start));
        assert_eq!(field(&h, "To"), text(end));
        // Ten minutes ending one minute before the range's end, in whole minutes.
        let to = perfy::ui::pages::history::parse_custom(&zone(), &text(end)).expect("parses");
        let to = to.checked_add_micros(-60_000_000).expect("in range");
        let from = to.checked_add_micros(-600_000_000).expect("in range");
        retype(&mut h, "From", &text(from));
        retype(&mut h, "To", &text(to));
        h.get_by_label("Show").click();
        h.run();
        h.run();
        let range = value_of(&h, "Measurements range");
        assert!(range.starts_with(&starts(look, from)), "{range}");
        assert!(range.contains("(10\u{a0}min\u{a0}00\u{a0}s)"), "{range}");
        assert!(!ticked(&h, "Follow live"));
        retype(&mut h, "To", "2026-10-04 25:00");
        h.get_by_label("Show").click();
        h.run();
        assert_eq!(
            value_of(&h, "Measurements custom range"),
            "To: write the local time as yyyy-MM-dd HH:mm"
        );
        assert_eq!(value_of(&h, "Measurements range"), range);
    }
}

/// The unit symbols that follow a number on History (durations in words, "4 min 00 s", are not quantities).
const UNIT_SYMBOLS: [&str; 19] = [
    "%", "°C", "W", "V", "A", "J", "GHz", "MHz", "GiB", "MiB", "MB/s", "kbit/s", "Mbit/s",
    "Gbit/s", "bit/s", "ms", "µs", "rpm", "fps",
];

/// The byte offsets in `text` of the ordinary spaces between a digit (or a range "1,0–94,0") and a unit symbol.
fn breaking_unit_spaces(text: &str) -> Vec<usize> {
    text.match_indices(' ')
        .filter(|(i, _)| {
            let before = text[..*i].chars().next_back();
            let after = &text[i + 1..];
            let unit = UNIT_SYMBOLS.iter().any(|u| {
                after.starts_with(*u)
                    && after[u.len()..]
                        .chars()
                        .next()
                        .is_none_or(|c| !c.is_alphanumeric())
            });
            unit && before.is_some_and(|c| c.is_ascii_digit())
        })
        .map(|(i, _)| i)
        .collect()
}

/// BC-225 (UIR-24): every value on History (legend cells, the band's range, the heat strip's summary, the strip's
/// caption) joins its number and unit with a no-break space, in both themes and number styles.
#[test]
fn history_joins_every_number_and_unit_with_a_no_break_space() {
    assert_eq!(
        breaking_unit_spaces("1,0\u{2013}94,0 % and 70 °C"),
        [10, 19]
    );
    for look in [DARK, LIGHT] {
        let mut h = source_harness(fixture_source(), look);
        open(&mut h, "Measurements");
        h.run();
        let mut checked = 0;
        for node in h
            .query_all_by_role(egui::accesskit::Role::Unknown)
            .chain(h.query_all_by_role(egui::accesskit::Role::Label))
        {
            let label = node.accesskit_node().label().unwrap_or_default();
            let Some(value) = node.value() else { continue };
            checked += 1;
            let found = breaking_unit_spaces(&value);
            assert!(found.is_empty(), "{label}: {value:?} {found:?}");
        }
        assert!(checked > 100, "{checked} values");
    }
}

/// UIR-22: the CPU temperature chart draws the HTC limit with Tctl, and a PPT chart added from the picker its PPT
/// limit; each limit is a row of its chart's legend table, in both themes.
#[test]
fn power_and_temperature_charts_draw_their_limits_in_both_themes() {
    for look in [DARK, LIGHT] {
        let mut h = source_harness(fixture_source(), look);
        open(&mut h, "Measurements");
        h.run();
        let p = profile(look);
        let limit = p.quantity(perfy_model::units::Unit::Celsius, "cpu.htc.limit", 95.0);
        assert_eq!(
            min_max(&h, "CPU package 0: HTC limit"),
            (limit.clone(), limit)
        );
        assert!(!has_value(&h, "Measurements CPU package 0: PPT limit max"));
        search(&mut h, "ppt");
        tick(&mut h, "CPU package 0: PPT (W)");
        add(&mut h, 1);
        assert!(has_value(&h, "Measurements CPU package 0: PPT max"));
        assert!(
            value_of(&h, "Measurements CPU package 0: PPT limit max").ends_with("\u{a0}W"),
            "{}",
            value_of(&h, "Measurements CPU package 0: PPT limit max")
        );
    }
}

/// Bug class BC-332 (History legend): a per-tick amount (an NVMe drive's bytes written per 30-s tick) names its
/// interval in the legend, as on Now ("Written in the last 30 s"); it read "Written", as if a total, in both themes.
#[test]
fn per_tick_amounts_name_their_interval_in_the_legend() {
    use perfy_model::identity::EntityKey;
    use perfy_replay::scenario::{ScenarioBuilder, Signal};
    let end = trace().frames.last().expect("frames").tick;
    let start_s = (end.micros() / 1_000_000 - 300).div_euclid(30) * 30;
    let start = perfy_model::time::Timestamp::from_micros(start_s * 1_000_000);
    let group = perfy_model::frame::GroupId(7);
    let drive = EntityKey::disk("Test NVMe 4TB", "0000000000000010").expect("disk key");
    let mut b =
        ScenarioBuilder::new("ui_history_amount", "per-tick amount", start, 300).expect("scenario");
    b.group(group, 30_000_000).expect("group");
    b.series(
        group,
        perfy_model::metrics::desc("disk.written", drive, "nvme").expect("catalogued"),
        Signal::constant(3.2e9),
    )
    .expect("series");
    let trace = b.build().expect("trace");
    for look in [DARK, LIGHT] {
        let mut h = source_harness(TraceSource::new(trace.clone()), look);
        open(&mut h, "Measurements");
        search(&mut h, "written");
        let name = h
            .query_all_by_role(egui::accesskit::Role::CheckBox)
            .filter_map(|n| n.accesskit_node().label())
            .find(|l| l.starts_with("Test NVMe 4TB: Written"))
            .expect("the series in the picker");
        tick(&mut h, &name);
        add(&mut h, 1);
        h.run_steps(30);
        assert!(
            h.query_by_label("Test NVMe 4TB: Written in the last 30\u{a0}s")
                .is_some(),
            "no legend row naming the interval"
        );
    }
}

/// BC-601 (HIST-ALIGN): a chart with a second value axis on its right leaves the other plots the same room, so that
/// every plot has the same left and right edge, beside its legend table or not, in both themes.
#[test]
fn a_chart_with_a_right_axis_aligns_with_the_others_in_both_themes() {
    for look in [DARK, LIGHT] {
        for width in [1280.0, 1800.0] {
            let mut h = source_harness(fixture_source(), look);
            open(&mut h, "Measurements");
            h.run();
            h.get_by_label("Add series to chart 2").click();
            h.run();
            h.run();
            retype(&mut h, "Search:", "cpu package");
            tick(&mut h, "CPU package 0: PPT (W)");
            add(&mut h, 1);
            assert_eq!(
                value_of(&h, "Measurements CPU temperatures: right axis"),
                "W (dashed lines)"
            );
            h.set_size(egui::vec2(width, 2400.0));
            h.run_steps(8);
            let frames = history_plot_frames(&h);
            assert!(frames.len() >= 3, "{frames:?}");
            for f in &frames {
                assert!(
                    (f.left() - frames[0].left()).abs() < 0.5
                        && (f.right() - frames[0].right()).abs() < 0.5,
                    "at {width}: plots {frames:?}"
                );
            }
        }
    }
}

/// BC-3161 (item 408): the display's refresh rate (the agent's `session.display.refresh`, a constant 60 Hz in the
/// fixture) is listed by the picker of Measurements in Hz, and its min and max read in Hz with two decimals; the picker
/// gave it "GHz" and a value read "0 MHz". In both themes.
#[test]
fn the_display_refresh_rate_reads_in_hertz_in_both_themes() {
    let trace = fixture_trace();
    let id = id_of(&trace, "session.display.refresh", "agent");
    for look in [DARK, LIGHT] {
        let mut h = source_harness(fixture_source(), look);
        open(&mut h, "Measurements");
        search(&mut h, "refresh");
        tick(&mut h, "System: Display refresh rate (Hz)");
        add(&mut h, 1);
        let (min, max) = min_max(&h, "System: Display refresh rate");
        assert_eq!(
            (min.clone(), max.clone()),
            expected_min_max(&trace, id, look)
        );
        // Two decimals in the look's number style (a decimal comma in one of them).
        assert!(
            ["60.00\u{a0}Hz", "60,00\u{a0}Hz"].contains(&max.as_str()),
            "{look:?}: {max}"
        );
    }
}

/// The names of the scroll bars the window shows.
fn scroll_bar_names(h: &egui_kittest::Harness<'static, perfy::ui::app::App>) -> Vec<String> {
    h.query_all_by_role(egui::accesskit::Role::ScrollBar)
        .map(|n| n.accesskit_node().label().unwrap_or_default())
        .collect()
}

/// Review 623 (A-18, BC-3794): the picker list's scroll bar carries its name, which `widgets::name_scroll_bars`
/// sets from egui's own bar ids: a change of those ids would leave it unnamed. In both themes (the legend table's:
/// `ui_history_chart`).
#[test]
fn the_series_list_names_its_scroll_bar_in_both_themes() {
    for look in [DARK, LIGHT] {
        let mut h = source_harness(fixture_source(), look);
        open(&mut h, "Measurements");
        h.get_by_label("Add series").click();
        h.run();
        h.run();
        let names = scroll_bar_names(&h);
        assert!(
            names.iter().any(|n| n == "Series list") && names.iter().all(|n| !n.is_empty()),
            "{names:?}"
        );
    }
}
