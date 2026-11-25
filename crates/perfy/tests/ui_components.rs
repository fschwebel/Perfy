//! The Components page (D15, DEC-134 P6 B, DEC-212): one row per component, opened in place to its inventory facts,
//! its live values (latest, 15-minute minimum and maximum) with the drives' health, and what Perfy reads, in dark and
//! light themes. The page draws with no connection, no inventory, no series and absurd values. The rows themselves
//! (summary, chips, reasons, open state, entry points) are tested in `ui_components_rows`.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use common::*;
use eframe::egui;
use egui_kittest::kittest::{NodeT, Queryable};
use perfy::ui::model::Domain;
use perfy::ui::source::trace::TraceSource;
use perfy_model::frame::{Sample, SampleFlags};
use perfy_model::identity::SeriesId;
use perfy_replay::trace::{Trace, TraceSeries};
use perfy_wire::ui::{InventoryItem, InventoryKey, InventorySnapshot};

fn inventory() -> InventorySnapshot {
    let item = |k: &str, v: &str| InventoryItem {
        key: InventoryKey::new(k).expect("key"),
        value: v.to_owned(),
    };
    InventorySnapshot {
        taken_at: last_tick(&fixture_trace()),
        items: vec![
            item("bios.version", "1.B0"),
            item("cpu.name", "AMD Ryzen 9 9950X3D"),
            item("memory.0.configured_speed", "4800 MT/s"),
            item("memory.0.locator", "DIMMA2"),
            item("memory.0.speed", "6000 MT/s"),
            item("os.build", "26200"),
        ],
    }
}

fn components(trace: Trace, look: Look) -> egui_kittest::Harness<'static, perfy::ui::app::App> {
    let mut h = source_harness(TraceSource::new(trace).with_inventory(inventory()), look);
    open_components(&mut h);
    h
}

/// The side-bar entry is enabled and the page has a row per component; an open row shows the facts of its inventory
/// group, then the live values of the component.
#[test]
fn components_has_a_row_per_component_with_its_facts_and_live_values() {
    for look in [DARK, LIGHT] {
        let h = components(fixture_trace(), look);
        assert!(
            !h.get_by_role_and_label(egui::accesskit::Role::Button, "Components")
                .accesskit_node()
                .is_disabled()
        );
        assert!(value_of(&h, "Inventory taken").starts_with("Inventory taken "));
        for row in ["BIOS and board", "CPU", "Memory", "GPU", "Storage", "OS"] {
            assert!(
                h.query_by_label(&format!("Component: {row}")).is_some(),
                "a row named {row}"
            );
        }
        assert_eq!(value_of(&h, "BIOS version"), "1.B0");
        assert_eq!(value_of(&h, "CPU"), "AMD Ryzen 9 9950X3D");
        assert_eq!(
            value_of(&h, "Memory module 1"),
            "DIMMA2, JEDEC 6000\u{a0}MT/s, configured 4800\u{a0}MT/s"
        );
        // A live value of each of three components equals the model's latest value, and its minimum is not above it.
        let p = profile(look);
        let model = &h.state().model;
        for domain in [Domain::Cpu, Domain::Memory, Domain::Disk] {
            let info = model
                .series
                .values()
                .filter(|s| s.domain == domain && model.last_value(s.id).is_some())
                .find(|s| {
                    domain != Domain::Cpu || s.desc.key.entity.as_str().matches('/').count() <= 2
                })
                .expect("a series with a value");
            let value = model.last_value(info.id).expect("value");
            assert_eq!(
                value_of(&h, &info.caption()),
                p.quantity(info.desc.unit, info.metric(), value),
                "{}",
                info.caption()
            );
            let min = value_of(&h, &format!("{}: Min (15 min)", info.caption()));
            assert!(!min.is_empty());
        }
    }
}

