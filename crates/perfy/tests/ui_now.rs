//! Behaviour tests of the Now page through AccessKit, in dark and light themes: the last value of every series of the
//! recorded E2E trace with its number style and SI unit, the time of the last sample, the limiter placeholder and the
//! process top-N; and the vendor sources (M5.11): the recorded E2E trace with the catalogue-built fixture of
//! `perfy::ui::fixture` overlaid (Ryzen Master SDK and PawnIO through the broker, ADLX, ADL, the session and the
//! Kraken through the agent, PresentMon), and the reasons the page gives when those sources deliver nothing.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use common::*;
use eframe::egui;
use egui_kittest::kittest::{NodeT, Queryable};
use perfy::ui::pages::now::{BOARD_CHECKED, BOARD_UNCHECKED, NEEDS_AGENT, tctl_text};
use perfy::ui::source::trace::TraceSource;
use perfy_model::identity::SourceName;
use perfy_model::status::{ReasonCode, SourceStatus};
use perfy_wire::ui::{ServiceState, SourceEntry, StatusReply};

/// The text of a value with a decimal point (LIGHT) is the DARK text with a comma: the tests compare LIGHT text.
fn light() -> egui_kittest::Harness<'static, perfy::ui::app::App> {
    source_harness(fixture_source(), LIGHT)
}

#[test]
fn every_vendor_series_shows_its_last_value_with_its_unit_in_both_themes() {
    let trace = fixture_trace();
    for look in [DARK, LIGHT] {
        let mut h = source_harness(fixture_source(), look);
        // The capture's own values, the idle drive (UIR-21) and the SoC voltage (UIR-22) are collapsed.
        open_capture_details(&mut h);
        open_idle(&mut h);
        open_header(&mut h, "Scheduler and counters");
        open_header(&mut h, "Unidentified inputs (not checked)");
        open_all(&mut h, "Engine loads and shared memory");
        let app = h.state();
        let last = last_samples(&trace);
        let mut checked = 0;
        for info in app.model.series.values() {
            // The session's values are in the session line (`the_session_line_names_the_foreground_and_game_mode`);
            // the classifier's labels are in the limiter line and the collector's own cost in About
            // (UIR-11: no Other card).
            if matches!(
                info.domain,
                perfy::ui::model::Domain::Session
                    | perfy::ui::model::Domain::Other
                    | perfy::ui::model::Domain::Power
            ) {
                continue;
            }
            let metric = info.metric();
            // UIR-21: of two sources of one quantity, the preferred one is shown under the quantity's name and
            // the other is in its hover text (`one_row_per_quantity_lists_the_other_source_on_hover`): PawnIO's
            // Tctl after the SDK's, PDH's dedicated VRAM usage after ADLX's VRAM used on the ADLX GPU.
            let source = info.desc.key.source.as_str();
            let adlx_gpu = app.model.series.values().any(|s| {
                s.desc.key.entity == info.desc.key.entity && s.desc.key.source.as_str() == "adlx"
            });
            if (metric, source) == ("cpu.tctl", "pawnio")
                || ((metric, source) == ("gpu.vram.dedicated", "pdh") && adlx_gpu)
            {
                assert!(!has_value(&h, &info.caption()), "{}", info.caption());
                continue;
            }
            let value = |m: &str| {
                app.model
                    .series
                    .values()
                    .find(|s| s.metric() == m && s.desc.key.entity == info.desc.key.entity)
                    .and_then(|s| last.get(&s.id).copied().flatten())
            };
            // UIR-22: the HTC limit is part of the Tctl text, "73.8 °C of 95.0 °C (21.2 °C headroom)"; BC-286:
            // an unconnected board input is not shown
            // (`unconnected_board_inputs_are_hidden_and_a_stopped_fan_is_shown`).
            if metric == "cpu.htc.limit" || app.model.is_unconnected(info) {
                assert!(!has_value(&h, &info.caption()), "{}", info.caption());
                continue;
            }
            // BC-286: a named fan header at 0 rpm says no fan is detected
            // (`an_empty_fan_header_says_no_fan_is_detected`).
            if app.model.is_empty_fan_header(info) {
                assert_eq!(value_of(&h, &info.caption()), "no fan detected");
                continue;
            }
            let (name, shown) = match last.get(&info.id).copied().flatten() {
                Some(t) if (metric, source) == ("cpu.tctl", "rmsdk") => (
                    "CPU package 0: Tctl".to_owned(),
                    tctl_text(app.profile(), t, value("cpu.htc.limit").expect("HTC limit")),
                ),
                Some(v) => (
                    info.caption(),
                    app.profile().quantity(info.desc.unit, metric, v),
                ),
                None => (info.caption(), "\u{2013}".to_owned()),
            };
            assert_eq!(value_of(&h, &name), shown, "{name}");
            checked += 1;
        }
        assert!(checked > 60, "{checked} values");
    }
}

/// UIR-22: PPT, TDC and EDC read "value / limit" with the share of the limit after a headroom bar; Tctl reads
/// against the HTC limit, in both themes.
#[test]
fn cpu_limits_show_value_limit_and_share() {
    use perfy_model::units::Unit;
    for look in [DARK, LIGHT] {
        let h = source_harness(fixture_source(), look);
        let p = profile(look);
        let model = &h.state().model;
        let last = |metric: &str| {
            model
                .series
                .values()
                .find(|s| s.metric() == metric && s.desc.key.source.as_str() == "rmsdk")
                .and_then(|s| model.last_value(s.id))
                .expect(metric)
        };
        for (name, metric, unit, limit) in [
            ("PPT", "cpu.ppt", Unit::Watt, 200.0),
            ("TDC", "cpu.tdc", Unit::Ampere, 160.0),
            ("EDC", "cpu.edc", Unit::Ampere, 225.0),
        ] {
            let v = last(metric);
            let caption = format!("CPU package 0: {name}");
            assert_eq!(value_of(&h, &caption), p.quantity(unit, metric, v));
            assert_eq!(
                value_of(&h, &format!("{caption} limit")),
                p.quantity(unit, metric, limit)
            );
            assert_eq!(
                value_of(&h, &format!("{caption}: share")),
                format!("{}\u{a0}%", p.number(v / limit * 100.0, 0))
            );
        }
        let tctl = last("cpu.tctl");
        assert_eq!(
            value_of(&h, "CPU package 0: Tctl"),
            tctl_text(&p, tctl, 95.0)
        );
        assert_eq!(
            value_of(&h, "CPU package 0: Tctl: share"),
            format!("{}\u{a0}%", p.number(tctl / 95.0 * 100.0, 0))
        );
        assert!(!has_value(&h, "CPU package 0: HTC limit"));
    }
}

#[test]
fn temperatures_name_their_source_and_ccd() {
    let h = light();
    assert!(value_of(&h, "CPU package 0: Tctl").contains("\u{a0}°C of 95.0\u{a0}°C"));
    for name in [
        "CPU CCD 0: Temperature",
        "CPU CCD 1: Temperature",
        "DIMM 0x51: Temperature",
        "Board temp0 (CPU): Temperature",
        "Kraken: Coolant",
    ] {
        assert!(value_of(&h, name).ends_with("\u{a0}°C"), "{name}");
    }
    assert_eq!(
        value_of(&h, "CPU package 0: Core voltage").len(),
        "1.236\u{a0}V".len()
    );
    assert_eq!(value_of(&h, "Board vin0 (+12 V): Voltage"), "12.096\u{a0}V");
}

#[test]
fn the_gpu_card_shows_adlx_temperatures_power_clocks_fan_and_vram() {
    let h = light();
    let gpu = h
        .state()
        .model
        .series
        .values()
        .find(|s| s.desc.key.source.as_str() == "adlx")
        .expect("adlx series")
        .entity_label
        .clone();
    for (metric, unit) in [
        ("Edge temperature", "\u{a0}°C"),
        ("Hotspot temperature", "\u{a0}°C"),
        ("Memory temperature", "\u{a0}°C"),
        ("Board power", "\u{a0}W"),
        ("Clock", "\u{a0}GHz"),
        ("Memory clock", "\u{a0}GHz"),
        ("Fan", "\u{a0}rpm"),
        ("Fan duty", "\u{a0}%"),
        ("VRAM used", "\u{a0}GiB"),
        ("Memory controller load", "\u{a0}%"),
    ] {
        let name = format!("{gpu}: {metric}");
        assert!(value_of(&h, &name).ends_with(unit), "{name}");
    }
}

/// The PCI ids of the fixture's GPUs, the ADLX one (discrete) first, and an inventory that lists them with
/// names, the integrated one first.
fn named_gpus() -> (Vec<String>, perfy_wire::ui::InventorySnapshot) {
    let probe = source_harness(fixture_source(), LIGHT);
    let model = &probe.state().model;
    let mut pcis: Vec<(bool, String)> = Vec::new();
    for s in model.series.values() {
        let Some(pci) = perfy::ui::pages::now::pci_id(s.desc.key.entity.as_str()) else {
            continue;
        };
        if !pcis.iter().any(|(_, p)| *p == pci) {
            let adlx = model.series.values().any(|o| {
                o.desc.key.entity == s.desc.key.entity && o.desc.key.source.as_str() == "adlx"
            });
            pcis.push((adlx, pci));
        }
    }
    pcis.sort_by_key(|(adlx, _)| !adlx);
    let pcis: Vec<String> = pcis.into_iter().map(|(_, p)| p).collect();
    assert!(pcis.len() >= 2, "{pcis:?}");
    let item = |k: String, v: &str| perfy_wire::ui::InventoryItem {
        key: perfy_wire::ui::InventoryKey::new(&k).expect("key"),
        value: v.to_owned(),
    };
    let mut items = Vec::new();
    for (i, (pci, name, kind)) in [
        (&pcis[1], "AMD Radeon(TM) Graphics", "integrated"),
        (&pcis[0], "AMD Radeon RX 9070", "discrete"),
    ]
    .into_iter()
    .enumerate()
    {
        items.push(item(format!("gpu.{i}.device"), pci));
        items.push(item(format!("gpu.{i}.name"), name));
        items.push(item(format!("gpu.{i}.kind"), kind));
    }
    let inventory = perfy_wire::ui::InventorySnapshot {
        taken_at: last_tick(&fixture_trace()),
        items,
    };
    (pcis, inventory)
}

/// BC-301, UIR-23: each GPU is its own block (an AccessKit Group) named after the inventory's GPU with its kind,
/// the discrete GPU first although the inventory lists it second; every row of a GPU is inside its block and no
/// other; the PCI id is in the heading's hover text only, in both themes.
#[test]
fn each_gpu_is_a_named_block_holding_its_own_rows() {
    use egui::accesskit::Role;
    let (pcis, inventory) = named_gpus();
    for look in [DARK, LIGHT] {
        let mut h = source_harness(fixture_source().with_inventory(inventory.clone()), look);
        // DEC-177 (2): the larger tiles take two rows here; the cards below them are read on a tall page.
        tall(&mut h);
        let names: Vec<String> = h
            .query_all_by_role(Role::Group)
            .filter_map(|b| b.accesskit_node().label())
            .filter(|l| l.starts_with("AMD Radeon"))
            .collect();
        assert_eq!(
            names,
            [
                "AMD Radeon RX 9070 (discrete)",
                "AMD Radeon(TM) Graphics (integrated)"
            ]
        );
        // PA-03: the rows are named by the GPU's inventory name, as in History, not by its PCI id.
        let prefixes = ["AMD Radeon RX 9070: ", "AMD Radeon Graphics (integrated): "];
        let gpu_row = |l: &str| prefixes.iter().any(|p| l.starts_with(p));
        assert_eq!(pcis.len(), 2);
        for (name, own) in names.iter().zip(prefixes) {
            let block = h.get_by_role_and_label(Role::Group, name);
            let rows: Vec<String> = block
                .query_all_by_label_contains(": ")
                .filter_map(|n| n.accesskit_node().label())
                .filter(|l| gpu_row(l))
                .collect();
            assert!(!rows.is_empty(), "{name}");
            assert!(rows.iter().all(|r| r.starts_with(own)), "{name}: {rows:?}");
        }
        // Every GPU row of the page is in a block.
        let in_blocks: usize = names
            .iter()
            .map(|n| {
                h.get_by_role_and_label(Role::Group, n)
                    .query_all_by_label_contains(": ")
                    // A row's node, not a container whose text mentions a GPU (LUI-28: the collapsed details).
                    .filter(|r| r.accesskit_node().label().is_some_and(|l| gpu_row(&l)))
                    .count()
            })
            .sum();
        let all = h
            .query_all_by_label_contains(": ")
            .filter(|n| n.accesskit_node().label().is_some_and(|l| gpu_row(&l)))
            .filter(|n| {
                !n.accesskit_node()
                    .label()
                    .unwrap_or_default()
                    .starts_with("Summary")
            })
            .count();
        assert_eq!(in_blocks, all);
        assert!(h.query_by_label_contains("PCI id").is_none());
        h.get_by_label("AMD Radeon RX 9070").hover();
        h.run_steps(60);
        let hover = format!("PCI id {}", pcis[0]);
        assert!(h.query_by_label(&hover).is_some(), "no hover {hover:?}");
    }
}

/// Without an inventory, a GPU block is titled by its PCI ids, without a kind.
#[test]
fn without_an_inventory_a_gpu_block_is_titled_by_its_pci_ids() {
    let (pcis, _) = named_gpus();
    let h = source_harness(fixture_source(), LIGHT);
    let names: Vec<String> = h
        .query_all_by_role(egui::accesskit::Role::Group)
        .filter_map(|b| b.accesskit_node().label())
        .filter(|l| l.starts_with("GPU "))
        .collect();
    for pci in &pcis {
        assert!(names.contains(&format!("GPU {pci}")), "{names:?}");
    }
}

/// BC-301: each drive of the Storage card is its own block titled by its model and, from the inventory, its
/// medium, in both themes.
#[test]
fn each_drive_is_a_block_with_its_medium() {
    use egui::accesskit::Role;
    let probe = source_harness(fixture_source(), LIGHT);
    let drives: Vec<String> = probe
        .state()
        .model
        .by_domain(perfy::ui::model::Domain::Disk)
        .into_iter()
        .map(|(label, _)| label)
        .collect();
    assert!(!drives.is_empty());
    let item = |k: String, v: &str| perfy_wire::ui::InventoryItem {
        key: perfy_wire::ui::InventoryKey::new(&k).expect("key"),
        value: v.to_owned(),
    };
    let mut items = Vec::new();
    for (i, d) in drives.iter().enumerate() {
        items.push(item(format!("disk.{i}.model"), d));
        items.push(item(format!("disk.{i}.class"), "hdd"));
    }
    let inventory = perfy_wire::ui::InventorySnapshot {
        taken_at: last_tick(&fixture_trace()),
        items,
    };
    for look in [DARK, LIGHT] {
        let h = source_harness(fixture_source().with_inventory(inventory.clone()), look);
        let blocks: Vec<String> = h
            .query_all_by_role(Role::Group)
            .filter_map(|b| b.accesskit_node().label())
            .filter(|l| drives.iter().any(|d| l.starts_with(d.as_str())))
            .collect();
        assert!(!blocks.is_empty());
        for b in &blocks {
            assert!(b.ends_with(" (HDD)"), "{b}");
            let rows: Vec<String> = h
                .get_by_role_and_label(Role::Group, b)
                .query_all_by_label_contains(": ")
                .filter_map(|n| n.accesskit_node().label())
                .collect();
            assert!(!rows.is_empty(), "{b}");
            // PA-03: the rows are named by the drive's inventory name, as the block.
            assert!(
                rows.iter().all(|r| r.starts_with(&format!("{b}: "))),
                "{rows:?}"
            );
        }
    }
}

/// LUI-51, LUI-17: with the inventory's drive letters (`disk.N.volumes`) and system flag (`disk.N.system`), each
/// drive's block is headed by its letters, model and medium ("C: <model> (NVMe)"), the system drive first and the
/// others by letter, in both themes.
#[test]
fn drives_are_headed_by_their_letters_system_drive_first() {
    use egui::accesskit::Role;
    let probe = source_harness(fixture_source(), LIGHT);
    let drives: Vec<String> = probe
        .state()
        .model
        .by_domain(perfy::ui::model::Domain::Disk)
        .into_iter()
        .map(|(label, _)| label)
        .collect();
    assert!(drives.len() >= 2, "{drives:?}");
    let item = |k: String, v: &str| perfy_wire::ui::InventoryItem {
        key: perfy_wire::ui::InventoryKey::new(&k).expect("key"),
        value: v.to_owned(),
    };
    // The catalogue's last drive holds Windows on C:; the others take letters from E: in reverse order.
    let n = drives.len();
    let mut items = Vec::new();
    let mut expected = Vec::new();
    for (i, d) in drives.iter().enumerate() {
        let letter = if i == n - 1 {
            'C'
        } else {
            char::from(b'E' + u8::try_from(n - 2 - i).expect("few drives"))
        };
        items.push(item(format!("disk.{i}.model"), d));
        items.push(item(format!("disk.{i}.class"), "nvme"));
        items.push(item(format!("disk.{i}.volumes"), &format!("{letter}:")));
        if letter == 'C' {
            items.push(item(format!("disk.{i}.system"), "yes"));
        }
        expected.push((letter, format!("{letter}: {d} (NVMe)")));
    }
    expected.sort();
    let expected: Vec<String> = expected.into_iter().map(|(_, h)| h).collect();
    let inventory = perfy_wire::ui::InventorySnapshot {
        taken_at: last_tick(&fixture_trace()),
        items,
    };
    for look in [DARK, LIGHT] {
        let mut h = source_harness(fixture_source().with_inventory(inventory.clone()), look);
        open_idle(&mut h);
        let blocks: Vec<String> = h
            .query_all_by_role(Role::Group)
            .filter_map(|b| b.accesskit_node().label())
            .filter(|l| expected.contains(l))
            .collect();
        let mut in_order = expected.clone();
        in_order.retain(|e| blocks.contains(e));
        assert!(!blocks.is_empty(), "no drive headed by its letters");
        assert_eq!(blocks, in_order);
    }
}

/// The model of the drive of [`disk_source`].
const TEST_DRIVE: &str = "Test HDD 8TB";

/// A drive over 100 s that reads and writes, then does no read in its last second: PDH then gives no read
/// latency, without a flag, or with `latency_flags` when it is a source error.
fn disk_source(latency_flags: perfy_model::frame::SampleFlags) -> TraceSource {
    use perfy_model::identity::EntityKey;
    use perfy_model::metrics::desc;
    use perfy_replay::scenario::{ScenarioBuilder, Signal};
    let end = trace().frames.last().expect("frames").tick;
    let start =
        perfy_model::time::Timestamp::from_micros((end.micros() / 1_000_000 - 100) * 1_000_000);
    let group = perfy_model::frame::GroupId(7);
    let mut b = ScenarioBuilder::new("ui_idle_reads", "test drive without reads", start, 100)
        .expect("scenario");
    b.group(group, 1_000_000).expect("group");
    let drive = EntityKey::disk(TEST_DRIVE, "0000000000000009").expect("disk key");
    for (metric, signal) in [
        (
            "disk.read.bytes",
            Signal::steps(&[(0.0, 2.0e6), (99.0, 0.0)]),
        ),
        ("disk.write.bytes", Signal::constant(1.0e6)),
        ("disk.read.ops", Signal::steps(&[(0.0, 40.0), (99.0, 0.0)])),
        ("disk.write.ops", Signal::constant(20.0)),
        (
            "disk.read.latency",
            Signal::constant(0.005).dropout(99.0, 100.0, latency_flags),
        ),
        ("disk.write.latency", Signal::constant(0.002)),
    ] {
        b.series(
            group,
            desc(metric, drive.clone(), "pdh").expect("catalogued"),
            signal,
        )
        .expect("series");
    }
    TraceSource::new(b.build().expect("trace"))
}

/// One series of a test scenario: metric, entity, source, signal.
type ScenarioSeries<'a> = (
    &'a str,
    perfy_model::identity::EntityKey,
    &'a str,
    perfy_replay::scenario::Signal,
);

/// A 100-s trace that ends where the committed trace ends, one group at 1 s, with `series` in that catalogue
/// order.
fn scenario_source(series: Vec<ScenarioSeries>) -> TraceSource {
    scenario_every(1, series)
}

/// [`scenario_source`] with a group period of `period_s` seconds.
fn scenario_every(period_s: i64, series: Vec<ScenarioSeries>) -> TraceSource {
    TraceSource::new(scenario_trace(period_s, series))
}

/// The trace of [`scenario_every`].
fn scenario_trace(period_s: i64, series: Vec<ScenarioSeries>) -> perfy_replay::trace::Trace {
    use perfy_replay::scenario::ScenarioBuilder;
    let end = trace().frames.last().expect("frames").tick;
    // The start on the group's grid.
    let start_s = (end.micros() / 1_000_000 - 100).div_euclid(period_s) * period_s;
    let start = perfy_model::time::Timestamp::from_micros(start_s * 1_000_000);
    let group = perfy_model::frame::GroupId(7);
    let mut b = ScenarioBuilder::new("ui_now_case", "test case", start, 100).expect("scenario");
    b.group(group, period_s * 1_000_000).expect("group");
    for (metric, entity, source, signal) in series {
        b.series(
            group,
            perfy_model::metrics::desc(metric, entity, source).expect("catalogued"),
            signal,
        )
        .expect("series");
    }
    b.build().expect("trace")
}

/// The PnP instance ids of an integrated and a discrete GPU.
const IGPU: &str = r"PCI\VEN_1002&DEV_13C0&SUBSYS_00000000&REV_00\0&0&0&00000001";
const DGPU: &str = r"PCI\VEN_1002&DEV_7550&SUBSYS_00000000&REV_00\0&0&0&00000002";

/// Two GPUs with ADLX load and VRAM, the integrated one first in the catalogue (as ADLX lists them).
fn two_gpus(igpu_load: f64, dgpu_load: f64) -> TraceSource {
    use perfy_model::identity::EntityKey;
    use perfy_replay::scenario::Signal;
    let mut series = Vec::new();
    for (pnp, load, vram) in [(IGPU, igpu_load, 3.0e6), (DGPU, dgpu_load, 1.1e10)] {
        let key = EntityKey::gpu(pnp).expect("gpu key");
        series.push(("gpu.util", key.clone(), "adlx", Signal::constant(load)));
        series.push(("gpu.vram.used", key, "adlx", Signal::constant(vram)));
    }
    scenario_source(series)
}

/// An inventory naming the GPUs of [`two_gpus`] with their kinds.
fn two_gpus_inventory() -> perfy_wire::ui::InventorySnapshot {
    let item = |k: &str, v: &str| perfy_wire::ui::InventoryItem {
        key: perfy_wire::ui::InventoryKey::new(k).expect("key"),
        value: v.to_owned(),
    };
    perfy_wire::ui::InventorySnapshot {
        taken_at: last_tick(&trace()),
        items: vec![
            item("gpu.0.device", "1002:13C0"),
            item("gpu.0.kind", "integrated"),
            item("gpu.0.name", "AMD Radeon(TM) Graphics"),
            item("gpu.1.device", "1002:7550"),
            item("gpu.1.kind", "discrete"),
            item("gpu.1.name", "AMD Radeon RX 9070"),
        ],
    }
}

/// BC-330: the GPU tile shows the discrete GPU of the inventory, also while the integrated one is busier and
/// comes first in the catalogue, and names it; without an inventory, the busier GPU; in both themes.
#[test]
fn the_gpu_tile_shows_the_discrete_gpu_not_the_first_listed() {
    use perfy_model::units::Unit;
    for look in [DARK, LIGHT] {
        let p = profile(look);
        let h = source_harness(two_gpus(0.0, 0.74), look);
        assert_eq!(
            value_of(&h, "Summary: GPU"),
            p.quantity(Unit::Ratio, "gpu.util", 0.74)
        );
        assert_eq!(value_of(&h, "Summary: GPU: Device"), "GPU 1002:7550");
        let h = source_harness(
            two_gpus(0.5, 0.1).with_inventory(two_gpus_inventory()),
            look,
        );
        assert_eq!(
            value_of(&h, "Summary: GPU"),
            p.quantity(Unit::Ratio, "gpu.util", 0.1)
        );
        assert_eq!(value_of(&h, "Summary: GPU: Device"), "AMD Radeon RX 9070");
    }
}

/// H2-02: the Components page lists the discrete GPU's values before an integrated GPU whose name sorts first
/// ("Intel(R) UHD Graphics 770 (integrated)" before "NVIDIA GeForce RTX 4070"), in both themes.
#[test]
fn the_components_gpu_card_lists_the_discrete_gpu_first() {
    use perfy_model::identity::EntityKey;
    use perfy_replay::scenario::Signal;
    const INTEL: &str = r"PCI\VEN_8086&DEV_4680&SUBSYS_00000000&REV_00\0&0&0&00000001";
    const NVIDIA: &str = r"PCI\VEN_10DE&DEV_2786&SUBSYS_00000000&REV_A1\0&0&0&00000002";
    let item = |k: &str, v: &str| perfy_wire::ui::InventoryItem {
        key: perfy_wire::ui::InventoryKey::new(k).expect("key"),
        value: v.to_owned(),
    };
    let inventory = perfy_wire::ui::InventorySnapshot {
        taken_at: last_tick(&trace()),
        items: vec![
            item("gpu.0.device", "8086:4680"),
            item("gpu.0.kind", "integrated"),
            item("gpu.0.name", "Intel(R) UHD Graphics 770"),
            item("gpu.1.device", "10DE:2786"),
            item("gpu.1.kind", "discrete"),
            item("gpu.1.name", "NVIDIA GeForce RTX 4070"),
        ],
    };
    for look in [DARK, LIGHT] {
        let mut series = Vec::new();
        for pnp in [INTEL, NVIDIA] {
            let key = EntityKey::gpu(pnp).expect("gpu key");
            series.push(("gpu.util", key, "adlx", Signal::constant(0.2)));
        }
        let mut h = source_harness(
            scenario_source(series).with_inventory(inventory.clone()),
            look,
        );
        open_components(&mut h);
        let captions = h.state().model.series.values().map(|s| s.caption());
        let (intel, nvidia): (Vec<String>, Vec<String>) =
            captions.partition(|c| c.contains("Intel"));
        assert!(!intel.is_empty() && !nvidia.is_empty());
        let y = |caption: &str| {
            h.query_all_by_label(caption)
                .filter_map(|n| n.accesskit_node().raw_bounds().map(|b| b.y0))
                .fold(f64::MAX, f64::min)
        };
        assert!(y(&nvidia[0]) < y(&intel[0]), "{nvidia:?} before {intel:?}");
    }
}

/// BC-330: the CPU tile's Tctl is the source the CPU card shows (the SDK's), also when PawnIO's Tctl comes first
/// in the catalogue, in both themes.
#[test]
fn the_cpu_tile_shows_the_tctl_source_of_the_card() {
    use perfy_model::identity::EntityKey;
    use perfy_model::units::Unit;
    use perfy_replay::scenario::Signal;
    let pkg = EntityKey::parse("cpu/pkg0").expect("key");
    let source = || {
        scenario_source(vec![
            ("cpu.tctl", pkg.clone(), "pawnio", Signal::constant(70.0)),
            ("cpu.tctl", pkg.clone(), "rmsdk", Signal::constant(71.5)),
        ])
    };
    for look in [DARK, LIGHT] {
        let p = profile(look);
        let h = source_harness(source(), look);
        let shown = p.quantity(Unit::Celsius, "cpu.tctl", 71.5);
        assert_eq!(value_of(&h, "Summary: CPU: Tctl"), format!("Tctl {shown}"));
        assert_eq!(value_of(&h, "CPU package 0: Tctl"), shown);
    }
}

/// BC-302: a drive without reads in the last second has no read latency (PDH gives none): the row shows a dash in
/// the normal colour without a warning state, and its hover text says why, in both themes; a source error keeps
/// the warning state.
#[test]
fn a_latency_without_operations_is_no_warning() {
    use perfy_model::frame::SampleFlags;
    let row = format!("{TEST_DRIVE}: Read latency");
    let state = format!("{row} status");
    for look in [DARK, LIGHT] {
        let mut h = source_harness(disk_source(SampleFlags::NONE), look);
        assert_eq!(value_of(&h, &row), "\u{2013}");
        assert_eq!(
            h.get_by_label(&state).rect().width(),
            0.0,
            "a visible state"
        );
        // Below the fold of the 900-point window (DEC-174's sizes): scrolled to, as a user does.
        h.get_by_label(&row).scroll_to_me();
        h.run_steps(3);
        h.get_by_label(&row).hover();
        h.run_steps(60);
        let hover = h
            .query_all_by_label_contains("no reads in the last second")
            .count();
        assert!(hover > 0, "no hover text naming the missing reads");
        let h = source_harness(disk_source(SampleFlags::SOURCE_ERROR), look);
        assert!(
            h.get_by_label(&state).rect().width() > 0.0,
            "no state on an error"
        );
    }
}

