//! The records of Now's tiles (DEC-251): the highest minute is a 1-minute mean that one second cannot set, the sum of
//! a group minute by minute, read from the minute rollups (stored or computed), since the component's last change, on
//! at most the last 366 days.

use super::*;
use crate::event::{self, Event};
use crate::rollup::{Rollup, RollupParams, RollupRow};
use crate::testutil::{BASE, DAY, HOUR, SECOND, fixture, frame, no_flush, ts};
use crate::writer::{StagePolicy, Writer};
use perfy_model::frame::{GroupId, SampleFlags};
use perfy_model::inventory::{ADAPTER_FIELDS, DRIVE_FIELDS, PROCESSOR_GPU_FIELDS};
use perfy_testkit::TestDir;

const MINUTE: i64 = 60 * SECOND;

fn policy() -> StagePolicy {
    StagePolicy {
        interval_us: HOUR,
        ..StagePolicy::default()
    }
}

/// Feeds the 1 Hz series `ids` of group 1 from `from` for `seconds`, with the values `value(series index, second)`
/// (`None`: no sample).
fn feed(
    w: &mut Writer,
    ids: &[SeriesId],
    from: i64,
    seconds: i64,
    value: impl Fn(usize, i64) -> Option<f64>,
) {
    for n in 0..seconds {
        let samples: Vec<_> = ids
            .iter()
            .enumerate()
            .filter_map(|(i, id)| value(i, n).map(|v| (*id, Some(v), SampleFlags::NONE)))
            .collect();
        if !samples.is_empty() {
            w.accept(&frame(GroupId(1), from + n * SECOND, &samples))
                .expect("accept");
        }
    }
}

fn record(w: &Writer, ids: &[SeriesId], from: i64, to: i64) -> Option<MinuteRecord> {
    minute_record(
        w.connection(),
        Some(w.block()),
        &SnapshotMemo::default(),
        ids,
        ts(from),
        ts(to),
    )
    .expect("record")
}

/// A one-second burst weighs one second of its minute's mean, and a sample alone in its minute (half a minute not
/// covered) is no minute at all: neither sets the record, before and after the daily job stores the rollups.
#[test]
fn a_one_second_burst_does_not_set_the_record() {
    let dir = TestDir::new("record-burst");
    let (mut w, series) = fixture(dir.path(), policy());
    no_flush(&w);
    let s = series[&GroupId(1)][0];
    let start = BASE + HOUR;
    // 20 minutes at 10, with one second at 10 000 in minute 7.
    feed(&mut w, &[s], start, 20 * 60, |_, n| {
        Some(if n == 7 * 60 + 5 { 10_000.0 } else { 10.0 })
    });
    // One sample alone in its minute, an hour later.
    feed(&mut w, &[s], start + HOUR, 1, |_, _| Some(50_000.0));
    let expected = MinuteRecord {
        at: ts(start + 7 * MINUTE),
        mean: (59.0 * 10.0 + 10_000.0) / 60.0,
    };
    let before = record(&w, &[s], BASE, BASE + 3 * HOUR);
    assert_eq!(before, Some(expected));
    w.run_daily(
        ts(BASE + DAY + 5 * MINUTE),
        &crate::jobs::JobPolicy::default(),
    )
    .expect("daily job");
    assert_eq!(
        record(&w, &[s], BASE, BASE + 3 * HOUR),
        before,
        "the stored rollups give the same minute"
    );
}

/// A minute counts from half a minute of samples: 30 one-second samples do, 29 do not.
#[test]
fn a_minute_needs_half_a_minute_of_samples() {
    let dir = TestDir::new("record-cover");
    let (mut w, series) = fixture(dir.path(), policy());
    no_flush(&w);
    let s = series[&GroupId(1)][0];
    feed(&mut w, &[s], BASE + HOUR, 29, |_, _| Some(500.0));
    feed(&mut w, &[s], BASE + 2 * HOUR, 30, |_, _| Some(100.0));
    let r = record(&w, &[s], BASE, BASE + 3 * HOUR).expect("a record");
    assert_eq!((r.at, r.mean), (ts(BASE + 2 * HOUR), 100.0));
}