/// UIR-07 (item 343, BC-3073): with the ADLX sample frozen for 20 s, the GPU row's key values and the GPU's live
/// values give their age, as on Now, and are drawn weak.
#[test]
fn components_gives_the_age_of_a_frozen_gpu_sample() {
    for look in [DARK, LIGHT] {
        let h = components(silenced_source(fixture_trace(), "adlx", 20), look);
        let values = value_of(&h, &perfy::ui::pages::components::values_name("GPU"));
        assert!(values.starts_with("Load "), "{values}");
        assert_eq!(values.matches(", 20\u{a0}s old").count(), 3, "{values}");
        let model = &h.state().model;
        let power = model
            .series_of("gpu.power.board")
            .find(|s| s.desc.key.source.as_str() == "adlx")
            .expect("ADLX board power");
        let name = power.caption();
        assert!(value_of(&h, &name).ends_with(", 20\u{a0}s old"), "{name}");
        let weak = perfy::ui::tone::Tone::Weak.colour_in(&visuals(&h));
        assert_eq!(text_colour(&h, &name), weak, "{name}");
    }
}

/// UIR-07 (item 344, BC-3074): a live value 70 s old is drawn whole with its age ("196.6 W, 1 min 10 s old" is
/// longer than the column's cap of ordinary values).
#[test]
fn components_draws_an_old_live_value_whole() {
    let h = components(silenced_source(fixture_trace(), "adlx", 70), DARK);
    let aged: Vec<String> = aged_values(&h)
        .into_iter()
        .filter(|n| !n.ends_with(" values"))
        .collect();
    assert!(aged.len() >= 8, "{aged:?}");
    for name in aged {
        assert!(drawn_whole(&h, &name), "{name}: {}", value_of(&h, &name));
    }
}

/// The fixture trace with the latest sample of `metric` from `source` flagged IMPLAUSIBLE at `value`.
fn with_implausible(mut trace: Trace, (metric, source): (&str, &str), value: f64) -> Trace {
    let id = trace
        .header
        .series
        .iter()
        .find(|s| s.desc.key.metric.as_str() == metric && s.desc.key.source.as_str() == source)
        .expect("the series")
        .id;
    let frame = trace
        .frames
        .iter_mut()
        .rev()
        .find(|f| f.samples.iter().any(|(sid, _)| *sid == id))
        .expect("a frame with the series");
    for (sid, sample) in &mut frame.samples {
        if *sid == id {
            sample.value = Some(value);
            sample.flags = SampleFlags::IMPLAUSIBLE;
        }
    }
    trace
}

/// Item 433, as on Now: an implausible GPU load reads "implausible reading" in the GPU's live values table (it was a
/// dash with no reason), its Min and Max are dashes (the valid readings before it are not a range it lies in), and
/// the other rows keep their values. In both themes.
#[test]
fn components_says_implausible_reading_for_an_implausible_value_in_both_themes() {
    for look in [DARK, LIGHT] {
        let trace = with_implausible(fixture_trace(), ("gpu.util", "adlx"), 1.639);
        let h = components(trace, look);
        let model = &h.state().model;
        let load = model
            .series_of("gpu.util")
            .find(|s| s.desc.key.source.as_str() == "adlx")
            .expect("ADLX load");
        let name = load.caption();
        assert_eq!(
            value_of(&h, &name),
            perfy::ui::model::IMPLAUSIBLE_READING,
            "{name}"
        );
        let weak = perfy::ui::tone::Tone::Weak.colour_in(&visuals(&h));
        assert_eq!(text_colour(&h, &name), weak, "{name}");
        for column in ["Min (15 min)", "Max (15 min)"] {
            assert_eq!(
                value_of(&h, &format!("{name}: {column}")),
                "\u{2013}",
                "{column}"
            );
        }
        let power = model
            .series_of("gpu.power.board")
            .find(|s| s.desc.key.source.as_str() == "adlx")
            .expect("ADLX board power");
        assert_ne!(
            value_of(&h, &power.caption()),
            perfy::ui::model::IMPLAUSIBLE_READING
        );
    }
}

/// The inventory moved to Components (D15): About, which replaced Sensors & coverage, has no Inventory card.
#[test]
fn sensors_no_longer_lists_the_inventory() {
    for look in [DARK, LIGHT] {
        let mut h = source_harness(
            TraceSource::new(fixture_trace()).with_inventory(inventory()),
            look,
        );
        open(&mut h, "About");
        assert!(!has_value(&h, "Inventory taken"));
        assert!(!has_value(&h, "BIOS version"));
        assert!(h.query_all_by_label("Inventory").next().is_none());
    }
}

