//! Behaviour tests of the estimated whole-PC power (DEC-144, sensors.md §17) through AccessKit, with the in-memory
//! trace source, in dark and light themes: the power supply setting of Settings and its round trip through the
//! preferences file; the Power (estimated) tile of Now with its inputs, a missing input and absurd readings.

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

/// Without the agent the discrete card has no board power: no estimate, and the card is named in a detail line; the
/// integrated GPU is never what is missing.
#[test]
fn a_missing_graphics_card_power_gives_no_estimate_and_names_the_card() {
    for look in [DARK, LIGHT] {
        let h = now_harness(trace(), look, titanium_1000());
        assert_eq!(value_of(&h, TILE), perfy::ui::pages::now::POWER_NO_ESTIMATE);
        assert_eq!(
            value_of(&h, &tile_line("Reason")),
            "The board power of AMD Radeon RX 9070 is not read (it needs the Perfy agent and the vendor's library)"
        );
        assert!(!has_value(&h, &tile_line("CPU")));
        assert!(!has_value(&h, &tile_line("Energy today")));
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
            let reason = value_of(&h, &tile_line("Reason"));
            assert!(
                reason.contains("power") && reason.contains("is not plausible")
                    || reason.contains("has no value"),
                "{metric} = {bad}: {reason}"
            );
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

/// History: the Power (estimated) section is closed at first and asks nothing; opened, it derives the wall power of
/// the 15-minute range from the stored inputs' column means, with the energy of the range, and its mean agrees with
/// Now's 15-minute mean from the live ring (two separate paths over the same samples, within 3 %).
#[test]
fn history_derives_the_estimated_power_of_the_range_in_both_themes() {
    for look in [DARK, LIGHT] {
        let mut h = now_harness(fixture_trace(), look, titanium_1000());
        let live = value_of(&h, &format!("{TILE}: 15 min"));
        open(&mut h, "Measurements");
        assert!(
            !has_value(&h, "Measurements power: energy"),
            "closed at first"
        );
        h.get_by_label(perfy::ui::pages::history::POWER_TITLE)
            .click();
        for _ in 0..3 {
            h.run();
        }
        let energy = value_of(&h, "Measurements power: energy");
        assert!(
            energy.starts_with("Energy over the range: ") && energy.contains("(estimated, covers "),
            "{energy}"
        );
        let wall = value_of(&h, "Measurements power: wall power");
        let (a, b) = (watts_after(&live, "mean "), watts_after(&wall, "mean "));
        assert!(
            (a - b).abs() <= a * 0.03,
            "Now {live} / Measurements {wall}"
        );
        // The fixture's graphics card series start one column after the CPU's: at most that column has no estimate,
        // for the time the CPU samples in it cover (POWER-COVERAGE: at most the 10 s column).
        if has_value(&h, "Measurements power: missing") {
            let missing = value_of(&h, "Measurements power: missing");
            assert!(missing.contains("\u{a0}s of it: "), "{missing}");
            assert!(
                watts_after(&missing, "No estimate for ") <= 10.0,
                "{missing}"
            );
        }
    }
}

/// Without a power supply the opened section says how to set one; without the agent it names the missing card.
#[test]
fn history_power_says_what_it_needs() {
    let mut h = now_harness(fixture_trace(), DARK, PowerSetting::default());
    open(&mut h, "Measurements");
    h.get_by_label(perfy::ui::pages::history::POWER_TITLE)
        .click();
    h.run();
    // Item 220: an assumed supply, said, with a link to Settings.
    let assumed = value_of(&h, perfy::ui::pages::history::POWER_ASSUMED_NAME);
    assert!(
        assumed.starts_with("Assumed power supply: 750"),
        "{assumed}"
    );
    // AccessKit sees a link, not a label: egui's text selection gave links the role of a label (`widgets::link`).
    h.get_by_role_and_label(
        eframe::egui::accesskit::Role::Link,
        perfy::ui::pages::history::POWER_CHOOSE_LINK,
    )
    .click();
    h.run();
    assert_eq!(h.state().page, perfy::ui::app::Page::Settings);
    let mut h = now_harness(trace(), DARK, titanium_1000());
    open(&mut h, "Measurements");
    h.get_by_label(perfy::ui::pages::history::POWER_TITLE)
        .click();
    for _ in 0..3 {
        h.run();
    }
    let missing = value_of(&h, "Measurements power: missing");
    assert!(
        missing.contains("the board power of AMD Radeon RX 9070 is not read"),
        "{missing}"
    );
    assert_eq!(
        value_of(&h, "Measurements power: wall power"),
        "No estimate in this range"
    );
}

/// Hostile series (absurd values, any subset of the series, unknown entities) never break Now or the opened History
/// section: each page draws, with an estimate or a "No estimate" sentence (AGENTS.md section 15).
#[test]
fn hostile_series_never_break_the_power_views() {
    use perfy::ui::app::Page;
    perfy_testkit::check("power-hostile-data", 8, |rng, case| {
        let trace = common::hostile::trace(rng, fixture_trace());
        let mut h = now_harness(trace, DARK, titanium_1000());
        for page in [Page::Now, Page::History] {
            h.state_mut().page = page;
            h.run();
            if page == Page::History
                && let Some(header) = h.query_by_label(perfy::ui::pages::history::POWER_TITLE)
            {
                header.click();
            }
            for _ in 0..3 {
                h.run();
            }
            if let Some(f) = h.state().page_fault(page) {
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
        "Energy (estimated): none for this session: the board power of AMD Radeon RX 9070 is not read (it \
         needs the Perfy agent and the vendor's library)"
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
            let h = now_harness_with(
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
            assert_eq!(
                value_of(&h, &tile_line("Reason")),
                format!("Perfy has no CPU power reading on this PC {needs}"),
                "{vendor}"
            );
        }
    }
}
