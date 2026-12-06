//! The records of Now's tiles (DEC-251): the highest minute is a 1-minute mean that one second cannot set, the sum of
//! a group minute by minute, read from the minute rollups (stored or computed), since the component's last change, on
//! at most the last 366 days.

use super::*;
use crate::event::{self, Event};
use crate::rollup::{Rollup, RollupParams, RollupRow};
use crate::testutil::{BASE, DAY, HOUR, SECOND, fixture, frame, ts};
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