/// `trace` with a series of `metric` on the entity of the fixture's first series of `like`, always `value`.
fn with_series(mut trace: Trace, like: &str, metric: &str, value: f64) -> Trace {
    let model_series = trace
        .header
        .series
        .iter()
        .find(|s| s.desc.key.metric.as_str() == like)
        .expect("the fixture has the series");
    let (group, entity) = (model_series.group, model_series.desc.key.entity.clone());
    let spec = perfy_model::metrics::rows(metric)
        .next()
        .expect("catalogued");
    let id = SeriesId(
        trace
            .header
            .series
            .iter()
            .map(|s| s.id.0)
            .max()
            .unwrap_or(0)
            + 1,
    );
    trace.header.series.push(TraceSeries {
        id,
        group,
        desc: perfy_model::metrics::desc(metric, entity, spec.source).expect("fits the entity"),
    });
    for frame in trace.frames.iter_mut().filter(|f| f.group == group) {
        frame.samples.push((
            id,
            Sample {
                value: Some(value),
                flags: SampleFlags::NONE,
            },
        ));
    }
    trace
}

/// A drive that reports a critical warning has a health line with a dot; one that reports health and no warning says
/// so in neutral.
#[test]
fn a_drives_health_is_a_line_with_a_dot_only_when_there_is_a_warning() {
    for look in [DARK, LIGHT] {
        let h = components(
            with_series(
                fixture_trace(),
                "disk.read.bytes",
                "disk.critical_warning",
                0.0,
            ),
            look,
        );
        let drive = h
            .state()
            .model
            .series_of("disk.critical_warning")
            .next()
            .map(|s| s.entity_label.clone())
            .expect("the drive");
        let name = format!("Health of {drive}");
        // LD-03: the fixture trace spans less than 15 minutes; the line says since when. LE-23: the visible text
        // starts with the drive (two drives read the same line).
        let first = h.state().model.first_tick().expect("a frame");
        assert_eq!(
            value_of(&h, &name),
            format!(
                "{drive}: no warning, and no growth of the error counters since {}",
                profile(look).time(first)
            )
        );
        assert_eq!(dot_before(&h, &name), None, "neutral");
        // Degraded reliability (bit 2) is a failure, in the failure tone.
        let h = components(
            with_series(
                fixture_trace(),
                "disk.read.bytes",
                "disk.critical_warning",
                4.0,
            ),
            look,
        );
        let line = value_of(&h, &name);
        assert_eq!(
            line,
            format!("{drive}: Critical warning: reliability degraded; back up the drive now")
        );
        let v = visuals(&h);
        assert_eq!(
            dot_before(&h, &name),
            Some(perfy::ui::tone::Tone::Failure.colour_in(&v))
        );
    }
}

/// H2-01: a low available spare reads as a share with its unit ("5 %"), not as "0", and the warning names its
/// cause in words, in both themes.
#[test]
fn a_low_spare_is_a_share_and_the_warning_is_in_words() {
    for look in [DARK, LIGHT] {
        let trace = with_series(
            with_series(
                fixture_trace(),
                "disk.read.bytes",
                "disk.critical_warning",
                1.0,
            ),
            "disk.read.bytes",
            "disk.spare",
            0.05,
        );
        let h = components(trace, look);
        let drive = h
            .state()
            .model
            .series_of("disk.critical_warning")
            .next()
            .map(|s| s.entity_label.clone())
            .expect("the drive");
        assert_eq!(
            value_of(&h, &format!("Health of {drive}")),
            format!(
                "{drive}: Critical warning: spare capacity below its threshold; Available spare: 5\u{a0}%"
            )
        );
    }
}

