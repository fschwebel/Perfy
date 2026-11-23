use super::*;
use crate::db::{self, Access};
use perfy_testkit::TestDir;

const HOUR: i64 = 3_600_000_000;
/// A UTC midnight (2026-11-01).
const D0: i64 = 1_793_491_200_000_000;

fn at(us: i64) -> Timestamp {
    Timestamp::from_micros(us)
}

fn store(name: &str) -> (TestDir, Connection) {
    let dir = TestDir::new(name);
    let conn = db::open(&dir.join("perfy.db"), Access::ReadWrite).expect("open");
    (dir, conn)
}

fn event(ts: i64, kind: u8, record: u64) -> EventRow {
    EventRow {
        ts: at(ts),
        kind,
        record,
    }
}

fn batch(events: Vec<EventRow>, from: i64, until: i64) -> Batch {
    Batch {
        events,
        from: at(from),
        until: at(until),
        position: None,
        restart: false,
    }
}

fn rows(conn: &Connection) -> i64 {
    conn.query_row("SELECT count(*) FROM system_event", [], |r| r.get(0))
        .expect("count")
}

/// An event read twice is stored once; a record ID used again with another time (a log cleared since) is another
/// event; the coverage keeps its earliest start and its latest end, and the position follows the last batch.
#[test]
fn each_event_is_stored_once_and_the_coverage_only_grows() {
    let (_dir, mut conn) = store("sysev-once");
    assert_eq!(reader_state(&conn).expect("state"), ReaderState::default());
    let first = Batch {
        position: Some(Position {
            record: 900,
            time: at(D0 + 5 * HOUR),
        }),
        ..batch(
            vec![event(D0 + HOUR, 4, 10), event(D0 + 2 * HOUR, 5, 11)],
            D0 - 30 * 24 * HOUR,
            D0 + 5 * HOUR,
        )
    };
    let stored = record(&mut conn, &first).expect("record");
    assert_eq!((stored.stored, stored.duplicates), (2, 0));
    let again = batch(
        vec![
            event(D0 + HOUR, 4, 10),
            event(D0 + 3 * HOUR, 4, 10),
            event(D0 + 4 * HOUR, 6, 12),
        ],
        D0,
        D0 + 4 * HOUR,
    );
    let stored = record(&mut conn, &again).expect("record");
    assert_eq!(
        (stored.stored, stored.duplicates, stored.refused),
        (2, 1, 0)
    );
    assert_eq!(rows(&conn), 4);
    assert_eq!(
        reader_state(&conn).expect("state"),
        ReaderState {
            from: Some(at(D0 - 30 * 24 * HOUR)),
            until: Some(at(D0 + 5 * HOUR)),
            position: Some(Position {
                record: 900,
                time: at(D0 + 5 * HOUR)
            }),
        }
    );
}

/// R412-F01: a batch that restarts the coverage replaces both marks, even with a later start and an earlier end than
/// the stored ones; the events stored before stay (an event read again is still stored once), and the window serves
/// the new coverage only. A later batch that continues it keeps its start again.
#[test]
fn a_restart_replaces_the_coverage() {
    let (_dir, mut conn) = store("sysev-restart");
    record(
        &mut conn,
        &batch(
            vec![event(D0 + HOUR, 5, 10)],
            D0 - 10 * 24 * HOUR,
            D0 + 5 * HOUR,
        ),
    )
    .expect("record");
    let restart = Batch {
        restart: true,
        ..batch(
            vec![event(D0 + 4 * HOUR, 4, 2)],
            D0 + 3 * HOUR,
            D0 + 4 * HOUR + 1,
        )
    };
    assert_eq!(record(&mut conn, &restart).expect("record").stored, 1);
    let state = reader_state(&conn).expect("state");
    assert_eq!(
        (state.from, state.until),
        (Some(at(D0 + 3 * HOUR)), Some(at(D0 + 4 * HOUR + 1)))
    );
    assert_eq!(rows(&conn), 2, "the event read before the restart is kept");
    let w = window(&conn, at(D0 - 30 * 24 * HOUR), at(D0 + 24 * HOUR))
        .expect("window")
        .expect("read");
    assert_eq!((w.from, w.to), (at(D0 + 3 * HOUR), at(D0 + 4 * HOUR + 1)));
    let kinds: Vec<(u8, u32)> = w.days.iter().map(|d| (d.kind, d.count)).collect();
    assert_eq!(
        kinds,
        [(4, 1)],
        "the stop error before the restart is outside"
    );
    record(&mut conn, &batch(Vec::new(), D0 + 2 * HOUR, D0 + 6 * HOUR)).expect("record");
    let state = reader_state(&conn).expect("state");
    assert_eq!(
        (state.from, state.until),
        (Some(at(D0 + 2 * HOUR)), Some(at(D0 + 6 * HOUR))),
        "a batch that continues keeps the earlier of the two starts and the later end"
    );
}

