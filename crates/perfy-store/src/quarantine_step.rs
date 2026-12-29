//! The schema step from v2 to v3 (item 529) on a quarantine table that is damaged (BC-3976).
//!
//! The step adds three nullable columns ([`db::V3_COLUMNS`]). ALTER TABLE ADD COLUMN writes no row, but on a STRICT
//! table, or one with a CHECK, SQLite first validates the whole table (`pragma_quick_check`): one row that breaks a
//! type, a NOT NULL or a CHECK, or one page of the table that does not read, fails the statement. The store writes no
//! such row; one flipped bit on disk makes one (an origin outside the list, or the serial type of a value: an integer
//! read as a real, a text as a blob). The host then stopped at every start on `store-migrate-failed`, for a table
//! that recording and serving do not need. A row whose record does not read passes the validation, which reports it
//! and goes on, and then fails every reader of the table.
//!
//! The step therefore has two ways, each a whole transaction (`migrate::run_step`):
//!
//! 1. [`add_columns`]: the plain statements, then a read that every row's record parses. All that a sound table needs.
//! 2. [`replace`], only when SQLite refused the table or met damage in it: the table is renamed to [`SET_ASIDE`], a new
//!    one of v3 takes its name, and every row that reads is copied, its damaged values replaced in the copy. The old
//!    table is dropped only when nothing in it is worth keeping: its pages are sound, no record or page failed the first
//!    way, every row was copied, and each damaged row had one damaged value, restored from its bytes. Otherwise it stays:
//!    it may still hold bytes that the copy does not (one flipped bit in a record's header can make the row read with
//!    other values), and DROP TABLE fails on a damaged page, or follows a damaged page pointer into another table.
//!
//! Any other failure, a read error of the disk among them, fails the step and leaves the file as it was; the next start
//! tries again.
//!
//! Why each replacement is safe: a value that breaks the constraint of its column was never written by the store, so
//! no sound value is replaced. A value whose bytes are still there is read back from them: the serial type of a value
//! is a number in the row's header, apart from its bytes, and a flip that leaves the row readable keeps their length
//! ([`integer_of`], the CASTs of [`REASON`] and [`DATA`]). An origin with one damaged character is the only name of its
//! length that close to it ([`origin_of`]). Anything else is replaced by a value no reader takes for data (an empty
//! blob, the start 0, the origin `stage`, whose quarantine rows no reader looks up), and the row's reason says each
//! replacement, so that none is taken for what was stored.
//!
//! While [`SET_ASIDE`] is in the store:
//! - no incremental vacuum runs (`compact::vacuum_if_due`): it moves pages, and moving an interior page of the damaged
//!   table writes the pointer-map entry of each page it names, one of another table included, which a later move then
//!   follows. The free pages are used again; only the file does not shrink.
//! - the rollups written until then are not written again (`quarantine::holds_sealed_rows`, [`hides_rows`]):
//!   the rows that did not read may have been moved from one of them.
//! - a raw row missing beside the `Quarantine` event of a move proves no key right or damaged (`key_repair::beside`,
//!   [`may_hold`]), for the same reason.
//! - a later schema step that creates a table or an index must handle a page of it that stands right after the last root
//!   page, where `auto_vacuum` puts a new root. CREATE TABLE moves such a page, the one write the step itself can make
//!   to the damaged table; it fails, and the step with it, when the page or its parent does not read.

use crate::db::{self, DbError};
use crate::envelope::BlobKind;
use crate::quarantine::Origin;
use perfy_model::time::Timestamp;
use rusqlite::types::{ToSqlOutput, ValueRef};
use rusqlite::{Connection, Row, ffi};
use std::fmt;
use std::path::Path;

/// The name a damaged quarantine table keeps in the store when the step could not empty it into the new one. The schema
/// check accepts it in a store of v3 and later, with exactly the columns of v2 (`db::check_objects`), and no statement
/// of the store reads or writes it, the history retention included. Only the step from v2 makes it, and a file of v2
/// that already holds it is refused, so a store has at most one.
pub const SET_ASIDE: &str = "quarantine_damaged";

