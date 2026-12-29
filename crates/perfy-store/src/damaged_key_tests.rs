//! Item 635 (BC-3931): the rows left in place and the deletes that go row by row.

use super::*;
use crate::db::{Access, open};
use crate::testutil::{BASE, DAY, KeyPart, flip_key_bit, flip_key_bits};
use perfy_testkit::TestDir;

const DELETE: [&str; 2] = [
    "DELETE FROM raw_ticks WHERE block_start >= ?1 AND block_start < ?2",
    "DELETE FROM proc_block WHERE block_start >= ?1 AND block_start < ?2",
];

/// A store with `n` ticks rows and `n` process blocks of one sample group, a microsecond apart from `BASE` on, and one of
/// each a day later; the changes of `damage` to the closed file.
fn store(n: i64, damage: impl FnOnce(&std::path::Path)) -> (TestDir, Connection) {
    let dir = TestDir::new("damaged-key");
    let path = dir.join("perfy.db");
    let conn = open(&path, Access::ReadWrite).expect("create");
    conn.execute_batch(&format!(
        "INSERT INTO sample_group (id, name, period_us) VALUES (1, 'g', 1000000); \
         WITH RECURSIVE k(i) AS (SELECT 0 UNION ALL SELECT i + 1 FROM k WHERE i < {n}) \
         INSERT INTO raw_ticks (id, sample_group, block_start, tick_count, data) \
         SELECT i + 1, 1, {BASE} + CASE i WHEN {n} THEN {DAY} ELSE i END, 0, x'00' FROM k; \
         INSERT INTO proc_block (id, sample_group, block_start, tick_count, row_count, data) \
         SELECT id, sample_group, block_start, 0, 0, data FROM raw_ticks;"
    ))
    .expect("fill");
    drop(conn);
    damage(&path);
    let conn = open(&path, Access::ReadWrite).expect("open");
    (dir, conn)
}

