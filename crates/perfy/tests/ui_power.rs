//! Behaviour tests of the estimated whole-PC power (DEC-144, sensors.md §17) through AccessKit, with the in-memory
//! trace source, in dark and light themes: the power supply setting of Settings and its round trip through the
//! preferences file; the Power (estimated) tile of Now with its inputs, a missing input and absurd readings; the
//! estimated wall power chart of Measurements (DEC-214), from the series picker, its storage and the migration of the
//! former section; the energy of a session.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use common::*;
use egui_kittest::kittest::Queryable;
use perfy::ui::prefs::{PowerSetting, PrefsStore, PsuChoice};
use perfy_model::power::{Certification, EtaLevel, Tier};

/// Settings (DEC-146): the certification row starts at "Not set" with no rated power and no curve line; choosing a
/// certification offers the rated power and names the certification's generic curve; every certification can be
/// chosen and is saved; a typed price with its unit is saved; a new window on the same file reads it all back.
#[test]
fn the_power_supply_setting_is_chosen_and_saved_in_both_themes() {
    use perfy::ui::source::session::InlineFeed;
    for look in [DARK, LIGHT] {
        let dir = TempDir::new("power-setting");
        let path = dir.0.join("Perfy").join("ui.toml");
        let new = || {
            let feed = Box::new(InlineFeed::new(trace_source()));
            let mut h = harness(app(feed, look, Some(PrefsStore::at(&path)), None));
            h.run();
            open(&mut h, "Settings");
            h
        };
        let mut h = new();
        assert_eq!(h.state().power_setting(), &PowerSetting::default());
        assert!(!has_value(&h, "Power supply curve"));
        assert!(h.query_all_by_label("Rated power:").next().is_none());
        // No model list and no "Other" choice.
        assert!(h.query_by_label_contains("Other").is_none());
        // Every certification can be chosen; it names its own generic curve and keeps the rated power.
        for (i, certification) in Certification::ALL.into_iter().enumerate() {
            h.get_by_label(certification.label()).click();
            h.run();
            assert_eq!(
                h.state().power_setting().psu,
                PsuChoice::Certified {
                    certification,
                    rated_w: 850
                },
                "{}",
                certification.label()
            );
            let curve = value_of(&h, "Power supply curve");
            assert!(curve.contains(certification.label()), "{curve}");
            assert!(curve.contains("generic"), "{curve}");
            assert!(h.query_all_by_label("Rated power:").next().is_some());
            if i == 0 {
                assert!(curve.contains("requirement points"), "{curve}");
            }
        }
        h.get_by_label("Cybenetics ETA Diamond").click();
        h.run();
        let curve = value_of(&h, "Power supply curve");
        assert!(curve.contains("Cybenetics ETA Diamond"), "{curve}");
        // Back to "Not set": no estimate, no curve line.
        h.get_by_label("Not set").click();
        h.run();
        assert_eq!(h.state().power_setting().psu, PsuChoice::NotSet);
        assert!(!has_value(&h, "Power supply curve"));
        h.get_by_label("Cybenetics ETA Gold").click();
        h.run();
        type_into(&mut h, "Price per kWh:", "0,31");
        type_into(&mut h, "Price unit:", "EUR");
        let expected = PowerSetting {
            psu: PsuChoice::Certified {
                certification: Certification::Eta(EtaLevel::Gold),
                rated_w: 850,
            },
            price_per_kwh: Some(0.31),
            price_unit: "EUR".to_owned(),
        };
        assert_eq!(h.state().power_setting(), &expected);
        drop(h);
        let h2 = new();
        assert_eq!(h2.state().power_setting(), &expected);
        assert!(value_of(&h2, "Power supply curve").contains("Cybenetics ETA Gold"));
    }
}

/// A `ui.toml` written before DEC-146 with an 80 PLUS tier opens as that certification and rated power, with its price
/// kept, no note, and the curve line of that certification's curve.
#[test]
fn an_older_power_supply_setting_opens_as_a_certification() {
    use perfy::ui::source::session::InlineFeed;
    for (look, old, certification, rated_w) in [
        (
            DARK,
            "[power]\npsu = \"tier\"\ntier = \"titanium\"\nrated_w = 1000\nprice_per_kwh = 0.27\nprice_unit = \"EUR\"\n",
            Certification::Plus80(Tier::Titanium),
            1000,
        ),
        (
            LIGHT,
            "[power]\npsu = \"tier\"\ntier = \"silver\"\nrated_w = 650\nprice_per_kwh = 0.27\nprice_unit = \"EUR\"\n",
            Certification::Plus80(Tier::Silver),
            650,
        ),
    ] {
        let dir = TempDir::new("power-setting-old");
        let path = dir.0.join("Perfy").join("ui.toml");
        std::fs::create_dir_all(path.parent().expect("a folder")).expect("a folder");
        std::fs::write(&path, old).expect("a file");
        let feed = Box::new(InlineFeed::new(trace_source()));
        let mut h = harness(app(feed, look, Some(PrefsStore::at(&path)), None));
        h.run();
        open(&mut h, "Settings");
        assert_eq!(
            h.state().power_setting(),
            &PowerSetting {
                psu: PsuChoice::Certified {
                    certification,
                    rated_w
                },
                price_per_kwh: Some(0.27),
                price_unit: "EUR".to_owned(),
            }
        );
        let curve = value_of(&h, "Power supply curve");
        assert!(curve.contains(certification.label()), "{curve}");
        // Nothing was said to the user about the migration.
        assert!(h.query_by_label_contains("preferences:").is_none());
    }
}

/// Clicks the text field labelled `label` and types `text` into it.
fn type_into(h: &mut egui_kittest::Harness<'static, perfy::ui::app::App>, label: &str, text: &str) {
    use egui::accesskit::Role;
    h.get_by_role_and_label(Role::TextInput, label).click();
    h.run();
    h.get_by_role_and_label(Role::TextInput, label)
        .type_text(text);
    h.run();
}

/// Review 623 (R-B-11): the empty price field's example is written in the reader's number style ("for example 0,25"
/// with a decimal comma, "for example 0.25" with a point), so that it shows what the field accepts.
#[test]
fn the_price_example_follows_the_number_style() {
    use egui::accesskit::Role;
    use egui_kittest::kittest::NodeT;
    let hints: Vec<Option<String>> = [DARK, LIGHT]
        .into_iter()
        .map(|look| {
            let mut h = trace_harness(look);
            open(&mut h, "Settings");
            h.get_by_role_and_label(Role::TextInput, "Price per kWh:")
                .accesskit_node()
                .placeholder()
                .map(str::to_owned)
        })
        .collect();
    assert_eq!(
        hints,
        [
            Some("for example 0,25".to_owned()),
            Some("for example 0.25".to_owned())
        ]
    );
}

/// A price that is not a number is refused with a reason, and the last valid price stays.
#[test]
fn a_price_that_is_not_a_number_is_refused_with_a_reason() {
    for look in [DARK, LIGHT] {
        let mut h = trace_harness(look);
        open(&mut h, "Settings");
        type_into(&mut h, "Price per kWh:", "cheap");
        assert!(value_of(&h, "Price note").starts_with("Price not a number"));
        assert_eq!(h.state().power_setting().price_per_kwh, None);
    }
}

/// An inventory snapshot from (key, value) pairs.
fn inventory(items: &[(&str, &str)]) -> perfy_wire::ui::InventorySnapshot {
    perfy_wire::ui::InventorySnapshot {
        taken_at: perfy_model::time::Timestamp::from_micros(0),
        items: items
            .iter()
            .map(|(k, v)| perfy_wire::ui::InventoryItem {
                key: perfy_wire::ui::InventoryKey::new(k).expect("key"),
                value: (*v).to_owned(),
            })
            .collect(),
    }
}

/// The inventory of the reference machine's GPUs: the integrated Radeon and the discrete RX 9070.
fn gpu_inventory() -> perfy_wire::ui::InventorySnapshot {
    inventory(&[
        ("gpu.0.device", "1002:13c0"),
        ("gpu.0.name", "AMD Radeon(TM) Graphics"),
        ("gpu.0.kind", "integrated"),
        ("gpu.1.device", "1002:7550"),
        ("gpu.1.name", "AMD Radeon RX 9070"),
        ("gpu.1.kind", "discrete"),
    ])
}

/// The same machine with the integrated GPU disabled: the inventory lists only the discrete card (now gpu.0),
/// while the catalogue still holds the integrated GPU's series from when it was read.
fn gpu_inventory_igpu_disabled() -> perfy_wire::ui::InventorySnapshot {
    inventory(&[
        ("gpu.0.device", "1002:7550"),
        ("gpu.0.name", "AMD Radeon RX 9070"),
        ("gpu.0.kind", "discrete"),
    ])
}

/// An 80 PLUS Titanium power supply of 1000 W, without a price.
fn titanium_1000() -> PowerSetting {
    PowerSetting {
        psu: PsuChoice::Certified {
            certification: Certification::Plus80(Tier::Titanium),
            rated_w: 1000,
        },
        ..PowerSetting::default()
    }
}

/// A harness on Now over `trace` with the GPU inventory and `setting`.
fn now_harness(
    trace: perfy_replay::trace::Trace,
    look: Look,
    setting: PowerSetting,
) -> egui_kittest::Harness<'static, perfy::ui::app::App> {
    now_harness_with(trace, look, setting, gpu_inventory())
}

