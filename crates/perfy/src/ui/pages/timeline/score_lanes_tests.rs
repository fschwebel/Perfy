//! Tests of the score lanes (item 283).

use super::*;
use crate::ui::source::ErrorKind;
use perfy_wire::ui::SeriesEnvelope;

fn t(s: i64) -> Timestamp {
    Timestamp::from_secs(1_791_072_000 + s)
}

/// Per second up to the plot's points, per minute beyond; at least one column, at most the wire's limit.
#[test]
fn the_columns_follow_the_resolution_and_the_plot() {
    assert_eq!(columns_for(3600, TimelinePer::Second, 600.0), 600);
    assert_eq!(columns_for(300, TimelinePer::Second, 600.0), 300);
    assert_eq!(columns_for(86_400, TimelinePer::Minute, 900.0), 900);
    assert_eq!(columns_for(600, TimelinePer::Minute, 900.0), 10);
    assert_eq!(columns_for(0, TimelinePer::Second, 600.0), 1);
    assert_eq!(
        columns_for(i64::MAX, TimelinePer::Second, 1.0e12),
        MAX_QUERY_PX
    );
    assert_eq!(columns_for(3600, TimelinePer::Second, f32::NAN), 1);
}

fn col(index: u16, v: f32) -> Column {
    Column {
        index,
        first: v,
        min: v,
        max: v,
        last: v,
    }
}

fn catalogue() -> BTreeMap<SeriesId, SeriesInfo> {
    let gpu = EntityKey::gpu(r"PCI\VEN_1002&DEV_7550&SUBSYS_00000000&REV_C0\4&1").expect("key");
    [
        ("label.score.gpu", gpu.clone()),
        ("label.score.cpu_all", EntityKey::cpu_package(0)),
        ("label.role.gpu", gpu),
        ("label.score.mem", EntityKey::memory()),
    ]
    .into_iter()
    .enumerate()
    .map(|(i, (m, e))| {
        let id = SeriesId(u32::try_from(i).expect("few") + 1);
        let desc = perfy_model::metrics::desc(m, e, "analytics").expect("a series");
        (
            id,
            SeriesInfo {
                id,
                desc,
                domain: crate::ui::model::Domain::Cpu,
                metric_label: String::new(),
                entity_label: String::new(),
            },
        )
    })
    .collect()
}

/// One lane per score series with a drawn column, in the catalogue order, never for a role; values that are not
/// finite, below the faint level or out of the columns are not drawn, huge ones are clamped; the hover names the
/// value of the column under the pointer.
#[test]
fn lanes_draw_finite_scores_in_catalogue_order() {
    let key = Key {
        from: t(0),
        to: t(4),
        labelled_to: t(4),
        px: 4,
        refresh: 0,
        connection: None,
    };
    let columns = vec![
        (
            SeriesId(1),
            vec![col(0, 0.97), col(1, f32::NAN), col(9, 1.0)],
        ),
        (SeriesId(2), vec![col(0, 1.0e30), col(2, -1.0)]),
        (SeriesId(3), vec![col(0, 3.0)]),
        (SeriesId(4), vec![col(0, 0.01), col(1, f32::INFINITY)]),
    ];
    let lanes = lanes(&(key, columns), &catalogue(), &DeviceNames::default(), true);
    let names: Vec<&str> = lanes.iter().map(|l| l.name.as_str()).collect();
    assert_eq!(names, ["CPU (all cores) score", "GPU score"]);
    assert_eq!(lanes[0].lane.segments.len(), 1);
    assert_eq!(lanes[1].lane.segments.len(), 1);
    assert_eq!(
        (lanes[1].lane.segments[0].from, lanes[1].lane.segments[0].to),
        (t(0).micros(), t(1).micros())
    );
    let p = FormatProfile::en_us();
    assert_eq!(
        lanes[1]
            .value_at(t(0).micros() + 500_000, &p, false)
            .as_deref(),
        Some("GPU score: 0.97")
    );
    assert_eq!(lanes[1].value_at(t(1).micros(), &p, false), None);
    assert_eq!(lanes[1].value_at(t(9).micros(), &p, false), None);
    assert_eq!(lanes[1].value_at(i64::MIN, &p, false), None);
    let wide = Key {
        from: t(0),
        to: t(40),
        labelled_to: t(40),
        px: 4,
        refresh: 0,
        connection: None,
    };
    let lanes = super::lanes(
        &(wide, vec![(SeriesId(1), vec![col(0, 0.5)])]),
        &catalogue(),
        &DeviceNames::default(),
        false,
    );
    let hover = lanes[0]
        .value_at(t(5).micros(), &p, false)
        .expect("a value");
    assert!(
        hover.starts_with("GPU score: highest 0.50 over "),
        "{hover}"
    );
}