/// The `job_state` mark set with [`SET_ASIDE`]: the end of the last day whose rollups may have been
/// written then ([`hides_rows`]).
const SET_ASIDE_KEY: &str = "quarantine/set_aside";

/// The most rows [`Damage`] names; the others are counted.
pub const NAMED_MAX: usize = 32;

/// What the step did, or would do, with a quarantine table that SQLite refused.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Damage {
    /// Rows copied to the new table.
    pub copied: u64,
    /// Those of them with damaged values, restored or replaced.
    pub repaired: u64,
    /// The first [`NAMED_MAX`] of these: the id and what was done.
    pub named: Vec<(i64, String)>,
    /// Rows read and not copied: rows with several damaged values, from a table whose pages are damaged too. The rows
    /// that do not read are not counted: how many there are is not known.
    pub left_out: u64,
    /// The old table stays in the store as [`SET_ASIDE`]: it may hold something that the copy does not.
    pub kept: bool,
}

impl Damage {
    fn copied(&mut self, id: i64, change: &Change) {
        self.copied = self.copied.saturating_add(1);
        if change.what.is_empty() {
            return;
        }
        self.repaired = self.repaired.saturating_add(1);
        if self.named.len() < NAMED_MAX {
            self.named.push((id, change.what()));
        }
    }
}

/// The text of the log line and of the commands' reports.
impl fmt::Display for Damage {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "damaged quarantine table replaced by a new one with the {} row(s) that read",
            self.copied
        )?;
        if self.repaired > 0 {
            write!(
                f,
                ", damaged values restored or replaced in {} of them",
                self.repaired
            )?;
            for (n, (id, what)) in self.named.iter().enumerate() {
                write!(f, "{}row {id}: {what}", if n == 0 { " (" } else { "; " })?;
            }
            let more = self.repaired.saturating_sub(self.named.len() as u64);
            if more > 0 {
                write!(f, "; and {more} more")?;
            }
            f.write_str(")")?;
        }
        if self.left_out > 0 {
            write!(
                f,
                "; {} row(s) with several damaged values not copied",
                self.left_out
            )?;
        }
        if self.kept {
            write!(
                f,
                "; the damaged table stays in the store as {SET_ASIDE}, which Perfy does not read"
            )?;
        }
        Ok(())
    }
}

/// The reads of the step that a test makes fail once ([`FAIL_READ`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Read {
    Validation,
    Records,
    Pages,
    Copy,
    /// Those of [`end_of_last_day`], which the step does not need.
    Marks,
    Ticks,
    Stage,
}

#[cfg(test)]
thread_local! {
    /// Test seam: the read that fails once with SQLITE_IOERR_READ, as a page that the disk does not give does; SQLite
    /// then also ends the transaction of the connection that reads (`sqlite3VdbeHalt`), also for a SELECT.
    static FAIL_READ: std::cell::Cell<Option<Read>> = const { std::cell::Cell::new(None) };
}

/// Fails in a test when `read` is the one of [`FAIL_READ`].
#[cfg_attr(not(test), allow(clippy::unnecessary_wraps))]
fn before(conn: &Connection, read: Read) -> rusqlite::Result<()> {
    #[cfg(test)]
    if FAIL_READ.get() == Some(read) {
        FAIL_READ.set(None);
        if !conn.is_autocommit() {
            conn.execute_batch("ROLLBACK")?;
        }
        return Err(read_error("a test's read error".to_owned()));
    }
    let _ = (conn, read);
    Ok(())
}

fn read_error(message: String) -> rusqlite::Error {
    rusqlite::Error::SqliteFailure(ffi::Error::new(ffi::SQLITE_IOERR_READ), Some(message))
}

/// The first way, in the caller's transaction: the statements of a new database ([`db::V3_COLUMNS`]), then a read of
/// the type of every row's last column, for which SQLite parses the row's whole record: the validation of ALTER TABLE
/// only reports a record that does not read, and each reader of the table would then fail on it.
pub fn add_columns(conn: &Connection) -> rusqlite::Result<()> {
    before(conn, Read::Validation)?;
    conn.execute_batch(db::V3_COLUMNS)?;
    before(conn, Read::Records)?;
    conn.query_row("SELECT count(typeof(block_end)) FROM quarantine", [], |r| {
        r.get::<_, i64>(0)
    })?;
    Ok(())
}