/// BC-302: while the target presents no frame (the last 20 s: PresentMon's provider writes the frame rate at 0
/// and no other frame value), the frame times read as a dash with "no frames in the last second" and no stale
/// state, in both themes.
#[test]
fn frame_values_without_frames_are_no_warning() {
    let end = last_tick(&fixture_trace());
    let cut = end.checked_add_micros(-20_000_000).expect("in range");
    let mut trace = with_samples("frame.fps", "presentmon", |t, v| {
        if t > cut { Some(0.0) } else { v }
    });
    let kept: Vec<perfy_model::identity::SeriesId> = trace
        .header
        .series
        .iter()
        .filter(|s| {
            let m = s.desc.key.metric.as_str();
            !m.starts_with("frame.")
                || ["frame.fps", "frame.pid"].contains(&m)
                || m.starts_with("frame.capture.")
        })
        .map(|s| s.id)
        .collect();
    for frame in &mut trace.frames {
        if frame.tick > cut {
            frame.samples.retain(|(i, _)| kept.contains(i));
        }
    }
    for look in [DARK, LIGHT] {
        let mut h = source_harness(TraceSource::new(trace.clone()), look);
        let row = h
            .query_all_by_label_contains(": Frame time p50")
            .filter_map(|n| n.accesskit_node().label())
            .find(|l| !l.contains("status") && !l.contains("15 min"))
            .expect("a frame time row");
        assert_eq!(value_of(&h, &row), "\u{2013}");
        assert_eq!(
            h.get_by_label(&format!("{row} status")).rect().width(),
            0.0,
            "a visible state"
        );
        // Scrolled to first, as a user does: the row may sit below the first screen.
        h.get_by_label(&row).scroll_to_me();
        h.run();
        h.get_by_label(&row).hover();
        h.run_steps(60);
        assert!(
            h.query_all_by_label_contains("no frames in the last second")
                .count()
                > 0,
            "no hover text naming the missing frames"
        );
    }
}

/// Opens the Frames card's "Capture details" (below the first screen: scrolled to first, as a user does).
fn open_capture_details(h: &mut egui_kittest::Harness<'static, perfy::ui::app::App>) {
    open_header(h, "Capture details");
}

/// Opens every collapsed header `label` (one per GPU), each scrolled to first as a user does.
fn open_all(h: &mut egui_kittest::Harness<'static, perfy::ui::app::App>, label: &str) {
    let n = h.query_all_by_label(label).count();
    for i in 0..n {
        h.query_all_by_label(label)
            .nth(i)
            .expect("a header")
            .scroll_to_me();
        h.run();
        h.query_all_by_label(label)
            .nth(i)
            .expect("a header")
            .click();
        h.run();
    }
}

/// Opens the collapsed header `label`, scrolled to first as a user does.
fn open_header(h: &mut egui_kittest::Harness<'static, perfy::ui::app::App>, label: &str) {
    h.get_by_label(label).scroll_to_me();
    h.run();
    h.get_by_label(label).click();
    h.run();
}

/// BC-286: unnamed Super I/O inputs that read only 0 (temperatures 4-10 of an MSI 800-series board) are unconnected
/// and not shown as "0.0 °C"; a named input that reads 0, a stopped fan, keeps its row.
#[test]
fn unconnected_board_inputs_are_hidden_and_a_stopped_fan_is_shown() {
    let h = light();
    let shown: Vec<bool> = ["Board temp4: Temperature", "Board temp7: Temperature"]
        .iter()
        .map(|name| has_value(&h, name))
        .collect();
    // BC-286 (LUI-22): the named header keeps its row, which says no fan is detected after a minute at 0 rpm.
    assert_eq!(
        (shown, value_of(&h, "Board fan2 (SYS_FAN1): Speed")),
        (vec![false, false], "no fan detected".to_owned())
    );
}

/// BC-286 (LUI-22): a named fan header at 0 rpm for the whole ring (CPU_FAN1 beside an AIO pump) reads "no fan
/// detected" in the weak colour with the reading in its hover text, not "0 rpm" next to its duty; a fan that
/// stopped for less than a minute still reads "0 rpm"; in both themes.
#[test]
fn an_empty_fan_header_says_no_fan_is_detected() {
    use perfy_model::identity::EntityKey;
    use perfy_replay::scenario::Signal;
    let fan = EntityKey::chip("nct6687d-r.fan0").expect("key");
    let source = |speed: Signal| {
        scenario_source(vec![
            ("board.fan.speed", fan.clone(), "pawnio", speed),
            (
                "board.fan.duty",
                fan.clone(),
                "pawnio",
                Signal::constant(1.0),
            ),
        ])
    };
    let name = "Board fan0 (CPU_FAN1): Speed";
    for look in [DARK, LIGHT] {
        let mut h = source_harness(source(Signal::constant(0.0)), look);
        // NOW-COLUMNS: one column at this width; the row is below the default window.
        tall(&mut h);
        assert_eq!(value_of(&h, name), "no fan detected");
        h.get_by_label(name).hover();
        h.run_steps(60);
        assert!(
            h.query_all_by_label_contains("0 rpm for a minute or more")
                .count()
                > 0,
            "no hover text"
        );
        let h = source_harness(source(Signal::steps(&[(0.0, 900.0), (80.0, 0.0)])), look);
        assert_eq!(value_of(&h, name), "0\u{a0}rpm");
    }
}

/// Bug class BC-3048 (item 309, DEC-223): a fan speed written once per 2 s Super I/O reading, one reading of which
/// was found a tick late and the next on time, keeps its 2 s period: 4 s after its last reading (a step pending its
/// confirmation writes nothing for one cycle) its row reads fresh; with the shortest interval as the period (1 s) it
/// read "stale: no sample for 4 s". 6 s after it, it is old. In both themes.
#[test]
fn a_two_second_fan_reads_fresh_across_a_pending_cycle() {
    use perfy_model::identity::EntityKey;
    use perfy_replay::scenario::Signal;
    let fan = EntityKey::chip("nct6687d-r.fan0").expect("key");
    // Readings at the even offsets, the one at 50 found at 51; `last` is the offset of the last one (the clock reads
    // offset 100).
    let source = |last: usize| {
        let mut trace = scenario_trace(
            1,
            vec![
                (
                    "board.fan.speed",
                    fan.clone(),
                    "pawnio",
                    Signal::constant(1200.0),
                ),
                (
                    "mem.used",
                    EntityKey::memory(),
                    "pdh-mem",
                    Signal::constant(8.0e9),
                ),
            ],
        );
        let id = trace
            .header
            .series
            .iter()
            .find(|s| s.desc.key.source.as_str() == "pawnio")
            .map(|s| s.id)
            .expect("the fan series");
        for (i, frame) in trace.frames.iter_mut().enumerate() {
            let read = (i % 2 == 0 && i != 50 || i == 51) && i <= last;
            if !read {
                frame.samples.retain(|(s, _)| *s != id);
            }
        }
        TraceSource::new(trace).with_status(StatusReply {
            state: ServiceState::Running,
            config_error: false,
            no_agent_in_session: false,
            sources: vec![
                entry("pawnio", SourceStatus::Ok),
                entry("pdh-mem", SourceStatus::Ok),
            ],
        })
    };
    let state = "Board fan0 (CPU_FAN1): Speed status";
    for look in [DARK, LIGHT] {
        let mut h = source_harness(source(96), look);
        tall(&mut h);
        let fresh = value_of(&h, state);
        assert!(fresh.starts_with("fresh;"), "{fresh}");
        let mut h = source_harness(source(94), look);
        tall(&mut h);
        let old = value_of(&h, state);
        assert!(old.starts_with("stale: no sample for 6\u{a0}s"), "{old}");
    }
}

/// DEC-202 (item 241): an ACPI thermal zone is a Board row named by its zone while no CPU temperature is read, and
/// is left out while one is; in both themes.
#[test]
fn a_thermal_zone_shows_only_while_no_cpu_temperature_is_read() {
    use perfy_model::identity::EntityKey;
    use perfy_replay::scenario::Signal;
    let zone = EntityKey::chip(r"acpitz:\_TZ.THM0").expect("key");
    let name = "Thermal zone THM0: Temperature";
    let series = |with_cpu: bool| {
        let mut s = vec![(
            "board.temp.zone",
            zone.clone(),
            "pdh-tz",
            Signal::constant(55.1),
        )];
        if with_cpu {
            s.push((
                "cpu.tctl",
                EntityKey::cpu_package(0),
                "pawnio",
                Signal::constant(61.0),
            ));
        }
        s
    };
    for look in [DARK, LIGHT] {
        let mut h = source_harness(scenario_source(series(false)), look);
        tall(&mut h);
        let value = value_of(&h, name);
        assert!(value.starts_with("55"), "{value}");
        let mut h = source_harness(scenario_source(series(true)), look);
        tall(&mut h);
        assert!(!has_value(&h, name));
    }
}

/// LB-18: the duty of a header with no fan detected is the board's output, not a fan's: it reads a dash, with the
/// reason in its hover text; a fan that stopped for less than a minute keeps its duty.
#[test]
fn the_duty_of_a_header_with_no_fan_reads_a_dash() {
    use perfy_model::identity::EntityKey;
    use perfy_replay::scenario::Signal;
    let fan = EntityKey::chip("nct6687d-r.fan0").expect("key");
    let source = |speed: Signal| {
        scenario_source(vec![
            ("board.fan.speed", fan.clone(), "pawnio", speed),
            (
                "board.fan.duty",
                fan.clone(),
                "pawnio",
                Signal::constant(1.0),
            ),
        ])
    };
    let duty = "Board fan0 (CPU_FAN1): Duty";
    for look in [DARK, LIGHT] {
        let mut h = source_harness(source(Signal::constant(0.0)), look);
        // NOW-COLUMNS: one column at this width; the row is below the default window.
        tall(&mut h);
        assert_eq!(value_of(&h, duty), "\u{2013}");
        h.get_by_label(duty).hover();
        h.run_steps(60);
        assert!(
            h.query_all_by_label_contains("output of the board").count() > 0,
            "no hover text"
        );
        let h = source_harness(source(Signal::steps(&[(0.0, 900.0), (80.0, 0.0)])), look);
        assert_eq!(value_of(&h, duty), "100\u{a0}%");
    }
}

/// LUI-19, LUI-50: the DIMM temperatures are named by their slot from the inventory ("DIMM A2 temperature",
/// SMBus 0x51 is the second slot) and share the memory's grid, their values in the column of the memory's values;
/// the card's title "Memory" is not repeated as a heading; without an inventory the address stays; in both themes.
#[test]
fn dimm_temperatures_are_named_by_slot_in_the_memory_grid() {
    let item = |k: String, v: &str| perfy_wire::ui::InventoryItem {
        key: perfy_wire::ui::InventoryKey::new(&k).expect("key"),
        value: v.to_owned(),
    };
    let mut items = Vec::new();
    for (j, (locator, populated)) in [
        ("DIMMA1", "no"),
        ("DIMMA2", "yes"),
        ("DIMMB1", "no"),
        ("DIMMB2", "yes"),
    ]
    .into_iter()
    .enumerate()
    {
        items.push(item(format!("memory.slot.{j}.locator"), locator));
        items.push(item(format!("memory.slot.{j}.populated"), populated));
    }
    let inventory = perfy_wire::ui::InventorySnapshot {
        taken_at: last_tick(&fixture_trace()),
        items,
    };
    for look in [DARK, LIGHT] {
        let h = source_harness(fixture_source().with_inventory(inventory.clone()), look);
        for label in ["DIMM A2 temperature", "DIMM B2 temperature"] {
            assert!(h.query_by_label(label).is_some(), "no row {label:?}");
        }
        let used = h.get_by_label("Memory: Used").rect();
        let dimm = h.get_by_label("DIMM 0x51: Temperature").rect();
        // The values of one grid end at one edge (right-aligned live-value cells, BC-600).
        assert!(
            (used.right() - dimm.right()).abs() < 1.0,
            "{used:?} {dimm:?}"
        );
        // The summary tile's title and the card's title only.
        assert_eq!(h.query_all_by_label("Memory").count(), 2);
    }
    let h = source_harness(fixture_source(), LIGHT);
    assert!(h.query_by_label("DIMM 0x51").is_some());
}

/// LUI-20, LUI-21: the board's named inputs read by their board name ("+12 V", the Super I/O input in the hover
/// text), the inputs without a name are collapsed under "Unidentified inputs (not checked)", and the fans form one
/// table (Header, Speed, Duty) named by header, a dash where no duty is read; in both themes.
#[test]
fn board_inputs_go_by_name_and_fans_form_one_table() {
    for look in [DARK, LIGHT] {
        let mut h = source_harness(fixture_source(), look);
        for label in ["VRM MOS", "+12 V", "Vcore"] {
            assert!(h.query_by_label(label).is_some(), "no row {label:?}");
        }
        for old in [
            "temp2 (VRM MOS)",
            "vin0 (+12 V)",
            "fan2 (SYS_FAN1)",
            "Board fan0 (CPU_FAN1)",
        ] {
            assert!(h.query_by_label(old).is_none(), "{old:?} still shown");
        }
        assert!(!has_value(&h, "Board vin5: Voltage"));
        open_header(&mut h, "Unidentified inputs (not checked)");
        assert!(has_value(&h, "Board vin5: Voltage"));
        for heading in ["Header", "Speed", "Duty"] {
            assert!(
                h.query_by_label(heading).is_some(),
                "no heading {heading:?}"
            );
        }
        for header in ["CPU_FAN1", "PUMP_SYS1", "SYS_FAN1"] {
            assert!(h.query_by_label(header).is_some(), "no fan {header:?}");
        }
        // The values are right-aligned in cells of one width (BC-600): the column is the right edge.
        let speed = |name: &str| h.get_by_label(name).rect().right();
        assert!(
            (speed("Board fan0 (CPU_FAN1): Speed") - speed("Board fan2 (SYS_FAN1): Speed")).abs()
                < 1.0,
            "fan speeds in one column"
        );
        h.get_by_label("Board vin0 (+12 V): Voltage").scroll_to_me();
        h.run();
        h.get_by_label("Board vin0 (+12 V): Voltage").hover();
        h.run_steps(60);
        assert!(
            h.query_all_by_label_contains("Super I/O input vin0")
                .count()
                > 0,
            "no hover text"
        );
    }
}

/// LUI-25: a network adapter is headed by the name the user gave it (the inventory's `net.N.alias`, joined on
/// `net.N.entity`), with its position in the hover text; without an inventory it stays "Network adapter 1"; in
/// both themes.
#[test]
fn a_network_adapter_is_headed_by_its_name() {
    let probe = source_harness(fixture_source(), LIGHT);
    let entity = probe
        .state()
        .model
        .series
        .values()
        .find(|s| s.desc.key.entity.as_str().starts_with("net/"))
        .expect("a network adapter")
        .desc
        .key
        .entity
        .as_str()
        .to_owned();
    let item = |k: &str, v: &str| perfy_wire::ui::InventoryItem {
        key: perfy_wire::ui::InventoryKey::new(k).expect("key"),
        value: v.to_owned(),
    };
    let inventory = perfy_wire::ui::InventorySnapshot {
        taken_at: last_tick(&fixture_trace()),
        items: vec![
            item("net.count", "1"),
            item("net.0.entity", &entity),
            item("net.0.alias", "Wi-Fi"),
        ],
    };
    for look in [DARK, LIGHT] {
        let mut h = source_harness(fixture_source().with_inventory(inventory.clone()), look);
        open_idle(&mut h);
        assert!(h.query_by_label("Wi-Fi").is_some(), "no heading");
        assert!(h.query_by_label("Network adapter 1").is_none());
    }
    let mut h = source_harness(fixture_source(), LIGHT);
    open_idle(&mut h);
    assert!(h.query_by_label("Network adapter 1").is_some());
}

/// LUI-26, LUI-53: a drive's lifetime counters have no 15-minute range in the table (it was "40 40 40"); their
/// hover text says what they count and how much they grew in the 15 minutes, the CRC count with what its growth
/// means; in both themes.
#[test]
fn lifetime_counters_give_their_growth_instead_of_a_range() {
    use perfy_model::identity::EntityKey;
    use perfy_replay::scenario::Signal;
    let drive = EntityKey::disk("Test HDD 8TB", "0000000000000011").expect("disk key");
    let source = || {
        scenario_source(vec![
            ("disk.busy", drive.clone(), "pdh", Signal::constant(0.05)),
            (
                "disk.crc_errors",
                drive.clone(),
                "ata",
                Signal::steps(&[(0.0, 746.0), (50.0, 748.0)]),
            ),
            (
                "disk.reallocated",
                drive.clone(),
                "ata",
                Signal::constant(0.0),
            ),
        ])
    };
    for look in [DARK, LIGHT] {
        let mut h = source_harness(source(), look);
        // NOW-COLUMNS: one column at this width; the row is below the default window.
        tall(&mut h);
        let crc = "Test HDD 8TB: CRC errors";
        assert_eq!(value_of(&h, crc), "748");
        assert!(has_value(&h, "Test HDD 8TB: Active time: Max (15 min)"));
        for name in [crc, "Test HDD 8TB: Reallocated sectors"] {
            assert!(!has_value(&h, &format!("{name}: Max (15 min)")), "{name}");
        }
        h.get_by_label(crc).hover();
        h.run_steps(60);
        assert!(
            h.query_all_by_label_contains(
                // LD-03: the 100-second trace is less than the 15 minutes the text would claim.
                "a cable or connector problem. Grew by 2 since "
            )
            .count()
                > 0,
            "no hover text"
        );
    }
}

/// LUI-28: a GPU's rows come in a fixed order (load, temperatures, power, clocks, VRAM) whatever the catalogue
/// order, and its engine loads and shared memory are collapsed under "Engine loads and shared memory"; in both
/// themes.
#[test]
fn gpu_rows_follow_a_fixed_order_with_engine_loads_collapsed() {
    let (pcis, _) = named_gpus();
    let gpu = format!("GPU {}", pcis[0]);
    for look in [DARK, LIGHT] {
        let mut h = source_harness(fixture_source(), look);
        let top = |h: &egui_kittest::Harness<'static, perfy::ui::app::App>, metric: &str| {
            h.get_by_label(&format!("{gpu}: {metric}")).rect().top()
        };
        let order = [
            "Edge temperature",
            "Hotspot temperature",
            "Board power",
            "Clock",
            "VRAM used",
            "Fan",
        ];
        let tops: Vec<f32> = order.iter().map(|m| top(&h, m)).collect();
        assert!(tops.windows(2).all(|w| w[0] < w[1]), "{order:?}: {tops:?}");
        assert!(!has_value(&h, &format!("{gpu}: 3D load")));
        open_all(&mut h, "Engine loads and shared memory");
        assert!(has_value(&h, &format!("{gpu}: 3D load")));
        assert!(top(&h, "3D load") > top(&h, "Fan"));
    }
}

/// DEC-177 (3): the GPU and storage tables give the 15-minute minimum and maximum as one range column headed by its
/// span, "15 min" or, LD-03, "since <the first second>" (the fixture holds less than 15 minutes), with "The lowest
/// and highest values since ..." in its hover text; LUI-52: never "15 min min". The CPU card keeps its "Max"
/// column, its period in the hover text. In both themes.
#[test]
fn the_15_minute_range_is_one_column_headed_by_its_span() {
    for look in [DARK, LIGHT] {
        let mut h = source_harness(fixture_source(), look);
        tall(&mut h);
        assert!(h.query_all_by_label_contains("15 min min").next().is_none());
        let first = h.state().model.first_tick().expect("a frame");
        let span = perfy::ui::pages::now::ring_span(&h.state().model, &profile(look));
        h.query_all_by_label(&span)
            .next()
            .unwrap_or_else(|| panic!("no range heading {span:?}"))
            .hover();
        h.run_steps(60);
        let range = format!(
            "The lowest and highest values since {}",
            profile(look).time(first)
        );
        assert!(
            h.query_all_by_label_contains(&range).next().is_some(),
            "no hover text {range:?}"
        );
        h.hover_at(egui::pos2(0.0, 0.0));
        h.run_steps(10);
        h.query_all_by_label("Max")
            .next()
            .expect("a heading")
            .hover();
        h.run_steps(60);
        // The first "Max" heading is the CPU card's.
        let hover = format!("The highest Load since {}", profile(look).time(first));
        assert!(
            h.query_all_by_label_contains(&hover).next().is_some(),
            "no hover text {hover:?}"
        );
    }
}

/// The board note under the board with its product in the inventory.
fn board_harness(product: Option<&str>) -> egui_kittest::Harness<'static, perfy::ui::app::App> {
    let source = match product {
        Some(p) => fixture_source().with_inventory(perfy_wire::ui::InventorySnapshot {
            taken_at: last_tick(&fixture_trace()),
            items: vec![perfy_wire::ui::InventoryItem {
                key: perfy_wire::ui::InventoryKey::new("board.product").expect("key"),
                value: p.to_owned(),
            }],
        }),
        None => fixture_source(),
    };
    source_harness(source, LIGHT)
}

/// BC-287: on an MSI 800-series board (AMD and Intel, full size and micro-ATX), the family whose layout was
/// compared with HWiNFO on one of its boards, the note says so instead of "unverified".
#[test]
fn the_board_note_says_checked_on_an_800_series_board() {
    let shown: Vec<(bool, bool)> = ["PRO B850M-A WIFI (MS-7E70)", "MEG Z890 ACE (MS-7E22)"]
        .into_iter()
        .map(|p| {
            let h = board_harness(Some(p));
            (
                h.query_by_label(BOARD_CHECKED).is_some(),
                h.query_by_label(BOARD_UNCHECKED).is_some(),
            )
        })
        .collect();
    assert_eq!(shown, vec![(true, false); 2]);
}

/// BC-287: on another MSI board (a 600-series one), a product without an MSI code, or without an inventory, the
/// names stay marked unverified.
#[test]
fn the_board_note_keeps_unverified_on_other_boards() {
    let shown: Vec<(bool, bool)> = [
        None,
        Some("X870E desktop board"),
        Some("MAG B650 TOMAHAWK WIFI (MS-7D75)"),
    ]
    .into_iter()
    .map(|p| {
        let h = board_harness(p);
        (
            h.query_by_label(BOARD_CHECKED).is_some(),
            h.query_by_label(BOARD_UNCHECKED).is_some(),
        )
    })
    .collect();
    assert_eq!(shown, vec![(false, true); 3]);
}

#[test]
fn the_cooler_board_and_frame_cards_show_their_values() {
    let mut h = light();
    assert!(value_of(&h, "Kraken: Pump").ends_with("\u{a0}rpm"));
    assert_eq!(value_of(&h, "Kraken: Pump duty"), "70\u{a0}%");
    assert!(value_of(&h, "Board fan0 (CPU_FAN1): Speed").ends_with("\u{a0}rpm"));
    assert!(value_of(&h, "System: Frame rate").ends_with("\u{a0}fps"));
    assert!(value_of(&h, "System: Frame time p99").ends_with("\u{a0}ms"));
    assert_eq!(value_of(&h, "System: Vsync"), "on (every refresh)");
    assert_eq!(value_of(&h, "Frame state"), "Capped (vsync)");
    // UIR-21: the capture's own values wait behind "Capture details".
    for name in ["System: Present mode", "System: Capture CPU"] {
        assert!(!has_value(&h, name), "{name}");
    }
    open_capture_details(&mut h);
    assert_eq!(
        value_of(&h, "System: Present mode"),
        "hardware independent flip"
    );
    assert!(value_of(&h, "System: Capture CPU").ends_with("\u{a0}%"));
}

#[test]
fn the_session_line_names_the_foreground_and_game_mode() {
    for look in [DARK, LIGHT] {
        let h = source_harness(fixture_source(), look);
        assert_eq!(value_of(&h, "Foreground application"), "game.exe");
        assert_eq!(value_of(&h, "Game Mode"), "On");
        assert_eq!(value_of(&h, "Interactive"), "Input in the last 60\u{a0}s");
    }
}

/// UIR-21: a fresh value from an Ok source shows no state on its row; its hover text gives the freshness, the
/// source and its status ("fresh; source adlx Ok"), and so does its state node, which has no size, in both themes.
#[test]
fn every_row_gives_its_freshness_and_source_status_on_hover() {
    for look in [DARK, LIGHT] {
        let mut h = source_harness(fixture_source(), look);
        for (name, text) in [
            ("Kraken: Coolant", "fresh; source AIO cooler Ok"),
            ("Memory: Used", "fresh; source Memory counters Ok"),
        ] {
            let label = format!("{name} status");
            let status = h.get_by_label(&label);
            assert_eq!(status.value().as_deref(), Some(text), "{name}");
            assert_eq!(status.rect().area(), 0.0, "{name}");
        }
        // Rows in the first screen: the harness hovers at a node's centre.
        for (name, text) in [
            (
                "GPU 1002:7550: Board power",
                "fresh; source AMD GPU (ADLX) Ok",
            ),
            ("Memory: Used", "fresh; source Memory counters Ok"),
        ] {
            h.get_by_label(name).scroll_to_me();
            h.run();
            h.get_by_label(name).hover();
            h.run_steps(60);
            // A tooltip is a label: AccessKit keeps its text as the node's value.
            let hover = h
                .query_all_by_label_contains(text)
                .find_map(|n| n.value())
                .unwrap_or_else(|| panic!("{name}: no hover text with {text:?}"));
            assert!(hover.starts_with(text), "{hover:?}");
        }
    }
}

/// BC-302 (LUI-16): a capture that ended 20 s before the end (the game left the foreground) is one weak line
/// naming it, with its values collapsed without warning states and the absence line gone, in both themes.
#[test]
fn a_capture_that_ended_is_one_line_without_warnings() {
    let mut trace = fixture_trace();
    let end = last_tick(&trace);
    let cut = end.checked_add_micros(-20_000_000).expect("in range");
    let frame_ids: Vec<_> = trace
        .header
        .series
        .iter()
        .filter(|s| s.desc.key.source.as_str() == "presentmon")
        .map(|s| s.id)
        .collect();
    for f in trace.frames.iter_mut().filter(|f| f.tick > cut) {
        f.samples.retain(|(id, _)| !frame_ids.contains(id));
    }
    for look in [DARK, LIGHT] {
        let mut h = source_harness(TraceSource::new(trace.clone()), look);
        // BC-302 (LUI-16): a capture that ended is one weak line, its values collapsed without warning states.
        let line = value_of(&h, "Last capture");
        assert!(
            line.starts_with("Last capture: ") && line.contains(".exe, ended "),
            "{line}"
        );
        assert!(!has_value(&h, "Frame rate and frame times"));
        assert!(!has_value(&h, "Frame state"));
        assert!(!has_value(&h, "System: Frame rate"));
        open_header(&mut h, "Values of the last capture");
        let status = h.get_by_label("System: Frame rate status");
        assert_eq!(status.rect().width(), 0.0, "a visible state");
        assert!(value_of(&h, "System: Frame rate status").starts_with("stale: no sample for 2"));
    }
}

/// Bug class BC-480 (LA-03): with PresentMon Ok and no game captured since the connection, the Frames card is one
/// weak line saying a capture starts when a game is in the foreground, without its rows; each row read "no sample
/// yet · presentmon" in the warning colour (11 warnings for a normal state). In both themes.
#[test]
fn no_capture_yet_is_one_weak_line_without_rows() {
    use perfy::ui::tone::Tone;
    let mut trace = fixture_trace();
    let frame_ids: Vec<_> = trace
        .header
        .series
        .iter()
        .filter(|s| s.desc.key.source.as_str() == "presentmon")
        .map(|s| s.id)
        .collect();
    for f in &mut trace.frames {
        f.samples.retain(|(id, _)| !frame_ids.contains(id));
    }
    let what = "Frame rate and frame times";
    for look in [DARK, LIGHT] {
        let mut h = source_harness(TraceSource::new(trace.clone()), look);
        tall(&mut h);
        assert!(value_of(&h, what).starts_with("no capture running"));
        assert_eq!(dot_before(&h, what), None);
        assert_eq!(text_colour(&h, what), Tone::Weak.colour_in(&visuals(&h)));
        let rows: Vec<String> = h
            .query_all_by_label_contains(": Frame")
            .filter_map(|n| n.accesskit_node().label())
            .filter(|l| !l.starts_with("Summary: ") && !l.starts_with("Card: "))
            .collect();
        assert!(rows.is_empty(), "{rows:?}");
        assert!(!has_value(&h, "Last capture"));
    }
}

