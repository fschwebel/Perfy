//! The daily check of the block tables' keys, and the repair of those whose right value is proven (item 635, BC-3931).
//!
//! SQLite keeps the key of a stored block (group or series, block start) in the table's record and in the entry of the
//! table's unique index. One damaged bit in either copy makes them differ ([`crate::damaged_key`]). `REINDEX` copies
//! every record's key to the index, right or wrong: with one damaged record among them, a row that every read found is
//! found by none any more. So the daily job repairs a table only when it can say, for each row whose two copies differ,
//! which copy is right, and proves the result before it commits.
//!
//! [`KeyCheck::run`] does three things for each of `raw_ticks`, `raw_chunk` and `proc_block`, once per UTC day, before the
//! daily steps:
//! 1. It walks the unique index ([`KeyCheck::walk`]). A sound store pays that only: the index is read, not the table, but
//!    for the entries of the days the steps work on and a tenth of the others, each compared with its record.
//! 2. When an entry is out of order, does not read or differs from its record, it compares every entry with its record
//!    ([`Whole`]). Both parts stop at the job's deadline and go on in the next call.
//! 3. [`Whole::decide`] takes, for each row that differs, the copy that is right, only from proof. When one row stays
//!    undecided, nothing is changed. Otherwise [`write`], in one transaction, rebuilds the index from the records, writes
//!    the right key to each record that was the damaged copy, and commits only when the index then holds exactly the keys
//!    expected: those of the sound rows and those decided. This part ends after [`WRITE_MAX`] at most and at a stop of the
//!    writer, with nothing changed ([`crate::interrupt::limited`]).
//!
//! A relabel planned before a repair is refused ([`repairs`]).

use crate::interrupt::{is_interrupt, limited};
use crate::jobs::{Deadline, mark, set_mark};
use crate::quarantine::column_data;
use crate::rollup::DAY_US;
use crate::seal::{BLOCK_4H_US, BLOCK_DAY_US, block_span_us};
use crate::typed::integer_at;
use perfy_model::time::Timestamp;
use rusqlite::{Connection, ErrorCode, OptionalExtension, TransactionBehavior};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

/// The key of a stored block: its group or series, and its start (µs).
type Key = (i64, i64);

/// The `job_state` mark that every repair raises ([`repairs`]).
const REPAIRS_KEY: &str = "keys/repairs";

/// The most rows of a table that is compared whole and repaired: the rebuild of an index sorts it in memory (cost:
/// storage.md section 10; DEC-81).
const ROWS_MAX: usize = 500_000;

/// The most rows whose two copies differ that a repair takes: one damaged page of an index holds a few hundred entries.
const DIFFERENT_MAX: usize = 1_024;

/// Entries of an index read at once by the comparison.
const ENTRIES: usize = 4_096;

/// Entries or rows compared between two looks at the clock: each may read a page of the table that is not in memory.
const LOOK: usize = 256;

/// The longest that one repair holds the writer, from the decisions to the commit.
const WRITE_MAX: Duration = Duration::from_secs(5);

/// The days after which a table that could not be repaired is compared whole again: the same rows would stay undecided
/// each day.
const REST_DAYS: i64 = 10;

/// The calls in which a walk or a repair of a table may meet an error (a failed read, a busy file, a full disk) or rows that
/// changed meanwhile, before the check goes on without it until the next UTC day.
const TRIES: u8 = 5;

#[cfg(test)]
thread_local! {
    /// Test seam: what a repair meets after the rebuild of the index.
    static MID: std::cell::Cell<Mid> = const { std::cell::Cell::new(Mid::Nothing) };
    /// Test seam: the walks that fail with an I/O error before one goes on.
    static WALK_FAILS: std::cell::Cell<u8> = const { std::cell::Cell::new(0) };
    /// Test seam: the limit in place of [`WRITE_MAX`].
    static LIMIT: std::cell::Cell<Duration> = const { std::cell::Cell::new(WRITE_MAX) };
}

#[cfg(test)]
#[derive(Debug, Clone, Copy)]
enum Mid {
    Nothing,
    /// The error of this SQLite result code.
    Fail(std::ffi::c_int),
    /// A statement that never ends.
    Endless,
}

/// How many repairs the store has had (`None`: none): a plan made from reads before a repair is not applied after it.
pub(crate) fn repairs(conn: &Connection) -> rusqlite::Result<Option<i64>> {
    Ok(mark(conn, REPAIRS_KEY)?.map(Timestamp::micros))
}

/// One of the tables checked, with the first column of its unique index.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Table {
    name: &'static str,
    owner: &'static str,
}

const TABLES: [Table; 3] = [
    Table {
        name: "raw_ticks",
        owner: "sample_group",
    },
    Table {
        name: "raw_chunk",
        owner: "series",
    },
    Table {
        name: "proc_block",
        owner: "sample_group",
    },
];

impl Table {
    /// The entries of the unique index in its order (id, owner, start), from its first one.
    fn walk(self) -> String {
        let Table { name, owner } = self;
        format!(
            "SELECT id, {owner}, block_start FROM {name} INDEXED BY sqlite_autoindex_{name}_1 \
             ORDER BY {owner}, block_start"
        )
    }

    /// `?1` entries of [`Table::walk`] (-1: all) after the first `?2`: found by their place, since a search by key passes
    /// over entries of an index out of order.
    fn entries(self) -> String {
        format!("{} LIMIT ?1 OFFSET ?2", self.walk())
    }

    /// The row ids of the table from `?1` on, read without the index.
    fn ids(self) -> String {
        format!(
            "SELECT id FROM {} NOT INDEXED WHERE id >= ?1 ORDER BY id",
            self.name
        )
    }

