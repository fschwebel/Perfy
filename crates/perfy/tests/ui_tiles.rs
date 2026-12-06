//! TILE-2: the summary tiles of Now. The tiles of one row have one height, that of the tallest (the GPU tile, with its
//! VRAM line and bar), and keep it while the values change every second; a headline is never cut: the Memory tile
//! reads "37.2 / 61.6 GiB" and a headline that does not fit takes a smaller step of the headline font. Driven through
//! the real Now page, in both themes, at 1 920 and 1 280 points and at a width where the strip wraps onto two rows.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use common::*;
use eframe::egui;
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};
use perfy::ui::app::App;
use perfy::ui::prefs::{PowerSetting, PsuChoice};
use perfy::ui::source::trace::TraceSource;
use perfy::ui::widgets::tile::{self, HEADLINE_SIZES, Tile};
use perfy_model::power::{Certification, Tier};
use perfy_replay::trace::Trace;

const TITLES: [&str; 7] = [
    "CPU",
    "GPU",
    "Memory",
    "Frames",
    "Storage",
    "Network",
    "Power (estimated)",
];

/// Window widths: wide, usual and narrow enough for the strip to take two rows (four tiles, then three).
const WIDTHS: [f32; 3] = [1920.0, 1280.0, 800.0];

const GIB: f64 = 1_073_741_824.0;

/// `trace` with every sample of the series of `metric` replaced by `f(value)`.
fn with_metric(mut trace: Trace, metric: &str, f: impl Fn(Option<f64>) -> Option<f64>) -> Trace {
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
                sample.value = f(sample.value);
            }
        }
    }
    trace
}

/// `trace` with every value of every series passed through `f`.
fn with_values(mut trace: Trace, f: impl Fn(f64) -> f64) -> Trace {
    for frame in &mut trace.frames {
        for (_, sample) in &mut frame.samples {
            sample.value = sample.value.map(&f);
        }
    }
    trace
}

/// An inventory that gives the fixture's ADLX GPU 16 GiB of dedicated VRAM, so that its tile has a VRAM line and bar.
fn inventory() -> perfy_wire::ui::InventorySnapshot {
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
    perfy_wire::ui::InventorySnapshot {
        taken_at: last_tick(&fixture_trace()),
        items: vec![
            item("gpu.0.device", &pci),
            item("gpu.0.dedicated_bytes", "17179869184"),
        ],
    }
}

/// Now over `trace` with the GPU inventory, `width` points wide; no power supply is set.
fn now(trace: Trace, look: Look, width: f32) -> Harness<'static, App> {
    now_with_power(trace, look, width, PowerSetting::default())
}

/// The same with the power supply `setting`.
fn now_with_power(
    trace: Trace,
    look: Look,
    width: f32,
    setting: PowerSetting,
) -> Harness<'static, App> {
    let mut h = source_harness(TraceSource::new(trace).with_inventory(inventory()), look);
    h.state_mut().set_power_setting(setting);
    h.set_size(egui::vec2(width, 1400.0));
    h.run();
    h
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

/// The click target of the tile titled `title`: `Show the <title> card`, and for the Power tile what its click does
/// in the state it is in.
fn target(h: &Harness<'static, App>, title: &str) -> String {
    if title == perfy::ui::pages::now::POWER_TITLE {
        let settings = perfy::ui::pages::now::POWER_OPEN_SETTINGS;
        return if h.query_by_label(settings).is_some() {
            settings.to_owned()
        } else {
            perfy::ui::pages::now::POWER_OPEN_HISTORY.to_owned()
        };
    }
    tile::open_name(title)
}

/// The rectangle of each tile's click target, in the order of [`TITLES`].
fn frames(h: &Harness<'static, App>) -> Vec<egui::Rect> {
    TITLES
        .iter()
        .map(|t| {
            let r = h
                .get_by_label(&target(h, t))
                .accesskit_node()
                .bounding_box()
                .unwrap_or_else(|| panic!("{t} has no bounds"));
            egui::Rect::from_min_max(
                egui::pos2(r.x0 as f32, r.y0 as f32),
                egui::pos2(r.x1 as f32, r.y1 as f32),
            )
        })
        .collect()
}