/// Whether [`add_columns`] failed for what the table holds: ALTER TABLE refused a stored row, which SQLite raises from a
/// statement of its own with the plain error code, or a page or a record is damaged. Not a read error of the disk, a
/// file in use, a full disk or a stop, which say nothing about the table: the next start tries again.
pub fn refuses(e: &rusqlite::Error) -> bool {
    e.sqlite_extended_error_code() == Some(ffi::SQLITE_ERROR) || is_corrupt(e)
}

/// Whether a statement met a damaged page or record.
pub(crate) fn is_corrupt(e: &rusqlite::Error) -> bool {
    e.sqlite_error_code() == Some(rusqlite::ErrorCode::DatabaseCorrupt)
}

/// The second way, in the caller's transaction on the store at `path`: the table is renamed, a new one takes its name,
/// and every row that reads is copied. The rename changes the schema only, whatever the table's pages hold.
///
/// The rows are read on a read-only connection of their own, which sees the store as last committed: SQLite refuses
/// every later write of a transaction in which a statement met a damaged page.
///
/// `unreadable`: the first way failed on a damaged page or record ([`is_corrupt`]). The old table then stays, also when
/// every row reads here: a record whose header seems to hold one more column fails only the read of the columns of v3,
/// and reads with other values as a row of v2.
///
/// BOUND: at most one row's reason and data are held at a time, by each of the two connections.
pub fn replace(path: &Path, conn: &Connection, unreadable: bool) -> Result<Damage, DbError> {
    let v2 = db::v2_quarantine()?;
    let stored: String = conn.query_row(
        "SELECT sql FROM sqlite_schema WHERE type = 'table' AND name = 'quarantine'",
        [],
        |r| r.get(0),
    )?;
    if stored != v2 {
        return Err(DbError::SchemaMismatch("quarantine".to_owned()));
    }
    let reader = db::open_unchecked(path)?;
    let sound = pages_are_sound(|| page_check(&reader))?;
    conn.execute_batch(&format!("ALTER TABLE quarantine RENAME TO {SET_ASIDE}"))?;
    conn.execute_batch(v2)?;
    conn.execute_batch(db::V3_COLUMNS)?;
    let mut damage = {
        let mut insert = conn.prepare(
            "INSERT OR IGNORE INTO quarantine (id, ts, origin, origin_id, reason, data) \
             VALUES (?1, ?2, ?3, ?4, ?5 || ?6, ?7)",
        )?;
        copy(&reader, sound, |id, c, reason, data| {
            insert.execute((
                id,
                c.ts,
                c.origin.table(),
                c.origin_id,
                ToSqlOutput::Borrowed(reason),
                c.note(),
                ToSqlOutput::Borrowed(data),
            ))
        })?
    };
    damage.kept |= unreadable;
    if damage.kept {
        crate::jobs::set_mark(conn, SET_ASIDE_KEY, end_of_last_day(&reader))?;
    } else {
        conn.execute_batch(&format!("DROP TABLE {SET_ASIDE}"))?;
    }
    Ok(damage)
}