fn entry(source: &str, status: SourceStatus) -> SourceEntry {
    SourceEntry {
        source: SourceName::new(source).expect("name"),
        status,
    }
}

/// The statuses of a machine whose broker is stopped, whose PawnIO folder is not configured and whose session has
/// no agent; PresentMon is Ok without a game.
fn broken_machine_status() -> StatusReply {
    StatusReply {
        state: ServiceState::Running,
        config_error: false,
        no_agent_in_session: true,
        sources: vec![
            entry("pdh-cpu", SourceStatus::Ok),
            entry(
                "rmsdk",
                SourceStatus::Unavailable {
                    reason: ReasonCode::BrokerNotRunning,
                    detail: "the hardware sensors service is not installed".to_owned(),
                },
            ),
            entry(
                "pawnio",
                SourceStatus::Unavailable {
                    reason: ReasonCode::NotPresent,
                    detail: "the PawnIO folder is not configured".to_owned(),
                },
            ),
            entry(
                "adlx",
                SourceStatus::Unavailable {
                    reason: ReasonCode::NoAgentInSession,
                    detail: String::new(),
                },
            ),
            entry("presentmon", SourceStatus::Ok),
        ],
    }
}

/// The recorded trace alone (no vendor series) with the statuses of a machine whose broker is stopped, whose
/// PawnIO folder is not configured and whose session has no agent.
#[test]
fn absent_sources_say_why_instead_of_empty_cells() {
    let status = broken_machine_status();
    for look in [DARK, LIGHT] {
        let h = source_harness(trace_source().with_status(status.clone()), look);
        for (what, why) in [
            (
                RMSDK_LINE,
                "Ryzen Master SDK: hardware sensors service not running".to_owned(),
            ),
            (
                "CCD temperatures",
                "Board sensors (PawnIO): PawnIO not configured".to_owned(),
            ),
            (
                "Board temperatures, voltages and fans",
                "Board sensors (PawnIO): PawnIO not configured".to_owned(),
            ),
            // PA-06: the trace's VRAM use (PDH) is on the card.
            (
                "GPU temperatures, power, clocks and fan",
                NEEDS_AGENT.to_owned(),
            ),
            ("Coolant, pump and fan", NEEDS_AGENT.to_owned()),
            (
                "Frame rate and frame times",
                "no capture running: a capture starts when a game is in the foreground".to_owned(),
            ),
        ] {
            assert_eq!(value_of(&h, what), why, "{what}");
        }
        assert_eq!(value_of(&h, "Game Mode"), NEEDS_AGENT);
        // BC-401: the agent's reports name the foreground application; before, "none named (the desktop, a
        // system process or another session)".
        assert_eq!(value_of(&h, "Foreground application"), NEEDS_AGENT);
    }
}

/// The statuses of the T4 session's service: installed without the Hardware broker (no `pawnio` or `rmsdk` entry,
/// as `broker_client::service_providers` leaves them out) and without Frame timing, no agent in the session.
fn core_only_status() -> StatusReply {
    StatusReply {
        state: ServiceState::Running,
        config_error: false,
        no_agent_in_session: true,
        sources: vec![
            entry("pdh-cpu", SourceStatus::Ok),
            entry(
                "adlx",
                SourceStatus::Unavailable {
                    reason: ReasonCode::NoAgentInSession,
                    detail: String::new(),
                },
            ),
            entry(
                "presentmon",
                SourceStatus::Unavailable {
                    reason: ReasonCode::NotPresent,
                    detail: "PresentMon is not installed".to_owned(),
                },
            ),
        ],
    }
}

/// T4-UI: on a service installed with the Core feature only, the Frames tile and card say that Frame timing is not
/// installed (they read "Frame timing (PresentMon): the device or data source is not present"), and the lines of
/// the broker's sources say that the Hardware broker is not installed (they read "not reported by this service").
/// In both themes.
#[test]
fn optional_features_not_installed_are_named_as_such_in_both_themes() {
    for look in [DARK, LIGHT] {
        let mut h = source_harness(trace_source().with_status(core_only_status()), look);
        tall(&mut h);
        assert_eq!(value_of(&h, "Summary: Frames"), "No capture");
        assert_eq!(
            value_of(&h, "Summary: Frames: Reason"),
            "Frame timing is not installed"
        );
        for (what, why) in [
            (
                "Frame rate and frame times",
                "Frame timing is not installed",
            ),
            (
                RMSDK_LINE,
                "Ryzen Master SDK: Hardware sensors service not installed",
            ),
            (
                "Board temperatures, voltages and fans",
                "Board sensors (PawnIO): Hardware sensors service not installed",
            ),
        ] {
            assert_eq!(value_of(&h, what), why, "{what}");
        }
    }
}

/// Item 647 (BC-3900): right after the service starts, its status has the state Starting and lists no source; the
/// lines of the broker's sources read "Hardware sensors service not installed" and the others "not reported by this
/// service". A status in the Starting state, or one that lists no source, now says that the window waits for the
/// service's status. In both themes.
#[test]
fn a_status_sent_while_the_service_starts_waits_for_the_service_in_both_themes() {
    use perfy::ui::pages::now::WAITING_FOR_STATUS;
    let empty = |state| StatusReply {
        state,
        config_error: false,
        no_agent_in_session: false,
        sources: Vec::new(),
    };
    for state in [ServiceState::Starting, ServiceState::Running] {
        for look in [DARK, LIGHT] {
            let mut h = source_harness(trace_source().with_status(empty(state)), look);
            tall(&mut h);
            assert_eq!(
                [
                    value_of(&h, RMSDK_LINE),
                    value_of(&h, "Board temperatures, voltages and fans"),
                    value_of(&h, "Coolant, pump and fan"),
                ],
                [WAITING_FOR_STATUS; 3],
                "{state:?}"
            );
        }
    }
}

/// Now's line for the Ryzen Master SDK without another Tctl: the catalogue's list (item 623, A-17 and R-B-21).
const RMSDK_LINE: &str = "Tctl, PPT, TDC, EDC, the HTC limit and voltages";

/// Item 623 (A-17, R-B-21): Now's line for the Ryzen Master SDK names the catalogue's list, as Components and About
/// do; while PawnIO gives a current Tctl, which Now shows, the list leaves Tctl out. In both themes.
#[test]
fn the_rmsdk_line_leaves_out_the_tctl_pawnio_gives_in_both_themes() {
    use perfy_model::identity::EntityKey;
    use perfy_replay::scenario::Signal;
    for look in [DARK, LIGHT] {
        let source = scenario_source(vec![(
            "cpu.tctl",
            EntityKey::cpu_package(0),
            "pawnio",
            Signal::constant(55.0),
        )])
        .with_status(StatusReply {
            state: ServiceState::Running,
            config_error: false,
            no_agent_in_session: false,
            sources: vec![
                entry("pawnio", SourceStatus::Ok),
                entry(
                    "rmsdk",
                    SourceStatus::Unavailable {
                        reason: ReasonCode::DriverNotRunning,
                        detail: String::new(),
                    },
                ),
            ],
        });
        let mut h = source_harness(source, look);
        tall(&mut h);
        assert_eq!(
            (
                h.query_all_by_label(RMSDK_LINE).count(),
                value_of(&h, "PPT, TDC, EDC, the HTC limit and voltages"),
            ),
            (0, "Ryzen Master SDK: its driver is not running".to_owned())
        );
    }
}

/// Review of item 623 (BC-3838): Now left Tctl out of the Ryzen Master SDK's list only while PawnIO's Tctl was
/// fresh, Components whenever PawnIO was Ok with Tctl in its catalogue; with every PawnIO Tctl sample stale the two
/// pages gave two lists. Now follows Components' rule (`Support::tctl_elsewhere`). In both themes.
#[test]
fn the_rmsdk_line_follows_components_rule_while_pawnio_tctl_is_stale_in_both_themes() {
    use perfy_model::frame::SampleFlags;
    use perfy_model::identity::EntityKey;
    use perfy_replay::scenario::Signal;
    for look in [DARK, LIGHT] {
        let source = scenario_source(vec![(
            "cpu.tctl",
            EntityKey::cpu_package(0),
            "pawnio",
            Signal::constant(55.0).dropout(0.0, 1.0e9, SampleFlags::STALE),
        )])
        .with_status(StatusReply {
            state: ServiceState::Running,
            config_error: false,
            no_agent_in_session: false,
            sources: vec![
                entry("pawnio", SourceStatus::Ok),
                entry(
                    "rmsdk",
                    SourceStatus::Unavailable {
                        reason: ReasonCode::DriverNotRunning,
                        detail: String::new(),
                    },
                ),
            ],
        });
        let mut h = source_harness(source, look);
        tall(&mut h);
        let components = h.state().model.support().tctl_elsewhere;
        assert_eq!(
            (
                components,
                h.query_all_by_label(RMSDK_LINE).count(),
                h.query_all_by_label("PPT, TDC, EDC, the HTC limit and voltages")
                    .count()
                    > 0,
            ),
            (true, 0, true)
        );
    }
}

/// [`core_only_status`] with both broker sources listed as `status`.
fn broker_listed_as(status: &SourceStatus) -> StatusReply {
    let mut reply = core_only_status();
    for source in ["rmsdk", "pawnio"] {
        reply.sources.push(entry(source, status.clone()));
    }
    reply
}

/// Item 619 (BC-3787): the broker's sources listed by a console host started without `--broker-pipe`, and by a
/// service whose query of the service manager failed, get their own words on Now's lines; only the service manager's
/// not-installed answer, which leaves them out, says "Hardware sensors service not installed".
#[test]
fn broker_sources_not_connected_or_not_queried_are_not_called_not_installed() {
    use perfy::ui::source_names::{BROKER_NOT_QUERIED_SHORT, CONSOLE_WITHOUT_BROKER_SHORT};
    let console = SourceStatus::Unavailable {
        reason: ReasonCode::DisabledByConfig,
        detail: perfy_model::source_names::BROKER_NOT_CONNECTED.to_owned(),
    };
    let not_queried = SourceStatus::Unavailable {
        reason: ReasonCode::BrokerNotRunning,
        detail: format!(
            "{}: Win32 error 1722",
            perfy_model::source_names::BROKER_NOT_QUERIED
        ),
    };
    for (status, phrase) in [
        (console, CONSOLE_WITHOUT_BROKER_SHORT),
        (not_queried, BROKER_NOT_QUERIED_SHORT),
    ] {
        let mut h = source_harness(trace_source().with_status(broker_listed_as(&status)), DARK);
        tall(&mut h);
        assert_eq!(
            (
                value_of(&h, RMSDK_LINE),
                value_of(&h, "Board temperatures, voltages and fans"),
            ),
            (
                format!("Ryzen Master SDK: {phrase}"),
                format!("Board sensors (PawnIO): {phrase}"),
            )
        );
    }
}

/// Bug class BC-374 (PA-02): without the agent, the cooler's rows without a recent value are not drawn (they read
/// "source error · kraken Unavailable" in the error colour under the card's "Needs the Perfy agent" line); the one
/// line says why, in both themes.
#[test]
fn an_expected_absence_is_one_line_without_error_rows() {
    use perfy_model::frame::SampleFlags;
    use perfy_model::identity::EntityKey;
    use perfy_replay::scenario::Signal;
    let chip = EntityKey::parse("chip/kraken").expect("key");
    let failed = || Signal::constant(30.0).dropout(0.0, 100.0, SampleFlags::SOURCE_ERROR);
    for look in [DARK, LIGHT] {
        let source = scenario_source(vec![
            ("cooler.temp.coolant", chip.clone(), "kraken", failed()),
            ("cooler.pump.speed", chip.clone(), "kraken", failed()),
        ])
        .with_status(no_agent_status());
        let h = source_harness(source, look);
        assert_eq!(value_of(&h, "Coolant, pump and fan"), NEEDS_AGENT);
        let errors: Vec<String> = h
            .query_all_by_label_contains("")
            .filter_map(|n| n.value())
            .filter(|v| v.contains("source error"))
            .collect();
        assert!(errors.is_empty(), "{errors:?}");
    }
}

/// H2-16: on a PC without an NZXT Kraken (the service reports the source NotPresent) the board and cooler card has no
/// "Cooler" heading and no line about the cooler; the line stays where the agent is missing or the source is not
/// listed. In both themes.
#[test]
fn a_pc_without_a_kraken_has_no_cooling_section_on_now() {
    use perfy_model::identity::EntityKey;
    use perfy_replay::scenario::Signal;
    let status = |reason| StatusReply {
        state: ServiceState::Running,
        config_error: false,
        no_agent_in_session: false,
        sources: vec![
            entry("pdh-cpu", SourceStatus::Ok),
            entry(
                "kraken",
                SourceStatus::Unavailable {
                    reason,
                    detail: String::new(),
                },
            ),
        ],
    };
    for look in [DARK, LIGHT] {
        let mut h = source_harness(
            trace_source().with_status(status(ReasonCode::NotPresent)),
            look,
        );
        tall(&mut h);
        assert!(!has_value(&h, "Coolant, pump and fan"));
        assert!(
            h.query_by_label("Cooler").is_none(),
            "the Cooler heading is drawn"
        );
        assert!(h.query_by_label_contains("NZXT Kraken").is_none());
        // A broken Kraken (not "not present") still says so.
        let mut h = source_harness(
            trace_source().with_status(status(ReasonCode::DriverNotRunning)),
            look,
        );
        tall(&mut h);
        assert!(has_value(&h, "Coolant, pump and fan"));
        // A Kraken that reports values has its section.
        let chip = EntityKey::parse("chip/kraken").expect("key");
        let source = scenario_source(vec![(
            "cooler.temp.coolant",
            chip,
            "kraken",
            Signal::constant(31.0),
        )])
        .with_status(status(ReasonCode::NotPresent));
        let mut h = source_harness(source, look);
        tall(&mut h);
        assert!(h.query_by_label("Cooler").is_some());
    }
}

/// Item 309 (BC-2751, BC-3041): an ADLX GPU whose sample is frozen (the agent withholds its values; the merged GPU
/// status is Degraded `Hung`) makes the GPU card say that the driver repeats the same sample, with the GPU's name
/// when the inventory lists one AMD GPU, else "one GPU" (two AMD GPUs: which one cannot be told); it read "AMD GPU
/// (ADLX): the source stopped responding". In both themes.
#[test]
fn a_frozen_gpu_sample_names_the_gpu_on_now_in_both_themes() {
    use perfy_model::identity::EntityKey;
    use perfy_replay::scenario::Signal;
    const FROZEN: &str = "adlx: Hung: the ADLX sample of GPU 0 is frozen: neither its timestamp nor its values \
                          changed for 3 reads in a row; its values are not sent";
    let source = |gpus: &[&str]| {
        let mut series = vec![(
            "mem.used",
            EntityKey::memory(),
            "pdh-mem",
            Signal::constant(8.0e9),
        )];
        for pnp in gpus {
            let key = EntityKey::gpu(pnp).expect("gpu key");
            series.push(("gpu.temp", key.clone(), "adlx", Signal::constant(48.0)));
            series.push(("gpu.util", key, "adlx", Signal::constant(0.3)));
        }
        let mut trace = scenario_trace(1, series);
        // The values stopped 20 s before the end: the agent withholds a frozen sample's values.
        let from = trace.frames.len() - 20;
        for frame in &mut trace.frames[from..] {
            frame.samples.retain(|(id, _)| {
                trace
                    .header
                    .series
                    .iter()
                    .any(|s| s.id == *id && s.desc.key.source.as_str() != "adlx")
            });
        }
        let frozen = SourceStatus::Degraded {
            reason: ReasonCode::Hung,
            detail: FROZEN.to_owned(),
        };
        TraceSource::new(trace)
            .with_status(StatusReply {
                state: ServiceState::Running,
                config_error: false,
                no_agent_in_session: false,
                sources: vec![
                    entry("pdh-mem", SourceStatus::Ok),
                    entry("adlx", frozen.clone()),
                    entry("adl", frozen),
                ],
            })
            .with_inventory(two_gpus_inventory())
    };
    let line = "GPU temperatures, power, clocks, fan and VRAM";
    for look in [DARK, LIGHT] {
        let mut h = source_harness(source(&[DGPU]), look);
        tall(&mut h);
        assert_eq!(
            value_of(&h, line),
            "AMD GPU (ADLX): the driver repeats the same sample of one GPU"
        );
        // One AMD GPU in the inventory: the integrated GPU's items left out.
        let mut one = two_gpus_inventory();
        one.items.retain(|i| !i.key.as_str().starts_with("gpu.0."));
        let mut h = source_harness(source(&[DGPU]).with_inventory(one), look);
        tall(&mut h);
        assert_eq!(
            value_of(&h, line),
            "AMD GPU (ADLX): the driver repeats the same sample of AMD Radeon RX 9070"
        );
    }
}

/// Item 309 (decided 2026-11-18; review minor 2): with a timestamp the driver does not keep (Degraded
/// `NotSupported` in the agent's merged status, the values still sent), each GPU row's state names its source Ok and
/// shows no state colour; it named the source Degraded in the warning colour. In both themes.
#[test]
fn a_gpu_without_a_sample_time_reads_ok_on_now_in_both_themes() {
    use perfy_model::identity::EntityKey;
    use perfy_replay::scenario::Signal;
    const UNDATED: &str = "adlx: NotSupported: the driver does not advance the ADLX timestamp of GPU 0 while its \
                           values change; its values are sent without that check until the session reopens";
    let key = EntityKey::gpu(DGPU).expect("gpu key");
    let undated = SourceStatus::Degraded {
        reason: ReasonCode::NotSupported,
        detail: UNDATED.to_owned(),
    };
    let source = || {
        scenario_source(vec![
            ("gpu.temp", key.clone(), "adlx", Signal::constant(48.0)),
            ("gpu.util", key.clone(), "adlx", Signal::constant(0.3)),
        ])
        .with_status(StatusReply {
            state: ServiceState::Running,
            config_error: false,
            no_agent_in_session: false,
            sources: vec![
                entry("adlx", undated.clone()),
                entry("adl", undated.clone()),
            ],
        })
    };
    for look in [DARK, LIGHT] {
        let mut h = source_harness(source(), look);
        tall(&mut h);
        let states: Vec<(String, f32)> = h
            .query_all_by_label_contains(" status")
            .filter(|n| n.value().is_some_and(|v| v.contains("AMD GPU (ADLX)")))
            .map(|n| (n.value().unwrap_or_default(), n.rect().width()))
            .collect();
        assert!(!states.is_empty());
        for (value, width) in &states {
            assert!(value.ends_with("source AMD GPU (ADLX) Ok"), "{value}");
            assert_eq!(*width, 0.0, "{value}: no state drawn");
        }
    }
}

/// Bug class BC-374 (PA-06): without the agent, the GPU line lists only what no other source gives: the OS's GPU
/// temperature and VRAM use are on the card, so the line names power, clocks and fan, in both themes.
#[test]
fn the_gpu_line_lists_only_what_is_missing() {
    use perfy_model::identity::EntityKey;
    use perfy_replay::scenario::Signal;
    let gpu = EntityKey::gpu(DGPU).expect("gpu key");
    for look in [DARK, LIGHT] {
        let source = scenario_source(vec![
            ("gpu.temp", gpu.clone(), "d3dkmt", Signal::constant(48.0)),
            (
                "gpu.vram.dedicated",
                gpu.clone(),
                "pdh",
                Signal::constant(2.0e9),
            ),
        ])
        .with_status(no_agent_status());
        let h = source_harness(source, look);
        assert_eq!(value_of(&h, "GPU power, clocks and fan"), NEEDS_AGENT);
        assert!(!has_value(
            &h,
            "GPU temperatures, power, clocks, fan and VRAM"
        ));
    }
}

/// A collector that does not list a source at all (an older build, a feature not installed).
#[test]
fn a_source_the_collector_does_not_list_is_named() {
    let h = trace_harness(LIGHT);
    assert_eq!(
        value_of(&h, "Coolant, pump and fan"),
        "AIO cooler: not reported by this service"
    );
}

/// Bug class BC-480 (Y-01, Y-02, Y-06, Y-08, LA-03, LA-07): the line of a card's source that delivers nothing is
/// one plain weak line without a dot for an expected or normal absence (no PawnIO, no agent, no game for the
/// capture, a source the service does not list, a lost connection), a warning dot for an Ok source without a
/// recent reading, and an error dot for a failure (the broker stopped); every line had a warning dot. In both
/// themes.
#[test]
fn an_absence_line_takes_the_tone_of_its_reason() {
    use perfy::ui::tone::Tone;
    let weak = [
        "CCD temperatures",
        "Board temperatures, voltages and fans",
        "GPU temperatures, power, clocks and fan",
        "Coolant, pump and fan",
        "Frame rate and frame times",
    ];
    for look in [DARK, LIGHT] {
        let mut h = source_harness(trace_source().with_status(broken_machine_status()), look);
        tall(&mut h);
        let v = visuals(&h);
        for what in weak {
            assert_eq!(dot_before(&h, what), None, "{what}");
            assert_eq!(text_colour(&h, what), Tone::Weak.colour_in(&v), "{what}");
        }
        let failed = RMSDK_LINE;
        assert_eq!(dot_before(&h, failed), Some(Tone::Failure.colour_in(&v)));
        // A source this service does not list.
        let mut h = trace_harness(look);
        tall(&mut h);
        assert_eq!(dot_before(&h, "Coolant, pump and fan"), None);
        // An Ok source silent for 10 s.
        let mut h = source_harness(ccd_source(90.0), look);
        tall(&mut h);
        let v = visuals(&h);
        assert_eq!(
            dot_before(&h, "CCD temperatures"),
            Some(Tone::Attention.colour_in(&v))
        );
        // A lost connection: the banner says why.
        let dropped = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let source = Droppable {
            inner: fixture_source(),
            dropped: dropped.clone(),
        };
        let (mut h, _clock) = clocked(source, look);
        dropped.store(true, std::sync::atomic::Ordering::SeqCst);
        tall(&mut h);
        for what in ["CCD temperatures", "Coolant, pump and fan"] {
            assert_eq!(dot_before(&h, what), None, "{what}");
        }
    }
}

/// A DIMM temperature from PawnIO over 100 s, with PawnIO listed as `status`; `edit` changes the trace.
fn dimm_source(
    signal: perfy_replay::scenario::Signal,
    status: SourceStatus,
    edit: impl FnOnce(&mut perfy_replay::trace::Trace),
) -> TraceSource {
    use perfy_model::identity::EntityKey;
    // Memory in use keeps frames coming when the DIMM has no sample.
    let mut trace = scenario_trace(
        1,
        vec![
            (
                "mem.dimm.temp",
                EntityKey::chip("spd5118-51").expect("key"),
                "pawnio",
                signal,
            ),
            (
                "mem.used",
                EntityKey::memory(),
                "pdh-mem",
                perfy_replay::scenario::Signal::constant(8.0e9),
            ),
        ],
    );
    edit(&mut trace);
    TraceSource::new(trace).with_status(StatusReply {
        state: ServiceState::Running,
        config_error: false,
        no_agent_in_session: false,
        sources: vec![entry("pawnio", status), entry("pdh-mem", SourceStatus::Ok)],
    })
}

/// The state node of the DIMM row of [`dimm_source`].
fn dimm_state(h: &egui_kittest::Harness<'static, perfy::ui::app::App>) -> String {
    h.query_all_by_label_contains("0x51")
        .filter_map(|n| n.accesskit_node().label())
        .find(|l| l.ends_with(" status"))
        .expect("a DIMM state node")
}

/// Bug class BC-480 (Y-03): a value flagged ESTIMATED is weak with its reason in the hover text, on every card: its
/// row shows no state; it had a state in the warning colour on the Memory, Board and GPU cards and none on the CPU
/// card. Item 309 (review minor 4): no source but the CPU provider flags a value so now, and the CPU card has no row
/// states; the window still shows a DIMM value flagged so (it draws whatever it gets), in general words. In both
/// themes.
#[test]
fn an_estimated_value_has_no_warning_state() {
    use perfy_model::frame::SampleFlags;
    use perfy_replay::scenario::Signal;
    for look in [DARK, LIGHT] {
        let source = dimm_source(Signal::constant(41.0), SourceStatus::Ok, |trace| {
            let from = trace.frames.len() - 2;
            for frame in &mut trace.frames[from..] {
                for (_, sample) in &mut frame.samples {
                    sample.flags = SampleFlags::ESTIMATED;
                }
            }
        });
        let h = source_harness(source, look);
        let state = dimm_state(&h);
        assert_eq!(h.get_by_label(&state).rect().width(), 0.0, "{state}");
        assert!(value_of(&h, &state).contains(perfy::ui::model::ESTIMATED_PART_TEXT));
    }
}

/// Bug class BC-480 (Y-06, Y-07, Y-08): a row's state takes the tone of its source: another tool holding the bus
/// (Unavailable, Contended) is a warning, a stopped driver a failure, and a lost connection weak (the banner says
/// why); a Contended source was red and a lost connection made every row yellow. In both themes.
#[test]
fn a_row_state_takes_the_tone_of_its_source() {
    use perfy::ui::tone::Tone;
    use perfy_model::frame::SampleFlags;
    use perfy_replay::scenario::Signal;
    let unavailable = |reason| SourceStatus::Unavailable {
        reason,
        detail: String::new(),
    };
    for look in [DARK, LIGHT] {
        let signal = || Signal::constant(41.0).dropout(90.0, 100.0, SampleFlags::NONE);
        let h = source_harness(
            dimm_source(signal(), unavailable(ReasonCode::Contended), |_| {}),
            look,
        );
        let state = dimm_state(&h);
        assert_eq!(
            text_colour(&h, &state),
            Tone::Attention.colour_in(&visuals(&h))
        );
        // DEC-166 (BC-2750): the row of a faulty source is left to the card's line, in the failure tone.
        let h = source_harness(
            dimm_source(signal(), unavailable(ReasonCode::DriverNotRunning), |_| {}),
            look,
        );
        assert!(
            h.query_all_by_label_contains("0x51")
                .filter_map(|n| n.accesskit_node().label())
                .all(|l| !l.ends_with(" status"))
        );
        assert_eq!(
            dot_before(&h, "DIMM temperatures"),
            Some(Tone::Failure.colour_in(&visuals(&h)))
        );
        let dropped = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let source = Droppable {
            inner: fixture_source(),
            dropped: dropped.clone(),
        };
        let (mut h, _clock) = clocked(source, look);
        dropped.store(true, std::sync::atomic::Ordering::SeqCst);
        tall(&mut h);
        let state = "Memory: Used status";
        assert_eq!(text_colour(&h, state), Tone::Weak.colour_in(&visuals(&h)));
    }
}

/// Removes every sample of `source` from `trace`.
fn without_samples_of(trace: &mut perfy_replay::trace::Trace, source: &str) {
    let ids: Vec<_> = trace
        .header
        .series
        .iter()
        .filter(|s| s.desc.key.source.as_str() == source)
        .map(|s| s.id)
        .collect();
    for f in &mut trace.frames {
        f.samples.retain(|(id, _)| !ids.contains(id));
    }
}

