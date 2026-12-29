//! Item 635 (BC-3931): what the daily check of the block tables' keys repairs, what it leaves, and that a repair cut
//! short changes nothing. The table of single damages is in `key_damage_tests`.

use super::*;
use crate::db::{Access, open};
use crate::jobs::JobPolicy;
use crate::key_damage_tests::{Store, index_of, kept, resumed, store};
use crate::testutil::{
    BASE, DAY, HOUR, KeyPart, break_record_header, flip_key_bit, make_older, ts,
};
use crate::writer::Writer;
use perfy_testkit::TestDir;
use std::path::Path;
use std::process::{Command, Stdio};

/// Every entry and every record of the block tables, by table: (id, owner, start) in the order of the index and of
/// the ids.
fn keys(conn: &Connection) -> Vec<(&'static str, Vec<String>, Vec<String>)> {
    let list = |sql: &str| {
        conn.prepare(sql)
            .expect("prepare")
            .query_map([], |r| {
                Ok(format!(
                    "{} {:?} {:?}",
                    r.get::<_, i64>(0)?,
                    r.get_ref(1)?,
                    r.get_ref(2)?
                ))
            })
            .expect("query")
            .collect::<Result<_, _>>()
            .expect("rows")
    };
    TABLES
        .iter()
        .map(|t| {
            (
                t.name,
                list(&t.walk()),
                list(&format!(
                    "SELECT id, {}, block_start FROM {} NOT INDEXED ORDER BY id",
                    t.owner, t.name
                )),
            )
        })
        .collect()
}

/// Every entry compared with its record.
const ALL: Compared = Compared {
    from: i64::MIN,
    until: i64::MIN,
};

/// The check of the whole of every table on `day`, without a deadline.
fn check(conn: &Connection, state: &mut KeyCheck, day: i64) -> (bool, KeyRepairs) {
    let mut report = KeyRepairs::default();
    let done = state
        .run(conn, day, ALL, false, &Deadline::none(), &mut report)
        .expect("check");
    (done, report)
}

/// The chunk of `series` that starts at `start`.
fn chunk(store: &Store, series: i64, start: i64) -> i64 {
    store.id(&format!(
        "SELECT id FROM raw_chunk WHERE series = {series} AND block_start = {start}"
    ))
}

/// The newest block of the stores of `key_damage_tests`.
const NEWEST: i64 = BASE + 2 * DAY + 4 * HOUR;

/// The last series with chunks (a label series), and the bit of it that gives a series without any (15), whose group has
/// ticks at every start: no other row has the changed key, and it fits the place of the newest chunk's entry, the last one
/// of the index.
const LAST: i64 = 11;
const SILENT: u32 = 2;

fn refused(table: &'static str, why: &str, days: i64) -> KeyRepairs {
    KeyRepairs {
        refused: vec![Refused {
            table,
            why: why.to_owned(),
            days,
        }],
        ..KeyRepairs::default()
    }
}

/// Finding keyrepair-1 (BC-3963): the series of a series' newest chunk changed in either copy to one that has no chunk.
/// Nothing tells which copy is right, whatever is sealed before the check: the next block of the series stands before the
/// changed entry, so that the record's key is out of its place, and it is the right one. The table is left as it is and
/// named.
#[test]
fn a_key_that_nothing_proves_is_left_whatever_was_sealed_after_the_damage() {
    let store = store("key-repair-ambiguous", false);
    let id = chunk(&store, LAST, NEWEST);
    let mut outcomes = Vec::new();
    for (btree, column) in [("raw_chunk", 1), (index_of("raw_chunk"), 0)] {
        for seals in [0, 1, 3] {
            let copy = TestDir::new("key-repair-ambiguous-copy");
            let path = copy.join("perfy.db");
            std::fs::copy(store.db(), &path).expect("copy");
            assert!(flip_key_bit(
                &path,
                btree,
                id,
                column,
                KeyPart::Value,
                SILENT
            ));
            let mut w = resumed(&path).expect("writer");
            store.seal_more(&mut w, seals);
            let before = keys(w.connection());
            let (_, report) = check(w.connection(), &mut KeyCheck::default(), BASE);
            outcomes.push((report, keys(w.connection()) == before));
        }
    }
    assert_eq!(
        outcomes,
        vec![(refused("raw_chunk", NOT_PROVEN, REST_DAYS), true); 6]
    );
}

