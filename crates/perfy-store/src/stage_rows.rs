//! The walk of the `stage` table that the writer's start and the readers' open blocks replay (security review
//! stage-1, BC-3746).
//!
//! The rows are read by one statement that steps from a row to the row stored after it, in the order they were
//! written, and never searched by number. SQLite searches a row number by bisection and trusts their order, so with
//! one damaged number a search for the next number skips sound rows, or goes back to rows already read, for ever
//! when it lands on the same row again. A walk gives every row once, whatever the numbers say.
//!
//! A damaged number can also be one byte longer or shorter than the original: SQLite then reads the row's columns
//! one byte off, and the statement ends with SQLITE_CORRUPT. The walk gives such a row as unreadable and starts
//! again after it, by its place (OFFSET reads no column of the rows it passes).

use rusqlite::types::ValueRef;
use rusqlite::{Connection, ErrorCode};

/// The most rows of one walk whose columns do not read: past it the walk ends with the error. Each one costs two walks
/// from the first row (their columns unread). A run of 64 KiB lost by a disk holds 16 pages, so about as many rows.
pub(crate) const UNREADABLE_MAX: usize = 64;

/// A row of the walk.
#[derive(Debug)]
pub(crate) struct StageRow<'a> {
    /// The stored row number. A damaged file can hold it twice, or out of order.
    pub id: i64,
    /// Its start (`t0`), `None` when the column holds no integer.
    pub t0: Option<i64>,
    /// Where the row lies in time as far as its columns tell: `t0`, else `t1`, else 0 (a flipped `t0` reads as a real
    /// of about 1e-308, which names no time).
    pub time: i64,
    pub data: StageData<'a>,
}

/// The blob of a row.
#[derive(Debug)]
pub(crate) enum StageData<'a> {
    Blob(&'a [u8]),
    /// A value that is no blob (one flipped bit of its serial type).
    NoBlob,
    /// The row's columns do not read (SQLITE_CORRUPT), for this reason.
    Unreadable(String),
}

/// Whether the number `id` of a row that does not replay is the one the writer gave it, as far as the numbers stored
/// before and after it tell: it lies between them and its varint is as long as theirs (or it follows one of them by 1).
///
/// SQLite derives the size of a row's cell and the place of its overflow page number from the length of the number's
/// varint, so a number that one flipped bit made a byte longer or shorter gives both one byte off. The delete of such
/// a row frees the first byte of the cell stored next to it, which a later insert overwrites (seen in
/// `one_damaged_stage_row_number_costs_no_other_row`: the row before it no longer read), or the pages of another
/// table.
pub(crate) fn number_fits(before: Option<i64>, id: i64, after: Option<i64>) -> bool {
    // SQLite's varint: 7 bits a byte, 9 bytes at most; a negative number takes 9.
    let len = |n: i64| (64 - (n as u64).leading_zeros()).div_ceil(7).clamp(1, 9);
    before.is_none_or(|b| b < id && (len(b) == len(id) || b.checked_add(1) == Some(id)))
        && after.is_none_or(|a| id < a && (len(a) == len(id) || id.checked_add(1) == Some(a)))
}

/// True for an error that says the file is damaged.
pub(crate) fn is_damage(e: &rusqlite::Error) -> bool {
    e.sqlite_error_code() == Some(ErrorCode::DatabaseCorrupt)
}

/// Gives each row of `stage` to `each`, in stored order: every row, or those found after the row number `after`. One
/// blob is held at a time. A tree that cannot be walked to its end is an error.
pub(crate) fn for_each(
    conn: &Connection,
    after: Option<i64>,
    mut each: impl FnMut(StageRow<'_>),
) -> rusqlite::Result<()> {
    // No bound for every row: `id > i64::MIN` would leave out a row numbered `i64::MIN` (BC-3320).
    let (rows_sql, id_sql) = match after {
        Some(_) => (
            "SELECT id, t0, t1, data FROM stage WHERE id > ?2 ORDER BY id LIMIT -1 OFFSET ?1",
            "SELECT id FROM stage WHERE id > ?2 ORDER BY id LIMIT 1 OFFSET ?1",
        ),
        None => (
            "SELECT id, t0, t1, data FROM stage ORDER BY id LIMIT -1 OFFSET ?1",
            "SELECT id FROM stage ORDER BY id LIMIT 1 OFFSET ?1",
        ),
    };
    // The rows given so far, that is the place of the next one.
    let mut given = 0i64;
    // The place and the number of the walks that ended with an error.
    let mut failed_at = None;
    let mut failures = 0usize;
    let mut st = conn.prepare(rows_sql)?;
    loop {
        let mut rows = match after {
            Some(after) => st.query((given, after))?,
            None => st.query([given])?,
        };
        let failed = loop {
            match rows.next() {
                Ok(None) => return Ok(()),
                Ok(Some(r)) => {
                    let t0 = crate::typed::integer_at(r, 1)?;
                    let time = match t0 {
                        Some(t0) => t0,
                        None => crate::typed::integer_at(r, 2)?.unwrap_or(0),
                    };
                    each(StageRow {
                        id: r.get(0)?,
                        t0,
                        time,
                        data: match r.get_ref(3)? {
                            ValueRef::Blob(blob) => StageData::Blob(blob),
                            _ => StageData::NoBlob,
                        },
                    });
                    given = given.saturating_add(1);
                }
                Err(e) => break e,
            }
        };
        drop(rows);
        failures += 1;
        if !is_damage(&failed) || failures > 2 * UNREADABLE_MAX {
            return Err(failed);
        }
        // Once more from the same place: with `cell_size_check`, SQLite reports a cell that overlaps the end of its
        // page (a key above the leaves that one flipped bit made a byte longer) when it first loads the page, and
        // walks the page from its cache afterwards. The row there is sound.
        if failed_at.replace(given) != Some(given) {
            continue;
        }
        // The number lies before the columns, so it still reads when only they do not. When it does not, the tree
        // itself is damaged here and the walk cannot pass.
        let id = match after {
            Some(after) => conn.query_row(id_sql, (given, after), |r| r.get(0)),
            None => conn.query_row(id_sql, [given], |r| r.get(0)),
        };
        let Ok(id) = id else {
            return Err(failed);
        };
        each(StageRow {
            id,
            t0: None,
            time: 0,
            data: StageData::Unreadable(failed.to_string()),
        });
        given = given.saturating_add(1);
    }
}

#[cfg(test)]
#[path = "stage_rows_tests.rs"]
mod tests;