    /// The newest row id: every seal and every relabel of a label chunk raises it.
    fn newest(self, conn: &Connection) -> rusqlite::Result<Option<i64>> {
        let sql = format!("SELECT max(id) FROM {} NOT INDEXED", self.name);
        conn.query_row(&sql, [], |r| r.get(0))
    }

    /// The key in the record of row `?1`, read without the index.
    fn record(self) -> String {
        let Table { name, owner } = self;
        format!("SELECT {owner}, block_start FROM {name} NOT INDEXED WHERE id = ?1")
    }
}

/// The two integers of a row in columns `i` and `i + 1`; `None` when one is of another type.
fn key_at(r: &rusqlite::Row<'_>, i: usize) -> rusqlite::Result<Option<Key>> {
    Ok(integer_at(r, i)?.zip(integer_at(r, i + 1)?))
}

/// The groups and series of the catalogue.
#[derive(Default)]
struct Catalogue {
    /// The span of a group's blocks.
    groups: HashMap<i64, i64>,
    /// The group of a series.
    series: HashMap<i64, i64>,
}

impl Catalogue {
    fn load(conn: &Connection) -> rusqlite::Result<Catalogue> {
        let pairs = |sql: &str| -> rusqlite::Result<HashMap<i64, i64>> {
            let mut st = conn.prepare(sql)?;
            let mut rows = st.query([])?;
            let mut out = HashMap::new();
            while let Some(r) = rows.next()? {
                if let Some((id, value)) = key_at(r, 0)? {
                    out.insert(id, value);
                }
            }
            Ok(out)
        };
        let mut groups = pairs("SELECT id, period_us FROM sample_group")?;
        for period in groups.values_mut() {
            *period = block_span_us(*period);
        }
        Ok(Catalogue {
            groups,
            series: pairs("SELECT id, sample_group FROM series")?,
        })
    }

    /// The group of `owner` in `table`.
    fn group(&self, table: Table, owner: i64) -> Option<i64> {
        if table.name == "raw_chunk" {
            self.series.get(&owner).copied()
        } else {
            Some(owner)
        }
    }

    /// Whether a block can have `key`: its group or series exists, and its start is one of the group's blocks: a
    /// multiple of 4 h, or a midnight for a group sealed once a day. No flipped bit turns such a start into another one:
    /// 4 h are 2^12 x 3,515,625 µs, and no power of two is a multiple of an odd number above 1.
    fn possible(&self, table: Table, (owner, start): Key) -> bool {
        self.group(table, owner)
            .and_then(|g| self.groups.get(&g))
            .is_some_and(|span| {
                let of = if *span > BLOCK_4H_US {
                    BLOCK_DAY_US
                } else {
                    BLOCK_4H_US
                };
                start.rem_euclid(of) == 0
            })
    }
}

/// The keys found damaged in one table and set right ([`KeyRepairs`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Repaired {
    pub table: &'static str,
    /// The rows whose index entry was the damaged copy, and those whose record was, by id.
    pub entries: Vec<i64>,
    pub records: Vec<i64>,
}

/// A table that holds damaged keys and was left as it is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Refused {
    pub table: &'static str,
    pub why: String,
    /// The UTC days until it is checked again.
    pub days: i64,
}

/// What the check did in one daily job.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct KeyRepairs {
    pub repaired: Vec<Repaired>,
    pub refused: Vec<Refused>,
    /// The tables whose check met an error that tells nothing of their keys, with the error.
    pub unchecked: Vec<(&'static str, String)>,
}

impl std::fmt::Display for KeyRepairs {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let repaired = self.repaired.iter().map(|r| {
            format!(
                "repaired table {} of the store file: {} damaged key(s) set right and its index rebuilt, so that the \
                 blocks they hid are read again",
                r.table,
                r.entries.len() + r.records.len()
            )
        });
        let refused = self.refused.iter().map(|r| {
            format!(
                "table {} of the store file holds damaged keys that were not repaired: {}; nothing was changed, and the \
                 maintenance will check them again in {} day(s)",
                r.table, r.why, r.days
            )
        });
        let unchecked = self.unchecked.iter().map(|(table, why)| {
            format!(
                "the keys of table {table} in the store file could not be checked: {why}; the maintenance will check them \
                 again in 1 day(s)"
            )
        });
        let lines: Vec<String> = repaired.chain(refused).chain(unchecked).collect();
        f.write_str(&lines.join("; "))
    }
}

impl KeyRepairs {
    pub fn is_empty(&self) -> bool {
        self.repaired.is_empty() && self.refused.is_empty() && self.unchecked.is_empty()
    }

    pub(crate) fn append(&mut self, other: &KeyRepairs) {
        self.repaired.extend_from_slice(&other.repaired);
        self.refused.extend_from_slice(&other.refused);
        self.unchecked.extend_from_slice(&other.unchecked);
    }
}

/// Where the check of one UTC day stands. The writer keeps it across its passes; a restart checks again.
#[derive(Debug, Clone, Default)]
pub struct KeyCheck {
    /// Set when the writer is asked to stop: a repair under way ends with nothing changed.
    pub(crate) stopping: Arc<AtomicBool>,
    day: Option<i64>,
    /// The table being checked, the number of entries its walk saw and the key of the last one.
    table: usize,
    seen: i64,
    last: Option<Key>,
    /// The comparison of the table once its walk met a damage, and the calls its repair had to give up in.
    whole: Option<Whole>,
    tries: u8,
    /// The tables that hold a damaged key, or could not be walked.
    unsound: Vec<&'static str>,
    /// The day's search by type was done ([`KeyCheck::first_search`]).
    searched: bool,
}

