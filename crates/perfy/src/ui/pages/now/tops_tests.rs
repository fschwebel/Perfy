//! DEC-251: the top of the Frames tile from the game's display, and the records' tops of the other tiles.

use super::*;
use perfy_wire::records::{GroupRecord, MinuteRecord, Records};
use perfy_wire::ui::{InventoryItem, InventoryKey, InventorySnapshot};

/// An inventory getter over `facts`.
fn facts<'a>(facts: &'a [(&'a str, &'a str)]) -> impl Fn(&str) -> Option<&'a str> {
    move |key| facts.iter().find(|(k, _)| *k == key).map(|(_, v)| *v)
}

const TWO_DISPLAYS: [(&str, &str); 3] = [
    ("display.0.refresh_rates", "60.00 Hz"),
    ("display.1.refresh_rates", "60.00, 144.00 Hz"),
    ("display.1.vrr", "48-165 Hz"),
];

#[test]
fn the_frames_top_is_the_highest_rate_the_games_display_advertises() {
    // The game on display 1: its VRR range's upper bound, above its timings.
    assert_eq!(frames_top(Some(1.0), facts(&TWO_DISPLAYS)), 165.0);
    // On display 0, a 60 Hz display: the floor, so it reads at half height.
    assert_eq!(frames_top(Some(0.0), facts(&TWO_DISPLAYS)), FRAMES_FLOOR_HZ);
    let fast = [("display.0.refresh_rates", "60.00, 240.00 Hz")];
    assert_eq!(frames_top(Some(0.0), facts(&fast)), 240.0);
}

/// Without a valid index (none, not a whole number, outside 0 to 15) the top is display 0's.
#[test]
fn without_a_valid_index_the_top_is_the_first_displays() {
    let first_fast = [
        ("display.0.refresh_rates", "60.00, 144.00 Hz"),
        ("display.1.refresh_rates", "240.00 Hz"),
    ];
    for index in [
        None,
        Some(f64::NAN),
        Some(f64::INFINITY),
        Some(-1.0),
        Some(1.5),
        Some(16.0),
        Some(1e300),
    ] {
        assert_eq!(frames_top(index, facts(&first_fast)), 144.0, "{index:?}");
    }
    assert_eq!(frames_top(Some(1.0), facts(&first_fast)), 240.0);
    assert_eq!(frames_top(Some(15.0), facts(&first_fast)), FRAMES_FLOOR_HZ);
}

/// No display fact, or only values that are no refresh rate, gives 120 Hz.
#[test]
fn without_display_facts_the_top_is_120_hz() {
    assert_eq!(frames_top(Some(0.0), facts(&[])), 120.0);
    let absurd = [
        ("display.0.refresh_rates", "1e300, -5, NaN, inf, abc Hz"),
        ("display.0.vrr", "48-5000 Hz"),
    ];
    assert_eq!(frames_top(Some(0.0), facts(&absurd)), 120.0);
    // A valid rate among absurd ones is kept.
    let mixed = [("display.0.refresh_rates", "abc, 165.00, 1e300 Hz")];
    assert_eq!(frames_top(None, facts(&mixed)), 165.0);
}

/// The record raises the stepped top, never lowers it; a record that is not a positive finite amount is none.
#[test]
fn a_record_below_the_stepped_top_keeps_the_stepped_top() {
    assert_eq!(recorded_top(Some(500.0), Some(280.0)), Some(500.0));
    assert_eq!(recorded_top(Some(200.0), Some(280.0)), Some(280.0));
    assert_eq!(recorded_top(None, Some(280.0)), Some(280.0));
    assert_eq!(recorded_top(Some(200.0), None), Some(200.0));
    assert_eq!(recorded_top(None, None), None);
    for absurd in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY, -1.0, 0.0, -0.0] {
        assert_eq!(
            recorded_top(Some(200.0), Some(absurd)),
            Some(200.0),
            "{absurd}"
        );
        assert_eq!(recorded_top(None, Some(absurd)), None, "{absurd}");
        assert_eq!(recorded_top(Some(absurd), None), None, "{absurd}");
    }
    // A huge finite record is a top (the chart is flat under it, and nothing panics).
    assert_eq!(recorded_top(Some(200.0), Some(1e300)), Some(1e300));
}

/// A group is its ids sorted, each once, at most its share of the query.
#[test]
fn a_group_is_sorted_unique_and_bounded() {
    let ids = |v: &[u32]| v.iter().copied().map(SeriesId).collect::<Vec<_>>();
    let g = group(Component::Drives, ids(&[9, 3, 3, 7]), 16).expect("a group");
    assert_eq!(g.ids, ids(&[3, 7, 9]));
    let many: Vec<SeriesId> = (0..40).map(SeriesId).collect();
    let g = group(Component::NetworkAdapters, many, 99).expect("a group");
    assert_eq!(g.ids.len(), MAX_RECORD_GROUP_IDS);
    assert_eq!(group(Component::Drives, Vec::new(), 16), None);
}

fn query_of(groups: &[(Component, &[u32])]) -> RecordsQuery {
    RecordsQuery {
        groups: groups
            .iter()
            .map(|(c, ids)| RecordGroup {
                component: *c,
                ids: ids.iter().copied().map(SeriesId).collect(),
            })
            .collect(),
    }
}