/// LA-01: a series without a sample since the connection says why instead of "no sample yet": its source's reason
/// when the source is not Ok; "no sample yet" only in the first seconds of the connection, then for how long
/// nothing came from the source; the Network tile's dash says the same (LA-17). The state reads weak in the first
/// seconds. In both themes.
#[test]
fn a_series_without_a_sample_says_why() {
    use perfy::ui::tone::Tone;
    use perfy_replay::scenario::Signal;
    let driver = SourceStatus::Unavailable {
        reason: ReasonCode::DriverNotRunning,
        detail: String::new(),
    };
    for look in [DARK, LIGHT] {
        let h = source_harness(
            dimm_source(Signal::constant(41.0), driver.clone(), |t| {
                without_samples_of(t, "pawnio")
            }),
            look,
        );
        // DEC-166: the rows of a faulty source are left to the card's line, which says why.
        assert_eq!(
            value_of(&h, "DIMM temperatures"),
            "Board sensors (PawnIO): PawnIO driver not running"
        );
        let source = dimm_source(Signal::constant(41.0), SourceStatus::Ok, |t| {
            without_samples_of(t, "pawnio")
        });
        let (mut h, clock) = clocked(source, look);
        tall(&mut h);
        let state = dimm_state(&h);
        assert!(value_of(&h, &state).starts_with("no sample yet"));
        assert_eq!(text_colour(&h, &state), Tone::Weak.colour_in(&visuals(&h)));
        clock.advance_micros(12_000_000);
        tall(&mut h);
        assert!(
            value_of(&h, &state)
                .starts_with("no reading for 12\u{a0}s from Board sensors (PawnIO)"),
            "{}",
            value_of(&h, &state)
        );
        assert_eq!(
            text_colour(&h, &state),
            Tone::Attention.colour_in(&visuals(&h))
        );
        let mut trace = fixture_trace();
        without_samples_of(&mut trace, "iphlp");
        let (mut h, clock) = clocked(TraceSource::new(trace), look);
        let reason = "Summary: Network: Reason";
        assert_eq!(value_of(&h, reason), "no reading yet from Network adapters");
        clock.advance_micros(12_000_000);
        h.run();
        assert_eq!(
            value_of(&h, reason),
            "no reading for 12\u{a0}s from Network adapters"
        );
    }
}

/// A drive's activity every second and its SATA health (SMART, read every 10 minutes by the service) in the
/// catalogue without a sample in the replayed minutes: a window opened between two SMART readings. Both sources
/// are Ok.
fn smart_between_readings() -> TraceSource {
    use perfy_model::identity::EntityKey;
    use perfy_replay::scenario::Signal;
    let hdd = EntityKey::disk("Test HDD 8TB", "0000000000000011").expect("disk key");
    let mut trace = scenario_trace(
        1,
        vec![
            ("disk.busy", hdd.clone(), "pdh", Signal::constant(0.05)),
            ("disk.temp", hdd.clone(), "ata", Signal::constant(34.0)),
            ("disk.crc_errors", hdd, "ata", Signal::constant(746.0)),
        ],
    );
    without_samples_of(&mut trace, "ata");
    TraceSource::new(trace).with_status(StatusReply {
        state: ServiceState::Running,
        config_error: false,
        no_agent_in_session: false,
        sources: vec![
            entry("pdh", SourceStatus::Ok),
            entry("ata", SourceStatus::Ok),
        ],
    })
}

/// LD-02 (BC-2300): a healthy drive's SMART rows, read every 10 minutes, have no sample in a window opened
/// between two readings: they say when the source reads, in the weak colour, until the window has held no reading
/// for 2.5 of the source's periods; then they read as late, in the warning colour, as a series of a source that
/// reads each second does after a few seconds. Before, they read "no reading for 12 s from SATA health (SMART)" in
/// the warning colour from the 10th second of the window on. In both themes.
#[test]
fn smart_rows_wait_for_their_own_period_before_they_read_as_late() {
    use perfy::ui::tone::Tone;
    let state = "Test HDD 8TB: Temperature status";
    for look in [DARK, LIGHT] {
        let (mut h, clock) = clocked(smart_between_readings(), look);
        clock.advance_micros(12_000_000);
        tall(&mut h);
        let waiting = value_of(&h, state);
        assert!(
            waiting.starts_with("no reading yet: SATA health (SMART) reads every 10\u{a0}min"),
            "{waiting}"
        );
        assert_eq!(text_colour(&h, state), Tone::Weak.colour_in(&visuals(&h)));
        // More than 25 minutes of the window's data (its 100 replayed seconds and what came after) without a
        // reading; the age is the connection's, as for the other sources (LA-01).
        clock.advance_micros(24 * 60 * 1_000_000);
        tall(&mut h);
        let late = value_of(&h, state);
        assert!(
            late.starts_with("no reading for 24\u{a0}min\u{a0}12\u{a0}s from SATA health (SMART)"),
            "{late}"
        );
        assert_eq!(
            text_colour(&h, state),
            Tone::Attention.colour_in(&visuals(&h))
        );
    }
}

/// Two SATA hard disks, both sources Ok. The SMART source wrote the first one's temperature and CRC count in the
/// replayed minutes; the catalogue also holds that drive's `disk.wear`, which an earlier build described for every
/// SATA drive (LV-01, BC-2870) and the service no longer writes, without a sample. The second drive's SMART readings
/// have not come yet (a window opened between two readings).
fn smart_wear_no_longer_written() -> TraceSource {
    use perfy_model::identity::EntityKey;
    use perfy_replay::scenario::Signal;
    let hdd = EntityKey::disk("Test HDD 8TB", "0000000000000011").expect("disk key");
    let other = EntityKey::disk("Other HDD 4TB", "0000000000000012").expect("disk key");
    let mut trace = scenario_trace(
        1,
        vec![
            ("disk.busy", hdd.clone(), "pdh", Signal::constant(0.05)),
            ("disk.temp", hdd.clone(), "ata", Signal::constant(31.0)),
            (
                "disk.crc_errors",
                hdd.clone(),
                "ata",
                Signal::constant(746.0),
            ),
            ("disk.wear", hdd, "ata", Signal::constant(0.0)),
            ("disk.busy", other.clone(), "pdh", Signal::constant(0.05)),
            ("disk.temp", other.clone(), "ata", Signal::constant(35.0)),
        ],
    );
    let unwritten: Vec<_> = trace
        .header
        .series
        .iter()
        .filter(|s| {
            s.desc.key.source.as_str() == "ata"
                && (s.desc.key.metric.as_str() == "disk.wear" || s.desc.key.entity == other)
        })
        .map(|s| s.id)
        .collect();
    for f in &mut trace.frames {
        f.samples.retain(|(id, _)| !unwritten.contains(id));
    }
    TraceSource::new(trace).with_status(StatusReply {
        state: ServiceState::Running,
        config_error: false,
        no_agent_in_session: false,
        sources: vec![
            entry("pdh", SourceStatus::Ok),
            entry("ata", SourceStatus::Ok),
        ],
    })
}

/// BC-3078 (live audit of 0.2.963, 2026-11-20): a SMART series the service no longer writes has no row once the
/// drive's other SMART series have a sample in the window's data, since the service writes all of a drive's series at
/// each reading. The SATA hard disk showed "Wear - no reading yet: SATA health (SMART) reads every 10 min" for the
/// first 25 minutes of every window (2.5 of the source's periods, BC-2300), then nothing. A drive whose SMART
/// readings have not come yet keeps waiting for them. In both themes.
#[test]
fn a_smart_series_its_drive_no_longer_writes_has_no_row_once_its_other_smart_series_came() {
    for look in [DARK, LIGHT] {
        let (mut h, clock) = clocked(smart_wear_no_longer_written(), look);
        clock.advance_micros(12_000_000);
        tall(&mut h);
        let rows = rows_of(&h, "Test HDD 8TB");
        assert!(rows.iter().any(|r| r.contains("Temperature")), "{rows:?}");
        assert!(!rows.iter().any(|r| r.contains("Wear")), "{rows:?}");
        let waiting = value_of(&h, "Other HDD 4TB: Temperature status");
        assert!(
            waiting.starts_with("no reading yet: SATA health (SMART) reads every 10\u{a0}min"),
            "{waiting}"
        );
    }
}

/// `trace` with the catalogue rows of a drive the service read once and collects nothing for now (the catalogue is
/// append-only): every PDH disk series of `disk/<model>/no-serial`, without samples.
fn with_devices_read_once(
    mut trace: perfy_replay::trace::Trace,
    model: &str,
) -> perfy_replay::trace::Trace {
    use perfy_model::identity::{EntityKey, SeriesId};
    let disk = trace
        .header
        .series
        .iter()
        .find(|s| s.desc.key.source.as_str() == "pdh" && s.desc.key.entity.kind() == "disk")
        .expect("a PDH disk in the trace")
        .clone();
    let mut id = trace
        .header
        .series
        .iter()
        .map(|s| s.id.0)
        .max()
        .unwrap_or(0);
    let gone = EntityKey::parse(&format!(
        "disk/{}/no-serial",
        perfy_model::identity::escape_part(model)
    ))
    .expect("key");
    let metrics = [
        "disk.busy",
        "disk.read.bytes",
        "disk.write.bytes",
        "disk.read.ops",
        "disk.write.ops",
        "disk.read.latency",
        "disk.write.latency",
        "disk.queue",
    ];
    for metric in metrics {
        id += 1;
        trace.header.series.push(perfy_replay::trace::TraceSeries {
            id: SeriesId(id),
            group: disk.group,
            desc: perfy_model::metrics::desc(metric, gone.clone(), "pdh").expect("catalogued"),
        });
    }
    trace
}

/// LC-01 (BC-2000): a drive the service read once and collects nothing for now (a USB stick removed, a card reader
/// without media, a virtual disk no longer attached; the catalogue keeps its series) is not a fault: once the first
/// seconds of the connection are over it has no rows, no warning and no "no reading for N s" state, only its name
/// on the card's weak line "Not connected: Generic Flash Disk" (row 139: it was "Generic Flash Disk: no activity data",
/// which read as unclear), whose hover text says why. It had a block of 8 rows each with a warning. In both
/// themes.
#[test]
fn a_drive_that_never_reported_is_one_calm_line() {
    use perfy::ui::model::Domain;
    use perfy::ui::pages::now::{GONE_HOVER, gone_detail, gone_summary_name};
    use perfy::ui::tone::Tone;
    let line = gone_summary_name(Domain::Disk);
    assert_eq!(line, "Disks not connected");
    for look in [DARK, LIGHT] {
        let trace = with_devices_read_once(fixture_trace(), "Generic Flash Disk");
        let (mut h, clock) = clocked(TraceSource::new(trace), look);
        tall(&mut h);
        // The first seconds: its first sample may still come; nothing is concluded, and it has no rows either.
        assert!(h.query_by_label(&line).is_none());
        assert!(
            rows_of(&h, "Generic Flash Disk").is_empty(),
            "first seconds: {:?}",
            rows_of(&h, "Generic Flash Disk")
        );
        clock.advance_micros(12_000_000);
        tall(&mut h);
        assert_eq!(value_of(&h, &line), "Generic Flash Disk");
        assert_eq!(text_colour(&h, &line), Tone::Weak.colour_in(&visuals(&h)));
        assert!(rows_of(&h, "Generic Flash Disk").is_empty());
        let detail = format!(
            "Generic Flash Disk: {}",
            gone_detail(perfy::ui::pages::now::Gone::Never)
        );
        assert_eq!(
            hover_of(&mut h, &line, &detail),
            format!("{detail}\n\n{GONE_HOVER}")
        );
        let warnings: Vec<String> = h
            .query_all_by_label_contains(" status")
            .filter_map(|n| n.value())
            .filter(|v| v.contains("no reading for"))
            .collect();
        assert!(warnings.is_empty(), "{warnings:?}");
        assert!(GONE_HOVER.contains("Measurements keeps their earlier readings"));
    }
}

/// LE-11 (BC-2000): the default charts leave out a drive the service read once and collects nothing for now, as Now
/// does: "Disk throughput" listed "Generic Flash Disk: Read" with "no data". Also when Measurements opens in the first
/// seconds of the connection, before a removed device can be told: the untouched default charts are built again
/// once it can. In both themes.
#[test]
fn the_default_charts_leave_out_a_drive_the_service_no_longer_reads_in_both_themes() {
    for look in [DARK, LIGHT] {
        let trace = with_devices_read_once(fixture_trace(), "Generic Flash Disk");
        let (mut h, clock) = clocked(TraceSource::new(trace), look);
        open(&mut h, "Measurements");
        h.run();
        // BC-2924 (2026-11-09): not even in the first seconds; it was charted, then left out.
        let early: Vec<String> = h
            .query_all_by_label_contains("Generic Flash Disk")
            .filter_map(|n| n.accesskit_node().label())
            .collect();
        assert!(early.is_empty(), "first seconds: {early:?}");
        clock.advance_micros(12_000_000);
        h.run();
        h.run();
        let named: Vec<String> = h
            .query_all_by_label_contains("Generic Flash Disk")
            .filter_map(|n| n.accesskit_node().label())
            .collect();
        assert!(named.is_empty(), "{named:?}");
        let throughput: Vec<String> = h
            .query_all_by_label_contains(": Read")
            .filter_map(|n| n.accesskit_node().label())
            .collect();
        assert!(
            !throughput.is_empty(),
            "the drives the service reads stay charted"
        );
    }
}

/// N4-UI-03 (BC-2000): a GPU whose series report is not named "(not present)" when the inventory does not list it
/// (a snapshot taken before the GPU arrived): the fixture's integrated GPU, missing from the snapshot, was named
/// "AMD GPU <id> (not present)" from the first snapshot on. In both themes.
#[test]
fn a_reporting_gpu_the_inventory_does_not_list_is_not_named_not_present_in_both_themes() {
    let (pcis, _) = named_gpus();
    let item = |k: &str, v: &str| perfy_wire::ui::InventoryItem {
        key: perfy_wire::ui::InventoryKey::new(k).expect("key"),
        value: v.to_owned(),
    };
    let inventory = perfy_wire::ui::InventorySnapshot {
        taken_at: last_tick(&fixture_trace()),
        items: vec![
            item("gpu.0.device", &pcis[0]),
            item("gpu.0.name", "AMD Radeon RX 9070"),
            item("gpu.0.kind", "discrete"),
            item("gpu.count", "1"),
        ],
    };
    for look in [DARK, LIGHT] {
        let (mut h, clock) = clocked(fixture_source().with_inventory(inventory.clone()), look);
        tall(&mut h);
        clock.advance_micros(12_000_000);
        tall(&mut h);
        tall(&mut h);
        let named: Vec<String> = h
            .query_all_by_label_contains("(not present)")
            .filter_map(|n| n.accesskit_node().label())
            .collect();
        assert!(named.is_empty(), "{named:?}");
    }
}

/// The text of the GPU card's "Not connected:" line for the fixture with its integrated GPU turned off (none of its
/// series reports, the latest snapshot lists the discrete GPU only) and the `gone` items the service appends; the
/// labels shown on Now that contain the integrated GPU's PCI ids. In `look`.
fn gone_gpu_line(gone: &[(&str, &str)], look: Look) -> (String, Vec<String>) {
    use perfy::ui::model::Domain;
    let (pcis, _) = named_gpus();
    let igpu = &pcis[1];
    let mut trace = fixture_trace();
    let of_igpu: Vec<_> = trace
        .header
        .series
        .iter()
        .filter(|s| {
            perfy::ui::pages::now::pci_id(s.desc.key.entity.as_str()).as_ref() == Some(igpu)
        })
        .map(|s| s.id)
        .collect();
    assert!(!of_igpu.is_empty(), "the fixture has an integrated GPU");
    for f in &mut trace.frames {
        f.samples.retain(|(id, _)| !of_igpu.contains(id));
    }
    let item = |k: &str, v: &str| perfy_wire::ui::InventoryItem {
        key: perfy_wire::ui::InventoryKey::new(k).expect("key"),
        value: v.to_owned(),
    };
    let mut items = vec![
        item("gpu.0.device", &pcis[0]),
        item("gpu.0.name", "AMD Radeon RX 9070"),
        item("gpu.0.kind", "discrete"),
        item("gpu.count", "1"),
    ];
    items.extend(
        gone.iter()
            .map(|(k, v)| item(k, &v.replace("<igpu>", igpu))),
    );
    let inventory = perfy_wire::ui::InventorySnapshot {
        taken_at: last_tick(&fixture_trace()),
        items,
    };
    let (mut h, clock) = clocked(TraceSource::new(trace).with_inventory(inventory), look);
    tall(&mut h);
    clock.advance_micros(12_000_000);
    tall(&mut h);
    tall(&mut h);
    let line = value_of(&h, &perfy::ui::pages::now::gone_summary_name(Domain::Gpu));
    let with_ids: Vec<String> = h
        .query_all_by_label_contains(igpu)
        .filter_map(|n| n.accesskit_node().label())
        .collect();
    (line, with_ids)
}

/// LE-11 (DEC-173): the GPU card names a GPU the inventory no longer lists by the last-known name the service sends,
/// "Not connected: AMD Radeon 780M Graphics", without "(not present)" (the line says it) and without its PCI ids; it
/// read "Not connected: AMD GPU 1002:13C0 (not present)". In both themes.
#[test]
fn a_gone_gpu_is_named_by_its_last_known_model_on_now_in_both_themes() {
    let gone = [
        ("gone.gpu.0.device", "<igpu>"),
        ("gone.gpu.0.name", "AMD Radeon 780M Graphics"),
        ("gone.gpu.0.kind", "integrated"),
    ];
    for look in [DARK, LIGHT] {
        let (line, with_ids) = gone_gpu_line(&gone, look);
        assert_eq!(line, "AMD Radeon 780M Graphics");
        assert!(with_ids.is_empty(), "{with_ids:?}");
    }
}

/// LE-11: without a last-known name (an older service, an empty store, a failed read) the line names the GPU by its
/// PCI vendor and ids, still without "(not present)". In both themes.
#[test]
fn a_gone_gpu_without_a_last_known_name_keeps_its_pci_ids_on_now_in_both_themes() {
    let (pcis, _) = named_gpus();
    let vendor = if pcis[1].starts_with("1002:") {
        "AMD "
    } else {
        ""
    };
    for look in [DARK, LIGHT] {
        let (line, _) = gone_gpu_line(&[], look);
        assert_eq!(line, format!("{vendor}GPU {}", pcis[1]));
    }
}

/// The labels of the rows of the device `title` ("<title>: Active time", ...).
fn rows_of(h: &egui_kittest::Harness<'static, perfy::ui::app::App>, title: &str) -> Vec<String> {
    h.query_all_by_label_contains(&format!("{title}: "))
        .filter_map(|n| n.accesskit_node().label())
        .collect()
}

/// One live second at `tick` µs for each series of `ids`, at `value`.
fn push_seconds(
    h: &mut egui_kittest::Harness<'static, perfy::ui::app::App>,
    ids: &[perfy_model::identity::SeriesId],
    tick: i64,
    value: f64,
) {
    h.state_mut().model.apply(perfy::ui::source::Event::Frame(
        perfy_model::frame::GroupFrame {
            group: perfy_model::frame::GroupId(0),
            tick: perfy_model::time::Timestamp::from_micros(tick),
            samples: ids
                .iter()
                .map(|id| {
                    (
                        *id,
                        perfy_model::frame::Sample {
                            value: Some(value),
                            flags: perfy_model::frame::SampleFlags::NONE,
                        },
                    )
                })
                .collect(),
        },
    ));
}

/// LC-01 (2026-10-15): the device whose `metric` series comes first stops reading 40 s before the end of
/// the (89-s) trace while the service keeps reading the other devices of its card from the same source: its name is
/// on the card's weak line "Not connected: <device>", whose hover text says "<device>: no reading for 52 s", without
/// its rows and without the warning colour; the others keep theirs; its `row` comes back by itself with its next
/// reading.
fn a_stopped_device_collapses_and_returns(metric: &str, row: &str) {
    use perfy::ui::pages::now::{Gone, gone_detail, gone_summary_name};
    use perfy::ui::tone::Tone;
    let probe = source_harness(fixture_source(), DARK);
    let model = &probe.state().model;
    let device = model
        .series_of(metric)
        .find(|s| model.ring_stats(s.id).is_some())
        .expect("a device with readings")
        .clone();
    let (entity, source, domain) = (
        device.desc.key.entity.clone(),
        device.desc.key.source.clone(),
        device.domain,
    );
    let label = device.entity_label.clone();
    let of_source = |own: bool| -> Vec<perfy_model::identity::SeriesId> {
        model
            .series
            .values()
            .filter(|s| s.desc.key.source == source && s.domain == domain)
            .filter(|s| (s.desc.key.entity == entity) == own)
            .map(|s| s.id)
            .collect()
    };
    let (own, others) = (of_source(true), of_source(false));
    assert!(
        !others.is_empty(),
        "the trace has a second device for {metric}"
    );
    let end = last_tick(&fixture_trace()).micros();
    let mut trace = fixture_trace();
    let of_device: Vec<_> = trace
        .header
        .series
        .iter()
        .filter(|s| s.desc.key.entity == entity)
        .map(|s| s.id)
        .collect();
    let mut last_kept = 0;
    for f in &mut trace.frames {
        if f.tick.micros() > end - 40_000_000 {
            f.samples.retain(|(id, _)| !of_device.contains(id));
        } else if f.samples.iter().any(|(id, _)| own.contains(id)) {
            last_kept = last_kept.max(f.tick.micros());
        }
    }
    let detail = gone_detail(Gone::Stopped {
        age_us: end + 12_000_000 - last_kept,
    });
    assert!(detail.starts_with("no reading for "));
    let name = gone_summary_name(domain);
    for look in [DARK, LIGHT] {
        let (mut h, clock) = clocked(TraceSource::new(trace.clone()), look);
        // The first seconds (2026-11-09): a device seen earlier is drawn neither as rows nor as gone; it
        // showed its rows for those seconds, then folded into the line.
        tall(&mut h);
        assert!(
            rows_of(&h, &label).is_empty(),
            "first seconds: {:?}",
            rows_of(&h, &label)
        );
        assert!(h.query_by_label(&name).is_none(), "{name}");
        clock.advance_micros(12_000_000);
        push_seconds(&mut h, &others, end + 12_000_000, 0.5);
        tall(&mut h);
        // One name, this device's: the devices that still report keep their rows.
        let title = value_of(&h, &name);
        assert!(!title.is_empty() && !title.contains(", "), "{title:?}");
        assert_eq!(text_colour(&h, &name), Tone::Weak.colour_in(&visuals(&h)));
        assert!(rows_of(&h, &label).is_empty(), "{:?}", rows_of(&h, &label));
        let warnings: Vec<String> = h
            .query_all_by_label_contains(" status")
            .filter_map(|n| n.value())
            .filter(|v| v.contains("no reading for"))
            .collect();
        assert!(warnings.is_empty(), "{warnings:?}");
        let line = format!("{title}: {detail}");
        assert!(hover_of(&mut h, &name, &line).starts_with(&line));
        // It comes back: its rows return by themselves.
        clock.advance_micros(1_000_000);
        let all: Vec<_> = own.iter().chain(&others).copied().collect();
        push_seconds(&mut h, &all, end + 13_000_000, 0.5);
        tall(&mut h);
        assert!(h.query_by_label(&name).is_none(), "{name}");
        assert!(has_value(&h, &format!("{label}: {row}")), "{label}: {row}");
    }
}

/// LC-01 (2026-10-15): a drive unplugged while the window runs collapses to one calm line and its table
/// comes back when it reports again; it was a block of 8 rows "– – –" with an amber "no reading for 6 min 14 s". In
/// both themes.
#[test]
fn an_unplugged_drive_collapses_to_one_line_and_expands_when_it_returns() {
    a_stopped_device_collapses_and_returns("disk.read.bytes", "Read");
}

/// LC-01: the same for a GPU that disappears (the integrated GPU turned off) while the other GPU reports.
#[test]
fn a_gpu_that_disappears_collapses_to_one_line_and_expands_when_it_returns() {
    a_stopped_device_collapses_and_returns("gpu.vram.dedicated", "Dedicated VRAM");
}

/// LA-16: a row's state names its source by the name users recognise, not the collector's id: "stale: no sample for
/// 10 s · Board sensors (PawnIO)"; it read "· pawnio". In both themes.
#[test]
fn a_row_state_names_its_source_by_its_display_name() {
    for look in [DARK, LIGHT] {
        let (mut h, clock) = clocked(fixture_source(), look);
        clock.advance_micros(10_000_000);
        h.run();
        let state = value_of(&h, "Memory: Used status");
        assert!(state.contains("source Memory counters"), "{state}");
        let shown: Vec<String> = h
            .query_all_by_label_contains(" status")
            .filter_map(|n| n.value())
            .filter(|v| v.contains("\u{b7} pdh") || v.contains("\u{b7} pawnio"))
            .collect();
        assert!(shown.is_empty(), "{shown:?}");
    }
}

/// BC-332: an NVMe drive's bytes written and thermal throttling time are amounts of the last 30-s tick: their
/// rows name the interval and their hover text says it is not a total, in both themes; a level (the temperature)
/// keeps its label.
#[test]
fn amounts_per_interval_name_their_interval() {
    use perfy_model::identity::EntityKey;
    use perfy_replay::scenario::Signal;
    let drive = EntityKey::disk("Test NVMe 4TB", "0000000000000010").expect("disk key");
    let source = || {
        scenario_every(
            30,
            vec![
                (
                    "disk.written",
                    drive.clone(),
                    "nvme",
                    Signal::constant(3.2e9),
                ),
                (
                    "disk.throttle.time",
                    drive.clone(),
                    "nvme",
                    Signal::constant(0.0),
                ),
                ("disk.temp", drive.clone(), "nvme", Signal::constant(48.0)),
            ],
        )
    };
    for look in [DARK, LIGHT] {
        let mut h = source_harness(source(), look);
        // DEC-177 (2): the larger tiles take two rows here; the cards below them are read on a tall page.
        tall(&mut h);
        for label in [
            "Written in the last 30\u{a0}s",
            "Thermal throttling time in the last 30\u{a0}s",
            "Temperature",
        ] {
            assert!(h.query_by_label(label).is_some(), "no row {label:?}");
        }
        assert!(h.query_by_label("Written").is_none());
        h.get_by_label("Test NVMe 4TB: Written").hover();
        h.run_steps(60);
        assert!(
            h.query_all_by_label_contains("not a running total").count() > 0,
            "no hover text"
        );
    }
}

/// Bug class BC-480 (Y-16): drive-health values that need attention are coloured as a growing fault count is: a
/// non-zero NVMe critical warning in the warning colour (the error colour for degraded reliability or read-only
/// media), and the available spare while the drive flags it below its threshold; both were plain. In both themes.
#[test]
fn drive_health_warnings_are_coloured() {
    use perfy::ui::tone::Tone;
    use perfy_model::identity::EntityKey;
    use perfy_replay::scenario::Signal;
    let drive = EntityKey::disk("Test NVMe 4TB", "0000000000000010").expect("disk key");
    let source = |bits: f64| {
        scenario_every(
            30,
            vec![
                (
                    "disk.critical_warning",
                    drive.clone(),
                    "nvme",
                    Signal::constant(bits),
                ),
                ("disk.spare", drive.clone(), "nvme", Signal::constant(0.05)),
                ("disk.temp", drive.clone(), "nvme", Signal::constant(48.0)),
            ],
        )
    };
    let (warning, spare, temp) = (
        "Test NVMe 4TB: Critical warning",
        "Test NVMe 4TB: Available spare",
        "Test NVMe 4TB: Temperature",
    );
    for look in [DARK, LIGHT] {
        for (bits, tone) in [(1.0, Tone::Attention), (4.0, Tone::Failure)] {
            let mut h = source_harness(source(bits), look);
            tall(&mut h);
            let v = visuals(&h);
            assert_eq!(text_colour(&h, warning), tone.colour_in(&v), "{bits}");
            // H2-01: the bit mask is written in words on the row.
            let words = if bits == 1.0 {
                "spare capacity below its threshold"
            } else {
                "reliability degraded"
            };
            assert_eq!(value_of(&h, warning), words, "{bits}");
            if bits == 1.0 {
                assert_eq!(text_colour(&h, spare), Tone::Attention.colour_in(&v));
                assert_eq!(value_of(&h, spare), "5\u{a0}%");
            }
            assert_ne!(text_colour(&h, temp), Tone::Attention.colour_in(&v));
        }
        let mut h = source_harness(source(0.0), look);
        tall(&mut h);
        let v = visuals(&h);
        assert_ne!(text_colour(&h, warning), Tone::Attention.colour_in(&v));
        assert_ne!(text_colour(&h, spare), Tone::Attention.colour_in(&v));
    }
}

