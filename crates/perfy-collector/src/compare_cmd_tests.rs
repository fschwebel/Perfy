//! Compare on a replayed store: F2 builds on four UTC days, wrapped in `perfy run` marks whose wall times
//! drop after "a change" at the start of day 2 (the marks are stored as the pipe session stores them); the
//! label filter compares the runs, the workload filter the BUILD sessions.

use super::*;
use crate::analytics::tests::{T0, replay, write_trace};
use crate::relabel::tests::copy_folded;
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

/// Copies the database of the template `name` into `dir` and returns its path. The template is the database that
/// `build` returns, built in a directory of its own the first time a test of this binary asks for it
/// ([`perfy_testkit::template`], item 510); its tests run in one of the nextest test groups `groups`.
fn template(
    dir: &TestDir,
    name: &str,
    groups: &[&str],
    build: fn(&TestDir) -> std::path::PathBuf,
) -> std::path::PathBuf {
    perfy_testkit::template::copy_into(name, groups, dir.path(), |into| {
        let scratch = TestDir::new(name);
        let db = build(&scratch);
        copy_folded(&db, &into.join(crate::datadir::DB_FILE));
    });
    dir.join(crate::datadir::DB_FILE)
}

/// Records `count` `perfy run` marks in the store at `db`, one a minute from `first` minutes after T0, each committed
/// with a stage row; the writer is closed when it returns.
fn record_marks(db: &std::path::Path, first: i64, count: i64) {
    let mut w = Writer::resume(
        open(db, Access::ReadWrite).expect("open"),
        StagePolicy::default(),
    )
    .expect("writer");
    crate::analytics::tests::no_flush(&w);
    for minute in first..first + count {
        w.record(Event::Mark {
            ts: Timestamp::from_secs(T0 + 60 * minute),
            stop: false,
            label: "build".to_owned(),
            sid: "S-1-5-21-1-2-3-1001".to_owned(),
            run: None,
            root: None,
        });
        w.stage().expect("stage");
    }
}

/// The number of events the store at `db` holds.
fn events(db: &std::path::Path) -> usize {
    StoreView::open(db)
        .expect("view")
        .events(Timestamp::from_secs(0), Timestamp::from_secs(T0 + DAY))
        .expect("events")
        .len()
}

/// Review 510-correctness-1: a writer that closes while another connection is open (here an idle reader) leaves its
/// commits in the log; the template's copy holds them (a copy of the main file alone held 1 mark of 3).
#[test]
fn a_template_copy_holds_the_commits_left_in_the_log() {
    let dir = TestDir::new("compare-fold");
    let db = dir.join(crate::datadir::DB_FILE);
    record_marks(&db, 0, 1);
    let reader = open(&db, Access::ReadOnly).expect("reader");
    record_marks(&db, 1, 2);
    let copy = TestDir::new("compare-fold-copy");
    copy_folded(&db, &copy.join(crate::datadir::DB_FILE));
    drop(reader);
    assert_eq!(events(&copy.join(crate::datadir::DB_FILE)), 3);
}

/// Review 510-correctness-1: while a reader keeps the log busy (a read transaction older than the last commits),
/// the copy fails instead of leaving out the commits the log holds.
#[test]
fn a_store_whose_log_a_reader_keeps_is_not_copied() {
    let dir = TestDir::new("compare-fold-busy");
    let db = dir.join(crate::datadir::DB_FILE);
    record_marks(&db, 0, 1);
    let reader = StoreView::open(&db).expect("reader");
    record_marks(&db, 1, 2);
    let copy = TestDir::new("compare-fold-busy-copy");
    let to = copy.join(crate::datadir::DB_FILE);
    let failed = std::panic::catch_unwind(|| copy_folded(&db, &to)).is_err();
    drop(reader);
    assert_eq!((failed, to.exists()), (true, false));
}

/// The store of [`replayed_builds`], copied into `dir`; returns its database path. Its tests run in the group
/// `compare-builds`, or in `compare-game-then-build` when they also copy that template.
fn store(dir: &TestDir) -> std::path::PathBuf {
    template(
        dir,
        "compare-builds",
        &["compare-builds", "compare-game-then-build"],
        replayed_builds,
    )
}

/// The builds of [`starts`] replayed into `dir`, with their `perfy run` marks; returns the database path.
fn replayed_builds(dir: &TestDir) -> std::path::PathBuf {
    let f2 = fixture_common::traces::f2();
    let inputs: Vec<SecondInput> = starts().iter().flat_map(|s| at(&f2, *s)).collect();
    let trace = write_trace(dir, &inputs);
    let db = replay(dir, &trace);
    let conn = open(&db, Access::ReadWrite).expect("open");
    let mut w = Writer::resume(conn, StagePolicy::default()).expect("writer");
    crate::analytics::tests::no_flush(&w);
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
    let c = compare(
        &view,
        a,
        b,
        &filter,
        ("before", "after"),
        &crate::logging::null(),
    )
    .expect("compare");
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
        &crate::logging::null(),
    )
    .expect("compare sessions");
    assert_eq!((sessions.a.units, sessions.b.units), (4, 4));
    assert!(
        compare(&view, b, a, &filter, ("x", "y"), &crate::logging::null()).is_ok(),
        "swapped windows are still windows"
    );
    assert!(
        compare(
            &view,
            (b.1, b.0),
            a,
            &filter,
            ("x", "y"),
            &crate::logging::null()
        )
        .is_err()
    );
}

/// The store of [`replayed_game_then_build`], copied into `dir`; returns its database path.
fn game_then_build(dir: &TestDir) -> std::path::PathBuf {
    template(
        dir,
        "compare-game-then-build",
        &["compare-game-then-build"],
        replayed_game_then_build,
    )
}