/// The series of a group are added minute by minute: two series busy in different minutes give the highest sum of
/// one minute, not the sum of their highest minutes.
#[test]
fn a_group_is_summed_minute_by_minute() {
    let dir = TestDir::new("record-sum");
    let (mut w, series) = fixture(dir.path(), policy());
    no_flush(&w);
    let ids = [series[&GroupId(1)][0], series[&GroupId(1)][1]];
    feed(&mut w, &ids, BASE + HOUR, 10 * 60, |i, n| {
        let busy = if i == 0 { 3 } else { 8 };
        Some(if n / 60 == busy { 100.0 } else { 10.0 })
    });
    let r = record(&w, &ids, BASE, BASE + 2 * HOUR).expect("a record");
    assert_eq!(r.mean, 110.0);
    assert_eq!(
        r.at,
        ts(BASE + HOUR + 3 * MINUTE),
        "ties keep the earlier minute"
    );
}

/// A minute that starts before `from` holds data from before it: it is left out, as are minutes outside the range.
#[test]
fn only_the_minutes_that_start_within_the_range_count() {
    let dir = TestDir::new("record-range");
    let (mut w, series) = fixture(dir.path(), policy());
    no_flush(&w);
    let s = series[&GroupId(1)][0];
    feed(&mut w, &[s], BASE + HOUR, 3 * 60, |_, n| {
        Some(if n / 60 == 0 { 900.0 } else { 20.0 })
    });
    let r = record(&w, &[s], BASE + HOUR + 30 * SECOND, BASE + 2 * HOUR).expect("a record");
    assert_eq!((r.at, r.mean), (ts(BASE + HOUR + MINUTE), 20.0));
    assert_eq!(record(&w, &[s], BASE, BASE + HOUR), None, "no data before");
    assert_eq!(record(&w, &[], BASE, BASE + 2 * HOUR), None, "no series");
    assert_eq!(
        record(&w, &[s], BASE + 2 * HOUR, BASE + HOUR),
        None,
        "empty range"
    );
}

fn change(w: &Writer, at: i64, key: &str) {
    event::insert(
        w.connection(),
        &Event::InventoryChange {
            ts: ts(at),
            key: key.to_owned(),
            old: Some("a".to_owned()),
            new: Some("b".to_owned()),
        },
    )
    .expect("event");
}

/// Each set of fields gets the time of its newest change at or before `at`: a change of another set, of a key that
/// is not a field of the set (a drive's volume letters, an adapter's alias) or after `at` does not count, and a row
/// that does not decode is skipped.
#[test]
fn each_component_gets_its_newest_change() {
    let dir = TestDir::new("record-changes");
    let (w, _) = fixture(dir.path(), policy());
    no_flush(&w);
    change(&w, BASE + HOUR, "disk.0.model");
    change(&w, BASE + 2 * HOUR, "net.1.entity");
    change(&w, BASE + 3 * HOUR, "disk.0.volumes");
    change(&w, BASE + 4 * HOUR, "net.1.alias");
    change(&w, BASE + 5 * HOUR, "disk.1.class");
    w.connection()
        .execute(
            "INSERT INTO event (ts, kind, data) VALUES (?1, ?2, x'ff')",
            (BASE + 6 * HOUR, EventKind::InventoryChange as i64),
        )
        .expect("garbage row");
    let sets: [&[&str]; 3] = [&DRIVE_FIELDS, &ADAPTER_FIELDS, &PROCESSOR_GPU_FIELDS];
    let at = |t: i64| last_changes(w.connection(), &sets, ts(t)).expect("changes");
    assert_eq!(
        at(BASE + DAY),
        [Some(ts(BASE + 5 * HOUR)), Some(ts(BASE + 2 * HOUR)), None]
    );
    assert_eq!(
        at(BASE + 4 * HOUR),
        [Some(ts(BASE + HOUR)), Some(ts(BASE + 2 * HOUR)), None],
        "a change after `at` does not count"
    );
    assert_eq!(at(BASE), [None, None, None]);
    assert!(
        last_changes(w.connection(), &[], ts(BASE + DAY))
            .expect("none")
            .is_empty()
    );
}

