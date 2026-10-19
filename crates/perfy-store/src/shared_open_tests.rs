//! The readers' shared open block against a rebuild of the same snapshot.

use super::*;
use crate::chunk::ChunkSample;
use crate::db::{Access, open};
use crate::procs::ProcTick;
use crate::reader::open_block_from_stage;
use crate::testutil::{
    BASE, GROUPS, HOUR, SECOND, daily_rows, fixture, frame, proc_section, random_frame, ts,
};
use crate::writer::{StagePolicy, Writer};
use perfy_model::frame::SampleFlags;
use perfy_testkit::{TestDir, check};
use std::path::Path;
use std::sync::atomic::AtomicBool;

const G1: GroupId = GroupId(1);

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

/// Random interleavings of frames, stage commits, seals, writer restarts and reads, some of them on
/// snapshots taken earlier: every read of the shared copy equals a rebuild of its own snapshot.
#[test]
fn shared_reads_equal_a_rebuild_of_the_same_snapshot() {
    check("shared-open-equivalence", 24, |rng, case| {
        let dir = TestDir::new("shared-open");
        let db = dir.join("perfy.db");
        let policy = StagePolicy {
            interval_us: i64::MAX,
            ..StagePolicy::default()
        };
        let (mut w, series) = fixture(dir.path(), policy);
        let shared = SharedOpenBlock::new();
        let mut held: Vec<Connection> = Vec::new();
        let mut clock: BTreeMap<GroupId, i64> = BTreeMap::new();
        let start = BASE + 4 * HOUR - rng.range_i64(0, 600) * SECOND;
        for step in 0..400 {
            let at = |e: String| format!("case {case}, step {step}: {e}");
            match rng.below(100) {
                0..=64 => {
                    let (g, period) = GROUPS[rng.below(3) as usize];
                    let group = GroupId(g);
                    let last = clock.entry(group).or_insert(start);
                    *last += if rng.chance(0.01) {
                        rng.range_i64(1, 6) * HOUR
                    } else {
                        period
                    };
                    accept(&mut w, rng, group, *last, &series[&group]);
                }
                65..=79 => {
                    w.stage().map_err(|e| at(e.to_string()))?;
                }
                80..=81 => {
                    w.stage().map_err(|e| at(e.to_string()))?;
                    drop(w);
                    w = fixture(dir.path(), policy).0;
                }
                82..=83 => {
                    let now = clock.values().copied().max().unwrap_or(start);
                    w.seal_due(ts(now)).map_err(|e| at(e.to_string()))?;
                }
                84..=93 => {
                    let conn = snapshot(&db);
                    agree(&shared, &conn).map_err(at)?;
                    if held.len() < 3 && rng.chance(0.3) {
                        held.push(snapshot(&db));
                    }
                }
                _ => {
                    if !held.is_empty() {
                        let conn = held.swap_remove(rng.below(held.len() as u64) as usize);
                        agree(&shared, &conn).map_err(at)?;
                    }
                }
            }
        }
        w.stage().map_err(|e| e.to_string())?;
        agree(&shared, &snapshot(&db)).map_err(|e| format!("case {case}, at the end: {e}"))?;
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
        second.rows.keys().collect::<Vec<_>>(),
        [&1, &2],
        "the first version's row and the new one"
    );
    assert_eq!(first.rows.len(), 1);
    assert_eq!(
        second.block.shared_bytes(),
        first.block.shared_bytes(),
        "the extension shares the first version's packed data (no full interval yet)"
    );
    // The first tick of the next block seals the block and deletes every stage row; the next row takes
    // the id of the first deleted one.
    let ids_before: Vec<i64> = second.rows.keys().copied().collect();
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
        third.rows.keys().collect::<Vec<_>>(),
        [&1],
        "the new row reuses the id of a deleted one (rows before: {ids_before:?})"
    );
    assert_eq!(shared.stats().rebuilt, 1, "no rebuild after the first");
}

