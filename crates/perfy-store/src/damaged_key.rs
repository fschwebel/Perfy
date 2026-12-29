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
//! the row alone is left in place: the transaction that failed is run again row by row ([`whole_or_by_row`],
//! [`change_row`]), and each row that still fails is kept in [`LeftRows`], which the daily job's report and the
//! writer's status give (one log line per UTC day).
//!
//! `REINDEX` is no answer to the failure: it copies the record's key to the index, and when the record is the damaged
//! copy, a row that every read found is found by none any more. The daily job repairs, before its steps, the keys of the
//! block tables whose right copy is proven ([`crate::key_repair`]); this module is for the others.

use crate::jobs::Deadline;
use rusqlite::{Connection, Params, Statement};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

/// SQLite's extended result code SQLITE_CORRUPT_INDEX (`SQLITE_CORRUPT | (3 << 8)`).
pub(crate) const CORRUPT_INDEX: i32 = 779;

/// True for an error of a statement that met an index entry that does not match its row.
pub(crate) fn is_corrupt_index(e: &rusqlite::Error) -> bool {
    matches!(e, rusqlite::Error::SqliteFailure(f, _) if f.extended_code == CORRUPT_INDEX)
}

/// Why a row stays where it is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Why {
    /// A delete or an update of it does not find its index entry.
    KeyDiffers,
    /// It was reported corrupt from what an index gave, and its record is whole.
    RecordWhole,
    /// It was reported corrupt from what an index gave, and the search among the records stopped at its bound.
    NotSearched,
    /// Its move to quarantine failed for another reason, which a note gives.
    MoveFailed,
    /// A stage row that a seal covered: a page of the table does not read, so the seal deleted none (security review
    /// stagewalk-5).
    SealKept,
}

impl fmt::Display for Why {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Why::KeyDiffers => {
                "their key in the table differs from the key in its index, so they cannot be moved, compacted or \
                 deleted"
            }
            Why::RecordWhole => {
                "a damaged index entry made them look corrupt, and they are whole in the table"
            }
            Why::NotSearched => {
                "a damaged index entry may have made them look corrupt, and the search of the table for their block \
                 stopped at its limit"
            }
            Why::MoveFailed => "their move to quarantine failed",
            Why::SealKept => {
                "a page of their table does not read, so they could not be deleted when their samples were sealed"
            }
        })
    }
}

/// The most rows [`LeftRows`] names; the others are counted.
pub const LEFT_ROWS_MAX: usize = 32;
/// The most notes [`LeftRows`] keeps, each cut at [`NOTE_MAX`] bytes.
const NOTES_MAX: usize = 8;
const NOTE_MAX: usize = 200;

/// The rows that damage in the store file kept in place: at most [`LEFT_ROWS_MAX`] of them by reason, table and row id,
/// each once, the number of the others by reason, and at most [`NOTES_MAX`] notes on what the maintenance did not do.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LeftRows {
    rows: BTreeSet<(Why, &'static str, i64)>,
    more: BTreeMap<Why, u64>,
    notes: BTreeSet<String>,
}

impl LeftRows {
    pub(crate) fn add(&mut self, why: Why, table: &'static str, id: i64) {
        if self.rows.contains(&(why, table, id)) {
            return;
        }
        if self.rows.len() < LEFT_ROWS_MAX {
            self.rows.insert((why, table, id));
        } else {
            let more = self.more.entry(why).or_default();
            *more = more.saturating_add(1);
        }
    }

    /// Keeps `note`, cut at a character boundary.
    pub(crate) fn note(&mut self, note: &str) {
        if self.notes.len() < NOTES_MAX {
            let mut end = note.len().min(NOTE_MAX);
            while !note.is_char_boundary(end) {
                end -= 1;
            }
            self.notes.insert(note[..end].to_owned());
        }
    }

    pub(crate) fn append(&mut self, other: &LeftRows) {
        for (why, table, id) in &other.rows {
            self.add(*why, table, *id);
        }
        for (why, n) in &other.more {
            let more = self.more.entry(*why).or_default();
            *more = more.saturating_add(*n);
        }
        for note in &other.notes {
            self.note(note);
        }
    }

