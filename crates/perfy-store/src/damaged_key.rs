//! Rows whose key differs between the table's record and an index entry (item 635, BC-3931).
//!
//! SQLite keeps two copies of every indexed key: one in the table's record and one in each index entry. One flipped
//! bit in either copy (a serial type 6 to 7 turns an integer into a real; 9 to 8 turns 1 into 0) leaves the two
//! copies different, and `PRAGMA quick_check` does not see it when the index entry is the damaged copy. A read by key
//! takes the key from the index entry, so a row whose record is the damaged copy still reads whole. A delete of the
//! row, or an update of an indexed column (which deletes the old index entry), builds the index key from the record,
//! does not find it in the index, and fails with SQLITE_CORRUPT_INDEX (extended code 779).
//!
//! Such a failure ended the whole transaction, and every later pass failed at the same row: the raw retention stopped
//! at its day for good, the compaction too, and a stage commit that adopted a process instance failed each time. Here
//! the row alone is left in place: the statement that failed is run again row by row ([`delete_rows`],
//! [`change_row`]), and each row that still fails is kept in [`LeftRows`], which the daily job's report and the
//! writer's status give (one log line per UTC day).
//!
//! `REINDEX` is no answer to the failure: it copies the record's key to the index, and when the record is the damaged
//! copy, a row that every read found is found by none any more. The daily job repairs, before its steps, the keys of the
//! block tables whose right copy is proven ([`crate::key_repair`]); this module is for the others.

use rusqlite::{Connection, Params, Statement};
use std::collections::BTreeSet;
use std::fmt;

/// SQLite's extended result code SQLITE_CORRUPT_INDEX (`SQLITE_CORRUPT | (3 << 8)`).
pub(crate) const CORRUPT_INDEX: i32 = 779;

/// True for an error of a statement that met an index entry that does not match its row.
pub(crate) fn is_corrupt_index(e: &rusqlite::Error) -> bool {
    matches!(e, rusqlite::Error::SqliteFailure(f, _) if f.extended_code == CORRUPT_INDEX)
}

/// The most rows [`LeftRows`] names; the others are counted.
pub const LEFT_ROWS_MAX: usize = 32;

/// The rows a damaged key kept in place: at most [`LEFT_ROWS_MAX`] of them by table and row id, each once, and the
/// number of the others (a row met again past the bound counts again).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LeftRows {
    rows: BTreeSet<(&'static str, i64)>,
    more: u64,
}

impl LeftRows {
    pub(crate) fn add(&mut self, table: &'static str, id: i64) {
        if self.rows.contains(&(table, id)) {
            return;
        }
        if self.rows.len() < LEFT_ROWS_MAX {
            self.rows.insert((table, id));
        } else {
            self.more = self.more.saturating_add(1);
        }
    }

    pub(crate) fn append(&mut self, other: &LeftRows) {
        for (table, id) in &other.rows {
            self.add(table, *id);
        }
        self.more = self.more.saturating_add(other.more);
    }

    pub fn is_empty(&self) -> bool {
        self.rows.is_empty()
    }

    /// The rows named, by table and row id.
    pub fn rows(&self) -> impl Iterator<Item = (&'static str, i64)> {
        self.rows.iter().copied()
    }
}

/// The text of the log line and of the commands' reports.
impl fmt::Display for LeftRows {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let count = (self.rows.len() as u64).saturating_add(self.more);
        write!(
            f,
            "{count} stored row(s) stay in place, not moved, compacted or deleted, because the store file is damaged: \
             a key in a table differs from its copy in the index; the other rows are maintained as usual (table and \
             row:"
        )?;
        for (n, (table, id)) in self.rows.iter().enumerate() {
            write!(f, "{} {table} {id}", if n == 0 { "" } else { "," })?;
        }
        if self.more > 0 {
            write!(f, " and {} more", self.more)?;
        }
        write!(f, ")")
    }
}

/// Runs `attempt(false)`, a whole transaction; when it fails with SQLITE_CORRUPT_INDEX (and so rolled back), runs
/// `attempt(true)`, which changes the rows one by one and leaves those that fail ([`delete_rows`]). A store without a
/// damaged key runs its statements as they are, without the cost of a savepoint.
pub(crate) fn whole_or_by_row<T>(
    mut attempt: impl FnMut(bool) -> rusqlite::Result<T>,
) -> rusqlite::Result<T> {
    match attempt(false) {
        Err(e) if is_corrupt_index(&e) => attempt(true),
        done => done,
    }
}

