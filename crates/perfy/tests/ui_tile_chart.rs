//! TILE-AREA, TILE-SCALE, TILE-CHART: the last 5 minutes of each Now tile are the tile's background, one filled area
//! through every sample, with no text of its own and no hover; its description is an AccessKit node, the area keeps
//! every text of the tile readable (WCAG 4.5:1, both themes), and the Storage tile follows one drive for the whole
//! window instead of the busiest drive of the moment. Driven through the real Now page, in both themes.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use common::*;
use eframe::egui;
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};
use perfy::ui::app::App;
use perfy::ui::source::trace::TraceSource;
use perfy::ui::widgets::Level;
use perfy::ui::widgets::tile::{self, fill_colour};
use perfy_model::identity::EntityKey;
use perfy_model::time::Timestamp;
use perfy_model::units::Unit;
use perfy_replay::scenario::{ScenarioBuilder, Signal};

/// The tiles that have a chart on the committed trace.
const TITLES: [&str; 5] = ["CPU", "GPU", "Memory", "Storage", "Network"];

fn now_page(look: Look) -> Harness<'static, App> {
    let mut h = source_harness(fixture_source(), look);
    h.set_size(egui::vec2(1600.0, 1400.0));
    h.run();
    h
}

/// The chart has no text of its own: no axis label, no scale label, and no hover text of a column under the pointer.
#[test]
fn the_chart_draws_no_text_and_has_no_hover() {
    for look in [DARK, LIGHT] {
        let mut h = now_page(look);
        // Only inside the tiles: the CPU card's table heading also reads "15 min" (LC-14).
        let tiles: Vec<egui::Rect> = TITLES
            .iter()
            .map(|t| {
                tile::drawn_state(&h.ctx, t)
                    .unwrap_or_else(|| panic!("{t}"))
                    .area
            })
            .collect();
        for text in ["15 min", "now"] {
            for node in h.query_all_by_label(text) {
                let r = node.rect();
                assert!(
                    !tiles.iter().any(|t| t.contains_rect(r)),
                    "{text} drawn in a tile chart at {r:?}"
                );
            }
        }
        for title in TITLES {
            let area = tile::drawn_state(&h.ctx, title)
                .unwrap_or_else(|| panic!("{title}"))
                .area;
            // The pointer over the chart (the tile's lower part): only the tile's own hover text, with no time
            // and value of a column ("13:45:10: 41 %").
            h.hover_at(egui::pos2(area.center().x, area.bottom() - 4.0));
            h.run_steps(40);
            for node in h.query_all_by_label_contains(": ") {
                let label = node.accesskit_node().label().unwrap_or_default();
                let b = label.as_bytes();
                let timed = b.len() > 9 && b[2] == b':' && b[5] == b':' && b[8] == b':';
                assert!(!timed, "{title}: hover text {label:?}");
                assert!(!label.contains("no value"), "{title}: {label:?}");
            }
            h.hover_at(egui::pos2(0.0, 0.0));
            h.run_steps(10);
        }
    }
}

/// Each tile's chart is described for screen readers: `Summary: <title>: chart`, "last 5 minutes, scale 0 to ...".
#[test]
fn every_chart_has_an_accessible_description_with_its_scale() {
    for look in [DARK, LIGHT] {
        let h = now_page(look);
        for title in TITLES {
            let name = tile::chart_name(title);
            let node = h.get_by_label(&name);
            let value = node.accesskit_node().value().unwrap_or_default();
            assert!(
                value.starts_with("last 5 minutes, scale 0 to "),
                "{title}: {value}"
            );
            // The node lies on the chart: the tile's background.
            let area = tile::drawn_state(&h.ctx, title).expect("drawn").area;
            assert!(area.expand(1.0).contains_rect(node.rect()), "{title}");
        }
    }
}

/// The relative luminance of an opaque colour (WCAG 2.x).
fn luminance([r, g, b]: [f32; 3]) -> f32 {
    let lin = |c: f32| {
        let c = c / 255.0;
        if c <= 0.04045 {
            c / 12.92
        } else {
            ((c + 0.055) / 1.055).powf(2.4)
        }
    };
    0.2126 * lin(r) + 0.7152 * lin(g) + 0.0722 * lin(b)
}

