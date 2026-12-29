//! The readers' shared open block against a rebuild of the same snapshot.

use super::*;
use crate::chunk::ChunkSample;
use crate::db::{Access, open};
use crate::procs::ProcTick;
use crate::reader::open_block_from_stage;
use crate::testutil::{
    BASE, GROUPS, HOUR, SECOND, daily_rows, fixture, frame, no_flush, proc_section, random_frame,
    ts,
};
use crate::writer::{StagePolicy, Writer};
use perfy_model::frame::SampleFlags;
use perfy_testkit::{TestDir, check};
use std::path::Path;
use std::sync::Condvar;
use std::sync::atomic::AtomicBool;
use std::time::{Duration, Instant};

const G1: GroupId = GroupId(1);
/// How long the writer waits for a read of its last commit: a hang guard, below nextest's limit of 120 s.
const READ_CAP: Duration = Duration::from_secs(60);

type Samples = BTreeMap<GroupId, Vec<(Timestamp, Vec<(SeriesId, ChunkSample)>)>>;

/// What a reader can see of an open block: per group, each tick with its valid or flagged samples, and the
/// process ticks.
fn normalized(block: &OpenBlock) -> Result<(Samples, BTreeMap<GroupId, Vec<ProcTick>>), String> {
    let unset = ChunkSample {
        value: None,
        flags: SampleFlags::NONE,
    };
    let mut samples = Samples::new();
    let mut procs = BTreeMap::new();
    for group in block.group_ids() {
        let Some((ticks, columns)) = block.group(group) else {
            continue;
        };
        let columns: Vec<(SeriesId, Vec<ChunkSample>)> =
            columns.iter().map(|(id, c)| (*id, c.to_vec())).collect();
        for (i, tick) in ticks.iter().enumerate() {
            let set = columns
                .iter()
                .map(|(id, c)| (*id, c[i]))
                .filter(|(_, s)| *s != unset)
                .collect();
            samples.entry(group).or_default().push((*tick, set));
        }
        let all = block
            .procs(group, ts(i64::MIN), ts(i64::MAX))
            .map_err(|e| e.to_string())?;
        if !all.is_empty() {
            procs.insert(group, all);
        }
    }
    Ok((samples, procs))
}

/// A read-only connection holding a read transaction: its snapshot is the database now.
fn snapshot(db: &Path) -> Connection {
    let conn = open(db, Access::ReadOnly).expect("reader");
    conn.execute_batch("BEGIN").expect("begin");
    conn.query_row("SELECT count(*) FROM stage", [], |r| r.get::<_, i64>(0))
        .expect("first read");
    conn
}

/// The shared copy and a rebuild agree on the snapshot of `conn`.
fn agree(shared: &SharedOpenBlock, conn: &Connection) -> Result<(), String> {
    let mine = shared.read(conn).map_err(|e| e.to_string())?;
    let rebuilt = open_block_from_stage(conn).map_err(|e| e.to_string())?;
    if mine.skipped() != rebuilt.skipped {
        return Err(format!(
            "{} rows skipped, a rebuild skips {}",
            mine.skipped(),
            rebuilt.skipped
        ));
    }
    if normalized(mine.block())? != normalized(&rebuilt.block)? {
        return Err("the shared open block differs from a rebuild".into());
    }
    Ok(())
}

/// One frame of `group` at `tick`, with process rows on group 1.
fn accept(
    w: &mut Writer,
    rng: &mut perfy_testkit::Rng,
    group: GroupId,
    tick: i64,
    series: &[SeriesId],
) {
    let f = random_frame(rng, group, tick, series);
    if group == G1 && rng.chance(0.5) {
        let section = proc_section(group, tick, &daily_rows(tick));
        w.accept_with_processes(&f, Some(&section)).expect("accept");
    } else {
        w.accept(&f).expect("accept");
    }
}

/// [`agree`] on a snapshot taken after `step` steps of the writer, and what the shared copy keeps: the version it
/// stores never comes from a snapshot older than the current version's (R8-F01; `current` is the step of that
/// snapshot), and no per-group entry of the current version is covered by the version's own marks.
fn agree_in_order(
    shared: &SharedOpenBlock,
    conn: &Connection,
    step: u64,
    current: &mut Option<u64>,
) -> Result<(), String> {
    let before = shared.current();
    agree(shared, conn)?;
    let after = shared.current();
    let replaced = match (&before, &after) {
        (Some(b), Some(a)) => !Arc::ptr_eq(b, a),
        (None, Some(_)) => true,
        (_, None) => false,
    };
    if replaced {
        if let Some(c) = *current
            && step < c
        {
            return Err(format!(
                "R8-F01: the snapshot of step {step} replaced the version of step {c}"
            ));
        }
        *current = Some(step);
    }
    if let Some(v) = &after
        && let Some((group, entry)) = v
            .latest
            .iter()
            .find(|(g, (_, last))| v.marks.get(g).copied().flatten().is_some_and(|m| *last < m))
    {
        return Err(format!(
            "the entry {entry:?} of group {group:?} is covered by the version's mark"
        ));
    }
    Ok(())
}

/// The groups registered during a run of the equivalence test, with their periods: group 4 is sealed daily (3 s),
/// group 5 every 4 h (1 s).
const LATER_GROUPS: [(u16, i64); 2] = [(4, 3 * SECOND), (5, SECOND)];

/// Registers `group` and two series of it on `w`.
fn register_group(w: &mut Writer, group: GroupId, period: i64) -> Vec<SeriesId> {
    w.register_group(group, &format!("g{}", group.0), period)
        .expect("group");
    (0..2)
        .map(|i| {
            w.register_series(
                &crate::testutil::desc(&format!("g{}.s{i}", group.0), 1.0),
                group,
                ts(BASE),
            )
            .expect("series")
        })
        .collect()
}