/// The entries that the check compares with their records: those of blocks that start at or after `from` (a step still
/// rolls up or compacts them) or before `until` (the raw retention deletes them), and one day in [`OLD_DAYS`] of the
/// others, another one each day.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Compared {
    pub from: i64,
    pub until: i64,
}

/// In how many days the check compares each entry of the days that no step works on with its record: such an entry is in
/// its place, but its row id may be damaged. Each comparison reads a page of the table.
const OLD_DAYS: i64 = 10;

impl Compared {
    /// Whether the block that starts at `start` is compared on the UTC day `day` (its start, µs).
    fn holds(self, start: i64, day: i64) -> bool {
        start >= self.from
            || start < self.until
            || start.div_euclid(DAY_US).rem_euclid(OLD_DAYS)
                == day.div_euclid(DAY_US).rem_euclid(OLD_DAYS)
    }
}

/// How the walk of one table ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Walk {
    Sound,
    /// An entry is out of order, holds no pair of integers, does not read or differs from its record.
    Damaged,
    /// Another entry stands at the place reached: rows were stored or deleted since the last call.
    Moved,
    /// The deadline passed.
    Stopped,
}

/// How one call of [`KeyCheck::repair`] ended.
enum Repair {
    /// Every entry equals its record, in order.
    Sound,
    Done(Repaired),
    /// The table stays as it is, for this reason.
    Undecided(String),
    /// The rows changed since the comparison.
    Changed,
    /// The deadline passed, or the writer stops.
    Stopped,
}

impl KeyCheck {
    /// A check of the UTC day `day` that repaired nothing: the tests of what the daily steps do then.
    #[cfg(test)]
    pub(crate) fn unrepaired(conn: &Connection, day: i64) -> KeyCheck {
        let all = Compared {
            from: i64::MIN,
            until: i64::MIN,
        };
        let damaged = |table: &Table| {
            let mut check = KeyCheck::default();
            let walked = check.walk(conn, *table, &Catalogue::default(), all, &Deadline::none());
            !matches!(walked, Ok(Walk::Sound))
        };
        KeyCheck {
            day: Some(day),
            table: TABLES.len(),
            unsound: TABLES
                .iter()
                .filter(|t| damaged(t))
                .map(|t| t.name)
                .collect(),
            ..KeyCheck::default()
        }
    }

    /// Whether the days may be compacted: the raw tables were walked and hold no damaged key ([`crate::compact`]).
    pub(crate) fn compacts(&self) -> bool {
        crate::compact::RAW_TABLES.iter().all(|table| {
            TABLES.iter().take(self.table).any(|t| t.name == *table)
                && !self.unsound.contains(table)
        })
    }

    /// True once per UTC day: the search for rows whose key is not an integer walks the same indexes again.
    pub(crate) fn first_search(&mut self) -> bool {
        !std::mem::replace(&mut self.searched, true)
    }

    /// Checks and repairs the block tables until `deadline`: false when it passed before the last table was done; the
    /// next call goes on. Nothing more on the UTC day `day` (its start, µs) once done. A table that fails is kept in
    /// `report`, and the check goes on with the next one. While `disk_full`, a repair waits for a later call and the
    /// steps go on without it.
    ///
    /// `Err`: a repair met a busy file or a full disk, or the walk an error that is no damage (a failed read). The caller
    /// ends the job, as when a step of it meets them, and the next call tries again, [`TRIES`] times: the steps wait for
    /// the repair, since a rollup written before it stays without the blocks it gives back.
    pub(crate) fn run(
        &mut self,
        conn: &Connection,
        day: i64,
        compared: Compared,
        disk_full: bool,
        deadline: &Deadline,
        report: &mut KeyRepairs,
    ) -> rusqlite::Result<bool> {
        if self.day != Some(day) {
            *self = KeyCheck {
                stopping: Arc::clone(&self.stopping),
                day: Some(day),
                ..KeyCheck::default()
            };
        }
        while let Some(table) = TABLES.get(self.table).copied() {
            if self.whole.is_none() {
                // A catalogue that does not read: every entry is compared with its record.
                let catalogue = Catalogue::load(conn).unwrap_or_default();
                match self.walk(conn, table, &catalogue, compared, deadline) {
                    Ok(Walk::Stopped) => return Ok(false),
                    Ok(Walk::Sound) => {}
                    Ok(Walk::Moved) if self.tries < TRIES => {
                        self.tries += 1;
                        (self.seen, self.last) = (0, None);
                        continue;
                    }
                    Ok(Walk::Moved) => {
                        self.unsound.push(table.name);
                        let why = "its rows changed during each walk".to_owned();
                        report.unchecked.push((table.name, why));
                    }
                    Ok(Walk::Damaged) => {
                        self.unsound.push(table.name);
                        if !rests(conn, table, day) {
                            (self.whole, self.tries) = (Some(Whole::new()), 0);
                            continue;
                        }
                    }
                    Err(e) if self.tries < TRIES => {
                        self.tries += 1;
                        return Err(e);
                    }
                    Err(e) => {
                        self.unsound.push(table.name);
                        report.unchecked.push((table.name, e.to_string()));
                    }
                }
            } else if disk_full {
                return Ok(true);
            } else {
                let mut refuse = |why: String, days: i64| {
                    if days == REST_DAYS {
                        // Best effort: without the mark, the table is compared again on the next UTC day.
                        let until = day.saturating_add(REST_DAYS * DAY_US);
                        let _ = set_mark(conn, &rest_key(table), Timestamp::from_micros(until));
                    }
                    report.refused.push(Refused {
                        table: table.name,
                        why,
                        days,
                    });
                };
                match self.repair(conn, table, deadline) {
                    Ok(Repair::Stopped) => return Ok(false),
                    Ok(Repair::Sound) => self.unsound.retain(|name| *name != table.name),
                    Ok(Repair::Done(repaired)) => {
                        self.unsound.retain(|name| *name != table.name);
                        report.repaired.push(repaired);
                        deadline.worked();
                    }
                    Ok(Repair::Undecided(why)) => refuse(why, REST_DAYS),
                    Ok(Repair::Changed) if self.tries < TRIES => {
                        self.tries += 1;
                        self.whole = Some(Whole::new());
                        continue;
                    }
                    Ok(Repair::Changed) => {
                        refuse("its rows changed during each comparison".to_owned(), 1);
                    }
                    Err(e) if is_transient(&e) && self.tries < TRIES => {
                        self.tries += 1;
                        return Err(e);
                    }
                    Err(e) if is_transient(&e) => refuse(e.to_string(), 1),
                    Err(e) => refuse(e.to_string(), REST_DAYS),
                }
            }
            *self = KeyCheck {
                stopping: Arc::clone(&self.stopping),
                day: self.day,
                table: self.table + 1,
                unsound: std::mem::take(&mut self.unsound),
                searched: self.searched,
                ..KeyCheck::default()
            };
        }
        Ok(true)
    }