/// DEC-251: the record starts again after a change of its component, and only of its component.
#[test]
fn the_record_starts_again_after_a_change_of_its_component() {
    let dir = TestDir::new("record-reset");
    let (mut w, series) = fixture(dir.path(), policy());
    no_flush(&w);
    let s = series[&GroupId(1)][0];
    // 1 000 for ten minutes, then 50 for ten minutes; the drive changed between them.
    feed(&mut w, &[s], BASE + HOUR, 20 * 60, |_, n| {
        Some(if n < 600 { 1000.0 } else { 50.0 })
    });
    let now = ts(BASE + 2 * HOUR);
    let since =
        |w: &Writer| last_changes(w.connection(), &[&DRIVE_FIELDS], now).expect("changes")[0];
    let from = |w: &Writer| since(w).unwrap_or(ts(BASE));
    assert_eq!(
        record(&w, &[s], from(&w).micros(), now.micros()).map(|r| r.mean),
        Some(1000.0),
        "no change: the whole history"
    );
    change(&w, BASE + HOUR + 10 * MINUTE, "gpu.0.device");
    assert_eq!(
        record(&w, &[s], from(&w).micros(), now.micros()).map(|r| r.mean),
        Some(1000.0),
        "another component's change"
    );
    change(&w, BASE + HOUR + 10 * MINUTE, "disk.count");
    assert_eq!(since(&w), Some(ts(BASE + HOUR + 10 * MINUTE)));
    assert_eq!(
        record(&w, &[s], from(&w).micros(), now.micros()).map(|r| r.mean),
        Some(50.0),
        "the drives changed: only what came after"
    );
}

/// A day of minute rollups at `value` for `series`.
fn constant_day(value: i64) -> Rollup {
    Rollup {
        level: Level::L1,
        params: RollupParams::default(),
        rows: vec![
            RollupRow {
                count: 60,
                min: value,
                max: value,
                sum: i128::from(value) * 60,
                p95: value,
                n_hot: 0,
                hist: Vec::new(),
            };
            Level::L1.rows()
        ],
    }
}

/// Bounded on a large store: of 800 days of minute rollups, only the last 366 before the end are read, so a higher
/// minute 400 days ago is not the record; and a job whose caller gave up stops at its next day.
#[test]
fn a_long_history_is_read_for_its_last_366_days_only() {
    let dir = TestDir::new("record-long");
    let (w, series) = fixture(dir.path(), policy());
    no_flush(&w);
    let ids = [series[&GroupId(1)][0], series[&GroupId(1)][1]];
    let first = BASE - 800 * DAY;
    for d in 0..800 {
        let day = first + d * DAY;
        let value = if d == 400 { 5000 } else { 7 + d % 3 };
        for id in ids {
            crate::rollup::store(w.connection(), id, ts(day), &constant_day(value))
                .expect("rollup");
        }
    }
    w.connection()
        .execute(
            "INSERT INTO job_state (name, done_until) VALUES (?1, ?2) \
             ON CONFLICT (name) DO UPDATE SET done_until = excluded.done_until",
            (crate::jobs::ROLLUP_KEY, BASE),
        )
        .expect("rollup mark");
    let r = record(&w, &ids, first, BASE).expect("a record");
    // The highest of the last 366 days: 9 per series.
    assert_eq!(r.mean, 18.0);
    assert!(r.at.micros() >= BASE - MAX_SPAN_US, "{r:?}");
    let job = crate::interrupt::Interrupt::new();
    job.interrupt();
    let stopped = crate::interrupt::scope(&job, || {
        minute_record(
            w.connection(),
            Some(w.block()),
            &SnapshotMemo::default(),
            &ids,
            ts(first),
            ts(BASE),
        )
    });
    match stopped {
        Err(QueryError::Sqlite(e)) => assert!(crate::interrupt::is_interrupt(&e), "{e}"),
        other => panic!("not interrupted: {other:?}"),
    }
}

/// Ranges outside 2000-2200 are refused before any read, and an unknown series is an error, not a panic.
#[test]
fn bad_ranges_and_unknown_series_are_errors() {
    let dir = TestDir::new("record-bad");
    let (w, series) = fixture(dir.path(), policy());
    no_flush(&w);
    let s = series[&GroupId(1)][0];
    let memo = SnapshotMemo::default();
    let read = |ids: &[SeriesId], from: Timestamp, to: Timestamp| {
        minute_record(w.connection(), Some(w.block()), &memo, ids, from, to)
    };
    assert!(matches!(
        read(&[s], Timestamp::from_micros(i64::MIN), ts(BASE)),
        Err(QueryError::Range { .. })
    ));
    assert!(matches!(
        read(&[s], ts(BASE), Timestamp::from_micros(i64::MAX)),
        Err(QueryError::Range { .. })
    ));
    assert!(matches!(
        read(&[SeriesId(999_999)], ts(BASE), ts(BASE + HOUR)),
        Err(QueryError::Read(_))
    ));
}