/// BC-3976: the ticks row beside the block of a damaged entry was moved to the quarantine of a v2 store. Its absence
/// proves nothing, also when the quarantine row itself was damaged, so that the step to v3 left it in the table it set
/// aside: the key of another series, whose group has its ticks there, is not taken for the right one.
#[test]
fn a_row_that_a_quarantine_set_aside_may_hold_proves_no_key() {
    let store = store("key-repair-set-aside", true);
    let id = chunk(&store, LAST, NEWEST);
    let ticks = store.id(&format!(
        "SELECT t.id FROM raw_ticks t JOIN series s ON s.sample_group = t.sample_group \
         WHERE s.id = {LAST} AND t.block_start = {NEWEST}"
    ));
    let mut w = resumed(&store.db()).expect("writer");
    let moved = w.quarantine(&[crate::quarantine::CorruptRow {
        origin: crate::quarantine::Origin::RawTicks,
        id: ticks,
        ts: ts(NEWEST),
        reason: "test".to_owned(),
    }]);
    assert_eq!(moved.expect("moved"), 1);
    make_older(w.connection(), 2);
    drop(w);
    let outcomes = [false, true].map(|damaged| {
        let copy = TestDir::new("key-repair-set-aside-copy");
        let path = copy.join("perfy.db");
        std::fs::copy(store.db(), &path).expect("copy");
        if damaged {
            break_record_header(&path, "quarantine", 1);
        }
        let step = crate::migrate::migrate_schema(&path).expect("step");
        let index = index_of("raw_chunk");
        assert!(flip_key_bit(&path, index, id, 0, KeyPart::Value, SILENT));
        let w = resumed(&path).expect("writer");
        let before = keys(w.connection());
        let (_, report) = check(w.connection(), &mut KeyCheck::default(), BASE);
        (
            step.quarantine.map(|d| (d.copied, d.kept)),
            report,
            keys(w.connection()) == before,
        )
    });
    let left = || refused("raw_chunk", NOT_PROVEN, REST_DAYS);
    assert_eq!(
        outcomes,
        [(None, left(), true), (Some((0, true)), left(), true)]
    );
}

/// Finding keyrepair-3: a start changed in an entry misleads the searches of the blocks sealed after it, whose sound
/// entries then stand out of their places. The key is still repaired, and the rebuilt index is sound.
#[test]
fn a_damaged_entry_is_repaired_after_it_misled_the_blocks_sealed_after_it() {
    let store = store("key-repair-misled", false);
    let path = store.db();
    let id = chunk(&store, 2, NEWEST);
    flip_key_bit(&path, index_of("raw_chunk"), id, 1, KeyPart::Value, 40);
    let mut w = resumed(&path).expect("writer");
    store.seal_more(&mut w, 3);
    let (_, report) = check(w.connection(), &mut KeyCheck::default(), BASE);
    let sound: String = w
        .connection()
        .query_row("PRAGMA integrity_check", [], |r| r.get(0))
        .expect("check");
    assert_eq!(
        (report, sound),
        (
            KeyRepairs {
                repaired: vec![Repaired {
                    table: "raw_chunk",
                    entries: vec![id],
                    records: Vec::new()
                }],
                ..KeyRepairs::default()
            },
            "ok".to_owned()
        )
    );
}

/// Finding repair-final-3 (BC-3963): the entry of a label chunk took another series, a relabel did not find the row and
/// stored a second one with the right key, and the check finds the record's key held by that sound row. It was stored
/// after the damaged one, so it proves nothing: the table is left as it is. The record of a chunk that took the key of
/// a row stored after it looks the same and is left too.
#[test]
fn a_key_held_by_a_row_stored_later_proves_nothing() {
    let store = store("key-repair-relabelled", false);
    let outcomes: Vec<_> = [true, false]
        .into_iter()
        .map(|relabel| {
            let copy = TestDir::new("key-repair-relabelled-copy");
            let path = copy.join("perfy.db");
            std::fs::copy(store.db(), &path).expect("copy");
            if relabel {
                let id = chunk(&store, LAST, NEWEST);
                flip_key_bit(&path, index_of("raw_chunk"), id, 0, KeyPart::Value, SILENT);
            } else {
                let id = chunk(&store, 2, BASE + 4 * HOUR);
                flip_key_bit(&path, "raw_chunk", id, 1, KeyPart::Value, 0);
            }
            let mut w = resumed(&path).expect("writer");
            if relabel {
                store.relabel(&mut w);
            }
            let before = keys(w.connection());
            let (_, report) = check(w.connection(), &mut KeyCheck::default(), BASE);
            (report, keys(w.connection()) == before)
        })
        .collect();
    assert_eq!(
        outcomes,
        vec![(refused("raw_chunk", NOT_PROVEN, REST_DAYS), true); 2]
    );
}

/// Finding healthy-2: a block sealed between two calls of the walk of a sound store moves the entries it saw: the walk
/// starts again, no table is compared whole, nothing is reported and the days may be compacted.
#[test]
fn a_block_sealed_during_the_walk_of_a_sound_store_is_no_damage() {
    let store = store("key-repair-sealed-walk", false);
    let path = store.db();
    {
        let conn = open(&path, Access::ReadWrite).expect("open");
        fill(&conn, 3 * LOOK as i64);
    }
    let mut w = resumed(&path).expect("writer");
    let mut state = KeyCheck::default();
    let mut report = KeyRepairs::default();
    let (mut done, mut sealed, mut whole) = (false, false, false);
    for _ in 0..40 {
        let deadline = Deadline::after(Some(Duration::ZERO));
        done = state
            .run(w.connection(), BASE, ALL, false, &deadline, &mut report)
            .expect("check");
        whole |= state.whole.is_some();
        if done {
            break;
        }
        if !sealed && state.seen > 0 {
            store.seal_more(&mut w, 1);
            sealed = true;
        }
    }
    assert_eq!(
        (done, sealed, whole, report, state.compacts()),
        (true, true, false, KeyRepairs::default(), true)
    );
}