/// LA-20: the standby cache lifetime at the counter's ceiling (14 400 s) reads "4 h 00 min or more", the ceiling
/// explained in its hover text; it read "4 h 00 min" as a measurement. A value below it is unchanged. In both
/// themes.
#[test]
fn the_standby_lifetime_at_its_ceiling_says_or_more() {
    use perfy_model::identity::EntityKey;
    use perfy_replay::scenario::Signal;
    let name = "Memory: Standby cache lifetime";
    for look in [DARK, LIGHT] {
        for (seconds, expected) in [
            (14_400.0, "4\u{a0}h\u{a0}00\u{a0}min or more"),
            (3_600.0, "1\u{a0}h\u{a0}00\u{a0}min"),
        ] {
            let source = scenario_source(vec![(
                "mem.standby.lifetime",
                EntityKey::memory(),
                "pdh-mem",
                Signal::constant(seconds),
            )]);
            let h = source_harness(source, look);
            assert_eq!(value_of(&h, name), expected);
        }
    }
}

/// LA-21: the drive blocks of the Storage card share their column widths, so that their values line up: the Value
/// column started at 657, 514 and 444 px for three drives whose row names differ in width. In both themes.
#[test]
fn the_drive_blocks_line_up_their_values() {
    use perfy_model::identity::EntityKey;
    use perfy_replay::scenario::Signal;
    let nvme = EntityKey::disk("Test NVMe 4TB", "0000000000000010").expect("disk key");
    let hdd = EntityKey::disk("Test HDD 8TB", "0000000000000020").expect("disk key");
    let source = || {
        scenario_every(
            30,
            vec![
                (
                    "disk.written",
                    nvme.clone(),
                    "nvme",
                    Signal::constant(3.2e9),
                ),
                (
                    "disk.throttle.time",
                    nvme.clone(),
                    "nvme",
                    Signal::constant(0.0),
                ),
                ("disk.temp", nvme.clone(), "nvme", Signal::constant(48.0)),
                ("disk.temp", hdd.clone(), "ata", Signal::constant(36.0)),
            ],
        )
    };
    for look in [DARK, LIGHT] {
        let mut h = source_harness(source(), look);
        tall(&mut h);
        let left = |name: &str| {
            h.get_by_role_and_label(egui::accesskit::Role::Unknown, name)
                .rect()
                .left()
        };
        let (a, b) = (
            left("Test NVMe 4TB: Temperature"),
            left("Test HDD 8TB: Temperature"),
        );
        assert!((a - b).abs() < 1.0, "{a} and {b}");
    }
}

/// PawnIO's CCD temperature over 100 s, without a value from `missing_from` s on (no flag: a missed SMN read),
/// with PawnIO listed as Ok.
fn ccd_source(missing_from: f64) -> TraceSource {
    ccd_source_flagged(missing_from, perfy_model::frame::SampleFlags::NONE)
}

/// [`ccd_source`] with the samples without a value flagged `flags`.
fn ccd_source_flagged(missing_from: f64, flags: perfy_model::frame::SampleFlags) -> TraceSource {
    use perfy_model::identity::EntityKey;
    use perfy_replay::scenario::Signal;
    let signal = Signal::constant(66.0).dropout(missing_from, 100.0, flags);
    scenario_source(vec![(
        "cpu.temp.ccd",
        EntityKey::cpu_ccd(0, 0),
        "pawnio",
        signal,
    )])
    .with_status(StatusReply {
        state: ServiceState::Running,
        config_error: false,
        no_agent_in_session: false,
        sources: vec![entry("pawnio", SourceStatus::Ok)],
    })
}

/// Bug class BC-372: a PawnIO cycle that failed because another tool held the bus (SOURCE_ERROR after valid
/// readings) reads as the bus being busy in the card's absence line, not as a missing reading, in both themes.
#[test]
fn a_busy_bus_reads_as_busy() {
    use perfy::ui::pages::now::BUS_BUSY;
    use perfy_model::frame::SampleFlags;
    for look in [DARK, LIGHT] {
        let h = source_harness(ccd_source_flagged(90.0, SampleFlags::SOURCE_ERROR), look);
        let why = value_of(&h, "CCD temperatures");
        assert!(
            why.starts_with(&format!("{BUS_BUSY}: no reading for "))
                && why.ends_with("\u{a0}s from Board sensors (PawnIO)"),
            "{why}"
        );
    }
}

/// PawnIO's CCD temperature over 100 s, its last `estimated` samples flagged ESTIMATED (the collector carried the
/// last reading through a contended bus), with PawnIO listed as Ok.
/// A core's effective clock from the CPU provider over 100 s (the mean or maximum the flag ESTIMATED marks when a
/// logical processor had no reading), its last `estimated` samples flagged so.
fn estimated_ccd_source(estimated: usize) -> TraceSource {
    use perfy_model::frame::SampleFlags;
    use perfy_model::identity::EntityKey;
    use perfy_replay::scenario::Signal;
    let mut trace = scenario_trace(
        1,
        vec![(
            "cpu.freq.effective",
            EntityKey::cpu_core(0, 0, 0),
            "pdh-cpu",
            Signal::constant(4.8e9),
        )],
    );
    let from = trace.frames.len() - estimated;
    for frame in &mut trace.frames[from..] {
        for (_, sample) in &mut frame.samples {
            sample.flags = SampleFlags::ESTIMATED;
        }
    }
    TraceSource::new(trace).with_status(StatusReply {
        state: ServiceState::Running,
        config_error: false,
        no_agent_in_session: false,
        sources: vec![entry("pdh-cpu", SourceStatus::Ok)],
    })
}

/// R19-F02, R20-F02: a value flagged ESTIMATED is not shown as fresh: its hover text says it is estimated, as a stale
/// value's says its age, in both themes; a measured value's does not. Item 309 (review minor 4): the CPU provider,
/// the flag's only writer, flags a core's effective clock when a logical processor had no reading; the text says
/// so (the fixture was a PawnIO temperature, which no source flags any more).
#[test]
fn an_estimated_value_says_so() {
    use perfy::ui::model::ESTIMATED_TEXT;
    for look in [DARK, LIGHT] {
        for (estimated, expected) in [(2, true), (0, false)] {
            let mut h = source_harness(estimated_ccd_source(estimated), look);
            let row = h
                .query_all_by_label_contains("CCD 0")
                .find(|n| {
                    n.accesskit_node()
                        .label()
                        .is_some_and(|l| l.ends_with(perfy::ui::pages::now::CCD_CLOCK))
                        && n.value().is_some_and(|v| v.contains("GHz"))
                })
                .map(|n| n.accesskit_node().label().unwrap_or_default())
                .expect("a CCD effective clock cell");
            h.get_by_label(&row).hover();
            h.run_steps(60);
            let said = h.query_all_by_label_contains(ESTIMATED_TEXT).count() > 0;
            assert_eq!(said, expected, "{row}: {estimated} estimated samples");
        }
    }
}

/// BC-331: one missed sample of a source does not make its card say the values are absent (the line flickered
/// at every missed SMN read); a source silent for longer says for how long, and "no reading yet" is kept for one
/// that delivered nothing since the connection; the source by its display name, in both themes.
#[test]
fn one_missed_sample_is_no_absence() {
    let what = "CCD temperatures";
    for look in [DARK, LIGHT] {
        let h = source_harness(ccd_source(99.0), look);
        assert!(!has_value(&h, what), "{}", value_of(&h, what));
        let h = source_harness(ccd_source(90.0), look);
        let why = value_of(&h, what);
        assert!(
            why.starts_with("no reading for ")
                && why.ends_with("\u{a0}s from Board sensors (PawnIO)"),
            "{why}"
        );
        let h = source_harness(ccd_source(0.0), look);
        assert_eq!(
            value_of(&h, what),
            "no reading yet from Board sensors (PawnIO)"
        );
    }
}

#[test]
fn now_shows_the_last_value_of_every_series_in_both_themes() {
    let trace = trace();
    for look in [DARK, LIGHT] {
        let mut h = trace_harness(look);
        // The trace's idle drive is behind "1 idle drive hidden" (UIR-21).
        open_idle(&mut h);
        // The energy meter's package power is under "Other values" (LUI-18); GPU engine loads are collapsed
        // (LUI-28).
        open_header(&mut h, "Scheduler and counters");
        open_all(&mut h, "Engine loads and shared memory");
        let expected = expected_now(h.state(), &trace);
        assert_eq!(expected.len(), 18);
        for (name, value) in expected {
            assert_eq!(value_of(&h, &name), value, "{name}");
        }
        let theme = if matches!(look.theme, egui::ThemePreference::Dark) {
            egui::Theme::Dark
        } else {
            egui::Theme::Light
        };
        assert_eq!(h.ctx.theme(), theme);
    }
}

#[test]
fn now_values_follow_the_number_style_and_si_units() {
    let mut comma = trace_harness(DARK);
    let mut point = trace_harness(LIGHT);
    open_idle(&mut comma);
    open_idle(&mut point);
    let used = "Memory: Used";
    let (c, p) = (value_of(&comma, used), value_of(&point, used));
    assert!(c.ends_with("\u{a0}GiB") && c.contains(','), "{c}");
    assert_eq!(p, c.replace(',', "."));
    let rx = value_of(&point, "Network adapter 1: Received");
    assert!(rx.ends_with("bit/s"), "{rx}");
    let read = value_of(&point, "WDC WD80EAZZ-00BKLB0: Read");
    assert!(read.ends_with("\u{a0}MB/s"), "{read}");
    let temp = value_of(&point, "WD_BLACK SN850X 4000GB: Temperature");
    assert!(temp.ends_with("\u{a0}°C"), "{temp}");
}

#[test]
fn now_shows_the_time_of_the_last_sample_and_its_age() {
    let trace = trace();
    let h = trace_harness(DARK);
    let p = profile(DARK);
    assert_eq!(
        value_of(&h, "As of"),
        format!(
            "As of {} ({}), 0\u{a0}s ago",
            p.date_time(last_tick(&trace)),
            p.offset_label(last_tick(&trace))
        )
    );
}

#[test]
fn now_lists_the_top_processes_of_the_latest_tick() {
    let h = trace_harness(DARK);
    // Rows are ranked by CPU time; the first one has a CPU value with a unit.
    let first = h
        .query_all_by_label_contains("Process 1: ")
        .find(|n| {
            n.accesskit_node()
                .label()
                .is_some_and(|l| l.ends_with(": CPU"))
        })
        .expect("a first process row");
    assert!(first.value().is_some_and(|v| v.ends_with("\u{a0}%")));
}

/// The fixture with the latest process tick replaced by `rows` and an "other" bucket of `other` processes.
/// The fixture trace with the rows and "other" bucket of its last process tick replaced, and the process count
/// of that tick set to `count` (`None`: removed, so that "other" comes from the bucket).
fn with_process_rows(
    rows: impl Fn(&perfy_model::process::ProcessRow) -> Vec<perfy_model::process::ProcessRow>,
    other: u32,
    count: Option<f64>,
) -> perfy_replay::trace::Trace {
    let mut trace = fixture_trace();
    let last = trace.processes.last_mut().expect("process ticks");
    let template = last.data.rows[0].clone();
    last.data.rows = rows(&template);
    last.data.other.processes = other;
    last.data.foreground = None;
    let tick = last.tick;
    let id = trace
        .header
        .series
        .iter()
        .find(|s| s.desc.key.metric.as_str() == "proc.count")
        .expect("proc.count in the trace")
        .id;
    for frame in trace.frames.iter_mut().filter(|f| f.tick == tick) {
        match count {
            None => frame.samples.retain(|(i, _)| *i != id),
            Some(v) => {
                for (i, sample) in &mut frame.samples {
                    if *i == id {
                        sample.value = Some(v);
                    }
                }
            }
        }
    }
    trace
}

fn row(
    template: &perfy_model::process::ProcessRow,
    pid: u64,
    image: &str,
    cpu_time: i64,
) -> perfy_model::process::ProcessRow {
    let mut r = template.clone();
    r.pid = pid;
    r.image = image.into();
    r.cpu_time = Some(cpu_time);
    r
}

/// UIF-17 (BC-135): the rows received beyond the 8 shown were counted neither as shown nor as other.
#[test]
fn rows_beyond_the_top_eight_count_as_other_processes() {
    let trace = with_process_rows(
        |t| {
            (1..=22)
                .map(|i| row(t, 1000 + i, &format!("p{i}.exe"), i as i64 * 1000))
                .collect()
        },
        318,
        None,
    );
    for look in [DARK, LIGHT] {
        let h = source_harness(TraceSource::new(trace.clone()), look);
        assert_eq!(value_of(&h, "Other processes"), "332 other processes");
    }
}

/// BC-333: the rows shown and "n other processes" add up to the process count of the rows' tick (the live audit
/// read 8 rows and "389 other processes" against 383 processes), in both themes.
#[test]
fn shown_and_other_processes_add_up_to_the_process_count() {
    let trace = with_process_rows(
        |t| {
            (1..=22)
                .map(|i| row(t, 1000 + i, &format!("p{i}.exe"), i as i64 * 1000))
                .collect()
        },
        389,
        Some(383.0),
    );
    for look in [DARK, LIGHT] {
        let h = source_harness(TraceSource::new(trace.clone()), look);
        assert_eq!(value_of(&h, "Other processes"), "375 other processes");
    }
}

/// PA-22 (LUI-59): a hashed image name is shortened as on the Timeline ("perfy_store-e25bb0d3….exe"), its
/// accessible names keep the full name, in both themes.
#[test]
fn hashed_process_names_are_shortened_as_on_the_timeline() {
    let full = "perfy_store-e25bb0d3e6602fa1.exe";
    let trace = with_process_rows(|t| vec![row(t, 1234, full, 5000)], 0, Some(1.0));
    for look in [DARK, LIGHT] {
        let h = source_harness(TraceSource::new(trace.clone()), look);
        assert!(
            h.query_by_label("perfy_store-e25bb0d3\u{2026}.exe")
                .is_some()
        );
        assert!(h.query_by_label(full).is_none());
        assert!(has_value(&h, &format!("Process 1: {full}: CPU")));
    }
}

#[test]
fn the_idle_process_is_not_ranked() {
    let trace = with_process_rows(
        |t| {
            vec![
                row(t, 0, "", 1_000_000_000),
                row(t, 4, "System", 10),
                row(t, 1234, "game.exe", 5000),
            ]
        },
        0,
        Some(2.0),
    );
    let h = source_harness(TraceSource::new(trace), LIGHT);
    assert!(has_value(&h, "Process 1: game.exe: CPU"));
    assert!(has_value(&h, "Process 2: System: CPU"));
    assert!(!has_value(&h, "Process 3: PID 0: CPU"));
    assert!(h.query_all_by_label_contains("Idle").next().is_none());
    assert!(!has_value(&h, "Other processes"));
}

/// BC-600: the columns of the process table do not follow the image names. With the image cell as wide as its name,
/// rows with other names moved the CPU, Private and I/O values, and a table whose layout changed asks egui for two
/// more passes at once (P-F05): on a busy PC at each refresh of the rows.
#[test]
fn the_process_table_keeps_its_columns_whatever_the_image_names() {
    use perfy::ui::source::{DataSource, Event};
    let names = |short: bool| {
        move |t: &perfy_model::process::ProcessRow| {
            (1..=8)
                .map(|i| {
                    let image = if short {
                        format!("p{i}.exe")
                    } else {
                        format!("a_longer_image_{i}.exe")
                    };
                    row(t, 1000 + i, &image, (9 - i as i64) * 1000)
                })
                .collect()
        }
    };
    let short = with_process_rows(names(true), 0, Some(8.0));
    let long = with_process_rows(names(false), 0, Some(8.0));
    let right = |h: &egui_kittest::Harness<'static, perfy::ui::app::App>, name: &str| {
        h.get_by_label(name).rect().right()
    };
    for look in [DARK, LIGHT] {
        let mut h = source_harness(TraceSource::new(short.clone()), look);
        let before = right(&h, "Process 1: p1.exe: CPU");
        // The rows of the next refresh, with longer names: drawn by one pass, the values where they were.
        let mut source = TraceSource::new(long.clone());
        source.connect().expect("the trace connects");
        let rows = source.top_processes();
        assert!(matches!(rows, Ok(Some(_))), "the trace has process rows");
        h.state_mut().model.apply(Event::Processes(rows));
        h.step();
        let at_once = h
            .output()
            .viewport_output
            .get(&egui::ViewportId::ROOT)
            .is_some_and(|v| v.repaint_delay.is_zero());
        assert!(!at_once, "the changed rows ask for no second pass");
        assert_eq!(right(&h, "Process 1: a_longer_image_1.exe: CPU"), before);
    }
}

/// `trace` with `cpu.busy` catalogued on 32 logical processors (2 CCDs x 8 cores x 2 SMT), without samples: the
/// recorded trace lists the package only.
fn with_logical_processors(mut trace: perfy_replay::trace::Trace) -> perfy_replay::trace::Trace {
    let group = trace.header.series[0].group;
    let mut id = trace
        .header
        .series
        .iter()
        .map(|s| s.id.0)
        .max()
        .unwrap_or(0);
    for ccd in 0..2u16 {
        for core in 0..8u16 {
            for smt in 0..2u16 {
                let core_id = ccd * 8 + core;
                let key = format!("cpu/pkg0/ccd{ccd}/core{core_id}/lp{}", core_id * 2 + smt);
                id += 1;
                trace.header.series.push(perfy_replay::trace::TraceSeries {
                    id: perfy_model::identity::SeriesId(id),
                    group,
                    desc: perfy_model::metrics::desc(
                        "cpu.busy",
                        perfy_model::identity::EntityKey::parse(&key).expect("key"),
                        "pdh-cpu",
                    )
                    .expect("catalogued"),
                });
            }
        }
    }
    trace
}

/// UIR-D7: 450 % of one logical processor on 32 logical processors reads 14.1 %.
#[test]
fn process_cpu_is_a_share_of_the_whole_machine() {
    let mut trace = with_logical_processors(fixture_trace());
    let group = trace.processes.last().expect("process ticks").group;
    let probe = source_harness(TraceSource::new(trace.clone()), LIGHT);
    let interval = match &probe.state().model.processes {
        Some(Ok(Some(top))) => top.interval_us,
        other => panic!("process rows expected, got {other:?}"),
    };
    assert_eq!(
        perfy::ui::pages::now::logical_processors(&probe.state().model),
        32
    );
    let last = trace.processes.last_mut().expect("process ticks");
    assert_eq!(last.group, group);
    let template = last.data.rows[0].clone();
    // 450 % of one logical processor: 4.5 x the interval in 100 ns units.
    last.data.rows = vec![row(&template, 1234, "game.exe", interval * 45)];
    last.data.foreground = None;
    for (look, text) in [(DARK, "14,1\u{a0}%"), (LIGHT, "14.1\u{a0}%")] {
        let h = source_harness(TraceSource::new(trace.clone()), look);
        assert_eq!(value_of(&h, "Process 1: game.exe: CPU"), text);
    }
}

/// UIR-D8: the production pipe has no process message; Now draws neither the card nor the foreground application.
#[test]
fn without_a_process_message_now_has_no_processes_card() {
    for look in [DARK, LIGHT] {
        let h = source_harness(fixture_source().without_process_message(), look);
        assert!(h.query_by_label("Processes").is_none());
        assert!(!has_value(&h, "Foreground application"));
        assert!(!has_value(&h, "Top processes"));
        assert_eq!(value_of(&h, "Game Mode"), "On");
        // The count of processes stays, in the session line.
        assert!(has_value(&h, "System: Processes"));
    }
}

/// The top of the first node labelled `label` below the summary strip, relative to the line under the page
/// heading.
fn top_of(h: &egui_kittest::Harness<'static, perfy::ui::app::App>, label: &str) -> f32 {
    let page = h.get_by_label("As of").rect().top();
    let strip = h
        .query_all_by_label_contains("Summary: ")
        .map(|n| n.rect().bottom())
        .fold(page, f32::max);
    h.query_all_by_label(label)
        .map(|n| n.rect().top())
        .filter(|t| *t > strip)
        .fold(f32::INFINITY, f32::min)
        - page
}

/// The bottom of the lowest labelled node, relative to the line under the page heading.
fn page_height(h: &egui_kittest::Harness<'static, perfy::ui::app::App>) -> f32 {
    let page = h.get_by_label("As of").rect().top();
    h.query_all_by_label_contains("")
        .map(|n| n.rect().bottom())
        .fold(0.0, f32::max)
        - page
}

/// UIR-11, DEC-177 (3): sections in priority order in two columns, card `i` in column `i % 2` (CPU, Memory, Disks
/// on the left; GPU, Frame timing, Network on the right), each column stacked. The window is 1 600 points wide: the CPU card's CCD table keeps
/// the width of its values even where it shows dashes (BC-600), so with DEC-174's look (Inter's wider digits, the
/// side bar's icons, the page margins) two cards need 1 237 points of page, which a window of about 1 510 points
/// gives (1 400 was enough before).
#[test]
fn now_sections_follow_the_priority_order() {
    for look in [DARK, LIGHT] {
        let mut h = source_harness(fixture_source(), look);
        h.set_size(egui::vec2(1600.0, SIZE[1]));
        h.run();
        let (cpu, gpu) = (top_of(&h, "CPU"), top_of(&h, "GPU"));
        let (memory, frames) = (top_of(&h, "Memory"), top_of(&h, "Frame timing"));
        let (disks, network) = (top_of(&h, "Disks"), top_of(&h, "Network"));
        let (board, processes) = (top_of(&h, BOARD), top_of(&h, "Processes"));
        // The first cards share the top; each column keeps the order.
        assert_eq!(cpu, gpu);
        assert!(
            cpu < memory && memory < disks,
            "left column {cpu} {memory} {disks}"
        );
        assert!(
            gpu < frames && frames < network,
            "right column {gpu} {frames} {network}"
        );
        assert!(disks.max(network) < board && board < processes);
        assert!(gpu < 800.0, "GPU card at {gpu}");
        // DEC-177 (3): the budgets from the stacked columns, which put the Processes card higher than the rows of
        // equal height did (measured 1 978 here; 2 086 with the rows and DEC-177's larger tiles, 2026-11-06). The
        // earlier budgets (1 792 and 1 904, the rows' figures less the CPU card beyond the GPU card) no longer
        // apply: no card shares a row's height.
        assert!(processes < 2000.0, "Processes card at {processes}");
        let height = page_height(&h);
        assert!(height <= PAGE_BUDGET, "page height {height}");
    }
}

/// The page height budget of `now_sections_follow_the_priority_order` at 1 600 points, in points (DEC-177 (3):
/// measured 2 209 with the stacked columns, 2026-11-06; 2 246 with NOW-TASK-MANAGER's button at the foot of the
/// Processes card, 2026-11-07).
const PAGE_BUDGET: f32 = 2280.0;

const BOARD: &str = perfy::ui::pages::now::BOARD_AND_COOLER;

const TILES: [&str; 6] = ["CPU", "GPU", "Memory", "Frames", "Storage", "Network"];

/// UIR-12: the six tiles sit in the first screen.
#[test]
fn the_summary_tiles_sit_in_the_first_screen() {
    for look in [DARK, LIGHT] {
        let h = source_harness(fixture_source(), look);
        let page = h.get_by_label("As of").rect().top();
        for title in TILES {
            let name = format!("Summary: {title}");
            let bottom = h.get_by_label(&name).rect().bottom();
            assert!(bottom - page < 800.0, "{title}");
        }
    }
}

/// The last value of `metric` on the first entity whose key passes `entity`, formatted as Now shows it.
fn shown_last(
    h: &egui_kittest::Harness<'static, perfy::ui::app::App>,
    metric: &str,
    entity: impl Fn(&str) -> bool,
) -> String {
    let app = h.state();
    let s = app
        .model
        .series_of(metric)
        .find(|s| entity(s.desc.key.entity.as_str()))
        .unwrap_or_else(|| panic!("{metric}"));
    let v = app.model.last_value(s.id).expect("a value");
    app.profile().quantity(s.desc.unit, metric, v)
}

/// UIR-12: the tile values are the fixture's values.
#[test]
fn the_summary_tiles_show_the_latest_values() {
    for look in [DARK, LIGHT] {
        let h = source_harness(fixture_source(), look);
        assert_eq!(
            value_of(&h, "Summary: CPU"),
            shown_last(&h, "cpu.busy", |e| e == "cpu/pkg0")
        );
        assert_eq!(
            value_of(&h, "Summary: CPU: Tctl"),
            format!("Tctl {}", shown_last(&h, "cpu.tctl", |_| true))
        );
        let gpu = h
            .state()
            .model
            .series
            .values()
            .find(|s| s.desc.key.source.as_str() == "adlx")
            .expect("adlx")
            .desc
            .key
            .entity
            .as_str()
            .to_owned();
        let load = h
            .state()
            .model
            .series_of("gpu.util")
            .find(|s| s.desc.key.source.as_str() == "adlx")
            .expect("adlx load")
            .id;
        let app = h.state();
        assert_eq!(
            value_of(&h, "Summary: GPU"),
            app.profile().quantity(
                perfy_model::units::Unit::Ratio,
                "gpu.util",
                app.model.last_value(load).expect("value")
            )
        );
        // UIR-22 (UIR-D12): the hotspot has no bar; its 15-minute maximum follows it.
        let hotspot = value_of(&h, "Summary: GPU: Hotspot");
        let start = format!(
            "Hotspot {} (max ",
            shown_last(&h, "gpu.temp.hotspot", |e| e == gpu)
        );
        assert!(
            hotspot.starts_with(&start) && hotspot.ends_with("\u{a0}°C)"),
            "{hotspot}"
        );
        let used = shown_last(&h, "mem.used", |_| true);
        // TILE-2: the unit is said once, "37.2 / 61.6 GiB".
        let (number, unit) = used.rsplit_once('\u{a0}').expect("a unit");
        let memory = value_of(&h, "Summary: Memory");
        assert!(
            memory.starts_with(&format!("{number} / "))
                && memory.ends_with(&format!("\u{a0}{unit}")),
            "{memory}"
        );
        assert_eq!(memory.matches(unit).count(), 1, "{memory}");
        assert_eq!(
            value_of(&h, "Summary: Frames"),
            shown_last(&h, "frame.fps", |_| true)
        );
        assert_eq!(value_of(&h, "Summary: Frames: State"), "Capped (vsync)");
        // The recorded trace has no active time (disk.busy): the main value is a dash, the totals remain.
        assert!(app.model.series_of("disk.busy").next().is_none());
        assert_eq!(value_of(&h, "Summary: Storage"), "–");
        let sum = |metric: &str| -> f64 {
            app.model
                .series_of(metric)
                .filter_map(|s| app.model.last_value(s.id))
                .sum()
        };
        let rate = |metric: &str| {
            app.profile()
                .quantity(perfy_model::units::Unit::BytePerSecond, metric, sum(metric))
        };
        assert_eq!(
            value_of(&h, "Summary: Storage: All drives"),
            format!(
                "All drives: read {}, write {}",
                rate("disk.read.bytes"),
                rate("disk.write.bytes")
            )
        );
        let rx: f64 = app
            .model
            .series_of("net.rx")
            .filter_map(|s| app.model.last_value(s.id))
            .sum();
        assert_eq!(
            value_of(&h, "Summary: Network"),
            app.profile()
                .quantity(perfy_model::units::Unit::BytePerSecond, "net.rx", rx)
        );
        // M5.315 (LUI-55): both directions on one line, each named, received first.
        let tx: f64 = app
            .model
            .series_of("net.tx")
            .filter_map(|s| app.model.last_value(s.id))
            .sum();
        assert_eq!(
            value_of(&h, "Summary: Network: Direction"),
            format!(
                "Received {} \u{b7} sent {}",
                app.profile()
                    .quantity(perfy_model::units::Unit::BytePerSecond, "net.rx", rx),
                app.profile()
                    .quantity(perfy_model::units::Unit::BytePerSecond, "net.tx", tx)
            )
        );
        assert!(!has_value(&h, "Summary: Network: Sent"));
    }
}

