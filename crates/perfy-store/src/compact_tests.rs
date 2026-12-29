//! Compaction and vacuum tests.

use super::*;
use crate::reader::read_series;
use crate::testutil::{BASE, DAY, HOUR, SECOND, fixture, no_flush, random_frame, stored, ts};
use crate::writer::{StagePolicy, Writer};
use perfy_testkit::{Rng, TestDir, check};
use std::collections::BTreeMap;

fn policy() -> StagePolicy {
    StagePolicy {
        interval_us: HOUR,
        ..StagePolicy::default()
    }
}

/// `days` days of random frames for the three fixture groups (1 Hz and 2 Hz in 4 h blocks, 0.5 Hz in
/// daily blocks) with gaps, then every completed block sealed.
fn filled(rng: &mut Rng, dir: &TestDir, days: i64) -> (Writer, BTreeMap<GroupId, Vec<SeriesId>>) {
    let (mut w, series) = fixture(dir.path(), policy());
    no_flush(&w);
    let end = BASE + days * DAY;
    for (g, period) in crate::testutil::GROUPS {
        let group = GroupId(g);
        let mut t = BASE + rng.range_i64(0, 3 * HOUR / SECOND) * SECOND;
        while t < end {
            w.accept(&random_frame(rng, group, t, &series[&group]))
                .expect("accept");
            t += if rng.chance(0.02) {
                rng.range_i64(60, 6 * 3600) * SECOND
            } else {
                period
            };
        }
    }
    w.seal_due(ts(end)).expect("seal");
    (w, series)
}

fn sum(conn: &Connection, sql: &str) -> i64 {
    conn.query_row(sql, [], |r| r.get(0)).expect("query")
}

/// Blob bytes plus the estimated row overhead of the raw tables.
fn cost(conn: &Connection) -> i64 {
    sum(conn, BLOB_BYTES)
        + ROW_OVERHEAD_BYTES as i64
            * sum(
                conn,
                "SELECT (SELECT count(*) FROM raw_ticks) + (SELECT count(*) FROM raw_chunk)",
            )
}

const BLOB_BYTES: &str = "SELECT (SELECT coalesce(sum(length(data)), 0) FROM raw_ticks) + (SELECT coalesce(sum(length(data)), 0) FROM raw_chunk)";

#[test]
fn compaction_keeps_every_sample_and_needs_fewer_bytes() {
    check("compact-keeps-samples", 3, |rng, case| {
        let dir = TestDir::new("compact-samples");
        let (w, series) = filled(rng, &dir, 3);
        let before = stored(&w);
        let reads = |w: &Writer, rng: &mut Rng| -> Vec<Vec<crate::reader::RawPoint>> {
            (0..20)
                .map(|_| {
                    let ids = &series[&GroupId(1 + rng.below(3) as u16)];
                    let s = ids[rng.below(ids.len() as u64) as usize];
                    let a = BASE + rng.range_i64(0, 3 * DAY);
                    let b = a + rng.range_i64(1, DAY);
                    read_series(w.connection(), None, s, ts(a), ts(b))
                        .expect("read")
                        .points
                })
                .collect()
        };
        let read_before = reads(&w, &mut Rng::new(case));
        let cost_before = cost(w.connection());
        let report = compact_days(w.connection(), ts(BASE + 3 * DAY), ts(BASE))
            .map_err(|e| e.to_string())?;
        if report.group_days + report.kept == 0 || !report.corrupt.is_empty() {
            return Err(format!("case {case}: {report:?}"));
        }
        if stored(&w) != before {
            return Err(format!("case {case}: the samples changed"));
        }
        if reads(&w, &mut Rng::new(case)) != read_before {
            return Err(format!("case {case}: a read changed"));
        }
        let cost_after = cost(w.connection());
        if cost_after > cost_before {
            return Err(format!(
                "case {case}: {cost_before} B became {cost_after} B (blobs and row overhead)"
            ));
        }
        Ok(())
    });
}

