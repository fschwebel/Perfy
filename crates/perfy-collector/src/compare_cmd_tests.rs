//! Compare on a replayed store: F2 builds on four UTC days, wrapped in `perfy run` marks whose wall times
//! drop after "a change" at the start of day 2 (the marks are stored as the pipe session stores them); the
//! label filter compares the runs, the workload filter the BUILD sessions.

use super::*;
use crate::analytics::tests::{T0, replay, write_trace};
use perfy_analyze::SecondInput;
use perfy_model::inventory::Item;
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

/// The store of LE-05: day 0 holds 15 min of general use, the F3 game (2 min) and 15 min of general use; day 1 the
/// same with the F2 build (5 min of compiling) instead of the game.
fn game_then_build(dir: &TestDir) -> std::path::PathBuf {
    use fixture_common::{add, base, process, trace, traces};
    let general = trace(900, |t| {
        let mut i = base(t);
        i.cpu.busy = Some(0.3);
        i.cpu.busy_core = Some(0.3);
        add(&mut i, [process(700, "editor.exe", 3.0)]);
        i
    });
    let mut inputs = Vec::new();
    for (day, unit) in [(0, traces::f3()), (DAY, traces::f2())] {
        let n = unit.len() as i64;
        inputs.extend(at(&general, day));
        inputs.extend(at(&unit, day + 900));
        inputs.extend(at(&general, day + 900 + n));
    }
    replay(dir, &write_trace(dir, &inputs))
}

/// Regression (LE-05, BC-2682): one Gaming session against one Compiling session, each in a day of mostly general
/// use, compared over all sessions: the units' workloads differ, so the sides are not comparable. The mix of every
/// labelled second of the windows (about 94 % and 86 % general use) found no difference of more than 20 points
/// and called them comparable, so the rows beside it read as effects of the change.
#[test]
fn units_of_different_workloads_are_not_comparable_whatever_the_window_mix() {
    let dir = TestDir::new("compare-unit-mix");
    let view = StoreView::open(&game_then_build(&dir)).expect("view");
    let c = compare(
        &view,
        (Timestamp::from_secs(T0), Timestamp::from_secs(T0 + DAY)),
        (
            Timestamp::from_secs(T0 + DAY),
            Timestamp::from_secs(T0 + 2 * DAY),
        ),
        &Filter::default(),
        ("A", "B"),
    )
    .expect("compare");
    assert_eq!((c.a.units, c.b.units), (1, 1), "one session a side");
    let mix: Vec<&String> = c
        .warnings
        .iter()
        .filter(|w| w.starts_with("Workload mix differs"))
        .collect();
    // LV-07 (BC-2882): Gaming and Compiling both differ, in one warning that names them as the window does.
    assert!(
        mix.len() == 1
            && mix
                .iter()
                .all(|w| w.contains("Gaming 100 %") && w.contains("Compiling 0 % against 100 %")),
        "{:?}",
        c.warnings
    );
    assert!(!c.comparable());
}

/// LE-05: two sides of units of one workload are comparable on the mix whatever else the windows hold, and a side
/// without a labelled unit second leaves the check not checked.
#[test]
fn the_mix_of_one_workload_units_is_comparable() {
    let dir = TestDir::new("compare-unit-mix-same");
    let view = StoreView::open(&game_then_build(&dir)).expect("view");
    let day = |d: i64| {
        (
            Timestamp::from_secs(T0 + d * DAY),
            Timestamp::from_secs(T0 + (d + 1) * DAY),
        )
    };
    let builds = Filter {
        workload: Some(Workload::Build),
        label: None,
    };
    let c = compare(&view, day(1), day(1), &builds, ("A", "B")).expect("compare");
    assert!(
        !c.warnings
            .iter()
            .any(|w| w.starts_with("Workload mix differs")),
        "{:?}",
        c.warnings
    );
    let c = compare(&view, day(0), day(1), &builds, ("A", "B")).expect("compare");
    assert_eq!((c.a.units, c.b.units), (0, 1));
    assert!(
        c.not_checked.iter().any(|n| n.starts_with("workload mix")),
        "{:?}",
        c.not_checked
    );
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
        .map(|v| rules_version(v, Some(Workload::Build), Reached::ALL))
        .collect();
    assert_eq!(build, [1, 1, 1, 1]);
    let game: Vec<u32> = (1..=4)
        .map(|v| rules_version(v, Some(Workload::Game), Reached::ALL))
        .collect();
    assert_eq!(game, [1, 1, 3, 3]);
    let other: Vec<u32> = (1..=4)
        .map(|v| rules_version(v, None, Reached::ALL))
        .collect();
    assert_eq!(other, [1, 2, 3, 3]);
}