/// The store of LE-05: day 0 holds 15 min of general use, the F3 game (2 min) and 15 min of general use; day 1 the
/// same with the F2 build (5 min of compiling) instead of the game.
fn replayed_game_then_build(dir: &TestDir) -> std::path::PathBuf {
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
        &crate::logging::null(),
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
    // Item 453: two windows of builds that do not overlap (one window against itself leaves every unit out).
    let four_days = TestDir::new("compare-unit-mix-builds");
    let c = compare(
        &StoreView::open(&store(&four_days)).expect("view"),
        (Timestamp::from_secs(T0), Timestamp::from_secs(T0 + 2 * DAY)),
        (
            Timestamp::from_secs(T0 + 2 * DAY),
            Timestamp::from_secs(T0 + 4 * DAY),
        ),
        &builds,
        ("A", "B"),
        &crate::logging::null(),
    )
    .expect("compare");
    assert_eq!((c.a.units, c.b.units), (4, 4));
    assert!(
        !c.warnings
            .iter()
            .any(|w| w.starts_with("Workload mix differs")),
        "{:?}",
        c.warnings
    );
    let c = compare(
        &view,
        day(0),
        day(1),
        &builds,
        ("A", "B"),
        &crate::logging::null(),
    )
    .expect("compare");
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
    crate::analytics::tests::no_flush(&w);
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
        (Timestamp::from_secs(T0), Timestamp::from_secs(T0 + 10)),
        &mut crate::advice_reads::NotReadSeries::default(),
    )
    .expect("mean");
    assert_eq!(mean, Some(50.0));
}

