//! Compare on a replayed store: F2 builds on four UTC days, wrapped in `perfy run` marks whose wall times
//! drop after "a change" at the start of day 2 (the marks are stored as the pipe session stores them); the
//! label filter compares the runs, the workload filter the BUILD sessions.

use super::*;
use crate::analytics::tests::{T0, replay, write_trace};
use perfy_analyze::SecondInput;
use perfy_store::db::{Access, open};
use perfy_store::event::RunRecord;
use perfy_store::writer::{StagePolicy, Writer};
use perfy_testkit::TestDir;

#[path = "../../perfy-analyze/tests/common/mod.rs"]
#[allow(dead_code, unused_imports, clippy::all)]
mod fixture_common;

const DAY: i64 = 86_400;

fn at(inputs: &[SecondInput], start: i64) -> Vec<SecondInput> {
    inputs
        .iter()
        .map(|i| {
            let mut i = i.clone();
            i.t = Timestamp::from_micros(i.t.micros() + (T0 + start) * SECOND_US);
            i
        })
        .collect()
}

/// Two F2 builds a day on days 0-3 at 10:00 and 12:00; their compile phase is seconds 30-330.
fn starts() -> Vec<i64> {
    (0..4)
        .flat_map(|d| [d * DAY + 10 * 3600, d * DAY + 12 * 3600])
        .collect()
}

fn store(dir: &TestDir) -> std::path::PathBuf {
    let f2 = fixture_common::traces::f2();
    let inputs: Vec<SecondInput> = starts().iter().flat_map(|s| at(&f2, *s)).collect();
    let trace = write_trace(dir, &inputs);
    let db = replay(dir, &trace);
    let conn = open(&db, Access::ReadWrite).expect("open");
    let mut w = Writer::resume(conn, StagePolicy::default()).expect("writer");
    for (n, s) in starts().into_iter().enumerate() {
        let wall: u64 = if s < 2 * DAY {
            300 + n as u64
        } else {
            270 + n as u64
        };
        let at = |off: i64| Timestamp::from_secs(T0 + s + off);
        w.record(Event::Mark {
            ts: at(30),
            stop: false,
            label: "build".to_owned(),
            sid: "S-1-5-21-1-2-3-1001".to_owned(),
            run: None,
            root: None,
        });
        w.record(Event::Mark {
            ts: at(330),
            stop: true,
            label: "build".to_owned(),
            sid: "S-1-5-21-1-2-3-1001".to_owned(),
            run: Some(RunRecord {
                wall_us: wall * 1_000_000,
                exit_code: 0,
                cpu_us: Some(wall * 30_000_000),
            }),
            root: None,
        });
    }
    w.stage().expect("stage");
    db
}

#[test]
fn runs_before_and_after_a_change_compare_with_intervals_and_limiter_shares() {
    let dir = TestDir::new("compare-runs");
    let db = store(&dir);
    let view = StoreView::open(&db).expect("view");
    let now = Timestamp::from_secs(T0 + 4 * DAY);
    let [a, b] = around(Timestamp::from_secs(T0 + 2 * DAY), 2, now);
    let filter = Filter {
        workload: None,
        label: Some("build".to_owned()),
    };
    let c = compare(&view, a, b, &filter, ("before", "after")).expect("compare");
    assert_eq!((c.a.units, c.b.units), (4, 4));
    let wall = c
        .metrics
        .iter()
        .find(|m| m.metric == Metric::WallTime)
        .expect("wall time");
    let (d, ci) = wall.diff.expect("difference");
    assert!((d - (-26.0)).abs() < 1e-9, "{d}");
    let (_, hi) = ci.expect("interval");
    assert!(hi < 0.0, "the runs got faster: {hi}");
    assert_eq!(c.limiters.first().map(|l| l.0.as_str()), Some("CPU_ALL"));
    assert!(c.comparable(), "{:?}", c.warnings);
    perfy_testkit::golden::assert_text(
        &std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/golden/compare-runs.txt"),
        &c.render(),
    );
    let sessions = compare(
        &view,
        a,
        b,
        &Filter {
            workload: Some(Workload::Build),
            label: None,
        },
        ("before", "after"),
    )
    .expect("compare sessions");
    assert_eq!((sessions.a.units, sessions.b.units), (4, 4));
    assert!(
        compare(&view, b, a, &filter, ("x", "y")).is_ok(),
        "swapped windows are still windows"
    );
    assert!(compare(&view, (b.1, b.0), a, &filter, ("x", "y")).is_err());
}

