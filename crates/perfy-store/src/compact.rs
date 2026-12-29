//! Day compaction and incremental vacuum, parts of the daily job (storage.md §6 step 4, §10).
//!
//! Compaction re-encodes the 4 h blocks of one sample group over one completed UTC day into one block that
//! starts at the day's midnight: one ticks row and one chunk per series, with each chunk's codec chosen
//! again over the whole day. The samples do not change (the reader returns the same points). One group-day
//! is one transaction (delete the 4 h rows, insert the day rows), so a crash leaves either form. A day is
//! compacted when the group has more than one row in it, or one row that does not start at midnight, and
//! only if the day block costs fewer bytes: its blobs plus [`ROW_OVERHEAD_BYTES`] per row against the
//! same for the 4 h rows (FOR64 frames make the blobs of a day about as large as those of its blocks; long
//! gaps inside a day can make the day's ticks larger). A group-day holding a row that fails to decode, or whose
//! blob is longer than its kind's cap (refused unread, item 518), is left as it is and reported. So is a group-day whose
//! rows and index entries do not match ([`compact_group_day`]), unreported. Days older than the raw
//! retention window are skipped (retention deletes them). Mark `compact`: every day before it is done.
//!
//! The incremental vacuum (`PRAGMA incremental_vacuum`, possible because the database uses
//! `auto_vacuum=INCREMENTAL`) returns free pages to the file system in steps of a few hundred pages, each
//! its own transaction, at most once per `every_days` days (every night by default; mark `vacuum`: the UTC
//! day of the last complete vacuum).

use crate::capped::{CappedBlob, Held};
use crate::chunk::{ChunkSample, chunk_data, decode_chunk};
use crate::damaged_key::LeftRows;
use crate::failpoint;
use crate::quarantine::{CorruptRow, Origin};
use crate::rollup::{DAY_US, day_start};
use crate::seal::{BLOCK_DAY_US, SealedBlock, block_span_us, encode_block_from, insert_block};
use crate::ticks::{decode_ticks, ticks_data};
use crate::validity::MAX_CHUNK_SAMPLES;
use perfy_model::frame::{GroupId, SampleFlags};
use perfy_model::identity::SeriesId;
use perfy_model::time::Timestamp;
use rusqlite::{Connection, OptionalExtension, TransactionBehavior};
use std::collections::HashSet;

pub const COMPACT_KEY: &str = "compact";

/// Estimated SQLite cost of one raw row beyond its blob (record header, cell, index entry). The bundled
/// SQLite at 4 KiB pages uses about 53 B per `raw_chunk` row with its unique index (measured by
/// `tests::the_row_overhead_estimate_is_below_the_measured_one`); 48 B is used so that compaction errs
/// towards keeping the 4 h blocks.
pub const ROW_OVERHEAD_BYTES: u64 = 48;
pub const VACUUM_KEY: &str = "vacuum";

/// What compaction did in one run.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct CompactReport {
    /// Group-days re-encoded into one block.
    pub group_days: u64,
    /// Group-days left in 4 h blocks because one day block would not be smaller.
    pub kept: u64,
    /// Blob bytes (ticks and chunks) of the compacted group-days before and after.
    pub bytes_before: u64,
    pub bytes_after: u64,
    /// Rows that failed to decode; their group-days were left as they are.
    pub corrupt: Vec<CorruptRow>,
    /// Rows whose damaged key kept their group-days in their 4 h blocks ([`compact_group_day`]).
    pub left: LeftRows,
}

const INVALID: ChunkSample = ChunkSample {
    value: None,
    flags: SampleFlags::NONE,
};

/// A stored chunk: row id, series, block start and blob, or why the blob was refused unread (item 518: longer than
/// `chunk::MAX_BLOB`, or no blob); no blob when its record does not hold the key of its index entry (item 635).
type ChunkRow = (i64, SeriesId, i64, Option<CappedBlob>);

/// The groups sealed in 4 h blocks.
fn compactable_groups(conn: &Connection) -> rusqlite::Result<Vec<GroupId>> {
    let mut st = conn.prepare("SELECT id, period_us FROM sample_group ORDER BY id")?;
    let groups: Vec<(u16, i64)> = st
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<Result<_, _>>()?;
    Ok(groups
        .into_iter()
        .filter(|(_, period)| block_span_us(*period) < BLOCK_DAY_US)
        .map(|(id, _)| GroupId(id))
        .collect())
}