/// The tile frames grouped by row (same top edge), top to bottom.
fn rows(frames: &[egui::Rect]) -> Vec<Vec<egui::Rect>> {
    let mut rows: Vec<Vec<egui::Rect>> = Vec::new();
    for f in frames {
        match rows.iter_mut().find(|r| (r[0].top() - f.top()).abs() < 1.0) {
            Some(row) => row.push(*f),
            None => rows.push(vec![*f]),
        }
    }
    rows
}

fn heights(row: &[egui::Rect]) -> Vec<f32> {
    row.iter().map(|r| r.height()).collect()
}

fn assert_even_rows(h: &Harness<'static, App>, width: f32, what: &str) -> Vec<f32> {
    let rows = rows(&frames(h));
    // DEC-177 (2): one row of seven from 1 400 points of page (a window of about 1 700 points with the side bar),
    // else four, then three.
    let expected_rows = if width < 1700.0 { 2 } else { 1 };
    assert_eq!(rows.len(), expected_rows, "{what}: {width} points");
    for row in &rows {
        let hs = heights(row);
        assert!(
            hs.iter().all(|x| (x - hs[0]).abs() < 0.5),
            "{what}: tile heights differ at {width} points: {hs:?}"
        );
    }
    rows.iter().map(|r| r[0].height()).collect()
}

/// Every tile of a row has the height of the tallest, here the GPU tile with its VRAM line and bar, in both themes,
/// at the wide, usual and wrapped widths.
#[test]
fn the_tiles_of_a_row_have_one_height() {
    for look in [DARK, LIGHT] {
        for width in WIDTHS {
            let h = now(fixture_trace(), look, width);
            // The GPU tile carries its VRAM line, against the inventory's size, and so its bar.
            assert!(
                value_of(&h, "Summary: GPU: VRAM").contains(" / "),
                "VRAM line and bar"
            );
            assert_even_rows(&h, width, "fixture");
        }
    }
}

/// The GPU tile's VRAM line and bar are in its tile: without the inventory (no VRAM line and no bar) the row is never
/// higher than with it, and with it the bar is drawn.
#[test]
fn the_gpu_vram_line_and_bar_are_inside_the_row() {
    let with = now(fixture_trace(), DARK, 1280.0);
    let without = {
        let mut h = source_harness(TraceSource::new(fixture_trace()), DARK);
        h.set_size(egui::vec2(1280.0, 1400.0));
        h.run();
        h
    };
    let height = |h: &Harness<'static, App>| frames(h)[0].height();
    assert!(
        height(&with) >= height(&without),
        "{} against {}",
        height(&with),
        height(&without)
    );
    let drawn = tile::drawn_state(&with.ctx, "GPU").expect("drawn");
    let bar = drawn.bar.expect("the VRAM bar");
    // DEC-250: the bar is in the tile, on its chart, which is the tile's background.
    let frame = frames(&with)[1];
    assert!(frame.contains_rect(bar), "{bar:?} in {frame:?}");
    assert!(
        drawn.area.expand(0.5).contains_rect(bar),
        "{bar:?} on {:?}",
        drawn.area
    );
}

/// The height of the rows does not change when the values change from one second to the next (here every value in
/// tenths, then a third higher), and the frames stay where they are.
#[test]
fn the_row_height_is_fixed_while_values_change() {
    for look in [DARK, LIGHT] {
        for width in WIDTHS {
            let low = now(with_values(fixture_trace(), |v| v / 10.0), look, width);
            let high = now(with_values(fixture_trace(), |v| v * 1.3), look, width);
            assert_eq!(
                assert_even_rows(&low, width, "low"),
                assert_even_rows(&high, width, "high"),
                "{width} points"
            );
            assert_eq!(frames(&low), frames(&high), "{width} points");
        }
    }
}