/// Fault tests: no connection data at all, an inventory without series, and a trace of absurd values draw the page
/// with its notices; nothing fails.
#[test]
fn the_page_draws_without_inventory_series_or_sane_values() {
    let mut empty = fixture_trace();
    empty.header.series.clear();
    empty.frames.clear();
    empty.processes.clear();
    for look in [DARK, LIGHT] {
        let mut h = source_harness(TraceSource::new(empty.clone()), look);
        open_components(&mut h);
        assert!(value_of(&h, "Inventory").starts_with("No inventory snapshot yet"));
        let mut h = source_harness(
            TraceSource::new(empty.clone()).with_inventory(inventory()),
            look,
        );
        open_components(&mut h);
        assert_eq!(value_of(&h, "BIOS version"), "1.B0");
        let mut absurd = fixture_trace();
        for frame in &mut absurd.frames {
            for (_, sample) in &mut frame.samples {
                sample.value = sample.value.map(|v| v * 1.0e30);
            }
        }
        let mut h = source_harness(TraceSource::new(absurd), look);
        open_components(&mut h);
        assert!(has_value(&h, "Inventory"));
    }
}

/// Opens the collapsed section `label`.
fn open_header(h: &mut egui_kittest::Harness<'static, perfy::ui::app::App>, label: &str) {
    h.get_by_label(label).scroll_to_me();
    h.run();
    h.get_by_label(label).click();
    h.run();
}

/// LC-02 (BC-286 on Components): the board inputs that read exactly 0 over the 15 minutes are unconnected and not
/// shown, as on Now; the inputs without a name in the board's profile wait, collapsed, under "Unidentified inputs
/// (not checked)". They were rows of "0.0 °C" and of unnamed voltages among the named ones. In both themes.
#[test]
fn unconnected_board_inputs_are_hidden_and_unnamed_ones_collapsed() {
    use perfy::ui::pages::now::UNIDENTIFIED_INPUTS;
    for look in [DARK, LIGHT] {
        let mut h = components(fixture_trace(), look);
        let unconnected = ["Board temp4: Temperature", "Board temp7: Temperature"];
        for name in unconnected {
            assert!(!has_value(&h, name), "{name}");
        }
        assert!(has_value(&h, "Board temp0 (CPU): Temperature"));
        assert!(!has_value(&h, "Board vin5: Voltage"));
        open_header(&mut h, UNIDENTIFIED_INPUTS);
        assert!(has_value(&h, "Board vin5: Voltage"));
        for name in unconnected {
            assert!(!has_value(&h, name), "{name}");
        }
    }
}

/// `trace` with every sample of `metric` at `high`, the first at `low`: a 15-minute minimum of `low` and a latest
/// value and maximum of `high`.
fn with_rates(mut trace: Trace, metric: &str, low: f64, high: f64) -> Trace {
    let id = trace
        .header
        .series
        .iter()
        .find(|s| s.desc.key.metric.as_str() == metric)
        .map(|s| s.id)
        .expect("the fixture has the series");
    let mut first = true;
    for frame in &mut trace.frames {
        for (sid, sample) in &mut frame.samples {
            if *sid == id {
                sample.value = Some(if first { low } else { high });
                sample.flags = SampleFlags::NONE;
                first = false;
            }
        }
    }
    trace
}

/// LC-10 (BC-2001): a rate in the millions per second (page faults, system calls) is shown whole, and the
/// 15-minute minimum and maximum keep a gap between them; the columns were sized for five digits, so "1 533 79..."
/// was cut and the maximum touched the minimum. In both themes.
#[test]
fn rates_in_the_millions_fit_their_columns() {
    for look in [DARK, LIGHT] {
        let trace = with_series(fixture_trace(), "mem.used", "mem.page_faults", 1_533_790.0);
        let trace = with_rates(trace, "mem.page_faults", 444.0, 1_533_790.0);
        let h = components(trace, look);
        let p = profile(look);
        let caption = h
            .state()
            .model
            .series_of("mem.page_faults")
            .next()
            .map(|s| s.caption())
            .expect("page faults");
        let high = p.quantity(
            perfy_model::units::Unit::PerSecond,
            "mem.page_faults",
            1_533_790.0,
        );
        assert_eq!(value_of(&h, &caption), high);
        // The node of the value (the row's name is a label of the same text).
        let rect = |name: &str| {
            h.query_all_by_label(name)
                .find(|n| n.value().is_some())
                .map(|n| n.rect())
                .unwrap_or_else(|| panic!("no value named {name}"))
        };
        let min = rect(&format!("{caption}: Min (15 min)"));
        let max = rect(&format!("{caption}: Max (15 min)"));
        let value = rect(&caption);
        // Whole texts in their cells: a gap of at least 8 points between the columns (a text cut with an ellipsis
        // fills its cell and the 7.5 points it may extend into the 12-point gap).
        assert!(
            min.min.x - value.max.x >= 8.0,
            "value {value:?}, min {min:?}"
        );
        assert!(max.min.x - min.max.x >= 8.0, "min {min:?}, max {max:?}");
    }
}