    /// Walks the unique index of `table` in its order, from the last entry seen. An entry that no block of `catalogue`
    /// can have, and those that `compared` names, are compared with their records.
    fn walk(
        &mut self,
        conn: &Connection,
        table: Table,
        catalogue: &Catalogue,
        compared: Compared,
        deadline: &Deadline,
    ) -> rusqlite::Result<Walk> {
        #[cfg(test)]
        if let Some(left) = WALK_FAILS.with(std::cell::Cell::get).checked_sub(1) {
            WALK_FAILS.with(|n| n.set(left));
            let error = rusqlite::ffi::Error::new(rusqlite::ffi::SQLITE_IOERR);
            return Err(rusqlite::Error::SqliteFailure(error, None));
        }
        let mut walk = || -> rusqlite::Result<Walk> {
            let mut record = conn.prepare(&table.record())?;
            let mut st = conn.prepare(&table.entries())?;
            let mut rows = st.query((-1, self.seen.saturating_sub(1).max(0)))?;
            if self.seen > 0 {
                let found = rows.next()?.map(|r| key_at(r, 1)).transpose()?;
                if found.flatten() != self.last {
                    return Ok(Walk::Moved);
                }
            }
            let mut steps = 0;
            while let Some(r) = rows.next()? {
                let key = key_at(r, 1)?;
                let Some(at) = key.filter(|_| key > self.last) else {
                    return Ok(Walk::Damaged);
                };
                let compare =
                    compared.holds(at.1, self.day.unwrap_or(0)) || !catalogue.possible(table, at);
                if compare && record_key(&mut record, r.get(0)?)? != Record::Key(at) {
                    return Ok(Walk::Damaged);
                }
                self.last = key;
                self.seen = self.seen.saturating_add(1);
                steps += 1;
                if steps % LOOK == 0 {
                    deadline.worked();
                    if deadline.stop() {
                        return Ok(Walk::Stopped);
                    }
                }
            }
            Ok(Walk::Sound)
        };
        match walk() {
            Err(e) if is_corrupt(&e) => Ok(Walk::Damaged),
            walked => walked,
        }
    }

    /// Goes on with the comparison of `table` until `deadline`, then decides and writes the repair.
    fn repair(
        &mut self,
        conn: &Connection,
        table: Table,
        deadline: &Deadline,
    ) -> rusqlite::Result<Repair> {
        let undecided = |why: &str| Ok(Repair::Undecided(why.to_owned()));
        let Some(whole) = &mut self.whole else {
            return Ok(Repair::Changed);
        };
        let read = whole.read(conn, table, deadline)?;
        if matches!(read, Read::Stopped) {
            return Ok(Repair::Stopped);
        }
        if table.newest(conn)? != whole.newest {
            return Ok(Repair::Changed);
        }
        if let Read::Refused(why) = read {
            return undecided(why);
        }
        #[cfg(test)]
        let limit = LIMIT.with(std::cell::Cell::get);
        #[cfg(not(test))]
        let limit = WRITE_MAX;
        let repaired = limited(conn, limit, &self.stopping, |check| {
            let (decided, expected) = match whole.decide(conn, table, check)? {
                Ok(decided) => decided,
                Err(why) => return undecided(why),
            };
            if decided.is_empty() && whole.is_sound() {
                return Ok(Repair::Sound);
            }
            // The entries make room for the rebuild.
            *whole = Whole::new();
            write(conn, table, &decided, &expected)
        });
        // SQLite does not end a transaction whose ROLLBACK was interrupted too.
        if !conn.is_autocommit() {
            conn.execute_batch("ROLLBACK")?;
        }
        match repaired {
            Err(e) if is_interrupt(&e) && self.stopping.load(Ordering::SeqCst) => {
                Ok(Repair::Stopped)
            }
            Err(e) if is_interrupt(&e) => Ok(Repair::Undecided(format!(
                "the repair did not end within {} s",
                WRITE_MAX.as_secs()
            ))),
            repaired => repaired,
        }
    }
}