/// Inserts `n` event rows of `kind` from `from` (µs), one every `step` µs, with a payload `data` (rows of a kind other
/// than an inventory change are never decoded by [`last_changes`]).
fn rows(conn: &rusqlite::Connection, kind: i64, (from, step): (i64, i64), n: i64, data: &[u8]) {
    let tx = conn.unchecked_transaction().expect("transaction");
    {
        let mut st = tx
            .prepare("INSERT INTO event (ts, kind, data) VALUES (?1, ?2, ?3)")
            .expect("insert");
        for i in 0..n {
            st.execute((from + i * step, kind, data)).expect("row");
        }
    }
    tx.commit().expect("commit");
}

const MARK: i64 = EventKind::Mark as i64;

/// R479-F1: a change older than the 366 days a record reads is no change: the record would start there anyway.
#[test]
fn only_the_changes_of_the_last_366_days_are_read() {
    let dir = TestDir::new("record-span");
    let (w, _) = fixture(dir.path(), policy());
    no_flush(&w);
    let now = BASE + 800 * DAY;
    change(&w, now - 400 * DAY, "disk.0.model");
    change(&w, now - 300 * DAY, "net.0.entity");
    let sets: [&[&str]; 2] = [&DRIVE_FIELDS, &ADAPTER_FIELDS];
    assert_eq!(
        last_changes(w.connection(), &sets, ts(now)).expect("changes"),
        [None, Some(ts(now - 300 * DAY))]
    );
}

/// R479-F4: a scan that reads its cap of rows (of any kind) gives each part it did not find the time of the oldest
/// row read; a part found within keeps its own time.
#[test]
fn a_scan_at_its_cap_dates_the_parts_it_did_not_find_at_the_oldest_row_read() {
    let dir = TestDir::new("record-cap");
    let (w, _) = fixture(dir.path(), policy());
    no_flush(&w);
    // A drive change, then ten marks one hour apart, then an adapter change among the newest rows.
    change(&w, BASE, "disk.0.model");
    rows(w.connection(), MARK, (BASE + HOUR, HOUR), 10, b"\x00");
    change(&w, BASE + 10 * HOUR + 30 * MINUTE, "net.0.kind");
    let sets: [&[&str]; 3] = [&DRIVE_FIELDS, &ADAPTER_FIELDS, &PROCESSOR_GPU_FIELDS];
    let at = ts(BASE + DAY);
    // Five rows: the adapter change and the marks of hours 10, 9, 8 and 7.
    assert_eq!(
        last_changes_within(w.connection(), &sets, at, 5).expect("changes"),
        [
            Some(ts(BASE + 7 * HOUR)),
            Some(ts(BASE + 10 * HOUR + 30 * MINUTE)),
            Some(ts(BASE + 7 * HOUR))
        ]
    );
    // With room for every row, the drive's own change and no processor change.
    assert_eq!(
        last_changes(w.connection(), &sets, at).expect("changes"),
        [
            Some(ts(BASE)),
            Some(ts(BASE + 10 * HOUR + 30 * MINUTE)),
            None
        ]
    );
}

/// Item 583 (BC-3570): a row the scan skips, here an inventory change that does not decode, counts against its cap like
/// a row it uses. The newest of three rows is such a change and the drive's change is the fourth: the cap of three
/// rows dates the drive at the oldest row read. Skipped uncounted, the scan would end below its cap and say that no
/// drive change exists in the 366 days, while the change past the cap was never read.
#[test]
fn a_row_the_change_scan_skips_counts_against_its_cap() {
    let dir = TestDir::new("record-cap-skipped");
    let (w, _) = fixture(dir.path(), policy());
    no_flush(&w);
    change(&w, BASE, "disk.0.model");
    rows(w.connection(), MARK, (BASE + HOUR, HOUR), 2, b"\x00");
    rows(
        w.connection(),
        EventKind::InventoryChange as i64,
        (BASE + 3 * HOUR, HOUR),
        1,
        b"\xff",
    );
    let sets: [&[&str]; 1] = [&DRIVE_FIELDS];
    let read = last_changes_read_within(w.connection(), &sets, ts(BASE + DAY), 3).expect("changes");
    assert_eq!((read.found, read.refused), (vec![Some(ts(BASE + HOUR))], 1));
}