#[cfg(test)]
thread_local! {
    /// Test seam (CR-R5-F03): the chunk row read (0: the first of a group-day) before which the connection
    /// is interrupted, so that SQLite fails that read with SQLITE_INTERRUPT, in the middle of the walk.
    pub(crate) static INTERRUPT_CHUNK_READ: std::cell::Cell<Option<u64>> =
        const { std::cell::Cell::new(None) };
    /// Test seam (T4-F04): the vacuum step (0: the first) run with `query_only` on, so that SQLite fails
    /// that `incremental_vacuum` (SQLITE_READONLY), as it fails with SQLITE_FULL on a full disk.
    pub(crate) static FAIL_VACUUM_STEP: std::cell::Cell<Option<u64>> =
        const { std::cell::Cell::new(None) };
}

/// What compaction did to one group-day.
enum Outcome {
    /// Nothing done (no rows, already one day block, a row failed to decode, or an index entry does not match its row).
    Nothing,
    /// The day block would not be smaller; the 4 h blocks stay.
    Kept,
    /// Compacted: blob bytes before and after.
    Compacted(u64, u64),
}

/// One of the two raw tables, as the compaction reads its unique index.
struct RawIndex {
    table: &'static str,
    /// The entries (id, group or series, start) in the order of the index, and from the last one back.
    walk: [&'static str; 2],
    /// The search of a row by its key.
    find: &'static str,
    /// The entries of a group-day (group `?1`, starts in `[?2, ?3)`) by a search.
    day: &'static str,
}

/// `raw_ticks`, then `raw_chunk`.
const RAW: [RawIndex; 2] = [
    RawIndex {
        table: "raw_ticks",
        walk: [
            "SELECT id, sample_group, block_start FROM raw_ticks ORDER BY sample_group, block_start",
            "SELECT id, sample_group, block_start FROM raw_ticks \
             ORDER BY sample_group DESC, block_start DESC",
        ],
        find: "SELECT 1 FROM raw_ticks WHERE sample_group = ?1 AND block_start = ?2",
        day: "SELECT id, sample_group, block_start FROM raw_ticks \
              WHERE sample_group = ?1 AND block_start >= ?2 AND block_start < ?3",
    },
    RawIndex {
        table: "raw_chunk",
        walk: [
            "SELECT id, series, block_start FROM raw_chunk ORDER BY series, block_start",
            "SELECT id, series, block_start FROM raw_chunk ORDER BY series DESC, block_start DESC",
        ],
        find: "SELECT 1 FROM raw_chunk WHERE series = ?1 AND block_start = ?2",
        day: "SELECT c.id, c.series, c.block_start FROM raw_chunk c JOIN series s ON s.id = c.series \
              WHERE s.sample_group = ?1 AND c.block_start >= ?2 AND c.block_start < ?3",
    },
];

/// A row as its index entry gives it: its group or series, its block start and its id.
type Entry = (i64, i64, i64);

/// The entry read as (id, group or series, start); `None` when one is not an integer (the search by type reports it).
fn entry_at(r: &rusqlite::Row<'_>) -> rusqlite::Result<Option<Entry>> {
    let key = crate::typed::integer_at(r, 1)?.zip(crate::typed::integer_at(r, 2)?);
    let id: i64 = r.get(0)?;
    Ok(key.map(|(owner, start)| (owner, start, id)))
}

/// What a walk of the unique indexes of the raw tables found ([`order_of_indexes`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Order {
    /// Every entry reads, is a pair of integers and is in its place.
    Sound,
    /// An entry is out of its place.
    Broken,
    /// An entry or a page does not read; those before it are in their places.
    Unread,
}