/// BC-2999, BC-2952 (item 302): a lane names its drive as the Saturation rows do, by its letters and medium with its
/// full name on hover, or by its model without an inventory; never by its entity key (escaped model, serial number).
/// A drive the inventory no longer lists has no lane, whatever its scores.
#[test]
fn lanes_name_drives_by_their_device_and_skip_drives_no_longer_connected() {
    let key = Key {
        from: t(0),
        to: t(4),
        labelled_to: t(4),
        px: 4,
        refresh: 0,
        connection: None,
    };
    let drive = |model: &str| EntityKey::disk(model, "S3R1AL-T35T-0001").expect("key");
    let series: BTreeMap<SeriesId, SeriesInfo> = [
        drive("ST8000DM004-2CX188"),
        drive("CBM Flash Disk"),
        drive("WD_BLACK SN850X 4000GB"),
    ]
    .into_iter()
    .enumerate()
    .map(|(i, e)| {
        let id = SeriesId(u32::try_from(i).expect("few") + 1);
        let desc =
            perfy_model::metrics::desc("label.score.disk", e, "analytics").expect("a series");
        (
            id,
            SeriesInfo {
                id,
                desc,
                domain: crate::ui::model::Domain::Disk,
                metric_label: String::new(),
                entity_label: String::new(),
            },
        )
    })
    .collect();
    let columns = vec![
        (SeriesId(1), vec![col(0, 0.8)]),
        (SeriesId(2), vec![col(0, 0.9)]),
        (SeriesId(3), vec![col(1, 0.3)]),
    ];
    let devices = DeviceNames::from_items([
        ("disk.0.model", "ST8000DM004-2CX188"),
        ("disk.0.class", "hdd"),
        ("disk.0.volumes", "D:"),
        ("disk.1.model", "WD_BLACK SN850X 4000GB"),
        ("disk.1.class", "nvme"),
        ("disk.1.volumes", "C:"),
    ]);
    let made = lanes(&(key, columns.clone()), &series, &devices, true);
    let names: Vec<&str> = made.iter().map(|l| l.name.as_str()).collect();
    assert_eq!(names, ["Disk D: (HDD) score", "Disk C: (NVMe) score"]);
    assert_eq!(
        made[0].lane.hover.as_deref(),
        Some(
            "Disk D: ST8000DM004-2CX188 (HDD): saturation score, 0 to 1 (not a utilisation), the highest of each \
             column; darker is higher"
        )
    );
    let p = FormatProfile::en_us();
    assert_eq!(
        made[0]
            .value_at(t(0).micros() + 500_000, &p, false)
            .as_deref(),
        Some("Disk D: (HDD) score: 0.80")
    );
    let unlisted = lanes(&(key, columns), &series, &DeviceNames::default(), true);
    let names: Vec<&str> = unlisted.iter().map(|l| l.name.as_str()).collect();
    assert_eq!(
        names,
        [
            "Disk CBM Flash Disk score",
            "Disk ST8000DM004-2CX188 score",
            "Disk WD_BLACK SN850X 4000GB score"
        ]
    );
    for l in made.iter().chain(&unlisted) {
        for text in [Some(&l.name), l.lane.hover.as_ref()].into_iter().flatten() {
            assert!(
                !text.contains("%20") && !text.contains("S3R1AL") && !text.contains("disk/"),
                "{text}"
            );
        }
    }
}

/// The answer is complete once every part has arrived; an answer to an older request is not taken; an error is kept.
#[test]
fn the_lanes_take_their_parts_and_ignore_others() {
    let key = Key {
        from: t(0),
        to: t(60),
        labelled_to: t(60),
        px: 60,
        refresh: 0,
        connection: None,
    };
    let mut s = ScoreLanes {
        asked: Some(Asked {
            key,
            pending: vec![3, 4],
            parts: Vec::new(),
        }),
        ..ScoreLanes::default()
    };
    let part = |id: u32| {
        Ok(SeriesData {
            tier: perfy_wire::ui::Tier::Raw,
            series: vec![SeriesEnvelope {
                id: SeriesId(id),
                columns: vec![col(0, 0.5)],
                gaps: Vec::new(),
            }],
        })
    };
    assert!(!s.accept(2, &part(1), t(0)));
    assert!(s.accept(3, &part(1), t(0)));
    assert!(s.data.is_none());
    assert!(s.accept(4, &part(2), t(0)));
    assert_eq!(s.data.as_ref().map(|(k, c)| (*k, c.len())), Some((key, 2)));
    assert_eq!(s.last_key(), Some(key));
    s.asked = Some(Asked {
        key,
        pending: vec![5],
        parts: Vec::new(),
    });
    assert!(s.accept(5, &Err(SourceError::new(ErrorKind::Server, "x")), t(0)));
    assert!(s.error.is_some());
    assert!(s.data.is_some(), "the last answer stays");
}

/// `s` asking `key` with the one request `request`.
fn asking(s: &mut ScoreLanes, key: Key, request: u64) {
    s.asked = Some(Asked {
        key,
        pending: vec![request],
        parts: Vec::new(),
    });
}