/// A continuous 1 Hz random walk over one day: one block per day with fewer bytes than six 4 h blocks.
#[test]
fn a_continuous_day_becomes_one_smaller_block() {
    let dir = TestDir::new("compact-continuous");
    let (mut w, series) = fixture(dir.path(), policy());
    no_flush(&w);
    let mut rng = Rng::new(5);
    let ids = &series[&GroupId(1)];
    let mut v = [0i64; 3];
    for i in 0..DAY / SECOND {
        for x in v.iter_mut() {
            *x += rng.range_i64(-3, 3);
        }
        let samples: Vec<_> = ids
            .iter()
            .zip(v)
            .map(|(id, x)| (*id, Some(x as f64), perfy_model::frame::SampleFlags::NONE))
            .collect();
        w.accept(&crate::testutil::frame(
            GroupId(1),
            BASE + i * SECOND,
            &samples,
        ))
        .expect("accept");
    }
    w.seal_due(ts(BASE + DAY)).expect("seal");
    let before = stored(&w);
    let conn = w.connection();
    assert_eq!(sum(conn, "SELECT count(*) FROM raw_ticks"), 6);
    let bytes_before = sum(conn, BLOB_BYTES);
    let report = compact_days(conn, ts(BASE + DAY), ts(BASE)).expect("compact");
    assert_eq!((report.group_days, report.kept), (1, 0));
    assert_eq!(sum(conn, "SELECT count(*) FROM raw_ticks"), 1);
    assert_eq!(sum(conn, "SELECT count(*) FROM raw_chunk"), 3);
    assert_eq!(sum(conn, "SELECT min(block_start) FROM raw_ticks"), BASE);
    let bytes_after = sum(conn, BLOB_BYTES);
    assert!(
        bytes_after < bytes_before,
        "{bytes_before} B became {bytes_after} B"
    );
    assert_eq!(stored(&w), before);
}

/// FOR64 frames make a day's blobs about as large as its six blocks' (here about 100 B larger); the
/// saved rows decide. Before the row overhead was counted, this day stayed in 4 h blocks.
#[test]
fn a_day_whose_blobs_grow_slightly_is_still_compacted() {
    let dir = TestDir::new("compact-overhead");
    let (mut w, series) = fixture(dir.path(), policy());
    no_flush(&w);
    let (a, b) = (series[&GroupId(1)][0], series[&GroupId(1)][1]);
    let mut rng = Rng::new(9);
    let (mut x, mut y) = (0i64, 0i64);
    for i in 0..DAY / SECOND {
        x += rng.range_i64(-3, 3);
        y += rng.range_i64(-3, 3);
        let valid_b = (i / 3600) % 2 == 0;
        let none = perfy_model::frame::SampleFlags::NONE;
        let f = crate::testutil::frame(
            GroupId(1),
            BASE + i * SECOND,
            &[
                (a, Some(x as f64), none),
                (b, valid_b.then_some(y as f64), none),
            ],
        );
        w.accept(&f).expect("accept");
    }
    w.seal_due(ts(BASE + DAY)).expect("seal");
    let conn = w.connection();
    let (blobs, total) = (sum(conn, BLOB_BYTES), cost(conn));
    let report = compact_days(conn, ts(BASE + DAY), ts(BASE)).expect("compact");
    assert_eq!((report.group_days, report.kept), (1, 0));
    assert!(sum(conn, BLOB_BYTES) > blobs, "the blobs grew");
    assert!(cost(conn) < total, "the rows saved more");
}

#[test]
fn compaction_is_idempotent_even_without_its_mark() {
    let dir = TestDir::new("compact-idempotent");
    let (w, _) = filled(&mut Rng::new(7), &dir, 2);
    let conn = w.connection();
    let first = compact_days(conn, ts(BASE + 2 * DAY), ts(BASE)).expect("compact");
    assert!(first.group_days > 0);
    let dump = crate::testutil::dump(conn);
    let again = compact_days(conn, ts(BASE + 2 * DAY), ts(BASE)).expect("again");
    assert_eq!(again, CompactReport::default());
    conn.execute("DELETE FROM job_state WHERE name = ?1", [COMPACT_KEY])
        .expect("forget");
    let without_mark = compact_days(conn, ts(BASE + 2 * DAY), ts(BASE)).expect("without mark");
    assert_eq!(without_mark.group_days, 0, "compacted days are recognised");
    assert_eq!(crate::testutil::dump(conn), dump);
}

