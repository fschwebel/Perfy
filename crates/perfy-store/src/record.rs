//! The records of Now's tiles (DEC-251, item 479): the highest 1-minute mean of a group of series, the series added
//! up minute by minute, since a component of the machine last changed, as its inventory change events tell.
//!
//! - [`last_changes`]: for each set of inventory fields (`perfy_model::inventory::in_fields`), the time of the newest
//!   `InventoryChange` event of one of them in the last [`MAX_SPAN_US`], reading the events of that span newest first
//!   through the `event_ts` index, at most [`MAX_CHANGE_SCAN`] rows.
//! - [`minute_record`]: the minute whose summed mean is the highest over a range, from the 1-minute rollup buckets
//!   (L1: the stored rollups of past days, today's buckets computed from the raw samples, as the L1 tier of a query
//!   gives them). A bucket counts only when its samples cover at least [`MIN_COVER_US`] of the minute, so that one
//!   second of a burst, alone in a minute at the edge of a gap, never sets the record; a burst inside a covered minute
//!   weighs one second of the minute's mean. The range is at most the last [`MAX_SPAN_US`] (366 days, the minute
//!   rollups' default retention), and each day is a step that checks the job's interrupt (`crate::interrupt`), so the
//!   work is bounded by the days and the series, never by the size of the store.

use crate::capped::Refusals;
use crate::event::{Event, EventKind};
use crate::open_block::OpenBlock;
use crate::query::{self, QueryError, SnapshotMemo, Tier};
use crate::reader::series_meta;
use crate::rollup::{DAY_US, Level, day_start};
use perfy_model::identity::SeriesId;
use perfy_model::inventory;
use perfy_model::time::Timestamp;
use rusqlite::Connection;

/// The most event rows (of any kind) [`last_changes`] reads, newest first, before it stops. A set of fields without a
/// change among them is given the time of the oldest row read: its component changed at that time or before, so a
/// record since then is one of a component that did not change.
pub const MAX_CHANGE_SCAN: usize = 100_000;

/// [`last_changes`]'s statement: the events of a time range, newest first, through the `event_ts` index (R479-F1: a
/// filter on `kind`, which no index holds, walked every event since the store began when a part never changed). Only
/// the inventory changes' payloads are read, through `event::event_data!` (item 330: every row's payload was read
/// whole, whatever its kind; a payload longer than any event's is now refused unread).
pub(crate) const CHANGES_SQL: &str = concat!(
    "SELECT ts, kind, CASE WHEN kind = 6 THEN ",
    crate::event::event_data!(),
    " END FROM event WHERE ts >= ?1 AND ts <= ?2 ORDER BY ts DESC, id DESC LIMIT ?3"
);

// The statement above names inventory changes by their code.
const _: () = assert!(EventKind::InventoryChange as u8 == 6);

/// The least time a minute bucket's samples must cover (its sample count times the series' sampling period) to count
/// in [`minute_record`]: half the minute.
pub const MIN_COVER_US: i64 = 30_000_000;

/// The longest range [`minute_record`] reads: 366 days before its end.
pub const MAX_SPAN_US: i64 = 366 * DAY_US;

/// The most series of one [`minute_record`].
pub const MAX_IDS: usize = 64;

/// The events read between two checks of the job's interrupt.
const CHECK_EVERY: usize = 1024;

/// For each of `sets` (inventory fields as `perfy_model::inventory::in_fields` reads them), the time of the newest
/// `InventoryChange` event of the last [`MAX_SPAN_US`] up to `at` whose key is one of its fields; `None` when those
/// events hold none. An older change does not matter: [`minute_record`] never reads further back. Reads the events of
/// that span newest first through the `event_ts` index, at most [`MAX_CHANGE_SCAN`] rows of any kind, and stops once
/// every set has its time; events that do not decode are skipped. The count of those ([`last_changes_read`]) is left
/// out here: the Now tiles show no text, and `perfy-collector doctor` reports every refused event row.
pub fn last_changes(
    conn: &Connection,
    sets: &[&[&str]],
    at: Timestamp,
) -> rusqlite::Result<Vec<Option<Timestamp>>> {
    last_changes_within(conn, sets, at, MAX_CHANGE_SCAN)
}

/// [`last_changes`] reading at most `cap` rows.
pub(crate) fn last_changes_within(
    conn: &Connection,
    sets: &[&[&str]],
    at: Timestamp,
    cap: usize,
) -> rusqlite::Result<Vec<Option<Timestamp>>> {
    Ok(last_changes_read_within(conn, sets, at, cap)?.found)
}

/// What [`last_changes_read`] read.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct LastChanges {
    /// For each set of fields, the time of its last change ([`last_changes`]).
    pub found: Vec<Option<Timestamp>>,
    /// Item 519 (BC-3329): the inventory changes read that were refused (a payload that does not decode, longer than
    /// `event::MAX_PAYLOAD` or no blob): a change they recorded is not found, so a record may span it.
    pub refused: u32,
    /// Why the newest of them was refused; `None` when none was.
    pub reason: Option<crate::bytes::DecodeError>,
}

impl LastChanges {
    fn new<K: Ord>(found: Vec<Option<Timestamp>>, refused: Refusals<K>) -> LastChanges {
        let (refused, reason) = refused.into_parts();
        LastChanges {
            found,
            refused,
            reason,
        }
    }
}

/// [`last_changes`] with the inventory changes it refused, counted with the newest one's reason.
pub fn last_changes_read(
    conn: &Connection,
    sets: &[&[&str]],
    at: Timestamp,
) -> rusqlite::Result<LastChanges> {
    last_changes_read_within(conn, sets, at, MAX_CHANGE_SCAN)
}