/// Item 637 (BC-3771): a unit's means over 10 CPU temperature series with 1,000 moved ticks rows of their group in the
/// unit's day hold at most `MAX_HELD_SPANS` extents of not-read spans; before, a list held the 10,000 spans of every
/// series and 4 h piece read.
#[test]
fn compare_means_hold_their_not_read_spans_within_the_bound() {
    let dir = TestDir::new("compare-637-spans");
    let t0 = 1_790_985_600_i64;
    let rows: Vec<(i64, i64)> = (0..1_000)
        .map(|k| (t0 + 60 + 80 * k, t0 + 62 + 80 * k))
        .collect();
    let view = StoreView::open(&crate::workload_cmd::span_lists_tests::cpu_store(
        &dir, 10, &rows,
    ))
    .expect("view");
    let entries = view.series().expect("catalogue");
    let series: Vec<&SeriesEntry> = entries.iter().collect();
    let mut held = NotReadSeries::default();
    mean_of(
        &view,
        &series,
        (Timestamp::from_secs(t0), Timestamp::from_secs(t0 + 86_400)),
        &mut held,
    )
    .expect("mean");
    assert!(
        (1..=crate::advice_reads::MAX_HELD_SPANS).contains(&held.extents()),
        "{}",
        held.extents()
    );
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

/// The start of the second build of [`raise_14_store`], in seconds after T0: the 04:00 block.
const RAISE_14_BLOCK: i64 = 4 * 3600;

/// The live store of two F2 builds, at 00:10 and at 04:10 (the next 4 h block), on a machine whose inventory snapshot
/// before them holds `facts` (`None`: no snapshot), copied into `dir`; returns its database path.
fn raise_14_store(dir: &TestDir, facts: Option<Vec<Item>>) -> std::path::PathBuf {
    let f2 = fixture_common::traces::f2();
    let inputs: Vec<SecondInput> = [600, RAISE_14_BLOCK + 600]
        .iter()
        .flat_map(|s| at(&f2, *s))
        .collect();
    let h = crate::relabel::tests::live_with_facts("compare-raise-14-live", &inputs, facts);
    crate::relabel::tests::copy(&h.dir.join("perfy.db"), dir)
}

/// [`raise_14_store`] of a machine that lists its second drive without a whitespace run, copied into `dir` from its
/// template (BC-3333: two tests read it; group `compare-raise-14-plain`); returns its database path.
fn raise_14_plain_store(dir: &TestDir) -> std::path::PathBuf {
    template(
        dir,
        "compare-raise-14-plain",
        &["compare-raise-14-plain"],
        |scratch| raise_14_store(scratch, facts_listing_the_second_drive_as("B Fixture HDD")),
    )
}

/// Item 308 (BC-2952): a BUILD session labelled by classifier version 13 at 00:10 and one labelled by version 14 at
/// 04:10 (the next 4 h block), on the store that `store` copies into a directory (a [`raise_14_store`]), its
/// inventory table `damaged` or not; whether Compare says that the classifier versions differ.
fn versions_differ_across_raise_14(
    name: &str,
    store: fn(&TestDir) -> std::path::PathBuf,
    damaged: bool,
) -> bool {
    let dir = TestDir::new(name);
    let db = store(&dir);
    let block = Timestamp::from_secs(T0 + RAISE_14_BLOCK);
    crate::relabel::tests::stamp(&db, Timestamp::from_micros(i64::MAX), 14, false);
    crate::relabel::tests::stamp(&db, block, 13, false);
    if damaged {
        damage_the_inventory_table(&dir);
    }
    let view = StoreView::open(&db).expect("view");
    let c = compare(
        &view,
        (Timestamp::from_secs(T0), block),
        (block, Timestamp::from_secs(T0 + 2 * RAISE_14_BLOCK)),
        &Filter {
            workload: Some(Workload::Build),
            label: None,
        },
        ("version 13", "version 14"),
        &crate::logging::null(),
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

/// The second drive as a machine without a whitespace run lists it, and as one with a run.
const PLAIN: Option<&str> = Some("B Fixture HDD");
const RUN: Option<&str> = Some("B  Fixture  HDD");

/// A store whose inventory table holds `rows`: (seconds after T0, the model the second drive is listed under, or
/// `None` for a row that does not decode).
fn inventory_store(dir: &TestDir, rows: &[(i64, Option<&str>)]) -> StoreView {
    let db = dir.join("perfy.db");
    let conn = open(&db, Access::ReadWrite).expect("create");
    conn.execute_batch("BEGIN").expect("begin");
    for (s, model) in rows {
        let at = Timestamp::from_secs(T0 + s);
        let data = match model {
            Some(m) => perfy_store::inventory::encode(
                &perfy_model::inventory::Snapshot::new(
                    at,
                    crate::relabel::tests::facts_with_second_drive(Some((m, "hdd"))),
                )
                .expect("snapshot"),
            ),
            None => vec![0xFF, 0x01],
        };
        conn.execute(
            "INSERT INTO inventory_snapshot (ts, data) VALUES (?1, ?2)",
            (at.micros(), data.as_slice()),
        )
        .expect("row");
    }
    conn.execute_batch("COMMIT").expect("commit");
    drop(conn);
    StoreView::open(&db).expect("view")
}

/// A BUILD unit over `[start, end)`, seconds after T0.
fn unit_over(start: i64, end: i64) -> Unit {
    Unit {
        start: Timestamp::from_secs(T0 + start),
        end: Timestamp::from_secs(T0 + end),
        workload: Some(Workload::Build),
        label: None,
        values: Vec::new(),
        limiters: Vec::new(),
        seconds: 0,
        coverage: None,
        versions: Vec::new(),
    }
}

/// Whether raise 14 counts for `units` on the store `view`.
/// The verdict of [`reached_read`] alone.
fn reached(view: &StoreView, units: &[&Unit], log: &Logger) -> Reached {
    reached_read(view, units, log).0
}

fn reached_by(view: &StoreView, units: &[Unit]) -> bool {
    reached(
        view,
        &units.iter().collect::<Vec<_>>(),
        &crate::logging::null(),
    )
    .disk_model_run
}

/// Item 308: under snapshots without a whitespace run, raise 14 does not count.
#[test]
fn units_under_snapshots_without_a_whitespace_run_are_not_reached() {
    let dir = TestDir::new("compare-reached-plain");
    let view = inventory_store(&dir, &[(0, PLAIN), (1300, PLAIN)]);
    assert!(!reached_by(&view, &[unit_over(1000, 1600)]));
}

/// Item 308: a snapshot taken inside a unit counts (the classifier applies it from the next second).
#[test]
fn a_snapshot_taken_inside_a_unit_counts() {
    let dir = TestDir::new("compare-reached-inside");
    let view = inventory_store(&dir, &[(0, PLAIN), (1300, RUN)]);
    assert!(reached_by(&view, &[unit_over(1000, 1600)]));
}

/// Item 308: the classifier applies a snapshot from the second after it was taken (`LabelEngine::step`), so one
/// taken exactly at a unit's start is not in effect at its first second; with no earlier one, Compare cannot tell.
#[test]
fn a_snapshot_taken_at_a_units_start_does_not_cover_it() {
    let dir = TestDir::new("compare-reached-at-start");
    let view = inventory_store(&dir, &[(1000, PLAIN)]);
    assert!(reached_by(&view, &[unit_over(1000, 1600)]));
}

/// Item 308: a unit's first labels carry up to 300 s of the classifier's state, so the snapshot in effect 300 s
/// before the unit counts: here it lists the drive with a run, and a snapshot without one follows 100 s before.
#[test]
fn the_snapshot_in_effect_five_minutes_before_a_unit_counts() {
    let dir = TestDir::new("compare-reached-lookback");
    let view = inventory_store(&dir, &[(1000, RUN), (1700, PLAIN)]);
    assert!(reached_by(&view, &[unit_over(1800, 2400)]));
}

/// Item 308: a read that reaches the snapshot limit (`perfy_store::inventory::MAX_HISTORY` rows, one of which does
/// not decode) may leave out a later snapshot with a run, so raise 14 counts.
#[test]
fn a_read_that_reaches_the_snapshot_limit_counts_raise_14() {
    let dir = TestDir::new("compare-reached-full-read");
    let limit = i64::try_from(perfy_store::inventory::MAX_HISTORY).expect("limit");
    let mut rows: Vec<(i64, Option<&str>)> = vec![(0, PLAIN), (1001, None)];
    rows.extend((2..=limit).map(|n| (1000 + n, PLAIN)));
    rows.push((1000 + limit + 1, RUN));
    let view = inventory_store(&dir, &rows);
    assert!(reached_by(&view, &[unit_over(1000, 1000 + limit + 100)]));
}

/// Overwrites the root page of the inventory table of the store at `dir` (a damaged table: its reads fail).
fn damage_the_inventory_table(dir: &TestDir) {
    use std::io::{Seek, SeekFrom, Write};
    let db = dir.join("perfy.db");
    let conn = open(&db, Access::ReadWrite).expect("open");
    let root = conn
        .query_row(
            "SELECT rootpage FROM sqlite_master WHERE name = 'inventory_snapshot'",
            [],
            |r| r.get::<_, i64>(0),
        )
        .expect("root page");
    let page = conn
        .query_row("PRAGMA page_size", [], |r| r.get::<_, i64>(0))
        .expect("page size");
    conn.execute_batch("PRAGMA wal_checkpoint(TRUNCATE)")
        .expect("checkpoint");
    drop(conn);
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .open(&db)
        .expect("file");
    let at = u64::try_from((root - 1) * page).expect("offset");
    file.seek(SeekFrom::Start(at)).expect("seek");
    file.write_all(&vec![0xA5; usize::try_from(page).expect("size")])
        .expect("garbage");
}

/// Item 308, AGENTS.md section 15: an inventory that cannot be read does not fail Compare: raise 14 counts, and the
/// error is logged once for the run of failed reads (two reads here).
#[test]
fn an_inventory_that_cannot_be_read_counts_raise_14_and_is_logged_once() {
    let dir = TestDir::new("compare-reached-unreadable");
    drop(inventory_store(&dir, &[(0, PLAIN)]));
    damage_the_inventory_table(&dir);
    let view = StoreView::open(&dir.join("perfy.db")).expect("view");
    let memory = perfy_model::log::Memory::default();
    let log = crate::logging::null();
    log.set_level(perfy_model::log::Level::Warn);
    log.add_target(
        Box::new(memory.clone()),
        perfy_model::log::Level::Warn,
        false,
    );
    let unit = unit_over(1000, 1600);
    let verdicts = [
        reached(&view, &[&unit], &log),
        reached(&view, &[&unit], &log),
    ];
    let logged = memory
        .lines()
        .iter()
        .filter(|l| l.contains("the inventory was not read"))
        .count();
    assert_eq!((verdicts, logged), ([Reached::ALL, Reached::ALL], 1));
}

/// A logger whose warnings are kept in memory.
fn warn_log() -> (std::sync::Arc<Logger>, perfy_model::log::Memory) {
    let memory = perfy_model::log::Memory::default();
    let log = crate::logging::null();
    log.set_level(perfy_model::log::Level::Warn);
    log.add_target(
        Box::new(memory.clone()),
        perfy_model::log::Level::Warn,
        false,
    );
    (log, memory)
}

/// The count of "inventory was not read" lines in `memory`.
fn unread_lines(memory: &perfy_model::log::Memory) -> usize {
    memory
        .lines()
        .iter()
        .filter(|l| l.contains("the inventory was not read"))
        .count()
}

/// Item 308, review of b7880b66 (L1): with part of the table damaged, the latest snapshot reads while the history
/// does not; a read that succeeds on its own does not end the run of failed reads, so each comparison does not log
/// again.
#[test]
fn a_read_that_succeeds_alone_does_not_end_a_run_of_failed_reads() {
    let (log, memory) = warn_log();
    let reads: [Option<()>; 3] = [
        inventory_read(Err::<(), _>("damaged page"), &log),
        inventory_read(Ok::<(), &str>(()), &log),
        inventory_read(Err::<(), _>("damaged page"), &log),
    ];
    assert_eq!((reads, unread_lines(&memory)), ([None, Some(()), None], 1));
}

/// Item 308: a comparison whose inventory reads all succeed ends the run, so a later failure is logged again.
#[test]
fn a_comparison_whose_inventory_reads_succeed_ends_a_run_of_failed_reads() {
    let (log, memory) = warn_log();
    let damaged = TestDir::new("compare-reached-run-damaged");
    drop(inventory_store(&damaged, &[(0, PLAIN)]));
    damage_the_inventory_table(&damaged);
    let damaged = StoreView::open(&damaged.join("perfy.db")).expect("damaged view");
    let unit = unit_over(1000, 1600);
    let first = reached(&damaged, &[&unit], &log);
    let good = TestDir::new("compare-reached-run-good");
    let view = StoreView::open(&store(&good)).expect("view");
    let now = Timestamp::from_secs(T0 + 4 * DAY);
    let [a, b] = around(Timestamp::from_secs(T0 + 2 * DAY), 2, now);
    let filter = Filter {
        workload: None,
        label: Some("build".to_owned()),
    };
    let compared = compare(&view, a, b, &filter, ("x", "y"), &log).is_ok();
    let second = reached(&damaged, &[&unit], &log);
    assert_eq!(
        (first, compared, second, unread_lines(&memory)),
        (Reached::ALL, true, Reached::ALL, 2)
    );
}

/// Item 308: the snapshot limit itself: a read of exactly `MAX_HISTORY` rows within the range is whole and counts as
/// read, one more row and raise 14 counts.
#[test]
fn the_snapshot_limit_falls_back_only_beyond_it() {
    let limit = i64::try_from(perfy_store::inventory::MAX_HISTORY).expect("limit");
    let plain = |n: i64| -> Vec<(i64, Option<&str>)> {
        std::iter::once((0, PLAIN))
            .chain((1..=n).map(|k| (1000 + k, PLAIN)))
            .collect()
    };
    let full = TestDir::new("compare-reached-limit-full");
    let over = TestDir::new("compare-reached-limit-over");
    let unit = || unit_over(1000, 1000 + limit + 100);
    assert_eq!(
        (
            reached_by(&inventory_store(&full, &plain(limit)), &[unit()]),
            reached_by(&inventory_store(&over, &plain(limit + 1)), &[unit()]),
        ),
        (false, true)
    );
}

/// Item 308: raise 14 changes labels only where a disk's inventory model holds a whitespace run. On a machine
/// without one, a build labelled by version 13 and one labelled by version 14 were labelled by the same rules.
#[test]
fn builds_of_versions_13_and_14_compare_on_a_machine_without_a_double_space_drive() {
    assert!(!versions_differ_across_raise_14(
        "compare-raise-14-plain",
        raise_14_plain_store,
        false,
    ));
}

/// Item 308: on a machine whose inventory lists a drive with a double space in its model, raise 14 can change the
/// labels, so a build of version 13 and one of version 14 are not comparable.
#[test]
fn builds_of_versions_13_and_14_do_not_compare_on_a_machine_with_a_double_space_drive() {
    assert!(versions_differ_across_raise_14(
        "compare-raise-14-double-space",
        |dir| raise_14_store(dir, facts_listing_the_second_drive_as("B  Fixture  HDD")),
        false,
    ));
}

/// Item 308: without an inventory snapshot in effect, Compare cannot tell whether raise 14 changed the labels, and
/// keeps the two builds not comparable.
#[test]
fn builds_of_versions_13_and_14_do_not_compare_without_an_inventory_snapshot() {
    assert!(versions_differ_across_raise_14(
        "compare-raise-14-no-snapshot",
        |dir| raise_14_store(dir, None),
        false,
    ));
}

/// Item 308 (BC-3043): a damaged inventory table does not fail Compare (its three inventory reads fall back), and the
/// two builds stay not comparable, since Compare cannot tell whether raise 14 changed their labels.
#[test]
fn a_damaged_inventory_does_not_fail_compare_and_keeps_raise_14() {
    assert!(versions_differ_across_raise_14(
        "compare-raise-14-damaged",
        raise_14_plain_store,
        true,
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

/// Item 453 (review 447, C2-02): a unit whose time falls in both windows, here the build of day 2 at 10:00 with the
/// boundary in its middle, is left out of both sides and named once; it was a unit of both sides with the same
/// numbers, so it compared with itself. The run around that build is left out the same way.
#[test]
fn a_unit_across_the_boundary_is_left_out_of_both_sides() {
    let dir = TestDir::new("compare-straddle");
    let view = StoreView::open(&store(&dir)).expect("view");
    let at = Timestamp::from_secs(T0 + 2 * DAY + 10 * 3600 + 180);
    let (a, b) = (
        (Timestamp::from_secs(T0), at),
        (at, Timestamp::from_secs(T0 + 4 * DAY)),
    );
    let spanning = |c: &Comparison| -> Vec<String> {
        c.not_checked
            .iter()
            .filter(|n| n.contains("both windows"))
            .cloned()
            .collect()
    };
    for (filter, line) in [
        (
            Filter {
                workload: Some(Workload::Build),
                label: None,
            },
            "the Compiling session of 5 min that spans both windows, left out of both sides",
        ),
        (
            Filter {
                workload: None,
                label: Some("build".to_owned()),
            },
            "the run of 5 min that spans both windows, left out of both sides",
        ),
    ] {
        let c =
            compare(&view, a, b, &filter, ("A", "B"), &crate::logging::null()).expect("compare");
        assert_eq!((c.a.units, c.b.units), (4, 3), "{}", filter.text());
        assert_eq!(spanning(&c), [line], "{}", filter.text());
    }
    // Windows that do not touch leave every unit on its side.
    let c = compare(
        &view,
        (Timestamp::from_secs(T0), Timestamp::from_secs(T0 + 2 * DAY)),
        b,
        &Filter::default(),
        ("A", "B"),
        &crate::logging::null(),
    )
    .expect("compare");
    assert!(spanning(&c).is_empty(), "{:?}", c.not_checked);
}

/// Item 597 (BC-911): over `labels::MAX_ROWS` sessions in a window, the side's "not checked" lines say how many older
/// session rows the store did not read and how many units the side's own cap left out.
#[test]
fn the_session_rows_and_units_a_side_left_out_are_named() {
    let n = perfy_store::labels::MAX_ROWS + 1;
    let dir = crate::timeline::tests::many_label_rows("compare-row-cap", n);
    let view = StoreView::open(&dir.join("perfy.db")).expect("view");
    let end = Timestamp::from_secs(T0 + i64::try_from(n).expect("fits") * 60);
    let c = compare(
        &view,
        (Timestamp::from_secs(T0 - 3600), Timestamp::from_secs(T0)),
        (Timestamp::from_secs(T0), end),
        &Filter {
            workload: Some(Workload::Build),
            label: None,
        },
        ("A", "B"),
        &crate::logging::null(),
    )
    .expect("compare");
    let lines: Vec<&str> = c
        .not_checked
        .iter()
        .map(String::as_str)
        .filter(|l| l.starts_with("the sessions of") || l.starts_with("the units of"))
        .collect();
    assert_eq!(
        lines,
        [
            "the sessions of B: more than 10000 stored session rows in the window, the newest read; 1 older one(s) \
             not read: a unit they record may be missing",
            "the units of B: the newest 500 of the 10000 read compared, the older ones left out",
        ]
    );
}

/// Review 597-tests-4 (BC-3329): a session row of the window that does not decode is named in the side's "not checked"
/// lines.
#[test]
fn a_session_row_that_does_not_decode_is_named_in_the_side_not_checked() {
    let dir = crate::timeline::tests::one_session_not_decoding("compare-session-corrupt");
    let view = StoreView::open(&dir.join("perfy.db")).expect("view");
    let (units, lines) = units(
        &view,
        "B",
        (Timestamp::from_secs(T0), Timestamp::from_secs(T0 + 180)),
        &Filter {
            workload: Some(Workload::Build),
            label: None,
        },
    )
    .expect("units");
    assert_eq!(
        (units.len(), lines),
        (
            1,
            vec![
                "the sessions of B: 1 stored session row(s) of the window could not be read: a unit they record may \
                 be missing"
                    .to_owned()
            ]
        )
    );
}

/// Review 597-correctness-2 (BC-911): over `event::MAX_EVENT_ROWS` event rows in a side's window and the day before
/// it, the read of the run marks keeps the newest and the side's "not checked" lines say how many older ones it did
/// not read; before, the runs path named only the rows refused.
#[test]
fn the_event_rows_past_the_read_cap_of_the_run_marks_are_named() {
    let n = perfy_store::event::MAX_EVENT_ROWS + 1;
    let dir = TestDir::new("compare-marks-cap");
    let conn = open(&dir.join("perfy.db"), Access::ReadWrite).expect("open");
    conn.execute_batch("BEGIN").expect("begin");
    for k in 0..n {
        perfy_store::event::insert(
            &conn,
            &Event::Suspend {
                ts: Timestamp::from_secs(T0 + i64::try_from(k).expect("fits")),
            },
        )
        .expect("event");
    }
    conn.execute_batch("COMMIT").expect("commit");
    drop(conn);
    let view = StoreView::open(&dir.join("perfy.db")).expect("view");
    let end = Timestamp::from_secs(T0 + i64::try_from(n).expect("fits"));
    let (_, lines) = units(
        &view,
        "B",
        (Timestamp::from_secs(T0), end),
        &Filter {
            workload: None,
            label: Some("build".to_owned()),
        },
    )
    .expect("units");
    assert_eq!(
        lines,
        [
            "the runs of B: more than 50000 stored event rows in the window and the day before it, the newest read; 1 \
             older one(s) not read: a run they record may be missing"
        ]
    );
}

/// Item 453: several units left out are counted, and at most three are named.
#[test]
fn several_units_left_out_are_counted_and_three_named() {
    let units: Vec<Unit> = (0..5)
        .map(|i| unit_over(i * 3600, i * 3600 + 300 + i * 60))
        .collect();
    assert_eq!(
        left_out_line(&units).as_deref(),
        Some(
            "5 sessions that span both windows (Compiling 5 min, Compiling 6 min, Compiling 7 min, and 2 more), left \
             out of both sides"
        )
    );
    assert_eq!(left_out_line(&[]), None);
}

/// The units of label `label` in the window `[from, to)` (seconds after T0) of a store whose only event is a stop mark
/// of that label at `stop` (seconds after T0) with the wall time `wall_us` and no start mark.
fn run_units_of_one_stop(
    name: &str,
    stop: i64,
    wall_us: u64,
    (from, to): (i64, i64),
) -> Vec<(i64, i64)> {
    let dir = TestDir::new(name);
    let db = dir.join("perfy.db");
    let mut w = Writer::resume(
        open(&db, Access::ReadWrite).expect("open"),
        StagePolicy::default(),
    )
    .expect("writer");
    crate::analytics::tests::no_flush(&w);
    w.record(Event::Mark {
        ts: Timestamp::from_secs(T0 + stop),
        stop: true,
        label: "long".to_owned(),
        sid: "S-1-5-21-1-2-3-1001".to_owned(),
        run: Some(RunRecord {
            wall_us,
            exit_code: 0,
            cpu_us: None,
        }),
        root: None,
    });
    w.stage().expect("stage");
    drop(w);
    let view = StoreView::open(&db).expect("view");
    runs(
        &view,
        "long",
        Timestamp::from_secs(T0 + from),
        Timestamp::from_secs(T0 + to),
    )
    .expect("runs")
    .0
    .iter()
    .map(|u| {
        (
            u.start.micros() / SECOND_US - T0,
            u.end.micros() / SECOND_US - T0,
        )
    })
    .collect()
}

/// Item 519 (BC-3329, 519-correctness-2): the event rows that the read of a side's run marks refused are named among
/// the "not checked" lines, with the newest one's reason: a mark of the first window whose bits do not decode, then a
/// newer one over the payload cap. The second side's read refused none and has no line; the runs that decode are
/// compared.
#[test]
fn the_event_rows_a_sides_read_of_its_marks_refused_are_named() {
    let dir = TestDir::new("compare-refused-marks");
    let db = dir.join("perfy.db");
    let mut w = Writer::resume(
        open(&db, Access::ReadWrite).expect("open"),
        StagePolicy::default(),
    )
    .expect("writer");
    crate::analytics::tests::no_flush(&w);
    for stop in [DAY + 3600, 3 * DAY + 3600] {
        w.record(Event::Mark {
            ts: Timestamp::from_secs(T0 + stop),
            stop: true,
            label: "long".to_owned(),
            sid: "S-1-5-21-1-2-3-1001".to_owned(),
            run: Some(RunRecord {
                wall_us: 60_000_000,
                exit_code: 0,
                cpu_us: None,
            }),
            root: None,
        });
    }
    w.stage().expect("stage");
    let conn = w.connection();
    // Bit 2 (a CPU time) without bit 1 (a run result).
    conn.execute(
        "INSERT INTO event (ts, kind, data) VALUES (?1, 8, x'04')",
        [Timestamp::from_secs(T0 + DAY + 7200).micros()],
    )
    .expect("mark");
    conn.execute(
        "INSERT INTO event (ts, kind, data) VALUES (?1, 8, zeroblob(?2))",
        (
            Timestamp::from_secs(T0 + DAY + 600).micros(),
            i64::try_from(perfy_store::event::MAX_PAYLOAD + 1).expect("cap"),
        ),
    )
    .expect("mark over the cap");
    drop(w);
    let view = StoreView::open(&db).expect("view");
    let window = |day: i64| {
        (
            Timestamp::from_secs(T0 + day * DAY),
            Timestamp::from_secs(T0 + (day + 1) * DAY),
        )
    };
    let c = compare(
        &view,
        window(1),
        window(3),
        &Filter {
            workload: None,
            label: Some("long".to_owned()),
        },
        ("before", "after"),
        &crate::logging::null(),
    )
    .expect("compare");
    let refused: Vec<&str> = c
        .not_checked
        .iter()
        .map(String::as_str)
        .filter(|l| l.starts_with("the runs of"))
        .collect();
    assert_eq!(
        (refused, c.a.units, c.b.units),
        (
            vec![
                "the runs of before: 2 stored event row(s) of the window and the day before it could not be read \
                 (the newest: event payload size in bytes exceeds the limit of 2150): a run they record may be \
                 missing"
            ],
            1,
            1
        )
    );
}

/// R476-B1 (BC-66): a stop mark's wall time is the client's value; a run without its start mark starts at most 31 days
/// (`MAX_RUN_WALL_US`) before its stop, whatever wall time it carries (`u64::MAX` here, as an earlier build stored it).
/// Its unit's reads covered every stored sample before.
#[test]
fn a_run_without_its_start_mark_starts_at_most_31_days_before_its_stop() {
    let stop = 40 * DAY;
    assert_eq!(
        run_units_of_one_stop("compare-long-run", stop, u64::MAX, (39 * DAY, 41 * DAY)),
        [(stop - 31 * DAY, stop)]
    );
}

/// R476b2 (review of R476-B1): a 72 h run that ends 2 h into the window keeps its whole span, so its duration, means,
/// limiters and coverage are those of the run; the clamp to a day before the window cut it to 26 h.
#[test]
fn a_72_h_run_without_its_start_mark_keeps_its_whole_span() {
    let (from, stop) = (10 * DAY, 10 * DAY + 2 * 3600);
    assert_eq!(
        run_units_of_one_stop(
            "compare-72h-run",
            stop,
            72 * 3_600_000_000,
            (from, from + DAY)
        ),
        [(stop - 72 * 3600, stop)]
    );
}

/// R476-B1: the pieces of a span cover it once, in order, each within one 4 h block of the UTC grid; an empty span
/// has none, and a span at the end of the time range ends.
#[test]
fn pieces_cover_a_span_once_within_the_block_grid() {
    let from = Timestamp::from_micros(PIECE_US / 2 + 7);
    let to = Timestamp::from_micros(3 * PIECE_US + 11);
    let p: Vec<(Timestamp, Timestamp)> = pieces(from, to).collect();
    let joined = p.windows(2).all(|w| w[0].1 == w[1].0);
    let within = p.iter().all(|(a, b)| {
        a < b && a.micros().div_euclid(PIECE_US) == (b.micros() - 1).div_euclid(PIECE_US)
    });
    let edge = pieces(
        Timestamp::from_micros(i64::MAX - 5),
        Timestamp::from_micros(i64::MAX),
    )
    .count();
    assert_eq!(
        (
            p.first().map(|x| x.0),
            p.last().map(|x| x.1),
            p.len(),
            joined,
            within,
            pieces(to, from).count(),
            edge
        ),
        (Some(from), Some(to), 4, true, true, 0, 1)
    );
}

/// R476-B1: a unit read in 4 h pieces gets the labelled and ACTIVE seconds of one read over its whole span.
#[test]
fn a_unit_read_in_pieces_counts_what_one_read_over_its_span_counts() {
    let dir = TestDir::new("compare-pieces");
    let db = store(&dir);
    let view = StoreView::open(&db).expect("view");
    let entries = view.series().expect("catalogue");
    let facts = MachineFacts::default();
    let names = Names::from_facts(facts.clone(), &entries);
    let sources = Sources::new(&entries, &facts);
    // Day 0 at 08:00 to day 1 at 17:00: four builds, across several 4 h blocks.
    let mut u = unit_over(8 * 3600, DAY + 17 * 3600);
    let mut mix = BTreeMap::new();
    complete(
        &view,
        (&names, &sources),
        Reached::ALL,
        &mut u,
        (
            &mut mix,
            &mut UnreadSeconds::default(),
            &mut UnreadSeconds::default(),
        ),
    )
    .expect("complete");
    let labels = crate::timeline::stored(&view, u.start, u.end)
        .expect("labels")
        .labels;
    let active = labels
        .iter()
        .filter(|l| l.state.is_some_and(|s| s != State::Idle))
        .count() as u64;
    let length = (u.end.micros_since(u.start) / SECOND_US) as f64;
    assert!(active > 0 && pieces(u.start, u.end).count() > 2);
    assert_eq!(
        (u.seconds, u.coverage, mix.values().sum::<u64>() <= active),
        (active, Some((labels.len() as f64 / length).min(1.0)), true)
    );
}

/// Spoils the stored chunks of `metric` whose block starts in `[from, to)`: the last byte of each (in its checksum)
/// flipped, so that each always changes (BC-3303), checked to read as blocks that do not decode. Returns their ids and
/// bytes, for [`restore_chunks`].
fn spoil_chunks(
    db: &std::path::Path,
    metric: &str,
    (from, to): (Timestamp, Timestamp),
) -> Vec<(i64, Vec<u8>)> {
    let conn = open(db, Access::ReadWrite).expect("open");
    let rows: Vec<(i64, Vec<u8>)> = {
        let mut st = conn
            .prepare(
                "SELECT c.id, c.data FROM raw_chunk c JOIN series s ON s.id = c.series JOIN metric m ON m.id = \
                 s.metric WHERE m.name = ?1 AND c.block_start >= ?2 AND c.block_start < ?3",
            )
            .expect("prepare");
        st.query_map((metric, from.micros(), to.micros()), |r| {
            Ok((r.get(0)?, r.get(1)?))
        })
        .expect("chunks")
        .collect::<Result<_, _>>()
        .expect("chunk rows")
    };
    for (id, data) in &rows {
        let mut spoiled = data.clone();
        if let Some(last) = spoiled.last_mut() {
            *last ^= 0xFF;
        }
        conn.execute(
            "UPDATE raw_chunk SET data = ?1 WHERE id = ?2",
            (spoiled, id),
        )
        .expect("spoil");
    }
    drop(conn);
    let view = StoreView::open(db).expect("view");
    let e = view
        .series()
        .expect("catalogue")
        .into_iter()
        .find(|e| e.metric == metric)
        .expect("series");
    let read = view.read_series(e.id, from, to).expect("read");
    assert_eq!(
        (rows.is_empty(), read.corrupt.len()),
        (false, rows.len()),
        "{metric} does not decode"
    );
    rows
}

/// Puts back the chunks [`spoil_chunks`] returned.
fn restore_chunks(db: &std::path::Path, rows: Vec<(i64, Vec<u8>)>) {
    let conn = open(db, Access::ReadWrite).expect("open");
    for (id, data) in rows {
        conn.execute("UPDATE raw_chunk SET data = ?1 WHERE id = ?2", (data, id))
            .expect("restore");
    }
}

/// Item 514 (BC-3321, BC-977): Compare reads only the label series of the fields it uses (the state, the workload, the
/// version and the roles). With the `label.tags` chunks of the after window spoiled, the comparison is that of the
/// store intact; before, their seconds counted as unlabelled ("Coverage differs: 100 % of the unit seconds labelled on
/// before against 25 % on after", not comparable, and nothing named the blocks). With the `label.state` chunk of the
/// after window's first block spoiled, the seconds of the unit it holds are left out of that unit's coverage,
/// limiters, mix and versions, and a "not checked" line names the block; the sides stay comparable.
#[test]
fn a_label_block_that_does_not_decode_is_left_out_of_its_units_and_named() {
    let dir = TestDir::new("compare-label-unread");
    let db = store(&dir);
    let now = Timestamp::from_secs(T0 + 4 * DAY);
    let [a, b] = around(Timestamp::from_secs(T0 + 2 * DAY), 2, now);
    let filter = Filter {
        workload: None,
        label: Some("build".to_owned()),
    };
    let run = || {
        let view = StoreView::open(&db).expect("view");
        compare(
            &view,
            a,
            b,
            &filter,
            ("before", "after"),
            &crate::logging::null(),
        )
        .expect("compare")
    };
    let intact = run();
    let tags = spoil_chunks(&db, "label.tags", b);
    let unused = run();
    restore_chunks(&db, tags);
    let block = (
        Timestamp::from_secs(T0 + 2 * DAY + 8 * 3600),
        Timestamp::from_secs(T0 + 2 * DAY + 12 * 3600),
    );
    let state = spoil_chunks(&db, "label.state", block);
    let used = run();
    restore_chunks(&db, state);
    let line = format!(
        "the labels of 300 s of the units of after, not read (label.state: the block of {} does not decode (",
        crate::format::utc(block.0)
    );
    assert_eq!(
        (
            intact.comparable(),
            unused.render() == intact.render(),
            used.comparable(),
            (used.b.units, used.b.seconds + 300),
            used.not_checked
                .iter()
                .filter(|l| l.starts_with(&line))
                .count(),
        ),
        (true, true, true, (intact.b.units, intact.b.seconds), 1),
        "{}\n{}",
        intact.render(),
        used.render()
    );
}

/// Security review quarantine-readers-1 (BC-3980): a store in which nothing was ever moved to quarantine, whose
/// `quarantine` table has a damaged page. The per-second and per-minute Timeline (the command's and the pipe's),
/// Explain, Advice and Compare read that table for blocks moved out of their range and passed its error on, so every
/// one of them refused every range. They now answer as with a sound table.
#[test]
fn a_quarantine_page_that_does_not_read_changes_no_answer() {
    use crate::timeline::Per;
    use perfy_wire::timeline::{TimelinePer, TimelineRequest};
    let dir = TestDir::new("compare-quarantine-page");
    let db = store(&dir);
    let now = Timestamp::from_secs(T0 + 4 * DAY);
    let build = T0 + 10 * 3600;
    let answers = || -> Vec<(&str, Result<String, String>)> {
        let view = StoreView::open(&db).expect("view");
        let hour = Timestamp::from_secs(build + 1800);
        let pipe = |per, from: i64, to: i64| {
            crate::ipc::timeline_wire::timeline_not_read(
                &db,
                &std::sync::Arc::new(perfy_store::shared_open::SharedOpenBlock::new()),
                &TimelineRequest {
                    from: Timestamp::from_secs(from),
                    to: Timestamp::from_secs(to),
                    per,
                    workload: None,
                },
            )
            .map(|t| format!("{t:?}"))
            .map_err(|e| format!("{e:?}"))
        };
        let [a, b] = around(Timestamp::from_secs(T0 + 2 * DAY), 2, now);
        let filter = Filter {
            workload: None,
            label: Some("build".to_owned()),
        };
        vec![
            (
                "timeline per second",
                crate::timeline::render_timeline(&view, 60, hour, Some(Per::Second)),
            ),
            (
                "timeline per minute",
                crate::timeline::render_timeline(&view, 24 * 60, now, Some(Per::Minute)),
            ),
            (
                "pipe per second",
                pipe(TimelinePer::Second, build, build + 3600),
            ),
            (
                "pipe per minute",
                pipe(TimelinePer::Minute, T0, T0 + 4 * DAY),
            ),
            (
                "explain",
                crate::timeline::render_explain(
                    &view,
                    Timestamp::from_secs(build + 100),
                    &perfy_analyze::ClassifierConfig::default(),
                ),
            ),
            ("advice", crate::advice_cmd::render(&view, now)),
            (
                "compare",
                compare(
                    &view,
                    a,
                    b,
                    &filter,
                    ("before", "after"),
                    &crate::logging::null(),
                )
                .map(|c| c.render()),
            ),
        ]
    };
    let sound = answers();
    crate::advice_points_tests::damage_table(&db, "quarantine");
    let changed: Vec<_> = answers()
        .into_iter()
        .zip(sound)
        .filter(|(damaged, sound)| damaged != sound || sound.1.is_err())
        .collect();
    assert_eq!(changed, Vec::new());
}