/// The mark until which `table` is not compared whole again.
fn rest_key(table: Table) -> String {
    format!("keys/rest/{}", table.name)
}

/// Whether `table` is not compared whole on the UTC day `day`. A mark further away than a check sets it is a damaged one.
fn rests(conn: &Connection, table: Table, day: i64) -> bool {
    let until = mark(conn, &rest_key(table)).ok().flatten();
    until.is_some_and(|until| {
        (day.saturating_add(1)..=day.saturating_add(REST_DAYS * DAY_US)).contains(&until.micros())
    })
}

/// The key in a row's record.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Record {
    /// No row has the id.
    Missing,
    /// The record holds no pair of integers, or does not read.
    Broken,
    Key(Key),
}

impl Record {
    fn key(self) -> Option<Key> {
        match self {
            Record::Key(key) => Some(key),
            Record::Missing | Record::Broken => None,
        }
    }
}

fn record_key(record: &mut rusqlite::Statement<'_>, id: i64) -> rusqlite::Result<Record> {
    match record.query_row([id], |r| key_at(r, 0)).optional() {
        Ok(None) => Ok(Record::Missing),
        Ok(Some(None)) => Ok(Record::Broken),
        Ok(Some(Some(key))) => Ok(Record::Key(key)),
        Err(e) if is_corrupt(&e) => Ok(Record::Broken),
        Err(e) => Err(e),
    }
}

/// True when SQLite found an entry, a record or a page that does not read (SQLITE_CORRUPT).
fn is_corrupt(e: &rusqlite::Error) -> bool {
    e.sqlite_error_code() == Some(ErrorCode::DatabaseCorrupt)
}

/// True for an error that a later try may not meet: a busy file, a full disk.
fn is_transient(e: &rusqlite::Error) -> bool {
    matches!(
        e.sqlite_error_code(),
        Some(ErrorCode::DatabaseBusy | ErrorCode::DatabaseLocked | ErrorCode::DiskFull)
    )
}

/// An entry of a unique index: its row id and its key (`None`: not a pair of integers).
#[derive(Debug, Clone, Copy)]
struct Entry {
    id: i64,
    key: Option<Key>,
}

/// A row whose entry does not equal its record.
#[derive(Debug, Clone, Copy)]
struct Different {
    id: i64,
    /// The place of its entry in the index, with the entry's key; `None`: no entry names the row.
    entry: Option<(usize, Option<Key>)>,
    record: Record,
}

/// The copy of a row's key that is right.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Right {
    /// The entry's key: the record was damaged, and held this key.
    Entry(Key, Record),
    /// The record's key: the entry was damaged (its key, its row id, or all of it).
    Record(Key),
}

/// A row that differs, by id, with its right key.
type Decided = (i64, Right);

/// The keys and row ids that the repaired index has to hold, in its order.
type Expected = Vec<(Key, i64)>;

/// How one call of [`Whole::read`] ended.
enum Read {
    All,
    Stopped,
    /// The table is not repaired, for this reason.
    Refused(&'static str),
}

/// Every entry of a table's unique index compared with its record.
#[derive(Debug, Clone)]
struct Whole {
    /// The newest row id when the comparison began ([`Table::newest`]).
    newest: Option<i64>,
    /// The entries, in the order of the index. BOUND: [`ROWS_MAX`] of 32 bytes.
    entries: Vec<Entry>,
    /// The row ids of the entries with their places, by id, once every entry is read; those before `next` are compared.
    by_id: Option<Vec<(i64, usize)>>,
    next: usize,
    /// The next row id of the table; `None`: every row is compared.
    next_row: Option<i64>,
    different: Vec<Different>,
    /// The places of the entries that name no row, or a row that has its own entry.
    strays: Vec<usize>,
}

const NOT_ONE_EACH: &str = "its index does not hold one entry per row";
const NOT_PROVEN: &str = "which copy of a key is right is not proven";

impl Whole {
    fn new() -> Whole {
        Whole {
            newest: None,
            entries: Vec::new(),
            by_id: None,
            next: 0,
            next_row: Some(i64::MIN),
            different: Vec::new(),
            strays: Vec::new(),
        }
    }

    /// Reads the entries, then the rows, until `deadline`.
    fn read(
        &mut self,
        conn: &Connection,
        table: Table,
        deadline: &Deadline,
    ) -> rusqlite::Result<Read> {
        if self.entries.is_empty() {
            self.newest = table.newest(conn)?;
        }
        while self.by_id.is_none() {
            if let Some(why) = self.read_entries(conn, table)? {
                return Ok(Read::Refused(why));
            }
            deadline.worked();
            if deadline.stop() {
                return Ok(Read::Stopped);
            }
        }
        self.read_rows(conn, table, deadline)
    }

    /// Reads the next [`ENTRIES`] entries; the reason when the table is not repaired. An entry that does not read may stand
    /// for a damaged cell of the index page, by which a rebuild, which frees the pages of the old index, would free a page
    /// of another table.
    fn read_entries(
        &mut self,
        conn: &Connection,
        table: Table,
    ) -> rusqlite::Result<Option<&'static str>> {
        let from = self.entries.len();
        let mut st = conn.prepare(&table.entries())?;
        let mut rows = st.query((ENTRIES as i64, from as i64))?;
        loop {
            match rows.next() {
                Ok(Some(r)) => self.entries.push(Entry {
                    id: r.get(0)?,
                    key: key_at(r, 1)?,
                }),
                Ok(None) => break,
                Err(e) if is_corrupt(&e) => return Ok(Some("an entry of its index does not read")),
                Err(e) => return Err(e),
            }
        }
        if self.entries.len() > ROWS_MAX {
            return Ok(Some("the table has more rows than a repair takes"));
        }
        if self.entries.len() - from < ENTRIES {
            let entries = self.entries.iter().enumerate();
            let mut by_id: Vec<_> = entries.map(|(at, e)| (e.id, at)).collect();
            by_id.sort_unstable();
            self.by_id = Some(by_id);
        }
        Ok(None)
    }

