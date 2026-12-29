//! The daily check of the block tables' keys, and the repair of those whose right value is proven (item 635, BC-3931).
//!
//! SQLite keeps the key of a stored block (group or series, block start) in the table's record and in the entry of the
//! table's unique index. One damaged bit in either copy makes them differ ([`crate::damaged_key`]). `REINDEX` copies
//! every record's key to the index, right or wrong: with one damaged record among them, a row that every read found is
//! found by none any more. So the daily job repairs a table only when it can say, for each row whose two copies differ,
//! which copy is right, and proves the result before it commits.
//!
//! [`KeyCheck::run`] walks the unique indexes of `raw_ticks`, `raw_chunk` and `proc_block` once per UTC day, before the
//! daily steps, until the job's deadline, going on in the next call. A sound store pays that walk only: the index is
//! read, not the table, but for the entries of the days the steps work on (not rolled up or compacted yet, or past the
//! raw retention) and a tenth of the others, each compared with its record. An entry out of order, one that no block can have, or one that differs
//! from its record sends the table to [`repair`].
//!
//! [`repair`] compares every entry with its record; for each that differs, [`decide`] takes the copy that is right only
//! from proof. When one row stays undecided, nothing is changed. Otherwise, in one transaction, it rebuilds the index
//! from the records, writes the right key to each record that was the damaged copy, and then checks, before the COMMIT,
//! that every entry equals its record and is in order, that each decided row has its key, that every other entry
//! is the one it was, and that no row came or went; otherwise it rolls back. Nothing is retried after it, and the steps
//! read the store after it. A relabel planned before a repair is refused ([`repairs`]).

use crate::jobs::{Deadline, mark, set_mark};
use crate::rollup::DAY_US;
use crate::seal::{BLOCK_4H_US, BLOCK_DAY_US, block_span_us};
use crate::typed::integer_at;
use perfy_model::time::Timestamp;
use rusqlite::{Connection, OptionalExtension, TransactionBehavior};
use std::collections::HashMap;

/// The key of a stored block: its group or series, and its start (µs).
type Key = (i64, i64);

/// The `job_state` mark that every repair raises ([`repairs`]).
const REPAIRS_KEY: &str = "keys/repairs";

/// The most rows of a table a repair takes: it runs whole on the writer thread, between two commands (cost: storage.md
/// section 10). A store kept for ten years with 500 series holds about 1.8 million chunks.
const REPAIR_ROWS_MAX: u64 = 4_000_000;

/// The most rows whose two copies differ that a repair takes: one damaged page of an index holds a few hundred entries.
const DIFFERENT_MAX: usize = 1_024;

/// Entries walked between two looks at the clock.
const WALK_STEP: u32 = 4_096;

#[cfg(test)]
thread_local! {
    /// Test seam: the SQLite result code with which a repair fails after the rebuild of the index (a full disk, a
    /// statement stopped).
    static FAIL_MID: std::cell::Cell<Option<std::ffi::c_int>> = const { std::cell::Cell::new(None) };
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
        format!("SELECT id, {owner}, block_start FROM {name} ORDER BY {owner}, block_start")
    }

    /// [`Table::walk`] from after the key (`?1`, `?2`).
    fn walk_from(self) -> String {
        let Table { name, owner } = self;
        format!(
            "SELECT id, {owner}, block_start FROM {name} WHERE ({owner}, block_start) > (?1, ?2) \
             ORDER BY {owner}, block_start"
        )
    }

    /// [`Table::walk`] from the last entry back.
    fn walk_back(self) -> String {
        let Table { name, owner } = self;
        format!(
            "SELECT id, {owner}, block_start FROM {name} ORDER BY {owner} DESC, block_start DESC"
        )
    }

    /// The row ids of the table, read without the index.
    fn ids(self) -> String {
        format!("SELECT id FROM {} NOT INDEXED", self.name)
    }

    /// The key in the record of row `?1`, read without the index.
    fn record(self) -> String {
        let Table { name, owner } = self;
        format!("SELECT {owner}, block_start FROM {name} NOT INDEXED WHERE id = ?1")
    }

    /// The row found by the key (`?1`, `?2`).
    fn by_key(self) -> String {
        let Table { name, owner } = self;
        format!("SELECT id FROM {name} WHERE {owner} = ?1 AND block_start = ?2")
    }
}