/// The realistic values of a busy machine: 37.2 GiB of 61.6 GiB of memory, 100.0 % of load, 15.8 GiB of 16 GiB of VRAM.
fn busy_machine() -> Trace {
    let t = with_metric(fixture_trace(), "cpu.busy", |v| v.map(|_| 1.0));
    let t = with_metric(t, "gpu.util", |v| v.map(|_| 1.0));
    let t = with_metric(t, "mem.used", |v| v.map(|_| 37.2 * GIB));
    let t = with_metric(t, "mem.total", |v| v.map(|_| 61.6 * GIB));
    let t = with_metric(t, "mem.available", |v| v.map(|_| 24.4 * GIB));
    with_metric(t, "gpu.vram.used", |v| v.map(|_| 15.8 * GIB))
}

/// No headline is cut for realistic values, at any of the widths, in both themes; the Memory headline names its unit
/// once.
#[test]
fn no_headline_is_cut_for_realistic_values() {
    for look in [DARK, LIGHT] {
        for width in WIDTHS {
            let h = now(busy_machine(), look, width);
            for title in TITLES {
                let step = tile::headline_state(&h.ctx, title).expect(title);
                assert!(!step.cut, "{title} at {width} points: {step:?}");
                assert!(HEADLINE_SIZES.contains(&step.size), "{step:?}");
                let text = value_of(&h, &format!("Summary: {title}"));
                assert!(!text.ends_with('\u{2026}'), "{title}: {text}");
            }
            let memory = value_of(&h, "Summary: Memory");
            assert_eq!(
                memory,
                "37.2 / 61.6\u{a0}GiB".replace('.', &point(look)),
                "{look:?}"
            );
            assert_eq!(memory.matches("GiB").count(), 1, "{memory}");
            assert!(
                value_of(&h, "Summary: GPU: VRAM")
                    .ends_with(&"15.8 / 16.0\u{a0}GiB".replace('.', &point(look))),
            );
            assert_eq!(
                value_of(&h, "Summary: CPU"),
                format!("100{}0\u{a0}%", point(look))
            );
            assert_even_rows(&h, width, "busy");
        }
    }
}

/// The decimal separator of `look`.
fn point(look: Look) -> String {
    profile(look).number(0.5, 1)[1..2].to_owned()
}

/// Absurd values (NaN, infinities, huge, negative) draw without a panic, with the rows still even.
#[test]
fn absurd_values_draw_with_even_rows() {
    let absurd: [fn(f64) -> f64; 4] = [
        |_| f64::NAN,
        |_| f64::INFINITY,
        |_| 1.0e300,
        |v| -v * 1.0e15,
    ];
    for look in [DARK, LIGHT] {
        for f in absurd {
            for width in WIDTHS {
                let h = now(with_values(fixture_trace(), f), look, width);
                assert_even_rows(&h, width, "absurd");
            }
        }
    }
}

fn synthetic(title: &str, value: &str, with_extras: bool) -> Tile {
    Tile {
        title: title.to_owned(),
        value: value.to_owned(),
        secondary: if with_extras {
            vec![
                tile::Secondary::new("a", "Hotspot 61.0 \u{b0}C (max 64.0 \u{b0}C)"),
                tile::Secondary::new("b", "VRAM 15.8 / 16.0 GiB"),
            ]
        } else {
            Vec::new()
        },
        bar: with_extras.then_some(0.5),
        ..Tile::default()
    }
}