/// Random interleavings of frames, stage commits, seals, writer restarts, groups registered during the run and
/// reads, some of them on snapshots taken earlier: every read of the shared copy equals a rebuild of its own
/// snapshot, and the copy never goes back to an older snapshot (`agree_in_order`).
#[test]
fn shared_reads_equal_a_rebuild_of_the_same_snapshot() {
    check("shared-open-equivalence", 24, |rng, case| {
        let dir = TestDir::new("shared-open");
        let db = dir.join("perfy.db");
        let policy = StagePolicy {
            interval_us: i64::MAX,
            ..StagePolicy::default()
        };
        let (mut w, mut series) = fixture(dir.path(), policy);
        no_flush(&w);
        let mut periods: BTreeMap<GroupId, i64> =
            GROUPS.iter().map(|(g, p)| (GroupId(*g), *p)).collect();
        let shared = SharedOpenBlock::new();
        let mut held: Vec<(u64, Connection)> = Vec::new();
        let mut clock: BTreeMap<GroupId, i64> = BTreeMap::new();
        let start = BASE + 4 * HOUR - rng.range_i64(0, 600) * SECOND;
        // Writer steps so far (each may commit), and the step of the current version's snapshot.
        let mut steps = 0u64;
        let mut current = None;
        for step in 0..400 {
            let at = |e: String| format!("case {case}, step {step}: {e}");
            match rng.below(100) {
                0..=63 => {
                    let groups: Vec<GroupId> = periods.keys().copied().collect();
                    let group = groups[rng.below(groups.len() as u64) as usize];
                    let last = clock.entry(group).or_insert(start);
                    *last += if rng.chance(0.01) {
                        rng.range_i64(1, 6) * HOUR
                    } else {
                        periods[&group]
                    };
                    accept(&mut w, rng, group, *last, &series[&group]);
                    steps += 1;
                }
                64 => {
                    if let Some((g, period)) = LATER_GROUPS.get(periods.len() - GROUPS.len()) {
                        let group = GroupId(*g);
                        series.insert(group, register_group(&mut w, group, *period));
                        periods.insert(group, *period);
                        steps += 1;
                    }
                }
                65..=79 => {
                    w.stage().map_err(|e| at(e.to_string()))?;
                    steps += 1;
                }
                80..=81 => {
                    w.stage().map_err(|e| at(e.to_string()))?;
                    drop(w);
                    w = fixture(dir.path(), policy).0;
                    no_flush(&w);
                    steps += 1;
                }
                82..=83 => {
                    let now = clock.values().copied().max().unwrap_or(start);
                    w.seal_due(ts(now)).map_err(|e| at(e.to_string()))?;
                    steps += 1;
                }
                84..=93 => {
                    let conn = snapshot(&db);
                    agree_in_order(&shared, &conn, steps, &mut current).map_err(at)?;
                    if held.len() < 3 && rng.chance(0.3) {
                        held.push((steps, snapshot(&db)));
                    }
                }
                _ => {
                    if !held.is_empty() {
                        let (taken, conn) = held.swap_remove(rng.below(held.len() as u64) as usize);
                        agree_in_order(&shared, &conn, taken, &mut current).map_err(at)?;
                    }
                }
            }
        }
        w.stage().map_err(|e| e.to_string())?;
        agree_in_order(&shared, &snapshot(&db), steps + 1, &mut current)
            .map_err(|e| format!("case {case}, at the end: {e}"))?;
        let stats = shared.stats();
        if stats.extended == 0 || stats.same == 0 {
            return Err(format!(
                "case {case}: the shared paths were not used: {stats:?}"
            ));
        }
        Ok(())
    });
}

/// Without a commit, a request uses the version as it is; a stage commit extends it with the new row only;
/// a seal drops the sealed ticks from a clone and the stage rows it deleted, whose ids SQLite then gives to
/// the next rows.
#[test]
fn a_commit_extends_the_version_and_a_seal_drops_what_it_covers() {
    let dir = TestDir::new("shared-open-paths");
    let db = dir.join("perfy.db");
    let policy = StagePolicy {
        interval_us: i64::MAX,
        ..StagePolicy::default()
    };
    let (mut w, series) = fixture(dir.path(), policy);
    no_flush(&w);
    let s = series[&G1][0];
    let boundary = BASE + 4 * HOUR;
    let one = |t: i64| frame(G1, t, &[(s, Some(1.0), SampleFlags::NONE)]);
    for i in -30..-10 {
        w.accept(&one(boundary + i * SECOND)).expect("accept");
    }
    w.stage().expect("stage");
    let shared = SharedOpenBlock::new();
    agree(&shared, &snapshot(&db)).expect("first");
    agree(&shared, &snapshot(&db)).expect("again");
    assert_eq!(
        shared.stats(),
        SharedStats {
            rebuilt: 1,
            same: 1,
            ..SharedStats::default()
        }
    );
    let first = shared.current().expect("a version");
    for i in -10..0 {
        w.accept(&one(boundary + i * SECOND)).expect("accept");
    }
    w.stage().expect("stage");
    agree(&shared, &snapshot(&db)).expect("after a commit");
    assert_eq!(shared.stats().extended, 1);
    let second = shared.current().expect("a version");
    assert_eq!(
        (first.last_id, second.last_id),
        (Some(1), Some(2)),
        "the new row comes after the first version's row"
    );
    assert_eq!(
        second.block.shared_bytes(),
        first.block.shared_bytes(),
        "the extension shares the first version's packed data (no full interval yet)"
    );
    // The first tick of the next block seals the block and deletes every stage row; the next row takes
    // the id of the first deleted one.
    w.accept(&one(boundary)).expect("accept");
    w.stage().expect("stage");
    assert_eq!(w.sealed_blocks(), 1);
    agree(&shared, &snapshot(&db)).expect("after the seal");
    let third = shared.current().expect("a version");
    assert_eq!(shared.stats().extended, 2);
    assert_eq!(
        third.block.tick_range(G1),
        Some((ts(boundary), ts(boundary)))
    );
    assert_eq!(
        (third.last_id, third.latest.clone()),
        (Some(1), BTreeMap::from([(G1, (1, ts(boundary)))])),
        "the new row reuses the id of a deleted one, and the deleted rows left no entry"
    );
    assert_eq!(shared.stats().rebuilt, 1, "no rebuild after the first");
}