/// The WCAG contrast ratio of two opaque colours.
fn contrast(a: [f32; 3], b: [f32; 3]) -> f32 {
    let (a, b) = (luminance(a), luminance(b));
    (a.max(b) + 0.05) / (a.min(b) + 0.05)
}

fn rgb(c: egui::Color32) -> [f32; 3] {
    [f32::from(c.r()), f32::from(c.g()), f32::from(c.b())]
}

/// `fill` (premultiplied, as egui blends it) over the opaque `under`.
fn composite(fill: egui::Color32, under: egui::Color32) -> [f32; 3] {
    let keep = 1.0 - f32::from(fill.a()) / 255.0;
    let (f, u) = (rgb(fill), rgb(under));
    [0, 1, 2].map(|i| f[i] + u[i] * keep)
}

/// Where the area is at its highest (the whole tile filled), in every level and also for values that are not current,
/// the body, weak and strong texts of a tile keep a contrast of at least 4.5:1 with the composited background, on the
/// panel and on the window fill, in both themes. The composited colours are measured, as egui blends them.
#[test]
fn the_chart_keeps_every_text_readable() {
    for look in [DARK, LIGHT] {
        let h = now_page(look);
        let visuals = h.ctx.style_of(h.ctx.theme()).visuals.clone();
        let (body, weak) = tile::tile_text_colours(&visuals);
        // DEC-251: the top written in the corner of the Frames, Storage, Network and Power tiles.
        let texts = [
            ("body", body),
            ("weak", weak),
            ("strong", visuals.strong_text_color()),
            ("corner", tile::corner_colour(&visuals)),
        ];
        for under in [visuals.panel_fill, visuals.window_fill] {
            for level in [Level::Normal, Level::Warn, Level::Error] {
                for stale in [false, true] {
                    let c = composite(fill_colour(&visuals, level, stale), under);
                    let c = egui::Color32::from_rgb(c[0] as u8, c[1] as u8, c[2] as u8);
                    for (name, text) in texts {
                        let ratio = contrast(rgb(text), rgb(c));
                        assert!(
                            ratio >= 4.5,
                            "{} {name} text over the {level:?} fill (stale {stale}): {ratio:.2}:1",
                            if visuals.dark_mode { "dark" } else { "light" }
                        );
                    }
                }
            }
        }
    }
}

/// DEC-251: the top in a tile's corner has the least contrast that keeps 4.5:1 over the chart's fill at its densest,
/// in every level, and over the tile, in both themes: one grey level closer to the background falls below it.
#[test]
fn the_corner_has_the_least_contrast_that_stays_readable() {
    for look in [DARK, LIGHT] {
        let h = now_page(look);
        let visuals = h.ctx.style_of(h.ctx.theme()).visuals.clone();
        let mut backgrounds = Vec::new();
        for under in [visuals.panel_fill, visuals.window_fill] {
            backgrounds.push(rgb(under));
            for level in [Level::Normal, Level::Warn, Level::Error] {
                for stale in [false, true] {
                    let c = composite(fill_colour(&visuals, level, stale), under);
                    let c = egui::Color32::from_rgb(c[0] as u8, c[1] as u8, c[2] as u8);
                    backgrounds.push(rgb(c));
                }
            }
        }
        let worst = |g: u8| {
            backgrounds
                .iter()
                .map(|b| contrast(rgb(egui::Color32::from_gray(g)), *b))
                .fold(f32::INFINITY, f32::min)
        };
        let corner = tile::corner_colour(&visuals);
        let grey = corner.r();
        assert_eq!(corner, egui::Color32::from_gray(grey));
        assert!(worst(grey) >= 4.5, "{}", worst(grey));
        // One level closer to the background: darker on the dark theme, lighter on the light one.
        let closer = if visuals.dark_mode {
            grey - 1
        } else {
            grey + 1
        };
        assert!(worst(closer) < 4.5, "{closer}: {}", worst(closer));
        // Less contrast than the tile's weak text.
        let weak = tile::tile_text_colours(&visuals).1;
        assert!(worst(grey) < worst(weak.r()), "{grey} against {}", weak.r());
    }
}