/// Rows of synthetic tiles, one with long and absurd headlines: even heights, headlines never cut but for a text no
/// tile can hold, and the font step shrinks with the text.
#[test]
fn long_headlines_take_a_smaller_step_and_rows_stay_even() {
    let long_name = "WD_BLACK SN850X 2000GB with an absurdly long drive name";
    let values = [
        "37.2 / 61.6\u{a0}GiB",
        "100.0\u{a0}%",
        "123 456 789 012 345.6\u{a0}MB/s",
        long_name,
        "\u{2013}",
        "NaN",
        "1e308\u{a0}GiB",
    ];
    for theme in [egui::Theme::Dark, egui::Theme::Light] {
        for width in WIDTHS {
            for value in values {
                let tiles = [
                    synthetic("A", value, false),
                    synthetic("B", "1.0\u{a0}%", true),
                    synthetic("C", "5.0\u{a0}%", false),
                ];
                let mut h = Harness::builder()
                    .with_size(egui::vec2(width, 600.0))
                    .build_ui(|ui| {
                        ui.ctx().set_theme(theme);
                        let refs: Vec<&Tile> = tiles.iter().collect();
                        tile::row(ui, &refs, 3, 40.0);
                    });
                h.run();
                let rects: Vec<egui::Rect> = ["A", "B", "C"]
                    .iter()
                    .map(|t| {
                        let r = h
                            .get_by_label(&tile::open_name(t))
                            .accesskit_node()
                            .bounding_box()
                            .expect("bounds");
                        egui::Rect::from_min_max(
                            egui::pos2(r.x0 as f32, r.y0 as f32),
                            egui::pos2(r.x1 as f32, r.y1 as f32),
                        )
                    })
                    .collect();
                let hs = heights(&rects);
                assert!(
                    hs.iter().all(|x| (x - hs[0]).abs() < 0.5),
                    "{value:?} at {width}: {hs:?}"
                );
                let step = tile::headline_state(&h.ctx, "A").expect("headline");
                // A third of the width is wide for the memory and percent texts and narrow for the long name.
                if value.chars().count() <= 20 {
                    assert!(!step.cut, "{value:?} at {width}: {step:?}");
                }
                // The tile height does not depend on the step: the same row with a short headline is as high.
                let short = [
                    synthetic("A", "1.0\u{a0}%", false),
                    synthetic("B", "1.0\u{a0}%", true),
                    synthetic("C", "5.0\u{a0}%", false),
                ];
                let mut h2 = Harness::builder()
                    .with_size(egui::vec2(width, 600.0))
                    .build_ui(|ui| {
                        ui.ctx().set_theme(theme);
                        let refs: Vec<&Tile> = short.iter().collect();
                        tile::row(ui, &refs, 3, 40.0);
                    });
                h2.run();
                let r = h2
                    .get_by_label(&tile::open_name("A"))
                    .accesskit_node()
                    .bounding_box()
                    .expect("bounds");
                assert!(
                    ((r.y1 - r.y0) as f32 - hs[0]).abs() < 0.5,
                    "{value:?} at {width}: {} against {}",
                    r.y1 - r.y0,
                    hs[0]
                );
            }
        }
    }
}

/// A headline narrower than the tile keeps the largest step; a wider one steps down, and a text that no step holds
/// is cut at the smallest.
#[test]
fn the_headline_steps_down_as_the_text_grows() {
    let mut sizes = [tile::Headline {
        size: 0.0,
        cut: false,
    }; 4];
    let mut h = Harness::new_ui(|ui| {
        sizes = [
            "1.0\u{a0}%",
            "37.2 / 61.6\u{a0}GiB",
            "12 345 678.9\u{a0}MB/s",
            "an extremely long headline that fits nowhere at all",
        ]
        .map(|text| tile::fit_headline(ui, text, 150.0));
    });
    h.run();
    drop(h);
    assert_eq!(sizes[0].size, HEADLINE_SIZES[0]);
    assert!(
        sizes.windows(2).all(|w| w[0].size >= w[1].size),
        "{sizes:?}"
    );
    assert!(sizes[2].size < sizes[0].size, "{sizes:?}");
    assert!(!sizes[1].cut && !sizes[2].cut, "{sizes:?}");
    assert!(sizes[3].cut, "{sizes:?}");
}

/// The inner width of a tile's frame: its width minus the padding (8 points) and the stroke (1 point) on both sides.
const FRAME_INSET: f32 = 18.0;