/// Item 505: a seal deletes the last stage rows (they hold ticks of the sealed group only) and keeps an earlier
/// one (it holds a tick of a group sealed daily); the next row takes the id of a deleted one. The extension
/// replays the rows after the last row the marks leave uncovered, so it reads the new row, whose id is not above
/// the version's largest.
#[test]
fn a_row_numbered_like_a_deleted_one_after_a_kept_row_is_replayed() {
    const G2: GroupId = GroupId(2);
    let dir = TestDir::new("shared-open-reused-id");
    let db = dir.join("perfy.db");
    let policy = StagePolicy {
        interval_us: i64::MAX,
        ..StagePolicy::default()
    };
    let (mut w, series) = fixture(dir.path(), policy);
    no_flush(&w);
    let (fast, slow) = (series[&G1][0], series[&G2][0]);
    let boundary = BASE + 4 * HOUR;
    let one = |g: GroupId, s: SeriesId, t: i64| frame(g, t, &[(s, Some(3.0), SampleFlags::NONE)]);
    // Row 1: a tick of the daily group 2 and ticks of group 1; rows 2 and 3: ticks of group 1 only.
    w.accept(&one(G2, slow, boundary - 30 * SECOND))
        .expect("accept");
    for ticks in [-30..-20, -20..-10, -10..0] {
        for i in ticks {
            w.accept(&one(G1, fast, boundary + i * SECOND))
                .expect("accept");
        }
        w.stage().expect("stage");
    }
    let shared = SharedOpenBlock::new();
    agree(&shared, &snapshot(&db)).expect("first");
    assert_eq!(shared.current().expect("version").last_id, Some(3));
    // The seal of group 1's block deletes rows 2 and 3 and keeps row 1; the next row is numbered 2.
    w.accept(&one(G1, fast, boundary)).expect("accept");
    w.stage().expect("stage");
    let ids: Vec<i64> = stage_rows(w.connection()).iter().map(|r| r.0).collect();
    assert_eq!(ids, [1, 2], "row 1 kept, the new row numbered 2");
    agree(&shared, &snapshot(&db)).expect("after the seal");
    let v = shared.current().expect("version");
    assert_eq!(
        (
            shared.stats().extended,
            v.last_id,
            v.block.tick_range(G1),
            v.latest.clone()
        ),
        (
            1,
            Some(2),
            Some((ts(boundary), ts(boundary))),
            BTreeMap::from([
                (G1, (2, ts(boundary))),
                (G2, (1, ts(boundary - 30 * SECOND)))
            ])
        )
    );
}

/// A request on a snapshot older than the current version gets the open block of its own snapshot (a
/// rebuild), and the newer version stays current (R8-F01): the next request on a current snapshot uses it as
/// it is.
#[test]
fn an_older_snapshot_reads_its_own_block_and_keeps_the_newer_version() {
    let dir = TestDir::new("shared-open-older");
    let db = dir.join("perfy.db");
    let (mut w, series) = fixture(dir.path(), StagePolicy::default());
    no_flush(&w);
    let s = series[&G1][0];
    let one = |t: i64| frame(G1, t, &[(s, Some(2.0), SampleFlags::NONE)]);
    w.accept(&one(BASE)).expect("accept");
    w.stage().expect("stage");
    let old = snapshot(&db);
    w.accept(&one(BASE + SECOND)).expect("accept");
    w.stage().expect("stage");
    let shared = SharedOpenBlock::new();
    agree(&shared, &snapshot(&db)).expect("newer first");
    let newer = shared.current().expect("a version");
    let read = shared.read(&old).expect("older");
    assert_eq!(read.block().tick_range(G1), Some((ts(BASE), ts(BASE))));
    agree(&shared, &old).expect("older again");
    assert!(
        Arc::ptr_eq(&shared.current().expect("a version"), &newer),
        "an older snapshot does not replace the newer version"
    );
    agree(&shared, &snapshot(&db)).expect("newer again");
    let stats = shared.stats();
    assert_eq!(
        (stats.rebuilt, stats.same, stats.extended),
        (3, 1, 0),
        "the newer one, the older one twice (not kept), then the newer one as it is: {stats:?}"
    );
}

/// The version built on the database now, then a request on `old`, an earlier snapshot of it: that request gets its
/// own rebuild, equal to a replay of `old`, and the newer version stays current (R8-F01).
fn older_snapshot_keeps_the_newer_version(db: &Path, old: &Connection) {
    let shared = SharedOpenBlock::new();
    agree(&shared, &snapshot(db)).expect("newer");
    let newer = shared.current().expect("a version");
    agree(&shared, old).expect("older");
    assert!(
        Arc::ptr_eq(&shared.current().expect("a version"), &newer),
        "the older snapshot replaced the newer version: {:?}",
        shared.stats()
    );
    assert_eq!(
        shared.stats(),
        SharedStats {
            rebuilt: 2,
            not_kept: 1,
            ..SharedStats::default()
        }
    );
}

