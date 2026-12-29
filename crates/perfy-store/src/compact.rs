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
//! blob is longer than its kind's cap (refused unread, item 518), is left as it is and reported. Days older than the
//! raw
//! retention window are skipped (retention deletes them). Mark `compact`: every day before it is done.
//!
//! The incremental vacuum (`PRAGMA incremental_vacuum`, possible because the database uses
//! `auto_vacuum=INCREMENTAL`) returns free pages to the file system in steps of a few hundred pages, each
//! its own transaction, at most once per `every_days` days (every night by default; mark `vacuum`: the UTC
//! day of the last complete vacuum).

use crate::capped::{CappedBlob, Held};
use crate::chunk::{ChunkSample, chunk_data, decode_chunk};
use crate::failpoint;
use crate::quarantine::{CorruptRow, Origin};
use crate::rollup::{DAY_US, day_start};
use crate::seal::{BLOCK_DAY_US, block_span_us, encode_block_from, insert_block};
use crate::ticks::{decode_ticks, ticks_data};
use crate::validity::MAX_CHUNK_SAMPLES;
use perfy_model::frame::{GroupId, SampleFlags};
use perfy_model::identity::SeriesId;
use perfy_model::time::Timestamp;
use rusqlite::{Connection, TransactionBehavior};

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
}

const INVALID: ChunkSample = ChunkSample {
    value: None,
    flags: SampleFlags::NONE,
};

/// A stored chunk: row id, series, block start and blob, or why the blob was refused unread (item 518: longer than
/// `chunk::MAX_BLOB`, or no blob).
type ChunkRow = (i64, SeriesId, i64, CappedBlob);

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
    /// Nothing to do (no rows, already one day block, or a row failed to decode).
    Nothing,
    /// The day block would not be smaller; the 4 h blocks stay.
    Kept,
    /// Compacted: blob bytes before and after.
    Compacted(u64, u64),
}