/// Every chart fills the band at the bottom of its tile's frame (DEC-177 (2)), and the usage bars of the Memory and GPU tiles, span the tile's inner width within 1 point, at
/// the same height as before, in both themes, at the wide, usual and wrapped widths; the row heights stay even.
fn assert_spans_the_tile(h: &Harness<'static, App>, width: f32, what: &str, min_bars: usize) {
    let frames = frames(h);
    let mut bars = 0;
    for (title, frame) in TITLES.iter().zip(&frames) {
        let drawn = tile::drawn_state(&h.ctx, title).unwrap_or_else(|| panic!("{title} not drawn"));
        let inner = frame.width() - FRAME_INSET;
        let at = format!("{what}: {title} at {width} points (inner {inner})");
        // DEC-250: the chart is the whole tile inside its stroke.
        assert!(
            (drawn.area.width() - (frame.width() - 2.0)).abs() <= 1.0
                && (drawn.area.height() - (frame.height() - 2.0)).abs() <= 1.0
                && (drawn.area.left() - (frame.left() + 1.0)).abs() <= 1.0
                && (drawn.area.bottom() - (frame.bottom() - 1.0)).abs() <= 1.0,
            "{at}: chart {:?} in frame {frame:?}",
            drawn.area
        );
        if let Some(bar) = drawn.bar {
            bars += 1;
            assert!((bar.width() - inner).abs() <= 1.0, "{at}: bar {bar:?}");
            assert_eq!(bar.height(), perfy::ui::widgets::BAR_HEIGHT, "{at}");
        }
    }
    assert!(bars >= min_bars, "{what}: {bars} bars");
    assert_even_rows(h, width, what);
}

#[test]
fn charts_fill_the_tile_and_bars_span_it() {
    for look in [DARK, LIGHT] {
        for width in WIDTHS {
            assert_spans_the_tile(&now(fixture_trace(), look, width), width, "fixture", 2);
        }
    }
}

/// The rectangle of the charts and the bars do not change when the values change.
#[test]
fn chart_and_bar_sizes_are_fixed_while_values_change() {
    for look in [DARK, LIGHT] {
        for width in WIDTHS {
            let state = |h: &Harness<'static, App>| -> Vec<_> {
                TITLES
                    .iter()
                    .map(|t| {
                        let d = tile::drawn_state(&h.ctx, t).expect("drawn");
                        (d.area, d.bar)
                    })
                    .collect()
            };
            let low = now(with_values(fixture_trace(), |v| v / 10.0), look, width);
            let high = now(busy_machine(), look, width);
            assert_eq!(state(&low), state(&high), "{width} points");
        }
    }
}

#[test]
fn absurd_values_keep_charts_and_bars_across_the_tile() {
    let absurd: [fn(f64) -> f64; 4] = [
        |_| f64::NAN,
        |_| f64::INFINITY,
        |_| 1.0e300,
        |v| -v * 1.0e15,
    ];
    for look in [DARK, LIGHT] {
        for f in absurd {
            for width in WIDTHS {
                let h = now(with_values(fixture_trace(), f), look, width);
                assert_spans_the_tile(&h, width, "absurd", 0);
            }
        }
    }
}

/// POWER-TILE: with a power supply set, the Power (estimated) tile joins the row with the others at its height, in
/// both themes at the three widths, for an estimate, for a missing graphics card power (a sentence names it) and for
/// absurd values; its headline is never cut and its chart fills the tile.
#[test]
fn the_power_tile_keeps_the_rows_even_in_both_themes() {
    let absurd: [fn(f64) -> f64; 4] = [
        |_| f64::NAN,
        |_| f64::INFINITY,
        |_| 1.0e300,
        |v| -v * 1.0e15,
    ];
    for look in [DARK, LIGHT] {
        for width in WIDTHS {
            let mut traces = vec![
                ("fixture", fixture_trace()),
                ("busy", busy_machine()),
                ("no card power", trace()),
            ];
            traces.extend(
                absurd
                    .iter()
                    .map(|f| ("absurd", with_values(fixture_trace(), *f))),
            );
            for (what, trace) in traces {
                let h = now_with_power(trace, look, width, titanium_1000());
                assert_spans_the_tile(&h, width, what, 0);
                let step = tile::headline_state(&h.ctx, "Power (estimated)").expect("drawn");
                assert!(!step.cut, "{what} at {width} points: {step:?}");
            }
        }
    }
}

/// The Power tile is the last of the strip, after Network, in the same row at the wide widths and in the second row
/// of the wrapped strip.
#[test]
fn the_power_tile_comes_after_network() {
    for width in WIDTHS {
        let h = now(fixture_trace(), DARK, width);
        let frames = frames(&h);
        let (network, power) = (frames[5], frames[6]);
        assert!(power.left() > network.left() || power.top() > network.top());
        if width >= 1000.0 {
            assert!((power.top() - network.top()).abs() < 1.0, "{width} points");
        }
    }
}

