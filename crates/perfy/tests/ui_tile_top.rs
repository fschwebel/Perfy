//! DEC-251 (item 479): the top of the Frames, Storage, Network and Power tiles. Frames scale to the highest refresh
//! rate of the game's display (at least 120 Hz); the others to the highest 1-minute mean the service records
//! (`QueryRecords`), at least the stepped top of the last 5 minutes. The top is written discreetly in the tile's
//! corner, top right, never over the title or the number, at every width and in both themes. Driven through the real
//! Now page over a trace source that answers the records.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use common::*;
use eframe::egui;
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};
use perfy::ui::app::App;
use perfy::ui::source::trace::TraceSource;
use perfy::ui::widgets::tile;
use perfy_model::identity::EntityKey;
use perfy_model::time::Timestamp;
use perfy_model::units::Unit;
use perfy_replay::scenario::{ScenarioBuilder, Signal};
use perfy_wire::records::{Component, GroupRecord, MinuteRecord};
use perfy_wire::ui::{InventoryItem, InventoryKey, InventorySnapshot};

/// Window widths: wide, usual and narrow enough for the strip to take two rows.
const WIDTHS: [f32; 3] = [1920.0, 1280.0, 800.0];

fn item(k: &str, v: &str) -> InventoryItem {
    InventoryItem {
        key: InventoryKey::new(k).expect("key"),
        value: v.to_owned(),
    }
}

/// The fixture's inventory with a 144 Hz primary display.
fn inventory(extra: &[(&str, &str)]) -> InventorySnapshot {
    let mut items = vec![item("display.0.refresh_rates", "60.00, 144.00 Hz")];
    items.extend(extra.iter().map(|(k, v)| item(k, v)));
    items.sort_by(|a, b| a.key.cmp(&b.key));
    InventorySnapshot {
        taken_at: last_tick(&fixture_trace()),
        items,
    }
}

fn record(mean: f32) -> GroupRecord {
    GroupRecord {
        since: Some(Timestamp::from_secs(1_791_000_000)),
        record: Some(MinuteRecord {
            at: Timestamp::from_secs(1_791_000_060),
            mean,
        }),
    }
}

/// 100 Mbit/s received (12.5 MB/s) and 400 W of CPU and graphics power: above the fixture's 5 minutes.
fn records() -> Vec<(Component, GroupRecord)> {
    vec![
        (Component::NetworkAdapters, record(12.5e6)),
        (Component::ProcessorAndGraphics, record(400.0)),
    ]
}

fn now_page(source: TraceSource, look: Look, width: f32) -> Harness<'static, App> {
    let mut h = source_harness(source, look);
    h.set_size(egui::vec2(width, 1400.0));
    h.run();
    h
}

fn fixture(look: Look, width: f32) -> Harness<'static, App> {
    now_page(
        fixture_source()
            .with_inventory(inventory(&[]))
            .with_records(records()),
        look,
        width,
    )
}

fn rect_of(h: &Harness<'static, App>, name: &str) -> egui::Rect {
    h.get_by_label(name).rect()
}

/// The tiles whose corner the fixture writes.
const CORNERED: [&str; 3] = ["Frames", "Network", "Power (estimated)"];

/// The corner of each tile without a known maximum is at the top right of its chart, in the tile, on no other text:
/// not on the title, not on the number, not on a line, at every width and in both themes.
#[test]
fn the_corner_is_top_right_and_on_no_other_text_at_every_width() {
    for look in [DARK, LIGHT] {
        for width in WIDTHS {
            let h = fixture(look, width);
            for title in CORNERED {
                let what = format!("{title} at {width} points");
                let area = tile::drawn_state(&h.ctx, title).expect("drawn").area;
                let corner = rect_of(&h, &tile::corner_name(title));
                assert!(area.expand(0.5).contains_rect(corner), "{what}: {corner:?}");
                // Right-aligned inside the frame's padding (8 points and the stroke).
                assert!(area.right() - corner.right() <= 10.0, "{what}: {corner:?}");
                let headline = rect_of(&h, &tile::accessible_name(title));
                assert!(
                    corner.bottom() <= headline.top() + 0.5,
                    "{what}: above the number"
                );
                // The title: the node of the title's text inside the tile.
                let titles: Vec<egui::Rect> = h
                    .query_all_by_label(title)
                    .map(|n| n.rect())
                    .filter(|r| area.contains_rect(*r))
                    .collect();
                assert_eq!(titles.len(), 1, "{what}: {titles:?}");
                assert!(!corner.intersects(titles[0]), "{what}: on the title");
                // Every other text of the tile.
                let name = tile::accessible_name(title);
                let skip = [
                    tile::chart_name(title),
                    tile::trend_name(title),
                    tile::corner_name(title),
                ];
                for node in h.query_all_by_label_contains(&name) {
                    let label = node.accesskit_node().label().unwrap_or_default();
                    if skip.contains(&label) {
                        continue;
                    }
                    assert!(!corner.intersects(node.rect()), "{what}: on {label}");
                }
            }
        }
    }
}

