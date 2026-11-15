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
        px: 4,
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
        px: 4,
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

/// The answer is complete once every part has arrived; an answer to an older request is not taken; an error is kept.
#[test]
fn the_lanes_take_their_parts_and_ignore_others() {
    let key = Key {
        from: t(0),
        to: t(60),
        px: 60,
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
    assert!(!s.accept(2, &part(1)));
    assert!(s.accept(3, &part(1)));
    assert!(s.data.is_none());
    assert!(s.accept(4, &part(2)));
    assert_eq!(s.data.as_ref().map(|(k, c)| (*k, c.len())), Some((key, 2)));
    assert_eq!(s.last_key(), Some(key));
    s.asked = Some(Asked {
        key,
        pending: vec![5],
        parts: Vec::new(),
    });
    assert!(s.accept(5, &Err(SourceError::new(ErrorKind::Server, "x"))));
    assert!(s.error.is_some());
    assert!(s.data.is_some(), "the last answer stays");
}