/// Finding healthy-1: a walk that meets an I/O error ends the job's pass with it, and the next one walks again. An error
/// that lasts lets the steps go on after five tries, reported as a check that failed, not as damage.
#[test]
fn a_walk_that_meets_an_error_is_tried_again() {
    let store = store("key-repair-walk-error", false);
    let w = resumed(&store.db()).expect("writer");
    let mut runs = Vec::new();
    for fails in [1, TRIES + 1] {
        WALK_FAILS.with(|n| n.set(fails));
        let mut state = KeyCheck::default();
        let mut failed = 0;
        let report = loop {
            let (result, report, _) = check_meeting(w.connection(), &mut state, BASE, Mid::Nothing);
            if result.is_ok() {
                break report;
            }
            failed += 1;
        };
        let unchecked: Vec<_> = report.unchecked.iter().map(|(table, _)| *table).collect();
        runs.push((failed, report.refused.len(), unchecked, state.compacts()));
    }
    assert_eq!(
        runs,
        vec![(1, 0, vec![], true), (TRIES, 0, vec!["raw_ticks"], false)]
    );
}

/// Two damages in one table: a chunk's start in its entry, whose record is proven right, and the series of another
/// chunk, which nothing proves. A rebuild of the index would settle the second one by its record, so the table is left
/// as it is; the other table's damage is repaired.
#[test]
fn a_table_with_one_key_not_proven_is_left_and_the_others_are_repaired() {
    let store = store("key-repair-two", false);
    let id = chunk(&store, LAST, NEWEST);
    let path = store.db();
    let index = index_of("raw_chunk");
    flip_key_bit(&path, "raw_chunk", id, 1, KeyPart::Value, SILENT);
    let other = chunk(&store, 1, BASE + 4 * HOUR);
    flip_key_bit(&path, index, other, 1, KeyPart::Value, 20);
    let ticks = store.id(&format!(
        "SELECT id FROM raw_ticks WHERE sample_group = 1 AND block_start = {BASE}"
    ));
    flip_key_bit(&path, "raw_ticks", ticks, 2, KeyPart::Value, 20);
    let w = resumed(&path).expect("writer");
    let before = keys(w.connection());
    let (_, report) = check(w.connection(), &mut KeyCheck::default(), BASE);
    let after = keys(w.connection());
    assert_eq!(
        (
            report.repaired,
            report.refused.len(),
            after[1] == before[1],
            after[0].1 == before[0].1
        ),
        (
            vec![Repaired {
                table: "raw_ticks",
                entries: Vec::new(),
                records: vec![ticks]
            }],
            1,
            true,
            true
        )
    );
}

/// A record that took the key of another row (the chunk of the series before it at the same start), so that the index
/// cannot be rebuilt while both have it, and the entry of a third chunk: both are repaired together, and every key is
/// again what it was before the damages.
#[test]
fn a_record_with_the_key_of_another_row_and_an_entry_are_repaired_together() {
    let store = store("key-repair-doubled", false);
    let path = store.db();
    let before = keys(&open(&path, Access::ReadWrite).expect("open"));
    let (doubled, other) = (
        chunk(&store, 3, BASE + 4 * HOUR),
        chunk(&store, 1, BASE + 8 * HOUR),
    );
    flip_key_bit(&path, "raw_chunk", doubled, 1, KeyPart::Value, 0);
    flip_key_bit(&path, index_of("raw_chunk"), other, 1, KeyPart::Type, 0);
    let w = resumed(&path).expect("writer");
    let (_, report) = check(w.connection(), &mut KeyCheck::default(), BASE);
    let sound: String = w
        .connection()
        .query_row("PRAGMA integrity_check", [], |r| r.get(0))
        .expect("check");
    assert_eq!(
        (report.repaired, keys(w.connection()) == before, sound),
        (
            vec![Repaired {
                table: "raw_chunk",
                entries: vec![other],
                records: vec![doubled]
            }],
            true,
            "ok".to_owned()
        )
    );
}

/// A store with a damaged record of a chunk, and its path.
fn damaged(name: &str) -> (Store, std::path::PathBuf) {
    let store = store(name, false);
    let id = chunk(&store, 2, BASE + 4 * HOUR);
    let path = store.db();
    flip_key_bit(&path, "raw_chunk", id, 1, KeyPart::Value, 5);
    (store, path)
}

/// One call of the check on `day` with what it meets after the rebuild of the index: its result (the error's code), its
/// report, and whether it left the keys as they were, outside a transaction.
fn check_meeting(
    conn: &Connection,
    state: &mut KeyCheck,
    day: i64,
    mid: Mid,
) -> (Result<bool, Option<ErrorCode>>, KeyRepairs, bool) {
    let before = keys(conn);
    let mut report = KeyRepairs::default();
    MID.with(|m| m.set(mid));
    let result = state
        .run(conn, day, ALL, false, &Deadline::none(), &mut report)
        .map_err(|e| e.sqlite_error_code());
    MID.with(|m| m.set(Mid::Nothing));
    (result, report, keys(conn) == before && conn.is_autocommit())
}