/// R479-F4: a scan whose caller gave up stops with the interrupt error.
#[test]
fn an_interrupted_change_scan_stops() {
    let dir = TestDir::new("record-scan-interrupt");
    let (w, _) = fixture(dir.path(), policy());
    no_flush(&w);
    rows(w.connection(), MARK, (BASE, SECOND), 5000, b"\x00");
    let job = crate::interrupt::Interrupt::new();
    job.interrupt();
    let sets: [&[&str]; 1] = [&DRIVE_FIELDS];
    let r = crate::interrupt::scope(&job, || last_changes(w.connection(), &sets, ts(BASE + DAY)));
    match r {
        Err(e) => assert!(crate::interrupt::is_interrupt(&e), "{e}"),
        Ok(found) => panic!("not interrupted: {found:?}"),
    }
}

/// R479-F1: the scan walks the `event_ts` index backwards between both ends of its 366 days, with no sort (the former
/// statement had only the upper end, so it walked every event since the store began).
#[test]
fn the_change_scan_reads_the_time_index_newest_first() {
    let dir = TestDir::new("record-plan");
    let (w, _) = fixture(dir.path(), policy());
    no_flush(&w);
    let plan = crate::testutil::query_plan(w.connection(), CHANGES_SQL).join("\n");
    assert!(
        plan.contains("USING INDEX event_ts (ts>? AND ts<?)"),
        "{plan}"
    );
    assert!(!plan.contains("TEMP B-TREE"), "{plan}");
}

/// Median and p95 (nearest rank) of `times`, ms.
fn median_p95(mut times: Vec<std::time::Duration>) -> (f64, f64) {
    times.sort_unstable();
    let rank = |q: usize| times[((q * times.len()).div_ceil(100)).max(1) - 1];
    (rank(50).as_secs_f64() * 1e3, rank(95).as_secs_f64() * 1e3)
}

/// R479-F1 bench: two years of events at 2 000 a day (the notes' and marks' daily cap of two readers, with 20
/// inventory changes a day of the adapters only), for a part that never changed: the bounded scan against the former
/// statement, which filtered on `kind` without an index and walked every event row. Numbers only; an optimized build
/// gives the meaningful ones (bench_tests.rs).
#[test]
fn slow_bench_last_changes_on_two_years_of_events() {
    let dir = TestDir::new("record-bench-changes");
    let (w, _) = fixture(dir.path(), policy());
    no_flush(&w);
    let days = 731;
    let first = BASE;
    let per_day = 2_000;
    rows(
        w.connection(),
        MARK,
        (first, DAY / per_day),
        days * per_day,
        b"\x00\x01\x02\x03",
    );
    let net = Event::InventoryChange {
        ts: ts(first),
        key: "net.0.alias".to_owned(),
        old: Some("a".to_owned()),
        new: Some("b".to_owned()),
    }
    .payload();
    rows(
        w.connection(),
        EventKind::InventoryChange as i64,
        (first + 7, DAY / 20),
        days * 20,
        &net,
    );
    let now = ts(first + days * DAY);
    let sets: [&[&str]; 1] = [&DRIVE_FIELDS];
    let runs = 5;
    let bounded: Vec<_> = (0..runs)
        .map(|_| {
            let conn = crate::db::open(&dir.join("perfy.db"), crate::db::Access::ReadOnly)
                .expect("reader");
            let started = std::time::Instant::now();
            let found = last_changes(&conn, &sets, now).expect("changes");
            let took = started.elapsed();
            // The cap is reached within the 366 days: the drives are dated at the oldest row read.
            assert!(found[0].is_some_and(|t| t <= now), "{found:?}");
            took
        })
        .collect();
    let former: Vec<_> = (0..runs)
        .map(|_| {
            let conn = crate::db::open(&dir.join("perfy.db"), crate::db::Access::ReadOnly)
                .expect("reader");
            let started = std::time::Instant::now();
            let mut st = conn
                .prepare(
                    "SELECT ts, coalesce(data, x'') FROM event WHERE kind = ?1 AND ts <= ?2 \
                     ORDER BY ts DESC, id DESC LIMIT ?3",
                )
                .expect("former statement");
            let mut q = st
                .query((EventKind::InventoryChange as i64, now.micros(), 100_000i64))
                .expect("query");
            let mut n = 0u64;
            while q.next().expect("row").is_some() {
                n += 1;
            }
            assert!(n > 0);
            started.elapsed()
        })
        .collect();
    let (bm, bp) = median_p95(bounded);
    let (fm, fp) = median_p95(former);
    println!(
        "BENCH last_changes, {} events over {days} days, a part never changed ({runs} runs, {} build): bounded \
         median {bm:.1} ms, p95 {bp:.1} ms; former kind filter median {fm:.1} ms, p95 {fp:.1} ms",
        days * (per_day + 20),
        if cfg!(debug_assertions) {
            "debug"
        } else {
            "release"
        }
    );
}