/// A request on a snapshot older than the current version gets the open block of its own snapshot (a
/// rebuild), and the newer version stays current (R8-F01): the next request on a current snapshot uses it as
/// it is.
#[test]
fn an_older_snapshot_reads_its_own_block_and_keeps_the_newer_version() {
    let dir = TestDir::new("shared-open-older");
    let db = dir.join("perfy.db");
    let (mut w, series) = fixture(dir.path(), StagePolicy::default());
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

/// A stage row that does not replay is counted as a rebuild counts it, and the result is not kept.
#[test]
fn a_row_that_does_not_replay_is_counted_and_not_kept() {
    let dir = TestDir::new("shared-open-skip");
    let db = dir.join("perfy.db");
    let (mut w, series) = fixture(dir.path(), StagePolicy::default());
    let s = series[&G1][0];
    w.accept(&frame(G1, BASE, &[(s, Some(1.0), SampleFlags::NONE)]))
        .expect("accept");
    w.stage().expect("stage");
    let shared = SharedOpenBlock::new();
    agree(&shared, &snapshot(&db)).expect("first");
    w.connection()
        .execute(
            "INSERT INTO stage (t0, t1, data) VALUES (?1, ?1, ?2)",
            (BASE + HOUR, vec![0xffu8; 12]),
        )
        .expect("insert a broken row");
    let conn = snapshot(&db);
    agree(&shared, &conn).expect("with a broken row");
    assert_eq!(shared.read(&conn).expect("read").skipped(), 1);
    assert_eq!(shared.stats().not_kept, 2);
    assert_eq!(shared.current().expect("version").rows.len(), 1);
}

/// Four readers on their own connections read the shared copy while the writer commits and seals: each
/// read equals a rebuild of the reader's own snapshot.
#[test]
fn four_readers_and_the_writer_at_the_same_time() {
    let dir = TestDir::new("shared-open-threads");
    let db = dir.join("perfy.db");
    let (mut w, series) = fixture(dir.path(), StagePolicy::default());
    let ids = series[&G1].clone();
    let boundary = BASE + 4 * HOUR;
    let shared = SharedOpenBlock::new();
    let done = AtomicBool::new(false);
    let reads = std::thread::scope(|scope| {
        let readers: Vec<_> = (0..4)
            .map(|_| {
                scope.spawn(|| {
                    let mut n = 0u64;
                    while !done.load(Ordering::Relaxed) || n == 0 {
                        let conn = snapshot(&db);
                        agree(&shared, &conn).expect("agree");
                        n += 1;
                    }
                    n
                })
            })
            .collect();
        let mut rng = perfy_testkit::Rng::new(11);
        for i in -600..300 {
            let tick = boundary + i * SECOND;
            accept(&mut w, &mut rng, G1, tick, &ids);
            if i % 50 == 0 {
                std::thread::yield_now();
            }
        }
        w.stage().expect("stage");
        done.store(true, Ordering::Relaxed);
        readers
            .into_iter()
            .map(|r| r.join().expect("reader"))
            .collect::<Vec<u64>>()
    });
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

/// R8-F02: stage rows changed outside the seal are never served from the shared copy. A second writer's
/// start (a new writer epoch) followed by a row replaced under the same id with the same t0, t1 and length
/// but other samples, a row deleted directly, and a row rewritten with another length each give a rebuild
/// equal to the snapshot's own replay.
#[test]
fn stage_rows_changed_outside_the_seal_are_rebuilt() {
    let written = |dir: &TestDir, second: f64| {
        let (mut w, series) = fixture(dir.path(), StagePolicy::default());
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
    };
    let dir = TestDir::new("shared-open-edited");
    let db = dir.join("perfy.db");
    let w = written(&dir, 1.0);
    let other = TestDir::new("shared-open-edited-other");
    let replacement = stage_rows(written(&other, 2.0).connection())[1].clone();
    let original = stage_rows(w.connection())[1].clone();
    assert_eq!(
        (original.0, original.1, original.2, original.3.len()),
        (
            replacement.0,
            replacement.1,
            replacement.2,
            replacement.3.len()
        ),
        "the same id, t0, t1 and length"
    );
    assert_ne!(original.3, replacement.3, "other samples");
    let shared = SharedOpenBlock::new();
    agree(&shared, &snapshot(&db)).expect("first");
    // A second writer starts on the database (a new epoch) and replaces row 2 under its id.
    drop(w);
    let (w, _) = fixture(dir.path(), StagePolicy::default());
    w.connection()
        .execute(
            "UPDATE stage SET data = ?1 WHERE id = ?2",
            (&replacement.3, replacement.0),
        )
        .expect("replace");
    agree(&shared, &snapshot(&db)).expect("after a second writer");
    assert_eq!(shared.stats().rebuilt, 2, "{:?}", shared.stats());
    // A row deleted directly, then a row rewritten with another length (no new epoch).
    w.connection()
        .execute("DELETE FROM stage WHERE id = 1", [])
        .expect("delete");
    agree(&shared, &snapshot(&db)).expect("after a deletion");
    w.connection()
        .execute(
            "UPDATE stage SET data = CAST(data || x'00' AS BLOB) WHERE id = 3",
            [],
        )
        .expect("rewrite");
    agree(&shared, &snapshot(&db)).expect("after a rewrite");
    assert_eq!(shared.stats().rebuilt, 4, "{:?}", shared.stats());
}

/// R8-F02: each writer start and each quarantined stage row increments the writer epoch.
#[test]
fn the_writer_epoch_moves_at_each_start_and_stage_quarantine() {
    let dir = TestDir::new("shared-open-epoch");
    let (w, _) = fixture(dir.path(), StagePolicy::default());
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
        assert_eq!(
            shared
                .current()
                .expect("version")
                .rows
                .keys()
                .collect::<Vec<_>>(),
            [&2],
            "the spanning row is kept"
        );
    }
}