/// R8-F01: a snapshot taken before a sample group was registered lacks that group, which no later snapshot does,
/// so it is older than a version that has the group.
#[test]
fn a_snapshot_from_before_a_group_was_registered_keeps_the_newer_version() {
    let dir = TestDir::new("shared-open-group-later");
    let db = dir.join("perfy.db");
    let (mut w, series) = fixture(dir.path(), StagePolicy::default());
    no_flush(&w);
    let s = series[&G1][0];
    w.accept(&frame(G1, BASE, &[(s, Some(1.0), SampleFlags::NONE)]))
        .expect("accept");
    w.stage().expect("stage");
    let old = snapshot(&db);
    register_group(&mut w, GroupId(4), SECOND);
    older_snapshot_keeps_the_newer_version(&db, &old);
}

/// R8-F01: a snapshot taken before a seal has the lower mark, so it is older than a version built after the seal.
#[test]
fn a_snapshot_from_before_a_seal_keeps_the_newer_version() {
    let dir = TestDir::new("shared-open-seal-later");
    let db = dir.join("perfy.db");
    let (mut w, series) = fixture(dir.path(), StagePolicy::default());
    no_flush(&w);
    let s = series[&G1][0];
    let boundary = BASE + 4 * HOUR;
    let one = |t: i64| frame(G1, t, &[(s, Some(1.0), SampleFlags::NONE)]);
    for i in -3..0 {
        w.accept(&one(boundary + i * SECOND)).expect("accept");
    }
    w.stage().expect("stage");
    let old = snapshot(&db);
    w.accept(&one(boundary))
        .expect("the first tick of the next block");
    w.stage().expect("stage");
    assert_eq!(w.sealed_blocks(), 1);
    older_snapshot_keeps_the_newer_version(&db, &old);
}

/// A group registered between two requests, before any row of it: the second request extends the version, which
/// takes the group's mark, and the next ones extend it with the group's rows and after the group's seal; each
/// result equals a replay of its snapshot.
#[test]
fn a_group_registered_between_two_requests_extends_the_version() {
    const G4: GroupId = GroupId(4);
    let dir = TestDir::new("shared-open-group-added");
    let db = dir.join("perfy.db");
    let policy = StagePolicy {
        interval_us: i64::MAX,
        ..StagePolicy::default()
    };
    let (mut w, series) = fixture(dir.path(), policy);
    no_flush(&w);
    let s = series[&G1][0];
    let boundary = BASE + 4 * HOUR;
    w.accept(&frame(
        G1,
        boundary - 10 * SECOND,
        &[(s, Some(1.0), SampleFlags::NONE)],
    ))
    .expect("accept");
    w.stage().expect("stage");
    let shared = SharedOpenBlock::new();
    agree(&shared, &snapshot(&db)).expect("first");
    let s4 = register_group(&mut w, G4, SECOND)[0];
    agree(&shared, &snapshot(&db)).expect("the group registered");
    assert_eq!(
        (
            shared.stats().extended,
            shared.stats().same,
            shared.current().expect("version").marks.contains_key(&G4)
        ),
        (1, 0, true),
        "{:?}",
        shared.stats()
    );
    let one = |t: i64| frame(G4, t, &[(s4, Some(4.0), SampleFlags::NONE)]);
    for i in [-2, -1] {
        w.accept(&one(boundary + i * SECOND)).expect("accept");
    }
    w.stage().expect("stage");
    agree(&shared, &snapshot(&db)).expect("the group's rows");
    // Its seal deletes the row that holds only its ticks; the next row takes that row's id.
    w.accept(&one(boundary))
        .expect("the first tick of group 4's next block");
    w.stage().expect("stage");
    agree(&shared, &snapshot(&db)).expect("after the group's seal");
    assert_eq!(
        (shared.stats().extended, shared.stats().rebuilt),
        (3, 1),
        "{:?}",
        shared.stats()
    );
}

/// BC-3320: a rebuild replays every stage row, the one numbered `i64::MIN` included (only another program numbers a
/// row so). Before item 505 it read the rows after `i64::MIN`, which left that row out.
#[test]
fn a_rebuild_replays_the_row_numbered_with_the_smallest_id() {
    use crate::stage::{StageGroup, StageSeries, encode_stage};
    let dir = TestDir::new("shared-open-smallest-id");
    let db = dir.join("perfy.db");
    let (mut w, series) = fixture(dir.path(), StagePolicy::default());
    no_flush(&w);
    let s = series[&G1][0];
    w.accept(&frame(G1, BASE, &[(s, Some(1.0), SampleFlags::NONE)]))
        .expect("accept");
    w.stage().expect("stage");
    let earlier = encode_stage(&[StageGroup {
        group: G1,
        ticks: vec![ts(BASE - SECOND)],
        series: vec![StageSeries {
            id: s,
            samples: vec![ChunkSample {
                value: Some(5),
                flags: SampleFlags::NONE,
            }],
        }],
        procs: Vec::new(),
    }])
    .expect("encode");
    w.connection()
        .execute(
            "INSERT INTO stage (id, t0, t1, data) VALUES (?1, ?2, ?2, ?3)",
            (i64::MIN, BASE - SECOND, earlier),
        )
        .expect("a row numbered i64::MIN");
    let shared = SharedOpenBlock::new();
    let conn = snapshot(&db);
    agree(&shared, &conn).expect("the first request");
    assert_eq!(
        shared.read(&conn).expect("read").block().tick_range(G1),
        Some((ts(BASE - SECOND), ts(BASE)))
    );
}