/// The end of the last UTC day whose rollups may be written: the day of the later mark of the rollups and of the label
/// rollups, which name the first day not done. A later day gets its first rollups after the step, from the rows left, so
/// it needs no protection ([`hides_rows`]). Only when neither mark reads as an integer, the last day of the raw ticks and
/// the stage rows: one damaged integer among them can lie far in the future, and would keep every later day's rollups.
///
/// Taken from the store and not from the PC's clock, which may be wrong at a start. The step needs none of these tables:
/// one that does not read, damaged or not given by the disk, is left out.
fn end_of_last_day(reader: &Connection) -> Timestamp {
    use crate::rollup::DAY_US;
    let last = |read: Read, sql: &str| -> Option<i64> {
        before(reader, read)
            .and_then(|()| reader.query_row(sql, [], |r| r.get(0)))
            .ok()
            .flatten()
    };
    let marks = format!(
        "SELECT max(done_until) FROM job_state WHERE name IN ('{}', '{}') AND typeof(done_until) = 'integer'",
        crate::jobs::ROLLUP_KEY,
        crate::label_rollup::LABEL_ROLLUP_KEY
    );
    let day = last(Read::Marks, &marks)
        .or_else(|| {
            let ticks =
                "SELECT max(block_start) FROM raw_ticks WHERE typeof(block_start) = 'integer'";
            let stage = "SELECT max(t1) FROM stage WHERE typeof(t1) = 'integer'";
            last(Read::Ticks, ticks).max(last(Read::Stage, stage))
        })
        .unwrap_or(0)
        .div_euclid(DAY_US);
    Timestamp::from_micros(day.saturating_add(1).saturating_mul(DAY_US))
}

/// What the step would do on the store at `path` of an older schema, without changing it (`migrate --dry-run`): `None`
/// for a table that [`add_columns`] takes. A command of an administrator, no service path: it holds the ids of the rows
/// it would copy.
///
/// It does not see a record whose header seems to hold one more column, on which [`add_columns`] fails: only a table
/// with the columns of v3 shows it. The step then also replaces the table, and keeps the old one.
pub fn plan(path: &Path) -> Result<Option<Damage>, DbError> {
    let reader = db::open_unchecked(path)?;
    let sound = pages_are_sound(|| page_check(&reader))?;
    if every_row_is_sound(&reader)? {
        return Ok(None);
    }
    let mut seen = std::collections::BTreeSet::new();
    let damage = copy(&reader, sound, |id, _, _, _| {
        Ok(usize::from(seen.insert(id)))
    })?;
    Ok(Some(damage))
}

/// The first row of `quick_check` on the table: it reports the pages first, in one row that starts with "*** in
/// database", then the rows, whatever they hold.
fn page_check(reader: &Connection) -> rusqlite::Result<String> {
    before(reader, Read::Pages)?;
    reader.query_row(
        "SELECT quick_check FROM pragma_quick_check('quarantine') LIMIT 1",
        [],
        |r| r.get(0),
    )
}

/// Whether `check` ([`page_check`]) finds the pages of the table sound. Two of its messages do not say whether a page is
/// damaged or was not given by the disk: with one of them, the check runs once more and its answer counts.
fn pages_are_sound(mut check: impl FnMut() -> rusqlite::Result<String>) -> rusqlite::Result<bool> {
    let mut answer = check();
    if answer.as_ref().is_ok_and(|m| {
        m.contains("failed to get page ") || m.contains("Failed to read ptrmap key=")
    }) {
        answer = check();
    }
    match answer {
        Ok(message) if names_a_read_error(&message) => Err(read_error(
            "the disk did not give a page of the quarantine table".to_owned(),
        )),
        Ok(message) => Ok(!message.starts_with("*** in database")),
        Err(e) if is_corrupt(&e) => Ok(false),
        Err(e) => Err(e),
    }
}

/// Whether a message of `quick_check` says that the disk did not give a page: the check of the pages reports it with its
/// error code, as it reports damage, instead of failing.
fn names_a_read_error(message: &str) -> bool {
    message
        .split("unable to get the page. error code=")
        .skip(1)
        .any(|rest| {
            let code = rest.split(|c: char| !c.is_ascii_digit()).next();
            code.and_then(|c| c.parse::<i32>().ok())
                .is_some_and(|c| c & 0xFF == ffi::SQLITE_IOERR)
        })
}

/// Whether every row reads and breaks no constraint: what [`add_columns`] asks of the table, but for the record that
/// [`plan`] does not see. For [`plan`] alone, since ALTER TABLE cannot run on a read-only connection.
fn every_row_is_sound(reader: &Connection) -> rusqlite::Result<bool> {
    let mut st = reader.prepare(&format!("SELECT {FACTS} FROM quarantine"))?;
    let mut rows = st.query([])?;
    loop {
        match rows.next() {
            Ok(Some(r)) => {
                if !Change::of(r)?.what.is_empty() {
                    return Ok(false);
                }
            }
            Ok(None) => return Ok(true),
            Err(e) if is_corrupt(&e) => return Ok(false),
            Err(e) => return Err(e),
        }
    }
}