/// [`last_changes_read`] reading at most `cap` rows.
fn last_changes_read_within(
    conn: &Connection,
    sets: &[&[&str]],
    at: Timestamp,
    cap: usize,
) -> rusqlite::Result<LastChanges> {
    let mut found: Vec<Option<Timestamp>> = vec![None; sets.len()];
    // The rows come newest first: the first one read is the newest, so the order key counts down.
    let mut refused = Refusals::new();
    if sets.is_empty() {
        return Ok(LastChanges::new(found, refused));
    }
    let change = EventKind::InventoryChange as i64;
    let mut st = conn.prepare(CHANGES_SQL)?;
    let limit = i64::try_from(cap).unwrap_or(i64::MAX);
    let from = at.micros().saturating_sub(MAX_SPAN_US);
    let mut rows = st.query((from, at.micros(), limit))?;
    let mut read = 0usize;
    let mut oldest = None;
    while let Some(row) = rows.next()? {
        if read.is_multiple_of(CHECK_EVERY) {
            crate::interrupt::check()?;
        }
        let order = std::cmp::Reverse(read);
        read = read.saturating_add(1);
        let ts: i64 = row.get(0)?;
        oldest = Some(Timestamp::from_micros(ts));
        if row.get::<_, i64>(1)? != change {
            continue;
        }
        let key = match crate::event::stored(ts, change, row.get_ref(2)?) {
            Ok(Event::InventoryChange { key, .. }) => key,
            // `stored` decodes the kind it is given: no other event.
            Ok(_) => continue,
            Err(why) => {
                refused.note(order, why);
                continue;
            }
        };
        for (slot, fields) in found.iter_mut().zip(sets) {
            if slot.is_none() && inventory::in_fields(&key, fields) {
                *slot = Some(Timestamp::from_micros(ts));
            }
        }
        if found.iter().all(Option::is_some) {
            return Ok(LastChanges::new(found, refused));
        }
    }
    if read >= cap {
        for slot in found.iter_mut().filter(|s| s.is_none()) {
            *slot = oldest;
        }
    }
    Ok(LastChanges::new(found, refused))
}

/// The highest summed minute of [`minute_record`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MinuteRecord {
    /// The start of the minute (UTC, on the minute grid).
    pub at: Timestamp,
    /// The sum of the series' means over that minute (SI units of the series).
    pub mean: f64,
}

/// The minute of `[from, to)` whose summed mean is the highest: for each minute bucket that starts within the range
/// (a minute that starts before `from` holds data from before it, and is left out), the sum of the means of the
/// series of `ids` whose bucket covers at least [`MIN_COVER_US`]; `None` without such a minute. The range is cut to
/// the last [`MAX_SPAN_US`] before `to` and the series to the first [`MAX_IDS`]; ties keep the earlier minute. A
/// series that is not in the catalogue is an error ([`QueryError::Read`]).
pub fn minute_record(
    conn: &Connection,
    open: Option<&OpenBlock>,
    memo: &SnapshotMemo,
    ids: &[SeriesId],
    from: Timestamp,
    to: Timestamp,
) -> Result<Option<MinuteRecord>, QueryError> {
    if !query::range_is_valid(from, to) {
        return Err(QueryError::Range { from, to });
    }
    let from = from.max(Timestamp::from_micros(
        to.micros().saturating_sub(MAX_SPAN_US),
    ));
    if from >= to || ids.is_empty() {
        return Ok(None);
    }
    let metas = ids
        .iter()
        .take(MAX_IDS)
        .map(|id| series_meta(conn, *id).map(|m| (*id, m)))
        .collect::<Result<Vec<_>, _>>()?;
    let minute = Level::L1.bucket_us();
    let rows = Level::L1.rows();
    let px = u32::try_from(rows).unwrap_or(u32::MAX);
    let mut best: Option<MinuteRecord> = None;
    let mut day = day_start(from);
    while day < to {
        crate::interrupt::check()?;
        let next = Timestamp::from_micros(day.micros().saturating_add(DAY_US));
        if next <= day {
            break;
        }
        let mut sums: Vec<Option<f64>> = vec![None; rows];
        for (id, meta) in &metas {
            // One column per minute bucket of the day: the column index is the minute.
            let r = query::tier_in(conn, open, memo, meta, *id, (day, next), px, Tier::L1, None)?;
            for c in &r.columns {
                let covered = i64::try_from(c.count)
                    .unwrap_or(i64::MAX)
                    .saturating_mul(r.period_us);
                if covered < MIN_COVER_US || !c.mean.is_finite() {
                    continue;
                }
                let slot = usize::try_from(c.index).ok().and_then(|i| sums.get_mut(i));
                if let Some(slot) = slot {
                    *slot = Some(slot.unwrap_or(0.0) + c.mean);
                }
            }
        }
        for (i, sum) in sums.into_iter().enumerate() {
            let Some(sum) = sum.filter(|s| s.is_finite()) else {
                continue;
            };
            let offset = i64::try_from(i).unwrap_or(i64::MAX).saturating_mul(minute);
            let start = day.micros().saturating_add(offset);
            if start < from.micros() || start >= to.micros() {
                continue;
            }
            if best.is_none_or(|b| sum > b.mean) {
                best = Some(MinuteRecord {
                    at: Timestamp::from_micros(start),
                    mean: sum,
                });
            }
        }
        day = next;
    }
    Ok(best)
}

#[cfg(test)]
#[path = "record_tests.rs"]
mod tests;