/// Compacts one group-day if needed.
fn compact_group_day(
    conn: &Connection,
    group: GroupId,
    day: Timestamp,
    corrupt: &mut Vec<CorruptRow>,
) -> rusqlite::Result<Outcome> {
    let (from, to) = (day.micros(), day.micros() + DAY_US);
    let (rows, first): (i64, Option<i64>) = conn.query_row(
        "SELECT count(*), min(block_start) FROM raw_ticks WHERE sample_group = ?1 AND block_start >= ?2 \
         AND block_start < ?3",
        (i64::from(group.0), from, to),
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    // Compacted already: one block that starts at midnight (its rows are not read).
    if rows == 0 || (rows == 1 && first == Some(from)) {
        return Ok(Outcome::Nothing);
    }
    let mut bytes_before = 0u64;
    let mut ticks: Vec<Timestamp> = Vec::new();
    let mut bounds = Vec::new();
    let mut blocks = 0u64;
    {
        // Item 518 (BC-3327): each blob through its size cap, so a longer one is refused unread. BOUND (item 543,
        // BC-3496): each ticks row is decoded as it is read, so the read holds one at a time (at most
        // `ticks::MAX_BLOB`), where it held the day's rows before decoding them (about 51 MB for six 4 h blocks at
        // the cap).
        let mut st = conn.prepare(concat!(
            "SELECT block_start, id, ",
            ticks_data!("data"),
            " FROM raw_ticks WHERE sample_group = ?1 AND block_start >= ?2 \
             AND block_start < ?3 ORDER BY block_start"
        ))?;
        let mut read = st.query((i64::from(group.0), from, to))?;
        while let Some(r) = read.next()? {
            blocks += 1;
            let (start, ticks_id): (i64, i64) = (r.get(0)?, r.get(1)?);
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
    let mut st = conn.prepare(concat!(
        "SELECT c.id, c.series, c.block_start, ",
        chunk_data!("c.data"),
        " FROM raw_chunk c JOIN series s ON s.id = c.series \
         WHERE s.sample_group = ?1 AND c.block_start >= ?2 AND c.block_start < ?3 \
         ORDER BY c.series, c.block_start"
    ))?;
    let mut rows = st.query((i64::from(group.0), from, to))?;
    #[cfg(test)]
    let (interrupt, mut reads) = (conn.get_interrupt_handle(), 0u64);
    let mut next_row = move || -> rusqlite::Result<Option<ChunkRow>> {
        #[cfg(test)]
        {
            if INTERRUPT_CHUNK_READ.with(std::cell::Cell::get) == Some(reads) {
                interrupt.interrupt();
            }
            reads += 1;
        }
        match rows.next()? {
            Some(r) => Ok(Some((
                r.get(0)?,
                SeriesId(r.get(1)?),
                r.get(2)?,
                crate::chunk::stored(r.get_ref(3)?).map(<[u8]>::to_vec),
            ))),
            None => Ok(None),
        }
    };
    let mut ahead = next_row()?;
    let mut chunk_rows = 0u64;
    let mut failed: Option<rusqlite::Error> = None;
    let mut found_corrupt = false;
    let columns = std::iter::from_fn(|| {
        let series = ahead.as_ref()?.1;
        let mut column = vec![INVALID; ticks.len()];
        while let Some((id, _, start, blob)) = ahead.take_if(|(_, s, _, _)| *s == series) {
            bytes_before += blob.as_ref().map_or(0, |b| b.len() as u64);
            chunk_rows += 1;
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
    drop(st);
    if let Some(e) = failed {
        return Err(e);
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
    let rows_before = blocks + chunk_rows;
    let rows_after = 1 + block.chunks.len() as u64;
    if bytes_after + rows_after * ROW_OVERHEAD_BYTES
        >= bytes_before + rows_before * ROW_OVERHEAD_BYTES
    {
        return Ok(Outcome::Kept);
    }
    let tx = rusqlite::Transaction::new_unchecked(conn, TransactionBehavior::Immediate)?;
    tx.execute(
        "DELETE FROM raw_chunk WHERE series IN (SELECT id FROM series WHERE sample_group = ?1) \
         AND block_start >= ?2 AND block_start < ?3",
        (i64::from(group.0), from, to),
    )?;
    tx.execute(
        "DELETE FROM raw_ticks WHERE sample_group = ?1 AND block_start >= ?2 AND block_start < ?3",
        (i64::from(group.0), from, to),
    )?;
    insert_block(&tx, &block)?;
    failpoint::hit(failpoint::COMPACT_MID);
    tx.commit()?;
    Ok(Outcome::Compacted(bytes_before, bytes_after))
}

/// The tables whose unique indexes a compaction reads and changes.
pub(crate) const RAW_TABLES: [&str; 2] = ["raw_ticks", "raw_chunk"];

/// The note of a day on which nothing is compacted ([`crate::damaged_key::LeftRows`]).
pub(crate) const NOT_COMPACTED: &str = "no day is compacted until the daily check finds the keys of the raw samples in \
     order: the raw samples stay in their 4 h blocks, which take more space";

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
///
/// Item 635 (BC-3931): the daily job runs it only while the daily check finds no damaged key in [`RAW_TABLES`]
/// ([`crate::key_repair::KeyCheck::compacts`]). An entry out of order misleads the searches near it, so that they pass
/// over intact rows, and which ones depends on where the index pages stand: a day block would lack the chunks a search
/// missed, and the deletes and inserts of any day would move the pages and hide rows that the reads find. A record that
/// holds the key of another row makes the delete of its own row remove that other row's entry, without an error.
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
        None => match crate::jobs::next_raw_day(conn, None)? {
            Some(first) => first,
            None => return Ok(true),
        },
    };
    let mut day = start.max(day_start(oldest));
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
        for group in &groups {
            match compact_group_day(conn, *group, day, &mut report.corrupt)? {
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
/// by the next call. Never while the store holds a damaged quarantine table that the step to schema v3 set aside
/// ([`crate::quarantine_step`], BC-3976): the vacuum moves pages of it, and SQLite then writes the pointer-map entry of
/// each page that a damaged pointer names, one of another table included. The free pages are used again all the same.
pub fn vacuum_if_due(
    conn: &Connection,
    today: Timestamp,
    every_days: i64,
    step: u32,
    budget: u64,
) -> rusqlite::Result<VacuumPass> {
    if crate::quarantine_step::is_present(conn)? {
        return Ok(VacuumPass {
            released: 0,
            complete: true,
        });
    }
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