    /// Compares the rows with the entries that name them, in the order of the ids.
    fn read_rows(
        &mut self,
        conn: &Connection,
        table: Table,
        deadline: &Deadline,
    ) -> rusqlite::Result<Read> {
        let Some(next_row) = self.next_row else {
            return Ok(Read::All);
        };
        let by_id = self.by_id.as_deref().unwrap_or_default();
        let mut record = conn.prepare(&table.record())?;
        let mut st = conn.prepare(&table.ids())?;
        let mut rows = st.query([next_row])?;
        let mut steps = 0;
        while let Some(r) = rows.next()? {
            let id: i64 = r.get(0)?;
            if self.next_row.is_none_or(|next| id < next) {
                return Ok(Read::Refused("its rows are out of order"));
            }
            let record = record_key(&mut record, id)?;
            // Of the entries that name the row, the one that equals its record is its own.
            let mut own: Option<(usize, Option<Key>)> = None;
            while let Some((named, at)) = by_id.get(self.next).copied()
                && named <= id
            {
                self.next += 1;
                let key = self.entries.get(at).and_then(|e| e.key);
                if named < id {
                    self.strays.push(at);
                } else if own.is_none() {
                    own = Some((at, key));
                } else if key.is_some() && key == record.key() {
                    self.strays.extend(own.replace((at, key)).map(|(at, _)| at));
                } else {
                    self.strays.push(at);
                }
            }
            if own.is_none_or(|(_, key)| key.is_none() || key != record.key()) {
                self.different.push(Different {
                    id,
                    entry: own,
                    record,
                });
            }
            if self.different.len() + self.strays.len() > DIFFERENT_MAX {
                return Ok(Read::Refused("too many keys are damaged"));
            }
            self.next_row = id.checked_add(1);
            steps += 1;
            if steps % LOOK == 0 {
                deadline.worked();
                if deadline.stop() {
                    return Ok(Read::Stopped);
                }
            }
        }
        self.next_row = None;
        let rest = by_id.get(self.next..).unwrap_or_default();
        if self.different.len() + self.strays.len() + rest.len() > DIFFERENT_MAX {
            return Ok(Read::Refused("too many keys are damaged"));
        }
        self.strays.extend(rest.iter().map(|(_, at)| at));
        Ok(Read::All)
    }

    /// The places of the entries that do not equal the record of their row.
    fn apart(&self) -> HashSet<usize> {
        let different = self.different.iter().filter_map(|d| d.entry);
        different
            .map(|(at, _)| at)
            .chain(self.strays.iter().copied())
            .collect()
    }

    /// The entries that equal their records, in the order of the index.
    fn sound<'a>(&'a self, apart: &'a HashSet<usize>) -> impl Iterator<Item = (Key, i64)> + 'a {
        let entries = self.entries.iter().enumerate();
        entries
            .filter(|(at, _)| !apart.contains(at))
            .filter_map(|(_, e)| Some((e.key?, e.id)))
    }

    /// Whether every entry equals its record, in order.
    fn is_sound(&self) -> bool {
        self.different.is_empty()
            && self.strays.is_empty()
            && self.entries.is_sorted_by(|a, b| a.key < b.key)
    }