/// The entity key of the fixture's ADLX GPU and an inventory that lists it with 16 GiB of dedicated VRAM, after an
/// integrated GPU with 2 GiB.
fn gpu_inventory() -> (String, perfy_wire::ui::InventorySnapshot) {
    let probe = source_harness(fixture_source(), LIGHT);
    let entity = probe
        .state()
        .model
        .series
        .values()
        .find(|s| s.desc.key.source.as_str() == "adlx")
        .expect("adlx")
        .desc
        .key
        .entity
        .as_str()
        .to_owned();
    let pci = perfy::ui::pages::now::pci_id(&entity).expect("a PCI id");
    let item = |k: &str, v: &str| perfy_wire::ui::InventoryItem {
        key: perfy_wire::ui::InventoryKey::new(k).expect("key"),
        value: v.to_owned(),
    };
    let inventory = perfy_wire::ui::InventorySnapshot {
        taken_at: last_tick(&fixture_trace()),
        items: vec![
            item("gpu.0.device", "1002:164E"),
            item("gpu.0.dedicated_bytes", "2147483648"),
            item("gpu.1.device", &pci),
            item("gpu.1.dedicated_bytes", "17179869184"),
        ],
    };
    (entity, inventory)
}

/// UIR-12: VRAM used is shown against the dedicated VRAM of the inventory, joined on the PCI id.
#[test]
fn the_gpu_tile_shows_vram_against_the_inventory_size() {
    let (_, inventory) = gpu_inventory();
    let h = source_harness(fixture_source().with_inventory(inventory), LIGHT);
    let vram = value_of(&h, "Summary: GPU: VRAM");
    assert!(
        vram.starts_with("VRAM ") && vram.ends_with(" / 16.0\u{a0}GiB"),
        "{vram}"
    );
}

/// UIR-24: memory in use reads against the installed total (used plus available without `mem.total`) and VRAM in
/// use against the inventory's dedicated VRAM, each with its share, in both themes; without an inventory the VRAM
/// row has no total.
#[test]
fn ram_and_vram_read_as_used_of_total() {
    use perfy_model::units::Unit;
    let (entity, inventory) = gpu_inventory();
    for look in [DARK, LIGHT] {
        let h = source_harness(fixture_source().with_inventory(inventory.clone()), look);
        let p = profile(look);
        let model = &h.state().model;
        let last = |metric: &str, entity: &str| {
            model
                .series
                .values()
                .find(|s| s.metric() == metric && s.desc.key.entity.as_str() == entity)
                .and_then(|s| model.last_value(s.id).map(|v| (s.caption(), v)))
                .expect(metric)
        };
        let (used_name, used) = last("mem.used", "mem");
        let (_, available) = last("mem.available", "mem");
        let total = used + available;
        assert_eq!(
            value_of(&h, &format!("{used_name}: total")),
            p.quantity(Unit::Byte, "mem.used", total)
        );
        assert_eq!(
            value_of(&h, &format!("{used_name}: share")),
            format!("{}\u{a0}%", p.number(used / total * 100.0, 0))
        );
        let (vram_name, vram) = last("gpu.vram.used", &entity);
        assert_eq!(
            value_of(&h, &format!("{vram_name}: total")),
            p.quantity(Unit::Byte, "gpu.vram.used", 17_179_869_184.0)
        );
        assert_eq!(
            value_of(&h, &format!("{vram_name}: share")),
            format!("{}\u{a0}%", p.number(vram / 17_179_869_184.0 * 100.0, 0))
        );
    }
    let h = source_harness(fixture_source(), LIGHT);
    assert!(h.query_by_label_contains("VRAM used: total").is_none());
}

/// Without PresentMon frames the Frames tile says so (its reason: `ui_shell`
/// `the_frames_tile_says_why_nothing_is_captured`).
#[test]
fn the_frames_tile_says_when_no_game_is_captured() {
    let h = trace_harness(LIGHT);
    assert_eq!(value_of(&h, "Summary: Frames"), "No capture");
}

/// UIR-12: a click on a tile scrolls to its card.
#[test]
fn a_tile_click_scrolls_to_its_card() {
    let mut h = source_harness(fixture_source(), DARK);
    // Positions on the screen: the card's title moves to the top of the page area.
    let card = |h: &egui_kittest::Harness<'static, perfy::ui::app::App>| {
        top_of(h, "Network") + h.get_by_label("As of").rect().top()
    };
    let before = card(&h);
    assert!(
        before > SIZE[1],
        "the card starts below the window ({before})"
    );
    h.get_by_label("Show the Network card").click();
    h.run();
    let after = card(&h);
    // The end of the page can keep the card a little below the top.
    assert!(after < SIZE[1] / 3.0, "{before} -> {after}");
}

/// A trace source whose connection can be dropped: then reads fail and connecting again finds no pipe.
struct Droppable {
    inner: TraceSource,
    dropped: std::sync::Arc<std::sync::atomic::AtomicBool>,
}

impl Droppable {
    fn gone(&self) -> Option<perfy::ui::source::SourceError> {
        self.dropped
            .load(std::sync::atomic::Ordering::SeqCst)
            .then(|| {
                perfy::ui::source::SourceError::new(
                    perfy::ui::source::ErrorKind::NotRunning,
                    "the pipe does not exist",
                )
            })
    }
}

impl perfy::ui::source::DataSource for Droppable {
    fn describe(&self) -> String {
        self.inner.describe()
    }
    fn connect(&mut self) -> Result<perfy_wire::ui::HelloAck, perfy::ui::source::SourceError> {
        match self.gone() {
            Some(e) => Err(e),
            None => self.inner.connect(),
        }
    }
    fn disconnect(&mut self) {
        self.inner.disconnect();
    }
    fn status(&mut self) -> Result<StatusReply, perfy::ui::source::SourceError> {
        self.inner.status()
    }
    fn diagnostics(
        &mut self,
    ) -> Result<perfy_wire::ui::DiagnosticsReply, perfy::ui::source::SourceError> {
        self.inner.diagnostics()
    }
    fn catalog(
        &mut self,
        epoch: u64,
    ) -> Result<perfy_wire::ui::CatalogReply, perfy::ui::source::SourceError> {
        self.inner.catalog(epoch)
    }
    fn inventory(
        &mut self,
    ) -> Result<Option<perfy_wire::ui::InventorySnapshot>, perfy::ui::source::SourceError> {
        self.inner.inventory()
    }
    fn query_series(
        &mut self,
        query: &perfy_wire::ui::SeriesQuery,
    ) -> Result<perfy_wire::ui::SeriesData, perfy::ui::source::SourceError> {
        self.inner.query_series(query)
    }
    fn subscribe(
        &mut self,
        selection: perfy_wire::ui::SeriesSelection,
    ) -> Result<u64, perfy::ui::source::SourceError> {
        self.inner.subscribe(selection)
    }
    fn next_push(
        &mut self,
        timeout: std::time::Duration,
    ) -> Result<Option<(u64, perfy_wire::ui::Push)>, perfy::ui::source::SourceError> {
        match self.gone() {
            Some(e) => Err(e),
            None => self.inner.next_push(timeout),
        }
    }
    fn top_processes(
        &mut self,
    ) -> Result<Option<perfy::ui::source::TopProcesses>, perfy::ui::source::SourceError> {
        self.inner.top_processes()
    }
    fn advice(
        &mut self,
        at: Option<perfy_model::time::Timestamp>,
    ) -> Result<perfy_wire::advice::AdviceReply, perfy::ui::source::SourceError> {
        self.inner.advice(at)
    }
    fn compare(
        &mut self,
        request: &perfy_wire::advice::CompareRequest,
    ) -> Result<perfy_wire::advice::CompareReply, perfy::ui::source::SourceError> {
        self.inner.compare(request)
    }
}