/// Finding operation-5: a full disk in the middle of a repair (after the rebuild of the index, which holds the damaged key
/// then) changes nothing and ends the job's pass, so that the steps wait; the next pass repairs. A disk that stays full
/// lets the steps go on after five tries, and the next UTC day's check tries again.
#[test]
fn a_full_disk_does_not_use_up_the_days_repair() {
    let (_store, path) = damaged("key-repair-full");
    let full = Mid::Fail(rusqlite::ffi::SQLITE_FULL);
    let w = resumed(&path).expect("writer");
    let conn = w.connection();
    let mut state = KeyCheck::default();
    let passes: Vec<_> = (0..=TRIES)
        .map(|_| check_meeting(conn, &mut state, BASE, full))
        .collect();
    let failed = Err(Some(ErrorCode::DiskFull));
    let mut expected = vec![(failed, KeyRepairs::default(), true); usize::from(TRIES)];
    let given_up = refused("raw_chunk", "Error code 13: database or disk is full", 1);
    expected.push((Ok(true), given_up, true));
    assert_eq!(passes, expected);
    let next_day: Vec<_> = [full, Mid::Nothing]
        .into_iter()
        .map(|mid| check_meeting(conn, &mut state, BASE + DAY, mid))
        .map(|(result, report, _)| (result, report.repaired.len()))
        .collect();
    assert_eq!(next_day, vec![(failed, 0), (Ok(true), 1)]);
}

/// Finding operation-5: another program holds the file's write lock: the pass ends with SQLite's error, nothing is
/// reported, and the next pass on the same day repairs.
#[test]
fn a_busy_file_does_not_use_up_the_days_repair() {
    let (_store, path) = damaged("key-repair-busy");
    let w = resumed(&path).expect("writer");
    let mut state = KeyCheck::default();
    let other = open(&path, Access::ReadWrite).expect("other");
    other.execute_batch("BEGIN IMMEDIATE").expect("lock");
    let busy = check_meeting(w.connection(), &mut state, BASE, Mid::Nothing);
    drop(other);
    let free = check_meeting(w.connection(), &mut state, BASE, Mid::Nothing);
    assert_eq!(
        (busy, free.0, free.1.repaired.len()),
        (
            (
                Err(Some(ErrorCode::DatabaseBusy)),
                KeyRepairs::default(),
                true
            ),
            Ok(true),
            1
        )
    );
}

/// Finding operation-5: while the disk is known to be full, no repair is tried and the steps go on, without the compaction;
/// once there is space, the same day's check repairs.
#[test]
fn a_repair_waits_while_the_disk_is_full() {
    let (_store, path) = damaged("key-repair-known-full");
    let w = resumed(&path).expect("writer");
    let mut state = KeyCheck::default();
    let calls: Vec<_> = [true, true, false]
        .into_iter()
        .map(|full| {
            let mut report = KeyRepairs::default();
            let done = state
                .run(
                    w.connection(),
                    BASE,
                    ALL,
                    full,
                    &Deadline::none(),
                    &mut report,
                )
                .expect("check");
            (
                done,
                report.repaired.len(),
                report.refused.len(),
                state.compacts(),
            )
        })
        .collect();
    assert_eq!(
        calls,
        vec![(true, 0, 0, false), (true, 0, 0, false), (true, 1, 0, true)]
    );
}

/// Finding operation-2 (BC-3964): a repair that takes longer than its limit ends there with nothing changed, and the table
/// is not compared again for ten days, also by a service started in between; then it is repaired.
#[test]
fn a_repair_past_its_time_limit_changes_nothing_and_rests() {
    let (_store, path) = damaged("key-repair-limit");
    let w = resumed(&path).expect("writer");
    LIMIT.with(|l| l.set(Duration::from_millis(50)));
    let held = std::time::Instant::now();
    let late = check_meeting(w.connection(), &mut KeyCheck::default(), BASE, Mid::Endless);
    let held = held.elapsed();
    LIMIT.with(|l| l.set(WRITE_MAX));
    let why = "the repair did not end within 5 s";
    let later: Vec<usize> = (1..=REST_DAYS)
        .map(|day| {
            let (_, report) = check(w.connection(), &mut KeyCheck::default(), BASE + day * DAY);
            report.repaired.len()
        })
        .collect();
    assert_eq!(
        (late, later),
        (
            (Ok(true), refused("raw_chunk", why, REST_DAYS), true),
            [vec![0; 9], vec![1]].concat()
        )
    );
    assert!(held < Duration::from_secs(20), "{held:?}");
}

