//! The System-log events the collector read (G-01, item 409; docs/dev/storage-format.md sections 3 and 8,
//! docs/design/storage.md section 4): one `system_event` row per event (its time created, its kind, its record ID),
//! and in `job_state` the reader's coverage and the record it resumes after.
//!
//! - [`record`] stores a batch of the reader in one transaction: each event once (the unique key `(ts, kind,
//!   record)` leaves an event read again as it is), at most [`MAX_PER_KIND_DAY`] events of one kind per UTC day (a
//!   flood of corrected errors cannot grow the store without bound: about 30 KB per day at most for the seven kinds),
//!   and the coverage marks: `system_log/from` (the earliest time read, kept), `system_log/until` (the latest time
//!   read, raised) and the position `system_log/record` and `system_log/record_time` (the record the next read starts
//!   after, and its time created, which tells a log cleared since). A batch that restarts the coverage
//!   ([`Batch::restart`]: its read does not reach back to the stored end, R412-F01) replaces both coverage marks, so
//!   that the time between them, whose records were never read, is never inside the coverage.
//! - [`window`] gives the Advice the events of a window per UTC day and kind, inside the coverage and after the
//!   history tier's cutoff (`retention/history`, which deletes these rows with the other events, [`crate::retention`]);
//!   `None` when nothing was read inside the window.
//! - [`reader_state`] gives the collector the coverage and the position at start.

use crate::jobs::{mark, set_mark};
use crate::retention::RETENTION_HISTORY_KEY;
use perfy_model::time::Timestamp;
use rusqlite::Connection;
use std::collections::BTreeMap;

/// Most events of one kind stored per UTC day; a day that holds this many reads as "at least" that many.
pub const MAX_PER_KIND_DAY: u32 = 100;
/// `job_state`: the earliest time the reader covered (µs UTC).
pub const FROM_KEY: &str = "system_log/from";
/// `job_state`: the latest time the reader covered (µs UTC).
pub const UNTIL_KEY: &str = "system_log/until";
/// `job_state`: the record ID the next read starts after (a count, not a time).
pub const RECORD_KEY: &str = "system_log/record";
/// `job_state`: the time created of that record (µs UTC).
pub const RECORD_TIME_KEY: &str = "system_log/record_time";
/// Most events a window read takes (30 days of the seven kinds at the cap are 21 000).
pub const MAX_WINDOW_EVENTS: usize = 100_000;

const DAY_US: i64 = 86_400_000_000;

/// One event as stored.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EventRow {
    /// Its time created.
    pub ts: Timestamp,
    /// Its `perfy_model::syslog::SystemEvent` code (1 to 255).
    pub kind: u8,
    /// Its record ID in the channel.
    pub record: u64,
}

/// The record a read resumes after, with its time created.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Position {
    pub record: u64,
    pub time: Timestamp,
}

/// One batch of the reader: the events it read, and what it covered.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Batch {
    pub events: Vec<EventRow>,
    /// The start of the time the read covered: kept when it is earlier than the stored one, or none is stored.
    pub from: Timestamp,
    /// The end of the time the read covered: kept when it is later than the stored one.
    pub until: Timestamp,
    /// Where the next read starts; `None` keeps the stored one.
    pub position: Option<Position>,
    /// The read does not continue the stored coverage (a first read, or a lost position whose log no longer holds
    /// the records from the stored end on): `from` and `until` replace the stored ones (R412-F01).
    pub restart: bool,
}

/// What [`record`] did with a batch.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Stored {
    /// Events stored.
    pub stored: u32,
    /// Events already stored (read again).
    pub duplicates: u32,
    /// Events left out because their kind's day already held [`MAX_PER_KIND_DAY`].
    pub over_cap: u32,
    /// Events refused: a kind of 0, a record ID above `i64::MAX`, a time whose day cannot be computed.
    pub refused: u32,
}

/// The coverage and the position the reader left (all `None` before its first batch).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ReaderState {
    pub from: Option<Timestamp>,
    pub until: Option<Timestamp>,
    pub position: Option<Position>,
}

/// The events of one kind on one UTC day.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DayCount {
    /// The day's midnight (UTC).
    pub day: Timestamp,
    pub kind: u8,
    /// Events stored (at most [`MAX_PER_KIND_DAY`]).
    pub count: u32,
    /// The time created of the first and the last of them.
    pub first: Timestamp,
    pub last: Timestamp,
}

/// The events of a window, per UTC day and kind, in day then kind order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Window {
    /// The part of the asked window that the reader covered and the history still holds.
    pub from: Timestamp,
    pub to: Timestamp,
    pub days: Vec<DayCount>,
    /// The read stopped at [`MAX_WINDOW_EVENTS`] (the days after the last one are not counted).
    pub cut: bool,
}

/// The UTC day `[start, end)` of `ts`; `None` at the ends of the i64 range.
fn day_of(ts: i64) -> Option<(i64, i64)> {
    let start = ts.div_euclid(DAY_US).checked_mul(DAY_US)?;
    Some((start, start.checked_add(DAY_US)?))
}

