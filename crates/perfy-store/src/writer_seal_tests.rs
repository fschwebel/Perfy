//! Sealing through the writer: block boundaries, stage-row deletion, replay after a seal, daily blocks for
//! slow groups, overdue seals, and a property test against the naive oracle across restarts.

use crate::testutil::{
    BASE, DAY, HOUR, Oracle, SECOND, fixture, frame, no_flush, random_frame, spans_of, stored,
    stored_spans, ts,
};
use crate::writer::{StagePolicy, Writer};
use perfy_model::frame::{GroupId, SampleFlags};
use perfy_model::time::Timestamp;
use perfy_testkit::{TestDir, check};
use std::collections::BTreeMap;

const G1: GroupId = GroupId(1);
const G2: GroupId = GroupId(2);

fn count(w: &Writer, table: &str) -> i64 {
    w.connection()
        .query_row(&format!("SELECT count(*) FROM {table}"), [], |r| r.get(0))
        .expect("count")
}

fn open_ticks(w: &Writer, group: GroupId) -> Vec<Timestamp> {
    w.block()
        .group(group)
        .map(|(t, _)| t.to_vec())
        .unwrap_or_default()
}

#[test]
fn a_new_block_seals_the_previous_one_and_its_stage_rows() {
    let dir = TestDir::new("seal-boundary");
    let (mut w, series) = fixture(dir.path(), StagePolicy::default());
    no_flush(&w);
    let s = series[&G1][0];
    let boundary = BASE + 4 * HOUR;
    for i in -10..0 {
        let f = frame(
            G1,
            boundary + i * SECOND,
            &[(s, Some(i as f64), SampleFlags::NONE)],
        );
        assert!(w.accept(&f).expect("accept"));
    }
    assert_eq!(count(&w, "stage"), 1, "ticks -10..-5 staged");
    assert_eq!(count(&w, "raw_ticks"), 0);
    w.accept(&frame(G1, boundary, &[(s, Some(0.0), SampleFlags::NONE)]))
        .expect("accept");
    assert_eq!(count(&w, "raw_ticks"), 1);
    assert_eq!(count(&w, "raw_chunk"), 1);
    assert_eq!(count(&w, "stage"), 0, "the only stage row is sealed");
    assert_eq!(open_ticks(&w, G1), [ts(boundary)]);
    let (start, n): (i64, i64) = w
        .connection()
        .query_row("SELECT block_start, tick_count FROM raw_ticks", [], |r| {
            Ok((r.get(0)?, r.get(1)?))
        })
        .expect("row");
    assert_eq!((start, n), (BASE, 10));
    let (valid, min, max): (i64, i64, i64) = w
        .connection()
        .query_row(
            "SELECT valid_count, min_value, max_value FROM raw_chunk",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .expect("row");
    assert_eq!((valid, min, max), (10, -10, -1));
    let mark: i64 = w
        .connection()
        .query_row(
            "SELECT done_until FROM job_state WHERE name = 'seal/1'",
            [],
            |r| r.get(0),
        )
        .expect("mark");
    assert_eq!(mark, boundary);
    // A tick inside the sealed block is refused even though the open block is nearly empty.
    assert!(
        !w.accept(&frame(G1, boundary - SECOND, &[]))
            .expect("refused")
    );
}

#[test]
fn replay_after_a_seal_does_not_restore_sealed_samples() {
    let dir = TestDir::new("seal-replay");
    let boundary = BASE + 4 * HOUR;
    let before = {
        let (mut w, series) = fixture(dir.path(), StagePolicy::default());
        no_flush(&w);
        for i in -20..10 {
            let t = boundary + i * SECOND;
            w.accept(&frame(
                G1,
                t,
                &[(series[&G1][0], Some(i as f64), SampleFlags::NONE)],
            ))
            .expect("accept g1");
            if i % 2 == 0 {
                w.accept(&frame(
                    G2,
                    t,
                    &[(series[&G2][0], Some(1.0), SampleFlags::NONE)],
                ))
                .expect("accept g2");
            }
        }
        w.stage().expect("flush");
        assert_eq!(
            count(&w, "raw_ticks"),
            1,
            "group 1 sealed, group 2 (daily) not"
        );
        assert!(count(&w, "stage") > 0, "rows holding group 2 stay");
        stored(&w)
    };
    let (w, _) = fixture(dir.path(), StagePolicy::default());
    no_flush(&w);
    assert_eq!(stored(&w), before, "every sample exactly once after replay");
    assert_eq!(open_ticks(&w, G1).first(), Some(&ts(boundary)));
    assert_eq!(open_ticks(&w, G2).len(), 15);
    assert_eq!(count(&w, "raw_ticks"), 1, "replay does not seal again");
    drop(w);
    let (w, _) = fixture(dir.path(), StagePolicy::default());
    no_flush(&w);
    assert_eq!(stored(&w), before, "a second restart is idempotent");
}

#[test]
fn groups_slower_than_1_4_s_seal_daily() {
    let dir = TestDir::new("seal-daily");
    let (mut w, series) = fixture(dir.path(), StagePolicy::default());
    no_flush(&w);
    let s = series[&G2][0];
    for t in [BASE + 3 * HOUR, BASE + 5 * HOUR, BASE + 23 * HOUR] {
        w.accept(&frame(G2, t, &[(s, Some(1.0), SampleFlags::NONE)]))
            .expect("accept");
    }
    assert_eq!(
        count(&w, "raw_ticks"),
        0,
        "4 h boundaries do not seal a daily group"
    );
    w.accept(&frame(G2, BASE + DAY, &[(s, Some(2.0), SampleFlags::NONE)]))
        .expect("accept");
    let (start, n): (i64, i64) = w
        .connection()
        .query_row("SELECT block_start, tick_count FROM raw_ticks", [], |r| {
            Ok((r.get(0)?, r.get(1)?))
        })
        .expect("row");
    assert_eq!((start, n), (BASE, 3));
}

#[test]
fn overdue_blocks_are_sealed_and_a_gap_seals_every_earlier_block() {
    let dir = TestDir::new("seal-due");
    let (mut w, series) = fixture(dir.path(), StagePolicy::default());
    no_flush(&w);
    let s = series[&G1][0];
    w.accept(&frame(
        G1,
        BASE + HOUR,
        &[(s, Some(1.0), SampleFlags::NONE)],
    ))
    .expect("accept");
    w.accept(&frame(
        G1,
        BASE + 5 * HOUR,
        &[(s, Some(2.0), SampleFlags::NONE)],
    ))
    .expect("accept");
    assert_eq!(count(&w, "raw_ticks"), 1);
    assert_eq!(w.seal_due(ts(BASE + 7 * HOUR)).expect("not due"), 0);
    assert_eq!(w.seal_due(ts(BASE + 8 * HOUR)).expect("due"), 1);
    assert_eq!(count(&w, "raw_ticks"), 2);
    assert!(w.block().group_ids().is_empty());
    assert_eq!(count(&w, "stage"), 0);
    // The group's mark is now the start of the current block: older ticks are refused.
    assert!(!w.accept(&frame(G1, BASE + 6 * HOUR, &[])).expect("refused"));
    assert!(
        w.accept(&frame(G1, BASE + 8 * HOUR, &[]))
            .expect("accepted")
    );
    // A jump over several blocks seals the open block's block, and nothing for the empty blocks.
    w.accept(&frame(G1, BASE + 30 * HOUR, &[])).expect("accept");
    assert_eq!(count(&w, "raw_ticks"), 3);
}

/// Random frames over three groups (4 h and daily blocks, jumps over several blocks, stale ticks), with
/// clean restarts: the sealed rows plus the open block always equal the oracle, exactly once.
#[test]
fn sealed_rows_and_the_open_block_hold_every_accepted_sample_once() {
    check("writer-seal-oracle", 24, |rng, case| {
        let dir = TestDir::new("seal-oracle");
        let policy = StagePolicy {
            interval_us: [5, 30, 600][rng.below(3) as usize] * SECOND,
            max_pending_samples: 32_768,
            ..StagePolicy::default()
        };
        let (mut w, series) = fixture(dir.path(), policy);
        no_flush(&w);
        let mut oracle = Oracle::default();
        let mut clock: BTreeMap<GroupId, i64> = BTreeMap::new();
        let start = BASE + 4 * HOUR - rng.range_i64(0, 600) * SECOND;
        for step in 0..300 {
            let (g, period) = crate::testutil::GROUPS[rng.below(3) as usize];
            let group = GroupId(g);
            let last = clock.entry(group).or_insert(start);
            let tick = if rng.chance(0.03) {
                *last - rng.range_i64(0, 5) * period
            } else if rng.chance(0.02) {
                *last + rng.range_i64(1, 40) * HOUR
            } else {
                *last + period
            };
            *last = (*last).max(tick);
            let f = random_frame(rng, group, tick, &series[&group]);
            let expected = oracle.accept(&f);
            let accepted = w.accept(&f).map_err(|e| e.to_string())?;
            if accepted != expected {
                return Err(format!(
                    "step {step}: accepted {accepted}, oracle {expected}"
                ));
            }
            if rng.chance(0.03) {
                w.stage().map_err(|e| e.to_string())?;
                drop(w);
                w = fixture(dir.path(), policy).0;
                no_flush(&w);
            }
        }
        if stored(&w) != oracle.data {
            return Err(format!("case {case}: store differs from the oracle"));
        }
        w.stage().map_err(|e| e.to_string())?;
        drop(w);
        let (w, _) = fixture(dir.path(), policy);
        no_flush(&w);
        if stored(&w) != oracle.data {
            return Err(format!(
                "case {case}: store differs after the final restart"
            ));
        }
        if stored_spans(w.connection()) != spans_of(&oracle.data) {
            return Err(format!("case {case}: series spans differ from the oracle"));
        }
        Ok(())
    });
}

/// A seal of samples that were never staged fills the series spans in its own transaction; the pending
/// tick of the new block does not count until it is committed.
#[test]
fn a_seal_fills_the_spans_of_unstaged_samples() {
    let dir = TestDir::new("seal-spans");
    let policy = StagePolicy {
        interval_us: i64::MAX,
        ..StagePolicy::default()
    };
    let (mut w, series) = fixture(dir.path(), policy);
    no_flush(&w);
    let (a, b) = (series[&G1][0], series[&G1][1]);
    let boundary = BASE + 4 * HOUR;
    for i in (1..=3).rev() {
        let f = frame(
            G1,
            boundary - i * SECOND,
            &[(a, Some(1.0), SampleFlags::NONE)],
        );
        assert!(w.accept(&f).expect("accept"));
    }
    assert_eq!(count(&w, "stage"), 0);
    w.accept(&frame(
        G1,
        boundary,
        &[
            (a, Some(2.0), SampleFlags::NONE),
            (b, None, SampleFlags::STALE),
        ],
    ))
    .expect("accept");
    let spans = stored_spans(w.connection());
    assert_eq!(
        spans.get(&a),
        Some(&(ts(boundary - 3 * SECOND), ts(boundary - SECOND)))
    );
    assert_eq!(spans.get(&b), None, "the pending tick is not committed");
    w.stage().expect("flush");
    let spans = stored_spans(w.connection());
    assert_eq!(
        spans.get(&a),
        Some(&(ts(boundary - 3 * SECOND), ts(boundary)))
    );
    assert_eq!(
        spans.get(&b),
        Some(&(ts(boundary), ts(boundary))),
        "a flagged invalid sample counts"
    );
}

/// A seal stores the span of each series from the samples it seals (P-F19 of the 0.2.4 audit: read off the
/// columns as they are decoded for the encoder). Hourly ticks of one block, never staged: series `a` has no
/// sample at the first and the last tick of the block, series `b` only at those two, series `c` none. The
/// first tick of the next block seals the block: each span is the first and the last sealed sample of its
/// series, not the tick that follows; the flush of that tick then extends the spans.
#[test]
fn a_seal_stores_the_spans_of_the_samples_it_seals() {
    let dir = TestDir::new("seal-spans");
    let policy = StagePolicy {
        interval_us: i64::MAX,
        ..StagePolicy::default()
    };
    let (mut w, series) = fixture(dir.path(), policy);
    no_flush(&w);
    let (a, b, c) = (series[&G1][0], series[&G1][1], series[&G1][2]);
    let set = |s| (s, Some(1.0), SampleFlags::NONE);
    for h in 0..4 {
        let samples = match h {
            0 | 3 => vec![set(b)],
            _ => vec![set(a)],
        };
        w.accept(&frame(G1, BASE + h * HOUR, &samples))
            .expect("accept");
    }
    assert!(stored_spans(w.connection()).is_empty(), "nothing committed");
    w.accept(&frame(G1, BASE + 4 * HOUR, &[set(a), set(b)]))
        .expect("accept");
    assert_eq!(count(&w, "raw_ticks"), 1, "the block is sealed");
    let hours = |w: &Writer| -> BTreeMap<_, _> {
        stored_spans(w.connection())
            .into_iter()
            .map(|(id, (first, last))| {
                (
                    id,
                    (
                        (first.micros() - BASE) / HOUR,
                        (last.micros() - BASE) / HOUR,
                    ),
                )
            })
            .collect()
    };
    assert_eq!(hours(&w), BTreeMap::from([(a, (1, 2)), (b, (0, 3))]));
    assert_eq!(w.series_span(c), crate::catalogue::SeriesSpan::default());
    w.stage().expect("flush");
    assert_eq!(hours(&w), BTreeMap::from([(a, (1, 4)), (b, (0, 4))]));
    assert_eq!(stored_spans(w.connection()), spans_of(&stored(&w)));
}

/// A damage of [`damaged_start`]: the table, the definition pair of `testutil::loosened` and the statement.
type StartDamage<'a> = (&'a str, (&'a str, &'a str), String);