/// The two integers of a row in columns `i` and `i + 1`; `None` when one is of another type.
fn key_at(r: &rusqlite::Row<'_>, i: usize) -> rusqlite::Result<Option<Key>> {
    Ok(integer_at(r, i)?.zip(integer_at(r, i + 1)?))
}

/// The groups and series of the catalogue.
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

/// What the check did in one daily job.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct KeyRepairs {
    pub repaired: Vec<Repaired>,
    /// Why a table with damaged keys was not repaired, or not checked to its end.
    pub refused: Vec<(&'static str, String)>,
}

impl std::fmt::Display for KeyRepairs {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let mut first = true;
        let mut sep = |f: &mut std::fmt::Formatter<'_>| {
            let sep = if first { "" } else { "; " };
            first = false;
            f.write_str(sep)
        };
        for r in &self.repaired {
            sep(f)?;
            write!(
                f,
                "repaired {} damaged key(s) of table {} in the store file: their blocks are read again",
                r.entries.len() + r.records.len(),
                r.table
            )?;
        }
        for (table, why) in &self.refused {
            sep(f)?;
            write!(
                f,
                "the keys of table {table} in the store file are damaged and were not repaired: {why}; nothing was \
                 changed, and the next UTC day's maintenance will try again"
            )?;
        }
        Ok(())
    }
}

impl KeyRepairs {
    pub fn is_empty(&self) -> bool {
        self.repaired.is_empty() && self.refused.is_empty()
    }
}

/// Where the check of one UTC day stands. The writer keeps it across its passes; a restart checks again.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct KeyCheck {
    day: Option<i64>,
    /// The table being walked, and the last key seen in it.
    table: usize,
    after: Option<Key>,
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

impl KeyCheck {
    /// A check done on the UTC day `day`: the tests of what the daily steps do with keys that are not repaired.
    #[cfg(test)]
    pub(crate) fn done(day: i64) -> KeyCheck {
        KeyCheck {
            day: Some(day),
            table: TABLES.len(),
            after: None,
        }
    }

    /// Checks and repairs the block tables until `deadline`: false when it passed before the last table was done; the
    /// next call goes on. Nothing more on the UTC day `day` (its start, µs) once done. An error of a table (a page
    /// that does not read, a full disk) is kept in `report`, and the check goes on with the next table.
    pub(crate) fn run(
        &mut self,
        conn: &Connection,
        day: i64,
        compared: Compared,
        deadline: &Deadline,
        report: &mut KeyRepairs,
    ) -> bool {
        if self.day != Some(day) {
            *self = KeyCheck {
                day: Some(day),
                ..KeyCheck::default()
            };
        }
        while let Some(table) = TABLES.get(self.table).copied() {
            let walked = Catalogue::load(conn)
                .and_then(|catalogue| self.walk(conn, table, &catalogue, compared, deadline));
            let outcome = match walked {
                // An entry that does not read: the walk ends there.
                Err(e) if is_corrupt(&e) => repair(conn, table),
                Ok(Walk::Stopped) => return false,
                Ok(Walk::Sound) => Ok(None),
                Ok(Walk::Damaged) => repair(conn, table),
                Err(e) => Err(e),
            };
            match outcome {
                Ok(None) => {}
                Ok(Some(Outcome::Repaired(r))) => {
                    deadline.worked();
                    report.repaired.push(r);
                }
                Ok(Some(Outcome::Undecided(why))) => {
                    report.refused.push((table.name, why.to_owned()));
                }
                Err(e) => report.refused.push((table.name, e.to_string())),
            }
            self.table += 1;
            self.after = None;
        }
        true
    }