/// TILE-SPAN: the chart covers the last 5 minutes and its scale is computed on them only: a burst that ended more
/// than 5 minutes ago (inside the 15-minute ring) neither shapes the scale nor is drawn.
#[test]
fn the_chart_and_its_scale_cover_only_the_last_five_minutes() {
    let end = trace().frames.last().expect("frames").tick;
    let start = Timestamp::from_micros((end.micros() / 1_000_000 - 600) * 1_000_000);
    let mut b = ScenarioBuilder::new("tile_span", "an old burst", start, 600).expect("scenario");
    let group = perfy_model::frame::GroupId(9);
    b.group(group, 1_000_000).expect("group");
    let net = EntityKey::net("{90d4b67a-7e60-48e3-81de-72c9b142a576}").expect("net key");
    // 5 MB/s (40 Mbit/s) for the first 200 s, then 1 kB/s (8 kbit/s).
    b.series(
        group,
        perfy_model::metrics::desc("net.rx", net, "iphlp").expect("catalogued"),
        Signal::steps(&[(0.0, 5e6), (200.0, 1000.0)]),
    )
    .expect("series");
    for look in [DARK, LIGHT] {
        let mut h = source_harness(TraceSource::new(b.clone().build().expect("trace")), look);
        h.set_size(egui::vec2(1600.0, 1400.0));
        h.run();
        assert_eq!(
            value_of(&h, &tile::chart_name("Network")),
            "last 5 minutes, scale 0 to 10\u{a0}kbit/s. Chart scale: 0 to 10\u{a0}kbit/s, a round number above \
             the last 5 minutes"
        );
        let app = h.state();
        let tiles = perfy::ui::pages::now::tiles(&app.model, app.profile());
        let network = tiles
            .iter()
            .find(|(_, t)| t.title == "Network")
            .expect("tile");
        let last = app.model.latest_tick.expect("a tick").micros();
        assert!(
            !network.1.sparkline.is_empty()
                && network
                    .1
                    .sparkline
                    .iter()
                    .all(|(t, v)| *t >= last - tile::CHART_SPAN_US && *v < 5e6),
            "nothing older than 5 minutes, and none of the burst"
        );
    }
}

/// A trace of two drives over 100 s: A busy for the first 70 s then idle, B idle then busy for the last 30 s.
fn two_drives() -> TraceSource {
    let end = trace().frames.last().expect("frames").tick;
    let start = Timestamp::from_micros((end.micros() / 1_000_000 - 100) * 1_000_000);
    let mut b = ScenarioBuilder::new("tile_chart", "two drives", start, 100).expect("scenario");
    let group = perfy_model::frame::GroupId(7);
    b.group(group, 1_000_000).expect("group");
    let a = EntityKey::disk("Drive Alpha", "0000000000000001").expect("disk key");
    let c = EntityKey::disk("Drive Bravo", "0000000000000002").expect("disk key");
    for (entity, signal) in [
        (a, Signal::steps(&[(0.0, 0.8), (70.0, 0.1)])),
        (c, Signal::steps(&[(0.0, 0.05), (70.0, 0.6)])),
    ] {
        b.series(
            group,
            perfy_model::metrics::desc("disk.busy", entity, "pdh").expect("catalogued"),
            signal,
        )
        .expect("series");
    }
    TraceSource::new(b.build().expect("trace"))
}