/// A harness on Now over `trace` with `inventory` and `setting`.
fn now_harness_with(
    trace: perfy_replay::trace::Trace,
    look: Look,
    setting: PowerSetting,
    inventory: perfy_wire::ui::InventorySnapshot,
) -> egui_kittest::Harness<'static, perfy::ui::app::App> {
    let source = perfy::ui::source::trace::TraceSource::new(trace).with_inventory(inventory);
    let mut h = source_harness(source, look);
    h.state_mut().set_power_setting(setting);
    h.run();
    h
}

/// The last valid value of the first series of `metric` from `source`.
fn last_of(trace: &perfy_replay::trace::Trace, metric: &str, source: &str) -> f64 {
    let id = trace
        .header
        .series
        .iter()
        .find(|s| s.desc.key.metric.as_str() == metric && s.desc.key.source.as_str() == source)
        .unwrap_or_else(|| panic!("{metric} from {source}"))
        .id;
    last_values(trace)[&id]
}

/// The tile of the Power (estimated) summary, and the name of one of its detail lines.
const TILE: &str = "Summary: Power (estimated)";

fn tile_line(name: &str) -> String {
    format!("{TILE}: {name}")
}

/// The name of the tile's line under "No estimate" (item 620).
const REASON: &str = perfy::ui::pages::now::POWER_REASON;

/// The hover text of the Power (estimated) tile as the window shows it: the tooltip of the tile's click target while
/// the pointer is on it (a tooltip is a label, whose text AccessKit keeps as its value and label). Its first line is
/// the click target's name, then come the trend when there is one and the tile's own text.
fn shown_hover(h: &mut egui_kittest::Harness<'static, perfy::ui::app::App>) -> String {
    use egui_kittest::kittest::NodeT;
    let target = [
        perfy::ui::pages::now::POWER_OPEN_SETTINGS,
        perfy::ui::pages::now::POWER_OPEN_HISTORY,
    ]
    .into_iter()
    .find(|n| h.query_by_label(n).is_some())
    .expect("the Power tile's click target");
    let first = format!("{target}\n");
    assert!(
        h.query_all_by_label_contains(&first).next().is_none(),
        "a tooltip before the hover"
    );
    h.get_by_label(target).hover();
    h.run_steps(60);
    let text = h
        .query_all_by_label_contains(&first)
        .map(|n| {
            n.value()
                .unwrap_or_else(|| n.accesskit_node().label().unwrap_or_default())
        })
        .collect::<Vec<_>>()
        .join("\n");
    h.hover_at(egui::pos2(0.0, 0.0));
    h.run_steps(10);
    text
}

/// The supply hint as the hover text ends with it while no power supply is chosen and there is no estimate.
fn hint_line() -> String {
    format!("{}.", perfy::ui::pages::now::POWER_NOT_SET_HINT)
}

/// Item 220: without a power supply chosen the tile still estimates, from an assumed 750 W 80 PLUS Gold supply
/// on a desktop; it says so, a line points to Settings, Power supply, and its click opens Settings.
#[test]
fn without_a_power_supply_the_tile_estimates_with_an_assumed_one_in_both_themes() {
    for look in [DARK, LIGHT] {
        let mut h = now_harness(fixture_trace(), look, PowerSetting::default());
        // The headline and the hint only: the tile is as short as before (its split is in the hover text).
        assert_ne!(value_of(&h, TILE), "Not set");
        assert_eq!(
            value_of(&h, &tile_line("Hint")),
            perfy::ui::pages::now::POWER_NOT_SET_HINT
        );
        assert!(!has_value(&h, &tile_line("CPU")));
        assert!(!has_value(&h, &tile_line("Energy today")));
        h.get_by_label(perfy::ui::pages::now::POWER_OPEN_SETTINGS)
            .click();
        h.run();
        assert_eq!(h.state().page, perfy::ui::app::Page::Settings);
    }
}

/// The estimated wall power of the tile for `trace`, from `perfy_model`'s arithmetic: the PPT (preferred to the
/// package power) plus the discrete card's board power (the integrated GPU left out) plus the load allowance, over
/// the curve's efficiency.
fn expected_estimate(
    trace: &perfy_replay::trace::Trace,
) -> (f64, f64, perfy_model::power::Estimate) {
    use perfy_model::power::{Inputs, Psu, estimate};
    let cpu = last_of(trace, "cpu.ppt", "rmsdk");
    let gpu = last_of(trace, "gpu.power.board", "adlx");
    let psu = Psu::tier(Tier::Titanium, 1000.0).expect("a power supply");
    let estimate = estimate(
        &psu,
        &Inputs {
            cpu_w: Some(cpu),
            gpu_w: vec![Some(gpu)],
            load: Some(1.0),
        },
    )
    .expect("an estimate");
    (cpu, gpu, estimate)
}

/// With an 80 PLUS Titanium 1000 W supply set, the tile's headline is the estimated wall power ("481 W" in the window's number
/// style), its detail lines the CPU, graphics card and rest of the PC, the day's energy, the sparkline's statistics
/// in words; the hover text has the efficiency used. The headline and the split agree with `perfy_model`.
#[test]
fn the_tile_estimates_the_wall_power_from_the_cpu_and_the_graphics_card_in_both_themes() {
    let trace = fixture_trace();
    let (cpu, gpu, expected) = expected_estimate(&trace);
    for look in [DARK, LIGHT] {
        let mut h = now_harness(trace.clone(), look, titanium_1000());
        for _ in 0..3 {
            h.run();
        }
        let p = profile(look);
        let w = |v: f64| perfy::ui::power::watts(&p, v);
        // DEC-145: the headline and its split are the mean of the last 5 s of the ring.
        let mean = {
            let app = h.state();
            let psu = titanium_1000().psu.psu().expect("a power supply");
            let s = perfy::ui::power::sources(&app.model);
            let ring = perfy::ui::power::ring_estimates(&app.model, &psu, &s);
            perfy::ui::power::recent_mean(&ring).expect("a mean")
        };
        assert_eq!(value_of(&h, TILE), w(mean.wall_w));
        // LD-06: the lines are rounded so that they add up to the headline.
        let whole = perfy::ui::power::whole_parts(&[
            mean.cpu_w,
            mean.gpu_w,
            mean.rest_w,
            mean.wall_w - mean.dc_w,
        ]);
        assert_eq!(
            value_of(&h, &tile_line("CPU")),
            format!("CPU {}", w(whole[0]))
        );
        assert_eq!(
            value_of(&h, &tile_line("Graphics card")),
            format!("Graphics {}", w(whole[1]))
        );
        assert_eq!(
            value_of(&h, &tile_line("Rest of the PC")),
            format!("Rest of PC {}", w(whole[2]))
        );
        // LC-11: the supply's loss is a line, so that the lines sum to the headline: the parts (the DC load) and the
        // loss are the wall power.
        assert_eq!(
            value_of(&h, &tile_line("Power supply loss")),
            format!("PSU loss {}", w(whole[3]))
        );
        assert_eq!(
            whole.iter().sum::<f64>(),
            mean.wall_w.round(),
            "the lines add up to the headline"
        );
        assert!(
            (mean.cpu_w + mean.gpu_w + mean.rest_w + (mean.wall_w - mean.dc_w) - mean.wall_w).abs()
                < 1e-9
        );
        // The three parts are the DC load the wall power is derived from.
        assert!((mean.cpu_w + mean.gpu_w + mean.rest_w - mean.dc_w).abs() < 1e-9);
        assert!((cpu + gpu + 60.0 - expected.dc_w).abs() < 1e-9);
        assert!(expected.wall_w > expected.dc_w);
        let energy = value_of(&h, &tile_line("Energy today"));
        assert!(
            energy.starts_with("Today ") && energy.ends_with("Wh"),
            "{energy}"
        );
        // LD-03: the trace holds less than 15 minutes; the statistics say since when.
        let trend = value_of(&h, &format!("{TILE}: 15 min"));
        assert!(
            trend.starts_with("Since ") && trend.contains(": min "),
            "{trend}"
        );
        assert!(trend.contains(", mean "), "{trend}");
        // The hover text has the DC split and the efficiency used.
        let app = h.state();
        let tile = perfy::ui::pages::now::power_summary(
            &app.model,
            app.profile(),
            &titanium_1000(),
            &perfy::ui::power::Asked::default(),
        );
        let hover = tile.hover.expect("a hover text");
        assert!(
            hover.starts_with("Wall power, estimated: the mean of the last 5\u{a0}s."),
            "{hover}"
        );
        assert!(hover.contains("DC load "), "{hover}");
        // This second's estimate, from the latest values, is in the hover text.
        assert!(
            hover.contains(&format!("This second: {} at the wall", w(expected.wall_w))),
            "{hover}"
        );
        assert!(hover.ends_with("(80 PLUS Titanium)"), "{hover}");
    }
}

/// With a price set the day's energy carries its cost in the user's unit; the tile's click opens History. LE-19: the
/// fixture's few watt-hours cost less than a cent, which read "about 0.00 EUR"; it reads "less than 0.01 EUR".
#[test]
fn the_tile_shows_the_cost_of_the_day_when_a_price_is_set() {
    for look in [DARK, LIGHT] {
        let setting = PowerSetting {
            price_per_kwh: Some(0.30),
            price_unit: "EUR".to_owned(),
            ..titanium_1000()
        };
        let mut h = now_harness(fixture_trace(), look, setting);
        for _ in 0..3 {
            h.run();
        }
        let energy = value_of(&h, &tile_line("Energy today"));
        let cent = profile(look).number(0.01, 2);
        assert!(
            energy.starts_with("Today ")
                && energy.ends_with(&format!(", less than {cent}\u{a0}EUR")),
            "{energy}"
        );
        h.get_by_label(perfy::ui::pages::now::POWER_OPEN_HISTORY)
            .click();
        h.run();
        assert_eq!(h.state().page, perfy::ui::app::Page::History);
    }
}