    fn walk(
        &mut self,
        conn: &Connection,
        table: Table,
        catalogue: &Catalogue,
        compared: Compared,
        deadline: &Deadline,
    ) -> rusqlite::Result<Walk> {
        let mut record = conn.prepare(&table.record())?;
        let mut st = conn.prepare(&match self.after {
            None => table.walk(),
            Some(_) => table.walk_from(),
        })?;
        let mut rows = match self.after {
            None => st.query([])?,
            Some(after) => st.query(after)?,
        };
        let mut steps = 0u32;
        while let Some(r) = rows.next()? {
            let Some(key) = key_at(r, 1)?.filter(|k| catalogue.possible(table, *k)) else {
                return Ok(Walk::Damaged);
            };
            if self.after.is_some_and(|last| key <= last) {
                return Ok(Walk::Damaged);
            }
            if compared.holds(key.1, self.day.unwrap_or(0))
                && record_key(&mut record, r.get(0)?)? != Record::Key(key)
            {
                return Ok(Walk::Damaged);
            }
            self.after = Some(key);
            steps += 1;
            if steps == WALK_STEP {
                steps = 0;
                deadline.worked();
                if deadline.stop() {
                    return Ok(Walk::Stopped);
                }
            }
        }
        Ok(Walk::Sound)
    }
}

/// How the walk of one table ended.
#[derive(Debug, PartialEq, Eq)]
enum Walk {
    Sound,
    Damaged,
    Stopped,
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
    e.sqlite_error_code() == Some(rusqlite::ErrorCode::DatabaseCorrupt)
}

/// How a repair ended.
#[derive(Debug, PartialEq, Eq)]
enum Outcome {
    Repaired(Repaired),
    /// Nothing was changed, for this reason.
    Undecided(&'static str),
}

/// An entry that does not equal its record, with the nearest sound keys before and after it in the index.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Different {
    /// The row: the entry's row id, or, when that is damaged or the entry does not read, the one row without an entry.
    id: i64,
    entry: Option<Key>,
    record: Record,
    before: Option<Key>,
    after: Option<Key>,
}

/// The copy that is right.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Right {
    /// The entry's key: the record was damaged.
    Entry(Key),
    /// The record's key: the entry was damaged (its key, its row id, or all of it).
    Record(Key),
}

/// The entries of a table that equal their records, as a count and a sum of hashes of (id, key): two walks that give the
/// same one held the same entries.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct Sound {
    count: u64,
    sum: (u64, u64),
}

impl Sound {
    fn add(&mut self, id: i64, key: Key) {
        use std::hash::{Hash, Hasher};
        // `DefaultHasher::new` has fixed keys: the same in both walks.
        let mut h = std::hash::DefaultHasher::new();
        (id, key).hash(&mut h);
        let a = h.finish();
        1u8.hash(&mut h);
        self.count += 1;
        self.sum.0 = self.sum.0.wrapping_add(a);
        self.sum.1 = self.sum.1.wrapping_add(h.finish());
    }
}

/// Row ids, as their count and their sum (wrapping): the one id that the entries of a table lack is the difference.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct Ids {
    count: u64,
    sum: i64,
}

impl Ids {
    fn add(&mut self, id: i64) {
        self.count += 1;
        self.sum = self.sum.wrapping_add(id);
    }
}

/// What a comparison of a table's entries with its records found ([`compare`]).
#[derive(Debug, Default)]
struct Comparison {
    sound: Sound,
    /// The row ids of the sound entries.
    ids: Ids,
    different: Vec<Different>,
}