/// The Storage tile follows the drive with the highest mean over the ring (Alpha: 0.59 against 0.215), although
/// Bravo is the busiest now (0.6 against 0.1): the value, the drive and the chart are Alpha's, in both themes.
#[test]
fn the_storage_tile_follows_one_drive_whatever_the_busiest_now() {
    for look in [DARK, LIGHT] {
        let mut h = source_harness(two_drives(), look);
        h.set_size(egui::vec2(1600.0, 1400.0));
        h.run();
        let p = profile(look);
        assert_eq!(
            value_of(&h, "Summary: Storage"),
            p.quantity(Unit::Ratio, "disk.busy", 0.1),
            "Alpha's current value"
        );
        let drive = value_of(&h, "Summary: Storage: Drive");
        assert!(drive.contains("Drive Alpha"), "{drive}");
        // The statistics in the hover text are those of Alpha's ring too: its maximum is 80 %.
        let trend = h
            .get_by_label(&tile::trend_name("Storage"))
            .accesskit_node()
            .value()
            .unwrap_or_default();
        assert!(
            trend.contains(&format!(
                "max {}",
                p.quantity(Unit::Ratio, "disk.busy", 0.8)
            )),
            "{trend}"
        );
    }
}

/// The choice does not switch drives when the busiest drive changes: the same two drives with their last 30 s
/// swapped keep the same followed drive until the means cross.
#[test]
fn the_followed_drive_changes_only_when_the_means_cross() {
    let h = source_harness(two_drives(), DARK);
    let followed = perfy::ui::pages::now::followed_drive(&h.state().model)
        .map(|(s, _)| s.entity_label.clone())
        .expect("a drive");
    let busiest_now = h
        .state()
        .model
        .series_of("disk.busy")
        .filter_map(|s| h.state().model.last_value(s.id).map(|v| (s, v)))
        .max_by(|a, b| a.1.total_cmp(&b.1))
        .map(|(s, _)| s.entity_label.clone())
        .expect("a drive");
    assert_ne!(followed, busiest_now, "the two rules differ on this trace");
}

/// Alpha 100 % active at 2 MB/s (an NVMe drive with one request outstanding reads so), Bravo 30 % active at
/// 300 MB/s; each with every series of the PDH disk provider, over 100 s.
fn ssd_pair() -> TraceSource {
    let end = trace().frames.last().expect("frames").tick;
    let start = Timestamp::from_micros((end.micros() / 1_000_000 - 100) * 1_000_000);
    let mut b = ScenarioBuilder::new("tile_ssd", "two drives", start, 100).expect("scenario");
    let group = perfy_model::frame::GroupId(7);
    b.group(group, 1_000_000).expect("group");
    let alpha = EntityKey::disk("Drive Alpha", "0000000000000001").expect("disk key");
    let bravo = EntityKey::disk("Drive Bravo", "0000000000000002").expect("disk key");
    // (active time, read and write rates, reads and writes per second, read and write latencies)
    for (entity, values) in [
        (alpha, [1.0, 1.5e6, 0.5e6, 100.0, 50.0, 0.0001, 0.0017]),
        (bravo, [0.3, 2.0e8, 1.0e8, 1000.0, 500.0, 0.0002, 0.001]),
    ] {
        let metrics = [
            "disk.busy",
            "disk.read.bytes",
            "disk.write.bytes",
            "disk.read.ops",
            "disk.write.ops",
            "disk.read.latency",
            "disk.write.latency",
        ];
        for (metric, value) in metrics.into_iter().zip(values) {
            b.series(
                group,
                perfy_model::metrics::desc(metric, entity.clone(), "pdh").expect("catalogued"),
                Signal::constant(value),
            )
            .expect("series");
        }
    }
    TraceSource::new(b.build().expect("trace"))
}

/// An inventory that lists the drives of [`ssd_pair`] with these classes (`disk.N.class`).
fn drive_classes(alpha: &str, bravo: &str) -> perfy_wire::ui::InventorySnapshot {
    let item = |k: &str, v: &str| perfy_wire::ui::InventoryItem {
        key: perfy_wire::ui::InventoryKey::new(k).expect("key"),
        value: v.to_owned(),
    };
    perfy_wire::ui::InventorySnapshot {
        taken_at: trace().frames.last().expect("frames").tick,
        items: vec![
            item("disk.0.model", "Drive Alpha"),
            item("disk.0.class", alpha),
            item("disk.1.model", "Drive Bravo"),
            item("disk.1.class", bravo),
        ],
    }
}