fn record(mean: f32) -> GroupRecord {
    GroupRecord {
        since: None,
        record: Some(MinuteRecord {
            at: Timestamp::from_secs(1_791_099_960),
            mean,
        }),
    }
}

/// A tile takes the record of its own group only: another group, an error, or a reply of another length is none.
#[test]
fn a_tile_takes_the_record_of_its_own_group_only() {
    let q = query_of(&[
        (Component::Drives, &[1, 2]),
        (Component::NetworkAdapters, &[5]),
    ]);
    let drives = q.groups[0].clone();
    let net = q.groups[1].clone();
    let mut model = Model::default();
    assert_eq!(record_of(&model, &drives), None, "no answer");
    *model.records = Some((
        q.clone(),
        Ok(Records {
            groups: vec![record(2.8e8), record(1.25e6)],
        }),
    ));
    assert_eq!(record_of(&model, &drives), Some(f64::from(2.8e8f32)));
    assert_eq!(record_of(&model, &net), Some(f64::from(1.25e6f32)));
    let other = query_of(&[(Component::Drives, &[1, 3])]).groups[0].clone();
    assert_eq!(
        record_of(&model, &other),
        None,
        "the followed drive changed"
    );
    *model.records = Some((
        q.clone(),
        Ok(Records {
            groups: vec![record(2.8e8)],
        }),
    ));
    assert_eq!(
        record_of(&model, &drives),
        None,
        "a reply of another length"
    );
    *model.records = Some((
        q,
        Err(crate::ui::source::SourceError::new(
            crate::ui::source::ErrorKind::Unsupported,
            "older service",
        )),
    ));
    assert_eq!(record_of(&model, &drives), None, "an error");
}

/// The records are asked at once, again every 5 minutes, and after 30 s when the groups or the inventory changed; a
/// clock set back asks again.
#[test]
fn the_records_are_asked_at_once_then_every_five_minutes_or_on_a_change() {
    let t = |s: i64| Timestamp::from_secs(1_791_099_960 + s);
    let q = query_of(&[(Component::NetworkAdapters, &[5])]);
    let changed = query_of(&[(Component::NetworkAdapters, &[5, 6])]);
    let mut asked = Asked::default();
    assert!(asked.due(t(0), &q, 1));
    asked.sent(t(0), q.clone(), 1);
    assert!(!asked.due(t(10), &q, 1));
    assert!(!asked.due(t(10), &changed, 1), "a change waits 30 s");
    assert!(!asked.due(t(10), &q, 2));
    assert!(asked.due(t(30), &changed, 1));
    assert!(asked.due(t(30), &q, 2), "the inventory changed");
    assert!(!asked.due(t(299), &q, 1));
    assert!(asked.due(t(300), &q, 1));
    assert!(asked.due(t(-1), &q, 1), "a clock set back");
}

fn inventory(items: &[(&str, &str)]) -> Option<Option<InventorySnapshot>> {
    Some(Some(InventorySnapshot {
        taken_at: Timestamp::from_secs(1_791_099_960),
        items: items
            .iter()
            .map(|(k, v)| InventoryItem {
                key: InventoryKey::new(k).expect("key"),
                value: (*v).to_owned(),
            })
            .collect(),
    }))
}

fn with_space(number: &str, unit: &str) -> String {
    format!("{number}{}{unit}", crate::ui::format::UNIT_SPACE)
}

/// "max 144 Hz": the corner's text (decision 488, option A).
fn max(number: &str, unit: &str) -> String {
    format!("max {}", with_space(number, unit))
}

/// Frames faster than the top are drawn at the top: a 240 fps second under a 144 Hz display's top sits on the
/// tile's top edge, a 72 fps second at half height. The corner says the top after "max", and the scale note what it is.
#[test]
fn frames_faster_than_the_top_are_drawn_at_the_top() {
    let mut model = Model::default();
    *model.inventory = inventory(&[("display.0.refresh_rates", "60.00, 144.00 Hz")]);
    let profile = FormatProfile::en_us();
    let t = frames(Tile::default(), &model, &profile);
    assert_eq!(t.range, Some((0.0, 144.0)));
    assert_eq!(t.corner, Some(max("144", "Hz")));
    assert_eq!(
        t.scale_range,
        Some(format!("0 to {}", with_space("144", "fps")))
    );
    assert_eq!(
        t.scale_note.as_deref(),
        Some(
            format!(
                "Chart scale: 0 to {}, the highest refresh rate the display that shows the game advertises, at \
                 least 120 Hz",
                with_space("144", "Hz")
            )
            .as_str()
        )
    );
    let rect = eframe::egui::Rect::from_min_size(
        eframe::egui::pos2(0.0, 0.0),
        eframe::egui::vec2(100.0, 100.0),
    );
    let runs = crate::ui::widgets::tile::chart_runs(
        &[(0, 240.0), (1_000_000, 72.0)],
        (0, 1_000_000),
        (0.0, 144.0),
        rect,
    );
    assert_eq!(runs[0][0].y, rect.top());
    assert!((runs[0][1].y - 50.0).abs() < 1e-3);
    // Without facts: 120 Hz.
    let t = frames(Tile::default(), &Model::default(), &profile);
    assert_eq!(t.range, Some((0.0, 120.0)));
    assert_eq!(t.corner, Some(max("120", "Hz")));
}