/// Stores `batch` in one transaction ([module documentation](self)).
pub fn record(conn: &mut Connection, batch: &Batch) -> rusqlite::Result<Stored> {
    let tx = conn.transaction()?;
    let mut out = Stored::default();
    {
        let mut count = tx.prepare(
            "SELECT count(*) FROM system_event WHERE ts >= ?1 AND ts < ?2 AND kind = ?3",
        )?;
        let mut insert = tx.prepare(
            "INSERT INTO system_event (ts, kind, record) VALUES (?1, ?2, ?3) \
             ON CONFLICT (ts, kind, record) DO NOTHING",
        )?;
        // The rows of each (kind, day) met in this batch, counted once and then kept up to date.
        let mut held: BTreeMap<(u8, i64), u32> = BTreeMap::new();
        for e in &batch.events {
            let (Some((start, end)), Ok(record), true) =
                (day_of(e.ts.micros()), i64::try_from(e.record), e.kind > 0)
            else {
                out.refused = out.refused.saturating_add(1);
                continue;
            };
            let n = match held.get(&(e.kind, start)) {
                Some(n) => *n,
                None => {
                    let n: i64 = count.query_row((start, end, i64::from(e.kind)), |r| r.get(0))?;
                    u32::try_from(n).unwrap_or(u32::MAX)
                }
            };
            if n >= MAX_PER_KIND_DAY {
                held.insert((e.kind, start), n);
                out.over_cap = out.over_cap.saturating_add(1);
                continue;
            }
            if insert.execute((e.ts.micros(), i64::from(e.kind), record))? == 1 {
                out.stored = out.stored.saturating_add(1);
                held.insert((e.kind, start), n.saturating_add(1));
            } else {
                out.duplicates = out.duplicates.saturating_add(1);
                held.insert((e.kind, start), n);
            }
        }
    }
    let (from, until) = if batch.restart {
        (batch.from, batch.until)
    } else {
        let from = match mark(&tx, FROM_KEY)? {
            Some(stored) if stored <= batch.from => stored,
            _ => batch.from,
        };
        let until = match mark(&tx, UNTIL_KEY)? {
            Some(stored) if stored >= batch.until => stored,
            _ => batch.until,
        };
        (from, until)
    };
    set_mark(&tx, FROM_KEY, from)?;
    set_mark(&tx, UNTIL_KEY, until)?;
    if let Some(p) = batch.position
        && let Ok(record) = i64::try_from(p.record)
    {
        set_mark(&tx, RECORD_KEY, Timestamp::from_micros(record))?;
        set_mark(&tx, RECORD_TIME_KEY, p.time)?;
    }
    tx.commit()?;
    Ok(out)
}

/// The coverage and the position stored by the reader.
pub fn reader_state(conn: &Connection) -> rusqlite::Result<ReaderState> {
    let position = match (mark(conn, RECORD_KEY)?, mark(conn, RECORD_TIME_KEY)?) {
        (Some(record), Some(time)) => u64::try_from(record.micros())
            .ok()
            .map(|record| Position { record, time }),
        _ => None,
    };
    Ok(ReaderState {
        from: mark(conn, FROM_KEY)?,
        until: mark(conn, UNTIL_KEY)?,
        position,
    })
}

/// The events of `[from, to)` per UTC day and kind, inside the reader's coverage and after the history tier's
/// cutoff; `None` when the reader never stored a batch, or covered nothing of the window.
pub fn window(
    conn: &Connection,
    from: Timestamp,
    to: Timestamp,
) -> rusqlite::Result<Option<Window>> {
    let state = reader_state(conn)?;
    let (Some(covered_from), Some(covered_until)) = (state.from, state.until) else {
        return Ok(None);
    };
    let mut start = from.max(covered_from);
    if let Some(cutoff) = mark(conn, RETENTION_HISTORY_KEY)? {
        start = start.max(cutoff);
    }
    let end = to.min(covered_until);
    if start >= end {
        return Ok(None);
    }
    let mut st = conn.prepare(
        "SELECT ts, kind FROM system_event WHERE ts >= ?1 AND ts < ?2 ORDER BY ts, kind LIMIT ?3",
    )?;
    let limit = i64::try_from(MAX_WINDOW_EVENTS).unwrap_or(i64::MAX);
    let mut rows = st.query((start.micros(), end.micros(), limit.saturating_add(1)))?;
    let mut groups: BTreeMap<(i64, u8), DayCount> = BTreeMap::new();
    let mut read = 0usize;
    let mut cut = false;
    let mut end = end;
    while let Some(r) = rows.next()? {
        let ts: i64 = r.get(0)?;
        if read >= MAX_WINDOW_EVENTS {
            // The window ends where the read stopped, so that it never claims time it did not count.
            cut = true;
            end = Timestamp::from_micros(ts);
            break;
        }
        read = read.saturating_add(1);
        let kind: i64 = r.get(1)?;
        let (Some((day, _)), Ok(kind)) = (day_of(ts), u8::try_from(kind)) else {
            continue;
        };
        let at = Timestamp::from_micros(ts);
        groups
            .entry((day, kind))
            .and_modify(|g| {
                g.count = g.count.saturating_add(1);
                g.first = g.first.min(at);
                g.last = g.last.max(at);
            })
            .or_insert(DayCount {
                day: Timestamp::from_micros(day),
                kind,
                count: 1,
                first: at,
                last: at,
            });
    }
    Ok(Some(Window {
        from: start,
        to: end,
        days: groups.into_values().collect(),
        cut,
    }))
}

#[cfg(test)]
#[path = "system_event_tests.rs"]
mod tests;