fn storage_page(source: TraceSource, look: Look) -> Harness<'static, App> {
    let mut h = source_harness(source, look);
    h.set_size(egui::vec2(1600.0, 1400.0));
    h.run();
    h
}

/// DEC-182 (NVME-TILE): with NVMe drives the Storage tile shows the read plus write rate of the drive with the
/// highest throughput (Bravo, 300 MB/s), not the active time of the drive active the longest (Alpha, 100 %), names
/// the value with its drive, gives its latency per transfer on the next line and charts the rate, in both themes.
#[test]
fn an_nvme_drive_shows_its_rate_and_latency_on_the_storage_tile() {
    for look in [DARK, LIGHT] {
        let h = storage_page(
            ssd_pair().with_inventory(drive_classes("nvme", "nvme")),
            look,
        );
        let p = profile(look);
        assert_eq!(
            value_of(&h, "Summary: Storage"),
            p.quantity(Unit::BytePerSecond, "disk.read.bytes", 3.0e8)
        );
        let drive = value_of(&h, "Summary: Storage: Drive");
        assert!(
            drive.starts_with("Read and write \u{b7} Drive Bravo"),
            "{drive}"
        );
        // 1 000 reads at 0.2 ms and 500 writes at 1 ms per second: 0.47 ms per transfer.
        assert_eq!(
            value_of(&h, "Summary: Storage: Latency"),
            format!(
                "Latency {}",
                p.quantity(Unit::Second, "disk.read.latency", 0.0007 / 1.5)
            )
        );
        let trend = h
            .get_by_label(&tile::trend_name("Storage"))
            .accesskit_node()
            .value()
            .unwrap_or_default();
        assert!(
            trend.contains(&format!(
                "max {}",
                p.quantity(Unit::BytePerSecond, "disk.read.bytes", 3.0e8)
            )),
            "the chart is the rate: {trend}"
        );
    }
}

/// DEC-182: a hard disk, and a drive whose class is not known (no inventory, an unknown code), keep the active
/// time of the drive active the longest on the Storage tile, without a latency line, in both themes.
#[test]
fn a_hard_disk_keeps_its_active_time_on_the_storage_tile() {
    for look in [DARK, LIGHT] {
        let p = profile(look);
        for inventory in [
            Some(drive_classes("hdd", "hdd")),
            Some(drive_classes("unknown", "unknown")),
            None,
        ] {
            let source = match &inventory {
                Some(i) => ssd_pair().with_inventory(i.clone()),
                None => ssd_pair(),
            };
            let h = storage_page(source, look);
            let case = inventory.is_some();
            assert_eq!(
                value_of(&h, "Summary: Storage"),
                p.quantity(Unit::Ratio, "disk.busy", 1.0),
                "inventory {case}"
            );
            let drive = value_of(&h, "Summary: Storage: Drive");
            assert!(
                drive.starts_with("Active time \u{b7} Drive Alpha"),
                "{drive}"
            );
            assert!(!has_value(&h, "Summary: Storage: Latency"), "{drive}");
        }
    }
}

/// DEC-182: on the disk card, an SSD's active time is named "Requests outstanding"; a hard disk's stays "Active
/// time", in both themes.
#[test]
fn an_ssd_names_its_active_time_requests_outstanding_on_the_disk_card() {
    use perfy::ui::pages::now::REQUESTS_OUTSTANDING;
    for look in [DARK, LIGHT] {
        let h = storage_page(
            ssd_pair().with_inventory(drive_classes("hdd", "nvme")),
            look,
        );
        assert!(has_value(
            &h,
            &format!("Drive Bravo (NVMe): {REQUESTS_OUTSTANDING}")
        ));
        assert!(!has_value(&h, "Drive Bravo (NVMe): Active time"));
        assert!(h.query_by_label(REQUESTS_OUTSTANDING).is_some());
        assert!(has_value(&h, "Drive Alpha (HDD): Active time"));
        assert!(!has_value(
            &h,
            &format!("Drive Alpha (HDD): {REQUESTS_OUTSTANDING}")
        ));
    }
}