/// Without a board power series the discrete card gives no estimate; the tile's line says so in a few words and its
/// hover text names the card and what it needs (item 620); the integrated GPU is never what is missing.
#[test]
fn a_missing_graphics_card_power_gives_no_estimate_and_names_the_card() {
    for look in [DARK, LIGHT] {
        let mut h = now_harness(trace(), look, titanium_1000());
        assert_eq!(value_of(&h, TILE), perfy::ui::pages::now::POWER_NO_ESTIMATE);
        assert_eq!(value_of(&h, &tile_line(REASON)), "GPU power not read");
        let hover = shown_hover(&mut h);
        assert!(
            hover.ends_with(
                "\nThe board power of AMD Radeon RX 9070 is not read (the Perfy agent reads it through the AMD or \
                 NVIDIA graphics driver; About, Sources shows their state)."
            ),
            "{hover}"
        );
        assert!(!has_value(&h, &tile_line("CPU")));
        assert!(!has_value(&h, &tile_line("Energy today")));
    }
}

/// Item 623 (A-13): a tile that refuses the estimate shows no top either, even with a 1-minute record of the CPU
/// and graphics power: the record is the CPU's power alone while the card's board power is not read, the estimate
/// the tile refuses. It read "max 247.9 W" beside "No estimate". Both themes.
#[test]
fn a_tile_without_an_estimate_shows_no_top() {
    use perfy_model::time::Timestamp;
    use perfy_wire::records::{Component, GroupRecord, MinuteRecord};
    for look in [DARK, LIGHT] {
        let record = GroupRecord {
            since: Some(Timestamp::from_secs(1_791_000_000)),
            record: Some(MinuteRecord {
                at: Timestamp::from_secs(1_791_000_060),
                mean: 200.0,
            }),
        };
        let source = perfy::ui::source::trace::TraceSource::new(trace())
            .with_inventory(gpu_inventory())
            .with_records(vec![(Component::ProcessorAndGraphics, record)]);
        let mut h = source_harness(source, look);
        h.state_mut().set_power_setting(titanium_1000());
        for _ in 0..4 {
            h.run();
        }
        assert_eq!(value_of(&h, TILE), perfy::ui::pages::now::POWER_NO_ESTIMATE);
        assert!(
            !has_value(
                &h,
                &perfy::ui::widgets::tile::corner_name(perfy::ui::pages::now::POWER_TITLE)
            ),
            "a top beside No estimate"
        );
    }
}

/// BC-2000: with the integrated GPU disabled, the inventory no longer lists it but the catalogue still holds its
/// series: it is not a card of the estimate (the discrete card, now gpu.0, is the only one), so the estimate
/// stands and nothing names the gone GPU as missing. Before, it counted as a card without a board power series
/// and the tile read "No estimate: the board power of GPU 1002:13C0 is not read".
#[test]
fn a_disabled_igpu_no_longer_in_the_inventory_is_no_card_of_the_estimate() {
    for look in [DARK, LIGHT] {
        let mut h = now_harness_with(
            fixture_trace(),
            look,
            titanium_1000(),
            gpu_inventory_igpu_disabled(),
        );
        for _ in 0..3 {
            h.run();
        }
        let cards = perfy::ui::power::sources(&h.state().model).cards;
        assert_eq!(cards.len(), 1, "{cards:?}");
        assert_eq!(cards[0].name, "AMD Radeon RX 9070");
        assert_ne!(value_of(&h, TILE), perfy::ui::pages::now::POWER_NO_ESTIMATE);
        assert!(!has_value(&h, &tile_line("Reason")));
        assert!(has_value(&h, &tile_line("Graphics card")));
    }
}

/// `trace` with every sample of `metric` set to `value`.
fn with_values(
    mut trace: perfy_replay::trace::Trace,
    metric: &str,
    value: f64,
) -> perfy_replay::trace::Trace {
    let ids: Vec<perfy_model::identity::SeriesId> = trace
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

/// Absurd CPU or graphics card power (NaN, infinities, negatives, huge numbers) gives no estimate, never a number;
/// the page keeps drawing.
#[test]
fn absurd_power_readings_give_no_estimate() {
    for bad in [f64::NAN, f64::INFINITY, -50.0, 1e300] {
        for metric in ["cpu.ppt", "gpu.power.board"] {
            let mut trace = with_values(fixture_trace(), metric, bad);
            if metric == "cpu.ppt" {
                trace = with_values(trace, "cpu.power.package", bad);
            }
            let h = now_harness(trace, DARK, titanium_1000());
            assert_eq!(
                value_of(&h, TILE),
                perfy::ui::pages::now::POWER_NO_ESTIMATE,
                "{metric} = {bad}"
            );
            let reason = value_of(&h, &tile_line(REASON));
            let expected = if metric == "cpu.ppt" {
                "CPU power implausible"
            } else {
                "GPU power implausible"
            };
            assert_eq!(reason, expected, "{metric} = {bad}");
            assert!(!has_value(&h, &tile_line("CPU")), "{metric} = {bad}");
        }
    }
}

/// The number before the unit in "... mean 390 W, max ..." after `label`.
fn watts_after(text: &str, label: &str) -> f64 {
    let rest = &text[text
        .find(label)
        .unwrap_or_else(|| panic!("{label} in {text}"))
        + label.len()..];
    let number: String = rest
        .chars()
        .take_while(|c| c.is_ascii_digit() || *c == ',' || *c == '.')
        .collect();
    number
        .replace(',', ".")
        .parse()
        .unwrap_or_else(|_| panic!("{number} in {text}"))
}

/// The node of the power chart's line `part` of Measurements ("energy", "missing", "power supply", ...).
fn power_line(part: &str) -> String {
    perfy::ui::pages::history::power_node(part)
}

/// The node of the power chart's legend cell `cell` ("at cursor", "min", "mean", "max").
fn power_cell(cell: &str) -> String {
    perfy::ui::pages::history::power_cell(cell)
}

/// The node of the power chart's plot.
fn power_plot() -> String {
    format!(
        "Measurements {} chart",
        perfy::ui::pages::history::POWER_TITLE
    )
}

/// The number of charts of Measurements (their "Remove chart n" buttons; in a tall window, every chart has its node).
fn chart_count(h: &egui_kittest::Harness<'static, perfy::ui::app::App>) -> usize {
    h.query_all_by_label_contains("Remove chart").count()
}

/// Runs the frames that send a query, take its answer and draw it.
fn settle(h: &mut egui_kittest::Harness<'static, perfy::ui::app::App>) {
    for _ in 0..3 {
        h.run();
    }
}

/// Replaces the text of the field labelled `label` with `text`.
fn retype(h: &mut egui_kittest::Harness<'static, perfy::ui::app::App>, label: &str, text: &str) {
    use egui::accesskit::Role;
    h.get_by_role_and_label(Role::TextInput, label).click();
    h.run();
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::A);
    h.run();
    h.get_by_role_and_label(Role::TextInput, label)
        .type_text(text);
    h.run();
}

/// Opens the series picker from "Add series" and searches "wall power".
fn search_wall_power(h: &mut egui_kittest::Harness<'static, perfy::ui::app::App>) {
    h.get_by_label("Add series").click();
    h.run();
    h.run();
    retype(h, "Search:", "wall power");
}

/// Adds the estimated wall power chart as a user does: "Add series", the search "wall power", the entry of
/// "Power and battery", "Add 1 series".
fn add_power_chart(h: &mut egui_kittest::Harness<'static, perfy::ui::app::App>) {
    use egui::accesskit::Role;
    search_wall_power(h);
    h.get_by_role_and_label(Role::CheckBox, perfy::ui::pages::history::POWER_PICKER_NAME)
        .click();
    h.run();
    h.get_by_label("Add 1 series").click();
    settle(h);
}

/// A feed over a trace that counts the power chart's `QueryMeans` it is sent and, with `refuse`, answers each with
/// the service's refusal instead of passing it on. Measurements also asks the processors' Load as column means
/// (the overview of the whole history, item 295), and with it the memory in use and the collector's own working set
/// (the page's gaps, item 296); those queries hold nothing but series of `loads` and pass on uncounted (the power
/// chart's query holds the Load too, beside the powers).
struct MeansFeed {
    inner: perfy::ui::source::session::InlineFeed<perfy::ui::source::trace::TraceSource>,
    loads: Vec<perfy_model::identity::SeriesId>,
    sent: std::sync::Arc<std::sync::atomic::AtomicUsize>,
    refuse: bool,
    refused: Vec<u64>,
}

impl perfy::ui::source::session::Feed for MeansFeed {
    fn send(&mut self, command: perfy::ui::source::Command) {
        if let perfy::ui::source::Command::QueryMeans { request, query } = &command
            && !query.ids.iter().all(|id| self.loads.contains(id))
        {
            self.sent.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            if self.refuse {
                self.refused.push(*request);
                return;
            }
        }
        self.inner.send(command);
    }

    fn poll(&mut self) -> Vec<perfy::ui::source::Event> {
        use perfy::ui::source::{ErrorKind, Event, SourceError};
        let mut events = self.inner.poll();
        events.extend(self.refused.drain(..).map(|request| Event::SeriesMeans {
            request,
            result: Err(SourceError::new(
                ErrorKind::Server,
                "the store could not be read",
            )),
        }));
        events
    }
}