/// A harness whose clock the test advances (the session and the window share it).
fn clocked(
    source: impl perfy::ui::source::DataSource + 'static,
    look: Look,
) -> (
    egui_kittest::Harness<'static, perfy::ui::app::App>,
    std::sync::Arc<perfy_model::time::ManualClock>,
) {
    let clock = std::sync::Arc::new(perfy_model::time::ManualClock::new(last_tick(
        &fixture_trace(),
    )));
    let app = perfy::ui::app::App::new(perfy::ui::app::AppConfig {
        feed: Box::new(perfy::ui::source::session::InlineFeed::with_clock(
            source,
            clock.clone(),
        )),
        clock: clock.clone(),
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
    (h, clock)
}

/// UIR-07 (BC-155, Now part): with no frame for 10 s, "As of" ages and a 1 Hz value is demoted with its age.
#[test]
fn now_ages_its_values_on_the_clock() {
    let used = "Memory: Used";
    for look in [DARK, LIGHT] {
        let (mut h, clock) = clocked(fixture_source(), look);
        let fresh = value_of(&h, used);
        assert!(!fresh.contains(" old"), "{fresh}");
        clock.advance_micros(10_000_000);
        h.run();
        let as_of = value_of(&h, "As of");
        assert!(as_of.ends_with(", 10\u{a0}s ago"), "{as_of}");
        assert_eq!(value_of(&h, used), format!("{fresh}, 10\u{a0}s old"));
        assert!(value_of(&h, &format!("{used} status")).starts_with("stale"));
    }
}

/// The named values of Now that are live readings: tiles, card rows, the limiter and session lines.
const LIVE_NAMES: [&str; 6] = [
    "Summary: CPU",
    "Summary: Memory",
    "Memory: Used",
    perfy::ui::app::NOW_LIMITER_LINE,
    perfy::ui::app::LIMITER_LINE,
    "Game Mode",
];

/// DEC-119 (replaces UIR-07's demoted last values): once the service is lost, every live value of Now reads as a
/// dash at once, not after it ages, and "As of" says there are no live values; the page keeps its layout.
#[test]
fn now_shows_dashes_from_the_moment_the_service_is_lost() {
    const DASH: &str = "\u{2013}";
    for look in [DARK, LIGHT] {
        let dropped = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let source = Droppable {
            inner: fixture_source(),
            dropped: dropped.clone(),
        };
        let (mut h, _clock) = clocked(source, look);
        assert!(value_of(&h, "As of").starts_with("As of "));
        for name in LIVE_NAMES {
            assert_ne!(value_of(&h, name), DASH, "{name} while connected");
        }
        // No time passes: the values must not wait to age before they go.
        dropped.store(true, std::sync::atomic::Ordering::SeqCst);
        h.run();
        let as_of = value_of(&h, "As of");
        assert!(
            as_of.starts_with("No live values; last sample at "),
            "{as_of}"
        );
        for name in LIVE_NAMES {
            assert_eq!(value_of(&h, name), DASH, "{name}");
        }
    }
}

/// UIR-08 (BC-156, Now part): Now's limiter line is the top bar's live label line, without a milestone id.
#[test]
fn now_shows_the_live_limiter_line() {
    for look in [DARK, LIGHT] {
        let h = source_harness(fixture_source(), look);
        let line = value_of(&h, perfy::ui::app::NOW_LIMITER_LINE);
        assert_eq!(line, value_of(&h, perfy::ui::app::LIMITER_LINE));
        assert!(!line.is_empty() && !line.contains("M6"), "{line}");
    }
}

#[test]
fn the_limiter_line_is_hidden_without_label_series() {
    let h = trace_harness(DARK);
    assert!(!has_value(&h, perfy::ui::app::NOW_LIMITER_LINE));
}

#[test]
fn an_old_label_reads_as_stale() {
    for look in [DARK, LIGHT] {
        let (mut h, clock) = clocked(fixture_source(), look);
        clock.advance_micros(6_000_000);
        h.run();
        assert_eq!(
            value_of(&h, perfy::ui::app::NOW_LIMITER_LINE),
            "label stale (6\u{a0}s)"
        );
    }
}

/// The statuses of a session without an agent (the collector reports it, and the agent sources say why).
fn no_agent_status() -> StatusReply {
    StatusReply {
        state: ServiceState::Running,
        config_error: false,
        no_agent_in_session: true,
        sources: vec![
            entry("pdh-cpu", SourceStatus::Ok),
            entry(
                "adlx",
                SourceStatus::Unavailable {
                    reason: ReasonCode::NoAgentInSession,
                    detail: String::new(),
                },
            ),
            entry(
                "kraken",
                SourceStatus::Unavailable {
                    reason: ReasonCode::NoAgentInSession,
                    detail: String::new(),
                },
            ),
        ],
    }
}

/// UIR-18 (UIF-26): the missing agent is said once, in a banner with the Start button; cards say what they need.
#[test]
fn a_missing_agent_is_said_once_with_the_start_button() {
    for look in [DARK, LIGHT] {
        let mut h = source_harness(trace_source().with_status(no_agent_status()), look);
        let mentions: Vec<String> = h
            .query_all_by_label_contains("")
            .filter_map(|n| n.value())
            .filter(|v| v.to_lowercase().contains("agent in this session"))
            .collect();
        assert_eq!(mentions, vec![perfy::ui::pages::now::NO_AGENT.to_owned()]);
        assert_eq!(
            value_of(&h, "GPU temperatures, power, clocks and fan"),
            NEEDS_AGENT
        );
        // The Start button of About's Agent card, with the same pending rule.
        h.get_by_label("Start Perfy agent").click();
        h.run();
        assert!(
            h.get_by_label("Start Perfy agent")
                .accesskit_node()
                .is_disabled()
        );
        assert!(value_of(&h, "Agent start result").starts_with("Started perfy-agent.exe"));
    }
}

/// Item 565 (BC-3513): in a session other than the console's, the banner of Now names the session whose agent
/// counts and has no Start button (an agent started there would not be counted). In both themes.
#[test]
fn a_missing_agent_is_said_without_a_start_button_in_another_session() {
    for look in [DARK, LIGHT] {
        let local = perfy::ui::local::FixedLocal::default()
            .in_session(perfy::ui::agent_session::AgentSession::Other);
        let mut h = harness(app_with_local(
            Box::new(perfy::ui::source::session::InlineFeed::new(
                trace_source().with_status(no_agent_status()),
            )),
            look,
            Box::new(local),
        ));
        h.run();
        assert_eq!(
            value_of(&h, "No agent"),
            perfy::ui::agent_session::AgentSession::Other.no_agent_banner()
        );
        assert!(h.query_by_label("Start Perfy agent").is_none());
    }
}

/// UIR-18: connected without a sample, Now says it waits, then that nothing came, with a way to Sensors.
#[test]
fn connected_without_samples_now_says_it_waits_then_that_nothing_came() {
    for look in [DARK, LIGHT] {
        let before_first = fixture_trace().frames[0]
            .tick
            .checked_add_micros(-1_000_000)
            .expect("in range");
        let (mut h, clock) = clocked(fixture_source().with_now(before_first), look);
        assert_eq!(
            value_of(&h, "Now status"),
            "Connected to the service. Waiting for the first sample (normally within 2 s)."
        );
        assert!(!has_value(&h, "As of"));
        clock.advance_micros(11_000_000);
        h.run();
        assert!(value_of(&h, "Now status").starts_with("No sample after 10 s"));
        h.get_by_label("Open About, Sources").click();
        h.run();
        assert!(has_value(&h, "Sources summary"));
    }
}

/// UIR-18: not connected and nothing received: Now shows no session, limiter or waiting line (the shell's banner
/// says why); LE-28: one line in the wording of every page, which it lacked (its title only).
#[test]
fn without_a_collector_now_shows_no_waiting_lines() {
    for look in [DARK, LIGHT] {
        let source = Droppable {
            inner: fixture_source(),
            dropped: std::sync::Arc::new(std::sync::atomic::AtomicBool::new(true)),
        };
        let (h, _clock) = clocked(source, look);
        for name in ["As of", perfy::ui::app::NOW_LIMITER_LINE, "Game Mode"] {
            assert!(!has_value(&h, name), "{name}");
        }
        let status = value_of(&h, "Now status");
        assert!(
            status == "Not connected: Now needs the service"
                || status == perfy::ui::app::CONNECTING,
            "{status}"
        );
    }
}

/// The unit symbols that follow a number on Now, durations in seconds and minutes included ("10 s ago", "15 min:",
/// BC-225).
const UNIT_SYMBOLS: [&str; 20] = [
    "%", "°C", "W", "V", "A", "J", "GHz", "MHz", "GiB", "MiB", "MB/s", "kbit/s", "Mbit/s",
    "Gbit/s", "bit/s", "ms", "µs", "rpm", "s", "min",
];

/// The byte offsets in `text` of the ordinary spaces between a digit and a unit symbol.
fn breaking_unit_spaces(text: &str) -> Vec<usize> {
    let mut found = Vec::new();
    for (i, _) in text.match_indices(' ') {
        let before = text[..i].chars().next_back();
        let after = &text[i + 1..];
        let unit = UNIT_SYMBOLS.iter().find(|u| {
            after.starts_with(*u)
                && after[u.len()..]
                    .chars()
                    .next()
                    .is_none_or(|c| !c.is_alphanumeric())
        });
        if before.is_some_and(|c| c.is_ascii_digit()) && unit.is_some() {
            found.push(i);
        }
    }
    found
}

/// The values of Now's nodes whose number and unit are joined by an ordinary space, as "name: value [offsets]".
fn breaking_values(
    h: &egui_kittest::Harness<'static, perfy::ui::app::App>,
) -> (usize, Vec<String>) {
    let mut checked = 0;
    let mut found = Vec::new();
    for node in h.query_all_by_role(egui::accesskit::Role::Unknown) {
        let label = node.accesskit_node().label().unwrap_or_default();
        let Some(value) = node.value() else { continue };
        checked += 1;
        let at = breaking_unit_spaces(&value);
        if !at.is_empty() {
            found.push(format!("{label}: {value:?} {at:?}"));
        }
    }
    (checked, found)
}

/// UIR-24 (BC-225): every value on Now joins its number and unit with a no-break space (U+00A0), so that no line
/// breaks between them; in both themes and number styles, the heat-strip cells (`widgets::heat_strip`), the
/// process rows' CPU shares ("12.5 %"), the tiles' "15 min:" statistics and a stale limiter line ("label stale
/// (5 s)") included.
#[test]
fn now_joins_every_number_and_unit_with_a_no_break_space() {
    assert_eq!(breaking_unit_spaces("45.3 % and 5.55 GHz"), [4, 15]);
    assert_eq!(
        breaking_unit_spaces("45.3\u{a0}%, 10 s ago, CCD 0 Ab"),
        [11]
    );
    assert!(breaking_unit_spaces("45.3\u{a0}%, 10\u{a0}s ago, CCD 0 Ab").is_empty());
    assert_eq!(breaking_unit_spaces("15 min: min 2 %"), [2, 13]);
    for look in [DARK, LIGHT] {
        let (mut h, clock) = clocked(fixture_source(), look);
        let (checked, found) = breaking_values(&h);
        assert!(found.is_empty(), "{found:#?}");
        assert!(checked > 100, "{checked} values");
        assert!(
            h.query_all_by_label_contains("Process ").count() > 0,
            "process rows"
        );
        // A stale label.
        clock.advance_micros(5_000_000);
        h.run();
        let (_, found) = breaking_values(&h);
        assert!(found.is_empty(), "{found:#?}");
    }
}

/// The minimum, maximum and mean of the valid samples of the series `metric` on `entity` in `trace` (the trace
/// spans less than the 15-minute ring, so the ring holds all of them).
fn trace_stats(trace: &perfy_replay::trace::Trace, metric: &str, entity: &str) -> (f64, f64, f64) {
    let id = trace
        .header
        .series
        .iter()
        .find(|s| s.desc.key.metric.as_str() == metric && s.desc.key.entity.as_str() == entity)
        .expect(metric)
        .id;
    let values: Vec<f64> = trace
        .frames
        .iter()
        .flat_map(|f| f.samples.iter())
        .filter(|(i, _)| *i == id)
        .filter_map(|(_, s)| s.value)
        .collect();
    let min = values.iter().copied().fold(f64::INFINITY, f64::min);
    let max = values.iter().copied().fold(f64::NEG_INFINITY, f64::max);
    (min, max, values.iter().sum::<f64>() / values.len() as f64)
}

/// UIR-26: the GPU and storage tables show the 15-minute minimum and maximum of each value, over the valid samples
/// only, in both themes; the Memory card has no such columns (UIR-D5: and no sparkline).
#[test]
fn gpu_and_storage_tables_show_the_15_minute_range() {
    use perfy_model::units::Unit;
    let trace = fixture_trace();
    for look in [DARK, LIGHT] {
        let mut h = source_harness(fixture_source(), look);
        // DEC-177 (2): the larger tiles take two rows here; the cards below them are read on a tall page.
        tall(&mut h);
        let p = profile(look);
        let model = &h.state().model;
        for (metric, unit) in [
            ("gpu.temp.hotspot", Unit::Celsius),
            ("disk.write.bytes", Unit::BytePerSecond),
        ] {
            let info = model
                .series
                .values()
                .filter(|s| s.metric() == metric)
                .find(|s| model.ring_stats(s.id).is_some_and(|r| r.max > r.min))
                .expect(metric);
            let (min, max, _) = trace_stats(&trace, metric, info.desc.key.entity.as_str());
            let caption = info.caption();
            assert_eq!(
                value_of(&h, &format!("{caption}: Min (15 min)")),
                p.quantity(unit, metric, min),
                "{caption}"
            );
            assert_eq!(
                value_of(&h, &format!("{caption}: Max (15 min)")),
                p.quantity(unit, metric, max),
                "{caption}"
            );
        }
        assert!(!has_value(&h, "Memory: Used: Max (15 min)"));
        // The tables stay inside their cards: the storage table inside the Disks card (so left of the Network card
        // when the two share a row), the GPU table inside the window. The cards' own nodes (DEC-177 (2): the tile
        // titled "Network" may stand left of the card).
        let disks = h
            .get_by_label(&perfy::ui::widgets::card_name("Disks"))
            .rect()
            .right();
        for node in h.query_all_by_label_contains(": Max (15 min)") {
            let label = node.accesskit_node().label().unwrap_or_default();
            let right = node.rect().right();
            assert!(right <= SIZE[0], "{label} ends at {right}");
            let storage = model.series.values().any(|s| {
                s.domain == perfy::ui::model::Domain::Disk && label.starts_with(&s.caption())
            });
            assert!(
                !storage || right <= disks,
                "{label} ends at {right}, the Disks card at {disks}"
            );
        }
    }
}

/// UIR-26: a value outside the tables gives its 15-minute minimum, maximum and mean on hover.
#[test]
fn a_value_gives_its_15_minute_range_on_hover() {
    use perfy_model::units::Unit;
    let trace = fixture_trace();
    let mut h = source_harness(fixture_source(), LIGHT);
    let p = profile(LIGHT);
    h.get_by_label("Memory: Used").scroll_to_me();
    h.run();
    h.get_by_label("Memory: Used").hover();
    h.run_steps(60);
    let (min, max, mean) = trace_stats(&trace, "mem.used", "mem");
    let q = |v: f64| p.quantity(Unit::Byte, "mem.used", v);
    // LD-03: the trace holds less than 15 minutes; the statistics say since when.
    let first = h.state().model.first_tick().expect("a frame");
    let text = format!(
        "Since {}: min {}, max {}, mean {}",
        p.time(first),
        q(min),
        q(max),
        q(mean)
    );
    // The statistics are the last line of the hover text, after the source (UIR-21).
    assert!(
        h.query_by_label_contains(&format!(
            "
{text}"
        ))
        .is_some(),
        "no hover text {text:?}"
    );
}

/// UIR-25: a tile's statistics read "15 min: min x, max y, mean z, last at HH:mm:ss" (over the 15-minute ring) in
/// an AccessKit node and in the tile's hover text; LD-03: the committed trace spans less than 15 minutes, so they
/// read "Since <its first second>: ...". In both themes.
#[test]
fn a_tile_gives_its_15_minute_statistics() {
    use perfy_model::units::Unit;
    let trace = trace();
    let (min, max, mean) = trace_stats(&trace, "cpu.busy", "cpu/pkg0");
    let id = trace
        .header
        .series
        .iter()
        .find(|s| s.desc.key.metric.as_str() == "cpu.busy")
        .expect("cpu.busy")
        .id;
    let last = trace
        .frames
        .iter()
        .filter(|f| f.samples.iter().any(|(i, s)| *i == id && s.value.is_some()))
        .map(|f| f.tick)
        .max()
        .expect("a sample");
    for look in [DARK, LIGHT] {
        let mut h = trace_harness(look);
        let p = profile(look);
        let q = |v: f64| p.quantity(Unit::Ratio, "cpu.busy", v);
        let first = trace.frames.iter().map(|f| f.tick).min().expect("a frame");
        let text = format!(
            "Since {}: min {}, max {}, mean {}, last at {}",
            p.time(first),
            q(min),
            q(max),
            q(mean),
            p.time(last)
        );
        assert_eq!(value_of(&h, "Summary: CPU: 15 min"), text);
        h.get_by_label("Show the CPU card").hover();
        h.run_steps(60);
        let hover = format!("Show the CPU card\n{text}");
        assert!(
            h.query_by_label(&hover).is_some(),
            "no hover text {hover:?}"
        );
    }
}

/// A trace of `seconds` seconds of the package's load, every second, ending where the committed trace ends.
fn package_load_for(seconds: u32) -> perfy_replay::trace::Trace {
    use perfy_replay::scenario::{ScenarioBuilder, Signal};
    let end = trace().frames.last().expect("frames").tick;
    let start = perfy_model::time::Timestamp::from_micros(
        (end.micros() / 1_000_000 - i64::from(seconds)) * 1_000_000,
    );
    let group = perfy_model::frame::GroupId(7);
    let mut b = ScenarioBuilder::new("ui_now_span", "test case", start, seconds).expect("scenario");
    b.group(group, 1_000_000).expect("group");
    b.series(
        group,
        perfy_model::metrics::desc(
            "cpu.busy",
            perfy_model::identity::EntityKey::parse("cpu/pkg0").expect("key"),
            "pdh-cpu",
        )
        .expect("catalogued"),
        Signal::constant(0.25),
    )
    .expect("series");
    b.build().expect("trace")
}

/// LD-03 (BC-2301): Now's 15-minute statistics say the span the window holds. A window that holds 10 minutes (the
/// service replayed about 10 on the audited machine) reads "Since <its first second>" in the tile's statistics; one
/// that holds 16 minutes reads "15 min". Before, both read "15 min". In both themes.
#[test]
fn the_statistics_say_the_span_the_window_holds_in_both_themes() {
    for look in [DARK, LIGHT] {
        let p = profile(look);
        let trace = package_load_for(600);
        let first = trace.frames.iter().map(|f| f.tick).min().expect("a frame");
        let h = source_harness(TraceSource::new(trace), look);
        let stats = value_of(&h, "Summary: CPU: 15 min");
        assert!(
            stats.starts_with(&format!("Since {}: min ", p.time(first))),
            "{stats}"
        );
        let h = source_harness(TraceSource::new(package_load_for(960)), look);
        let stats = value_of(&h, "Summary: CPU: 15 min");
        assert!(stats.starts_with("15\u{a0}min: min "), "{stats}");
    }
}

/// UIR-25 (UIR-D4): only a tile with a limit has threshold colours, at 80 % and 95 % of it; a chart's window
/// is the last 5 minutes up to the latest tick (TILE-SPAN), and it keeps no older sample.
#[test]
fn only_the_memory_tile_has_threshold_colours() {
    let h = trace_harness(LIGHT);
    let app = h.state();
    let tiles = perfy::ui::pages::now::tiles(&app.model, app.profile());
    let end = app.model.latest_tick.expect("a tick").micros();
    for (domain, tile) in &tiles {
        // The Frames tile has no sparkline without a capture.
        let window = Some((end - perfy::ui::widgets::tile::CHART_SPAN_US, end));
        assert!(
            tile.sparkline.is_empty() || tile.window == window,
            "{}",
            tile.title
        );
        assert!(
            tile.sparkline
                .iter()
                .all(|(at, _)| *at >= end - perfy::ui::widgets::tile::CHART_SPAN_US),
            "{}: nothing older than the span",
            tile.title
        );
        if *domain == perfy::ui::model::Domain::Memory {
            let total = app
                .model
                .series
                .values()
                .filter(|s| matches!(s.metric(), "mem.used" | "mem.available"))
                .filter_map(|s| app.model.last_value(s.id))
                .sum::<f64>();
            let t = tile.thresholds.expect("memory thresholds");
            assert!((t.warn - 0.8 * total).abs() < 1.0 && (t.error - 0.95 * total).abs() < 1.0);
        } else {
            assert_eq!(tile.thresholds, None, "{}", tile.title);
        }
    }
}

/// The fixture trace with every sample of the series `(metric, source)` changed by `f`.
fn with_samples(
    metric: &str,
    source: &str,
    f: impl Fn(perfy_model::time::Timestamp, Option<f64>) -> Option<f64>,
) -> perfy_replay::trace::Trace {
    let mut trace = fixture_trace();
    let id = trace
        .header
        .series
        .iter()
        .find(|s| s.desc.key.metric.as_str() == metric && s.desc.key.source.as_str() == source)
        .expect(metric)
        .id;
    for frame in &mut trace.frames {
        let tick = frame.tick;
        for (i, s) in &mut frame.samples {
            if *i == id {
                s.value = f(tick, s.value);
            }
        }
    }
    trace
}

/// UIR-21: with both Tctl sources, one Tctl row from the preferred source (the SDK) whose hover text names the
/// shown source and gives the other's value; the same for VRAM in use (ADLX before PDH), in both themes.
#[test]
fn one_row_per_quantity_lists_the_other_source_on_hover() {
    use perfy_model::units::Unit;
    for look in [DARK, LIGHT] {
        let mut h = source_harness(fixture_source(), look);
        let p = profile(look);
        let model = &h.state().model;
        let pawnio = model
            .series
            .values()
            .find(|s| s.metric() == "cpu.tctl" && s.desc.key.source.as_str() == "pawnio")
            .and_then(|s| model.last_value(s.id))
            .expect("PawnIO Tctl");
        assert_eq!(h.query_all_by_label("CPU package 0: Tctl").count(), 1);
        assert!(h.query_by_label_contains("Tctl (").is_none());
        h.get_by_label("CPU package 0: Tctl").hover();
        h.run_steps(60);
        let other = format!(
            "Board sensors (PawnIO): {}",
            p.quantity(Unit::Celsius, "cpu.tctl", pawnio)
        );
        // A tooltip is a label: AccessKit keeps its text as the node's value.
        let hover = h
            .query_all_by_label_contains(&other)
            .find_map(|n| n.value())
            .unwrap_or_else(|| panic!("no hover text with {other:?}"));
        assert!(hover.starts_with("Shown: Ryzen Master SDK\n"), "{hover:?}");
        // LC-16: why a CCD can read above Tctl.
        assert!(
            hover.ends_with(perfy::ui::pages::now::TCTL_NOTE),
            "{hover:?}"
        );
    }
}

/// The values of the disagreement lines of Components, in the open rows' What Perfy reads (DEC-212; "Source
/// comparison: <quantity>").
fn disagreements(
    h: &mut egui_kittest::Harness<'static, perfy::ui::app::App>,
) -> Vec<(String, String)> {
    open_components(h);
    h.query_all_by_label_contains("Source comparison: ")
        .filter_map(|n| Some((n.accesskit_node().label()?, n.value()?)))
        .collect()
}

/// DEC-127 (R26-F, Y-11, LA-04): a lasting gap between two sources of one quantity is reported on Components, under
/// the component it belongs to, with both sources and both values, never on Now: the fixture's VRAM sources (ADLX 10.8 GiB against PDH 1.3 GiB)
/// differ; its Tctl sources (less than 3 °C apart) do not, but PawnIO's 5 °C higher do. In both themes.
#[test]
fn a_lasting_gap_is_reported_on_sensors_and_never_on_now() {
    for look in [DARK, LIGHT] {
        let h = source_harness(fixture_source(), look);
        assert!(
            h.query_all_by_label_contains(": sources").next().is_none(),
            "no mark on Now"
        );
        assert!(h.query_by_label_contains("sources differ").is_none());
        let mut h = source_harness(fixture_source(), look);
        let found = disagreements(&mut h);
        assert_eq!(found.len(), 1, "{found:?}");
        let (name, text) = &found[0];
        assert!(name.contains("VRAM"), "{name}");
        assert!(
            text.contains("ADLX") || text.contains("Radeon"),
            "both sources are named: {text}"
        );
        assert!(text.contains("means of the last 60\u{a0}s"), "{text}");
        let shifted = with_samples("cpu.tctl", "pawnio", |_, v| v.map(|v| v + 5.0));
        let mut h = source_harness(TraceSource::new(shifted), look);
        let found = disagreements(&mut h);
        assert!(
            found
                .iter()
                .any(|(n, _)| n == "Source comparison: CPU package 0: Tctl"),
            "{found:?}"
        );
    }
}

/// DEC-127: a gap in the last 20 s only is not a disagreement. In both themes.
#[test]
fn a_short_gap_is_not_reported() {
    let end = last_tick(&fixture_trace());
    let cut = end.checked_add_micros(-20_000_000).expect("in range");
    let short = with_samples("cpu.tctl", "pawnio", |t, v| {
        v.map(|v| if t > cut { v + 5.0 } else { v })
    });
    for look in [DARK, LIGHT] {
        let mut h = source_harness(TraceSource::new(short.clone()), look);
        let found = disagreements(&mut h);
        assert!(found.iter().all(|(n, _)| !n.contains("Tctl")), "{found:?}");
    }
}

/// The fixture trace with every sample of `(metric, source)` on the entity of the fixture's ADLX GPU set to
/// `value`.
fn with_adlx_gpu_value(
    mut trace: perfy_replay::trace::Trace,
    (metric, source): (&str, &str),
    value: f64,
) -> perfy_replay::trace::Trace {
    let (entity, _) = gpu_inventory();
    let id = trace
        .header
        .series
        .iter()
        .find(|s| {
            s.desc.key.metric.as_str() == metric
                && s.desc.key.source.as_str() == source
                && s.desc.key.entity.as_str() == entity
        })
        .expect(metric)
        .id;
    for frame in &mut trace.frames {
        for (i, s) in &mut frame.samples {
            if *i == id && s.value.is_some() {
                s.value = Some(value);
            }
        }
    }
    trace
}

/// BC-300: the integrated GPU's VRAM in use as 0.1.143 read it (ADLX 3 MiB, PDH 3 526 656 B, both
/// shown as "3 MiB") is not a disagreement on Components, in both themes; 64 MiB is above ADLX's whole MiB.
#[test]
fn vram_sources_within_their_tolerance_are_not_reported() {
    let trace = with_adlx_gpu_value(fixture_trace(), ("gpu.vram.used", "adlx"), 3_145_728.0);
    let trace = with_adlx_gpu_value(trace, ("gpu.vram.dedicated", "pdh"), 3_526_656.0);
    for look in [DARK, LIGHT] {
        let mut h = source_harness(TraceSource::new(trace.clone()), look);
        assert!(h.query_all_by_label_contains("VRAM used").count() > 0);
        let found = disagreements(&mut h);
        assert!(found.iter().all(|(n, _)| !n.contains("VRAM")), "{found:?}");
    }
}

/// UIR-21: the first fresh source of the preference order is shown: when the SDK's Tctl stops for the last 20 s,
/// PawnIO's value is shown and its hover text says so.
#[test]
fn a_stale_preferred_source_gives_way_to_the_next_fresh_one() {
    use perfy_model::units::Unit;
    let end = last_tick(&fixture_trace());
    let cut = end.checked_add_micros(-20_000_000).expect("in range");
    let trace = with_samples("cpu.tctl", "rmsdk", |t, v| if t > cut { None } else { v });
    let mut h = source_harness(TraceSource::new(trace), LIGHT);
    let p = profile(LIGHT);
    let model = &h.state().model;
    let pawnio = model
        .series
        .values()
        .find(|s| s.metric() == "cpu.tctl" && s.desc.key.source.as_str() == "pawnio")
        .and_then(|s| model.last_value(s.id))
        .expect("PawnIO Tctl");
    let shown = value_of(&h, "CPU package 0: Tctl");
    assert!(
        shown.starts_with(&format!(
            "{} of ",
            p.quantity(Unit::Celsius, "cpu.tctl", pawnio)
        )),
        "{shown}"
    );
    h.get_by_label("CPU package 0: Tctl").hover();
    h.run_steps(60);
    assert!(
        h.query_by_label_contains("Shown: Board sensors (PawnIO)\nRyzen Master SDK: ")
            .is_some(),
        "no hover text naming PawnIO"
    );
}

/// UIR-21: a drive without activity over the 15 minutes (the trace's WD80EAAZ, read and write at 0) waits behind
/// "1 idle drive hidden"; the active drive and the adapter stay, in both themes.
#[test]
fn idle_drives_wait_behind_a_header() {
    for look in [DARK, LIGHT] {
        let mut h = trace_harness(look);
        assert!(h.query_by_label("1 idle drive hidden").is_some());
        assert!(h.query_by_label_contains("idle adapter").is_none());
        assert!(!has_value(&h, "WDC WD80EAZZ-00BKLB0: Read"));
        assert!(has_value(&h, "WD_BLACK SN850X 4000GB: Write"));
        assert!(has_value(&h, "Network adapter 1: Received"));
        open_idle(&mut h);
        assert!(has_value(&h, "WDC WD80EAZZ-00BKLB0: Read"));
    }
}

/// Bug class BC-560 (R27-F01, DEC-125, item 433): a value flagged IMPLAUSIBLE is shown as "implausible reading" and
/// weak with the plausible range in its state, never as a normal reading, with the value as read (or "no value as
/// read" for a flagged sample without one) in its hover text; its figure stays out of the 15-minute statistics. In
/// both themes.
#[test]
fn an_implausible_value_is_tagged_and_kept_out_of_the_statistics() {
    use perfy::ui::tone::Tone;
    use perfy_model::frame::SampleFlags;
    use perfy_replay::scenario::Signal;
    for look in [DARK, LIGHT] {
        for (value, shown) in [(Some(250.0), "250"), (None, "no value as read")] {
            let source = dimm_source(Signal::constant(41.0), SourceStatus::Ok, |trace| {
                let last = trace.frames.last_mut().expect("a frame");
                for (_, sample) in &mut last.samples {
                    if sample.value == Some(41.0) {
                        sample.value = value;
                        sample.flags = SampleFlags::IMPLAUSIBLE;
                    }
                }
            });
            let h = source_harness(source, look);
            let state = dimm_state(&h);
            let row = state.trim_end_matches(" status");
            let text = value_of(&h, row);
            assert_eq!(text, perfy::ui::model::IMPLAUSIBLE_READING);
            assert!(value_of(&h, &state).contains("implausible"), "{state}");
            assert_eq!(
                text_colour(&h, &state),
                Tone::Weak.colour_in(&visuals(&h)),
                "{state}"
            );
            let app = h.state();
            let id = app
                .model
                .series
                .values()
                .find(|s| s.metric() == "mem.dimm.temp")
                .expect("series")
                .id;
            let stats = app.model.ring_stats(id).expect("earlier samples");
            assert_eq!(stats.max, 41.0, "the flagged value is not in the maximum");
            let info = app.model.series.get(&id).expect("info");
            let hover = perfy::ui::pages::now::implausible_hover(&app.model, &profile(look), info)
                .expect("a hover line");
            assert!(hover.starts_with("Implausible reading: "), "{hover}");
            assert!(hover.contains(shown), "{hover}");
            assert!(hover.contains("outside the plausible range"), "{hover}");
        }
    }
}

/// An NVIDIA GPU whose latest load sample is `load` flagged IMPLAUSIBLE (synthetic: the service clamps overlapping
/// process sums, so a value above 100 % comes from a driver or a counter that misreads), after earlier valid
/// samples at 0.42 and a VRAM reading.
fn gpu_with_an_implausible_load(load: Option<f64>) -> TraceSource {
    use perfy_model::frame::SampleFlags;
    use perfy_model::identity::EntityKey;
    use perfy_replay::scenario::Signal;
    let key = EntityKey::gpu(r"PCI\VEN_10DE&DEV_2684&SUBSYS_00000000&REV_A1\0&0&0&00000003")
        .expect("gpu key");
    let series = vec![
        ("gpu.util", key.clone(), "nvml", Signal::constant(0.42)),
        ("gpu.vram.used", key, "nvml", Signal::constant(8.0e9)),
    ];
    let mut trace = scenario_trace(1, series);
    let last = trace.frames.last_mut().expect("a frame");
    for (_, sample) in &mut last.samples {
        if sample.value == Some(0.42) {
            sample.value = load;
            sample.flags = SampleFlags::IMPLAUSIBLE;
        }
    }
    TraceSource::new(trace).with_status(StatusReply {
        state: ServiceState::Running,
        config_error: false,
        no_agent_in_session: false,
        sources: vec![entry("nvml", SourceStatus::Ok)],
    })
}

/// Item 433: an implausible GPU load reads the same in the Now tile, the GPU panel and its 15-minute range: the tile
/// "implausible reading" (it was "GPU -" with no reason), the panel's value cell the same words and wide enough for
/// them (it was "163.9 %, implausible", cut off), the range as dashes instead of the valid samples before it (it read
/// "0.0 % - 100.0 %" beside the value), the value as read in the hover text of each. A sample without a value says
/// the same. In both themes.
#[test]
fn an_implausible_gpu_load_says_the_same_in_the_tile_the_panel_and_the_range() {
    use perfy::ui::model::IMPLAUSIBLE_READING;
    let id = "GPU 10DE:2684";
    for look in [DARK, LIGHT] {
        let p = profile(look);
        for load in [Some(1.639), None] {
            let h = source_harness(gpu_with_an_implausible_load(load), look);
            assert_eq!(value_of(&h, "Summary: GPU"), IMPLAUSIBLE_READING);
            assert_eq!(value_of(&h, &format!("{id}: Load")), IMPLAUSIBLE_READING);
            // The range does not hold the valid samples as if the value were among them.
            for column in ["Min (15 min)", "Max (15 min)"] {
                assert_eq!(
                    value_of(&h, &format!("{id}: Load: {column}")),
                    "\u{2013}",
                    "{column}"
                );
            }
            let app = h.state();
            let info = app
                .model
                .series
                .values()
                .find(|s| s.metric() == "gpu.util")
                .expect("series");
            // Earlier valid samples exist: the range would not have been empty.
            assert_eq!(
                app.model.ring_stats(info.id).expect("valid samples").max,
                0.42
            );
            let hover = perfy::ui::pages::now::implausible_hover(&app.model, &p, info)
                .expect("a hover line");
            let read = load.map_or("no value as read".to_owned(), |v| {
                format!(
                    "{} as read",
                    p.quantity(perfy_model::units::Unit::Ratio, "gpu.util", v)
                )
            });
            assert_eq!(
                hover,
                format!("Implausible reading: {read}, outside the plausible range -5 % to 105 %")
            );
        }
    }
}

/// Item 433: the value cell of an implausible reading is never cut off: the cell is as wide as its words, whatever
/// the layout; the same cell holds a normal value of the GPU table without a change of width for it.
#[test]
fn the_value_cell_of_an_implausible_reading_is_wide_enough_for_its_words() {
    let id = "GPU 10DE:2684";
    for look in [DARK, LIGHT] {
        let h = source_harness(gpu_with_an_implausible_load(Some(1.639)), look);
        let cell = h.get_by_label(&format!("{id}: Load")).rect();
        let words = perfy::ui::model::IMPLAUSIBLE_READING;
        let font = egui::TextStyle::Body.resolve(&h.ctx.global_style());
        let needed = h.ctx.fonts_mut(|f| {
            f.layout_no_wrap(words.to_owned(), font, egui::Color32::WHITE)
                .size()
                .x
        });
        assert!(
            cell.width() + 0.5 >= needed,
            "the cell is {} points, its words {needed}",
            cell.width()
        );
    }
}

/// An NVIDIA GPU as the agent's NVML source delivers it (synthetic data through the real UI paths): load, die
/// temperature, power, clock, VRAM, fan, the performance state P2, the clock-event reasons "software power cap" and
/// "hardware thermal limit", and the PCIe link.
fn nvidia_gpu() -> TraceSource {
    use perfy_model::identity::EntityKey;
    use perfy_replay::scenario::Signal;
    let key = EntityKey::gpu(r"PCI\VEN_10DE&DEV_2684&SUBSYS_00000000&REV_A1\0&0&0&00000003")
        .expect("gpu key");
    let series = [
        ("gpu.util", 0.42),
        ("gpu.temp", 61.0),
        ("gpu.power.board", 212.0),
        ("gpu.clock", 2.52e9),
        ("gpu.vram.used", 8.0e9),
        ("gpu.fan.duty", 0.45),
        ("gpu.pstate", 2.0),
        ("gpu.clock.reasons", f64::from(0x44)),
        ("gpu.pcie.tx", 1.2e8),
        ("gpu.pcie.rx", 3.4e8),
        ("gpu.pcie.gen", 4.0),
        ("gpu.pcie.width", 16.0),
    ]
    .into_iter()
    .map(|(metric, v)| (metric, key.clone(), "nvml", Signal::constant(v)))
    // Windows' own readings of the same GPU: the vendor's are the ones shown (UIR-21).
    .chain([
        ("gpu.temp", key.clone(), "d3dkmt", Signal::constant(61.5)),
        ("gpu.util", key.clone(), "pdh", Signal::constant(0.40)),
    ])
    .collect();
    scenario_source(series)
}

/// NVML-UI (CP.1): an NVIDIA GPU shows on Now like an AMD one, with the die temperature named as such, the
/// performance state as "P2" and the clock-event reasons in words; the PCIe link is under the collapsed details; in
/// both themes.
#[test]
fn an_nvidia_gpu_shows_its_die_temperature_state_and_clock_reasons_in_both_themes() {
    use perfy_model::units::Unit;
    for look in [DARK, LIGHT] {
        let mut h = source_harness(nvidia_gpu(), look);
        let p = profile(look);
        let id = "GPU 10DE:2684";
        assert_eq!(
            value_of(&h, &format!("{id}: Die temperature")),
            p.quantity(Unit::Celsius, "gpu.temp", 61.0)
        );
        assert!(!has_value(&h, &format!("{id}: Edge temperature")));
        // One temperature row, the vendor's: the D3DKMT reading is in its hover text.
        assert!(!has_value(&h, &format!("{id}: Temperature")));
        // The GPU tile of the summary shows the NVIDIA GPU's load.
        assert_eq!(
            value_of(&h, "Summary: GPU"),
            p.quantity(Unit::Ratio, "gpu.util", 0.42)
        );
        assert_eq!(value_of(&h, &format!("{id}: Performance state")), "P2");
        assert_eq!(
            value_of(&h, &format!("{id}: Clock limit reasons")),
            "software power cap, hardware thermal limit"
        );
        assert_eq!(
            value_of(&h, &format!("{id}: Board power")),
            p.quantity(Unit::Watt, "gpu.power.board", 212.0)
        );
        // The rows keep the fixed order: temperature, power, clock, VRAM, fan, then the state and the reasons.
        let top = |name: &str| h.get_by_label(&format!("{id}: {name}")).rect().top();
        let order = [
            "Die temperature",
            "Board power",
            "Clock",
            "VRAM used",
            "Fan duty",
            "Performance state",
            "Clock limit reasons",
        ];
        let tops: Vec<f32> = order.iter().map(|m| top(m)).collect();
        assert!(tops.windows(2).all(|w| w[0] < w[1]), "{order:?}: {tops:?}");
        // No range for a state (a code has no minimum or maximum).
        assert_eq!(
            value_of(&h, &format!("{id}: Performance state: Min (15 min)")),
            "\u{2013}"
        );
        assert!(!has_value(&h, &format!("{id}: PCIe lanes")));
        open_all(&mut h, "Engine loads and shared memory");
        assert_eq!(value_of(&h, &format!("{id}: PCIe lanes")), "16");
        assert_eq!(value_of(&h, &format!("{id}: PCIe generation")), "4");
        assert!(has_value(&h, &format!("{id}: PCIe sent")));
    }
}

/// NVML-UI: an NVIDIA GPU is an agent source: without an agent in the session its rows are an expected absence, as
/// the AMD ones are.
#[test]
fn the_nvml_source_needs_the_agent_like_the_other_gpu_sources() {
    use perfy_wire::ui::{ServiceState, SourceEntry, StatusReply};
    let status = StatusReply {
        state: ServiceState::Running,
        config_error: false,
        no_agent_in_session: true,
        sources: vec![SourceEntry {
            source: perfy_model::identity::SourceName::new("nvml").expect("name"),
            status: perfy_model::status::SourceStatus::Unavailable {
                reason: perfy_model::status::ReasonCode::NoAgentInSession,
                detail: String::new(),
            },
        }],
    };
    assert!(perfy::ui::pages::now::AGENT_SOURCES.contains(&"nvml"));
    let h = source_harness(nvidia_gpu().with_status(status), DARK);
    assert!(perfy::ui::tone::expected_absence(&h.state().model, "nvml"));
    assert_eq!(
        perfy::ui::pages::now::absence_reason(&h.state().model, "nvml"),
        perfy::ui::pages::now::NEEDS_AGENT
    );
}

/// NVML-UI fault test (AGENTS.md section 15): an NVIDIA GPU whose values are garbage (NaN, infinities, negative and
/// huge numbers, a performance state and a mask out of range) is drawn without a panic, row by row, in both themes.
#[test]
fn an_nvidia_gpu_with_garbage_values_is_drawn_in_both_themes() {
    use perfy_model::identity::EntityKey;
    use perfy_replay::scenario::Signal;
    let key = EntityKey::gpu(r"PCI\VEN_10DE&DEV_2684&SUBSYS_00000000&REV_A1\0&0&0&00000003")
        .expect("gpu key");
    let garbage = [
        f64::NAN,
        f64::INFINITY,
        f64::NEG_INFINITY,
        -1e300,
        1e300,
        -40.0,
        9_007_199_254_740_992.0,
    ];
    for look in [DARK, LIGHT] {
        for value in garbage {
            let series = [
                "gpu.util",
                "gpu.temp",
                "gpu.power.board",
                "gpu.clock",
                "gpu.vram.used",
                "gpu.fan.duty",
                "gpu.pstate",
                "gpu.clock.reasons",
                "gpu.pcie.tx",
                "gpu.pcie.gen",
            ]
            .into_iter()
            .map(|metric| (metric, key.clone(), "nvml", Signal::constant(1.0)))
            .collect();
            // The scenario builder takes finite signals only: the garbage is put into the frames.
            let mut trace = scenario_trace(1, series);
            for frame in &mut trace.frames {
                for (_, sample) in &mut frame.samples {
                    sample.value = Some(value);
                }
            }
            let mut h = source_harness(TraceSource::new(trace), look);
            open_all(&mut h, "Engine loads and shared memory");
            // Whatever the value, the rows are there (a dash or the value tagged), and the page still answers.
            assert!(
                h.query_by_label("GPU 10DE:2684: Die temperature").is_some(),
                "{value}"
            );
            assert!(
                h.query_by_label("GPU 10DE:2684: Clock limit reasons")
                    .is_some()
            );
        }
    }
}

/// `trace` with every sample of its frames mapped through `f` (the value of each series at each second).
fn with_values(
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

/// The shape of Now (every card, with the scheduler table opened) over `trace`, 1 400 points wide.
fn now_shape(trace: perfy_replay::trace::Trace, look: Look) -> Vec<common::shape::Shape> {
    let mut h = source_harness(TraceSource::new(trace), look);
    h.set_size(egui::vec2(1400.0, 2400.0));
    h.run();
    h.get_by_label("Scheduler and counters").click();
    h.run();
    // "N other processes" is a sentence under the process table, not a table.
    common::shape::snapshot_from(&h, "CPU")
        .into_iter()
        .filter(|s| s.label != "Other processes")
        .collect()
}

/// BC-600 (CPU-CORE-WIDTH): the tables of Now keep their rectangles and column positions when the live values
/// change from one second to the next, here from every value in tenths to every value a third higher (more digits
/// in most cells).
#[test]
fn the_tables_of_now_keep_their_shape_as_values_change() {
    for look in [DARK, LIGHT] {
        let low = now_shape(with_values(fixture_trace(), |v| v / 10.0), look);
        let high = now_shape(with_values(fixture_trace(), |v| v * 1.3), look);
        assert!(low.len() > 150, "{} nodes", low.len());
        assert_eq!(
            common::shape::differences(&low, &high),
            Vec::<String>::new()
        );
    }
}

/// The whole of Now (the summary tiles included), from the top of the page, `width` points wide.
fn now_page_shape(
    trace: perfy_replay::trace::Trace,
    look: Look,
    width: f32,
) -> Vec<common::shape::Shape> {
    let mut h = source_harness(TraceSource::new(trace), look);
    h.set_size(egui::vec2(width, 2400.0));
    h.run();
    let all = common::shape::snapshot_all(&h);
    // From the first tile down: the heading and the limiter line above show live words, which are not tables.
    let strip = all
        .iter()
        .filter(|s| s.label.starts_with("Summary: "))
        .map(|s| s.rect.top())
        .fold(f32::INFINITY, f32::min);
    all.into_iter()
        .filter(|s| s.rect.top() >= strip - 12.0)
        .collect()
}

/// BC-766 (CPU-CORE-WIDTH, the tiles): the summary tiles keep their rectangles, and with them the whole page, when
/// the live values change from one second to the next. A tile's secondary texts ("CCD 0 41.0 %, CCD 1 34.0 %")
/// wrapped to a second line when a value gained a digit, and the tile, its row and every card below moved.
#[test]
fn the_summary_tiles_keep_their_shape_as_values_change() {
    for look in [DARK, LIGHT] {
        for width in [1400.0, 1000.0, 700.0] {
            let low = now_page_shape(with_values(fixture_trace(), |v| v / 10.0), look, width);
            let high = now_page_shape(with_values(fixture_trace(), |v| v * 1.3), look, width);
            assert!(
                low.iter().any(|s| s.label.starts_with("Summary: ")),
                "tiles in the snapshot"
            );
            // A headline takes another font step when its text gets longer (TILE-2): its text rectangle then
            // changes, while its tile, its row and the cards below stay where they are.
            let moved: Vec<String> = common::shape::differences(&low, &high)
                .into_iter()
                .filter(|d| !is_headline_difference(d))
                .collect();
            assert_eq!(moved, Vec::<String>::new(), "{width} points");
        }
    }
}

/// Whether a line of `common::shape::differences` is about the headline of a summary tile (`"Summary: Memory"`, as
/// opposed to `"Summary: Memory: Installed"`).
fn is_headline_difference(difference: &str) -> bool {
    difference
        .strip_prefix("\"Summary: ")
        .and_then(|rest| rest.split_once('"'))
        .is_some_and(|(label, _)| !label.contains(':'))
}

/// `trace` with every sample of the series of `metric` set to `value`.
fn with_series_value(
    mut trace: perfy_replay::trace::Trace,
    metric: &str,
    value: f64,
) -> perfy_replay::trace::Trace {
    let ids: Vec<_> = trace
        .header
        .series
        .iter()
        .filter(|s| s.desc.key.metric.as_str() == metric)
        .map(|s| s.id)
        .collect();
    for frame in &mut trace.frames {
        for (id, sample) in &mut frame.samples {
            if ids.contains(id) {
                sample.value = Some(value);
            }
        }
    }
    trace
}

/// BC-766: the sentences of Now that change with the data, "n other processes" under the process table and the
/// frame state ("Capped (vsync)", "Limited"), keep their cell: the card does not widen or narrow with them.
#[test]
fn the_sentences_of_now_keep_their_footprint() {
    use perfy_analyze::label::{LabelReason, State};
    for look in [DARK, LIGHT] {
        // Capped (vsync) with few processes; Idle with many (the table shows 8; the others are the difference).
        let capped = with_series_value(fixture_trace(), "proc.count", 20.0);
        let idle = with_series_value(
            with_series_value(
                with_series_value(
                    fixture_trace(),
                    "label.state",
                    f64::from(State::Idle.code()),
                ),
                "label.reason",
                f64::from(LabelReason::DominantMax.code()),
            ),
            "proc.count",
            412.0,
        );
        let state = |trace| {
            let h = source_harness(TraceSource::new(trace), look);
            value_of(&h, "Frame state")
        };
        for (trace, others) in [(&capped, "other processes"), (&idle, "other processes")] {
            let h = source_harness(TraceSource::new(trace.clone()), look);
            assert!(value_of(&h, "Other processes").ends_with(others));
        }
        assert_eq!(state(capped.clone()), "Capped (vsync)");
        assert_ne!(state(idle.clone()), "Capped (vsync)");
        let (low, high) = (
            now_page_shape(capped, look, 1400.0),
            now_page_shape(idle, look, 1400.0),
        );
        for name in common::shape::SENTENCES {
            assert!(
                low.iter().any(|s| s.label == name),
                "{name} is in the snapshot"
            );
        }
        assert_eq!(
            common::shape::differences(&low, &high),
            Vec::<String>::new()
        );
    }
}

/// CPU-UI-1 (DEC-134): the headings of the live columns of the process, GPU and fan tables end at the right edge
/// of their values, in both themes.
#[test]
fn the_process_gpu_and_fan_tables_headings_are_right_aligned_over_their_values() {
    for look in [DARK, LIGHT] {
        let mut h = source_harness(fixture_source(), look);
        tall(&mut h);
        let process = |suffix: &str| {
            h.query_all_by_label_contains("Process 1: ")
                .filter_map(|n| n.accesskit_node().label())
                .find(|l| l.ends_with(suffix))
                .unwrap_or_else(|| panic!("a first process row {suffix}"))
        };
        for (head, suffix) in [("CPU", ": CPU"), ("Private", ": private"), ("I/O", ": I/O")] {
            let value = process(suffix);
            let gap = heading_gap(&h, head, &value);
            assert!(gap < 1.0, "{head} over {value}: {gap} points");
        }
        let model = &h.state().model;
        let gpu = model
            .series
            .values()
            .find(|s| s.desc.key.source.as_str() == "adlx")
            .expect("adlx series")
            .entity_label
            .clone();
        let temperature = format!("{gpu}: Edge temperature");
        // DEC-177 (3): the range's heading ends where its maximum ends.
        let span = perfy::ui::pages::now::ring_span(model, h.state().profile());
        for (head, value) in [
            ("Value", temperature.clone()),
            (span.as_str(), format!("{temperature}: Max (15 min)")),
        ] {
            let gap = heading_gap(&h, head, &value);
            assert!(gap < 1.0, "{head} over {value}: {gap} points");
        }
        let fans: Vec<(String, String)> = model
            .series
            .values()
            .filter(|s| s.metric() == "board.fan.speed" || s.metric() == "board.fan.duty")
            .map(|s| {
                let head = if s.metric() == "board.fan.speed" {
                    "Speed"
                } else {
                    "Duty"
                };
                (head.to_owned(), s.caption())
            })
            .collect();
        for (head, value) in fans {
            if has_value(&h, &value) {
                let gap = heading_gap(&h, &head, &value);
                assert!(gap < 1.0, "{head} over {value}: {gap} points");
            }
        }
    }
}

/// The fixture trace with every sample of the series of `metric` set by `f` from the same frame's value of the series
/// of `from` (`None`: the value itself).
fn with_metric(
    mut trace: perfy_replay::trace::Trace,
    metric: &str,
    f: impl Fn(Option<f64>) -> Option<f64>,
    from: Option<&str>,
) -> perfy_replay::trace::Trace {
    let ids_of =
        |trace: &perfy_replay::trace::Trace, m: &str| -> Vec<perfy_model::identity::SeriesId> {
            trace
                .header
                .series
                .iter()
                .filter(|s| s.desc.key.metric.as_str() == m)
                .map(|s| s.id)
                .collect()
        };
    let targets = ids_of(&trace, metric);
    let sources = from.map(|m| ids_of(&trace, m)).unwrap_or_default();
    for frame in &mut trace.frames {
        let base = frame
            .samples
            .iter()
            .find(|(id, _)| sources.contains(id))
            .and_then(|(_, s)| s.value);
        for (id, sample) in &mut frame.samples {
            if targets.contains(id) {
                sample.value = f(if from.is_some() { base } else { sample.value });
            }
        }
    }
    trace
}

/// DEC-134 (P3c, Y-10): the headroom bars of the CPU limits and of VRAM are neutral at any share, because a CPU at
/// its PPT limit under load and a game holding VRAM are normal; the bars of memory and commit keep the warning and
/// error colours (red at 96 %), in both themes.
#[test]
fn headroom_bars_are_coloured_for_memory_and_commit_only() {
    let (entity, inventory) = gpu_inventory();
    for look in [DARK, LIGHT] {
        let mut trace = fixture_trace();
        for (metric, limit) in [("cpu.ppt", 200.0), ("cpu.tdc", 160.0), ("cpu.edc", 225.0)] {
            trace = with_metric(trace, metric, |_| Some(limit), None);
        }
        trace = with_metric(trace, "cpu.tctl", |_| Some(95.0), None);
        trace = with_metric(
            trace,
            "gpu.vram.used",
            |_| Some(0.97 * 17_179_869_184.0),
            None,
        );
        trace = with_metric(
            trace,
            "mem.available",
            |u| u.map(|u| u * 0.04 / 0.96),
            Some("mem.used"),
        );
        let mut h = source_harness(
            TraceSource::new(trace).with_inventory(inventory.clone()),
            look,
        );
        tall(&mut h);
        let v = visuals(&h);
        let model = &h.state().model;
        let caption = |metric: &str, entity: Option<&str>| {
            model
                .series
                .values()
                .find(|s| {
                    s.metric() == metric && entity.is_none_or(|e| s.desc.key.entity.as_str() == e)
                })
                .map(|s| s.caption())
                .unwrap_or_else(|| panic!("{metric}"))
        };
        let neutral = |name: String| {
            let share = format!("{name}: share");
            assert_eq!(
                bar_fill_before(&h, &share),
                Some(v.text_color()),
                "{share} is neutral"
            );
        };
        for name in ["PPT", "TDC", "EDC", "Tctl"] {
            neutral(format!("CPU package 0: {name}"));
        }
        neutral(caption("gpu.vram.used", Some(&entity)));
        // The fixture has no commit limit; the commit bar goes through the same `levelled_headroom` as memory.
        let share = format!("{}: share", caption("mem.used", None));
        assert_eq!(
            bar_fill_before(&h, &share),
            Some(perfy::ui::widgets::error_colour_in(&v)),
            "memory at 96 % is red"
        );
    }
}

/// One more live second for the series of `metric` (source `rmsdk`), `value` one second after the model's latest tick.
fn push_value(
    h: &mut egui_kittest::Harness<'static, perfy::ui::app::App>,
    metric: &str,
    value: f64,
) {
    let model = &h.state().model;
    let id = model
        .series
        .values()
        .find(|s| s.metric() == metric && s.desc.key.source.as_str() == "rmsdk")
        .map(|s| s.id)
        .expect(metric);
    let tick = model.latest_tick.expect("a tick").micros() + 1_000_000;
    h.state_mut().model.apply(perfy::ui::source::Event::Frame(
        perfy_model::frame::GroupFrame {
            group: perfy_model::frame::GroupId(0),
            tick: perfy_model::time::Timestamp::from_micros(tick),
            samples: vec![(
                id,
                perfy_model::frame::Sample {
                    value: Some(value),
                    flags: perfy_model::frame::SampleFlags::NONE,
                },
            )],
        },
    ));
}

/// NOW-PAUSE (decided 2026-10-12): one Pause button holds the values of Now; the banner says when it was paused and
/// for how long, with a Resume button; the model keeps collecting, and Resume returns to the live values, in both
/// themes.
#[test]
fn now_can_be_paused_with_the_values_held_and_resumed() {
    for look in [DARK, LIGHT] {
        let (mut h, clock) = clocked(fixture_source(), look);
        let p = profile(look);
        let at = last_tick(&fixture_trace());
        let name = "CPU package 0: Tctl";
        let before = value_of(&h, name);
        assert!(!has_value(&h, "Now paused"), "not paused at first");
        h.get_by_label("Pause").click();
        h.run();
        assert_eq!(
            value_of(&h, "Now paused"),
            format!(
                "Paused at {}, 0\u{a0}s ago. The values are held; collection goes on.",
                p.time(at)
            )
        );
        assert!(h.query_by_label("Pause").is_none(), "Resume replaces Pause");
        // A minute later the service has sent a hotter second: Now still shows the held value, the model has it.
        push_value(&mut h, "cpu.tctl", 91.5);
        clock.advance_micros(65_000_000);
        h.run();
        assert_eq!(value_of(&h, name), before, "held");
        assert_eq!(
            value_of(&h, "Now paused"),
            format!(
                "Paused at {}, 1\u{a0}min\u{a0}05\u{a0}s ago. The values are held; collection goes on.",
                p.time(at)
            )
        );
        let model = &h.state().model;
        let live = model
            .series
            .values()
            .find(|s| s.metric() == "cpu.tctl" && s.desc.key.source.as_str() == "rmsdk")
            .and_then(|s| model.last_value(s.id));
        assert_eq!(live, Some(91.5), "collection goes on");
        h.get_by_label("Resume").click();
        h.run();
        assert!(!has_value(&h, "Now paused"));
        // Live again (the second pushed is a minute old by the clock, which the row says).
        assert!(
            value_of(&h, name).starts_with(&tctl_text(&p, 91.5, 95.0)),
            "live again"
        );
    }
}

/// `trace` with a series of `metric` on the system entity from `proc.count`'s source and group, sampled at `value`
/// in every frame of that group (the committed trace has no handle count).
fn with_value(
    mut trace: perfy_replay::trace::Trace,
    metric: &str,
    value: f64,
) -> perfy_replay::trace::Trace {
    let count = trace
        .header
        .series
        .iter()
        .find(|s| s.desc.key.metric.as_str() == "proc.count")
        .expect("proc.count in the trace")
        .clone();
    let id = perfy_model::identity::SeriesId(
        trace
            .header
            .series
            .iter()
            .map(|s| s.id.0)
            .max()
            .unwrap_or(0)
            + 1,
    );
    trace.header.series.push(perfy_replay::trace::TraceSeries {
        id,
        group: count.group,
        desc: perfy_model::metrics::desc(
            metric,
            perfy_model::identity::EntityKey::system(),
            count.desc.key.source.as_str(),
        )
        .expect("catalogued"),
    });
    for frame in trace.frames.iter_mut().filter(|f| f.group == count.group) {
        frame.samples.push((
            id,
            perfy_model::frame::Sample {
                value: Some(value),
                flags: perfy_model::frame::SampleFlags::NONE,
            },
        ));
    }
    trace
}

/// LE-06 (BC-2001): the system's handle count runs in the hundreds of thousands (170 000 to 182 000 on this machine);
/// its cell was sized for the four digits of the other counts and cut "Handles 170...". At 250 000 handles the value
/// shows whole: its node is as wide as its text. In both themes.
#[test]
fn a_handle_count_in_the_hundreds_of_thousands_shows_whole_in_both_themes() {
    for look in [DARK, LIGHT] {
        let trace = with_value(fixture_trace(), "proc.handles", 250_000.0);
        let mut h = source_harness(TraceSource::new(trace), look);
        tall(&mut h);
        let text = value_of(&h, "System: Handles");
        assert_eq!(
            text,
            profile(look).quantity(perfy_model::units::Unit::Count, "proc.handles", 250_000.0)
        );
        let rect = h
            .query_all_by_label("System: Handles")
            .find(|n| n.value().is_some())
            .map(|n| n.rect())
            .expect("the value's node");
        let font = egui::TextStyle::Body.resolve(&h.ctx.style_of(h.ctx.theme()));
        let width = h.ctx.fonts_mut(|f| {
            f.layout_no_wrap(text.clone(), font, egui::Color32::WHITE)
                .size()
                .x
        });
        // A cut text would be as narrow as the old four-digit cell (about 30 points); rounding takes a point.
        assert!(rect.width() + 1.5 >= width, "{} < {width}", rect.width());
    }
}

/// A harness on Now `width` points wide.
fn now_at_width(
    source: TraceSource,
    look: Look,
    width: f32,
) -> egui_kittest::Harness<'static, perfy::ui::app::App> {
    let app = app(
        Box::new(perfy::ui::source::session::InlineFeed::new(source)),
        look,
        None,
        None,
    );
    let mut h = egui_kittest::Harness::builder()
        .with_size(egui::vec2(width, 1400.0))
        .with_pixels_per_point(1.0)
        .with_os(egui::os::OperatingSystem::Windows)
        .with_step_dt(1.0 / 60.0)
        .with_max_steps(16)
        .build_ui_state(|ui, app: &mut perfy::ui::app::App| app.ui(ui), app);
    h.run();
    h
}

/// LE-07: at a 1000-point window the two process tables were placed side by side on a fixed width check (more than
/// 700 points) and touched: "I/OImage", "0.0 MB/ssvchost.exe". The tables stand side by side only when both fit
/// with a gap, measured from their columns; else one table. At every width from 900 to 1400 points, a right-table
/// image starts at least 8 points right of the left table's I/O cells. In both themes.
#[test]
fn the_two_process_tables_never_touch_in_both_themes() {
    // Names as long as the image column takes (the widest a table can be), as on the reference machine.
    let image = |i: u64| format!("p{i}-{}.exe", "w".repeat(16));
    let trace = with_process_rows(
        |t| {
            (1..=8)
                .map(|i| row(t, 1000 + i, &image(i), (9 - i) as i64 * 1000))
                .collect()
        },
        0,
        None,
    );
    for look in [DARK, LIGHT] {
        for width in [900.0, 960.0, 1000.0, 1060.0, 1120.0, 1280.0, 1400.0] {
            let h = now_at_width(TraceSource::new(trace.clone()), look, width);
            let rect_of = |label: &str| h.query_all_by_label(label).next().map(|n| n.rect());
            let left_io = (1..=4)
                .filter_map(|i| rect_of(&format!("Process {i}: {}: I/O", image(i))))
                .map(|r| r.max.x)
                .fold(f32::NEG_INFINITY, f32::max);
            let first_image = rect_of(&image(1)).expect("the first image").min.x;
            for i in 5..=8 {
                let Some(cell) = rect_of(&image(i)) else {
                    continue;
                };
                // One table: the row stands under the others, from the same left edge.
                if (cell.min.x - first_image).abs() < 1.0 {
                    continue;
                }
                assert!(
                    cell.min.x - left_io >= 8.0,
                    "{width} points: image of p{i} at {}, left table ends at {left_io}",
                    cell.min.x
                );
            }
        }
    }
}

/// LE-13: a hashed image name longer than the column after the Timeline's shortening is cut once to fit it, keeping
/// its extension, and the full name stays in the hover text: "perfy_collector-fa9d65d2…...…" had two ellipses, the
/// second from the cell. The shown text is drawn whole. In both themes.
#[test]
fn a_long_hashed_image_name_has_one_ellipsis_in_both_themes() {
    let hashed = "perfy_collector-fa9d65d2e6602fa1.exe";
    let trace = with_process_rows(|t| vec![row(t, 1234, hashed, 5000)], 0, Some(1.0));
    for look in [DARK, LIGHT] {
        let mut h = source_harness(TraceSource::new(trace.clone()), look);
        tall(&mut h);
        // A label's text is its node's value.
        let node = h
            .query_all_by_label_contains("perfy_collector-")
            .find(|n| {
                n.accesskit_node().role() == egui::accesskit::Role::Label
                    && n.value().is_some_and(|v| v.starts_with("perfy_collector-"))
            })
            .expect("the image cell");
        let shown = node.value().unwrap_or_default();
        assert_eq!(shown.matches('\u{2026}').count(), 1, "{shown}");
        assert!(shown.ends_with("\u{2026}.exe"), "{shown}");
        let font = egui::TextStyle::Body.resolve(&h.ctx.style_of(h.ctx.theme()));
        let width = h.ctx.fonts_mut(|f| {
            f.layout_no_wrap(shown.clone(), font, egui::Color32::WHITE)
                .size()
                .x
        });
        assert!(
            node.rect().width() + 1.5 >= width,
            "{:?} < {width}",
            node.rect()
        );
        assert!(has_value(&h, &format!("Process 1: {hashed}: CPU")));
    }
}

/// LE-26: a fan header without a duty series shows its dash in the Duty column, right-aligned under the heading as
/// the duty values; the dash sat at the start of the column, by the speed ("SYS_FAN2 1 562 rpm –"). In both themes.
#[test]
fn a_fan_without_a_duty_reading_has_its_dash_under_duty_in_both_themes() {
    let mut trace = fixture_trace();
    let duty = trace
        .header
        .series
        .iter()
        .find(|s| s.desc.key.metric.as_str() == "board.fan.duty")
        .map(|s| s.id)
        .expect("a fan duty in the fixture");
    trace.header.series.retain(|s| s.id != duty);
    for frame in &mut trace.frames {
        frame.samples.retain(|(id, _)| *id != duty);
    }
    for look in [DARK, LIGHT] {
        let mut h = source_harness(TraceSource::new(trace.clone()), look);
        tall(&mut h);
        let dash = h
            .query_all_by_label_contains(": Duty")
            .find(|n| n.value().as_deref() == Some("\u{2013}"))
            .map(|n| n.rect())
            .expect("the dash of the fan without a duty");
        let heading = h
            .query_all_by_label_contains("Duty")
            .find(|n| {
                n.accesskit_node().role() == egui::accesskit::Role::Label
                    && n.value().as_deref() == Some("Duty")
            })
            .map(|n| n.rect())
            .expect("the Duty heading");
        assert!(
            (dash.max.x - heading.max.x).abs() < 1.5,
            "dash {dash:?}, heading {heading:?}"
        );
    }
}

/// BC-2901 (reported 2026-11-04): a USB drive read for a few seconds, one of whose series (its read latency) had a
/// single sample before it was unplugged, collapses to one line like the others. Its single sample had no period,
/// so it counted as fresh for hours and the drive kept a block of rows "stale: no sample for 19446 s · GPU and disk
/// counters". In both themes.
#[test]
fn an_unplugged_drive_with_a_series_of_one_sample_collapses_to_one_line() {
    let probe = source_harness(fixture_source(), DARK);
    let model = &probe.state().model;
    let device = model
        .series_of("disk.read.bytes")
        .find(|s| model.ring_stats(s.id).is_some())
        .expect("a drive with readings")
        .clone();
    let (entity, source) = (
        device.desc.key.entity.clone(),
        device.desc.key.source.clone(),
    );
    let label = device.entity_label.clone();
    let others: Vec<_> = model
        .series
        .values()
        .filter(|s| s.desc.key.source == source && s.domain == device.domain)
        .filter(|s| s.desc.key.entity != entity)
        .map(|s| s.id)
        .collect();
    let end = last_tick(&fixture_trace()).micros();
    let mut trace = fixture_trace();
    let of_device: Vec<_> = trace
        .header
        .series
        .iter()
        .filter(|s| s.desc.key.entity == entity)
        .map(|s| s.id)
        .collect();
    // The drive's first series keeps only its first sample with a value (no period); all its series stop 40 s
    // before the end.
    let single = of_device[0];
    let mut seen = false;
    for f in &mut trace.frames {
        if f.tick.micros() > end - 40_000_000 {
            f.samples.retain(|(id, _)| !of_device.contains(id));
        }
        f.samples.retain(|(id, sample)| {
            if *id != single {
                return true;
            }
            let keep = !seen && sample.value.is_some();
            seen |= keep;
            keep
        });
    }
    assert!(seen, "the drive's first series has a sample");
    for look in [DARK, LIGHT] {
        let (mut h, clock) = clocked(TraceSource::new(trace.clone()), look);
        clock.advance_micros(12_000_000);
        push_seconds(&mut h, &others, end + 12_000_000, 0.5);
        tall(&mut h);
        let name = perfy::ui::pages::now::gone_summary_name(device.domain);
        let title = value_of(&h, &name);
        assert!(!title.is_empty() && !title.contains(", "), "{title:?}");
        assert!(rows_of(&h, &label).is_empty(), "{:?}", rows_of(&h, &label));
    }
}

/// Row 139 (reported 2026-11-04): three USB drives unplugged and two that never reported share one weak line
/// "Not connected: ..." on the Disks card, each named once, instead of five lines (or blocks of rows "stale: no
/// sample for 19446 s"); two drives of one model read "<model> \u{d7}2". In both themes.
#[test]
fn the_gone_drives_of_a_card_share_one_line() {
    use perfy::ui::model::Domain;
    use perfy::ui::pages::now::gone_summary_name;
    let trace = with_devices_read_once(fixture_trace(), "Generic Flash Disk");
    let trace = with_devices_read_once(trace, "Msft Virtual Disk");
    let name = gone_summary_name(Domain::Disk);
    for look in [DARK, LIGHT] {
        let (mut h, clock) = clocked(TraceSource::new(trace.clone()), look);
        clock.advance_micros(12_000_000);
        tall(&mut h);
        assert_eq!(value_of(&h, &name), "Generic Flash Disk, Msft Virtual Disk");
        assert_eq!(h.query_all_by_label(&name).count(), 1);
        let warnings: Vec<String> = h
            .query_all_by_label_contains(" status")
            .filter_map(|n| n.value())
            .filter(|v| v.contains("no reading for") || v.contains("no activity data"))
            .collect();
        assert!(warnings.is_empty(), "{warnings:?}");
    }
}

/// Row 139: the line of gone devices names each once, in their order, with a count for a model seen twice.
#[test]
fn the_line_of_gone_devices_counts_a_model_seen_twice() {
    use perfy::ui::pages::now::gone_list;
    let titles = [
        "USB DISK 2.0",
        "Kingston DataTraveler Exodia",
        "USB DISK 2.0",
    ]
    .map(str::to_owned);
    assert_eq!(
        gone_list(&titles),
        "USB DISK 2.0 \u{d7}2, Kingston DataTraveler Exodia"
    );
    assert_eq!(gone_list(&[]), "");
}

/// The hover text of the node named `name`: hovers it and returns the tooltip that starts with `start`.
fn hover_of(
    h: &mut egui_kittest::Harness<'static, perfy::ui::app::App>,
    name: &str,
    start: &str,
) -> String {
    h.get_by_label(name).scroll_to_me();
    h.run();
    h.get_by_label(name).hover();
    h.run_steps(60);
    // A tooltip is a label: AccessKit keeps its text as the node's value.
    h.query_all_by_label_contains(start)
        .filter_map(|n| n.value())
        .find(|v| v.starts_with(start))
        .unwrap_or_else(|| panic!("{name}: no hover text starting with {start:?}"))
}

/// DEC-177 (1): the status under the title is one line on a wide page (the age, the limiter and the session side
/// by side) and two lines below 1 400 points of page (the session under the age), whatever the values; the age
/// reads the time of day, and the node keeps the whole "As of" text with the date and the offset.
#[test]
fn the_status_is_one_line_on_a_wide_page_and_two_below() {
    for look in [DARK, LIGHT] {
        for (width, one_line) in [(1920.0, true), (1280.0, false)] {
            let mut h = source_harness(fixture_source(), look);
            h.set_size(egui::vec2(width, 1400.0));
            h.run();
            let age = h.get_by_label("As of").rect();
            let session = h.get_by_label("Foreground application").rect();
            let same_line = (session.center().y - age.center().y).abs() < age.height() / 2.0;
            assert_eq!(
                same_line, one_line,
                "{width} points: age {age:?}, session {session:?}"
            );
            let whole = value_of(&h, "As of");
            assert!(
                whole.starts_with("As of 20"),
                "the node keeps the date: {whole}"
            );
            assert!(whole.contains("(UTC"), "the node keeps the offset: {whole}");
        }
    }
}

/// Item 295 (BC-2994): the status lines of Now wrap without a separator at the start of a row: every row, from the age
/// down to the session's last value ("Interactive"), starts at the age's left edge, at window widths from 640 to 2 000
/// points every 10 points, so on pages narrower than `summary::ONE_STATUS_LINE` (two lines: the session under the
/// age) and wider (one line), in both themes. The foreground application has a name of 45 characters, which does not
/// break: the session's groups then reach the end of a row at some widths (with "game.exe", at none from 640 to
/// 2 000 points). With a separator before every group (the code before item 295's fix, `widgets::separate`), a row
/// started a separator's width in from 735 to 750 points.
#[test]
fn no_separator_starts_a_row_of_the_status_lines_at_any_width_in_both_themes() {
    let mut trace = fixture_trace();
    for section in &mut trace.processes {
        for row in &mut section.data.rows {
            if row.pid == perfy::ui::fixture::GAME_PID {
                row.image = std::sync::Arc::from("a-game-with-a-much-much-longer-image-name.exe");
            }
        }
    }
    for look in [DARK, LIGHT] {
        let mut h = source_harness(TraceSource::new(trace.clone()), look);
        let (mut one_line, mut two_lines) = (false, false);
        for width in (640..=2000).step_by(10) {
            h.set_size(egui::vec2(width as f32, SIZE[1]));
            h.run_steps(2);
            let age = h.get_by_label("As of").rect();
            let session = h.get_by_label("Foreground application").rect();
            if (session.center().y - age.center().y).abs() < age.height() / 2.0 {
                one_line = true;
            } else {
                two_lines = true;
            }
            let bottom = h
                .query_all_by_label("Interactive")
                .map(|n| n.rect().bottom())
                .fold(age.bottom(), f32::max);
            let rows = common::layout::row_lefts(&h, age.left(), (age.top(), bottom));
            assert!(!rows.is_empty(), "{width}: no row");
            for (row, start) in rows.iter().enumerate() {
                assert!(
                    (start - age.left()).abs() < 1.0,
                    "{width}: row {row} starts at {start}, the age at {}",
                    age.left()
                );
            }
        }
        assert!(
            one_line && two_lines,
            "one line seen: {one_line}, two lines seen: {two_lines}"
        );
    }
}

/// Now over `trace`, the window wide `width` points and tall enough for every card to be painted.
fn now_tall(
    trace: perfy_replay::trace::Trace,
    width: f32,
) -> egui_kittest::Harness<'static, perfy::ui::app::App> {
    let mut h = source_harness(TraceSource::new(trace), DARK);
    h.set_size(egui::vec2(width, 8000.0));
    h.run();
    h
}

/// UIR-07 (item 344, BC-3074): with the ADLX sample frozen for 20 s, every GPU value is drawn whole with its age
/// ("68.9 %, 20 s old" was cut to "68.9 %, 2..."), in the wide form of the GPU table and the narrow one.
#[test]
fn a_frozen_gpu_value_is_drawn_whole_with_its_age() {
    for width in [1280.0, 900.0] {
        let h = now_tall(silenced_source(fixture_trace(), "adlx", 20), width);
        let aged = aged_values(&h);
        assert!(aged.len() >= 8, "{width}: {aged:?}");
        for name in aged {
            assert!(
                drawn_whole(&h, &name),
                "{width}: {name}: {}",
                value_of(&h, &name)
            );
        }
    }
}

/// UIR-07 (BC-3074): with the broker stopped 70 s ago, the CPU card's Ryzen Master SDK and PawnIO values are
/// drawn whole with their age (the gallery's 10 minutes drew "102.5 ... / 200.0 ..." for PPT).
#[test]
fn the_cpu_card_draws_old_values_whole_with_their_age() {
    let trace = silenced(
        fixture_trace(),
        |s| matches!(s.desc.key.source.as_str(), "rmsdk" | "pawnio"),
        70,
    );
    let h = now_tall(trace, 1280.0);
    let aged: Vec<String> = aged_values(&h)
        .into_iter()
        .filter(|n| n.starts_with("CPU "))
        .collect();
    assert!(aged.len() >= 4, "{aged:?}");
    for name in aged {
        let value = value_of(&h, &name);
        assert!(value.contains("1\u{a0}min"), "{name}: {value}");
        assert!(drawn_whole(&h, &name), "{name}: {value}");
    }
}

/// Item 345: with the ADLX sample frozen for 20 s, every ADLX row of the GPU card draws its state, the fan's speed and
/// duty as the others ("stale: no sample for 20 s · AMD GPU (ADLX) ..."), in the wide and the narrow form of the
/// table and in both themes.
#[test]
fn every_frozen_gpu_row_draws_its_state() {
    for width in [1280.0, 900.0] {
        for look in [DARK, LIGHT] {
            let mut h = source_harness(
                TraceSource::new(silenced_source(fixture_trace(), "adlx", 20)),
                look,
            );
            h.set_size(egui::vec2(width, 8000.0));
            h.run();
            let states: Vec<String> = h
                .query_all_by_label_contains(" status")
                .filter_map(|n| {
                    let node = n.accesskit_node();
                    let (label, value) = (node.label()?, node.value()?);
                    value.contains("source AMD GPU (ADLX)").then_some(label)
                })
                .collect();
            for fan in ["Fan status", "Fan duty status"] {
                assert!(
                    states.iter().any(|s| s.ends_with(&format!(": {fan}"))),
                    "{width}: {fan} in {states:?}"
                );
            }
            for name in states {
                assert!(
                    value_of(&h, &name).starts_with("stale: no sample for 20\u{a0}s"),
                    "{width}: {name}"
                );
                assert!(drawn_whole(&h, &name), "{width}: {name} is not drawn whole");
            }
        }
    }
}