    /// Takes out what `reported` holds already.
    pub(crate) fn without(mut self, reported: &LeftRows) -> LeftRows {
        self.rows.retain(|row| !reported.rows.contains(row));
        self.notes.retain(|note| !reported.notes.contains(note));
        self
    }

    pub fn is_empty(&self) -> bool {
        self.rows.is_empty() && self.more.is_empty() && self.notes.is_empty()
    }

    /// The rows named, by table and row id.
    pub fn rows(&self) -> impl Iterator<Item = (&'static str, i64)> {
        self.rows.iter().map(|(_, table, id)| (*table, *id))
    }
}

/// The text of the log line and of the commands' reports.
impl fmt::Display for LeftRows {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("the store file is damaged, and the maintenance goes on past it")?;
        let reasons: BTreeSet<Why> = self
            .rows
            .iter()
            .map(|(why, _, _)| *why)
            .chain(self.more.keys().copied())
            .collect();
        for why in reasons {
            let rows: Vec<_> = self.rows.iter().filter(|(w, _, _)| *w == why).collect();
            let more = self.more.get(&why).copied().unwrap_or(0);
            let count = (rows.len() as u64).saturating_add(more);
            write!(f, "; {count} stored row(s) stay in place because {why}:")?;
            for (n, (_, table, id)) in rows.iter().enumerate() {
                write!(f, "{} {table} {id}", if n == 0 { "" } else { "," })?;
            }
            if more > 0 {
                write!(f, " and {more} more")?;
            }
        }
        for note in &self.notes {
            write!(f, "; {note}")?;
        }
        Ok(())
    }
}

/// How the statements of one transaction run ([`whole_or_by_row`]).
pub(crate) struct Pass<'a> {
    by_row: bool,
    deadline: &'a Deadline,
    failed: usize,
    stopped: bool,
    left: LeftRows,
}

/// The rows of one transaction that may fail before it is given up, with the error SQLite gave: only a crafted file has
/// more, and each costs a savepoint in every pass that meets it.
const FAILED_MAX: usize = 1_024;

/// The row ids a round of [`Pass::delete`] holds from each copy of the key (8 bytes each).
const ROWS_AT_ONCE: usize = 4_096;

/// Runs `attempt`, a whole transaction, with its statements as they are; when it fails with SQLITE_CORRUPT_INDEX (and so
/// rolled back), runs it again row by row, where the rows that fail stay ([`Pass`]). Returns what it did, the rows left,
/// and false when `deadline` passed in between: `attempt` then committed the rows deleted so far without its mark
/// ([`Pass::stopped`]), and the next call goes on. A store without a damaged key runs its statements without the cost
/// of a savepoint.
pub(crate) fn whole_or_by_row<T>(
    deadline: &Deadline,
    mut attempt: impl FnMut(&mut Pass<'_>) -> rusqlite::Result<T>,
) -> rusqlite::Result<(T, LeftRows, bool)> {
    let mut pass = Pass {
        by_row: false,
        deadline,
        failed: 0,
        stopped: false,
        left: LeftRows::default(),
    };
    let done = match attempt(&mut pass) {
        Err(e) if is_corrupt_index(&e) => {
            pass.by_row = true;
            attempt(&mut pass)?
        }
        done => done?,
    };
    Ok((done, pass.left, !pass.stopped))
}

/// The index whose entries hold the time by which a statement of the retentions selects rows of `table`; `None` for a
/// table without one, whose key has one copy.
fn index_of_time(table: &str) -> Option<&'static str> {
    Some(match table {
        "raw_ticks" => "sqlite_autoindex_raw_ticks_1",
        "raw_chunk" => "sqlite_autoindex_raw_chunk_1",
        "proc_block" => "sqlite_autoindex_proc_block_1",
        "rollup" => "sqlite_autoindex_rollup_1",
        "label_rollup" => "sqlite_autoindex_label_rollup_1",
        "episode" => "episode_end",
        "workload_session" => "workload_session_end",
        "event" => "event_ts",
        "system_event" => "sqlite_autoindex_system_event_1",
        _ => return None,
    })
}