/// A real such as one flipped bit of the serial type of a stored time gives (6 to 7: the 8 bytes of about 1.79e15 µs
/// read as a double of about 8.8e-309).
const FLIPPED_TIME: &str = "8.84e-309";

/// Item 635 (BC-3804, BC-3426), review start-1: the store of [`replay_after_a_seal_does_not_restore_sealed_samples`]
/// (group 1 sealed up to `BASE + 4 h`, stage rows that hold group 1's sealed ticks and group 2's open ones), closed,
/// then `damage` (each statement through `testutil::loosened` on its table: SQLite checks the types of a STRICT table
/// on write only), then the writer's start. Returns what the store held before the damage, the started writer (or the
/// start's error) and the folder.
fn damaged_start(
    name: &str,
    damage: &[StartDamage<'_>],
) -> (crate::testutil::Stored, Started, TestDir) {
    let (before, dir) = damaged_store(name, damage);
    let started = start(&dir);
    (before, started, dir)
}

/// The writer's start on the store of `dir`, or what its panic said.
type Started = Result<
    (
        Writer,
        BTreeMap<GroupId, Vec<perfy_model::identity::SeriesId>>,
    ),
    String,
>;

/// The writer's start ([`fixture`]: `Writer::resume`, then the registration of the groups and series).
fn start(dir: &TestDir) -> Started {
    std::panic::catch_unwind(|| {
        let (w, series) = fixture(dir.path(), StagePolicy::default());
        no_flush(&w);
        (w, series)
    })
    .map_err(|e| {
        e.downcast_ref::<String>()
            .cloned()
            .unwrap_or_else(|| "the start panicked".to_owned())
    })
}

/// The store of [`damaged_start`], closed and damaged, and what it held before the damage.
fn damaged_store(name: &str, damage: &[StartDamage<'_>]) -> (crate::testutil::Stored, TestDir) {
    let dir = TestDir::new(name);
    let boundary = BASE + 4 * HOUR;
    let before = {
        let (mut w, series) = fixture(dir.path(), StagePolicy::default());
        no_flush(&w);
        for i in -20..10 {
            let t = boundary + i * SECOND;
            w.accept(&frame(
                G1,
                t,
                &[(series[&G1][0], Some(i as f64), SampleFlags::NONE)],
            ))
            .expect("accept g1");
            if i % 2 == 0 {
                w.accept(&frame(
                    G2,
                    t,
                    &[(series[&G2][0], Some(1.0), SampleFlags::NONE)],
                ))
                .expect("accept g2");
            }
        }
        w.stage().expect("flush");
        assert!(count(&w, "stage") > 1, "rows holding group 2 stay");
        stored(&w)
    };
    let path = dir.join("perfy.db");
    for (table, pair, sql) in damage {
        assert!(
            crate::testutil::loosened(&path, table, *pair, sql) > 0,
            "{sql}"
        );
    }
    (before, dir)
}

/// Whether the writer refuses a late tick of group 1 inside its sealed block (one second before `BASE + 4 h`), and
/// whether it holds what the store held before the damage.
fn after_start(w: &mut Writer, before: &crate::testutil::Stored) -> (bool, bool) {
    let equal = stored(w) == *before;
    let late = frame(G1, BASE + 4 * HOUR - SECOND, &[]);
    (!w.accept(&late).expect("accept"), equal)
}

/// Item 635 (BC-3804), review start-1: group 1's sealed-until mark stored as a real (a flipped serial-type bit) and
/// as a text. Read with `get::<i64>` by `seal::sealed_until`, it failed `Writer::resume` at every start, so the
/// service did not start. The mark is now derived from the group's stored blocks: `BASE + 4 h`, the end of the
/// sealed block. A reader that rebuilds the open block from the stage rows before the start (`reader::
/// open_block_from_stage`) therefore leaves out group 1's sealed ticks that the stage rows still hold (a mark of 0
/// would restore them, and the reads would give those samples twice); the start then holds what the store held, and
/// a late tick inside the sealed block is still refused. Review 635-tests-1: the next seal then seals the block
/// `[BASE + 4 h, BASE + 8 h)` and stores its mark as an integer (`seal::set_sealed_until` replaces a mark that is
/// not an integer, where `max` kept the text: the seal was undone and the group's open block grew for good).
#[test]
fn a_seal_mark_that_is_not_an_integer_is_derived_from_the_stored_blocks() {
    let pair = ("name TEXT PRIMARY KEY", "name TEXT PRIMARY KEY");
    let results: Vec<_> = [FLIPPED_TIME, "'damaged'"]
        .into_iter()
        .enumerate()
        .map(|(k, value)| {
            let sql = format!("UPDATE job_state SET done_until = {value} WHERE name = 'seal/1'");
            let (before, dir) =
                damaged_store(&format!("seal-635-mark-{k}"), &[("job_state", pair, sql)]);
            let conn = rusqlite::Connection::open(dir.join("perfy.db")).expect("open");
            let mark = crate::seal::sealed_until(&conn, G1).expect("mark");
            let replay = crate::reader::open_block_from_stage(&conn).expect("replay");
            let first = replay
                .block
                .group(G1)
                .and_then(|(ticks, _)| ticks.first().copied());
            drop(conn);
            start(&dir).map(|(mut w, series)| {
                let late = after_start(&mut w, &before);
                (mark, first, late, seal_after_start(&mut w, &series))
            })
        })
        .collect();
    let boundary = Some(ts(BASE + 4 * HOUR));
    let sealed = ("integer".to_owned(), BASE + 8 * HOUR, 1);
    let derived = Ok((boundary, boundary, (true, true), sealed));
    assert_eq!(results, vec![derived.clone(), derived]);
}

/// A tick of group 1 past `BASE + 8 h`, staged: the stored mark's type and value, and the number of group 1's ticks
/// blocks that start at `BASE + 4 h`.
fn seal_after_start(
    w: &mut Writer,
    series: &BTreeMap<GroupId, Vec<perfy_model::identity::SeriesId>>,
) -> (String, i64, i64) {
    let t = BASE + 8 * HOUR + SECOND;
    w.accept(&frame(
        G1,
        t,
        &[(series[&G1][0], Some(1.0), SampleFlags::NONE)],
    ))
    .expect("accept");
    w.stage().expect("stage");
    let conn = w.connection();
    let (kind, mark) = conn
        .query_row(
            "SELECT typeof(done_until), CAST(done_until AS INTEGER) FROM job_state WHERE name = 'seal/1'",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .expect("mark");
    let blocks = conn
        .query_row(
            "SELECT count(*) FROM raw_ticks WHERE sample_group = 1 AND block_start = ?1",
            [BASE + 4 * HOUR],
            |r| r.get(0),
        )
        .expect("blocks");
    (kind, mark, blocks)
}

/// Item 635 (BC-3804), review 635-tests-3: a group whose latest stored block is a compacted day (one ticks row at
/// midnight that holds the whole day's ticks, here a tick a minute from `BASE` to `BASE + 12 h`) and whose mark is
/// not an integer gets the end of the 4 h block of the day's last tick as its derived mark (`BASE + 12 h`), not the
/// end of the block of the row's start (`BASE + 4 h`, before 8 h of ticks that row holds), so that a late tick
/// inside the compacted day is still refused instead of being sealed again into a block that overlaps the day.
#[test]
fn a_seal_mark_derived_after_a_compaction_covers_the_compacted_day() {
    let dir = TestDir::new("seal-635-mark-compacted");
    {
        let (mut w, series) = fixture(dir.path(), StagePolicy::default());
        no_flush(&w);
        for i in 0..12 * 60 {
            w.accept(&frame(
                G1,
                BASE + i * 60 * SECOND,
                &[(series[&G1][0], Some(1.0), SampleFlags::NONE)],
            ))
            .expect("accept");
        }
        w.accept(&frame(
            G1,
            BASE + DAY + HOUR,
            &[(series[&G1][0], Some(1.0), SampleFlags::NONE)],
        ))
        .expect("accept");
        w.stage().expect("stage");
        crate::jobs::run_daily(
            w.connection(),
            ts(BASE + 2 * DAY + HOUR),
            &crate::jobs::JobPolicy::default(),
        )
        .expect("daily job");
    }
    let path = dir.join("perfy.db");
    let blocks: Vec<i64> = {
        let conn = rusqlite::Connection::open(&path).expect("open");
        let mut st = conn
            .prepare(
                "SELECT block_start FROM raw_ticks WHERE sample_group = 1 ORDER BY block_start",
            )
            .expect("prepare");
        st.query_map([], |r| r.get(0))
            .expect("query")
            .collect::<Result<_, _>>()
            .expect("rows")
    };
    assert_eq!(blocks, vec![BASE], "the day is compacted into one row");
    let pair = ("name TEXT PRIMARY KEY", "name TEXT PRIMARY KEY");
    let sql = "UPDATE job_state SET done_until = 'damaged' WHERE name = 'seal/1'";
    assert_eq!(crate::testutil::loosened(&path, "job_state", pair, sql), 1);
    let conn = rusqlite::Connection::open(&path).expect("open");
    assert_eq!(
        crate::seal::sealed_until(&conn, G1).map_err(|e| e.to_string()),
        Ok(Some(ts(BASE + 12 * HOUR)))
    );
}

/// Item 635 (BC-3804), review start-1: a series' first time stored as a real and its last time as a text, the
/// writer epoch as a real that is not a whole number, and every entity's last sighting as a text. Read with
/// `get::<Option<i64>>` by `catalogue::load`, the times failed `Writer::resume`; `done_until + 1` on the epoch gave a
/// real, and `max(last_seen, ...)` at each series' registration kept the text, which the STRICT columns refused;
/// each kept the service from starting. The start now goes through with the store's samples, and the next stage
/// commit writes the series' times back as integers (`catalogue::extend_spans` replaces a time that is not an
/// integer, where `max` kept the text and the commit failed). Review 635-correctness-1: the first time is the start
/// of the series' earliest stored block (`BASE`, at or before its first tick `BASE + 4 h - 20 s`), not the floor of
/// the real (0, which `min` then kept for good), and the last time is the committed tick.
#[test]
fn damaged_series_times_and_epoch_leave_the_start_and_the_commits_going() {
    let series_pair = ("scale REAL NOT NULL", "scale REAL NOT NULL");
    let job_pair = ("name TEXT PRIMARY KEY", "name TEXT PRIMARY KEY");
    let times = format!(
        "UPDATE series SET first_ts = {FLIPPED_TIME}, last_ts = 'damaged' WHERE sample_group = 1"
    );
    let epoch = format!(
        "UPDATE job_state SET done_until = 1.5 WHERE name = '{}'",
        crate::writer::EPOCH_KEY
    );
    let entity_pair = ("first_seen INTEGER NOT NULL", "first_seen INTEGER NOT NULL");
    let seen = "UPDATE entity SET last_seen = 'damaged'".to_owned();
    let (before, started, _dir) = damaged_start(
        "seal-635-series",
        &[
            ("series", series_pair, times),
            ("job_state", job_pair, epoch),
            ("entity", entity_pair, seen),
        ],
    );
    let next = BASE + 4 * HOUR + 10 * SECOND;
    let result = started.and_then(|(mut w, series)| {
        let equal = stored(&w) == before;
        w.accept(&frame(
            G1,
            next,
            &[(series[&G1][0], Some(1.0), SampleFlags::NONE)],
        ))
        .map_err(|e| e.to_string())?;
        w.stage().map_err(|e| e.to_string())?;
        let times: (Option<i64>, Option<i64>) = w
            .connection()
            .query_row(
                "SELECT first_ts, last_ts FROM series WHERE id = ?1",
                [i64::from(series[&G1][0].0)],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .expect("times");
        Ok((equal, times))
    });
    assert_eq!(result, Ok((true, (Some(BASE), Some(next)))));
}

/// Item 635 (BC-3804, review 635-tests-2): the writer epoch stored as a real that is not a whole number reads as no
/// epoch (`writer::epoch`), so that a reader's shared open block is rebuilt, where `get::<Option<i64>>` failed every
/// reader's request that checks it.
#[test]
fn an_epoch_that_is_not_an_integer_reads_as_none() {
    let job_pair = ("name TEXT PRIMARY KEY", "name TEXT PRIMARY KEY");
    let epoch = format!(
        "UPDATE job_state SET done_until = 1.5 WHERE name = '{}'",
        crate::writer::EPOCH_KEY
    );
    let (_, dir) = damaged_store("seal-635-epoch", &[("job_state", job_pair, epoch)]);
    let conn = rusqlite::Connection::open(dir.join("perfy.db")).expect("open");
    assert_eq!(
        crate::writer::epoch(&conn).map_err(|e| e.to_string()),
        Ok(None)
    );
}

/// Item 635 (BC-3804, BC-3426), review start-1: the first stage row's start stored as a real (a flipped serial-type
/// bit) and the second row's data as a text (a blob whose serial type lost one bit). Read with `get::<i64>` and
/// `get::<Vec<u8>>` by `Writer::replay_stage`, either failed the start at every start, so the service did not start,
/// and the text failed every reader's rebuild of the open block (`reader::open_block_from_stage`). The reader now
/// counts the text row as a row that does not replay, as does a reader's shared open block (`SharedOpenBlock`, the
/// pipe requests' path; review 635-tests-2), and the start moves both rows to quarantine, as it moves such a row
/// already (the first at its end, `t1`, the second at its start), and goes on with the others.
#[test]
fn damaged_stage_rows_are_quarantined_at_the_start() {
    let pair = ("data BLOB NOT NULL", "data BLOB NOT NULL");
    let row = |n: usize| format!("(SELECT id FROM stage ORDER BY id LIMIT 1 OFFSET {n})");
    let first = format!("UPDATE stage SET t0 = {FLIPPED_TIME} WHERE id = {}", row(0));
    let second = format!(
        "UPDATE stage SET data = CAST(data AS TEXT) WHERE id = {}",
        row(1)
    );
    let (_, dir) = damaged_store(
        "seal-635-stage",
        &[("stage", pair, first), ("stage", pair, second)],
    );
    let conn = rusqlite::Connection::open(dir.join("perfy.db")).expect("open");
    // The first row's end and the second row's start, which the damage left.
    let time = |column: &str, n: usize| -> i64 {
        conn.query_row(
            &format!("SELECT {column} FROM stage WHERE id = {}", row(n)),
            [],
            |r| r.get(0),
        )
        .expect("time")
    };
    let expected = vec![
        (time("t1", 0), "a start that is not an integer".to_owned()),
        (time("t0", 1), "data that is no blob".to_owned()),
    ];
    let skipped = crate::reader::open_block_from_stage(&conn).map(|replay| replay.skipped);
    let shared = crate::shared_open::SharedOpenBlock::new()
        .read(&conn)
        .map(|read| read.skipped());
    drop(conn);
    let moved = start(&dir).map(|(w, _)| {
        let mut st = w
            .connection()
            .prepare("SELECT ts, reason FROM quarantine WHERE origin = 'stage' ORDER BY id")
            .expect("prepare");
        st.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
            .expect("query")
            .collect::<Result<Vec<(i64, String)>, _>>()
            .expect("rows")
    });
    assert_eq!(
        (
            skipped.map_err(|e| e.to_string()),
            shared.map_err(|e| e.to_string()),
            moved
        ),
        (Ok(1), Ok(1), Ok(expected))
    );
}