/// Finding operation-2: a stop of the writer ends a repair under way at once, with nothing changed and nothing reported.
#[test]
fn a_stop_ends_a_repair_with_nothing_changed() {
    let (_store, path) = damaged("key-repair-stop");
    let w = resumed(&path).expect("writer");
    let mut state = KeyCheck::default();
    let stopping = Arc::clone(&state.stopping);
    LIMIT.with(|l| l.set(Duration::from_secs(600)));
    let stopped = std::thread::scope(|s| {
        s.spawn(move || {
            std::thread::sleep(Duration::from_millis(100));
            stopping.store(true, Ordering::SeqCst);
        });
        check_meeting(w.connection(), &mut state, BASE, Mid::Endless)
    });
    LIMIT.with(|l| l.set(WRITE_MAX));
    assert_eq!(stopped, (Ok(false), KeyRepairs::default(), true));
}

/// Finding keyrepair-5 (BC-3965): the catalogue does not read, or gives a group another period, by which none of its
/// starts would be possible: the keys themselves are sound, and nothing is reported.
#[test]
fn a_damaged_catalogue_is_not_reported_as_damaged_keys() {
    let reports: Vec<KeyRepairs> = [false, true]
        .into_iter()
        .map(|unread| {
            let store = store("key-repair-catalogue", false);
            let path = store.db();
            if unread {
                crate::testutil::break_record_header(&path, "sample_group", 1);
            } else {
                rusqlite::Connection::open(&path)
                    .expect("open")
                    .execute("UPDATE sample_group SET period_us = 60000000", [])
                    .expect("period");
            }
            let conn = open(&path, Access::ReadWrite).expect("open");
            check(&conn, &mut KeyCheck::default(), BASE).1
        })
        .collect();
    assert_eq!(reports, vec![KeyRepairs::default(); 2]);
}

/// The log line keeps apart a repair, damaged keys that stay and a check that met an error (findings keyrepair-5 and
/// operation-4).
#[test]
fn the_line_tells_damaged_keys_from_a_check_that_failed() {
    let mut report = refused("raw_chunk", NOT_PROVEN, REST_DAYS);
    report.repaired.push(Repaired {
        table: "raw_ticks",
        entries: vec![3],
        records: vec![4, 5],
    });
    report
        .unchecked
        .push(("proc_block", "disk I/O error".to_owned()));
    assert_eq!(
        report.to_string(),
        "repaired table raw_ticks of the store file: 3 damaged key(s) set right and its index rebuilt, so that the blocks \
         they hid are read again; table raw_chunk of the store file holds damaged keys that were not repaired: which copy \
         of a key is right is not proven; nothing was changed, and the maintenance will check them again in 10 day(s); \
         the keys of table proc_block in the store file could not be checked: disk I/O error; the maintenance will check \
         them again in 1 day(s)"
    );
}

const CHILD_DB: &str = "PERFY_KEY_REPAIR_CHILD";

/// The child of the next test: the check on the store named by the environment.
#[test]
fn key_repair_child() {
    let Ok(path) = std::env::var(CHILD_DB) else {
        return;
    };
    let conn = open(Path::new(&path), Access::ReadWrite).expect("open");
    check(&conn, &mut KeyCheck::default(), BASE);
}

/// The service killed in the middle of a repair: the store opens with every key as before, and the next check repairs it.
#[test]
fn a_kill_in_the_middle_of_a_repair_changes_nothing() {
    let (_store, path) = damaged("key-repair-kill");
    let before = keys(&open(&path, Access::ReadWrite).expect("open"));
    let code = Command::new(std::env::current_exe().expect("test binary"))
        .args([
            "key_repair::tests::key_repair_child",
            "--exact",
            "--test-threads",
            "1",
        ])
        .env(CHILD_DB, &path)
        .env(crate::failpoint::ENV, crate::failpoint::KEY_REPAIR_MID)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .expect("child")
        .code();
    let conn = open(&path, Access::ReadWrite).expect("open again");
    let after = keys(&conn);
    let (_, report) = check(&conn, &mut KeyCheck::default(), BASE);
    assert_eq!(
        (code, after == before, report.repaired.len()),
        (Some(crate::failpoint::EXIT_CODE), true, 1)
    );
}

/// A check that meets its deadline stops, with nothing of the daily steps done in that call (the job is pending), and goes
/// on from there in the next call, in the walk and in the comparison: a damaged entry beside the first stop, which
/// misleads a search for the place where the walk stopped, is found and repaired once.
#[test]
fn a_check_past_its_deadline_goes_on_in_the_next_call() {
    let store = store("key-repair-deadline", false);
    {
        let conn = open(&store.db(), Access::ReadWrite).expect("open");
        fill(&conn, 3 * LOOK as i64);
    }
    let policy = JobPolicy {
        pass_budget: Some(std::time::Duration::ZERO),
        ..JobPolicy::default()
    };
    for place in LOOK - 2..LOOK + 3 {
        let id = store.id(&format!(
            "SELECT id FROM raw_chunk ORDER BY series, block_start LIMIT 1 OFFSET {place}"
        ));
        let copy = TestDir::new("key-repair-deadline-copy");
        let path = copy.join("perfy.db");
        std::fs::copy(store.db(), &path).expect("copy");
        flip_key_bit(&path, index_of("raw_chunk"), id, 1, KeyPart::Value, 45);
        let mut w = resumed(&path).expect("writer");
        let mut calls = Vec::new();
        for _ in 0..16 {
            let report = w
                .run_daily(ts(BASE + 3 * DAY + HOUR), &policy)
                .expect("job");
            let worked = !report.days_rolled_up.is_empty() || report.series_days > 0;
            assert_eq!(report.keys.refused, Vec::new(), "{place}");
            calls.push((report.keys.repaired.len(), report.pending, worked));
        }
        let found = calls.iter().position(|c| c.0 == 1);
        assert!(
            found.is_some_and(|n| n >= 4 && calls[..n].iter().all(|c| c.1 && !c.2)),
            "{place} {calls:?}"
        );
        assert_eq!(calls.iter().map(|c| c.0).sum::<usize>(), 1, "{calls:?}");
    }
}