/// What [`Change::of`] reads of a row, in this order: the types of the data, the last column, first (for it SQLite
/// parses the record's header up to the data's type, but not a further one that a damaged header seems to hold), and of
/// the reason; the start, the origin and the origin's row id (a text or a blob of more
/// than 16 bytes, longer than any origin or integer, as NULL); and the first 3 bytes of the data when the origin is
/// none of the names. Of a sound row only the header and the short values are read.
const FACTS: &str = "typeof(data), typeof(reason), \
     CASE WHEN typeof(ts) IN ('text', 'blob') AND octet_length(ts) > 16 THEN NULL ELSE ts END, \
     CASE WHEN typeof(origin) IN ('text', 'blob') AND octet_length(origin) <= 16 THEN origin END, \
     CASE WHEN typeof(origin_id) IN ('text', 'blob') AND octet_length(origin_id) > 16 THEN NULL ELSE origin_id END, \
     CASE WHEN typeof(origin) = 'text' AND octet_length(origin) <= 16 \
          AND origin IN ('stage', 'raw_ticks', 'raw_chunk', 'rollup', 'proc_block') THEN NULL \
          WHEN typeof(data) IN ('text', 'blob') THEN substr(CAST(data AS BLOB), 1, 3) END";
/// The columns of [`FACTS`].
const FACTS_COLUMNS: usize = 6;

/// The reason and the data that a row keeps: a text and a blob of the same bytes differ only in their serial type, and
/// a CAST between them keeps every byte; a number or NULL in their place holds none of them.
const REASON: &str =
    "CASE typeof(reason) WHEN 'text' THEN reason WHEN 'blob' THEN CAST(reason AS TEXT) ELSE '' END";
const DATA: &str =
    "CASE typeof(data) WHEN 'blob' THEN data WHEN 'text' THEN CAST(data AS BLOB) ELSE x'' END";

/// Reads the rows of the damaged table on `reader` and gives each one to `insert` (its id, its values, its reason and
/// its data), which returns how many rows it added: 0 for an id it already has. `sound`: [`pages_are_sound`].
///
/// The rows are read from the first one on until one does not read, then from the last one back: with one damaged page
/// or record, that is every row but those it holds. The ids of a sound table only grow, so a read that meets one that
/// does not has followed a damaged page pointer, and ends there. On damaged pages a row with several damaged values is
/// left out: one flipped bit damages one value, and a damaged pointer can lead to the rows of another table, whose
/// values have other types. On sound pages such a row is copied, and the old table is to be kept for it, as for a value
/// that could not be restored.
///
/// `cell_size_check`, which refuses every row of a page for one damaged cell, and only the first time the page is read,
/// is off for the copy; SQLite checks the bounds of each cell it reads either way, and each row is checked here.
fn copy(
    reader: &Connection,
    sound: bool,
    mut insert: impl FnMut(i64, &Change, ValueRef<'_>, ValueRef<'_>) -> rusqlite::Result<usize>,
) -> rusqlite::Result<Damage> {
    reader.pragma_update(None, "cell_size_check", false)?;
    let mut damage = Damage {
        kept: !sound,
        ..Damage::default()
    };
    // The last id of the first pass: a row left out up to there is already counted.
    let mut first_pass: Option<i64> = None;
    for (order, grows) in [("ASC", true), ("DESC", false)] {
        let mut st = reader.prepare(&format!(
            "SELECT {FACTS}, id, {REASON}, {DATA} FROM quarantine ORDER BY id {order}"
        ))?;
        let mut rows = st.query([])?;
        let mut last: Option<i64> = None;
        let whole = loop {
            let next = match last {
                Some(_) => before(reader, Read::Copy),
                None => Ok(()),
            };
            let r = match next.and_then(|()| rows.next()) {
                Ok(Some(r)) => r,
                Ok(None) => break true,
                Err(e) if is_corrupt(&e) => break false,
                Err(e) => return Err(e),
            };
            let id: i64 = r.get(FACTS_COLUMNS)?;
            if last.is_some_and(|last| if grows { id <= last } else { id >= last }) {
                break false;
            }
            last = Some(id);
            let c = Change::of(r)?;
            if !sound && c.what.len() > 1 {
                if first_pass.is_none_or(|end| id > end) {
                    damage.left_out = damage.left_out.saturating_add(1);
                }
                continue;
            }
            damage.kept |= c.what.len() > 1 || c.lost;
            let added = insert(
                id,
                &c,
                r.get_ref(FACTS_COLUMNS + 1)?,
                r.get_ref(FACTS_COLUMNS + 2)?,
            )?;
            if added > 0 {
                damage.copied(id, &c);
            }
        };
        if whole {
            break;
        }
        damage.kept = true;
        first_pass = last;
    }
    Ok(damage)
}