/// A stage row that does not replay is counted as a rebuild counts it, in the version of the request that met it and
/// in those extended from it. The writer's start can leave such a row in the table for good, and a version was not
/// kept with one: every later request replayed the whole stage. Past [`SKIPPED_MAX`] such rows it still is not kept.
#[test]
fn rows_that_do_not_replay_are_counted_in_the_versions_kept() {
    let dir = TestDir::new("shared-open-skip");
    let db = dir.join("perfy.db");
    let (mut w, series) = fixture(dir.path(), StagePolicy::default());
    no_flush(&w);
    let s = series[&G1][0];
    w.accept(&frame(G1, BASE, &[(s, Some(1.0), SampleFlags::NONE)]))
        .expect("accept");
    w.stage().expect("stage");
    let shared = SharedOpenBlock::new();
    agree(&shared, &snapshot(&db)).expect("first");
    let break_rows = |w: &Writer, rows: usize| {
        for _ in 0..rows {
            w.connection()
                .execute(
                    "INSERT INTO stage (t0, t1, data) VALUES (?1, ?1, ?2)",
                    (BASE + HOUR, vec![0xffu8; 12]),
                )
                .expect("insert a broken row");
        }
    };
    break_rows(&w, 1);
    agree(&shared, &snapshot(&db)).expect("with a broken row");
    w.accept(&frame(
        G1,
        BASE + SECOND,
        &[(s, Some(2.0), SampleFlags::NONE)],
    ))
    .expect("accept");
    w.stage().expect("stage");
    let conn = snapshot(&db);
    agree(&shared, &conn).expect("with a row after it");
    let kept = (
        shared.read(&conn).expect("read").skipped(),
        shared.stats().rebuilt,
        shared.stats().not_kept,
    );
    break_rows(&w, SKIPPED_MAX);
    let conn = snapshot(&db);
    agree(&shared, &conn).expect("with too many broken rows");
    assert_eq!(
        (
            kept,
            shared.read(&conn).expect("read").skipped(),
            shared.stats().not_kept
        ),
        ((1, 1, 0), SKIPPED_MAX + 1, 2)
    );
}

/// Within one read transaction no stage row is numbered above the snapshot's largest id. On a connection without
/// one, the replay can see a row committed after the snapshot's own reads: the result is not kept, so that no version
/// names a largest id below a row it holds. The row itself is replayed (security review stage-1): in a read
/// transaction, a number above the snapshot's largest is a damaged one, and the row is as sound as the others.
#[test]
fn a_row_committed_after_the_snapshots_reads_is_replayed_and_not_kept() {
    let dir = TestDir::new("shared-open-after-snapshot");
    let db = dir.join("perfy.db");
    let (mut w, series) = fixture(dir.path(), StagePolicy::default());
    no_flush(&w);
    let s = series[&G1][0];
    let one = |t: i64| frame(G1, t, &[(s, Some(1.0), SampleFlags::NONE)]);
    w.accept(&one(BASE)).expect("accept");
    w.stage().expect("stage row 1");
    let shared = SharedOpenBlock::new();
    agree(&shared, &snapshot(&db)).expect("first");
    let current = shared.current().expect("version");
    w.accept(&one(BASE + SECOND)).expect("accept");
    w.stage().expect("stage row 2");
    // Each statement of a connection without a read transaction sees the database as it is then.
    let reader = open(&db, Access::ReadOnly).expect("reader");
    let snap = Snapshot::read(&reader).expect("the snapshot's reads");
    w.accept(&one(BASE + 2 * SECOND)).expect("accept");
    w.stage().expect("stage row 3");
    let read = shared.read_after(&reader, &snap).expect("read");
    assert_eq!(
        (
            snap.last_id,
            read.skipped(),
            Arc::ptr_eq(&shared.current().expect("version"), &current),
            shared.stats().not_kept
        ),
        (Some(2), 0, true, 1)
    );
}

/// The writer's commits and the readers' reads of them, so that the writer can wait for a read of its last commit.
#[derive(Default)]
struct ReadTurns {
    /// The commits announced so far, and the most of them that the snapshot of a finished read held.
    turns: Mutex<(u64, u64)>,
    read: Condvar,
}

impl ReadTurns {
    /// The announced commits: a snapshot taken after this call holds them all.
    fn committed(&self) -> u64 {
        self.turns.lock().expect("turns").0
    }

    /// A read ended whose snapshot was taken after `committed` announced commits.
    fn read_of(&self, committed: u64) {
        let mut turns = self.turns.lock().expect("turns");
        turns.1 = turns.1.max(committed);
        self.read.notify_all();
    }

    /// Announces a commit and waits until a read of it ended; false after `cap`, or once `stopped`.
    fn commit_and_wait(&self, cap: Duration, stopped: impl Fn() -> bool) -> bool {
        let end = Instant::now() + cap;
        let mut turns = self.turns.lock().expect("turns");
        turns.0 += 1;
        while turns.1 < turns.0 {
            if stopped() || Instant::now() >= end {
                return false;
            }
            turns = self
                .read
                .wait_timeout(turns, Duration::from_millis(100))
                .expect("turns")
                .0;
        }
        true
    }
}