/// A rate tile keeps its stepped top under its record's, takes a higher record, and writes the top in its corner after
/// "max"; its scale note says which top it is. A chart with negative values keeps its symmetric range without a
/// corner.
#[test]
fn a_rate_tile_takes_the_higher_of_its_record_and_its_stepped_top() {
    let profile = FormatProfile::en_us();
    let tile = |range| Tile {
        range,
        ..Tile::default()
    };
    let unit = (Unit::BytePerSecond, "disk.read.bytes");
    let note = |top: &str, what: &str| {
        Some(format!(
            "Chart scale: 0 to {}, {what}",
            with_space(top, "MB/s")
        ))
    };
    let t = recorded(
        tile(Some((0.0, 5e8))),
        &profile,
        unit,
        (Some(2.8e8), DRIVES),
    );
    assert_eq!(t.range, Some((0.0, 5e8)));
    assert_eq!(t.corner, Some(max("500", "MB/s")));
    assert_eq!(
        t.scale_note,
        note("500", "a round number above the last 5 minutes")
    );
    let t = recorded(
        tile(Some((0.0, 2e8))),
        &profile,
        unit,
        (Some(2.8e8), DRIVES),
    );
    assert_eq!(t.range, Some((0.0, 2.8e8)));
    assert_eq!(t.corner, Some(max("280", "MB/s")));
    assert_eq!(
        t.scale_note,
        note(
            "280",
            "the highest 1-minute average since the drives last changed"
        )
    );
    // No record: the stepped top, written.
    let t = recorded(tile(Some((0.0, 2e8))), &profile, unit, (None, DRIVES));
    assert_eq!(t.range, Some((0.0, 2e8)));
    assert_eq!(t.corner, Some(max("200", "MB/s")));
    assert_eq!(
        t.scale_note,
        note("200", "a round number above the last 5 minutes")
    );
    // Absurd values: a symmetric range stays without a corner, nothing without a value or a record.
    let t = recorded(
        tile(Some((-5e8, 5e8))),
        &profile,
        unit,
        (Some(2.8e8), DRIVES),
    );
    assert_eq!(
        (t.range, t.corner, t.scale_note),
        (Some((-5e8, 5e8)), None, None)
    );
    let t = recorded(tile(None), &profile, unit, (Some(f64::NAN), DRIVES));
    assert_eq!((t.range, t.corner), (None, None));
    // Network rates are written in bits; the adapters and the processor or graphics card name their part.
    let t = recorded(
        tile(Some((0.0, 2_500.0))),
        &profile,
        (Unit::BytePerSecond, "net.rx"),
        (Some(2_500.0), ADAPTERS),
    );
    assert_eq!(t.corner, Some(max("20", "kbit/s")));
    assert_eq!(
        t.scale_note,
        Some(format!(
            "Chart scale: 0 to {}, the highest 1-minute average since the network adapters last changed",
            with_space("20", "kbit/s")
        ))
    );
    let t = recorded(
        tile(Some((0.0, 200.0))),
        &profile,
        (Unit::Watt, "power.wall"),
        (Some(520.0), PROCESSOR_OR_GPU),
    );
    assert_eq!(t.corner, Some(max("520", "W")));
    assert_eq!(
        t.scale_note,
        Some(format!(
            "Chart scale: 0 to {}, the highest 1-minute average since the processor or graphics card last changed",
            with_space("520", "W")
        ))
    );
}

/// The Power tile's record is the CPU and graphics power, turned into wall power with the load allowance; one the
/// estimate refuses (above 2 000 W) is none.
#[test]
fn the_power_record_is_turned_into_wall_power() {
    let psu = perfy_model::power::Psu::tier(perfy_model::power::Tier::Gold, 750.0).expect("psu");
    let profile = FormatProfile::en_us();
    let answer = |dc: f32| {
        let mut model = Model::default();
        let q = query_of(&[(Component::ProcessorAndGraphics, &[1])]);
        *model.records = Some((
            q,
            Ok(Records {
                groups: vec![record(dc)],
            }),
        ));
        model
    };
    // No power series in the model: no group, so the stepped top stays.
    let tile = Tile {
        range: Some((0.0, 200.0)),
        ..Tile::default()
    };
    let t = power(tile.clone(), &answer(400.0), &profile, &psu);
    assert_eq!(t.range, Some((0.0, 200.0)));
    let wall = |dc: f64| {
        perfy_model::power::estimate(
            &psu,
            &perfy_model::power::Inputs {
                cpu_w: Some(dc),
                gpu_w: Vec::new(),
                load: None,
            },
        )
        .ok()
        .map(|e| e.wall_w)
    };
    let w = wall(300.0).expect("an estimate");
    assert!(w > 300.0 + psu.allowance().at(None), "{w}");
    assert_eq!(wall(2_500.0), None);
}