    /// The right key of each row that differs, and every key with its row id as the repaired index will hold them; `Err`
    /// of the reason when one is not proven.
    ///
    /// A copy is the damaged one when no block can have its key ([`Catalogue::possible`]). The entry is it too when a row
    /// whose two copies agree has its key, or when it does not lie between its two neighbours, provided that every entry of
    /// a sound row is in its place and both neighbours are such entries. The record is it when such a row that was stored
    /// before (a smaller row id) has its key, since SQLite refuses a second row with a stored key. A row stored after it
    /// proves nothing: with the entry damaged, a relabel does not find the row and stores another one with the right key.
    /// Nor does the place of a record's key: the blocks sealed after a damage of the entry are inserted by the damaged
    /// key. When neither copy fails, the rows beside the block decide ([`beside`]). A record is taken as damaged only when
    /// the rest of it reads as a block of the right key ([`whole_block`]): a changed serial type shifts the values after
    /// it.
    ///
    /// An entry that names no row, or a row that has its own entry, is the one of a row without an entry whose record holds
    /// the same key: the row id was the damaged value.
    fn decide(
        &self,
        conn: &Connection,
        table: Table,
        check: &dyn Fn() -> rusqlite::Result<()>,
    ) -> rusqlite::Result<Result<(Vec<Decided>, Expected), &'static str>> {
        let catalogue = match Catalogue::load(conn) {
            Err(e) if is_corrupt(&e) => {
                return Ok(Err("the tables sample_group and series do not read"));
            }
            catalogue => catalogue?,
        };
        let lost: HashSet<Key> = self
            .different
            .iter()
            .filter(|d| d.entry.is_none())
            .filter_map(|d| d.record.key())
            .collect();
        let key_of = |at: usize| self.entries.get(at).and_then(|e| e.key);
        let strays: HashSet<Key> = self.strays.iter().filter_map(|at| key_of(*at)).collect();
        let rows_lost = self.different.iter().filter(|d| d.entry.is_none()).count();
        if strays != lost || strays.len() != self.strays.len() || lost.len() != rows_lost {
            return Ok(Err(NOT_ONE_EACH));
        }
        let apart = self.apart();
        let placed = self.sound(&apart).is_sorted_by(|a, b| a.0 < b.0);
        let copies = |d: &Different| (d.entry.and_then(|(_, key)| key), d.record.key());
        let keys: HashSet<Key> = self
            .different
            .iter()
            .flat_map(|d| <[Option<Key>; 2]>::from(copies(d)))
            .flatten()
            .collect();
        let taken: HashMap<Key, i64> = self
            .sound(&apart)
            .filter(|(key, _)| keys.contains(key))
            .collect();
        let moved = moved_starts(conn, &keys)?;
        let out_of_place = |at: usize, key: Key| {
            let before = at.checked_sub(1);
            let after = Some(at + 1).filter(|at| *at < self.entries.len());
            placed
                && [before, after]
                    .iter()
                    .flatten()
                    .all(|at| !apart.contains(at))
                && !(before.is_none_or(|at| key_of(at) < Some(key))
                    && after.is_none_or(|at| Some(key) < key_of(at)))
        };
        let possible = |key: &Key| catalogue.possible(table, *key);
        let mut decided = Vec::with_capacity(self.different.len());
        for d in &self.different {
            check()?;
            let (entry, record) = copies(d);
            let place = d.entry.map(|(at, _)| at);
            let entry = entry.filter(|key| possible(key) && !taken.contains_key(key));
            let record = record.filter(possible);
            let holder = record.and_then(|key| taken.get(&key));
            let right = match (entry, record) {
                (Some(e), None) => Some(Right::Entry(e, d.record)),
                (Some(e), Some(_)) if holder.is_some_and(|holder| *holder < d.id) => {
                    Some(Right::Entry(e, d.record))
                }
                (None, Some(r)) if holder.is_none() => Some(Right::Record(r)),
                (Some(e), Some(r))
                    if holder.is_none() && place.is_some_and(|at| out_of_place(at, e)) =>
                {
                    Some(Right::Record(r))
                }
                (Some(e), Some(r)) => {
                    let beside = |key: Key| beside(conn, table, &catalogue, &moved, key);
                    match (beside(e)?, beside(r)?) {
                        (Some(true), Some(false)) => Some(Right::Entry(e, d.record)),
                        (Some(false), Some(true)) if holder.is_none() => Some(Right::Record(r)),
                        _ => None,
                    }
                }
                (None, _) => None,
            };
            match right {
                Some(Right::Entry(e, _)) if !whole_block(conn, table, d.id, e)? => {
                    return Ok(Err(NOT_PROVEN));
                }
                Some(right) => decided.push((d.id, right)),
                None => return Ok(Err(NOT_PROVEN)),
            }
        }
        let right_keys = decided.iter().map(|(id, right)| match right {
            Right::Entry(key, _) | Right::Record(key) => (*key, *id),
        });
        let mut expected: Expected = self.sound(&apart).chain(right_keys).collect();
        expected.sort_unstable();
        // Two rows with one key.
        if !expected.is_sorted_by(|a, b| a.0 < b.0) {
            return Ok(Err(NOT_PROVEN));
        }
        Ok(Ok((decided, expected)))
    }
}

/// The starts of `keys` at which a raw row was moved to quarantine, in one read of that table.
fn moved_starts(conn: &Connection, keys: &HashSet<Key>) -> rusqlite::Result<HashSet<i64>> {
    let mut moved = HashSet::new();
    if keys.is_empty() {
        return Ok(moved);
    }
    let starts: HashSet<i64> = keys.iter().map(|(_, start)| *start).collect();
    let mut st = conn.prepare(concat!(
        "SELECT ",
        column_data!("ts"),
        " FROM quarantine WHERE ",
        column_data!("origin"),
        " IN ('raw_ticks', 'raw_chunk')"
    ))?;
    let mut rows = st.query([])?;
    while let Some(r) = rows.next()? {
        moved.extend(integer_at(r, 0)?.filter(|start| starts.contains(start)));
    }
    Ok(moved)
}

/// Whether the rows that a seal writes beside a block of `key` are stored: the ticks of the group for a chunk and a
/// process block, a chunk of the group for a ticks row. `None` when a raw row of that start was moved to quarantine, or
/// may be in a quarantine that the step to schema v3 set aside ([`crate::quarantine_step::may_hold`], BC-3976): its
/// absence proves nothing.
fn beside(
    conn: &Connection,
    table: Table,
    catalogue: &Catalogue,
    moved: &HashSet<i64>,
    key: Key,
) -> rusqlite::Result<Option<bool>> {
    // The longest block that starts there: the event of a row whose start was damaged is at its first tick.
    let from = Timestamp::from_micros(key.1);
    let to = Timestamp::from_micros(key.1.saturating_add(BLOCK_DAY_US));
    if moved.contains(&key.1) || crate::quarantine_step::may_hold(conn, from, to)? {
        return Ok(None);
    }
    let Some(group) = catalogue.group(table, key.0) else {
        return Ok(Some(false));
    };
    let sql = if table.name == "raw_ticks" {
        "SELECT EXISTS (SELECT 1 FROM series s JOIN raw_chunk c ON c.series = s.id \
         WHERE s.sample_group = ?1 AND c.block_start = ?2)"
    } else {
        "SELECT EXISTS (SELECT 1 FROM raw_ticks WHERE sample_group = ?1 AND block_start = ?2)"
    };
    conn.query_row(sql, (group, key.1), |r| r.get(0)).map(Some)
}