/// Four readers on their own connections read the shared copy while the writer commits and seals: each
/// read equals a rebuild of the reader's own snapshot. Every 100 ticks (20 commits) the writer waits until a
/// reader has read its last commit (item 639, BC-87): the shared copy then holds a version, so the reads of the
/// next such commit extend it, however late the scheduler runs the readers. In between, nobody waits.
#[test]
fn four_readers_and_the_writer_at_the_same_time() {
    let dir = TestDir::new("shared-open-threads");
    let db = dir.join("perfy.db");
    let (mut w, series) = fixture(dir.path(), StagePolicy::default());
    no_flush(&w);
    let ids = series[&G1].clone();
    let boundary = BASE + 4 * HOUR;
    let shared = SharedOpenBlock::new();
    let done = AtomicBool::new(false);
    let turns = ReadTurns::default();
    let (in_turn, reads) = std::thread::scope(|scope| {
        let readers: Vec<_> = (0..4)
            .map(|_| {
                scope.spawn(|| {
                    let mut n = 0u64;
                    while !done.load(Ordering::Relaxed) || n == 0 {
                        let committed = turns.committed();
                        let conn = snapshot(&db);
                        agree(&shared, &conn).expect("agree");
                        turns.read_of(committed);
                        n += 1;
                    }
                    n
                })
            })
            .collect();
        let mut rng = perfy_testkit::Rng::new(11);
        let mut in_turn = true;
        for i in -600..300 {
            let tick = boundary + i * SECOND;
            accept(&mut w, &mut rng, G1, tick, &ids);
            if in_turn && i % 100 == 0 {
                w.stage().expect("stage");
                // A reader ends before `done` only when it failed: the join below reports it.
                in_turn =
                    turns.commit_and_wait(READ_CAP, || readers.iter().any(|r| r.is_finished()));
            }
        }
        w.stage().expect("stage");
        done.store(true, Ordering::Relaxed);
        let reads: Vec<u64> = readers
            .into_iter()
            .map(|r| r.join().expect("reader"))
            .collect();
        (in_turn, reads)
    });
    assert!(in_turn, "no read of a commit ended within {READ_CAP:?}");
    assert_eq!(w.sealed_blocks(), 1);
    assert!(reads.iter().all(|n| *n > 0), "{reads:?}");
    let stats = shared.stats();
    assert!(stats.extended > 0, "{stats:?}");
    agree(&shared, &snapshot(&db)).expect("at the end");
}

/// The rows of `w`'s stage table: id, t0, t1 and data.
fn stage_rows(conn: &Connection) -> Vec<(i64, i64, i64, Vec<u8>)> {
    let mut st = conn
        .prepare("SELECT id, t0, t1, data FROM stage ORDER BY id")
        .expect("prepare");
    st.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))
        .expect("query")
        .collect::<Result<_, _>>()
        .expect("rows")
}

/// A store of three stage rows of one tick each of group 1, the second with the value `second`.
fn three_rows(dir: &TestDir, second: f64) -> Writer {
    let (mut w, series) = fixture(dir.path(), StagePolicy::default());
    no_flush(&w);
    let s = series[&G1][0];
    for (i, v) in [(0, 1.0), (1, second), (2, 1.0)] {
        w.accept(&frame(
            G1,
            BASE + i * SECOND,
            &[(s, Some(v), SampleFlags::NONE)],
        ))
        .expect("accept");
        w.stage().expect("stage");
    }
    w
}

/// Row 2 of [`three_rows`] with the value 2.0: the same id, t0, t1 and length as with 1.0, other samples.
fn other_second_row() -> (i64, i64, i64, Vec<u8>) {
    let other = TestDir::new("shared-open-other-row");
    let row = stage_rows(three_rows(&other, 2.0).connection())[1].clone();
    let original =
        stage_rows(three_rows(&TestDir::new("shared-open-same-row"), 1.0).connection())[1].clone();
    assert_eq!(
        (original.0, original.1, original.2, original.3.len()),
        (row.0, row.1, row.2, row.3.len()),
        "the same id, t0, t1 and length"
    );
    assert_ne!(original.3, row.3, "other samples");
    row
}

/// R8-F02: stage rows changed outside the seal by the store's own code are never served from the shared copy: a
/// second writer's start (a new writer epoch) followed by a row replaced under the same id with the same t0, t1
/// and length but other samples, and the quarantine of a stage row, each give a rebuild equal to the snapshot's
/// own replay.
#[test]
fn stage_rows_changed_with_a_new_writer_epoch_are_rebuilt() {
    let dir = TestDir::new("shared-open-epoch-change");
    let db = dir.join("perfy.db");
    let w = three_rows(&dir, 1.0);
    let replacement = other_second_row();
    let shared = SharedOpenBlock::new();
    agree(&shared, &snapshot(&db)).expect("first");
    // A second writer starts on the database (a new epoch) and replaces row 2 under its id.
    drop(w);
    let (mut w, _) = fixture(dir.path(), StagePolicy::default());
    no_flush(&w);
    w.connection()
        .execute(
            "UPDATE stage SET data = ?1 WHERE id = ?2",
            (&replacement.3, replacement.0),
        )
        .expect("replace");
    agree(&shared, &snapshot(&db)).expect("after a second writer");
    assert_eq!(shared.stats().rebuilt, 2, "{:?}", shared.stats());
    // The quarantine of a stage row (a new epoch).
    let moved = w
        .quarantine(&[crate::quarantine::CorruptRow {
            origin: crate::quarantine::Origin::Stage,
            id: 1,
            ts: ts(BASE),
            reason: "test".into(),
        }])
        .expect("quarantine");
    assert_eq!(moved, 1);
    agree(&shared, &snapshot(&db)).expect("after a quarantine");
    assert_eq!(shared.stats().rebuilt, 3, "{:?}", shared.stats());
}