/// A day of minute rollups of `series` with varied values (a realistic decode, not constant columns).
fn varied_day(seed: i64) -> Rollup {
    let rows = (0..Level::L1.rows() as i64)
        .map(|m| {
            let v = (seed * 7_919 + m * 104_729) % 1_000_000;
            let spread = (m * 31 + seed) % 5_000;
            RollupRow {
                count: 60,
                min: v,
                max: v + spread,
                sum: i128::from(v) * 60 + i128::from(spread) * 30,
                p95: v + spread,
                n_hot: 0,
                hist: Vec::new(),
            }
        })
        .collect();
    Rollup {
        level: Level::L1,
        params: RollupParams::default(),
        rows,
    }
}

/// R479-F2 bench: a request at its cap, 32 series of 367 days of stored minute rollups (11 744 day reads), each run
/// on a new connection and a new snapshot memo (no statement or page cache of an earlier run). Numbers only.
#[test]
fn slow_bench_records_at_the_cap() {
    let dir = TestDir::new("record-bench-cap");
    let (mut w, _) = fixture(dir.path(), policy());
    no_flush(&w);
    let ids: Vec<SeriesId> = (0..32)
        .map(|i| {
            w.register_series(
                &crate::testutil::desc(&format!("bench.s{i}"), 1.0),
                GroupId(1),
                ts(BASE),
            )
            .expect("series")
        })
        .collect();
    let days = 367;
    let first = BASE - (days - 1) * DAY;
    {
        let tx = w.connection().unchecked_transaction().expect("transaction");
        for (s, id) in ids.iter().enumerate() {
            for d in 0..days {
                crate::rollup::store(
                    &tx,
                    *id,
                    ts(first + d * DAY),
                    &varied_day(s as i64 * 1000 + d),
                )
                .expect("rollup");
            }
        }
        tx.execute(
            "INSERT INTO job_state (name, done_until) VALUES (?1, ?2) \
             ON CONFLICT (name) DO UPDATE SET done_until = excluded.done_until",
            (crate::jobs::ROLLUP_KEY, BASE + DAY),
        )
        .expect("rollup mark");
        tx.commit().expect("commit");
    }
    let runs = 5;
    let times: Vec<_> = (0..runs)
        .map(|_| {
            let conn = crate::db::open(&dir.join("perfy.db"), crate::db::Access::ReadOnly)
                .expect("reader");
            let started = std::time::Instant::now();
            let r = minute_record(
                &conn,
                None,
                &SnapshotMemo::default(),
                &ids,
                ts(first),
                ts(BASE + DAY),
            )
            .expect("record");
            let took = started.elapsed();
            assert!(r.is_some());
            took
        })
        .collect();
    let (m, p) = median_p95(times);
    // Where the time goes: the statement of each day read, prepared again, and the loads with their decode.
    let conn = crate::db::open(&dir.join("perfy.db"), crate::db::Access::ReadOnly).expect("reader");
    let reads = ids.len() as i64 * days;
    let started = std::time::Instant::now();
    for _ in 0..reads {
        drop(
            conn.prepare(
                "SELECT id, day, data FROM rollup WHERE level = ?1 AND series = ?2 AND day >= ?3 \
                 AND day < ?4 ORDER BY day",
            )
            .expect("statement"),
        );
    }
    let prepared = started.elapsed().as_secs_f64() * 1e3;
    let started = std::time::Instant::now();
    for id in &ids {
        for d in 0..days {
            let day = first + d * DAY;
            crate::rollup::load(&conn, *id, Level::L1, ts(day), ts(day + DAY)).expect("load");
        }
    }
    let loaded = started.elapsed().as_secs_f64() * 1e3;
    println!(
        "BENCH minute_record at the cap, 32 series x {days} days of stored rollups ({runs} runs, new connection \
         each, {} build): median {m:.0} ms, p95 {p:.0} ms; of which {reads} statements prepared {prepared:.0} ms, \
         {reads} loads with their decode {loaded:.0} ms",
        if cfg!(debug_assertions) {
            "debug"
        } else {
            "release"
        }
    );
}