/// Whether the values of row `id` after its key read as those of a block that starts at `key`'s start: its blob decodes,
/// with the counts the row states, and, for ticks, its first tick lies in the block.
fn whole_block(conn: &Connection, table: Table, id: i64, key: Key) -> rusqlite::Result<bool> {
    let in_block = |t: Timestamp| (key.1..key.1.saturating_add(BLOCK_DAY_US)).contains(&t.micros());
    let sql = match table.name {
        "raw_ticks" => concat!(
            "SELECT tick_count, ",
            crate::ticks::ticks_data!("data"),
            " FROM raw_ticks NOT INDEXED WHERE id = ?1"
        ),
        "raw_chunk" => concat!(
            "SELECT valid_count, ",
            crate::chunk::chunk_data!("data"),
            " FROM raw_chunk NOT INDEXED WHERE id = ?1"
        ),
        _ => "SELECT tick_count, data FROM proc_block NOT INDEXED WHERE id = ?1",
    };
    let whole = conn
        .query_row(sql, [id], |r| {
            let count = integer_at(r, 0)?.and_then(|n| usize::try_from(n).ok());
            let data = r.get_ref(1)?;
            Ok(match table.name {
                "raw_ticks" => crate::ticks::stored(data)
                    .ok()
                    .and_then(|b| crate::ticks::decode_ticks(b).ok())
                    .is_some_and(|t| {
                        Some(t.len()) == count && t.first().is_some_and(|t| in_block(*t))
                    }),
                "raw_chunk" => crate::chunk::stored(data)
                    .ok()
                    .and_then(|b| crate::chunk::decode_chunk(b).ok())
                    .is_some_and(|c| {
                        Some(c.iter().filter(|s| s.usable().is_some()).count()) == count
                    }),
                _ => data
                    .as_blob()
                    .ok()
                    .and_then(|b| crate::procs::decode_proc_block(b).ok())
                    .is_some_and(|t| {
                        Some(t.len()) == count && t.first().is_some_and(|t| in_block(t.tick))
                    }),
            })
        })
        .optional();
    match whole {
        Ok(whole) => Ok(whole == Some(true)),
        Err(e) if is_corrupt(&e) => Ok(false),
        Err(e) => Err(e),
    }
}

/// Writes the `decided` keys of `table` and rebuilds its index, in one transaction that commits only when the index then
/// holds the `expected` keys and row ids and nothing else ([`Repair::Changed`] otherwise).
fn write(
    conn: &Connection,
    table: Table,
    decided: &[Decided],
    expected: &[(Key, i64)],
) -> rusqlite::Result<Repair> {
    let tx = rusqlite::Transaction::new_unchecked(conn, TransactionBehavior::Immediate)?;
    let Table { name, owner } = table;
    let mut set = tx.prepare(&format!(
        "UPDATE {name} SET {owner} = ?2, block_start = ?3 WHERE id = ?1"
    ))?;
    // A damaged record that holds the key of another row: the index could not be built with both. The other row waits
    // at a start that no block has.
    let mut parked: Vec<(i64, Key)> = Vec::new();
    for (_, right) in decided {
        if let Right::Entry(_, Record::Key(held)) = right
            && let Ok(at) = expected.binary_search_by_key(held, |(key, _)| *key)
            && let Some((_, other)) = expected.get(at)
        {
            let free = i64::MIN.saturating_add(1 + parked.len() as i64);
            if set.execute((other, held.0, free))? != 1 {
                return Ok(Repair::Changed);
            }
            parked.push((*other, *held));
        }
    }
    // `name` is one of this module's table names, never a stored value.
    tx.execute_batch(&format!("REINDEX {name}"))?;
    crate::failpoint::hit(crate::failpoint::KEY_REPAIR_MID);
    #[cfg(test)]
    match MID.with(std::cell::Cell::get) {
        Mid::Nothing => {}
        Mid::Fail(code) => {
            let error = rusqlite::ffi::Error::new(code);
            return Err(rusqlite::Error::SqliteFailure(error, None));
        }
        Mid::Endless => tx.query_row(
            "WITH RECURSIVE c(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM c) SELECT count(*) FROM c",
            [],
            |_| Ok(()),
        )?,
    }
    let mut done = Repaired {
        table: name,
        entries: Vec::new(),
        records: Vec::new(),
    };
    for (id, right) in decided {
        match right {
            Right::Entry(key, _) => {
                parked.push((*id, *key));
                done.records.push(*id);
            }
            Right::Record(_) => done.entries.push(*id),
        }
    }
    // The damaged records first: they give the keys of the parked rows free.
    for (id, key) in parked.iter().rev() {
        if set.execute((id, key.0, key.1))? != 1 {
            return Ok(Repair::Changed);
        }
    }
    drop(set);
    {
        let mut st = tx.prepare(&table.walk())?;
        let mut rows = st.query([])?;
        let mut expected = expected.iter();
        while let Some(r) = rows.next()? {
            if expected.next().copied() != key_at(r, 1)?.zip(Some(r.get(0)?)) {
                return Ok(Repair::Changed);
            }
        }
        if expected.next().is_some() {
            return Ok(Repair::Changed);
        }
    }
    let repairs = repairs(&tx)?.unwrap_or(0).saturating_add(1);
    set_mark(&tx, REPAIRS_KEY, Timestamp::from_micros(repairs))?;
    tx.commit()?;
    Ok(Repair::Done(done))
}

#[cfg(test)]
#[path = "key_repair_tests.rs"]
mod tests;