/// Item 308: raise 14 counts only on a machine it reaches. Elsewhere a BUILD label of version 14 was labelled by the
/// rules of version 12, the last raise that changed BUILD labels, as one of version 13.
#[test]
fn raise_14_counts_only_where_a_disk_model_holds_a_whitespace_run() {
    let plain = Reached {
        disk_model_run: false,
    };
    let v = |version, reached| rules_version(version, Some(Workload::Build), reached);
    assert_eq!(
        [
            v(13, plain),
            v(14, plain),
            v(13, Reached::ALL),
            v(14, Reached::ALL)
        ],
        [12, 12, 12, 14]
    );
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
        versions: vec![rules_version(version, Some(workload), Reached::ALL)],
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

/// Item 308 (BC-2952): a BUILD session labelled by classifier version 13 at 00:10 and one labelled by version 14 at
/// 04:10 (the next 4 h block), on a store whose inventory snapshot before them holds `facts` (`None`: no snapshot);
/// whether Compare says that the classifier versions differ.
fn versions_differ_across_raise_14(name: &str, facts: Option<Vec<Item>>) -> bool {
    let f2 = fixture_common::traces::f2();
    let second_block = 4 * 3600;
    let inputs: Vec<SecondInput> = [600, second_block + 600]
        .iter()
        .flat_map(|s| at(&f2, *s))
        .collect();
    let h = crate::relabel::tests::live_with_facts(&format!("{name}-live"), &inputs, facts);
    let dir = TestDir::new(name);
    let db = crate::relabel::tests::copy(&h.dir.join("perfy.db"), &dir);
    let block = Timestamp::from_secs(T0 + second_block);
    crate::relabel::tests::stamp(&db, Timestamp::from_micros(i64::MAX), 14, false);
    crate::relabel::tests::stamp(&db, block, 13, false);
    let view = StoreView::open(&db).expect("view");
    let c = compare(
        &view,
        (Timestamp::from_secs(T0), block),
        (block, Timestamp::from_secs(T0 + 2 * second_block)),
        &Filter {
            workload: Some(Workload::Build),
            label: None,
        },
        ("version 13", "version 14"),
    )
    .expect("compare");
    assert_eq!((c.a.units, c.b.units), (1, 1), "one build a side");
    c.warnings
        .iter()
        .any(|w| w.starts_with("Classifier versions differ"))
}

/// The reference machine's inventory with its second drive listed under `model` (its key holds `B Fixture HDD`).
fn facts_listing_the_second_drive_as(model: &str) -> Option<Vec<Item>> {
    Some(crate::relabel::tests::facts_with_second_drive(Some((
        model, "hdd",
    ))))
}

/// Item 308: raise 14 changes labels only where a disk's inventory model holds a whitespace run. On a machine
/// without one, a build labelled by version 13 and one labelled by version 14 were labelled by the same rules.
#[test]
fn builds_of_versions_13_and_14_compare_on_a_machine_without_a_double_space_drive() {
    assert!(!versions_differ_across_raise_14(
        "compare-raise-14-plain",
        facts_listing_the_second_drive_as("B Fixture HDD"),
    ));
}

/// Item 308: on a machine whose inventory lists a drive with a double space in its model, raise 14 can change the
/// labels, so a build of version 13 and one of version 14 are not comparable.
#[test]
fn builds_of_versions_13_and_14_do_not_compare_on_a_machine_with_a_double_space_drive() {
    assert!(versions_differ_across_raise_14(
        "compare-raise-14-double-space",
        facts_listing_the_second_drive_as("B  Fixture  HDD"),
    ));
}

/// Item 308: without an inventory snapshot in effect, Compare cannot tell whether raise 14 changed the labels, and
/// keeps the two builds not comparable.
#[test]
fn builds_of_versions_13_and_14_do_not_compare_without_an_inventory_snapshot() {
    assert!(versions_differ_across_raise_14(
        "compare-raise-14-no-snapshot",
        None
    ));
}

/// BC-2882 (#130): the filter's text, shown on the Compare page, names the workload as the window does.
#[test]
fn the_workload_filter_is_named_as_the_window_names_it() {
    let filter = |w| Filter {
        workload: Some(w),
        label: None,
    };
    assert_eq!(filter(Workload::Game).text(), "Gaming sessions");
    assert_eq!(filter(Workload::Build).text(), "Compiling sessions");
    assert_eq!(filter(Workload::Ai).text(), "Local AI sessions");
}