/// Whether the store of `conn` holds a quarantine table set aside.
pub(crate) fn is_present(conn: &Connection) -> rusqlite::Result<bool> {
    conn.query_row(
        "SELECT EXISTS (SELECT 1 FROM sqlite_schema WHERE type = 'table' AND name = ?1)",
        [SET_ASIDE],
        |r| r.get(0),
    )
}

/// Whether rows that the `quarantine` table no longer holds may have been moved from a time at or after `from`: a table
/// was set aside and `from` lies in a day whose rollups may have been written then ([`end_of_last_day`]), or the mark
/// does not read.
pub(crate) fn hides_rows(conn: &Connection, from: Timestamp) -> rusqlite::Result<bool> {
    Ok(is_present(conn)? && crate::jobs::mark(conn, SET_ASIDE_KEY)?.is_none_or(|step| from < step))
}

/// Whether the table set aside may hold a row moved from `[from, to)`: there is one, and the `Quarantine` event of a move,
/// of a row of any origin, lies in the range. It asks for every time, where [`hides_rows`] covers only the days whose
/// rollups may have been written before the step.
pub(crate) fn may_hold(
    conn: &Connection,
    from: Timestamp,
    to: Timestamp,
) -> rusqlite::Result<bool> {
    Ok(is_present(conn)? && crate::quarantine_events::any(conn, from, to)?)
}

/// The values a row keeps, and what was damaged.
struct Change {
    ts: i64,
    origin: Origin,
    origin_id: i64,
    /// One text per damaged value: what stands in its place. Empty for a row that breaks no constraint.
    what: Vec<String>,
    /// A damaged value was replaced and not restored from its bytes.
    lost: bool,
    /// The reason has no text left.
    reason_lost: bool,
}

impl Change {
    /// The values of a row read through [`FACTS`].
    fn of(r: &Row<'_>) -> rusqlite::Result<Change> {
        let mut what = Vec::new();
        let (ts, start_lost) = integer(r.get_ref(2)?, "start", &mut what);
        let origin = match r.get_ref(3)? {
            ValueRef::Text(b) => origin_of(b).map(|o| (o, o.table().as_bytes() == b)),
            ValueRef::Blob(b) => origin_of(b).map(|o| (o, false)),
            _ => None,
        };
        let origin_lost = origin.is_none();
        let origin = match (origin, kind_of(r.get_ref(5)?)) {
            (Some((o, true)), _) => o,
            (Some((o, false)), _) => {
                what.push(format!("origin restored to {}", o.table()));
                o
            }
            (None, Some(o)) => {
                what.push(format!("origin set to {} from its data", o.table()));
                o
            }
            (None, None) => {
                what.push(format!("origin unknown, set to {}", Origin::Stage.table()));
                Origin::Stage
            }
        };
        let (origin_id, id_lost) = integer(r.get_ref(4)?, "origin row id", &mut what);
        let (data, reason) = (r.get_ref(0)?.as_str()?, r.get_ref(1)?.as_str()?);
        match reason {
            "text" => {}
            "blob" => what.push("reason restored".to_owned()),
            _ => what.push("reason lost".to_owned()),
        }
        match data {
            "blob" => {}
            "text" => what.push("data restored".to_owned()),
            _ => what.push("data lost".to_owned()),
        }
        let reason_lost = !matches!(reason, "text" | "blob");
        let data_lost = !matches!(data, "text" | "blob");
        Ok(Change {
            ts,
            origin,
            origin_id,
            what,
            lost: start_lost || origin_lost || id_lost || reason_lost || data_lost,
            reason_lost,
        })
    }

