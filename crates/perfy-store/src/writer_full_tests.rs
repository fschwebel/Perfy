//! Disk full (simulated with `PRAGMA max_page_count`) and quarantine of stage rows at startup.

use crate::chunk::ChunkSample;
use crate::event::{self, Event};
use crate::stage::{StageGroup, StageSeries, encode_stage};
use crate::testutil::{
    BASE, HOUR, Oracle, SECOND, fixture, no_flush, random_frame, spans_of, stored, stored_spans, ts,
};
use crate::writer::{StagePolicy, Writer, WriterError};
use perfy_model::frame::{GroupId, SampleFlags};
use perfy_model::identity::SeriesId;
use perfy_model::time::Timestamp;
use perfy_testkit::{Rng, TestDir};

const G1: GroupId = GroupId(1);

fn events(w: &Writer) -> Vec<Event> {
    event::load(w.connection())
        .expect("events")
        .into_iter()
        .collect::<Result<_, _>>()
        .expect("decode")
}

fn set_max_pages(w: &Writer, pages: i64) {
    w.connection()
        .pragma_update(None, "max_page_count", pages)
        .expect("max_page_count");
}

/// Limits the database to its current size.
fn fill_disk(w: &Writer) {
    let pages: i64 = w
        .connection()
        .pragma_query_value(None, "page_count", |r| r.get(0))
        .expect("page_count");
    set_max_pages(w, pages);
}

/// Feeds 1 Hz frames of group 1 from `*clock` on; returns how many were accepted. Accepted frames go to
/// the oracle.
fn feed(
    w: &mut Writer,
    rng: &mut Rng,
    oracle: &mut Oracle,
    series: &[SeriesId],
    clock: &mut i64,
    frames: usize,
) -> usize {
    let mut accepted = 0;
    for _ in 0..frames {
        *clock += SECOND;
        let f = random_frame(rng, G1, *clock, series);
        if w.accept(&f).expect("accept never fails on a full disk") {
            assert!(oracle.accept(&f));
            accepted += 1;
        }
    }
    accepted
}

/// Feeds frames until the writer reports a full disk.
fn feed_until_full(
    w: &mut Writer,
    rng: &mut Rng,
    oracle: &mut Oracle,
    series: &[SeriesId],
    clock: &mut i64,
) {
    for _ in 0..20_000 {
        feed(w, rng, oracle, series, clock, 1);
        if w.disk_full().is_some() {
            return;
        }
    }
    panic!("the database never reported SQLITE_FULL");
}

#[test]
fn a_full_disk_keeps_samples_in_memory_and_writing_resumes_when_space_returns() {
    let dir = TestDir::new("full-resume");
    let mut rng = Rng::new(11);
    let (mut w, series) = fixture(dir.path(), StagePolicy::default());
    no_flush(&w);
    let series = series[&G1].clone();
    let mut oracle = Oracle::default();
    let mut clock = BASE + 4 * HOUR - 600 * SECOND;
    feed(&mut w, &mut rng, &mut oracle, &series, &mut clock, 60);
    fill_disk(&w);
    feed_until_full(&mut w, &mut rng, &mut oracle, &series, &mut clock);
    let since = w.disk_full().expect("full").since;
    assert!(
        matches!(w.stage(), Err(WriterError::DiskFull)),
        "a flush is not acknowledged while the disk is full"
    );
    // Ten minutes more, across the 4 h block boundary: every frame is kept in memory.
    assert_eq!(
        feed(&mut w, &mut rng, &mut oracle, &series, &mut clock, 600),
        600
    );
    assert!(w.disk_full().is_some());
    assert_eq!(
        stored(&w),
        oracle.data,
        "nothing lost while the disk is full"
    );
    set_max_pages(&w, 1 << 30);
    feed(&mut w, &mut rng, &mut oracle, &series, &mut clock, 6);
    assert!(w.disk_full().is_none(), "writing resumed");
    assert_eq!(stored(&w), oracle.data);
    // Space can come back briefly while the database is at its limit (a seal frees stage pages), so
    // there may be several episodes; each records its range and no dropped frame.
    let episodes: Vec<(Timestamp, Timestamp, u64)> = events(&w)
        .into_iter()
        .filter_map(|e| match e {
            Event::DiskFull {
                ts,
                until,
                dropped_frames,
            } => Some((ts, until, dropped_frames)),
            _ => None,
        })
        .collect();
    assert!(!episodes.is_empty());
    assert!(episodes.iter().any(|(from, _, _)| *from == since));
    assert!(
        episodes
            .iter()
            .all(|(from, until, dropped)| from <= until && *dropped == 0)
    );
    assert!(
        episodes
            .last()
            .is_some_and(|(_, until, _)| *until > ts(BASE + 4 * HOUR)),
        "the last episode ends after the block boundary"
    );
    w.stage().expect("flush");
    drop(w);
    let (w, _) = fixture(dir.path(), StagePolicy::default());
    no_flush(&w);
    assert_eq!(
        stored(&w),
        oracle.data,
        "everything is durable after a restart"
    );
    assert_eq!(
        stored_spans(w.connection()),
        spans_of(&oracle.data),
        "the spans of the commits that failed are written by the later ones"
    );
}