/// Walks the unique indexes of the raw tables in their order. One damaged entry out of order (one flipped bit) misleads
/// the searches by key near it, and which rows they pass over depends on where the index pages stand. Cost: 0.13 s
/// for 1,000,000 chunks (storage.md section 10), once in each call that has a day to compact.
pub(crate) fn order_of_indexes(conn: &Connection) -> rusqlite::Result<Order> {
    let mut order = Order::Sound;
    for index in &RAW {
        let mut st = conn.prepare(index.walk[0])?;
        let mut rows = st.query([])?;
        let mut last = None;
        loop {
            let entry = match rows.next() {
                Ok(Some(r)) => entry_at(r)?,
                Ok(None) => break,
                Err(_) => {
                    order = Order::Unread;
                    break;
                }
            };
            let key = entry.map(|(owner, start, _)| (owner, start));
            if key.is_none() || key <= last {
                return Ok(Order::Broken);
            }
            last = key;
        }
    }
    Ok(order)
}

/// Calls `f` with each entry of `index`, wherever it stands: a search by key passes over intact rows near an entry out
/// of order, a walk does not. Where an entry or a page does not read, the walk goes on from the last entry back to it.
/// Only for indexes that are not sound, and, when an entry does not read, outside a transaction: SQLite refuses every
/// write of one in which a read met such an entry.
fn each_entry(
    conn: &Connection,
    index: &RawIndex,
    mut f: impl FnMut(Entry) -> rusqlite::Result<()>,
) -> rusqlite::Result<()> {
    for sql in index.walk {
        let mut st = conn.prepare(sql)?;
        let mut rows = st.query([])?;
        loop {
            match rows.next() {
                Ok(Some(r)) => {
                    if let Some(entry) = entry_at(r)? {
                        f(entry)?;
                    }
                }
                Ok(None) => return Ok(()),
                Err(_) => break,
            }
        }
    }
    Ok(())
}

/// The most rows [`not_found`] lists (16 bytes each): a store with more is not compacted.
const NOT_FOUND_MAX: usize = 1 << 20;

/// The rows of the raw tables that a search by their own key does not find, by table (0: `raw_ticks`) and id; `None` for
/// more than [`NOT_FOUND_MAX`]. A search that meets an entry that does not read finds nothing. As [`each_entry`].
fn not_found(conn: &Connection) -> rusqlite::Result<Option<HashSet<(usize, i64)>>> {
    let mut out = HashSet::new();
    let mut more = false;
    for (table, index) in RAW.iter().enumerate() {
        let mut find = conn.prepare(index.find)?;
        each_entry(conn, index, |(owner, start, id)| {
            if !more && !find.exists((owner, start)).unwrap_or(false) {
                more = out.len() == NOT_FOUND_MAX;
                if !more {
                    out.insert((table, id));
                }
            }
            Ok(())
        })?;
    }
    Ok((!more).then_some(out))
}

/// The rows of `group` that start in `[from, to)`, of `raw_ticks` (0) or `raw_chunk` (1), by group or series and start:
/// 24 bytes each, for a day at most six blocks of one chunk per series. By a search when the indexes are in order, else
/// by a walk of the index.
fn day_rows(
    conn: &Connection,
    table: usize,
    group: GroupId,
    (from, to): (i64, i64),
    ordered: bool,
) -> rusqlite::Result<Vec<Entry>> {
    let index = &RAW[table];
    let mut out = Vec::new();
    if ordered {
        let mut st = conn.prepare(index.day)?;
        let mut rows = st.query((i64::from(group.0), from, to))?;
        while let Some(r) = rows.next()? {
            out.extend(entry_at(r)?);
        }
    } else {
        let owners: HashSet<i64> = if table == 0 {
            HashSet::from([i64::from(group.0)])
        } else {
            conn.prepare("SELECT id FROM series WHERE sample_group = ?1")?
                .query_map([i64::from(group.0)], |r| r.get(0))?
                .collect::<rusqlite::Result<_>>()?
        };
        each_entry(conn, index, |entry| {
            if (from..to).contains(&entry.1) && owners.contains(&entry.0) {
                out.push(entry);
            }
            Ok(())
        })?;
    }
    out.sort_unstable();
    Ok(out)
}

/// Whether the stored record read as (`owner`, start) in columns 0 and 1 holds the key of `row`'s index entry.
fn same_key(r: &rusqlite::Row<'_>, row: Entry) -> rusqlite::Result<bool> {
    Ok((
        crate::typed::integer_at(r, 0)?,
        crate::typed::integer_at(r, 1)?,
    ) == (Some(row.0), Some(row.1)))
}