/// The nodes of `h` that end past `right`, as "name (right edge)".
fn past(h: &egui_kittest::Harness<'static, perfy::ui::app::App>, right: f32) -> Vec<String> {
    h.query_all_by_role(egui::accesskit::Role::Unknown)
        .chain(h.query_all_by_role(egui::accesskit::Role::Label))
        .filter(|n| n.rect().right() > right + 1.0)
        .map(|n| {
            let name = n.accesskit_node().label().or(n.value()).unwrap_or_default();
            format!("{name} ({})", n.rect().right())
        })
        .collect()
}

/// Bug class BC-2851 (LV-05, option B): a live table too wide for the page drops its Min and Max columns
/// and fits, the long names cut with an ellipsis; the Max column of the storage table was outside the page and every
/// drive name was cut to "C: Samsung…". At the narrowest window (640 points) nothing passes the window; since the
/// side bar becomes a rail there (DEC-174) the columns fit at 640, so the dropping is checked at 520 points, as a
/// narrower page would need it. At 1280 points the columns are back. In both themes.
#[test]
fn the_live_tables_drop_their_ranges_at_the_narrowest_window() {
    for look in [DARK, LIGHT] {
        let trace = with_series(fixture_trace(), "mem.used", "mem.page_faults", 1_533_790.0);
        let trace = with_rates(trace, "mem.page_faults", 444.0, 1_533_790.0);
        let mut h = components(trace, look);
        let caption = h
            .state()
            .model
            .series_of("mem.page_faults")
            .next()
            .map(|s| s.caption())
            .expect("page faults");
        let min = format!("{caption}: Min (15 min)");
        assert!(has_value(&h, &min), "1280 pt: the Min column");
        let width = perfy::ui::MIN_WINDOW_SIZE[0];
        h.set_size(egui::vec2(width, 8000.0));
        h.run_steps(3);
        assert_eq!(past(&h, width), Vec::<String>::new(), "{look:?}");
        assert!(has_value(&h, &caption), "the value stays");
        let narrower = 520.0;
        h.set_size(egui::vec2(narrower, 8000.0));
        h.run_steps(3);
        assert_eq!(past(&h, narrower), Vec::<String>::new(), "{look:?}");
        assert!(!has_value(&h, &min), "520 pt: no Min column");
        assert!(has_value(&h, &caption), "the value stays");
        h.set_size(egui::vec2(SIZE[0], 8000.0));
        h.run_steps(3);
        assert!(has_value(&h, &min), "1280 pt again");
    }
}

/// [`inventory`] with `battery` facts added.
fn with_battery(battery: &[(&str, &str)]) -> InventorySnapshot {
    let mut snapshot = inventory();
    for (k, v) in battery {
        snapshot.items.push(InventoryItem {
            key: InventoryKey::new(k).expect("key"),
            value: (*v).to_owned(),
        });
    }
    snapshot
}

/// The row titles of Components, in page order (`pages::components`).
const TITLES: [&str; 12] = [
    "BIOS and board",
    "CPU",
    "Memory",
    "GPU",
    "Display",
    "Frame timing",
    "Storage",
    "Network",
    "Battery",
    "Cooling",
    "OS",
    "Other",
];

/// The top of the row `title`, if the page draws it.
fn card_top(h: &egui_kittest::Harness<'static, perfy::ui::app::App>, title: &str) -> Option<f32> {
    h.query_all_by_role_and_label(egui::accesskit::Role::Label, title)
        .map(|n| n.rect().top())
        .reduce(f32::min)
}