/// A harness on Measurements in a tall window over `trace` with the GPU inventory and an 80 PLUS Titanium 1000 W
/// supply (Now, which asks today's energy, is never drawn), and the count of the `QueryMeans` it sent.
fn measurements(
    trace: perfy_replay::trace::Trace,
    look: Look,
    refuse: bool,
) -> (
    egui_kittest::Harness<'static, perfy::ui::app::App>,
    std::sync::Arc<std::sync::atomic::AtomicUsize>,
) {
    let sent = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let loads = trace
        .header
        .series
        .iter()
        .filter(|s| {
            matches!(
                s.desc.key.metric.as_str(),
                "cpu.busy" | "mem.used" | "self.mem.working_set"
            )
        })
        .map(|s| s.id)
        .collect();
    let source = perfy::ui::source::trace::TraceSource::new(trace).with_inventory(gpu_inventory());
    let feed = MeansFeed {
        inner: perfy::ui::source::session::InlineFeed::new(source),
        loads,
        sent: std::sync::Arc::clone(&sent),
        refuse,
        refused: Vec::new(),
    };
    let mut app = app(Box::new(feed), look, None, None);
    app.set_power_setting(titanium_1000());
    app.page = perfy::ui::app::Page::History;
    let mut h = harness(app);
    h.run();
    tall(&mut h);
    settle(&mut h);
    (h, sent)
}

/// The number of `QueryMeans` sent so far.
fn sent_now(sent: &std::sync::atomic::AtomicUsize) -> usize {
    sent.load(std::sync::atomic::Ordering::Relaxed)
}

/// DEC-214: Measurements has no power chart by default and asks nothing for it, whatever the range; added from the
/// series picker's "Power and battery" section, it is a chart of its own after the others (the layout is custom), it
/// asks the store and shows the estimate, and the picker's entry is checked and greyed; removed, it asks nothing more.
/// In both themes.
#[test]
fn the_power_chart_is_asked_only_while_it_is_on_the_page_in_both_themes() {
    for look in [DARK, LIGHT] {
        let (mut h, sent) = measurements(fixture_trace(), look, false);
        let charts = chart_count(&h);
        assert!(charts >= 2, "{charts}");
        assert!(!has_value(&h, &power_line("energy")));
        h.get_by_label("1 h").click();
        settle(&mut h);
        assert_eq!(sent_now(&sent), 0, "no power chart, no query");
        add_power_chart(&mut h);
        assert_eq!(chart_count(&h), charts + 1);
        assert!(h.query_by_label("Search:").is_none(), "the picker closes");
        let energy = value_of(&h, &power_line("energy"));
        assert!(
            energy.starts_with("Energy over the range: ") && energy.contains("(estimated, covers "),
            "{energy}"
        );
        assert!(sent_now(&sent) > 0);
        assert_eq!(value_of(&h, "Measurements view"), "Custom charts");
        // The entry is greyed while the page shows the chart.
        search_wall_power(&mut h);
        let shown = format!(
            "{}, on the page",
            perfy::ui::pages::history::POWER_PICKER_NAME
        );
        assert!(
            h.query_by_role_and_label(egui::accesskit::Role::CheckBox, &shown)
                .is_some(),
            "{shown}"
        );
        h.get_by_label("Close window").click();
        h.run();
        h.get_by_label(&format!("Remove chart {}", charts + 1))
            .click();
        settle(&mut h);
        let after = sent_now(&sent);
        h.get_by_label("6 h").click();
        settle(&mut h);
        assert_eq!(sent_now(&sent), after, "removed, no query");
        assert!(!has_value(&h, &power_line("energy")));
    }
}

/// DEC-214: with a power supply set, a click on Now's tile opens Measurements on the power chart, added after the
/// charts. The chart derives the wall power of the range from the stored inputs' column means: the energy of the
/// range, and in its legend table a mean that agrees with Now's 15-minute mean from the live ring (two separate paths
/// over the same samples, within 3 %), with the minimum and maximum in watts. In both themes.
#[test]
fn the_power_chart_derives_the_estimated_power_of_the_range_in_both_themes() {
    for look in [DARK, LIGHT] {
        let mut h = now_harness(fixture_trace(), look, titanium_1000());
        let live = value_of(&h, &format!("{TILE}: 15 min"));
        h.get_by_label(perfy::ui::pages::now::POWER_OPEN_HISTORY)
            .click();
        settle(&mut h);
        assert_eq!(h.state().page, perfy::ui::app::Page::History);
        tall(&mut h);
        let energy = value_of(&h, &power_line("energy"));
        assert!(
            energy.starts_with("Energy over the range: ") && energy.contains("(estimated, covers "),
            "{energy}"
        );
        let mean = value_of(&h, &power_cell("mean"));
        let (a, b) = (
            watts_after(&live, "mean "),
            watts_after(&format!("mean {mean}"), "mean "),
        );
        assert!(
            (a - b).abs() <= a * 0.03,
            "Now {live} / Measurements {mean}"
        );
        for cell in ["min", "max"] {
            let v = value_of(&h, &power_cell(cell));
            assert!(v.ends_with("\u{a0}W"), "{cell}: {v}");
        }
        // The fixture's graphics card series start one column after the CPU's: at most that column has no estimate,
        // for the time the CPU samples in it cover (POWER-COVERAGE: at most the 10 s column).
        if has_value(&h, &power_line("missing")) {
            let missing = value_of(&h, &power_line("missing"));
            assert!(missing.contains("\u{a0}s of it: "), "{missing}");
            assert!(
                watts_after(&missing, "No estimate for ") <= 10.0,
                "{missing}"
            );
        }
        // A range within one local day has no fold of the energy per day.
        assert!(
            h.query_by_label(perfy::ui::pages::history::POWER_DAYS)
                .is_none()
        );
        // A second click keeps one power chart.
        let charts = chart_count(&h);
        h.state_mut().open_power_chart();
        settle(&mut h);
        assert_eq!(chart_count(&h), charts);
    }
}

/// Item 220, DEC-214: without a power supply the chart estimates with an assumed one, says so under the chart and
/// links to Settings; without the agent the card's power is missing: no estimate, the card named, dashes in the
/// legend table.
#[test]
fn the_power_chart_says_what_it_needs() {
    let mut h = now_harness(fixture_trace(), DARK, PowerSetting::default());
    h.state_mut().open_power_chart();
    settle(&mut h);
    tall(&mut h);
    let assumed = value_of(&h, &power_line("power supply"));
    assert!(
        assumed.starts_with("Assumed power supply: 750"),
        "{assumed}"
    );
    // AccessKit sees a link, not a label: egui's text selection gave links the role of a label (`widgets::link`).
    h.get_by_role_and_label(
        egui::accesskit::Role::Link,
        perfy::ui::pages::history::POWER_CHOOSE_LINK,
    )
    .click();
    h.run();
    assert_eq!(h.state().page, perfy::ui::app::Page::Settings);
    let (mut h, _) = measurements(trace(), DARK, false);
    h.state_mut().open_power_chart();
    settle(&mut h);
    let missing = value_of(&h, &power_line("missing"));
    assert!(
        missing.contains("the board power of AMD Radeon RX 9070 is not read"),
        "{missing}"
    );
    assert_eq!(
        value_of(&h, &power_line("estimate")),
        "No estimate in this range"
    );
    assert_eq!(value_of(&h, &power_cell("mean")), "\u{2013}");
    assert!(
        !has_value(&h, &power_line("power supply")),
        "a supply is set"
    );
}

/// AGENTS.md section 15: on a PC without a CPU power reading the chart says why in its place and asks nothing; a
/// refused query is a notice in its place; the other charts keep drawing.
#[test]
fn the_power_chart_says_why_it_has_no_estimate_and_the_others_draw() {
    let mut no_cpu_power = fixture_trace();
    let gone: Vec<perfy_model::identity::SeriesId> = no_cpu_power
        .header
        .series
        .iter()
        .filter(|s| matches!(s.desc.key.metric.as_str(), "cpu.ppt" | "cpu.power.package"))
        .map(|s| s.id)
        .collect();
    no_cpu_power.header.series.retain(|s| !gone.contains(&s.id));
    for frame in &mut no_cpu_power.frames {
        frame.samples.retain(|(id, _)| !gone.contains(id));
    }
    let (mut h, sent) = measurements(no_cpu_power, DARK, false);
    h.state_mut().open_power_chart();
    settle(&mut h);
    assert_eq!(
        value_of(&h, &power_line("state")),
        "No estimate: Perfy has no CPU power reading on this PC (it needs the CPU's energy meter or the Ryzen \
         Master SDK)"
    );
    assert_eq!(sent_now(&sent), 0);
    assert!(has_value(&h, "Measurements CPU temperatures chart"));
    let (mut h, sent) = measurements(fixture_trace(), LIGHT, true);
    h.state_mut().open_power_chart();
    settle(&mut h);
    assert!(sent_now(&sent) > 0);
    assert_eq!(
        value_of(&h, &power_line("error")),
        "This chart could not be loaded: the store could not be read"
    );
    assert!(!has_value(&h, &power_line("energy")));
    assert!(has_value(&h, "Measurements CPU temperatures chart"));
}