/// Item 505: what a request no longer finds out. Another program that deletes or rewrites stage rows while the
/// writer runs leaves the writer epoch as it was, so the shared copy keeps the rows as the writer committed them;
/// the next writer start (a new epoch) rebuilds it from the rows as they are.
#[test]
fn a_change_by_another_program_is_seen_at_the_next_writer_start() {
    let dir = TestDir::new("shared-open-outside");
    let db = dir.join("perfy.db");
    let w = three_rows(&dir, 1.0);
    let replacement = other_second_row();
    let shared = SharedOpenBlock::new();
    agree(&shared, &snapshot(&db)).expect("first");
    let committed = shared.current().expect("version");
    let editor = open(&db, Access::ReadWrite).expect("another connection");
    editor
        .execute(
            "UPDATE stage SET data = ?1 WHERE id = ?2",
            (&replacement.3, replacement.0),
        )
        .expect("rewrite row 2");
    editor
        .execute("DELETE FROM stage WHERE id = 1", [])
        .expect("delete row 1");
    let served = shared.read(&snapshot(&db)).expect("read");
    assert!(
        matches!(&served, OpenRead::Shared(v) if Arc::ptr_eq(v, &committed)),
        "the version as the writer committed it"
    );
    drop(w);
    let _w = fixture(dir.path(), StagePolicy::default());
    no_flush(&_w.0);
    agree(&shared, &snapshot(&db)).expect("after the next writer start");
    assert_eq!(
        (shared.stats().same, shared.stats().rebuilt),
        (1, 2),
        "{:?}",
        shared.stats()
    );
}

/// Item 505: after a seal, the last row that the marks leave uncovered is still there, so no row id is above the
/// snapshot's largest. When another program deleted that row (here the last row, which holds a tick of the daily
/// group 2), the request finds the largest id below it and rebuilds, and the rebuild replaces the version: the
/// next requests extend it with the writer's next rows, the second of which takes the deleted row's id.
#[test]
fn a_seal_after_the_last_uncovered_row_was_deleted_gives_a_rebuild() {
    const G2: GroupId = GroupId(2);
    let dir = TestDir::new("shared-open-uncovered-gone");
    let db = dir.join("perfy.db");
    let policy = StagePolicy {
        interval_us: i64::MAX,
        ..StagePolicy::default()
    };
    let (mut w, series) = fixture(dir.path(), policy);
    no_flush(&w);
    let (fast, slow) = (series[&G1][0], series[&G2][0]);
    let boundary = BASE + 4 * HOUR;
    let one = |g: GroupId, s: SeriesId, t: i64| frame(g, t, &[(s, Some(3.0), SampleFlags::NONE)]);
    // Row 1: ticks of group 1 only; row 2: a tick of group 2 and ticks of group 1.
    for i in -30..-20 {
        w.accept(&one(G1, fast, boundary + i * SECOND))
            .expect("accept");
    }
    w.stage().expect("stage");
    w.accept(&one(G2, slow, boundary - 20 * SECOND))
        .expect("accept");
    for i in -20..-10 {
        w.accept(&one(G1, fast, boundary + i * SECOND))
            .expect("accept");
    }
    w.stage().expect("stage");
    let shared = SharedOpenBlock::new();
    agree(&shared, &snapshot(&db)).expect("first");
    open(&db, Access::ReadWrite)
        .expect("another connection")
        .execute("DELETE FROM stage WHERE id = 2", [])
        .expect("delete row 2");
    let first = shared.current().expect("version");
    // The seal of group 1's block deletes row 1; the stage table is then empty.
    w.accept(&one(G1, fast, boundary)).expect("accept");
    assert_eq!(w.sealed_blocks(), 1);
    agree(&shared, &snapshot(&db)).expect("after the seal");
    let rebuilt = shared.current().expect("version");
    assert_eq!(
        (
            shared.stats().rebuilt,
            shared.stats().extended,
            Arc::ptr_eq(&rebuilt, &first),
            rebuilt.last_id
        ),
        (2, 0, false, None),
        "the rebuild replaces the version: {:?}",
        shared.stats()
    );
    // The writer's pending tick becomes row 1, one more tick row 2.
    w.stage().expect("stage");
    agree(&shared, &snapshot(&db)).expect("after row 1");
    w.accept(&one(G1, fast, boundary + SECOND)).expect("accept");
    w.stage().expect("stage");
    let ids: Vec<i64> = stage_rows(w.connection()).iter().map(|r| r.0).collect();
    assert_eq!(ids, [1, 2], "row 2 numbered like the deleted row");
    agree(&shared, &snapshot(&db)).expect("after row 2");
}