/// 206b L2: with every raw day kept (Keep everything, `oldest` at `i64::MIN`) and no mark, a stray block about
/// 36 000 years old (a corrupt row) does not make the compaction step through every day since: it goes to the
/// next day with raw data, compacts the real days as without the stray block, and ends at today's mark.
#[test]
fn a_stray_ancient_block_does_not_step_through_every_empty_day() {
    let dir = TestDir::new("compact-ancient");
    let (w, _) = filled(&mut Rng::new(7), &dir, 2);
    let conn = w.connection();
    let ancient = day_start(Timestamp::from_micros(-(1_i64 << 60)));
    conn.execute(
        "INSERT INTO raw_ticks (sample_group, block_start, tick_count, data) \
         SELECT sample_group, ?1, tick_count, data FROM raw_ticks ORDER BY id LIMIT 1",
        [ancient.micros()],
    )
    .expect("stray block");
    let started = std::time::Instant::now();
    let report =
        compact_days(conn, ts(BASE + 2 * DAY), Timestamp::from_micros(i64::MIN)).expect("compact");
    assert!(
        started.elapsed() < std::time::Duration::from_secs(30),
        "{:?}",
        started.elapsed()
    );
    assert!(report.group_days > 0, "{report:?}");
    assert_eq!(
        crate::jobs::mark(conn, COMPACT_KEY).expect("mark"),
        Some(ts(BASE + 2 * DAY))
    );
    let reference = TestDir::new("compact-ancient-reference");
    let (r, _) = filled(&mut Rng::new(7), &reference, 2);
    let expected = compact_days(r.connection(), ts(BASE + 2 * DAY), ts(BASE)).expect("reference");
    assert_eq!(
        (report.group_days, report.bytes_after),
        (expected.group_days, expected.bytes_after)
    );
}

#[test]
fn a_corrupt_row_keeps_its_group_day_as_it_is() {
    let dir = TestDir::new("compact-corrupt");
    let (w, series) = filled(&mut Rng::new(11), &dir, 1);
    let conn = w.connection();
    let s = series[&GroupId(1)][0];
    let block: i64 = conn
        .query_row(
            "SELECT min(block_start) FROM raw_chunk WHERE series = ?1",
            [s.0],
            |r| r.get(0),
        )
        .expect("block");
    conn.execute(
        "UPDATE raw_chunk SET data = CAST(substr(data, 1, length(data) - 1) || x'00' AS BLOB) \
         WHERE series = ?1 AND block_start = ?2",
        (s.0, block),
    )
    .expect("corrupt");
    let rows_before = sum(
        conn,
        "SELECT count(*) FROM raw_ticks WHERE sample_group = 1",
    );
    let report = compact_days(conn, ts(BASE + DAY), ts(BASE)).expect("compact");
    assert_eq!(report.corrupt.len(), 1);
    assert_eq!(report.corrupt[0].origin, Origin::RawChunk);
    assert_eq!(
        report.group_days + report.kept,
        1,
        "group 3 is handled, group 1 is not"
    );
    assert_eq!(
        sum(
            conn,
            "SELECT count(*) FROM raw_ticks WHERE sample_group = 1"
        ),
        rows_before
    );
}

/// A stored row: id, series (0 for a ticks row), block start and data.
type StoredRow = (i64, i64, i64, Vec<u8>);

/// The rows of a group: its ticks rows, then its chunk rows.
fn group_rows(conn: &Connection, group: u16) -> (Vec<StoredRow>, Vec<StoredRow>) {
    let mut st = conn
        .prepare(
            "SELECT id, 0, block_start, data FROM raw_ticks WHERE sample_group = ?1 ORDER BY id",
        )
        .expect("prepare");
    let ticks = st
        .query_map([group], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
        })
        .expect("query")
        .collect::<Result<_, _>>()
        .expect("ticks");
    let mut st = conn
        .prepare(
            "SELECT c.id, c.series, c.block_start, c.data FROM raw_chunk c JOIN series s ON s.id = c.series \
             WHERE s.sample_group = ?1 ORDER BY c.id",
        )
        .expect("prepare");
    let chunks = st
        .query_map([group], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
        })
        .expect("query")
        .collect::<Result<_, _>>()
        .expect("chunks");
    (ticks, chunks)
}