/// DEC-214: the power chart is a chart of the list: its header has the sizes, the collapse, the moves and "Remove
/// chart n", and no "+ Series", rename, duplicate or sources item; its plot starts and ends at the x of the other
/// charts (one time axis, the axis widths of the page); collapsed, it shows its cursor row; moved up, it keeps its
/// header. In both themes.
#[test]
fn the_power_chart_is_sized_collapsed_and_moved_like_any_chart_in_both_themes() {
    use perfy::ui::pages::history::plot_id;
    for look in [DARK, LIGHT] {
        let (mut h, _) = measurements(fixture_trace(), look, false);
        h.state_mut().open_power_chart();
        settle(&mut h);
        let n = chart_count(&h);
        assert!(
            h.query_by_label(&format!("Add series to chart {n}"))
                .is_none()
        );
        assert!(h.query_by_label("Add series to chart 1").is_some());
        let frame = |h: &egui_kittest::Harness<'static, perfy::ui::app::App>, i: usize| {
            *egui_plot::PlotMemory::load(&h.ctx, plot_id(i))
                .expect("plot memory")
                .transform()
                .frame()
        };
        let (power, other) = (frame(&h, n - 1), frame(&h, n - 2));
        assert!(
            (power.left() - other.left()).abs() < 0.5
                && (power.right() - other.right()).abs() < 0.5,
            "{power:?} {other:?}"
        );
        assert!(h.get_by_label(&power_plot()).rect().contains_rect(power));
        // Above 1 500 points the legend tables stand beside the charts: the plots keep one column.
        h.set_size(egui::vec2(2213.0, 8000.0));
        settle(&mut h);
        let (wide, beside) = (frame(&h, n - 1), frame(&h, n - 2));
        assert!(
            (wide.left() - beside.left()).abs() < 0.5
                && (wide.right() - beside.right()).abs() < 0.5,
            "{wide:?} {beside:?}"
        );
        assert!(wide.width() < 2213.0 - 600.0, "a table beside: {wide:?}");
        h.set_size(egui::vec2(SIZE[0], 8000.0));
        settle(&mut h);
        // The legend table's check box hides and shows the line, as on the other charts.
        let show = format!("Show {}", perfy::ui::pages::history::POWER_ROW);
        let toggled = |h: &egui_kittest::Harness<'static, perfy::ui::app::App>| {
            use egui_kittest::kittest::NodeT;
            h.get_by_role_and_label(egui::accesskit::Role::CheckBox, &show)
                .accesskit_node()
                .toggled()
        };
        assert_eq!(toggled(&h), Some(egui::accesskit::Toggled::True));
        for expected in [
            egui::accesskit::Toggled::False,
            egui::accesskit::Toggled::True,
        ] {
            h.get_by_role_and_label(egui::accesskit::Role::CheckBox, &show)
                .click();
            settle(&mut h);
            assert_eq!(toggled(&h), Some(expected));
        }
        h.get_by_label(&format!("Chart {n} size L")).click();
        settle(&mut h);
        assert!(frame(&h, n - 1).height() > power.height() + 50.0);
        h.get_by_label(&format!("Chart {n} menu")).click();
        h.run();
        for gone in [
            "Rename chart",
            "Duplicate chart",
            "Show all sources in chart",
        ] {
            assert!(h.query_by_label(&format!("{gone} {n}")).is_none(), "{gone}");
        }
        h.get_by_label(&format!("Move chart {n} up")).click();
        settle(&mut h);
        let m = n - 1;
        assert!(
            h.query_by_label(&format!("Add series to chart {m}"))
                .is_none()
        );
        assert!(
            h.query_by_label(&format!("Add series to chart {n}"))
                .is_some()
        );
        h.get_by_label(&format!("Chart {m} menu")).click();
        h.run();
        h.get_by_label(&format!("Collapse chart {m}")).click();
        settle(&mut h);
        // "Last: ..." without a cursor; "At <time>: ..." when the pointer, left where the layout moved, held one.
        let row = value_of(&h, &power_line("cursor row"));
        assert!(
            (row.starts_with("Last: ") || row.starts_with("At "))
                && row.contains(": Wall power (estimated) "),
            "{row}"
        );
        assert!(!has_value(&h, &power_line("energy")));
        assert!(h.query_by_label(&power_plot()).is_none());
    }
}

/// DEC-214, BC-305: in the narrowest window (640 points) the power chart's plot, legend table and notes fit, with no
/// overlap and nothing past the window, in both themes.
#[test]
fn the_power_chart_fits_the_narrowest_window_in_both_themes() {
    for look in [DARK, LIGHT] {
        let (mut h, _) = measurements(fixture_trace(), look, false);
        h.state_mut().open_power_chart();
        settle(&mut h);
        h.set_size(egui::vec2(640.0, SIZE[1]));
        h.run_steps(3);
        h.get_by_label(&power_line("energy")).scroll_to_me();
        h.run_steps(3);
        for cell in ["at cursor", "max"] {
            assert!(has_value(&h, &power_cell(cell)), "{cell}");
        }
        assert!(has_value(&h, &power_line("energy")));
        let faults = common::layout::faults(&h);
        assert!(faults.is_empty(), "{faults:#?}");
    }
}

/// BC-600: the cells of the power chart's legend table keep their place while the value at the cursor appears and
/// changes with the pointer on the plot.
#[test]
fn the_power_legend_keeps_its_shape_as_the_cursor_moves() {
    let (mut h, _) = measurements(fixture_trace(), DARK, false);
    h.state_mut().open_power_chart();
    settle(&mut h);
    let cells = |h: &egui_kittest::Harness<'static, perfy::ui::app::App>| {
        ["at cursor", "min", "mean", "max"].map(|c| h.get_by_label(&power_cell(c)).rect())
    };
    let before = cells(&h);
    assert_eq!(value_of(&h, &power_cell("at cursor")), "\u{2013}");
    let plot = h.get_by_label(&power_plot()).rect();
    for share in [0.4, 0.8] {
        let at = egui::pos2(plot.left() + plot.width() * share, plot.center().y);
        h.event(egui::Event::PointerMoved(at));
        h.run_steps(2);
        assert_ne!(
            value_of(&h, &power_cell("at cursor")),
            "\u{2013}",
            "{share}"
        );
        for (b, a) in before.iter().zip(cells(&h)) {
            assert!(
                (b.right() - a.right()).abs() < 0.5 && (b.top() - a.top()).abs() < 0.5,
                "{share}: {b:?} {a:?}"
            );
        }
    }
}

/// DEC-214: a page whose only chart is the power chart shows it over the page range, with the range line, in both
/// themes.
#[test]
fn a_page_of_the_power_chart_alone_shows_it_in_both_themes() {
    for look in [DARK, LIGHT] {
        let (h, _) = power_alone(look);
        assert!(has_value(&h, "Measurements range"));
        let energy = value_of(&h, &power_line("energy"));
        assert!(energy.starts_with("Energy over the range: "), "{energy}");
        assert!(h.query_by_label(&power_plot()).is_some());
    }
}

/// A harness on Measurements whose only chart is the power chart, as in
/// [`a_page_of_the_power_chart_alone_shows_it_in_both_themes`], and the count of the `QueryMeans` it sent.
fn power_alone(
    look: Look,
) -> (
    egui_kittest::Harness<'static, perfy::ui::app::App>,
    std::sync::Arc<std::sync::atomic::AtomicUsize>,
) {
    let (mut h, sent) = measurements(fixture_trace(), look, false);
    while h.query_by_label("Remove chart 1").is_some() {
        h.get_by_label("Remove chart 1").click();
        h.run();
    }
    h.state_mut().open_power_chart();
    settle(&mut h);
    assert_eq!(chart_count(&h), 1);
    (h, sent)
}

/// DEC-214, BC-2964: "All" on a page whose only chart is the power chart narrows to the span of its estimate, as it
/// narrows the series charts to their data: under 2 minutes of the 90 s trace (the estimate starts with the graphics
/// card's series), not the year "All" first looks back over (the fitting passes read only the series answers, so the
/// page kept 366 days of hourly columns with the data in a sliver). The passes end: once the range is set, nothing
/// more is asked. In both themes.
#[test]
fn all_narrows_a_page_of_the_power_chart_alone_to_its_estimate_in_both_themes() {
    for look in [DARK, LIGHT] {
        let (mut h, sent) = power_alone(look);
        h.get_by_label("All").click();
        for _ in 0..4 {
            settle(&mut h);
        }
        let range = value_of(&h, "Measurements range");
        assert!(range.contains("(1\u{a0}min"), "{range}");
        let asked = sent_now(&sent);
        settle(&mut h);
        assert_eq!(sent_now(&sent), asked, "the passes end");
        let energy = value_of(&h, &power_line("energy"));
        assert!(energy.starts_with("Energy over the range: "), "{energy}");
    }
}

/// BC-221, BC-2964: "Refresh" asks the power chart again on a range that has not moved (a preset that does not
/// follow live data, then a span), as it queries the series charts: its query, keyed by its columns, had been
/// answered, so nothing was sent. In both themes.
#[test]
fn refresh_asks_the_power_chart_again_on_an_unchanged_range_in_both_themes() {
    for look in [DARK, LIGHT] {
        let (mut h, sent) = measurements(fixture_trace(), look, false);
        h.state_mut().open_power_chart();
        settle(&mut h);
        for step in ["7 days", "Earlier"] {
            h.get_by_label(step).click();
            settle(&mut h);
            let before = sent_now(&sent);
            h.get_by_label("Refresh").click();
            settle(&mut h);
            assert_eq!(sent_now(&sent), before + 1, "{step}");
        }
    }
}