/// BC-91 (item 297): a refused key is not asked again at every frame: it waits 2 s, then twice as long at each refusal
/// that follows, at most a minute; another key is asked at once; an answer ends the waits. Before, a key refused
/// without an earlier answer kept was due again at once.
#[test]
fn a_refused_key_waits_before_it_is_asked_again() {
    let key = Key {
        from: t(0),
        to: t(60),
        labelled_to: t(60),
        px: 60,
        refresh: 0,
        connection: None,
    };
    let other = Key {
        from: t(60),
        to: t(120),
        labelled_to: t(120),
        px: 60,
        refresh: 0,
        connection: None,
    };
    let refused = Err(SourceError::new(ErrorKind::Server, "BadRequest"));
    let mut s = ScoreLanes::default();
    assert!(s.due(key, t(0)));
    asking(&mut s, key, 1);
    assert!(!s.due(key, t(0)), "in flight");
    assert!(s.accept(1, &refused, t(0)));
    // A frame every 16 ms for the first 2 s: not due.
    for ms in (0..2_000).step_by(16) {
        let now = Timestamp::from_micros(t(0).micros() + ms * 1_000);
        assert!(!s.due(key, now), "{ms} ms after the refusal");
    }
    assert!(s.due(key, t(2)));
    assert!(s.due(other, t(0)), "another key at once");
    // Refused again: 4 s, then 8 s, ... at most a minute.
    let mut at = 2;
    for (request, wait) in (10..).zip([4, 8, 16, 32, 60, 60, 60]) {
        asking(&mut s, key, request);
        assert!(s.accept(request, &refused, t(at)));
        assert!(!s.due(key, t(at + wait - 1)), "{wait} s");
        assert!(s.due(key, t(at + wait)), "{wait} s");
        at += wait;
    }
    // A clock gone back holds the key a minute at most.
    assert!(s.due(key, t(-86_400)));
    // An answer ends the waits: the next refusal waits 2 s again.
    asking(&mut s, other, 100);
    assert!(s.accept(
        100,
        &Ok(SeriesData {
            tier: perfy_wire::ui::Tier::Raw,
            series: Vec::new()
        }),
        t(at)
    ));
    assert!(s.refused.is_none());
    asking(&mut s, key, 101);
    assert!(s.accept(101, &refused, t(at)));
    assert!(s.due(key, t(at + 2)));
    // Section 15: a refusal at the end of time does not overflow.
    asking(&mut s, key, 102);
    assert!(s.accept(102, &refused, Timestamp::from_micros(i64::MAX)));
    assert!(!s.due(key, Timestamp::from_micros(i64::MAX - 1)));
}

/// Item 310 (BC-221): "Refresh" or F5 and a new connection ask the scores of the same range again, once; a refusal
/// then waits as any other, until the next "Refresh" or connection. Before, a range asked or answered last was not
/// asked again, and "Refresh" left the scores of before.
#[test]
fn a_refresh_or_a_new_connection_asks_the_scores_of_the_same_range_again() {
    let shown = Key {
        from: t(0),
        to: t(60),
        labelled_to: t(60),
        px: 60,
        refresh: 0,
        connection: Some(t(-5)),
    };
    let mut s = ScoreLanes::default();
    asking(&mut s, shown, 1);
    let none = Ok(SeriesData {
        tier: perfy_wire::ui::Tier::Raw,
        series: Vec::new(),
    });
    assert!(s.accept(1, &none, t(0)));
    assert!(!s.due(shown, t(0)), "answered");
    let refreshed = Key {
        refresh: 1,
        ..shown
    };
    assert!(s.due(refreshed, t(0)), "Refresh or F5");
    asking(&mut s, refreshed, 2);
    assert!(!s.due(refreshed, t(0)), "in flight");
    let refused = Err(SourceError::new(ErrorKind::Server, "BadRequest"));
    assert!(s.accept(2, &refused, t(0)));
    assert!(!s.due(refreshed, t(1)), "refused: it waits");
    let reconnected = Key {
        connection: Some(t(30)),
        ..refreshed
    };
    assert!(s.due(reconnected, t(1)), "a new connection");
    assert!(
        s.due(
            Key {
                refresh: 2,
                ..refreshed
            },
            t(1)
        ),
        "Refresh again"
    );
}

/// Item 618 (BC-3790): the Timeline answer of the range asked once more for its pending end, which ends its labelled
/// part later, asks the scores of the same range again, once; before, their last seconds stayed undrawn until
/// "Refresh".
#[test]
fn the_answer_of_a_pending_end_asks_the_scores_again() {
    let pending = Key {
        from: t(0),
        to: t(60),
        labelled_to: t(57),
        px: 60,
        refresh: 0,
        connection: Some(t(-5)),
    };
    let mut s = ScoreLanes::default();
    asking(&mut s, pending, 1);
    let none = Ok(SeriesData {
        tier: perfy_wire::ui::Tier::Raw,
        series: Vec::new(),
    });
    assert!(s.accept(1, &none, t(0)));
    let labelled = Key {
        labelled_to: t(60),
        ..pending
    };
    assert_eq!((s.due(pending, t(0)), s.due(labelled, t(0))), (false, true));
}