/// Compacts one group-day if needed.
///
/// Item 635 (BC-3931): SQLite takes a row's series and block start from the unique index, whose entry may be the damaged
/// copy (one flipped bit): a series that became its neighbour's put the samples in the neighbour's column. Each row is
/// now read by its id, and its record must hold the key of its entry. When one does not, or a row of the day block is
/// not stored, nothing is written: the group-day stays in its blocks, as one with a row that does not decode does, the
/// row goes to `left` ([`crate::damaged_key`]) and the other groups and days are compacted. A delete of such a row
/// failed the compaction of the day, and of every later one, on every daily run.
///
/// Without `ordered` (an entry out of order, [`Order::Broken`]) the rows come from a walk of the index, so that the day
/// block lacks none that a search passes over. The deletes and the insert then move the misleading entry among the
/// index pages, for the other groups' rows too: they are committed only when the searches by key find no fewer of the
/// other rows than before ([`not_found`]), and find the day block.
fn compact_group_day(
    conn: &Connection,
    group: GroupId,
    day: Timestamp,
    corrupt: &mut Vec<CorruptRow>,
    left: &mut LeftRows,
    ordered: bool,
) -> rusqlite::Result<Outcome> {
    let (from, to) = (day.micros(), day.micros() + DAY_US);
    let ticks_rows = day_rows(conn, 0, group, (from, to), ordered)?;
    // Compacted already: one block that starts at midnight (its rows are not read).
    if ticks_rows.is_empty() || (ticks_rows.len() == 1 && ticks_rows[0].1 == from) {
        return Ok(Outcome::Nothing);
    }
    let mut bytes_before = 0u64;
    let mut ticks: Vec<Timestamp> = Vec::new();
    let mut bounds = Vec::new();
    {
        // Item 518 (BC-3327): each blob through its size cap, so a longer one is refused unread. BOUND (item 543,
        // BC-3496): each ticks row is decoded as it is read, so the read holds one at a time (at most
        // `ticks::MAX_BLOB`), where it held the day's rows before decoding them (about 51 MB for six 4 h blocks at
        // the cap).
        let mut st = conn.prepare(concat!(
            "SELECT sample_group, block_start, ",
            ticks_data!("data"),
            " FROM raw_ticks NOT INDEXED WHERE id = ?1"
        ))?;
        for row in &ticks_rows {
            let (_, start, ticks_id) = *row;
            let mut read = st.query([ticks_id])?;
            let Some(r) = read.next()? else {
                left.add("raw_ticks", ticks_id);
                return Ok(Outcome::Nothing);
            };
            if !same_key(r, *row)? {
                left.add("raw_ticks", ticks_id);
                return Ok(Outcome::Nothing);
            }
            let blob = crate::ticks::stored(r.get_ref(2)?);
            let _held = Held::new(blob.as_ref().map_or(0, |b| b.len()));
            let decoded = match blob {
                Ok(blob) => {
                    bytes_before += blob.len() as u64;
                    decode_ticks(blob).map_err(|e| e.to_string())
                }
                Err(refused) => Err(refused.to_string()),
            };
            match decoded {
                Ok(t) => {
                    bounds.push((start, ticks.len(), t.len()));
                    ticks.extend(t);
                }
                Err(reason) => {
                    corrupt.push(CorruptRow {
                        origin: Origin::RawTicks,
                        id: ticks_id,
                        ts: Timestamp::from_micros(start),
                        reason,
                    });
                    return Ok(Outcome::Nothing);
                }
            }
        }
    }
    if ticks.len() > MAX_CHUNK_SAMPLES {
        return Ok(Outcome::Nothing); // More samples than one chunk may hold: the 4 h blocks stay.
    }
    // V5 (docs/dev/overhead.md): the chunks are read and decoded one series at a time. A day column of a
    // 1 Hz series is 2 MB as samples; the columns of every series of a group at once took hundreds of MB.
    // What stays is one column and the encoded day chunks (at most the size of the 4 h chunks).
    let chunk_rows = day_rows(conn, 1, group, (from, to), ordered)?;
    let mut st = conn.prepare(concat!(
        "SELECT series, block_start, ",
        chunk_data!("data"),
        " FROM raw_chunk NOT INDEXED WHERE id = ?1"
    ))?;
    let mut rows = chunk_rows.iter();
    #[cfg(test)]
    let mut reads = 0u64;
    let mut next_row = move || -> rusqlite::Result<Option<ChunkRow>> {
        #[cfg(test)]
        {
            if INTERRUPT_CHUNK_READ.with(std::cell::Cell::get) == Some(reads) {
                return Err(rusqlite::Error::SqliteFailure(
                    rusqlite::ffi::Error::new(rusqlite::ffi::SQLITE_INTERRUPT),
                    None,
                ));
            }
            reads += 1;
        }
        let Some(row) = rows.next() else {
            return Ok(None);
        };
        let (series, start, id) = *row;
        // The group's series, whose ids are `u32`: the walk took the group from the catalogue.
        let series = SeriesId(u32::try_from(series).unwrap_or(u32::MAX));
        let blob = st
            .query_row([id], |r| {
                Ok(if same_key(r, *row)? {
                    Some(crate::chunk::stored(r.get_ref(2)?).map(<[u8]>::to_vec))
                } else {
                    None
                })
            })
            .optional()?
            .flatten();
        Ok(Some((id, series, start, blob)))
    };
    let mut ahead = next_row()?;
    let mut failed: Option<rusqlite::Error> = None;
    let mut found_corrupt = false;
    let mut other_key: Option<i64> = None;
    let columns = std::iter::from_fn(|| {
        let series = ahead.as_ref()?.1;
        let mut column = vec![INVALID; ticks.len()];
        while let Some((id, _, start, blob)) = ahead.take_if(|(_, s, _, _)| *s == series) {
            let Some(blob) = blob else {
                other_key = Some(id);
                return None;
            };
            bytes_before += blob.as_ref().map_or(0, |b| b.len() as u64);
            let ts = Timestamp::from_micros(start);
            let reason = match (bounds.iter().find(|(s, _, _)| *s == start), blob) {
                (_, Err(refused)) => Some(refused.to_string()),
                (None, Ok(_)) => Some(crate::quarantine::CHUNK_WITHOUT_TICKS.to_owned()),
                (Some(&(_, offset, n)), Ok(blob)) => match decode_chunk(&blob) {
                    Ok(samples) if samples.len() == n => {
                        column[offset..offset + n].copy_from_slice(&samples);
                        None
                    }
                    Ok(samples) => Some(crate::quarantine::count_mismatch(samples.len(), n)),
                    Err(e) => Some(e.to_string()),
                },
            };
            if let Some(reason) = reason {
                corrupt.push(CorruptRow {
                    origin: Origin::RawChunk,
                    id,
                    ts,
                    reason,
                });
                found_corrupt = true;
                return None;
            }
            match next_row() {
                Ok(row) => ahead = row,
                Err(e) => {
                    failed = Some(e);
                    return None;
                }
            }
        }
        Some((series, column))
    });
    let encoded = encode_block_from(group, day, &ticks, columns);
    // The statement is finished before the transaction.
    drop(next_row);
    if let Some(e) = failed {
        return Err(e);
    }
    if let Some(id) = other_key {
        left.add("raw_chunk", id);
        return Ok(Outcome::Nothing);
    }
    if found_corrupt {
        return Ok(Outcome::Nothing);
    }
    let Ok(block) = encoded else {
        return Ok(Outcome::Nothing);
    };
    let bytes_after = block.ticks_blob.len() as u64
        + block
            .chunks
            .iter()
            .map(|c| c.blob.len() as u64)
            .sum::<u64>();
    let rows_before = (ticks_rows.len() + chunk_rows.len()) as u64;
    let rows_after = 1 + block.chunks.len() as u64;
    if bytes_after + rows_after * ROW_OVERHEAD_BYTES
        >= bytes_before + rows_before * ROW_OVERHEAD_BYTES
    {
        return Ok(Outcome::Kept);
    }
    let tx = rusqlite::Transaction::new_unchecked(conn, TransactionBehavior::Immediate)?;
    let before = if ordered {
        None
    } else {
        match not_found(&tx)? {
            None => return Ok(Outcome::Nothing),
            found => found,
        }
    };
    let mut undeleted = LeftRows::default();
    for (index, rows) in [(&RAW[1], &chunk_rows), (&RAW[0], &ticks_rows)] {
        let table = index.table;
        let mut delete = tx.prepare(&format!("DELETE FROM {table} WHERE id = ?1"))?;
        for (_, _, id) in rows {
            // A row whose two copies agree and whose entry the delete still does not find: an entry near it is out of
            // order. Its samples are in the day block, so it may stay beside it.
            if crate::damaged_key::change_row(&tx, &mut delete, [id])?.is_none() {
                undeleted.add(table, *id);
            }
        }
    }
    let inserted = insert_block(&tx, &block)? as u64;
    let found = match before {
        None => true,
        Some(before) => {
            // The day's own rows may stay beside the day block, which holds their samples.
            let day: HashSet<(usize, i64)> = ticks_rows
                .iter()
                .map(|(_, _, id)| (0, *id))
                .chain(chunk_rows.iter().map(|(_, _, id)| (1, *id)))
                .collect();
            not_found(&tx)?.is_some_and(|after| after.difference(&day).count() <= before.len())
                && found_by_key(&tx, &block)?
        }
    };
    if inserted != rows_after || !found {
        // Dropping the transaction rolls it back.
        for (_, _, id) in ticks_rows {
            left.add("raw_ticks", id);
        }
        return Ok(Outcome::Nothing);
    }
    left.append(&undeleted);
    failpoint::hit(failpoint::COMPACT_MID);
    tx.commit()?;
    Ok(Outcome::Compacted(bytes_before, bytes_after))
}