/// A block sealed between two calls of a comparison, whose rows it saw in part, starts it again: the key is repaired on the
/// same day, and nothing is reported as undecided.
#[test]
fn a_block_sealed_during_the_comparison_starts_it_again() {
    let store = store("key-repair-sealed-during", false);
    let path = store.db();
    {
        let conn = open(&path, Access::ReadWrite).expect("open");
        fill(&conn, 3 * LOOK as i64);
    }
    flip_key_bit(
        &path,
        index_of("raw_chunk"),
        chunk(&store, 2, NEWEST),
        1,
        KeyPart::Value,
        40,
    );
    let mut w = resumed(&path).expect("writer");
    let mut state = KeyCheck::default();
    let mut report = KeyRepairs::default();
    let (mut done, mut sealed) = (false, 0);
    for _ in 0..40 {
        let deadline = Deadline::after(Some(Duration::ZERO));
        done = state
            .run(w.connection(), BASE, ALL, false, &deadline, &mut report)
            .expect("check");
        if done {
            break;
        }
        let compared = state.whole.as_ref().map_or(0, |whole| whole.next);
        if sealed == 0 && compared > 0 {
            store.seal_more(&mut w, 1);
            sealed = compared;
        }
    }
    assert!(sealed > 0 && done, "{sealed} {done}");
    assert_eq!((report.repaired.len(), report.refused), (1, Vec::new()));
}

/// `n` more chunks, of a series of a group of their own, 4 h apart up to `BASE`.
fn fill(conn: &Connection, n: i64) {
    conn.execute_batch(&format!(
        "INSERT INTO series (id, metric, entity, source, sample_group, scale) \
         SELECT 1000, metric, entity, 'fill', sample_group, scale FROM series WHERE id = 1; \
         WITH RECURSIVE k(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM k WHERE i < {n}) \
         INSERT INTO raw_chunk (series, block_start, valid_count, data) \
         SELECT 1000, {BASE} - i * {BLOCK_4H_US}, 0, x'00' FROM k;"
    ))
    .expect("fill");
}

/// A relabel planned before a repair, which made a chunk readable that the plan did not find, is not applied after it.
#[test]
fn a_relabel_planned_before_a_repair_is_stale() {
    use crate::relabel::{Applied, Rewrite};
    let store = store("key-repair-relabel", false);
    let path = store.db();
    let start = BASE + 4 * HOUR;
    let id = chunk(&store, i64::from(store.labels[0].0.0), start);
    flip_key_bit(&path, index_of("raw_chunk"), id, 1, KeyPart::Value, 44);
    let mut w = resumed(&path).expect("writer");
    let ticks: Vec<u8> = w
        .connection()
        .query_row(
            "SELECT data FROM raw_ticks WHERE sample_group = 10 AND block_start = ?1",
            [start],
            |r| r.get(0),
        )
        .expect("ticks");
    let plan = |w: &Writer| {
        let mut rewrite =
            Rewrite::new(perfy_model::frame::GroupId(10), ts(start), ticks.clone(), 1);
        rewrite.repairs = repairs(w.connection()).expect("repairs");
        rewrite
    };
    let early = plan(&w);
    check(w.connection(), &mut KeyCheck::default(), BASE);
    let stale = w.relabel_block(&early).expect("early");
    let late = plan(&w);
    let applied = w.relabel_block(&late).expect("late");
    assert_eq!(
        (stale, matches!(applied, Applied::Done { .. })),
        (Applied::Stale, true)
    );
}

/// After a repair the store reads as an undamaged one through the daily jobs.
#[test]
fn a_repaired_store_goes_through_the_daily_job_whole() {
    let (store, path) = damaged("key-repair-whole");
    let mut w = resumed(&path).expect("writer");
    let report = w
        .run_daily(ts(BASE + 3 * DAY + HOUR), &JobPolicy::default())
        .expect("job");
    assert_eq!(
        (
            report.keys.repaired.len(),
            report.left.is_empty(),
            report.compact.group_days,
            kept(&w, &store).0[0]
        ),
        // Two groups on three days; three series of 19 hours with a sample each minute.
        (1, true, 6, 3 * 19 * 60)
    );
}