/// 100 s of a CPU package at 60 W and 40 % Load, sampled each second, without the PPT samples of seconds 40 to 59.
fn package_trace_with_a_hole() -> perfy_replay::trace::Trace {
    use perfy_model::identity::EntityKey;
    use perfy_model::metrics::desc;
    use perfy_model::time::Timestamp;
    use perfy_replay::scenario::{ScenarioBuilder, Signal};
    let end = fixture_trace().frames.last().expect("frames").tick;
    let start = Timestamp::from_micros((end.micros() / 1_000_000 - 100) * 1_000_000);
    let group = perfy_model::frame::GroupId(7);
    let mut b = ScenarioBuilder::new("ui_power_gaps", "one package", start, 100).expect("scenario");
    b.group(group, 1_000_000).expect("group");
    let package = EntityKey::cpu_package(0);
    for (metric, source, value) in [("cpu.ppt", "rmsdk", 60.0), ("cpu.busy", "pdh-cpu", 0.4)] {
        b.series(
            group,
            desc(metric, package.clone(), source).expect("catalogued"),
            Signal::constant(value),
        )
        .expect("series");
    }
    let mut trace = b.build().expect("trace");
    let ppt = trace
        .header
        .series
        .iter()
        .find(|s| s.desc.key.metric.as_str() == "cpu.ppt")
        .expect("cpu.ppt")
        .id;
    for frame in &mut trace.frames {
        if (40..60).contains(&((frame.tick.micros() - start.micros()) / 1_000_000)) {
            frame.samples.retain(|(id, _)| *id != ppt);
        }
    }
    trace
}

/// Item 294 with item 296 (CH14, E5 of the 2026-11-16 review note): the power chart's gap line, like every chart's,
/// is shown only where it says something the status line's count of the page's gaps does not. Over 100 s of a
/// package whose power misses 20 s: on "7 days" the hole is inside the power chart's columns, and its gaps read as
/// the page's (the days before the samples), so it has no line; on "15 min", in columns of 10 s, its line counts the
/// hole too, and the page's line stays as it was. In both themes. Before, the power chart repeated the page's line.
#[test]
fn the_power_chart_gap_line_shows_only_where_it_differs_from_the_page_in_both_themes() {
    let line = format!(
        "Measurements {}: gaps",
        perfy::ui::pages::history::POWER_TITLE
    );
    for look in [DARK, LIGHT] {
        let source = perfy::ui::source::trace::TraceSource::new(package_trace_with_a_hole());
        let feed = perfy::ui::source::session::InlineFeed::new(source);
        let mut app = app(Box::new(feed), look, None, None);
        app.set_power_setting(titanium_1000());
        app.page = perfy::ui::app::Page::History;
        let mut h = harness(app);
        h.run();
        tall(&mut h);
        settle(&mut h);
        h.state_mut().open_power_chart();
        settle(&mut h);
        for (range, chart) in [
            ("7 days", None),
            ("15 min", Some("Gaps in range: 2 no data (")),
        ] {
            h.get_by_label(range).click();
            settle(&mut h);
            let energy = value_of(&h, &power_line("energy"));
            assert!(
                energy.starts_with("Energy over the range: "),
                "{range}: {energy}"
            );
            let page = value_of(&h, perfy::ui::pages::history::GAPS_NAME);
            assert!(
                page.starts_with("Gaps in range: 1 no data ("),
                "{range}: {page}"
            );
            match chart {
                None => assert!(
                    !has_value(&h, &line),
                    "{range}: {} beside {page}",
                    value_of(&h, &line)
                ),
                Some(start) => {
                    let text = value_of(&h, &line);
                    assert!(text.starts_with(start), "{range}: {text}");
                }
            }
        }
    }
}

/// DEC-214: an open "Power (estimated)" section stored by an earlier version (`[sections] history_power = true`)
/// becomes one power chart after the charts; its key is no longer written, and the next session shows the chart
/// once, from the stored charts. A closed section adds nothing. In both themes.
#[test]
fn an_open_power_section_becomes_one_power_chart_once_in_both_themes() {
    for (look, section) in [(DARK, true), (LIGHT, true), (DARK, false)] {
        let dir = TempDir::new("power-section");
        let path = dir.0.join("Perfy").join("ui.toml");
        std::fs::create_dir_all(path.parent().expect("folder")).expect("folder");
        std::fs::write(&path, format!("[sections]\nhistory_power = {section}\n"))
            .expect("stored view");
        let new = || {
            let source = perfy::ui::source::trace::TraceSource::new(fixture_trace())
                .with_inventory(gpu_inventory());
            let feed = Box::new(perfy::ui::source::session::InlineFeed::new(source));
            let mut h = harness(app(feed, look, Some(PrefsStore::at(&path)), None));
            h.run();
            open(&mut h, "Measurements");
            tall(&mut h);
            settle(&mut h);
            h
        };
        let mut h = new();
        let plots = |h: &egui_kittest::Harness<'static, perfy::ui::app::App>| {
            h.query_all_by_label(&power_plot()).count()
        };
        assert_eq!(plots(&h), usize::from(section), "{section}");
        h.state_mut().save_view();
        let text = std::fs::read_to_string(&path).expect("preferences written");
        assert!(!text.contains("history_power"), "{text}");
        assert_eq!(
            text.contains("\"power.wall window estimate\""),
            section,
            "{text}"
        );
        let h = new();
        assert_eq!(plots(&h), usize::from(section), "{section}: once");
    }
}

/// DEC-214: the power chart is stored with the charts, in its place, as one reserved key: the next session shows it
/// there; an earlier version, which resolves the stored charts by series key (`resolve_charts`), drops it as a chart
/// whose series are gone and keeps the others, and the file reads without a note.
#[test]
fn the_power_chart_is_stored_in_its_place_and_an_earlier_version_drops_it() {
    use perfy::ui::app::{resolve_charts, resolve_layout};
    let dir = TempDir::new("power-chart");
    let path = dir.0.join("Perfy").join("ui.toml");
    let new = || {
        let source = perfy::ui::source::trace::TraceSource::new(fixture_trace())
            .with_inventory(gpu_inventory());
        let feed = Box::new(perfy::ui::source::session::InlineFeed::new(source));
        let mut h = harness(app(feed, DARK, Some(PrefsStore::at(&path)), None));
        h.run();
        open(&mut h, "Measurements");
        tall(&mut h);
        settle(&mut h);
        h
    };
    let mut h = new();
    let charts = chart_count(&h);
    add_power_chart(&mut h);
    let n = charts + 1;
    h.get_by_label(&format!("Chart {n} menu")).click();
    h.run();
    h.get_by_label(&format!("Move chart {n} up")).click();
    settle(&mut h);
    h.state_mut().save_view();
    let text = std::fs::read_to_string(&path).expect("preferences written");
    // Item 298: the list starts with the Bottlenecks lanes item, stored as its own reserved key.
    assert!(
        text.contains(&format!(
            "chart_{charts} = [\"power.wall window estimate\"]"
        )),
        "{text}"
    );
    let (_, view, note) = PrefsStore::at(&path).load();
    assert_eq!(note, None);
    let stored = view.history.charts.expect("charts stored");
    let trace = fixture_trace();
    let keys = || trace.header.series.iter().map(|s| (s.id, &s.desc.key));
    assert_eq!(resolve_charts(&stored, keys()).len(), charts, "dropped");
    let layout = resolve_layout(&stored, keys());
    assert_eq!(layout.len(), charts + 2);
    assert!(layout[0].is_lanes(), "{layout:?}");
    assert!(layout[charts].is_power(), "{layout:?}");
    let h = new();
    assert_eq!(chart_count(&h), charts + 1);
    assert!(
        h.query_by_label(&format!("Add series to chart {}", charts))
            .is_none(),
        "the power chart in its place"
    );
}

/// Hostile series (absurd values, any subset of the series, unknown entities) never break Now or the power chart of
/// Measurements: each page draws, with an estimate or a "No estimate" sentence (AGENTS.md section 15).
#[test]
fn hostile_series_never_break_the_power_views() {
    use perfy::ui::app::Page;
    perfy_testkit::check("power-hostile-data", 8, |rng, case| {
        let trace = common::hostile::trace(rng, fixture_trace());
        let mut h = now_harness(trace, DARK, titanium_1000());
        h.state_mut().open_power_chart();
        for page in [Page::Now, Page::History] {
            h.state_mut().page = page;
            settle(&mut h);
            // Item 298: the page's own fault and those of its parts (the lanes item).
            if let Some((_, f)) = h.state().faults_on(page).first() {
                return Err(format!("case {case}: {}: {}", page.title(), f.message));
            }
        }
        Ok(())
    });
}

/// One session over the whole trace, and the reply that lists it.
fn session_over(trace: &perfy_replay::trace::Trace) -> perfy_wire::sessions::SessionsReply {
    use perfy_wire::sessions::{SessionSummary, SessionsReply};
    let (start, end) = (
        trace.frames.first().expect("frames").tick,
        trace.frames.last().expect("frames").tick,
    );
    let seconds = u32::try_from(end.micros_since(start) / 1_000_000).unwrap_or(0);
    SessionsReply {
        from: start,
        to: end,
        workload: None,
        sessions: vec![SessionSummary {
            start,
            end,
            workload: 2,
            seconds,
            states: Vec::new(),
            limiters: Vec::new(),
            peaks: Vec::new(),
            top: Vec::new(),
            fps_p50: None,
            fps_p1: None,
        }],
        sessions_left_out: 0,
        events: Vec::new(),
        events_left_out: 0,
        notes: Vec::new(),
    }
}