/// Whether each row of `block`, inserted in the caller's transaction, is found again by its key: in an index with an entry
/// out of order, the reads would miss a row that is not.
fn found_by_key(conn: &Connection, block: &SealedBlock) -> rusqlite::Result<bool> {
    let start = block.block_start.micros();
    let mut chunk = conn.prepare(RAW[1].find)?;
    for c in &block.chunks {
        if !chunk.exists((i64::from(c.series.0), start))? {
            return Ok(false);
        }
    }
    conn.prepare(RAW[0].find)?
        .exists((i64::from(block.group.0), start))
}

/// Compacts every completed day from the `compact` mark (or the first raw day) to the day before `today`,
/// skipping days before `oldest` (raw retention deletes them) and the days without raw data: it goes from a day to
/// the next one that has raw rows, so a store kept forever (206b, DEC-193) with a stray ancient block (a corrupt
/// row) does not step through every empty day in between.
pub fn compact_days(
    conn: &Connection,
    today: Timestamp,
    oldest: Timestamp,
) -> rusqlite::Result<CompactReport> {
    let mut report = CompactReport::default();
    compact_days_within(
        conn,
        today,
        oldest,
        &crate::jobs::Deadline::none(),
        &mut report,
    )?;
    Ok(report)
}

/// [`compact_days`] until `deadline`, asked before each day (the `compact` mark moves past whole days), adding to
/// `report`, which keeps what the days before an error did (their corrupt rows, BC-2509): false when the
/// deadline passed before every day was done.
pub(crate) fn compact_days_within(
    conn: &Connection,
    today: Timestamp,
    oldest: Timestamp,
    deadline: &crate::jobs::Deadline,
    report: &mut CompactReport,
) -> rusqlite::Result<bool> {
    let groups = compactable_groups(conn)?;
    let start = match crate::jobs::mark(conn, COMPACT_KEY)? {
        Some(mark) => mark,
        None => {
            let first = conn.query_row("SELECT min(block_start) FROM raw_ticks", [], |r| {
                crate::typed::time_at(r, 0)
            })?;
            match first {
                Some(t) => day_start(Timestamp::from_micros(t)),
                None => return Ok(true),
            }
        }
    };
    let mut day = start.max(day_start(oldest));
    let mut ordered = None;
    while day < today {
        match crate::jobs::next_raw_day(conn, Some(day))? {
            Some(next) if next < today => day = day.max(next),
            _ => {
                crate::jobs::set_mark(conn, COMPACT_KEY, today)?;
                break;
            }
        }
        if deadline.stop() {
            return Ok(false);
        }
        let ordered = match ordered {
            Some(ordered) => ordered,
            None => match order_of_indexes(conn)? {
                Order::Sound => *ordered.insert(true),
                Order::Broken => *ordered.insert(false),
                // A damaged page that holds other days or other series stops nothing: each row that reads is found by
                // its key. When one is not, the entry misleads the searches, and what the deletes and inserts of a
                // compaction would hide cannot be checked before the commit: the days stay in their blocks, the mark
                // too, and the job of the next UTC day tries again.
                Order::Unread => match not_found(conn)? {
                    Some(rows) if rows.is_empty() => *ordered.insert(true),
                    rows => {
                        let first = rows.and_then(|rows| rows.into_iter().min());
                        let (table, id) = first.unwrap_or((1, 0));
                        report.left.add(RAW[table].table, id);
                        return Ok(true);
                    }
                },
            },
        };
        for group in &groups {
            let (corrupt, left) = (&mut report.corrupt, &mut report.left);
            match compact_group_day(conn, *group, day, corrupt, left, ordered)? {
                Outcome::Nothing => {}
                Outcome::Kept => report.kept += 1,
                Outcome::Compacted(before, after) => {
                    report.group_days += 1;
                    report.bytes_before += before;
                    report.bytes_after += after;
                }
            }
        }
        day = Timestamp::from_micros(day.micros() + DAY_US);
        crate::jobs::set_mark(conn, COMPACT_KEY, day)?;
        deadline.worked();
    }
    Ok(true)
}