/// The row id in the entry of a compacted day, which no step works on any more, names no row: the key is in its place, so
/// only a comparison with the record shows it, and the check compares each such entry once in ten days.
#[test]
fn a_damaged_row_id_of_an_old_day_is_repaired_within_ten_days() {
    let store = store("key-repair-old", true);
    let path = store.db();
    let id = chunk(&store, 2, BASE);
    flip_key_bit(&path, index_of("raw_chunk"), id, 2, KeyPart::Value, 7);
    let w = resumed(&path).expect("writer");
    let mut state = KeyCheck::default();
    let recent = Compared {
        from: i64::MAX,
        until: i64::MIN,
    };
    let mut report = KeyRepairs::default();
    for day in 1..=10 {
        let today = BASE + day * DAY;
        state
            .run(
                w.connection(),
                today,
                recent,
                false,
                &Deadline::none(),
                &mut report,
            )
            .expect("check");
    }
    assert_eq!(
        report,
        KeyRepairs {
            repaired: vec![Repaired {
                table: "raw_chunk",
                entries: vec![id],
                records: Vec::new()
            }],
            ..KeyRepairs::default()
        }
    );
}

/// The walk reads the unique index alone, in its order.
#[test]
fn the_walk_reads_the_unique_index_in_its_order() {
    let dir = TestDir::new("key-repair-plan");
    let conn = open(&dir.join("perfy.db"), Access::ReadWrite).expect("open");
    let plans: Vec<Vec<String>> = TABLES
        .iter()
        .flat_map(|t| [t.walk(), t.entries()])
        .map(|sql| crate::testutil::query_plan(&conn, &sql))
        .collect();
    let expected: Vec<Vec<String>> = TABLES
        .iter()
        .map(|t| format!("SCAN {} USING COVERING INDEX {}", t.name, index_of(t.name)))
        .flat_map(|plan| [vec![plan.clone()], vec![plan]])
        .collect();
    assert_eq!(plans, expected);
}

/// 1,500 random pairs of damaged bits (or as many as `PERFY_DAMAGE_PAIRS` says) in the keys of the block tables, three in
/// four of them in one table, with none, one or three blocks sealed after them: whatever the check repairs or leaves,
/// every sample, process row and rollup count read before it reads after it.
#[test]
fn slow_two_random_damages_cost_nothing_that_was_read_before_the_check() {
    let stores = [false, true].map(|compacted| store("key-pairs", compacted));
    let ids = stores.each_ref().map(|store| {
        let conn = rusqlite::Connection::open(store.db()).expect("open");
        TABLES.map(|t| -> Vec<i64> {
            conn.prepare(&t.ids())
                .expect("prepare")
                .query_map([i64::MIN], |r| r.get(0))
                .expect("query")
                .collect::<Result<_, _>>()
                .expect("ids")
        })
    });
    let run = |seed: u64| {
        let mut rng = perfy_testkit::Rng::new(seed);
        let mut pick = |n: usize| rng.below(n as u64) as usize;
        let which = pick(2);
        let copy = TestDir::new("key-pair");
        let path = copy.join("perfy.db");
        std::fs::copy(stores[which].db(), &path).expect("copy");
        let first = pick(3);
        let mut damages: Vec<(&str, i64, usize, KeyPart, u32)> = Vec::new();
        for _ in 0..2 {
            let table = if pick(4) == 0 { pick(3) } else { first };
            let id = ids[which][table][pick(ids[which][table].len())];
            let (btree, column) = if pick(2) == 0 {
                (index_of(TABLES[table].name), pick(3))
            } else {
                (TABLES[table].name, 1 + pick(2))
            };
            // A second damage of a row whose row id the first one changed would not find it.
            if damages.iter().any(|d| d.0 == btree && d.1 == id) {
                continue;
            }
            let (part, bit) = if pick(4) == 0 {
                (KeyPart::Type, pick(8))
            } else {
                (KeyPart::Value, pick(64))
            };
            damages.push((btree, id, column, part, bit as u32));
        }
        for (btree, id, column, part, bit) in &damages {
            flip_key_bit(&path, btree, *id, *column, *part, *bit);
        }
        let mut w = resumed(&path).expect("writer");
        let seals = [0, 1, 3][pick(3)];
        stores[which].seal_more(&mut w, seals);
        let before = kept(&w, &stores[which]);
        let (_, report) = check(w.connection(), &mut KeyCheck::default(), BASE);
        let after = kept(&w, &stores[which]);
        let worse = (!after.at_least(before)).then_some((seed, seals, damages, before, after));
        (report.repaired.len(), report.refused.len(), worse)
    };
    let pairs = std::env::var("PERFY_DAMAGE_PAIRS").ok();
    let pairs = pairs.and_then(|n| n.parse().ok()).unwrap_or(1_500);
    let next = std::sync::atomic::AtomicU64::new(0);
    let outcomes: Vec<_> = std::thread::scope(|s| {
        let workers: Vec<_> = (0..8)
            .map(|_| {
                s.spawn(|| {
                    let seeds = std::iter::repeat_with(|| next.fetch_add(1, Ordering::Relaxed));
                    seeds
                        .take_while(|n| *n < pairs)
                        .map(run)
                        .collect::<Vec<_>>()
                })
            })
            .collect();
        workers
            .into_iter()
            .flat_map(|w| w.join().expect("worker"))
            .collect()
    });
    let repaired: usize = outcomes.iter().map(|o| o.0).sum();
    let left: usize = outcomes.iter().map(|o| o.1).sum();
    let worse: Vec<_> = outcomes.into_iter().filter_map(|o| o.2).collect();
    println!("{pairs} pairs: {repaired} tables repaired, {left} left");
    let some = u64::try_from(repaired).is_ok_and(|n| n > pairs / 2);
    assert!(some && worse.is_empty(), "{repaired} {worse:?}");
}