/// LC-09: no text of a tile is cut with an ellipsis for want of room, whatever the width: every line of every tile
/// (the Power tile included) is drawn in full, the title wraps rather than reading "Power (estim...", and the rows of
/// the strip stay even.
#[test]
fn no_text_of_a_tile_is_cut() {
    use perfy::ui::widgets::live::elided;
    for look in [DARK, LIGHT] {
        for width in WIDTHS {
            for (what, trace) in [("fixture", fixture_trace()), ("busy", busy_machine())] {
                let h = now_with_power(trace, look, width, titanium_1000());
                let app = h.state();
                let mut tiles: Vec<tile::Tile> =
                    perfy::ui::pages::now::tiles(&app.model, app.profile())
                        .into_iter()
                        .map(|(_, t)| t)
                        .collect();
                tiles.push(perfy::ui::pages::now::power_summary(
                    &app.model,
                    app.profile(),
                    &titanium_1000(),
                    &perfy::ui::power::Asked::default(),
                ));
                let mut checked = 0;
                for t in &tiles {
                    for s in t.secondary.iter().filter(|s| !s.wrap) {
                        let name = format!("{}: {}", tile::accessible_name(&t.title), s.name);
                        assert!(
                            !elided(&h.ctx, &name),
                            "{what} at {width} points: {name} is cut: {}",
                            s.text
                        );
                        checked += 1;
                    }
                }
                assert!(checked >= 6, "{checked} lines checked");
                assert_even_rows(&h, width, what);
            }
        }
    }
}

/// DEC-250 (replacing the band of DEC-177 (2)): the chart is the tile's background, so every text of the tile (its title,
/// number and lines) lies on it, at every width and in both themes.
#[test]
fn every_text_of_a_tile_lies_on_its_chart() {
    for look in [DARK, LIGHT] {
        for width in WIDTHS {
            let h = now(fixture_trace(), look, width);
            for title in TITLES {
                let area = tile::drawn_state(&h.ctx, title).expect("drawn").area;
                let name = tile::accessible_name(title);
                let chart = [tile::chart_name(title), tile::trend_name(title)];
                for node in h.query_all_by_label_contains(&name) {
                    let label = node.accesskit_node().label().unwrap_or_default();
                    if chart.contains(&label) {
                        continue;
                    }
                    // DEC-250: the chart is the tile's background, so every text lies on it (and keeps 4.5:1 over
                    // its fill: `the_chart_keeps_every_text_readable`).
                    let r = node.rect();
                    assert!(
                        area.expand(0.5).contains_rect(r),
                        "{width} points: {label} at {r:?} outside the chart {area:?}"
                    );
                }
            }
        }
    }
}

/// The values of the GPU tile, the headline and its lines.
const GPU_VALUES: [&str; 4] = [
    "Summary: GPU",
    "Summary: GPU: Hotspot",
    "Summary: GPU: Board power",
    "Summary: GPU: VRAM",
];

/// The fixture with the ADLX sample frozen for its last 20 seconds: the agent withholds the values of a sample the
/// driver repeats (item 309), so that ADLX's latest values are 20 s old at the last tick.
fn frozen_adlx() -> Trace {
    silenced_source(fixture_trace(), "adlx", 20)
}

/// UIR-07 (item 343, BC-3073): the GPU tile shows a frozen ADLX sample's values with their age, the hotspot's before
/// its 15-minute maximum.
#[test]
fn the_gpu_tile_gives_the_age_of_a_frozen_sample() {
    let h = now(frozen_adlx(), DARK, 1280.0);
    for name in GPU_VALUES {
        let value = value_of(&h, name);
        assert!(value.contains(", 20\u{a0}s old"), "{name}: {value}");
    }
    let hotspot = value_of(&h, "Summary: GPU: Hotspot");
    assert!(hotspot.contains("s old (max "), "{hotspot}");
}