/// DEC-125 (BC-550): the means Compare reports leave IMPLAUSIBLE samples out (before: 6553.5 entered the mean).
#[test]
fn compare_means_ignore_implausible_samples() {
    use perfy_model::frame::{GroupFrame, GroupId, Sample, SampleFlags};
    let dir = TestDir::new("compare-implausible");
    let db = dir.join("perfy.db");
    let conn = open(&db, Access::ReadWrite).expect("open");
    let mut w = Writer::resume(conn, StagePolicy::default()).expect("writer");
    let group = GroupId(1);
    let now = Timestamp::from_secs(T0);
    w.register_group(group, "1s", 1_000_000).expect("group");
    let desc = perfy_model::metrics::desc(
        "gpu.temp",
        perfy_model::identity::EntityKey::gpu(r"PCI\VEN_1002&DEV_7550\4&1").expect("gpu"),
        "d3dkmt",
    )
    .expect("catalogued");
    let id = w.register_series(&desc, group, now).expect("series");
    for n in 0..10i64 {
        let (value, flags) = if n % 2 == 0 {
            (6553.5, SampleFlags::IMPLAUSIBLE)
        } else {
            (50.0, SampleFlags::NONE)
        };
        w.accept(&GroupFrame {
            group,
            tick: Timestamp::from_secs(T0 + n),
            samples: vec![(
                id,
                Sample {
                    value: Some(value),
                    flags,
                },
            )],
        })
        .expect("frame");
    }
    w.stage().expect("stage");
    let view = StoreView::open(&db).expect("view");
    let entries = view.series().expect("series");
    let e = entries.iter().find(|e| e.id == id).expect("entry");
    let mean = mean_of(
        &view,
        &[e],
        Timestamp::from_secs(T0),
        Timestamp::from_secs(T0 + 10),
    )
    .expect("mean");
    assert_eq!(mean, Some(50.0));
}

/// H4-03 (BC-1053): every raise of the classifier version has its row in `LABEL_CHANGES`, so the next raise must
/// say which workloads' labels it can change.
#[test]
fn every_classifier_version_has_its_row() {
    let rows: Vec<u32> = LABEL_CHANGES.iter().map(|(v, _)| *v).collect();
    let expected: Vec<u32> = (2..=perfy_analyze::record::CLASSIFIER_VERSION).collect();
    assert_eq!(rows, expected);
}

/// H4-03: a BUILD session labelled before and after the GAME change of version 3 (and the tag-only raise of
/// version 4) was labelled by the same rules; a GAME or OTHER second before the change was not.
#[test]
fn the_rules_version_follows_only_the_raises_that_change_the_workload() {
    let build: Vec<u32> = (1..=4)
        .map(|v| rules_version(v, Some(Workload::Build)))
        .collect();
    assert_eq!(build, [1, 1, 1, 1]);
    let game: Vec<u32> = (1..=4)
        .map(|v| rules_version(v, Some(Workload::Game)))
        .collect();
    assert_eq!(game, [1, 1, 3, 3]);
    let other: Vec<u32> = (1..=4).map(|v| rules_version(v, None)).collect();
    assert_eq!(other, [1, 2, 3, 3]);
}

/// H4-03: two sides of BUILD units stored by classifier versions 2 and 4 are not marked "Classifier versions
/// differ"; GAME units across the version 3 change still are.
#[test]
fn builds_across_a_classifier_raise_stay_comparable() {
    let unit = |workload: Workload, version: u32| Unit {
        start: Timestamp::from_secs(T0),
        end: Timestamp::from_secs(T0 + 600),
        workload: Some(workload),
        label: None,
        values: vec![(Metric::Duration, 600.0)],
        limiters: Vec::new(),
        seconds: 600,
        coverage: Some(1.0),
        versions: vec![rules_version(version, Some(workload))],
    };
    let side = |name: &str, units: Vec<Unit>| Side {
        name: name.to_owned(),
        from: Timestamp::from_secs(T0),
        to: Timestamp::from_secs(T0 + DAY),
        units,
        mix: Vec::new(),
        coolant_c: None,
    };
    let warned = |w: Workload| {
        compare::compare(
            &side("Before", vec![unit(w, 2), unit(w, 2)]),
            &side("After", vec![unit(w, 4), unit(w, 4)]),
            "",
        )
        .warnings
        .iter()
        .any(|x| x.starts_with("Classifier versions differ"))
    };
    assert_eq!(
        (warned(Workload::Build), warned(Workload::Game)),
        (false, true)
    );
}