#[test]
fn past_the_memory_bound_frames_are_dropped_and_counted() {
    let dir = TestDir::new("full-bound");
    let mut rng = Rng::new(12);
    let policy = StagePolicy {
        max_pending_while_full: 60,
        ..StagePolicy::default()
    };
    let (mut w, series) = fixture(dir.path(), policy);
    no_flush(&w);
    let series = series[&G1].clone();
    let mut oracle = Oracle::default();
    let mut clock = BASE + HOUR;
    feed(&mut w, &mut rng, &mut oracle, &series, &mut clock, 60);
    fill_disk(&w);
    feed_until_full(&mut w, &mut rng, &mut oracle, &series, &mut clock);
    let accepted = feed(&mut w, &mut rng, &mut oracle, &series, &mut clock, 200);
    assert!(accepted < 200, "the bound was reached");
    let dropped = w.disk_full().expect("full").dropped_frames;
    assert_eq!(dropped, 200 - accepted as u64);
    set_max_pages(&w, 1 << 30);
    // The retry waits one stage interval from the latest frame, also from a dropped one (BC-91: it was retried
    // at every frame once the bound was reached); the frames before it are still dropped.
    let resumed = feed(&mut w, &mut rng, &mut oracle, &series, &mut clock, 6);
    assert!(w.disk_full().is_none());
    let dropped = dropped + (6 - resumed) as u64;
    assert!(events(&w).iter().any(
        |e| matches!(e, Event::DiskFull { dropped_frames, .. } if *dropped_frames == dropped)
    ));
    assert_eq!(stored(&w), oracle.data, "accepted frames are all stored");
}

fn stage_ids(w: &Writer) -> Vec<(i64, i64, i64)> {
    let mut st = w
        .connection()
        .prepare("SELECT id, t0, t1 FROM stage ORDER BY id")
        .expect("prepare");
    st.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
        .expect("query")
        .collect::<Result<_, _>>()
        .expect("rows")
}

fn quarantined(w: &Writer) -> Vec<(String, i64, String)> {
    let mut st = w
        .connection()
        .prepare("SELECT origin, origin_id, reason FROM quarantine ORDER BY id")
        .expect("prepare");
    st.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
        .expect("query")
        .collect::<Result<_, _>>()
        .expect("rows")
}