impl Pass<'_> {
    /// True once the deadline passed: the transaction commits what it did, without its mark.
    pub(crate) fn stopped(&self) -> bool {
        self.stopped
    }

    /// Runs `sql`, a `DELETE FROM <table> WHERE ...` whose parameters `bind` sets, and returns the rows deleted.
    ///
    /// By row: the statement whole when it does not fail, else each row it selects by its id, those that fail left in
    /// place. A row is selected by either copy of its key (the index entries, then the records): a statement that reads
    /// the one passes over a row that only the other puts in the range. It is deleted only when both copies agree, so no
    /// row goes for a damaged copy. Each row is tried once, in the order of the ids, [`ROWS_AT_ONCE`] at a time, with the
    /// deadline asked in between.
    pub(crate) fn delete(
        &mut self,
        conn: &Connection,
        sql: &'static str,
        bind: impl Fn(&mut Statement<'_>) -> rusqlite::Result<()>,
    ) -> rusqlite::Result<u64> {
        if self.stopped {
            return Ok(0);
        }
        let mut whole = conn.prepare(sql)?;
        bind(&mut whole)?;
        if !self.by_row {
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
        let (table, condition) = parts(sql);
        let copies: Vec<String> = index_of_time(table)
            .map(|index| format!("INDEXED BY {index}"))
            .into_iter()
            .chain(["NOT INDEXED".to_owned()])
            .collect();
        let mut delete = conn.prepare(&format!("DELETE FROM {table} WHERE rowid = ?1"))?;
        let mut deleted = 0u64;
        let mut after: Option<i64> = None;
        loop {
            let mut ids: BTreeSet<i64> = BTreeSet::new();
            // The last id that every copy's list covers; `None`: they hold all that is left.
            let mut covered: Option<i64> = None;
            for copy in &copies {
                let past = after.map_or(String::new(), |id| format!(" AND rowid > {id}"));
                let mut select = conn.prepare(&format!(
                    "SELECT rowid FROM {table} {copy} WHERE ({condition}){past} ORDER BY rowid LIMIT {ROWS_AT_ONCE}"
                ))?;
                bind(&mut select)?;
                let mut rows = select.raw_query();
                let (mut n, mut last) = (0usize, None);
                while let Some(r) = rows.next()? {
                    let id: i64 = r.get(0)?;
                    ids.insert(id);
                    (n, last) = (n + 1, Some(id));
                }
                if n == ROWS_AT_ONCE {
                    covered = covered.min(last).or(covered).or(last);
                }
            }
            for id in &ids {
                if covered.is_some_and(|covered| *id > covered) {
                    break;
                }
                match change_row(conn, &mut delete, [id])? {
                    Some(n) => deleted = deleted.saturating_add(n as u64),
                    None => {
                        self.failed += 1;
                        if self.failed > FAILED_MAX {
                            return Err(rusqlite::Error::SqliteFailure(
                                rusqlite::ffi::Error::new(CORRUPT_INDEX),
                                Some(format!(
                                    "more than {FAILED_MAX} rows whose key differs from the key in its index"
                                )),
                            ));
                        }
                        self.left.add(Why::KeyDiffers, table, *id);
                    }
                }
            }
            if covered.is_none() {
                return Ok(deleted);
            }
            after = covered;
            self.deadline.worked();
            if self.deadline.stop() {
                self.stopped = true;
                return Ok(deleted);
            }
        }
    }

    /// Deletes row `id` with `statement`, a delete by id of `table`; by row: a row that fails stays.
    pub(crate) fn delete_id(
        &mut self,
        conn: &Connection,
        table: &'static str,
        statement: &mut Statement<'_>,
        id: i64,
    ) -> rusqlite::Result<u64> {
        if !self.by_row {
            return Ok(statement.execute([id])? as u64);
        }
        Ok(match change_row(conn, statement, [id])? {
            Some(n) => n as u64,
            None => {
                self.left.add(Why::KeyDiffers, table, id);
                0
            }
        })
    }
}

/// The table and the condition of a `DELETE FROM <table> WHERE <condition>`.
fn parts(sql: &'static str) -> (&'static str, &'static str) {
    sql.strip_prefix("DELETE FROM ")
        .and_then(|rest| rest.split_once(" WHERE "))
        .unwrap_or(("", ""))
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

#[cfg(test)]
#[path = "damaged_key_tests.rs"]
mod tests;