/// "max 144 Hz": the corner of a top in `unit` (decision 488, option A).
fn max(p: &perfy::ui::format::FormatProfile, unit: Unit, metric: &str, top: f64) -> String {
    format!("max {}", p.top_compact(unit, metric, top))
}

/// The tile's hover text: the tooltip of its click target (a tooltip is a label, whose text AccessKit keeps as its
/// value and label).
fn hover_text(h: &mut Harness<'static, App>, title: &str) -> String {
    let target = if title == perfy::ui::pages::now::POWER_TITLE {
        [
            perfy::ui::pages::now::POWER_OPEN_SETTINGS,
            perfy::ui::pages::now::POWER_OPEN_HISTORY,
        ]
        .into_iter()
        .find(|n| h.query_by_label(n).is_some())
        .expect("the Power tile's target")
        .to_owned()
    } else {
        tile::open_name(title)
    };
    // Nothing shows the sentence before the pointer is on the tile (the chart's description is its value, not a label).
    assert!(
        h.query_all_by_label_contains("Chart scale: 0 to ")
            .next()
            .is_none(),
        "{title}: a sentence before the hover"
    );
    h.get_by_label(&target).hover();
    h.run_steps(60);
    let text = h
        .query_all_by_label_contains("Chart scale: 0 to ")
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

/// The corners say the tops after "max": the 144 Hz display for Frames, Network's record (100 Mbit/s, above its 5
/// minutes), Power's; the chart's description and the hover text say what each top is.
#[test]
fn the_corners_say_the_tops_in_both_themes() {
    for look in [DARK, LIGHT] {
        let mut h = fixture(look, 1920.0);
        let p = profile(look);
        assert_eq!(
            value_of(&h, &tile::corner_name("Frames")),
            max(&p, Unit::Hertz, "session.display.refresh", 144.0)
        );
        let frames = format!(
            "Chart scale: 0 to {}, the highest refresh rate the display that shows the game advertises, at least \
             120 Hz",
            p.top_compact(Unit::Hertz, "session.display.refresh", 144.0)
        );
        let record = f64::from(12.5e6f32);
        assert_eq!(
            value_of(&h, &tile::corner_name("Network")),
            max(&p, Unit::BytePerSecond, "net.rx", record)
        );
        let network = format!(
            "Chart scale: 0 to {}, the highest 1-minute average since the network adapters last changed",
            p.top_compact(Unit::BytePerSecond, "net.rx", record)
        );
        assert_eq!(
            value_of(&h, &tile::chart_name("Network")),
            format!(
                "last 5 minutes, scale {} (the highest 1-minute average since the network adapters last changed)",
                p.range_compact(Unit::BytePerSecond, "net.rx", 0.0, record)
            )
        );
        // Item 623 (A-14): the scale once, in the chart's unit (fps for Frames, whose corner says Hz).
        let frames_chart = value_of(&h, &tile::chart_name("Frames"));
        assert!(
            frames_chart.ends_with(&format!(
                "fps ({})",
                perfy::ui::pages::now::tops::FRAMES_SCALE
            )) && !frames_chart.contains("Chart scale"),
            "{frames_chart}"
        );
        // Power: the record's wall power, above 400 W (the supply's loss and the rest of the PC).
        let power = value_of(&h, &tile::corner_name("Power (estimated)"));
        assert!(power.starts_with("max ") && power.ends_with('W'), "{power}");
        let power_note = format!(
            "Chart scale: 0 to {}, the highest 1-minute average since the processor or graphics card last changed",
            power.trim_start_matches("max ")
        );
        assert!(
            value_of(&h, &tile::chart_name("Power (estimated)")).ends_with(
                "(the highest 1-minute average since the processor or graphics card last changed)"
            ),
            "{power_note}"
        );
        // The hover text of each tile says what its top is.
        for (title, note) in [
            ("Frames", frames),
            ("Network", network),
            ("Power (estimated)", power_note),
        ] {
            let hover = hover_text(&mut h, title);
            assert!(hover.contains(&note), "{title}: {hover:?}");
        }
        // CPU, GPU and Memory have a known top: no corner.
        for title in ["CPU", "GPU", "Memory"] {
            assert!(!has_value(&h, &tile::corner_name(title)), "{title}");
        }
    }
}

/// The window asks the service for the records of the Network and Power groups (and of the drive while it charts an
/// SSD's rate): each group once, sorted, within the wire's caps.
#[test]
fn the_window_asks_the_records_of_its_tiles() {
    let source = fixture_source()
        .with_inventory(inventory(&[]))
        .with_records(records());
    let asked = source.records_asked();
    let _h = now_page(source, DARK, 1920.0);
    let asked = asked.lock().expect("asked").clone();
    let first = asked.first().expect("asked once");
    let components: Vec<Component> = first.groups.iter().map(|g| g.component).collect();
    assert_eq!(
        components,
        [Component::NetworkAdapters, Component::ProcessorAndGraphics]
    );
    for g in &first.groups {
        assert!(g.ids.is_sorted_by(|a, b| a < b), "{g:?}");
    }
    // Asked again only when due: a few frames later, the same request is not sent again.
    assert_eq!(asked.len(), 1, "{asked:?}");
}

/// Without records (an older service, protocol 8), the tiles keep the stepped top of their 5 minutes and still write
/// it; Frames keeps its display's top.
#[test]
fn without_records_the_tiles_keep_their_stepped_top() {
    let p = profile(DARK);
    let older = now_page(
        fixture_source()
            .with_inventory(inventory(&[]))
            .with_records(records())
            .with_protocol(8),
        DARK,
        1920.0,
    );
    let app = older.state();
    let tiles = perfy::ui::pages::now::tiles(&app.model, app.profile());
    let network = &tiles
        .iter()
        .find(|(_, t)| t.title == "Network")
        .expect("tile")
        .1;
    let values: Vec<f64> = network.sparkline.iter().map(|(_, v)| *v).collect();
    let stepped = tile::sparkline_range(Unit::BytePerSecond, "net.rx", &values, None)
        .expect("a range")
        .1;
    assert_eq!(network.range, Some((0.0, stepped)));
    assert_eq!(
        value_of(&older, &tile::corner_name("Network")),
        max(&p, Unit::BytePerSecond, "net.rx", stepped)
    );
    assert_eq!(
        network.scale_note,
        Some(format!(
            "Chart scale: 0 to {}, a round number above the last 5 minutes",
            p.top_compact(Unit::BytePerSecond, "net.rx", stepped)
        ))
    );
    assert_eq!(
        value_of(&older, &tile::corner_name("Frames")),
        max(&p, Unit::Hertz, "session.display.refresh", 144.0)
    );
}

/// Two NVMe drives over 100 s, Bravo at 300 MB/s (read plus write): its tile charts the rate.
fn ssd_pair() -> TraceSource {
    let end = trace().frames.last().expect("frames").tick;
    let start = Timestamp::from_micros((end.micros() / 1_000_000 - 100) * 1_000_000);
    let mut b = ScenarioBuilder::new("tile_top", "two drives", start, 100).expect("scenario");
    let group = perfy_model::frame::GroupId(7);
    b.group(group, 1_000_000).expect("group");
    let alpha = EntityKey::disk("Drive Alpha", "0000000000000001").expect("disk key");
    let bravo = EntityKey::disk("Drive Bravo", "0000000000000002").expect("disk key");
    for (entity, values) in [(alpha, [1.0, 1.5e6, 0.5e6]), (bravo, [0.3, 2.0e8, 1.0e8])] {
        for (metric, value) in ["disk.busy", "disk.read.bytes", "disk.write.bytes"]
            .into_iter()
            .zip(values)
        {
            b.series(
                group,
                perfy_model::metrics::desc(metric, entity.clone(), "pdh").expect("catalogued"),
                Signal::constant(value),
            )
            .expect("series");
        }
    }
    TraceSource::new(b.build().expect("trace")).with_inventory(InventorySnapshot {
        taken_at: end,
        items: vec![
            item("disk.0.class", "nvme"),
            item("disk.0.model", "Drive Alpha"),
            item("disk.1.class", "nvme"),
            item("disk.1.model", "Drive Bravo"),
        ],
    })
}

/// An SSD's rate tile takes the drives' record above its 5 minutes (800 MB/s over a stepped 500 MB/s) and keeps the
/// stepped top over a lower one; its corner says which, in both themes.
#[test]
fn the_storage_tile_takes_the_drives_record_above_its_five_minutes() {
    for look in [DARK, LIGHT] {
        let p = profile(look);
        for (record_mb, top_mb) in [(800.0f32, 800.0f64), (280.0, 500.0)] {
            let source =
                ssd_pair().with_records(vec![(Component::Drives, record(record_mb * 1e6))]);
            let asked = source.records_asked();
            let h = now_page(source, look, 1920.0);
            let top = top_mb * 1e6;
            let shown = value_of(&h, &tile::corner_name("Storage"));
            assert_eq!(
                shown,
                max(&p, Unit::BytePerSecond, "disk.read.bytes", top),
                "record {record_mb} MB/s"
            );
            let what = if record_mb == 800.0 {
                "the highest 1-minute average since the drives last changed"
            } else {
                "a round number above the last 5 minutes"
            };
            let description = value_of(&h, &tile::chart_name("Storage"));
            assert!(
                description.ends_with(&format!(
                    "scale {} ({what})",
                    p.range_compact(Unit::BytePerSecond, "disk.read.bytes", 0.0, top)
                )),
                "{description}"
            );
            let first = asked
                .lock()
                .expect("asked")
                .first()
                .cloned()
                .expect("asked");
            assert_eq!(first.groups[0].component, Component::Drives);
            assert_eq!(
                first.groups[0].ids.len(),
                2,
                "the drive's read and write rates"
            );
        }
    }
}

/// One NVMe drive over 100 s that reads 4 KiB/s and writes nothing.
fn idle_ssd() -> TraceSource {
    let end = trace().frames.last().expect("frames").tick;
    let start = Timestamp::from_micros((end.micros() / 1_000_000 - 100) * 1_000_000);
    let mut b = ScenarioBuilder::new("tile_top", "an idle drive", start, 100).expect("scenario");
    let group = perfy_model::frame::GroupId(7);
    b.group(group, 1_000_000).expect("group");
    let drive = EntityKey::disk("Drive Alpha", "0000000000000001").expect("disk key");
    for (metric, value) in [
        ("disk.busy", 0.001),
        ("disk.read.bytes", 4096.0),
        ("disk.write.bytes", 0.0),
    ] {
        b.series(
            group,
            perfy_model::metrics::desc(metric, drive.clone(), "pdh").expect("catalogued"),
            Signal::constant(value),
        )
        .expect("series");
    }
    TraceSource::new(b.build().expect("trace")).with_inventory(InventorySnapshot {
        taken_at: end,
        items: vec![
            item("disk.0.class", "nvme"),
            item("disk.0.model", "Drive Alpha"),
        ],
    })
}

/// Item 314 (BC-2957): the tile of an idle SSD (4 KiB/s, a record of 2 KiB/s) scales to one unit of the last decimal
/// its scale is written with, 0.1 MB/s, and its corner and chart description say so, in both themes. Before, its
/// stepped top was 0.005 MB/s and read "max 0.0 MB/s" and "0 to 0.0 MB/s".
#[test]
fn an_idle_drive_scales_its_tile_to_the_last_decimal_of_its_unit_in_both_themes() {
    for look in [DARK, LIGHT] {
        let p = profile(look);
        let source = idle_ssd().with_records(vec![(Component::Drives, record(2048.0))]);
        let h = now_page(source, look, 1920.0);
        let tenth = format!("{}\u{a0}MB/s", p.number(0.1, 1));
        assert_eq!(
            value_of(&h, &tile::corner_name("Storage")),
            format!("max {tenth}")
        );
        let description = value_of(&h, &tile::chart_name("Storage"));
        assert!(
            description.ends_with(&format!(
                "scale 0 to {tenth} (a round number above the last 5 minutes)"
            )),
            "{description}"
        );
    }
}