/// Compares every entry of `table` with its record: the sound ones and those that differ. `Err` of the reason when the
/// sound entries are not in order, there are more than the bounds, or the entries do not account for every row.
///
/// One entry may not read at all, or give a row id that is not its row's (of no row, or of a row that has its own entry):
/// the entries after it are then read from the last one back, and its row is the one that no other entry names.
fn compare(
    conn: &Connection,
    table: Table,
) -> rusqlite::Result<Result<(Sound, Vec<Different>), &'static str>> {
    let mut found = Comparison::default();
    let unread = match walk_entries(conn, table, &mut found, false)? {
        Walked::Refused(why) => return Ok(Err(why)),
        Walked::All => false,
        Walked::Unread(before) => {
            if !found.different.is_empty() {
                return Ok(Err(
                    "an entry of its index does not read, and other keys are damaged",
                ));
            }
            let Walked::Unread(after) = walk_entries(conn, table, &mut found, true)? else {
                return Ok(Err("its index does not read"));
            };
            if !found.different.is_empty() {
                return Ok(Err(
                    "an entry of its index does not read, and other keys are damaged",
                ));
            }
            found.different.push(Different {
                id: 0,
                entry: None,
                record: Record::Missing,
                before,
                after,
            });
            true
        }
    };
    let mut stored = Ids::default();
    {
        let mut st = conn.prepare(&table.ids())?;
        let mut rows = st.query([])?;
        while let Some(r) = rows.next()? {
            stored.add(r.get(0)?);
        }
    }
    let mut named = found.ids;
    let mut unnamed: Vec<usize> = Vec::new();
    for (n, d) in found.different.iter().enumerate() {
        let another = match d.record {
            Record::Missing => true,
            Record::Key(key) => own_entry(conn, table, d.id, key)?,
            Record::Broken => false,
        };
        if unread || another {
            unnamed.push(n);
        } else {
            named.add(d.id);
        }
    }
    const NOT_ONE_EACH: &str = "its index does not hold one entry per row";
    match (unnamed.as_slice(), stored.count.checked_sub(named.count)) {
        ([], Some(0)) if stored.sum == named.sum => {}
        ([n], Some(1)) => {
            let id = stored.sum.wrapping_sub(named.sum);
            let record = record_key(&mut conn.prepare(&table.record())?, id)?;
            if record == Record::Missing {
                return Ok(Err(NOT_ONE_EACH));
            }
            let d = &mut found.different[*n];
            (d.id, d.record) = (id, record);
        }
        _ => return Ok(Err(NOT_ONE_EACH)),
    }
    Ok(Ok((found.sound, found.different)))
}