/// A flood of one kind stops at the cap on its day; the other kinds and the next day are not affected, and a later
/// batch of the same day stays at the cap (the cap counts the stored rows, not one batch).
#[test]
fn a_flood_of_one_kind_stops_at_the_cap_per_day() {
    let (_dir, mut conn) = store("sysev-cap");
    let flood: Vec<EventRow> = (0..150u64)
        .map(|i| event(D0 + i as i64 * 1_000_000, 2, 1000 + i))
        .chain([event(D0 + HOUR, 3, 5000), event(D0 + 25 * HOUR, 2, 6000)])
        .collect();
    let stored = record(&mut conn, &batch(flood, D0, D0 + 26 * HOUR)).expect("record");
    assert_eq!(
        (stored.stored, stored.over_cap),
        (MAX_PER_KIND_DAY + 2, 150 - MAX_PER_KIND_DAY)
    );
    let later = batch(vec![event(D0 + 20 * HOUR, 2, 7000)], D0, D0 + 26 * HOUR);
    assert_eq!(record(&mut conn, &later).expect("record").over_cap, 1);
    let w = window(&conn, at(D0), at(D0 + 26 * HOUR))
        .expect("window")
        .expect("read");
    let counts: Vec<(i64, u8, u32)> = w
        .days
        .iter()
        .map(|d| ((d.day.micros() - D0) / (24 * HOUR), d.kind, d.count))
        .collect();
    assert_eq!(counts, [(0, 2, MAX_PER_KIND_DAY), (0, 3, 1), (1, 2, 1)]);
}

/// Absurd rows are refused without failing the batch: a kind of 0, a record ID beyond the column, a time at the end
/// of the range; the coverage is still written.
#[test]
fn absurd_rows_are_refused_and_the_rest_is_stored() {
    let (_dir, mut conn) = store("sysev-absurd");
    let stored = record(
        &mut conn,
        &batch(
            vec![
                event(D0, 0, 1),
                event(D0, 4, u64::MAX),
                event(i64::MAX, 4, 2),
                event(i64::MIN, 4, 3),
                event(D0, 4, 4),
            ],
            D0,
            D0 + HOUR,
        ),
    )
    .expect("record");
    assert_eq!((stored.stored, stored.refused), (1, 4));
    assert_eq!(rows(&conn), 1);
    assert_eq!(
        reader_state(&conn).expect("state").until,
        Some(at(D0 + HOUR))
    );
}

/// The window counts per UTC day and kind with the first and last time, inside the coverage: nothing read gives
/// `None`, a window outside the coverage too, and the history tier's cutoff moves the start.
#[test]
fn the_window_counts_per_day_inside_the_coverage() {
    let (_dir, mut conn) = store("sysev-window");
    assert_eq!(
        window(&conn, at(D0), at(D0 + 48 * HOUR)).expect("window"),
        None
    );
    let events = vec![
        event(D0 + HOUR, 5, 1),
        event(D0 + 2 * HOUR, 4, 2),
        event(D0 + 3 * HOUR, 4, 3),
        event(D0 + 30 * HOUR, 4, 4),
    ];
    record(&mut conn, &batch(events, D0, D0 + 40 * HOUR)).expect("record");
    let w = window(&conn, at(D0 - 24 * HOUR), at(D0 + 48 * HOUR))
        .expect("window")
        .expect("read");
    assert_eq!((w.from, w.to, w.cut), (at(D0), at(D0 + 40 * HOUR), false));
    assert_eq!(
        w.days,
        [
            DayCount {
                day: at(D0),
                kind: 4,
                count: 2,
                first: at(D0 + 2 * HOUR),
                last: at(D0 + 3 * HOUR)
            },
            DayCount {
                day: at(D0),
                kind: 5,
                count: 1,
                first: at(D0 + HOUR),
                last: at(D0 + HOUR)
            },
            DayCount {
                day: at(D0 + 24 * HOUR),
                kind: 4,
                count: 1,
                first: at(D0 + 30 * HOUR),
                last: at(D0 + 30 * HOUR)
            },
        ]
    );
    assert_eq!(
        window(&conn, at(D0 + 41 * HOUR), at(D0 + 48 * HOUR)).expect("window"),
        None,
        "after the coverage"
    );
    set_mark(&conn, RETENTION_HISTORY_KEY, at(D0 + 24 * HOUR)).expect("mark");
    let w = window(&conn, at(D0 - 24 * HOUR), at(D0 + 48 * HOUR))
        .expect("window")
        .expect("read");
    assert_eq!(w.from, at(D0 + 24 * HOUR));
    assert_eq!(w.days.len(), 1);
}