/// An opened session asks its inputs' column means over its span and shows its estimated energy, mean wall power
/// and covered time; without a power supply it says where to set one.
#[test]
fn an_opened_session_shows_its_estimated_energy_in_both_themes() {
    use egui_kittest::kittest::NodeT;
    for (look, setting) in [
        (DARK, titanium_1000()),
        (LIGHT, titanium_1000()),
        (DARK, PowerSetting::default()),
    ] {
        let trace = fixture_trace();
        let reply = session_over(&trace);
        let source = perfy::ui::source::trace::TraceSource::new(trace)
            .with_inventory(gpu_inventory())
            .with_sessions(reply);
        let mut h = source_harness(source, look);
        h.state_mut().set_power_setting(setting.clone());
        open(&mut h, "Sessions & events");
        h.run();
        tall(&mut h);
        let heading = h
            .get_all_by(|n| n.label().is_some_and(|l| l.starts_with("Gaming \u{b7} ")))
            .next()
            .and_then(|n| n.accesskit_node().label())
            .expect("the session's heading");
        h.get_by_label(&heading).click();
        for _ in 0..3 {
            h.run();
        }
        let energy = value_of(&h, "Session 1 energy");
        // Item 220: an assumed supply gives the energy too, and says so.
        if setting.psu == PsuChoice::NotSet {
            assert!(energy.contains("assumed power supply: 750"), "{energy}");
        }
        assert!(energy.starts_with("Energy (estimated): "), "{energy}");
        assert!(energy.contains(" at the wall (covers "), "{energy}");
        assert!(!energy.contains("none for this session"), "{energy}");
    }
}

/// Without the agent an opened session names the card whose power is missing, and gives no energy.
#[test]
fn an_opened_session_without_the_card_power_names_it() {
    use egui_kittest::kittest::NodeT;
    let trace = trace();
    let reply = session_over(&trace);
    let source = perfy::ui::source::trace::TraceSource::new(trace)
        .with_inventory(gpu_inventory())
        .with_sessions(reply);
    let mut h = source_harness(source, DARK);
    h.state_mut().set_power_setting(titanium_1000());
    open(&mut h, "Sessions & events");
    h.run();
    tall(&mut h);
    let heading = h
        .get_all_by(|n| n.label().is_some_and(|l| l.starts_with("Gaming \u{b7} ")))
        .next()
        .and_then(|n| n.accesskit_node().label())
        .expect("the session's heading");
    h.get_by_label(&heading).click();
    for _ in 0..3 {
        h.run();
    }
    let energy = value_of(&h, "Session 1 energy");
    assert_eq!(
        energy,
        "Energy (estimated): none for this session: the board power of AMD Radeon RX 9070 is not read (the \
         Perfy agent reads it through the AMD or NVIDIA graphics driver; About, Sources shows their state)"
    );
}

/// LC-15: in the first seconds of a connection (the window waits for current data) the tile reads as the others:
/// a dash for the headline and for each part, never "No estimate" with a reason about a CPU power that is only not
/// there yet, and with the lines it has with values, so that its row and the page below do not move.
#[test]
fn the_tile_keeps_its_lines_while_the_window_waits_for_current_data() {
    use perfy::ui::source::Event;
    for look in [DARK, LIGHT] {
        let mut h = now_harness(fixture_trace(), look, titanium_1000());
        let tile_of = |h: &egui_kittest::Harness<'static, perfy::ui::app::App>| {
            let app = h.state();
            perfy::ui::pages::now::power_summary(
                &app.model,
                app.profile(),
                &titanium_1000(),
                &perfy::ui::power::Asked::default(),
            )
        };
        let names = |t: &perfy::ui::widgets::tile::Tile| -> Vec<(String, usize)> {
            t.secondary
                .iter()
                .map(|s| (s.name.clone(), s.lines))
                .collect()
        };
        let normal = tile_of(&h);
        assert!(normal.value.ends_with('W'), "{}", normal.value);
        // A reconnection: the model waits for the data of the new connection.
        h.state_mut().model.apply(Event::Connecting);
        assert!(h.state().model.waiting_for_data());
        let waiting = tile_of(&h);
        assert_eq!(waiting.value, "\u{2013}");
        assert_eq!(names(&waiting), names(&normal), "the same lines");
        for line in &waiting.secondary {
            if line.name != "Energy today" {
                assert!(
                    line.text.ends_with('\u{2013}'),
                    "{}: {}",
                    line.name,
                    line.text
                );
            }
        }
        let all: String = waiting.secondary.iter().map(|s| s.text.clone()).collect();
        assert!(
            !all.contains("no value") && !all.contains("No estimate"),
            "{all}"
        );
    }
}

/// CP2-11, BC-1504: a PC without a CPU power reading is told what brings it, by its CPU: the energy meter on Intel,
/// the energy meter or the Ryzen Master SDK (AMD's) elsewhere, in both themes. On Intel it named the SDK too.
#[test]
fn a_missing_cpu_power_names_the_sdk_on_amd_only_in_both_themes() {
    let mut no_cpu_power = fixture_trace();
    let gone: Vec<perfy_model::identity::SeriesId> = no_cpu_power
        .header
        .series
        .iter()
        .filter(|s| matches!(s.desc.key.metric.as_str(), "cpu.ppt" | "cpu.power.package"))
        .map(|s| s.id)
        .collect();
    assert!(!gone.is_empty(), "the fixture has a CPU power series");
    no_cpu_power.header.series.retain(|s| !gone.contains(&s.id));
    for frame in &mut no_cpu_power.frames {
        frame.samples.retain(|(id, _)| !gone.contains(id));
    }
    for (vendor, needs) in [
        ("GenuineIntel", "(it needs the CPU's energy meter)"),
        (
            "AuthenticAMD",
            "(it needs the CPU's energy meter or the Ryzen Master SDK)",
        ),
    ] {
        for look in [DARK, LIGHT] {
            let mut h = now_harness_with(
                no_cpu_power.clone(),
                look,
                titanium_1000(),
                inventory(&[
                    ("gpu.0.device", "1002:7550"),
                    ("gpu.0.name", "AMD Radeon RX 9070"),
                    ("gpu.0.kind", "discrete"),
                    ("cpu.vendor", vendor),
                ]),
            );
            // Item 620: the tile's line is short; the hover text says what brings the reading.
            assert_eq!(
                value_of(&h, &tile_line(REASON)),
                "CPU power not read",
                "{vendor}"
            );
            let hover = shown_hover(&mut h);
            assert!(
                hover.ends_with(&format!(
                    "\nPerfy has no CPU power reading on this PC {needs}."
                )),
                "{vendor}: {hover}"
            );
        }
    }
}

/// `trace` without the series of `metrics`, in the header and in every frame: no source reads them.
fn without_series(
    mut trace: perfy_replay::trace::Trace,
    metrics: &[&str],
) -> perfy_replay::trace::Trace {
    let gone: Vec<perfy_model::identity::SeriesId> = trace
        .header
        .series
        .iter()
        .filter(|s| metrics.contains(&s.desc.key.metric.as_str()))
        .map(|s| s.id)
        .collect();
    assert!(!gone.is_empty(), "the trace has {metrics:?}");
    trace.header.series.retain(|s| !gone.contains(&s.id));
    for frame in &mut trace.frames {
        frame.samples.retain(|(id, _)| !gone.contains(id));
    }
    trace
}

/// `trace` with no value in any sample of `metrics`: their series are known, but have no reading.
fn without_values(
    mut trace: perfy_replay::trace::Trace,
    metrics: &[&str],
) -> perfy_replay::trace::Trace {
    let ids: Vec<perfy_model::identity::SeriesId> = trace
        .header
        .series
        .iter()
        .filter(|s| metrics.contains(&s.desc.key.metric.as_str()))
        .map(|s| s.id)
        .collect();
    assert!(!ids.is_empty(), "the trace has {metrics:?}");
    for frame in &mut trace.frames {
        for (id, sample) in &mut frame.samples {
            if ids.contains(id) {
                sample.value = None;
            }
        }
    }
    trace
}

/// The status of a session without the Perfy agent: the collector runs and reports that no agent serves this
/// session, so ADLX is unavailable.
fn no_agent_status() -> perfy_wire::ui::StatusReply {
    use perfy_model::status::{ReasonCode, SourceStatus};
    perfy_wire::ui::StatusReply {
        state: perfy_wire::ui::ServiceState::Running,
        config_error: false,
        no_agent_in_session: true,
        sources: vec![perfy_wire::ui::SourceEntry {
            source: perfy_model::identity::SourceName::new("adlx").expect("a name"),
            status: SourceStatus::Unavailable {
                reason: ReasonCode::NoAgentInSession,
                detail: String::new(),
            },
        }],
    }
}

/// A harness on Now over `trace` with the GPU inventory, `status` when given (else the trace's own: every source Ok,
/// an agent in the session) and `setting`, `width` points wide at the text size `size`.
fn reason_harness(
    (trace, status): (
        perfy_replay::trace::Trace,
        Option<perfy_wire::ui::StatusReply>,
    ),
    look: Look,
    setting: PowerSetting,
    (width, size): (f32, perfy::ui::prefs::TextSize),
) -> egui_kittest::Harness<'static, perfy::ui::app::App> {
    let mut source =
        perfy::ui::source::trace::TraceSource::new(trace).with_inventory(gpu_inventory());
    if let Some(status) = status {
        source = source.with_status(status);
    }
    let mut h = source_harness(source, look);
    h.state_mut().set_power_setting(setting);
    h.state_mut().set_text_size(size);
    // The text size applies first, so that the window keeps `width` points of layout, as the window does at its
    // minimum size at every text size (PG-08).
    h.run();
    h.set_size(egui::vec2(width, 1400.0));
    for _ in 0..3 {
        h.run();
    }
    h
}