    fn what(&self) -> String {
        self.what.join(", ")
    }

    /// What is added at the end of the row's reason: nothing for a sound row.
    fn note(&self) -> String {
        if self.what.is_empty() {
            return String::new();
        }
        format!(
            "{}(damaged row, step to schema v3: {})",
            if self.reason_lost { "" } else { " " },
            self.what()
        )
    }
}

/// The value of the integer column `name`, with what was done to it in `what` when it held another type, and whether it
/// is lost: 0 when the integer is not known.
fn integer(v: ValueRef<'_>, name: &str, what: &mut Vec<String>) -> (i64, bool) {
    match integer_of(v) {
        Ok(i) => (i, false),
        Err(Some(i)) => {
            what.push(format!("{name} restored to {i}"));
            (i, false)
        }
        Err(None) => {
            what.push(format!("{name} unknown, set to 0"));
            (0, true)
        }
    }
}

/// The integer of a column that holds one: `Ok` for an integer as stored, `Err` with the integer whose bytes the value
/// of another type holds, or with `None` when it holds none. SQLite stores an integer as its bytes, the highest first,
/// in 1, 2, 3, 4, 6 or 8 of them, and a real as the 8 bytes of its IEEE 754 form in the same order; 0 and 1 have a
/// serial type of their own and no byte (8 and 9), one bit from those of an empty blob (12) and an empty text (13).
fn integer_of(v: ValueRef<'_>) -> Result<i64, Option<i64>> {
    match v {
        ValueRef::Integer(i) => Ok(i),
        ValueRef::Real(f) => Err(Some(i64::from_be_bytes(f.to_be_bytes()))),
        ValueRef::Blob([]) => Err(Some(0)),
        ValueRef::Text([]) => Err(Some(1)),
        ValueRef::Text(b) | ValueRef::Blob(b) if matches!(b.len(), 1 | 2 | 3 | 4 | 6 | 8) => {
            let sign = if b.first().is_some_and(|h| *h >= 0x80) {
                -1
            } else {
                0
            };
            Err(Some(
                b.iter().fold(sign, |v: i64, b| (v << 8) | i64::from(*b)),
            ))
        }
        ValueRef::Null | ValueRef::Text(_) | ValueRef::Blob(_) => Err(None),
    }
}

/// The origin whose name `bytes` is, with at most one byte damaged. No two names of one length are that close (test
/// `no_two_origins_are_within_two_damaged_bytes`), so at most one matches.
fn origin_of(bytes: &[u8]) -> Option<Origin> {
    Origin::ALL.into_iter().find(|o| {
        let name = o.table().as_bytes();
        name.len() == bytes.len() && name.iter().zip(bytes).filter(|(a, b)| a != b).count() <= 1
    })
}

/// The origin of a row's data, from the first 3 bytes of its envelope; `None` for data without one.
fn kind_of(head: ValueRef<'_>) -> Option<Origin> {
    let ValueRef::Blob([b'P', b'F', kind]) = head else {
        return None;
    };
    [
        (BlobKind::Stage, Origin::Stage),
        (BlobKind::Ticks, Origin::RawTicks),
        (BlobKind::Chunk, Origin::RawChunk),
        (BlobKind::Rollup, Origin::Rollup),
        (BlobKind::Processes, Origin::ProcBlock),
    ]
    .into_iter()
    .find(|(k, _)| *k as u8 == *kind)
    .map(|(_, o)| o)
}

#[cfg(test)]
#[path = "quarantine_step_tests.rs"]
mod tests;