/// A corrupt stage row and rows naming an unknown series or group are moved aside at startup; replay
/// continues with the other rows.
#[test]
fn undecodable_stage_rows_are_quarantined_and_startup_continues() {
    let dir = TestDir::new("quarantine-stage");
    let mut rng = Rng::new(13);
    let mut oracle = Oracle::default();
    let (bad_t0, bad_t1, bad_id) = {
        let (mut w, series) = fixture(dir.path(), StagePolicy::default());
        no_flush(&w);
        let mut clock = BASE + HOUR;
        feed(&mut w, &mut rng, &mut oracle, &series[&G1], &mut clock, 15);
        w.stage().expect("flush");
        let rows = stage_ids(&w);
        assert_eq!(rows.len(), 3);
        let (id, t0, t1) = rows[1];
        // Flip one bit in the middle row.
        let mut blob: Vec<u8> = w
            .connection()
            .query_row("SELECT data FROM stage WHERE id = ?1", [id], |r| r.get(0))
            .expect("blob");
        blob[7] ^= 1;
        w.connection()
            .execute("UPDATE stage SET data = ?1 WHERE id = ?2", (blob, id))
            .expect("corrupt");
        for (group, series) in [(G1, SeriesId(999)), (GroupId(77), SeriesId(1))] {
            let blob = encode_stage(&[StageGroup {
                group,
                ticks: vec![Timestamp::from_micros(clock + HOUR)],
                series: vec![StageSeries {
                    id: series,
                    samples: vec![ChunkSample {
                        value: Some(1),
                        flags: SampleFlags::NONE,
                    }],
                }],
                procs: Vec::new(),
            }])
            .expect("encode");
            w.connection()
                .execute(
                    "INSERT INTO stage (t0, t1, data) VALUES (?1, ?1, ?2)",
                    (clock + HOUR, blob),
                )
                .expect("insert");
        }
        (t0, t1, id)
    };
    let (w, _) = fixture(dir.path(), StagePolicy::default());
    no_flush(&w);
    let moved = quarantined(&w);
    assert_eq!(moved.len(), 3, "{moved:?}");
    assert_eq!((moved[0].0.as_str(), moved[0].1), ("stage", bad_id));
    assert!(moved[1].2.contains("999"), "{}", moved[1].2);
    assert!(moved[2].2.contains("77"), "{}", moved[2].2);
    assert_eq!(stage_ids(&w).len(), 2, "the good rows stay");
    let quarantine_events = events(&w)
        .iter()
        .filter(|e| matches!(e, Event::Quarantine { .. }))
        .count();
    assert_eq!(quarantine_events, 3);
    let mut expected = oracle.data.clone();
    if let Some(ticks) = expected.get_mut(&G1) {
        ticks.retain(|(t, _)| t.micros() < bad_t0 || t.micros() > bad_t1);
    }
    assert_eq!(stored(&w), expected, "the other rows are replayed");
}

/// Item 541 (BC-3327): the writer's start reads the stage rows one at a time. Six stage rows, four of them replaced by
/// damaged blobs of 1 MiB each (a stage row has no size cap): the start holds 1 MiB of stage blobs at most (the
/// largest row), not the 4 MiB and more of the sum; the damaged rows go to quarantine and the two good rows replay
/// as before.
#[test]
fn the_start_holds_one_stage_blob_at_a_time() {
    const DAMAGED: i64 = 1 << 20;
    let dir = TestDir::new("stage-one-at-a-time");
    let mut rng = Rng::new(41);
    let mut oracle = Oracle::default();
    let (rows, damaged) = {
        let (mut w, series) = fixture(dir.path(), StagePolicy::default());
        no_flush(&w);
        let mut clock = BASE + HOUR;
        feed(&mut w, &mut rng, &mut oracle, &series[&G1], &mut clock, 36);
        w.stage().expect("flush");
        let rows = stage_ids(&w);
        assert_eq!(rows.len(), 6);
        let damaged: Vec<_> = [0, 2, 3, 4].map(|i| rows[i]).to_vec();
        for (id, _, _) in &damaged {
            w.connection()
                .execute(
                    "UPDATE stage SET data = zeroblob(?1) WHERE id = ?2",
                    (DAMAGED, id),
                )
                .expect("damage");
        }
        (rows, damaged)
    };
    crate::capped::held::reset();
    let (w, _) = fixture(dir.path(), StagePolicy::default());
    no_flush(&w);
    let peak = crate::capped::held::peak();
    assert_eq!(
        peak, DAMAGED as usize,
        "the largest stage blob, not their sum"
    );
    let moved: Vec<i64> = quarantined(&w).iter().map(|q| q.1).collect();
    assert_eq!(moved, damaged.iter().map(|d| d.0).collect::<Vec<_>>());
    let kept: Vec<_> = [1, 5].map(|i| rows[i]).to_vec();
    assert_eq!(stage_ids(&w), kept);
    let mut expected = oracle.data.clone();
    if let Some(ticks) = expected.get_mut(&G1) {
        ticks.retain(|(t, _)| {
            kept.iter()
                .any(|(_, t0, t1)| (*t0..=*t1).contains(&t.micros()))
        });
    }
    assert_eq!(stored(&w), expected, "the good rows are replayed");
}