/// Runs `statement`, which changes one row, in a savepoint of the caller's transaction: `None`, and nothing changed,
/// when it fails with SQLITE_CORRUPT_INDEX. The savepoint matters: the failure may come after the statement removed
/// the row's entries in other indexes, which SQLite undoes by itself only for a statement it compiled with a
/// statement journal.
pub(crate) fn change_row(
    conn: &Connection,
    statement: &mut Statement<'_>,
    params: impl Params,
) -> rusqlite::Result<Option<usize>> {
    conn.execute_batch("SAVEPOINT change_row")?;
    match statement.execute(params) {
        Ok(n) => {
            conn.execute_batch("RELEASE change_row")?;
            Ok(Some(n))
        }
        Err(e) if is_corrupt_index(&e) => {
            conn.execute_batch("ROLLBACK TO change_row; RELEASE change_row")?;
            Ok(None)
        }
        // The caller rolls its transaction back.
        Err(e) => Err(e),
    }
}

/// The row ids [`delete_rows`] holds at once (8 bytes each).
const ROWS_AT_ONCE: usize = 1 << 16;

/// Runs `sql`, a `DELETE FROM <table> WHERE ...` of a table with row ids, whose parameters `bind` sets; `by_row`: each
/// row it selects by its id, those that fail with SQLITE_CORRUPT_INDEX left in place and added to `left`. Returns the
/// rows deleted. A row deleted by its id has the same key in both copies, so no intact row is deleted for a damaged
/// entry that puts it in the range.
///
/// BOUND: at most [`ROWS_AT_ONCE`] ids are held; when as many rows as that stay, the search ends there.
pub(crate) fn delete_rows(
    conn: &Connection,
    sql: &'static str,
    bind: impl Fn(&mut Statement<'_>) -> rusqlite::Result<()>,
    by_row: bool,
    left: &mut LeftRows,
) -> rusqlite::Result<u64> {
    let mut whole = conn.prepare(sql)?;
    bind(&mut whole)?;
    if !by_row {
        return Ok(whole.raw_execute()? as u64);
    }
    // The statement that failed is one of its transaction's: the others run whole.
    conn.execute_batch("SAVEPOINT delete_rows")?;
    match whole.raw_execute() {
        Ok(n) => {
            conn.execute_batch("RELEASE delete_rows")?;
            return Ok(n as u64);
        }
        Err(e) if is_corrupt_index(&e) => {
            conn.execute_batch("ROLLBACK TO delete_rows; RELEASE delete_rows")?;
        }
        Err(e) => return Err(e),
    }
    let from = sql.strip_prefix("DELETE ").unwrap_or(sql);
    let table = from
        .strip_prefix("FROM ")
        .and_then(|t| t.split(' ').next())
        .unwrap_or_default();
    let mut select = conn.prepare(&format!("SELECT rowid {from} LIMIT {ROWS_AT_ONCE}"))?;
    let mut delete = conn.prepare(&format!("DELETE FROM {table} WHERE rowid = ?1"))?;
    let mut deleted = 0u64;
    loop {
        bind(&mut select)?;
        let mut ids: Vec<i64> = Vec::new();
        {
            let mut rows = select.raw_query();
            while let Some(r) = rows.next()? {
                ids.push(r.get(0)?);
            }
        }
        let mut kept = Vec::new();
        let mut now = 0u64;
        for id in &ids {
            match change_row(conn, &mut delete, [id])? {
                Some(n) => now = now.saturating_add(n as u64),
                None => kept.push(*id),
            }
        }
        deleted = deleted.saturating_add(now);
        if ids.len() < ROWS_AT_ONCE || now == 0 {
            for id in kept {
                left.add(table, id);
            }
            return Ok(deleted);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The rows named keep their bound, each row once, and the others are counted.
    #[test]
    fn the_rows_left_are_named_up_to_their_bound() {
        let mut left = LeftRows::default();
        for id in (0..LEFT_ROWS_MAX as i64 + 2).chain(0..2) {
            left.add("t", id);
        }
        assert_eq!(
            (
                left.rows().count(),
                left.to_string().ends_with("t 31 and 2 more)")
            ),
            (LEFT_ROWS_MAX, true)
        );
    }

    /// An error that is not SQLITE_CORRUPT_INDEX is returned at once, without the second attempt.
    #[test]
    fn another_error_is_returned_without_a_second_attempt() {
        let mut attempts = Vec::new();
        let result = whole_or_by_row(|by_row| {
            attempts.push(by_row);
            Err::<(), _>(rusqlite::Error::InvalidQuery)
        });
        assert_eq!((result.is_err(), attempts), (true, vec![false]));
    }
}