/// The tile's lines as AccessKit gives them: its headline, then the value of each of its lines, without the chart,
/// its statistics and its top.
fn visible_lines(h: &egui_kittest::Harness<'static, perfy::ui::app::App>) -> Vec<String> {
    use egui_kittest::kittest::NodeT;
    use perfy::ui::widgets::tile;
    let title = perfy::ui::pages::now::POWER_TITLE;
    let skip = [
        tile::chart_name(title),
        tile::trend_name(title),
        tile::corner_name(title),
    ];
    let mut lines = vec![value_of(h, TILE)];
    lines.extend(
        h.query_all_by_role(egui::accesskit::Role::Unknown)
            .filter_map(|n| {
                let node = n.accesskit_node();
                let label = node.label()?;
                (label.starts_with(&format!("{TILE}: ")) && !skip.contains(&label))
                    .then(|| node.value())
                    .flatten()
            }),
    );
    lines
}

/// The cases of a missing input: what the trace and the status give, and the tile's line under "No estimate".
fn missing_cases() -> Vec<(
    &'static str,
    perfy_replay::trace::Trace,
    Option<perfy_wire::ui::StatusReply>,
    &'static str,
)> {
    vec![
        (
            "no agent",
            trace(),
            Some(no_agent_status()),
            "Needs the Perfy agent",
        ),
        ("no board power series", trace(), None, "GPU power not read"),
        (
            "no board power value",
            without_values(fixture_trace(), &["gpu.power.board"]),
            None,
            "No GPU power reading",
        ),
        (
            "no CPU power series",
            without_series(fixture_trace(), &["cpu.ppt", "cpu.power.package"]),
            None,
            "CPU power not read",
        ),
        (
            "no CPU power value",
            without_values(fixture_trace(), &["cpu.ppt", "cpu.power.package"]),
            None,
            "No CPU power reading",
        ),
        (
            "implausible CPU power",
            with_values(
                with_values(fixture_trace(), "cpu.ppt", -50.0),
                "cpu.power.package",
                -50.0,
            ),
            None,
            "CPU power implausible",
        ),
        (
            "implausible board power",
            with_values(fixture_trace(), "gpu.power.board", -50.0),
            None,
            "GPU power implausible",
        ),
    ]
}

/// Item 620 (A-03, BC-3828): with no Perfy agent in the session and no power supply chosen, the tile's lines are
/// "No estimate" and why, the agent, under Now's no-agent banner and its Start button; the hover text holds the full
/// reason, with the card's name, then the power supply hint. The lines were "No estimate" and the hint, a step that
/// gives no estimate. The click still opens Settings, Power supply. Both themes.
#[test]
fn without_the_agent_the_tile_says_the_gpu_power_needs_it_in_both_themes() {
    use perfy::ui::prefs::TextSize;
    for look in [DARK, LIGHT] {
        let mut h = reason_harness(
            (trace(), Some(no_agent_status())),
            look,
            PowerSetting::default(),
            (1280.0, TextSize::Normal),
        );
        assert_eq!(visible_lines(&h), ["No estimate", "Needs the Perfy agent"]);
        assert!(has_value(&h, "No agent"), "the banner above the tiles");
        assert!(
            h.query_by_label(perfy::ui::pages::sensors::START_AGENT)
                .is_some(),
            "the banner's Start button"
        );
        let hover = shown_hover(&mut h);
        assert!(
            hover.ends_with(
                "\nThe board power of AMD Radeon RX 9070 is not read (the Perfy agent reads it through the AMD or \
                 NVIDIA graphics driver; About, Sources shows their state).\nChoose your power supply in Settings."
            ),
            "{hover}"
        );
        h.get_by_label(perfy::ui::pages::now::POWER_OPEN_SETTINGS)
            .click();
        h.run();
        assert_eq!(h.state().page, perfy::ui::app::Page::Settings);
    }
}

/// Item 620 (BC-3828): with no Perfy agent in the session, a discrete card of a vendor the agent has no source for
/// (an Intel card, PCI vendor 8086) reads "GPU power not read", not "Needs the Perfy agent": starting the agent would
/// not bring its board power. The hover text still holds the full reason, then the supply hint. Both themes.
#[test]
fn without_the_agent_a_card_it_cannot_read_is_not_said_to_need_it_in_both_themes() {
    // The committed trace's discrete card, given an Intel PCI id (its series keep their values).
    let mut intel = trace();
    let mut renamed = 0;
    for s in &mut intel.header.series {
        let key = s.desc.key.entity.as_str();
        if key.contains("VEN_1002&DEV_7550") {
            let new = key.replace("VEN_1002&DEV_7550", "VEN_8086&DEV_E20B");
            s.desc.key.entity = perfy_model::identity::EntityKey::parse(&new).expect("an entity");
            renamed += 1;
        }
    }
    assert!(renamed > 0, "the trace has the discrete card's series");
    let inventory = inventory(&[
        ("gpu.0.device", "1002:13c0"),
        ("gpu.0.name", "AMD Radeon(TM) Graphics"),
        ("gpu.0.kind", "integrated"),
        ("gpu.1.device", "8086:e20b"),
        ("gpu.1.name", "Intel discrete graphics"),
        ("gpu.1.kind", "discrete"),
    ]);
    for look in [DARK, LIGHT] {
        let source = perfy::ui::source::trace::TraceSource::new(intel.clone())
            .with_inventory(inventory.clone())
            .with_status(no_agent_status());
        let mut h = source_harness(source, look);
        h.state_mut().set_power_setting(PowerSetting::default());
        for _ in 0..3 {
            h.run();
        }
        assert_eq!(visible_lines(&h), ["No estimate", "GPU power not read"]);
        let hover = shown_hover(&mut h);
        assert!(
            hover.ends_with(&format!(
                "\nThe board power of Intel discrete graphics is not read (the Perfy agent reads it through the \
                 AMD or NVIDIA graphics driver; About, Sources shows their state).\n{}",
                hint_line()
            )),
            "{hover}"
        );
    }
}

/// Item 620 (BC-3828): each missing input gives its own short line under "No estimate", with a power supply chosen
/// or not, and the hover text the window shows ends with the full reason (`power::missing_reason`), followed by the
/// supply hint only while no supply is chosen, in both themes.
#[test]
fn each_missing_input_gives_its_short_line_and_the_full_reason_in_the_hover() {
    use perfy::ui::prefs::TextSize;
    for (what, trace, status, line) in missing_cases() {
        for (look, setting) in [(DARK, titanium_1000()), (LIGHT, PowerSetting::default())] {
            let mut h = reason_harness(
                (trace.clone(), status.clone()),
                look,
                setting.clone(),
                (1280.0, TextSize::Normal),
            );
            assert_eq!(visible_lines(&h), ["No estimate", line], "{what}");
            let full = {
                let app = h.state();
                let s = perfy::ui::power::sources(&app.model);
                let psu = perfy::ui::power::supply(&setting.psu, &app.model).psu;
                let missing =
                    perfy::ui::power::live(&app.model, &psu, &s).expect_err("no estimate");
                perfy::ui::power::missing_reason(missing, &s)
            };
            // The tile's text: the reason as a sentence, then the hint only without a chosen supply.
            let mut chars = full.chars();
            let sentence = chars
                .next()
                .map(|c| c.to_uppercase().chain(chars).collect::<String>())
                .unwrap_or_default();
            let tail = match setting.psu {
                PsuChoice::NotSet => format!("\n{sentence}.\n{}", hint_line()),
                _ => format!("\n{sentence}."),
            };
            let hover = shown_hover(&mut h);
            assert!(hover.ends_with(&tail), "{what}: {hover}");
            if setting.psu != PsuChoice::NotSet {
                assert!(!hover.contains(&hint_line()), "{what}: {hover}");
            }
        }
    }
}

/// Item 620 (BC-1802): every short line takes one row of the tile from a window 840 points wide, at a text size of
/// 100 % and of 130 % (measured in this harness: from 740 to 830 points depending on the wording, the widest "GPU power
/// implausible" at 130 %), and is never cut with an ellipsis down to the minimum window width (640 points of layout at
/// every text size, PG-08), where it may wrap; in both themes.
#[test]
fn each_short_line_takes_one_row_from_840_points_and_is_never_cut() {
    use perfy::ui::prefs::TextSize;
    use perfy::ui::widgets::live::elided;
    let sizes = [
        (840.0, TextSize::Normal, DARK),
        (840.0, TextSize::Larger, LIGHT),
        (640.0, TextSize::Normal, LIGHT),
        (640.0, TextSize::Larger, DARK),
    ];
    for (what, trace, status, line) in missing_cases() {
        for (width, size, look) in sizes {
            let at = format!("{what} at {width} points, {} %", size.percent());
            let h = reason_harness(
                (trace.clone(), status.clone()),
                look,
                PowerSetting::default(),
                (width, size),
            );
            assert!(
                (h.ctx.content_rect().width() - width).abs() < 1.0,
                "{at}: {width} points of layout"
            );
            assert_eq!(value_of(&h, &tile_line(REASON)), line, "{at}");
            assert!(!elided(&h.ctx, &tile_line(REASON)), "{at}: {line} is cut");
            if width < 840.0 {
                continue;
            }
            // One row: the line's box is one row of the body font high (a wrapped line reserves a row per line).
            let body = h.ctx.global_style().text_styles[&egui::TextStyle::Body].clone();
            let row = h.ctx.fonts_mut(|f| f.row_height(&body));
            let height = h
                .get_by_role_and_label(egui::accesskit::Role::Unknown, &tile_line(REASON))
                .rect()
                .height();
            assert!(
                height < 1.5 * row,
                "{at}: {line} takes {height} points, a row is {row}"
            );
        }
    }
}