/// Item 541: the start does not skip the first row when its id is the lowest possible (a tampered table can number a
/// row so): that row is read and found damaged, and the others are replayed. It stays in the table: its number does
/// not fit its neighbour's (`stage_rows::number_fits`).
#[test]
fn a_stage_row_numbered_i64_min_is_read() {
    let dir = TestDir::new("stage-min-id");
    let mut rng = Rng::new(42);
    let mut oracle = Oracle::default();
    {
        let (mut w, series) = fixture(dir.path(), StagePolicy::default());
        no_flush(&w);
        let mut clock = BASE + HOUR;
        feed(&mut w, &mut rng, &mut oracle, &series[&G1], &mut clock, 10);
        w.stage().expect("flush");
        w.connection()
            .execute(
                "INSERT INTO stage (id, t0, t1, data) VALUES (?1, ?2, ?2, zeroblob(64))",
                (i64::MIN, clock),
            )
            .expect("insert");
    }
    let (w, _) = fixture(dir.path(), StagePolicy::default());
    no_flush(&w);
    let left = w.stage_rows_left().unwrap_or_default();
    assert!(left.contains(&format!("stage row {}", i64::MIN)), "{left}");
    assert_eq!(stored(&w), oracle.data, "the other rows are replayed");
}

/// T4-F04: a vacuum left pending is not attempted while the disk is full (it would fail at every pass), and
/// the first maintenance pass after commits succeed again finishes it.
#[test]
fn a_pending_vacuum_waits_while_the_disk_is_full() {
    let dir = TestDir::new("full-vacuum");
    let mut rng = Rng::new(12);
    let (mut w, series) = fixture(dir.path(), StagePolicy::default());
    no_flush(&w);
    let series = series[&G1].clone();
    let mut oracle = Oracle::default();
    w.connection()
        .execute_batch(
            "WITH RECURSIVE n(i) AS (SELECT 0 UNION ALL SELECT i + 1 FROM n WHERE i < 199) \
             INSERT INTO event (ts, kind, data) SELECT i, 99, zeroblob(2000) FROM n; DELETE FROM event;",
        )
        .expect("churn");
    let policy = crate::jobs::JobPolicy {
        vacuum_step_pages: 32,
        vacuum_budget_pages: 32,
        ..crate::jobs::JobPolicy::default()
    };
    let now = ts(BASE + 24 * HOUR + 6 * 60 * SECOND);
    let report = w.run_daily(now, &policy).expect("daily");
    assert_eq!((report.vacuumed_pages, w.vacuum_pending()), (32, true));
    let mut clock = BASE + 24 * HOUR + 7 * 60 * SECOND;
    fill_disk(&w);
    feed_until_full(&mut w, &mut rng, &mut oracle, &series, &mut clock);
    let free = crate::compact::free_pages(w.connection()).expect("free");
    assert_eq!(
        (
            w.continue_vacuum(now, &policy).expect("skipped"),
            w.vacuum_pending(),
            crate::compact::free_pages(w.connection()).expect("free")
        ),
        (0, true, free),
        "nothing is attempted while the disk is full"
    );
    set_max_pages(&w, 1 << 30);
    feed(&mut w, &mut rng, &mut oracle, &series, &mut clock, 6);
    w.stage().expect("space returned");
    assert!(w.disk_full().is_none());
    for _ in 0..100 {
        w.continue_vacuum(now, &policy).expect("vacuum");
    }
    assert_eq!(
        (
            crate::compact::free_pages(w.connection()).expect("free"),
            w.vacuum_pending(),
            crate::jobs::mark(w.connection(), crate::compact::VACUUM_KEY).expect("mark")
        ),
        (0, false, Some(ts(BASE + 24 * HOUR)))
    );
}