/// UIR-07 (item 343): the values of the frozen sample are drawn in the tile's weak colour, in both themes; the other
/// tiles' current values keep the strong colour.
#[test]
fn the_gpu_tile_draws_a_frozen_sample_weak() {
    for look in [DARK, LIGHT] {
        let h = now(frozen_adlx(), look, 1280.0);
        let (strong, weak) = tile::tile_text_colours(&visuals(&h));
        for name in GPU_VALUES {
            assert_eq!(text_colour(&h, name), weak, "{name}");
        }
        assert_eq!(text_colour(&h, "Summary: Memory"), strong);
    }
}

/// UIR-07: over current data, no value of a tile carries an age.
#[test]
fn current_tile_values_carry_no_age() {
    let h = now(fixture_trace(), DARK, 1280.0);
    for title in TITLES {
        for node in h.query_all_by_label_contains(&tile::accessible_name(title)) {
            let value = node.accesskit_node().value().unwrap_or_default();
            assert!(!value.contains(" old"), "{value}");
        }
    }
}

/// UIR-07 (BC-3073): with the broker's sources stopped for 30 s, the CPU tile's Tctl gives its age.
#[test]
fn the_cpu_tile_gives_the_age_of_a_stale_tctl() {
    let trace = silenced(
        fixture_trace(),
        |s| matches!(s.desc.key.source.as_str(), "rmsdk" | "pawnio"),
        30,
    );
    let h = now(trace, DARK, 1280.0);
    let tctl = value_of(&h, "Summary: CPU: Tctl");
    assert!(tctl.ends_with(", 30\u{a0}s old"), "{tctl}");
}

/// UIR-07 (BC-3073): with no adapter read for 30 s, the Network tile shows the last sum with its age.
#[test]
fn the_network_tile_gives_the_age_of_a_stopped_source() {
    let trace = silenced(
        fixture_trace(),
        |s| s.desc.key.metric.as_str().starts_with("net."),
        30,
    );
    let h = now(trace, DARK, 1280.0);
    let value = value_of(&h, "Summary: Network");
    assert!(value.ends_with(", 30\u{a0}s old"), "{value}");
}

/// `trace` with a second network adapter `entity`: a copy of every `net.*` series of the first, with its samples.
fn with_second_adapter(mut trace: Trace, entity: &perfy_model::identity::EntityKey) -> Trace {
    let mut next = trace
        .header
        .series
        .iter()
        .map(|s| s.id.0)
        .max()
        .unwrap_or(0);
    let mut copies = Vec::new();
    for s in trace
        .header
        .series
        .iter()
        .filter(|s| s.desc.key.metric.as_str().starts_with("net."))
    {
        next += 1;
        let mut copy = s.clone();
        copy.id = perfy_model::identity::SeriesId(next);
        copy.desc.key.entity = entity.clone();
        copies.push((s.id, copy));
    }
    for frame in &mut trace.frames {
        let added: Vec<_> = frame
            .samples
            .iter()
            .filter_map(|(id, sample)| {
                copies
                    .iter()
                    .find(|(from, _)| from == id)
                    .map(|(_, copy)| (copy.id, *sample))
            })
            .collect();
        frame.samples.extend(added);
    }
    trace
        .header
        .series
        .extend(copies.into_iter().map(|(_, copy)| copy));
    trace
}

/// UIR-07 (BC-3073): an adapter that stopped reading while another reads is left out of the Network tile's sum,
/// which stays current.
#[test]
fn the_network_tile_leaves_a_stopped_adapter_out() {
    let second = perfy_model::identity::EntityKey::net("{00000000-0000-0000-0000-0000000000a2}")
        .expect("an adapter key");
    let trace = silenced(
        with_second_adapter(fixture_trace(), &second),
        |s| s.desc.key.entity == second,
        30,
    );
    // The received rate of the adapter that reads, alone.
    let last = last_values(&trace);
    let first = trace
        .header
        .series
        .iter()
        .find(|s| s.desc.key.metric.as_str() == "net.rx" && s.desc.key.entity != second)
        .expect("the fixture's adapter");
    let rx = last.get(&first.id).copied().expect("a received rate");
    let h = now(trace, DARK, 1280.0);
    let expected = profile(DARK).quantity(perfy_model::units::Unit::BytePerSecond, "net.rx", rx);
    assert_eq!(value_of(&h, "Summary: Network"), expected);
}