/// Item 505: the rewrite of older blob formats in the writer's maintenance passes writes a stage row again within
/// one writer epoch (another length; the same groups, ticks and samples). The version stays in use and still
/// equals a replay of the rows.
#[test]
fn a_blob_rewrite_keeps_the_version_equal_to_a_replay() {
    const G3: GroupId = GroupId(3);
    let dir = TestDir::new("shared-open-rewrite");
    let db = dir.join("perfy.db");
    {
        // A row written by an older build: the version 0 fixture (group 3, series 7 and 9, ticks 1 s to 4.5 s).
        let (w, _) = fixture(dir.path(), StagePolicy::default());
        no_flush(&w);
        let golden = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/golden/stage-v0.hex");
        let text = std::fs::read_to_string(golden).expect("the version 0 fixture");
        w.connection()
            .execute(
                "INSERT INTO stage (t0, t1, data) VALUES (?1, ?2, ?3)",
                (
                    SECOND,
                    4 * SECOND + SECOND / 2,
                    perfy_testkit::golden::from_hex_dump(&text),
                ),
            )
            .expect("older row");
    }
    // This build's writer starts (a new epoch), replays the row and commits two of its own.
    let (mut w, series) = fixture(dir.path(), StagePolicy::default());
    no_flush(&w);
    let s = series[&G3][0];
    for t in [5, 6] {
        w.accept(&frame(G3, t * SECOND, &[(s, Some(1.0), SampleFlags::NONE)]))
            .expect("accept");
        w.stage().expect("stage");
    }
    let shared = SharedOpenBlock::new();
    agree(&shared, &snapshot(&db)).expect("before the rewrite");
    let length = |conn: &Connection| {
        conn.query_row("SELECT length(data) FROM stage WHERE id = 1", [], |r| {
            r.get::<_, i64>(0)
        })
        .expect("length")
    };
    let before = length(w.connection());
    let mut report = crate::migrate::Report::default();
    let mut cursor = crate::migrate::Cursor::START;
    crate::migrate::rewrite_pass(
        w.connection(),
        &mut cursor,
        crate::migrate::Budget::UNLIMITED,
        &mut report,
    )
    .expect("rewrite");
    assert_ne!(length(w.connection()), before, "row 1 written again");
    agree(&shared, &snapshot(&db)).expect("after the rewrite");
    assert_eq!(
        shared.stats(),
        SharedStats {
            rebuilt: 1,
            same: 1,
            ..SharedStats::default()
        }
    );
}

/// R8-F02: each writer start and each quarantined stage row increments the writer epoch.
#[test]
fn the_writer_epoch_moves_at_each_start_and_stage_quarantine() {
    let dir = TestDir::new("shared-open-epoch");
    let (w, _) = fixture(dir.path(), StagePolicy::default());
    no_flush(&w);
    assert_eq!(
        crate::writer::epoch(w.connection()).expect("epoch"),
        Some(1)
    );
    w.connection()
        .execute(
            "INSERT INTO stage (t0, t1, data) VALUES (?1, ?1, ?2)",
            (BASE, vec![0xffu8; 12]),
        )
        .expect("insert a broken row");
    drop(w);
    let (w, _) = fixture(dir.path(), StagePolicy::default());
    no_flush(&w);
    assert_eq!(
        crate::writer::epoch(w.connection()).expect("epoch"),
        Some(3),
        "the start and the quarantine of the broken row"
    );
}

/// R8-F03: a kept stage row holds the tick equal to a raised mark (a row that spans the block boundary,
/// committed before the seal, as after a seal that failed with a full disk while the stage commit went
/// through). The seal deletes the rows below the boundary and raises the mark to it; the extension must keep
/// the boundary tick and keep the row. Rows are written directly in the stage format; the transaction that
/// raises the mark and deletes the covered row is the seal's (`Writer::seal_inner`), without its blocks.
#[test]
fn a_kept_row_with_the_tick_at_a_raised_mark_keeps_that_tick() {
    use crate::stage::{StageGroup, StageSeries, encode_stage};
    let boundary = BASE + 4 * HOUR;
    for last in [boundary, boundary + 2 * SECOND] {
        let dir = TestDir::new("shared-open-boundary");
        let db = dir.join("perfy.db");
        let (w, series) = fixture(dir.path(), StagePolicy::default());
        no_flush(&w);
        let s = series[&G1][0];
        let row = |from: i64, to: i64| -> (i64, i64, Vec<u8>) {
            let ticks: Vec<Timestamp> = (from..=to).step_by(SECOND as usize).map(ts).collect();
            let samples = (0..ticks.len())
                .map(|k| ChunkSample {
                    value: Some(k as i64),
                    flags: SampleFlags::NONE,
                })
                .collect();
            let blob = encode_stage(&[StageGroup {
                group: G1,
                ticks,
                series: vec![StageSeries { id: s, samples }],
                procs: Vec::new(),
            }])
            .expect("encode");
            (from, to, blob)
        };
        let conn = w.connection();
        for (t0, t1, blob) in [
            row(boundary - 10 * SECOND, boundary - 3 * SECOND),
            row(boundary - 2 * SECOND, last),
        ] {
            conn.execute(
                "INSERT INTO stage (t0, t1, data) VALUES (?1, ?2, ?3)",
                (t0, t1, blob),
            )
            .expect("insert");
        }
        let shared = SharedOpenBlock::new();
        agree(&shared, &snapshot(&db)).expect("before the seal");
        conn.execute_batch("BEGIN IMMEDIATE").expect("begin");
        crate::seal::set_sealed_until(conn, G1, ts(boundary)).expect("mark");
        conn.execute("DELETE FROM stage WHERE id = 1", [])
            .expect("delete the covered row");
        conn.execute_batch("COMMIT").expect("commit");
        let after = snapshot(&db);
        agree(&shared, &after).unwrap_or_else(|e| panic!("last tick {last}: {e}"));
        let read = shared.read(&after).expect("read");
        assert_eq!(
            read.block().tick_range(G1),
            Some((ts(boundary), ts(last))),
            "the tick at the mark is kept"
        );
        let stats = shared.stats();
        assert_eq!((stats.rebuilt, stats.extended), (1, 1), "{stats:?}");
        let v = shared.current().expect("version");
        assert_eq!(
            (v.last_id, v.latest.clone()),
            (Some(2), BTreeMap::from([(G1, (2, ts(last)))])),
            "the spanning row is the last row of group 1"
        );
    }
}