/// Pages on the free list.
pub fn free_pages(conn: &Connection) -> rusqlite::Result<u64> {
    conn.pragma_query_value(None, "freelist_count", |r| r.get::<_, i64>(0))
        .map(|n| u64::try_from(n).unwrap_or(0))
}

/// What one vacuum pass did.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct VacuumPass {
    /// Pages returned to the file system.
    pub released: u64,
    /// The free list is empty (or the vacuum was not due), and the `vacuum` mark is set. False when the
    /// pass stopped at its page budget; the next pass continues (T4-F05).
    pub complete: bool,
}

/// Returns free pages to the file system, `step` pages per transaction and at most `budget` pages in this
/// pass, if the last complete vacuum is at least `every_days` days before `today`. The `vacuum` mark is set
/// to `today` only once the free list is empty, so a pass that stops at its budget, or fails, is continued
/// by the next call.
pub fn vacuum_if_due(
    conn: &Connection,
    today: Timestamp,
    every_days: i64,
    step: u32,
    budget: u64,
) -> rusqlite::Result<VacuumPass> {
    let due = crate::jobs::mark(conn, VACUUM_KEY)?.is_none_or(|last| {
        today.micros().saturating_sub(last.micros()) >= every_days.saturating_mul(DAY_US)
    });
    if !due {
        return Ok(VacuumPass {
            released: 0,
            complete: true,
        });
    }
    let budget = budget.max(1);
    let mut released = 0u64;
    #[cfg(test)]
    let mut steps = 0u64;
    loop {
        let free = free_pages(conn)?;
        if free == 0 {
            break;
        }
        if released >= budget {
            return Ok(VacuumPass {
                released,
                complete: false,
            });
        }
        let pages = u64::from(step.max(1)).min(budget - released);
        #[cfg(test)]
        let fail = FAIL_VACUUM_STEP.with(std::cell::Cell::get) == Some(steps);
        #[cfg(test)]
        {
            steps += 1;
            if fail {
                conn.pragma_update(None, "query_only", true)?;
            }
        }
        let result = (|| -> rusqlite::Result<()> {
            let mut st = conn.prepare(&format!("PRAGMA incremental_vacuum({pages})"))?;
            let mut rows = st.query([])?;
            while rows.next()?.is_some() {}
            Ok(())
        })();
        #[cfg(test)]
        if fail {
            conn.pragma_update(None, "query_only", false)?;
        }
        result?;
        let left = free_pages(conn)?;
        released += free.saturating_sub(left);
        failpoint::hit(failpoint::VACUUM_MID);
        if left >= free {
            break; // No progress (cannot happen with auto_vacuum=INCREMENTAL); never loop.
        }
    }
    crate::jobs::set_mark(conn, VACUUM_KEY, today)?;
    Ok(VacuumPass {
        released,
        complete: true,
    })
}

#[cfg(test)]
#[path = "compact_tests.rs"]
mod tests;