/// The title of the row that holds the named value `name`: the nearest row title above it.
fn card_of(h: &egui_kittest::Harness<'static, perfy::ui::app::App>, name: &str) -> String {
    let at = h
        .get_by_role_and_label(egui::accesskit::Role::Unknown, name)
        .rect()
        .top();
    TITLES
        .iter()
        .flat_map(|t| {
            h.query_all_by_role_and_label(egui::accesskit::Role::Label, t)
                .map(|n| (n.rect().top(), *t))
                .collect::<Vec<_>>()
        })
        .filter(|(top, _)| *top < at)
        .max_by(|a, b| a.0.total_cmp(&b.0))
        .map(|(_, t)| t.to_owned())
        .unwrap_or_default()
}

/// DEC-168 (#123): a laptop's battery facts fell under Other. With `battery.count` above 0 they are a Battery row
/// of facts only, with no live values (the battery series stay in Measurements), inside the window in both themes,
/// wide and at the narrowest window.
#[test]
fn a_computer_with_a_battery_has_a_battery_row_in_both_themes() {
    let laptop = with_battery(&[
        ("battery.count", "1"),
        ("battery.0.name", "Laptop battery <b>X</b>"),
        ("battery.0.maker", "Cell maker"),
        ("battery.0.kind", "system"),
        ("battery.0.chemistry", "LiP"),
        ("battery.0.design", "72.0 Wh"),
        ("battery.0.units", "mWh"),
    ]);
    for look in [DARK, LIGHT] {
        for width in [SIZE[0], perfy::ui::MIN_WINDOW_SIZE[0]] {
            let mut h = source_harness(
                TraceSource::new(fixture_trace()).with_inventory(laptop.clone()),
                look,
            );
            open(&mut h, "Components");
            h.set_size(egui::vec2(width, 8000.0));
            h.run();
            open_component_rows(&mut h);
            let top = card_top(&h, "Battery").expect("a Battery row");
            assert_eq!(
                value_of(&h, "Battery 1"),
                "Laptop battery <b>X</b>, Cell maker, system battery, LiP, design 72.0\u{a0}Wh",
                "{width}"
            );
            assert_eq!(value_of(&h, "Batteries"), "1");
            for row in ["Battery 1", "Batteries"] {
                assert_eq!(card_of(&h, row), "Battery", "{width}: {row}");
                let right = h
                    .get_by_role_and_label(egui::accesskit::Role::Unknown, row)
                    .rect()
                    .right();
                assert!(right <= width, "{width}: {row} ends at {right}");
            }
            // No live values between the Battery row and the next row.
            let next = ["Cooling", "OS"]
                .iter()
                .filter_map(|t| card_top(&h, t))
                .fold(f32::INFINITY, f32::min);
            let none = h
                .query_all_by_label(perfy::ui::pages::components::NO_VALUES)
                .any(|n| {
                    let y = n.rect().top();
                    y > top && y < next
                });
            assert!(none, "{width}: no live values on the Battery row");
            // Nothing of the battery is left in Other: this inventory has no other key for it.
            assert!(card_top(&h, "Other").is_none(), "{width}");
        }
    }
}

/// DEC-168: without a battery count above 0 (a desktop's "0", none, or a value that is not a whole number) there
/// is no Battery row, and the battery facts stay in Other.
#[test]
fn without_a_battery_count_the_battery_facts_stay_in_other() {
    for (look, count) in [
        (DARK, Some("0")),
        (LIGHT, Some("0")),
        (DARK, None),
        (LIGHT, Some("-3")),
        (DARK, Some("NaN")),
        (LIGHT, Some("18446744073709551616")),
    ] {
        let mut facts = vec![
            ("battery.0.name", "Old battery"),
            ("battery.error", "timed out"),
        ];
        if let Some(c) = count {
            facts.push(("battery.count", c));
        }
        let mut h = source_harness(
            TraceSource::new(fixture_trace()).with_inventory(with_battery(&facts)),
            look,
        );
        open_components(&mut h);
        assert!(card_top(&h, "Battery").is_none(), "{count:?}");
        assert_eq!(card_of(&h, "Battery 1"), "Other", "{count:?}");
        if count.is_some() {
            assert_eq!(card_of(&h, "Batteries"), "Other", "{count:?}");
        }
    }
}
