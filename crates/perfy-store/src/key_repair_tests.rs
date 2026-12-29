//! Item 635 (BC-3931): what the daily check of the block tables' keys repairs, what it leaves, and that a repair cut
//! short changes nothing. The table of single damages is in `key_damage_tests`.

use super::*;
use crate::db::{Access, open};
use crate::jobs::JobPolicy;
use crate::key_damage_tests::{Store, index_of, kept, resumed, store};
use crate::testutil::{BASE, DAY, HOUR, KeyPart, flip_key_bit, ts};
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

/// The check of the whole of every table on `day`, without a deadline.
fn check(conn: &Connection, state: &mut KeyCheck, day: i64) -> (bool, KeyRepairs) {
    let mut report = KeyRepairs::default();
    let all = Compared {
        from: i64::MIN,
        until: i64::MIN,
    };
    let done = state.run(conn, day, all, &Deadline::none(), &mut report);
    (done, report)
}

/// The chunk of `series` that starts at `start`.
fn chunk(store: &Store, series: i64, start: i64) -> i64 {
    store.id(&format!(
        "SELECT id FROM raw_chunk WHERE series = {series} AND block_start = {start}"
    ))
}

/// A store whose series 2 is even and has a chunk in the last block (28 h) while series 3 has none at all, so that
/// bit 0 of a copy of that chunk's series gives a key that no other row has, that fits its place in the index, and
/// whose group has ticks at that start.
fn ambiguous(name: &str) -> (Store, i64) {
    let store = store(name, false);
    rusqlite::Connection::open(store.db())
        .expect("open")
        .execute("DELETE FROM raw_chunk WHERE series = 3", [])
        .expect("delete");
    let id = chunk(&store, 2, BASE + 28 * HOUR);
    (store, id)
}

/// A changed series for which nothing tells which copy is right (the group's only other series has no chunk there) is
/// left as it is, whichever copy was changed, and named as not proven.
#[test]
fn a_key_that_nothing_proves_is_left_as_it_is() {
    let outcomes: Vec<_> = [("raw_chunk", 1), (index_of("raw_chunk"), 0)]
        .into_iter()
        .map(|(btree, column)| {
            let (store, id) = ambiguous("key-repair-ambiguous");
            flip_key_bit(&store.db(), btree, id, column, KeyPart::Value, 0);
            let w = resumed(&store.db()).expect("writer");
            let before = keys(w.connection());
            let (_, report) = check(w.connection(), &mut KeyCheck::default(), BASE);
            (report, keys(w.connection()) == before)
        })
        .collect();
    let left = KeyRepairs {
        repaired: Vec::new(),
        refused: vec![(
            "raw_chunk",
            "which copy of a key is right is not proven".to_owned(),
        )],
    };
    assert_eq!(outcomes, vec![(left, true); 2]);
}