/// The rows deleted by each statement, those left, and whether the day was done.
type Deleted = (Vec<u64>, Vec<(&'static str, i64)>, bool);

/// The deletes of `BASE`'s day in one transaction, as the raw retention runs them.
fn delete_day(conn: &Connection, deadline: &Deadline) -> rusqlite::Result<Deleted> {
    let (deleted, left, done) = whole_or_by_row(deadline, |pass| {
        let tx = conn.unchecked_transaction()?;
        let mut deleted = Vec::new();
        for sql in DELETE {
            deleted.push(pass.delete(&tx, sql, |st| {
                st.raw_bind_parameter(1, BASE)?;
                st.raw_bind_parameter(2, BASE + DAY)
            })?);
        }
        tx.commit()?;
        Ok(deleted)
    })?;
    Ok((deleted, left.rows().collect(), done))
}

/// Review damage-2: a start that one flipped bit moves out of its day (bits 38 and 44) or by a second (bit 20), in the
/// entry or in the record of a ticks row or of a process block. Every row of the day whose two copies agree goes; the
/// damaged one stays, and is named when the delete meets it.
#[test]
fn a_row_that_either_copy_of_its_start_puts_in_the_day_is_named_when_it_stays() {
    let mut outcomes = Vec::new();
    for (table, index) in [
        ("raw_ticks", "sqlite_autoindex_raw_ticks_1"),
        ("proc_block", "sqlite_autoindex_proc_block_1"),
    ] {
        for (btree, column) in [(index, 1), (table, 2)] {
            for bit in [20, 38, 44] {
                let (_dir, conn) = store(5, |path| {
                    flip_key_bit(path, btree, 3, column, KeyPart::Value, bit);
                });
                let (_, left, done) = delete_day(&conn, &Deadline::none()).expect("delete");
                let stored: Vec<i64> = conn
                    .prepare(&format!("SELECT id FROM {table} NOT INDEXED ORDER BY id"))
                    .expect("prepare")
                    .query_map([], |r| r.get(0))
                    .expect("query")
                    .collect::<Result<_, _>>()
                    .expect("ids");
                outcomes.push((btree, bit, left, done, stored));
            }
        }
    }
    let expected: Vec<_> = [
        ("sqlite_autoindex_raw_ticks_1", "raw_ticks"),
        ("raw_ticks", "raw_ticks"),
        ("sqlite_autoindex_proc_block_1", "proc_block"),
        ("proc_block", "proc_block"),
    ]
    .into_iter()
    .flat_map(|(btree, table)| {
        [20, 38, 44].map(move |bit| {
            // A record whose start leaves the day: the whole delete, which reads the records, passes over the row
            // without an error; the daily check of the keys (`key_repair`) meets it.
            let passed_over = btree == table && bit != 20;
            let left = if passed_over {
                Vec::new()
            } else {
                vec![(table, 3)]
            };
            (btree, bit, left, true, vec![3, 6])
        })
    })
    .collect();
    assert_eq!(outcomes, expected);
}

/// Review damage-5: rows that stay are tried once, up to [`FAILED_MAX`] of them, and the rows after them go; a call whose
/// deadline passed commits its round and the next call goes on; past [`FAILED_MAX`] the transaction fails as it did
/// before, with nothing changed.
#[test]
fn the_rows_that_stay_neither_repeat_nor_run_without_an_end() {
    // The records of the first rows hold group 0: their keys differ from their entries.
    let damaged = |rows: i64| {
        store(3 * ROWS_AT_ONCE as i64, move |path| {
            let ids: Vec<i64> = (1..=rows).collect();
            flip_key_bits(path, "raw_ticks", &ids, 1, KeyPart::Type, 0);
        })
    };
    let few = ROWS_AT_ONCE as i64 / 8;
    let (_dir, conn) = damaged(few);
    let mut calls = Vec::new();
    loop {
        let (deleted, _, done) =
            delete_day(&conn, &Deadline::after(Some(std::time::Duration::ZERO))).expect("call");
        calls.push(deleted.iter().sum::<u64>());
        if done || calls.len() > 10 {
            break;
        }
    }
    let count = |conn: &Connection| -> i64 {
        conn.query_row(
            &format!(
                "SELECT count(*) FROM raw_ticks NOT INDEXED WHERE block_start < {BASE} + {DAY}"
            ),
            [],
            |r| r.get(0),
        )
        .expect("count")
    };
    let kept = count(&conn);
    let (_dir, many) = damaged(FAILED_MAX as i64 + 1);
    let refused = delete_day(&many, &Deadline::none()).is_err_and(|e| is_corrupt_index(&e));
    assert_eq!(
        (calls.len() > 1, kept, refused, count(&many)),
        (true, few, true, 3 * ROWS_AT_ONCE as i64),
        "{calls:?}"
    );
}

/// The selects of the row by row deletes prepare for every delete of the raw retention, on the index that holds the time.
#[test]
fn every_delete_of_the_raw_retention_goes_row_by_row() {
    let (_dir, conn) = store(1, |_| {});
    let refused: Vec<_> = DELETE
        .into_iter()
        .chain([
            "DELETE FROM raw_chunk WHERE series IN (SELECT id FROM series) AND block_start >= ?1 AND block_start < ?2",
        ])
        .filter_map(|sql| {
            let (table, condition) = parts(sql);
            index_of_time(table)
                .map(|index| format!("INDEXED BY {index}"))
                .into_iter()
                .chain(["NOT INDEXED".to_owned()])
                .find_map(|copy| {
                    conn.prepare(&format!(
                        "SELECT rowid FROM {table} {copy} WHERE ({condition}) ORDER BY rowid LIMIT 1"
                    ))
                    .err()
                    .map(|e| (sql, copy, e.to_string()))
                })
        })
        .collect();
    assert_eq!(refused, Vec::new());
}

/// Finding healthy-1: notes alone, which a failed read gives too, do not say that the file is damaged; a row left does.
#[test]
fn a_note_alone_does_not_call_the_file_damaged() {
    let mut left = LeftRows::default();
    left.note("the search failed");
    let note = left.to_string();
    left.add(Why::KeyDiffers, "raw_chunk", 3);
    assert_eq!(
        (
            note.as_str(),
            left.to_string().starts_with("the store file is damaged")
        ),
        (
            "the daily maintenance left out a part of its work; the search failed",
            true
        )
    );
}

/// The rows named keep their bound, each row once, the others are counted, and each reason is given with its rows.
#[test]
fn the_rows_left_are_named_up_to_their_bound_with_their_reasons() {
    let mut left = LeftRows::default();
    for id in (0..LEFT_ROWS_MAX as i64 + 2).chain(0..2) {
        left.add(Why::KeyDiffers, "t", id);
    }
    let mut other = LeftRows::default();
    other.add(Why::RecordWhole, "raw_chunk", 7);
    other.note(&"é".repeat(NOTE_MAX));
    let text = other.to_string();
    assert_eq!(
        (
            left.rows().count(),
            left.to_string().contains("34 stored row(s)")
                && left.to_string().ends_with("t 31 and 2 more"),
            text.contains("whole in the table: raw_chunk 7;"),
            text.len() < 1_024
        ),
        (LEFT_ROWS_MAX, true, true, true)
    );
}

/// What a line of the day told is not told again, and a new row is.
#[test]
fn the_rows_already_told_are_left_out() {
    let mut told = LeftRows::default();
    told.add(Why::KeyDiffers, "raw_ticks", 1);
    told.note("a");
    let mut left = told.clone();
    left.add(Why::KeyDiffers, "raw_ticks", 2);
    let left = left.without(&told);
    assert_eq!(left.rows().collect::<Vec<_>>(), [("raw_ticks", 2)]);
}

/// An error that is not SQLITE_CORRUPT_INDEX is returned at once, without the second attempt.
#[test]
fn another_error_is_returned_without_a_second_attempt() {
    let mut attempts = 0;
    let result = whole_or_by_row(&Deadline::none(), |_| {
        attempts += 1;
        Err::<(), _>(rusqlite::Error::InvalidQuery)
    });
    assert_eq!((result.is_err(), attempts), (true, 1));
}