/// How [`walk_entries`] ended.
enum Walked {
    All,
    /// An entry does not read: the last sound key before it, in the direction of the walk.
    Unread(Option<Key>),
    Refused(&'static str),
}

/// Adds the entries of `table` to `found`, in the order of the index or, `back`, from the last one.
fn walk_entries(
    conn: &Connection,
    table: Table,
    found: &mut Comparison,
    back: bool,
) -> rusqlite::Result<Walked> {
    let mut record = conn.prepare(&table.record())?;
    let mut st = conn.prepare(&if back {
        table.walk_back()
    } else {
        table.walk()
    })?;
    let mut rows = st.query([])?;
    let mut last: Option<Key> = None;
    // The differing entries before this one still wait for the next sound key.
    let mut waiting = 0;
    loop {
        let r = match rows.next() {
            Ok(Some(r)) => r,
            Ok(None) => return Ok(Walked::All),
            Err(e) if is_corrupt(&e) => return Ok(Walked::Unread(last)),
            Err(e) => return Err(e),
        };
        if found.sound.count >= REPAIR_ROWS_MAX {
            return Ok(Walked::Refused(
                "the table has more rows than a repair takes",
            ));
        }
        let id: i64 = r.get(0)?;
        let entry = key_at(r, 1)?;
        let stored = record_key(&mut record, id)?;
        match (entry, stored) {
            (Some(key), Record::Key(stored)) if key == stored => {
                if last.is_some_and(|last| if back { key >= last } else { key <= last }) {
                    return Ok(Walked::Refused(
                        "its index is out of order at a row whose copies agree",
                    ));
                }
                for d in &mut found.different[waiting..] {
                    d.after = Some(key);
                }
                waiting = found.different.len();
                last = Some(key);
                found.sound.add(id, key);
                found.ids.add(id);
            }
            _ => {
                if found.different.len() == DIFFERENT_MAX {
                    return Ok(Walked::Refused("too many keys are damaged"));
                }
                found.different.push(Different {
                    id,
                    entry,
                    record: stored,
                    before: last,
                    after: None,
                });
            }
        }
    }
}

/// The copy of `d` that is right, when that is proven; `None` when both stay possible, or neither is.
///
/// The right key passes each of these, whichever copy was damaged:
/// - a block can have it ([`Catalogue::possible`]);
/// - it lies strictly between the nearest sound keys of the index on both sides of the entry: an entry stays where it was
///   when a bit of it, or of its record, changes. So no other row whose two copies agree has the key either.
///
/// So a copy that fails one of them is the damaged one. When both pass, the rows beside it decide: the ticks of a chunk's
/// or a process block's group at that start, or the chunks of a ticks row's group, exist for one of the two only
/// ([`beside`]). A record is taken as damaged only when the rest of it reads as a block of the right key
/// ([`whole_block`]): a changed serial type shifts the values after it.
fn decide(
    conn: &Connection,
    table: Table,
    catalogue: &Catalogue,
    d: &Different,
) -> rusqlite::Result<Option<Right>> {
    let passes = |key: Key| {
        catalogue.possible(table, key)
            && d.before.is_none_or(|b| b < key)
            && d.after.is_none_or(|a| key < a)
    };
    let entry = match d.entry {
        Some(key) if passes(key) => Some(key),
        _ => None,
    };
    let record = match d.record {
        Record::Key(key) if passes(key) => Some(key),
        Record::Key(_) | Record::Broken | Record::Missing => None,
    };
    let right = match (entry, record) {
        (Some(e), None) => Right::Entry(e),
        (None, Some(r)) => Right::Record(r),
        (None, None) => return Ok(None),
        // The row id of the entry alone was damaged.
        (Some(e), Some(r)) if e == r => Right::Record(r),
        (Some(e), Some(r)) => match (
            beside(conn, table, catalogue, e)?,
            beside(conn, table, catalogue, r)?,
        ) {
            (Some(true), Some(false)) => Right::Entry(e),
            (Some(false), Some(true)) => Right::Record(r),
            _ => return Ok(None),
        },
    };
    Ok(match right {
        Right::Entry(e) if !whole_block(conn, table, d.id, e)? => None,
        right => Some(right),
    })
}

/// Whether the index finds row `id` by `key`, its record's: the entry that differs from it is then another one.
fn own_entry(conn: &Connection, table: Table, id: i64, key: Key) -> rusqlite::Result<bool> {
    let mut find = conn.prepare(&table.by_key())?;
    let mut rows = find.query(key)?;
    while let Some(r) = rows.next()? {
        if r.get::<_, i64>(0)? == id {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Whether the rows that a seal writes beside a block of `key` are stored: the ticks of the group for a chunk and a
/// process block, a chunk of the group for a ticks row. `None` when a raw row of that start was moved to quarantine:
/// its absence proves nothing.
fn beside(
    conn: &Connection,
    table: Table,
    catalogue: &Catalogue,
    key: Key,
) -> rusqlite::Result<Option<bool>> {
    let start = Timestamp::from_micros(key.1);
    let next = Timestamp::from_micros(key.1.saturating_add(1));
    if crate::quarantine::holds_sealed_rows(conn, start, next)? {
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

/// Repairs the keys of `table` (module doc). `None`: every entry equals its record, in order.
fn repair(conn: &Connection, table: Table) -> rusqlite::Result<Option<Outcome>> {
    let undecided = |why| Ok(Some(Outcome::Undecided(why)));
    // Compared and decided before the transaction: SQLite refuses every write of a transaction in which a read met an
    // entry that does not read. This connection is the store's only writer; a commit by another program in between
    // changes `data_version`.
    let version = |conn: &Connection| -> rusqlite::Result<i64> {
        conn.pragma_query_value(None, "data_version", |r| r.get(0))
    };
    let compared_at = version(conn)?;
    let catalogue = Catalogue::load(conn)?;
    let (sound, different) = match compare(conn, table)? {
        Ok(compared) => compared,
        Err(why) => return undecided(why),
    };
    if different.is_empty() {
        return Ok(None);
    }
    let mut right = Vec::with_capacity(different.len());
    for d in &different {
        match decide(conn, table, &catalogue, d)? {
            Some(r) => right.push((d.id, r)),
            None => return undecided("which copy of a key is right is not proven"),
        }
    }
    let tx = rusqlite::Transaction::new_unchecked(conn, TransactionBehavior::Immediate)?;
    if version(&tx)? != compared_at {
        return undecided("another program changed the file meanwhile");
    }
    let Table { name, owner } = table;
    // A damaged record that holds the key of another row: the index could not be built with both. The other row waits
    // at a start that no block has.
    let mut set = tx.prepare(&format!(
        "UPDATE {name} SET {owner} = ?2, block_start = ?3 WHERE id = ?1"
    ))?;
    let mut parked: Vec<(i64, Key)> = Vec::new();
    for (d, (_, r)) in different.iter().zip(&right) {
        if let (Right::Entry(_), Record::Key(held)) = (r, d.record) {
            let other = tx
                .query_row(&table.by_key(), held, |r| r.get::<_, i64>(0))
                .optional()?;
            if let Some(other) = other.filter(|other| *other != d.id) {
                let free = i64::MIN + 1 + parked.len() as i64;
                if set.execute((other, held.0, free))? != 1 {
                    return undecided("a row was not found again");
                }
                parked.push((other, held));
            }
        }
    }
    // `name` is one of this module's table names, never a stored value.
    tx.execute_batch(&format!("REINDEX {name}"))?;
    crate::failpoint::hit(crate::failpoint::KEY_REPAIR_MID);
    #[cfg(test)]
    if let Some(code) = FAIL_MID.with(std::cell::Cell::get) {
        let error = rusqlite::ffi::Error::new(code);
        return Err(rusqlite::Error::SqliteFailure(error, None));
    }
    let mut done = Repaired {
        table: name,
        entries: Vec::new(),
        records: Vec::new(),
    };
    for (id, r) in &right {
        match r {
            Right::Entry(key) => {
                if set.execute((id, key.0, key.1))? != 1 {
                    return undecided("a row was not found again");
                }
                done.records.push(*id);
            }
            Right::Record(_) => done.entries.push(*id),
        }
    }
    for (id, key) in parked {
        if set.execute((id, key.0, key.1))? != 1 {
            return undecided("a row was not found again");
        }
    }
    if !proven(&tx, table, sound, &right)? {
        return undecided("the repaired index did not hold every key found before");
    }
    let repairs = repairs(&tx)?.unwrap_or(0).saturating_add(1);
    set_mark(&tx, REPAIRS_KEY, Timestamp::from_micros(repairs))?;
    drop(set);
    tx.commit()?;
    Ok(Some(Outcome::Repaired(done)))
}

/// Whether, in the repair's transaction, every entry equals its record, in order, with one entry per row; each decided
/// row is found by its right key; and the others are the `sound` ones, unchanged.
fn proven(
    tx: &Connection,
    table: Table,
    sound: Sound,
    right: &[(i64, Right)],
) -> rusqlite::Result<bool> {
    let mut rest = match compare(tx, table)? {
        Ok((all, different)) if different.is_empty() => all,
        _ => return Ok(false),
    };
    let mut find = tx.prepare(&table.by_key())?;
    for (id, r) in right {
        let (Right::Entry(key) | Right::Record(key)) = *r;
        let found = find.query_row(key, |r| r.get::<_, i64>(0)).optional()?;
        if found != Some(*id) {
            return Ok(false);
        }
        let mut one = Sound::default();
        one.add(*id, key);
        rest.count = rest.count.wrapping_sub(1);
        rest.sum.0 = rest.sum.0.wrapping_sub(one.sum.0);
        rest.sum.1 = rest.sum.1.wrapping_sub(one.sum.1);
    }
    Ok(rest == sound)
}

#[cfg(test)]
#[path = "key_repair_tests.rs"]
mod tests;
