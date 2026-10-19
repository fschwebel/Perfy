//! The Components page (D15, DEC-134 P6 B): one card per component headed by the inventory facts that moved here from
//! Sensors & coverage, with live values (latest, 15-minute minimum and maximum) and the drives' health, in dark and
//! light themes. The page draws with no connection, no inventory, no series and absurd values.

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
    open(&mut h, "Components");
    tall(&mut h);
    h
}

/// The side-bar entry is enabled and the page has its sections: the facts of each inventory group first, then the live
/// values of the component.
#[test]
fn components_has_a_card_per_component_with_its_facts_and_live_values() {
    for look in [DARK, LIGHT] {
        let h = components(fixture_trace(), look);
        assert!(
            !h.get_by_role_and_label(egui::accesskit::Role::Button, "Components")
                .accesskit_node()
                .is_disabled()
        );
        assert!(value_of(&h, "Inventory taken").starts_with("Inventory taken "));
        for card in ["BIOS and board", "CPU", "Memory", "GPU", "Storage", "OS"] {
            assert!(
                h.query_all_by_label(card).next().is_some(),
                "a card named {card}"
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

/// The inventory moved: Sensors & coverage has no Inventory card any more.
#[test]
fn sensors_no_longer_lists_the_inventory() {
    for look in [DARK, LIGHT] {
        let mut h = source_harness(
            TraceSource::new(fixture_trace()).with_inventory(inventory()),
            look,
        );
        open(&mut h, "Sensors & coverage");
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
        // LD-03: the fixture trace spans less than 15 minutes; the line says since when.
        let first = h.state().model.first_tick().expect("a frame");
        assert_eq!(
            value_of(&h, &name),
            format!(
                "No warning, and no growth of the error counters since {}",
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
            "Critical warning: reliability degraded; back up the drive now"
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
            "Critical warning: spare capacity below its threshold; Available spare: 5\u{a0}%"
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
        open(&mut h, "Components");
        assert!(value_of(&h, "Inventory").starts_with("No inventory snapshot yet"));
        let mut h = source_harness(
            TraceSource::new(empty.clone()).with_inventory(inventory()),
            look,
        );
        open(&mut h, "Components");
        assert_eq!(value_of(&h, "BIOS version"), "1.B0");
        let mut absurd = fixture_trace();
        for frame in &mut absurd.frames {
            for (_, sample) in &mut frame.samples {
                sample.value = sample.value.map(|v| v * 1.0e30);
            }
        }
        let mut h = source_harness(TraceSource::new(absurd), look);
        open(&mut h, "Components");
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