/// Two damages in one table: a chunk's start in its entry, whose record is proven right, and the series of another
/// chunk, which nothing proves. A rebuild of the index would settle the second one by its record, so the table is left
/// as it is; the other table's damage is repaired.
#[test]
fn a_table_with_one_key_not_proven_is_left_and_the_others_are_repaired() {
    let (store, id) = ambiguous("key-repair-two");
    let path = store.db();
    let index = index_of("raw_chunk");
    flip_key_bit(&path, "raw_chunk", id, 1, KeyPart::Value, 0);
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

/// A record that took the key of another row (the chunk of the next series at the same start), so that the index cannot
/// be rebuilt while both have it, and the entry of a third chunk: both are repaired together, and every key is again
/// what it was before the damages.
#[test]
fn a_record_with_the_key_of_another_row_and_an_entry_are_repaired_together() {
    let store = store("key-repair-doubled", false);
    let path = store.db();
    let before = keys(&open(&path, Access::ReadWrite).expect("open"));
    let (doubled, other) = (
        chunk(&store, 2, BASE + 4 * HOUR),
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

/// A full disk, or a statement that is stopped, in the middle of a repair (after the rebuild of the index, which holds the
/// damaged key then): the transaction rolls back, every key is as before, the table is named, and the check goes on. The
/// day's check does not try again; the next day's repairs it.
#[test]
fn a_repair_that_fails_in_the_middle_changes_nothing_and_is_tried_the_next_day() {
    let (_store, path) = damaged("key-repair-full");
    let w = resumed(&path).expect("writer");
    let conn = w.connection();
    let before = keys(conn);
    let mut state = KeyCheck::default();
    let mut failed = Vec::new();
    for (day, code) in [
        (0, rusqlite::ffi::SQLITE_FULL),
        (1, rusqlite::ffi::SQLITE_INTERRUPT),
    ] {
        FAIL_MID.with(|c| c.set(Some(code)));
        let (done, report) = check(conn, &mut state, BASE + day * DAY);
        FAIL_MID.with(|c| c.set(None));
        let (_, again) = check(conn, &mut state, BASE + day * DAY);
        failed.push((
            done,
            report.refused.len(),
            again.is_empty(),
            keys(conn) == before,
            conn.is_autocommit(),
        ));
    }
    let (_, report) = check(conn, &mut state, BASE + 2 * DAY);
    assert_eq!(
        (failed, report.repaired.len(), report.refused.len()),
        (vec![(true, 1, true, true, true); 2], 1, 0)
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

/// A walk that meets its deadline stops, with nothing of the daily steps done in that call (the job is pending), and
/// goes on from there in the next call: a damage past the first stop is found, once.
#[test]
fn a_walk_past_its_deadline_goes_on_in_the_next_call() {
    let store = store("key-repair-deadline", false);
    let path = store.db();
    {
        let conn = open(&path, Access::ReadWrite).expect("open");
        fill(&conn, 3 * i64::from(WALK_STEP));
    }
    let id = store.id("SELECT id FROM raw_chunk ORDER BY series DESC, block_start DESC LIMIT 1");
    flip_key_bit(&path, index_of("raw_chunk"), id, 1, KeyPart::Value, 3);
    let mut w = resumed(&path).expect("writer");
    let policy = JobPolicy {
        pass_budget: Some(std::time::Duration::ZERO),
        ..JobPolicy::default()
    };
    let now = ts(BASE + 2 * DAY + HOUR);
    let mut calls = Vec::new();
    for _ in 0..6 {
        let report = w.run_daily(now, &policy).expect("job");
        let worked = !report.days_rolled_up.is_empty() || report.series_days > 0;
        calls.push((report.keys.repaired.len(), report.pending, worked));
    }
    let found = calls.iter().position(|c| c.0 == 1);
    assert!(
        found.is_some_and(|n| n >= 2 && calls[..n].iter().all(|c| c.1 && !c.2)),
        "{calls:?}"
    );
    assert_eq!(calls.iter().map(|c| c.0).sum::<usize>(), 1, "{calls:?}");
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
    let id = chunk(&store, i64::from(store.labels[0].0), start);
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
        .run_daily(ts(BASE + 2 * DAY + HOUR), &JobPolicy::default())
        .expect("job");
    let k = kept(&w, &store);
    assert_eq!(
        (
            report.keys.repaired.len(),
            report.left.is_empty(),
            report.compact.group_days > 0,
            k.raw
        ),
        (1, true, true, 2520)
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
        state.run(
            w.connection(),
            today,
            recent,
            &Deadline::none(),
            &mut report,
        );
    }
    assert_eq!(
        report,
        KeyRepairs {
            repaired: vec![Repaired {
                table: "raw_chunk",
                entries: vec![id],
                records: Vec::new()
            }],
            refused: Vec::new()
        }
    );
}

/// The walk reads the unique index alone, in its order, from its first entry and from a key on.
#[test]
fn the_walk_reads_the_unique_index_in_its_order() {
    let dir = TestDir::new("key-repair-plan");
    let conn = open(&dir.join("perfy.db"), Access::ReadWrite).expect("open");
    let plans: Vec<Vec<String>> = TABLES
        .iter()
        .flat_map(|t| [t.walk(), t.walk_from()])
        .map(|sql| crate::testutil::query_plan(&conn, &sql))
        .collect();
    let expected: Vec<Vec<String>> = TABLES
        .iter()
        .flat_map(|t| {
            let index = format!("{} USING COVERING INDEX {}", t.name, index_of(t.name));
            [
                vec![format!("SCAN {index}")],
                vec![format!("SEARCH {index} (({},block_start)>(?,?))", t.owner)],
            ]
        })
        .collect();
    assert_eq!(plans, expected);
}

/// 1,000 random pairs of damaged bits in the keys of the block tables, three in four of them in one table: whatever the
/// check repairs or leaves, every sample, process row and rollup count read before it reads after it.
#[test]
fn slow_two_random_damages_cost_nothing_that_was_read_before_the_check() {
    let mut rng = perfy_testkit::Rng::new(635);
    let stores = [store("key-pairs", false), store("key-pairs", true)];
    let ids = stores.each_ref().map(|store| {
        let conn = rusqlite::Connection::open(store.db()).expect("open");
        TABLES.map(|t| -> Vec<i64> {
            conn.prepare(&t.ids())
                .expect("prepare")
                .query_map([], |r| r.get(0))
                .expect("query")
                .collect::<Result<_, _>>()
                .expect("ids")
        })
    });
    let mut pick = |n: usize| rng.below(n as u64) as usize;
    let (mut repaired, mut worse) = (0, Vec::new());
    for _ in 0..1_000 {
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
        let w = resumed(&path).expect("writer");
        let before = kept(&w, &stores[which]);
        let (_, report) = check(w.connection(), &mut KeyCheck::default(), BASE);
        repaired += report.repaired.len();
        let after = kept(&w, &stores[which]);
        if !after.at_least(before) {
            worse.push((damages, before, after));
        }
    }
    assert!(repaired > 500 && worse.is_empty(), "{repaired} {worse:?}");
}

/// The cost of the check on 1,000,000 chunks: the walk of a sound index (nothing compared with the records, then
/// everything), the compaction's walk of the raw indexes, and the repair of one damaged record.
#[test]
fn slow_bench_key_check_of_a_million_chunks() {
    let store = store("bench-key-repair", false);
    let path = store.db();
    {
        let conn = open(&path, Access::ReadWrite).expect("open");
        fill(&conn, 1_000_000);
    }
    let timed = |what: &str, compared: Compared| {
        let conn = open(&path, Access::ReadWrite).expect("open");
        let mut report = KeyRepairs::default();
        for round in 0..3 {
            let mut state = KeyCheck::default();
            let at = std::time::Instant::now();
            state.run(&conn, BASE, compared, &Deadline::none(), &mut report);
            println!("BENCH {what}, round {round}: {:?}", at.elapsed());
        }
        report
    };
    let none = Compared {
        from: i64::MAX,
        until: i64::MIN,
    };
    let all = Compared {
        from: i64::MIN,
        until: i64::MIN,
    };
    let sound = (timed("walk", none), timed("walk and records", all));
    {
        let conn = open(&path, Access::ReadWrite).expect("open");
        for round in 0..3 {
            let at = std::time::Instant::now();
            let order = crate::compact::order_of_indexes(&conn).expect("walk");
            println!(
                "BENCH compaction's walk, round {round}: {:?} ({order:?})",
                at.elapsed()
            );
        }
    }
    let id = chunk(&store, 2, BASE + 4 * HOUR);
    flip_key_bit(&path, "raw_chunk", id, 1, KeyPart::Value, 5);
    let repaired = timed("repair, then walks", all);
    assert_eq!(
        (
            sound.0.is_empty(),
            sound.1.is_empty(),
            repaired.repaired.len(),
            repaired.refused.len()
        ),
        (true, true, 1, 0)
    );
}