/// Drops the pages of the closed file at `path` from Windows' file cache, as opening it unbuffered does.
fn uncache(path: &Path) {
    use std::os::windows::fs::OpenOptionsExt;
    const FILE_FLAG_NO_BUFFERING: u32 = 0x2000_0000;
    std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(FILE_FLAG_NO_BUFFERING)
        .open(path)
        .expect("unbuffered");
}

/// The cost of the check on a store laid out as the seals and the compactions write it: day blocks of 500 series, one row
/// per series for each day, with blobs that leave two rows to a page of the table and take a page of their own. For a
/// file in Windows' cache and one outside it: the walk (nothing compared, then a day in ten), the comparison and the
/// repair of one damaged record, with the longest that one pass of 200 ms held the writer.
#[test]
fn slow_bench_key_check_of_a_store_laid_out_by_the_jobs() {
    let set = |name: &str, or: i64| -> i64 {
        let value = std::env::var(name).ok().and_then(|n| n.parse().ok());
        value.unwrap_or(or)
    };
    let (days, blob) = (set("PERFY_BENCH_DAYS", 30), set("PERFY_BENCH_BLOB", 6_144));
    let store = store("bench-key-repair", false);
    let path = store.db();
    {
        let conn = rusqlite::Connection::open(&path).expect("open");
        conn.execute_batch(&format!(
            "PRAGMA journal_mode = DELETE; PRAGMA journal_mode = OFF; PRAGMA synchronous = OFF; BEGIN; \
             WITH RECURSIVE k(i) AS (SELECT 1000 UNION ALL SELECT i + 1 FROM k WHERE i < 1499) \
             INSERT INTO series (id, metric, entity, source, sample_group, scale) \
             SELECT k.i, s.metric, s.entity, 'fill' || k.i, s.sample_group, s.scale \
             FROM k CROSS JOIN series s WHERE s.id = 1; \
             WITH RECURSIVE d(i) AS (SELECT {days} UNION ALL SELECT i - 1 FROM d WHERE i > 1) \
             INSERT INTO raw_chunk (series, block_start, valid_count, data) \
             SELECT s.id, {BASE} - d.i * {DAY}, 0, zeroblob({blob}) \
             FROM d CROSS JOIN series s WHERE s.id >= 1000; \
             COMMIT; PRAGMA journal_mode = WAL;"
        ))
        .expect("fill");
    }
    let rows = store.id("SELECT count(*) FROM raw_chunk");
    let size = std::fs::metadata(&path).expect("size").len() >> 20;
    println!("BENCH {rows} chunks, {size} MiB");
    let id = chunk(&store, 2, BASE + 4 * HOUR);
    let timed = |what: &str, compared: Compared| {
        let conn = open(&path, Access::ReadWrite).expect("open");
        let mut state = KeyCheck::default();
        let mut report = KeyRepairs::default();
        let started = std::time::Instant::now();
        let (mut passes, mut longest) = (0, Duration::ZERO);
        loop {
            let deadline = Deadline::after(Some(Duration::from_millis(200)));
            let pass = std::time::Instant::now();
            let done = state
                .run(&conn, BASE, compared, false, &deadline, &mut report)
                .expect("check");
            longest = longest.max(pass.elapsed());
            passes += 1;
            if done {
                break;
            }
        }
        println!(
            "BENCH {what}: {:?} in {passes} pass(es), the longest {longest:?}, repaired {}",
            started.elapsed(),
            report.repaired.len()
        );
        report
    };
    let recent = Compared {
        from: i64::MAX,
        until: i64::MIN,
    };
    for cached in [true, false] {
        for (what, compared) in [
            ("walk, one day in ten compared", recent),
            ("walk, all compared", ALL),
        ] {
            if !cached {
                uncache(&path);
            }
            assert!(timed(&format!("{what}, cached {cached}"), compared).is_empty());
        }
        assert!(flip_key_bit(&path, "raw_chunk", id, 1, KeyPart::Value, 5));
        if !cached {
            uncache(&path);
        }
        let report = timed(&format!("repair, cached {cached}"), ALL);
        assert_eq!((report.repaired.len(), report.refused.len()), (1, 0));
    }
}