/// CR-R5-F03: a corrupt chunk of the last series of a group-day, read after the other series were encoded,
/// keeps the whole group-day as it is (the walk ends early, and the shorter block is not used).
#[test]
fn a_corrupt_chunk_of_a_later_series_keeps_its_group_day_as_it_is() {
    let dir = TestDir::new("compact-corrupt-later");
    let (w, series) = filled(&mut Rng::new(11), &dir, 1);
    let conn = w.connection();
    let s = *series[&GroupId(1)].iter().max().expect("series");
    let (id, block): (i64, i64) = conn
        .query_row(
            "SELECT id, block_start FROM raw_chunk WHERE series = ?1 ORDER BY block_start DESC LIMIT 1",
            [s.0],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .expect("block");
    conn.execute(
        "UPDATE raw_chunk SET data = CAST(substr(data, 1, length(data) - 1) || x'00' AS BLOB) \
         WHERE id = ?1",
        [id],
    )
    .expect("corrupt");
    let earlier: i64 = conn
        .query_row(
            "SELECT count(*) FROM raw_chunk c JOIN series s ON s.id = c.series \
             WHERE s.sample_group = 1 AND c.series < ?1 AND c.block_start < ?2",
            (s.0, BASE + DAY),
            |r| r.get(0),
        )
        .expect("count");
    assert!(earlier > 1, "chunks of earlier series are read first");
    let before = group_rows(conn, 1);
    let report = compact_days(conn, ts(BASE + DAY), ts(BASE)).expect("compact");
    assert_eq!(
        report
            .corrupt
            .iter()
            .map(|c| (c.origin, c.id, c.ts))
            .collect::<Vec<_>>(),
        [(Origin::RawChunk, id, ts(block))]
    );
    assert_eq!(group_rows(conn, 1), before, "group 1 is left as it is");
}

/// CR-R5-F03: a SQLite error while reading the chunks of a group-day, after the first series was encoded,
/// fails the compaction and changes nothing; the next run compacts the day with the same samples.
#[test]
fn a_read_error_mid_walk_fails_the_compaction_and_changes_nothing() {
    let dir = TestDir::new("compact-interrupt");
    let (w, _) = filled(&mut Rng::new(13), &dir, 1);
    let conn = w.connection();
    let count = |sql: &str| -> i64 {
        conn.query_row(sql, [BASE + DAY], |r| r.get(0))
            .expect("count")
    };
    // The reads of the first series of group 1 (in id order), then one more row: the read after that is
    // the second row of the second series.
    let first = count(
        "SELECT count(*) FROM raw_chunk WHERE block_start < ?1 AND series = (SELECT min(c.series) \
         FROM raw_chunk c JOIN series s ON s.id = c.series WHERE s.sample_group = 1 AND c.block_start < ?1)",
    );
    let total = count(
        "SELECT count(*) FROM raw_chunk c JOIN series s ON s.id = c.series \
         WHERE s.sample_group = 1 AND c.block_start < ?1",
    );
    let at = u64::try_from(first + 1).expect("rows");
    assert!(first > 1 && total > first + 1, "{first} of {total} rows");
    let dump = crate::testutil::dump(conn);
    let before = stored(&w);
    INTERRUPT_CHUNK_READ.with(|c| c.set(Some(at)));
    let result = compact_days(conn, ts(BASE + DAY), ts(BASE));
    INTERRUPT_CHUNK_READ.with(|c| c.set(None));
    assert!(
        matches!(&result, Err(rusqlite::Error::SqliteFailure(e, _)) if e.code == rusqlite::ErrorCode::OperationInterrupted),
        "{result:?}"
    );
    assert_eq!(crate::testutil::dump(conn), dump, "nothing changed");
    let report = compact_days(conn, ts(BASE + DAY), ts(BASE)).expect("compact");
    assert!(report.group_days > 0, "{report:?}");
    assert_eq!(stored(&w), before);
}

#[test]
fn the_vacuum_returns_free_pages_once_a_week() {
    let dir = TestDir::new("compact-vacuum");
    let conn = crate::db::open(&dir.join("perfy.db"), crate::db::Access::ReadWrite).expect("open");
    let fill = |conn: &Connection| {
        let mut insert = conn
            .prepare("INSERT INTO event (ts, kind, data) VALUES (?1, 99, zeroblob(2000))")
            .expect("prepare");
        conn.execute_batch("BEGIN").expect("begin");
        for i in 0..1000 {
            insert.execute([i]).expect("insert");
        }
        conn.execute_batch("COMMIT").expect("commit");
    };
    fill(&conn);
    conn.execute("DELETE FROM event", []).expect("delete");
    let free = free_pages(&conn).expect("free");
    let pages = sum(&conn, "PRAGMA page_count");
    assert!(free > 400, "{free} free pages");
    let conn = &conn;
    let today = ts(BASE + 3 * DAY);
    assert_eq!(
        vacuum_if_due(conn, today, 7, 4, u64::MAX)
            .expect("vacuum")
            .released,
        free
    );
    assert_eq!(free_pages(conn).expect("free"), 0);
    assert_eq!(sum(conn, "PRAGMA page_count"), pages - free as i64);
    fill(conn);
    conn.execute("DELETE FROM event", []).expect("delete");
    assert!(free_pages(conn).expect("free") > 0);
    assert_eq!(
        vacuum_if_due(conn, ts(BASE + 9 * DAY), 7, 4, u64::MAX)
            .expect("not due")
            .released,
        0,
        "6 days later"
    );
    assert!(
        vacuum_if_due(conn, ts(BASE + 10 * DAY), 7, 4, u64::MAX)
            .expect("due")
            .released
            > 0,
        "7 days later"
    );
    let check: String = conn
        .query_row("PRAGMA integrity_check", [], |r| r.get(0))
        .expect("check");
    assert_eq!(check, "ok");
}

/// Measures the space SQLite needs per `raw_chunk` row beyond its blob: 20,000 rows of 100-byte blobs over
/// 1,000 series (unique index on series and block start), from the growth of the page count.
#[test]
fn the_row_overhead_estimate_is_below_the_measured_one() {
    let dir = TestDir::new("compact-overhead-measure");
    let conn = crate::db::open(&dir.join("perfy.db"), crate::db::Access::ReadWrite).expect("open");
    conn.execute_batch(
        "BEGIN;
         INSERT INTO sample_group (id, name, period_us) VALUES (1, 'g', 1000000);
         INSERT INTO metric (id, name, unit, kind) VALUES (1, 'm', 1, 1);
         INSERT INTO entity (id, stable_key, first_seen, last_seen) VALUES (1, 'cpu/pkg0', 0, 0);
         COMMIT;",
    )
    .expect("catalogue");
    {
        let mut insert = conn
            .prepare("INSERT INTO series (id, metric, entity, source, sample_group, scale) VALUES (?1, 1, 1, ?1, 1, 1.0)")
            .expect("prepare");
        for id in 1..=1000 {
            insert.execute([id]).expect("series");
        }
    }
    let before = sum(&conn, "PRAGMA page_count");
    let n = 20_000i64;
    conn.execute_batch("BEGIN").expect("begin");
    {
        let mut insert = conn
            .prepare(
                "INSERT INTO raw_chunk (series, block_start, valid_count, min_value, max_value, data) \
                 VALUES (?1, ?2, 14400, -1234, 5678, zeroblob(100))",
            )
            .expect("prepare");
        for i in 0..n {
            insert
                .execute((1 + i % 1000, BASE + (i / 1000) * 4 * HOUR))
                .expect("row");
        }
    }
    conn.execute_batch("COMMIT").expect("commit");
    let page_size = sum(&conn, "PRAGMA page_size");
    let per_row = (sum(&conn, "PRAGMA page_count") - before) * page_size / n - 100;
    println!("raw_chunk row overhead: {per_row} B");
    assert!(
        (ROW_OVERHEAD_BYTES as i64..=80).contains(&per_row),
        "measured {per_row} B per row"
    );
}

/// T4-F05: a pass releases at most its budget and leaves the `vacuum` mark unchanged; the next passes
/// continue, and the one that empties the free list sets the mark.
#[test]
fn the_vacuum_stops_at_its_budget_and_the_next_pass_continues() {
    let dir = TestDir::new("compact-vacuum-budget");
    let conn = crate::db::open(&dir.join("perfy.db"), crate::db::Access::ReadWrite).expect("open");
    conn.execute_batch(
        "WITH RECURSIVE n(i) AS (SELECT 0 UNION ALL SELECT i + 1 FROM n WHERE i < 999) \
         INSERT INTO event (ts, kind, data) SELECT i, 99, zeroblob(2000) FROM n; DELETE FROM event;",
    )
    .expect("churn");
    let free = free_pages(&conn).expect("free");
    assert!(free > 400, "{free} free pages");
    let today = ts(BASE + 3 * DAY);
    let mut passes = Vec::new();
    loop {
        let pass = vacuum_if_due(&conn, today, 1, 64, 150).expect("vacuum");
        passes.push(pass);
        if pass.complete || passes.len() > 100 {
            break;
        }
        assert_eq!(
            crate::jobs::mark(&conn, VACUUM_KEY).expect("mark"),
            None,
            "an incomplete pass leaves the mark"
        );
    }
    let released: u64 = passes.iter().map(|p| p.released).sum();
    assert_eq!(
        (
            released,
            passes.iter().all(|p| p.released <= 150),
            free_pages(&conn).expect("free"),
            crate::jobs::mark(&conn, VACUUM_KEY).expect("mark"),
            passes.len() as u64
        ),
        (free, true, 0, Some(today), free.div_ceil(150).max(1))
    );
}

/// BOUND-FOLLOW (BC-975): a compacted day block followed by the 4 h blocks of the next day. With every sealed
/// tick block of the 1 Hz group made corrupt, a read of the second day that starts at or after its first 4 h
/// block does not decode the compacted day before it; a read from the last hour of the compacted day decodes
/// both; and before the rows are made corrupt every read gets exactly the ticks it covers.
#[test]
fn a_compacted_day_followed_by_4h_blocks_is_skipped_only_where_it_ends() {
    let dir = TestDir::new("compact-skip");
    let (mut w, series) = fixture(dir.path(), policy());
    no_flush(&w);
    let s = series[&GroupId(1)][0];
    // One tick per hour from day 0 00:00 to day 1 12:00.
    for h in 0..37 {
        let f = crate::testutil::frame(
            GroupId(1),
            BASE + h * HOUR,
            &[(s, Some(1.0), perfy_model::frame::SampleFlags::NONE)],
        );
        w.accept(&f).expect("accept");
    }
    w.seal_due(ts(BASE + 2 * DAY)).expect("seal");
    compact_days(w.connection(), ts(BASE + DAY), ts(BASE)).expect("compact");
    let day0: i64 = sum(
        w.connection(),
        &format!(
            "SELECT count(*) FROM raw_ticks WHERE sample_group = 1 AND block_start < {}",
            BASE + DAY
        ),
    );
    assert_eq!(day0, 1, "day 0 is one compacted block");
    let hours = |from: i64, to: i64| -> Vec<i64> {
        read_series(
            w.connection(),
            None,
            s,
            ts(BASE + from * HOUR),
            ts(BASE + to * HOUR),
        )
        .expect("read")
        .points
        .iter()
        .map(|p| (p.ts.micros() - BASE) / HOUR)
        .collect()
    };
    assert_eq!(
        hours(22, 26),
        [22, 23, 24, 25],
        "across the end of the compacted day"
    );
    assert_eq!(hours(24, 26), [24, 25], "on the end of the compacted day");
    assert_eq!(hours(29, 30), [29], "a later 4 h block");
    w.connection()
        .execute("UPDATE raw_ticks SET tick_count = tick_count + 1", [])
        .expect("update");
    let starts = |from: i64, to: i64| -> Vec<i64> {
        let read = read_series(
            w.connection(),
            None,
            s,
            ts(BASE + from * HOUR),
            ts(BASE + to * HOUR),
        )
        .expect("read");
        read.corrupt
            .iter()
            .map(|c| (c.ts.micros() - BASE) / HOUR)
            .collect()
    };
    assert_eq!(
        starts(25, 26),
        [24],
        "the compacted day ends before the read"
    );
    assert_eq!(
        starts(24, 25),
        [24],
        "the compacted day ends where the read starts"
    );
    assert_eq!(
        starts(23, 25),
        [0, 24],
        "the read starts in the compacted day"
    );
}

/// BOUND-FOLLOW (BC-975): over a store whose first two days are compacted into day blocks and whose third day
/// keeps its 4 h blocks (and daily blocks for the 0.5 Hz group), with random gaps, random ranges and ranges
/// starting on block ends read back equal the naive oracle.
#[test]
fn reads_over_compacted_days_equal_the_oracle() {
    check("compact-oracle", 8, |rng, case| {
        let dir = TestDir::new("compact-oracle");
        let (mut w, series) = fixture(dir.path(), policy());
        no_flush(&w);
        let mut oracle = crate::testutil::Oracle::default();
        let end = BASE + 3 * DAY;
        for (g, period) in crate::testutil::GROUPS {
            let group = GroupId(g);
            let mut t = BASE + rng.range_i64(0, 3 * HOUR / SECOND) * SECOND;
            while t < end {
                let f = random_frame(rng, group, t, &series[&group]);
                oracle.accept(&f);
                w.accept(&f).map_err(|e| e.to_string())?;
                t += if rng.chance(0.002) {
                    rng.range_i64(60, 6 * 3600) * SECOND
                } else {
                    period * rng.range_i64(1, 120)
                };
            }
        }
        w.seal_due(ts(end)).map_err(|e| e.to_string())?;
        let report = compact_days(w.connection(), ts(BASE + 2 * DAY), ts(BASE))
            .map_err(|e| e.to_string())?;
        if report.group_days == 0 || !report.corrupt.is_empty() {
            return Err(format!("case {case}: {report:?}"));
        }
        for i in 0..60 {
            let group = GroupId(1 + rng.below(3) as u16);
            let ids = &series[&group];
            let s = ids[rng.below(ids.len() as u64) as usize];
            let a = if i % 3 == 0 {
                BASE + rng.range_i64(0, 18) * 4 * HOUR
            } else {
                BASE - HOUR + rng.range_i64(0, (3 * DAY + 2 * HOUR) / SECOND) * SECOND
            };
            let b = a + rng.range_i64(1, 6 * HOUR / SECOND) * SECOND;
            let expected: Vec<crate::reader::RawPoint> = oracle
                .data
                .get(&group)
                .map(|ticks| {
                    ticks
                        .iter()
                        .filter(|(t, _)| t.micros() >= a && t.micros() < b)
                        .map(|(t, samples)| {
                            let sample = samples.get(&s);
                            crate::reader::RawPoint {
                                ts: *t,
                                value: sample.and_then(|x| x.value).map(|q| q as f64),
                                flags: sample
                                    .map_or(perfy_model::frame::SampleFlags::NONE, |x| x.flags),
                            }
                        })
                        .collect()
                })
                .unwrap_or_default();
            let read =
                read_series(w.connection(), None, s, ts(a), ts(b)).map_err(|e| e.to_string())?;
            if read.points != expected || !read.corrupt.is_empty() {
                return Err(format!(
                    "case {case}: series {} over [{a}, {b}): {} points, expected {}",
                    s.0,
                    read.points.len(),
                    expected.len()
                ));
            }
        }
        Ok(())
    });
}

/// A store of `days` days of group 1 in 4 h blocks of one tick a minute (240 ticks), its series widened to `count`
/// (one sample of value 1 per tick), closed after the entry of the series' last block is changed: bit 0 of the series
/// `s` (even) flipped in the `sqlite_autoindex_raw_chunk_1` entry of its last block. Returns the folder and the ids of
/// all the series.
fn series_entry_flipped(name: &str, days: i64, count: usize) -> (TestDir, Vec<SeriesId>) {
    let dir = TestDir::new(name);
    let (mut w, series) = fixture(dir.path(), policy());
    no_flush(&w);
    let group = GroupId(1);
    let mut ids = series[&group].clone();
    for i in ids.len()..count {
        ids.push(
            w.register_series(
                &crate::testutil::desc(&format!("g1.s{i}"), 1.0),
                group,
                ts(BASE),
            )
            .expect("series"),
        );
    }
    let sample = ChunkSample {
        value: Some(1),
        flags: SampleFlags::NONE,
    };
    for block in 0..days * 6 {
        let start = BASE + block * 4 * HOUR;
        let ticks: Vec<_> = (0..240).map(|i| ts(start + i * 60 * SECOND)).collect();
        let columns: Vec<_> = ids.iter().map(|id| (*id, vec![sample; 240])).collect();
        let block = encode_block_from(group, ts(start), &ticks, columns).expect("block");
        insert_block(w.connection(), &block).expect("insert");
    }
    crate::jobs::set_mark(w.connection(), COMPACT_KEY, ts(BASE + (days - 1) * DAY)).expect("mark");
    let s = *ids
        .iter()
        .find(|id| id.0 % 2 == 0 && ids.contains(&SeriesId(id.0 + 1)))
        .expect("an even series and the next one");
    let chunk = sum(
        w.connection(),
        &format!(
            "SELECT max(id) FROM raw_chunk WHERE series = {} AND block_start = {}",
            s.0,
            BASE + days * DAY - 4 * HOUR
        ),
    );
    drop(w);
    let flipped = crate::testutil::flip_integer_bit(
        &dir.join("perfy.db"),
        "sqlite_autoindex_raw_chunk_1",
        chunk,
        0,
        0,
    );
    assert_eq!(flipped, i64::from(s.0) + 1);
    (dir, ids)
}

/// Item 635 (BC-3931): the series of the entry of a series' last block is its neighbour's (one
/// flipped bit). The compaction read the chunk as the neighbour's, whose own chunk of that block replaced its
/// samples, and encoded the day without them. In a small index the range delete met the entry and failed with
/// SQLITE_CORRUPT_INDEX; in a larger one (20 series, 30 days) it passed over the row without an error, and 4 h of an
/// intact series were lost without a report. The compaction now compares each row it reads with its entry and writes
/// nothing: the day keeps every one of its blocks.
#[test]
fn a_day_read_through_an_entry_of_another_series_is_left_in_its_blocks() {
    let outcomes: Vec<_> = [("small", 1, 3), ("large", 30, 20)]
        .into_iter()
        .map(|(name, days, count)| {
            let (dir, ids) =
                series_entry_flipped(&format!("compact-r2e-series-{name}"), days, count);
            let conn =
                crate::db::open(&dir.join("perfy.db"), crate::db::Access::ReadWrite).expect("open");
            let today = ts(BASE + days * DAY);
            let report = compact_days(&conn, today, ts(0))
                .map(|r| (r.group_days, r.corrupt.len()))
                .map_err(|e| e.to_string());
            let blocks = sum(
                &conn,
                &format!(
                    "SELECT count(*) FROM raw_chunk NOT INDEXED WHERE block_start >= {}",
                    BASE + (days - 1) * DAY
                ),
            );
            (name, report, blocks == ids.len() as i64 * 6)
        })
        .collect();
    assert_eq!(
        outcomes,
        [("small", Ok((0, 0)), true), ("large", Ok((0, 0)), true)]
    );
}

/// Item 635 (finding keys-3 of its security review): a page of the unique index of `raw_chunk` that does not read, and
/// that holds other series than those compacted, leaves the compaction of the other groups' days going: a check of the
/// whole index before it must not stop it.
#[test]
fn an_index_page_that_does_not_read_leaves_the_compaction_of_the_others_going() {
    let dir = TestDir::new("compact-635-bad-page");
    let path = dir.join("perfy.db");
    let (w, series) = fixture(dir.path(), policy());
    no_flush(&w);
    let sample = ChunkSample {
        value: Some(1),
        flags: SampleFlags::NONE,
    };
    let group = GroupId(1);
    for block in 0..6 {
        let start = BASE + block * 4 * HOUR;
        let ticks: Vec<_> = (0..240).map(|i| ts(start + i * 60 * SECOND)).collect();
        let columns: Vec<_> = series[&group]
            .iter()
            .map(|id| (*id, vec![sample; 240]))
            .collect();
        let block = encode_block_from(group, ts(start), &ticks, columns).expect("block");
        insert_block(w.connection(), &block).expect("insert");
    }
    // Old chunks of a series after those of group 1, enough to fill the last leaf pages of the index.
    let last = series[&GroupId(2)].last().expect("series").0;
    w.connection()
        .execute_batch(&format!(
            "WITH RECURSIVE k(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM k WHERE i < 5000) \
             INSERT INTO raw_chunk (series, block_start, valid_count, data) \
             SELECT {last}, {BASE} - i * 14400000000, 0, x'00' FROM k"
        ))
        .expect("old chunks");
    drop(w);
    crate::testutil::break_last_leaf(&path, "sqlite_autoindex_raw_chunk_1");
    let conn = crate::db::open(&path, crate::db::Access::ReadWrite).expect("open");
    let walk = conn
        .query_row(
            "SELECT count(series + block_start) FROM raw_chunk",
            [],
            |r| r.get::<_, i64>(0),
        )
        .is_err();
    let report = compact_days(&conn, ts(BASE + DAY), ts(0)).map(|r| r.group_days);
    assert_eq!((walk, report.map_err(|e| e.to_string())), (true, Ok(1)));
}
