//! Quarantine: a stored row whose blob fails to decode (or whose content contradicts the catalogue) is moved
//! to the `quarantine` table with the reason, and a `Quarantine` event is recorded, in one transaction. The
//! data is kept for inspection, except a blob longer than its origin's cap, which is not read, and a value that is no
//! blob (item 518); startup and queries continue without it.

use crate::event::{self, Event};
use perfy_model::frame::GroupId;
use perfy_model::identity::SeriesId;
use perfy_model::time::Timestamp;
use rusqlite::{Connection, OptionalExtension};

/// The table a quarantined row came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Origin {
    Stage,
    RawTicks,
    RawChunk,
    Rollup,
    ProcBlock,
}

impl Origin {
    pub fn table(self) -> &'static str {
        match self {
            Origin::Stage => "stage",
            Origin::RawTicks => "raw_ticks",
            Origin::RawChunk => "raw_chunk",
            Origin::Rollup => "rollup",
            Origin::ProcBlock => "proc_block",
        }
    }

    /// The size cap of the origin's blobs (item 518, BC-3327): every read refuses a longer blob unread, and so does
    /// the copy into quarantine. `None` for the stage rows and the process blocks, which have none.
    pub fn max_blob(self) -> Option<usize> {
        match self {
            Origin::Stage | Origin::ProcBlock => None,
            Origin::RawTicks => Some(crate::ticks::MAX_BLOB),
            Origin::RawChunk => Some(crate::chunk::MAX_BLOB),
            Origin::Rollup => Some(crate::rollup::MAX_BLOB),
        }
    }
}

/// A row that failed to decode.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CorruptRow {
    pub origin: Origin,
    pub id: i64,
    /// Where the row's data starts on the timeline (stage t0 or block start).
    pub ts: Timestamp,
    pub reason: String,
}

/// Item 609 (BC-3711): the characters of a quarantine row's reason that its readers ([`rows_in`], [`raw_blocks_of`],
/// [`raw_rows_of_groups`], `raw_rows_in`) read, the length the Advice readers keep of a cause
/// (`advice_reads::NotReadSeries::entries`). The reason is an uncapped TEXT that only a damaged or tampered file makes
/// long (the store writes the reason a read's refusal gave, a short text); read whole, a reason of 1 MiB was copied
/// into every span and cause its row gave.
///
/// Item 624: the cut applies before any sorter of SQLite holds the reason. `rows_in`, `raw_rows_of_groups` and
/// `raw_rows_in` sort their result rows, whose reason is already cut; `raw_blocks_of` groups the matching rows without
/// their reason and then reads the cut reason of each returned group's first row by its id. BOUND: a call holds the
/// cut reasons of the rows it returns, plus one whole reason at a time, which SQLite reads whole before `substr`
/// applies (a stored reason of 1 MiB: about 1 MiB more at peak, whatever the number of matching rows; test
/// `quarantine::tests::the_readers_hold_one_whole_reason_at_a_time`).
pub const REASON_CHARS: usize = 240;

/// A row moved to quarantine, as a reader of its origin's data sees it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Quarantined {
    /// Where the row's data starts on the timeline (its block start).
    pub ts: Timestamp,
    /// Why it was moved.
    pub reason: String,
}

/// The rows of `origin` moved to quarantine whose data starts in `[from, to)`, in time order (item 513, BC-3401): a
/// reader tells the span of such a row, whose data is unknown, from a span that never had any. The table keeps no
/// group or series for a process block, nor for a raw row moved before schema v3 (item 529), so the caller attributes
/// a row by its own stored rows. At most one row per stored row that started in the range (a row moves once).
pub fn rows_in(
    conn: &Connection,
    origin: Origin,
    from: Timestamp,
    to: Timestamp,
) -> rusqlite::Result<Vec<Quarantined>> {
    if from >= to {
        return Ok(Vec::new());
    }
    crate::interrupt::check()?;
    let mut st = conn.prepare(&format!(
        "SELECT ts, substr(reason, 1, {REASON_CHARS}) FROM quarantine WHERE origin = ?1 AND ts >= ?2 AND ts < ?3 \
         ORDER BY ts, id"
    ))?;
    let rows = st.query_map((origin.table(), from.micros(), to.micros()), |r| {
        Ok(Quarantined {
            ts: Timestamp::from_micros(r.get(0)?),
            reason: r.get(1)?,
        })
    })?;
    rows.collect()
}

/// The longest origin, in bytes, that [`starts_in`] reads: the longest name of [`Origin::table`] is `proc_block`, 10
/// bytes; a longer text, which only a damaged file holds, is none of them and is not read.
const ORIGIN_READ: usize = 16;

/// Item 646 (BC-3893): whether a row of `origin` moved to quarantine starts in `[from, to)`: the answer [`rows_in`]
/// gives by being empty or not, without reading the rows. A caller that only needs to know whether such a row exists
/// (`perfy-collector` `timeline::ticks_row_moved`) read them all with their reasons cut at [`REASON_CHARS`]
/// characters, sorted in SQLite's sorter and then held in the returned list (estimated at about 1 GB for 10^6 rows,
/// which only a damaged or tampered file holds; the test below shows 10^5 rows failing under a heap limit of 8 MiB). A
/// row whose start is not an integer, which only a damaged file holds, starts at no time and does not count.
///
/// BOUND: `EXISTS` stops at the first matching row and holds no row. The table has no index on `ts`, so a test that
/// finds none visits every row of the table (time in the number of rows, constant memory). The start and the origin
/// are tested through `typeof` and `octet_length`, which SQLite answers from the row's header: a text or blob there,
/// which only a damaged file holds, is not loaded (an origin of more than [`ORIGIN_READ`] bytes, a start that is not
/// an integer), and the reason is never read.
pub fn starts_in(
    conn: &Connection,
    origin: Origin,
    from: Timestamp,
    to: Timestamp,
) -> rusqlite::Result<bool> {
    if from >= to {
        return Ok(false);
    }
    crate::interrupt::check()?;
    conn.query_row(
        &format!(
            "SELECT EXISTS (SELECT 1 FROM quarantine WHERE \
             CASE WHEN typeof(origin) = 'text' AND octet_length(origin) <= {ORIGIN_READ} THEN origin = ?1 ELSE 0 END \
             AND CASE WHEN typeof(ts) = 'integer' THEN ts >= ?2 AND ts < ?3 ELSE 0 END)"
        ),
        (origin.table(), from.micros(), to.micros()),
        |r| r.get(0),
    )
}

/// Whether a sealed row (`raw_ticks` or `raw_chunk`, of any group or series) whose block starts in
/// `[from, to)` was moved to quarantine: rollups written before the move hold seconds that the rows no longer have,
/// so they are not written again from what is left (the relabel, N3R-F18).
pub fn holds_sealed_rows(
    conn: &Connection,
    from: Timestamp,
    to: Timestamp,
) -> rusqlite::Result<bool> {
    conn.query_row(
        "SELECT EXISTS (SELECT 1 FROM quarantine WHERE origin IN ('raw_ticks', 'raw_chunk') \
         AND ts >= ?1 AND ts < ?2)",
        (from.micros(), to.micros()),
        |r| r.get(0),
    )
}

/// The condition on a quarantine row's block (`ts`, `block_end`) that meets the range `[?from, ?to)` of a read of the
/// raw rows moved since schema v3, `?day` being the start of the UTC day of `?from` ([`span_end`]'s rule in SQL: the
/// end, cut at the end of the block's UTC day, lies after `?from`, which needs a start on that day or later).
fn meets_sql(from: &str, to: &str, day: &str) -> String {
    format!("block_end > ts AND ts < {to} AND block_end > {from} AND ts >= {day}")
}

/// The end of the block of a quarantine row moved since schema v3 that starts at `ts` and whose stored end is `end`, as
/// the readers take it (528-robustness-2): a block never crosses midnight (`relabel::block_end`), so a stored end past
/// the end of the block's UTC day, which only a damaged file holds, is cut there; one at or before the start (no
/// span) is skipped by [`meets_sql`]. Without the cut, one damaged integer far in the future made the row's seconds
/// unknown at every later time: the relabel would have kept every later label, and Explain would have read every later
/// second without the series.
fn span_end(ts: i64, end: i64) -> i64 {
    let day_end = crate::rollup::day_start(Timestamp::from_micros(ts))
        .micros()
        .saturating_add(crate::rollup::DAY_US);
    end.min(day_end)
}

/// The start of the UTC day of `from`, the `?day` of [`meets_sql`].
fn day_of(from: Timestamp) -> i64 {
    crate::rollup::day_start(from).micros()
}

/// A raw row (`raw_chunk` or `raw_ticks`) moved to quarantine since schema v3 (item 529), as a reader of one series
/// sees it: the span of its block, whose samples of the series are unknown.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QuarantinedBlock {
    /// Where the row's data starts on the timeline (its block start).
    pub ts: Timestamp,
    /// The end of its block at the move (exclusive): a later compaction merges the blocks around it into one. Never
    /// past the end of the block's UTC day ([`span_end`]).
    pub end: Timestamp,
    /// Why it was moved.
    pub reason: String,
    /// Item 581 (BC-3571): the row was a chunk of the series (`raw_chunk`), whose ticks the group's ticks row still
    /// gives, rather than the group's ticks row (`raw_ticks`), which leaves the block without ticks.
    pub chunk: bool,
}

/// The raw rows moved to quarantine since schema v3 (item 529) whose block meets `[from, to)` and held samples of
/// `series`, of the sample group `group`: the series' chunks and the group's ticks rows, in time order. Their samples
/// are unknown, where a reader of the series would read the chunk's ticks as samples without a value and the ticks
/// row's seconds as seconds without a tick. A row moved before v3 keeps no group or series and is not listed: its block
/// still reads as samples without a value, and no reader of a raw series names it.
///
/// Item 609 (BC-3570, BC-3712): one entry per distinct block, at most `max` of them ([`QuarantinedBlocks::more`] tells
/// that more meet the range). The table has no unique key, so a damaged or tampered file can hold one block many
/// times, and each copy made the readers compute the block's spans again (100,000 copies of one row, about 5 MB, cost
/// a TimelineNotRead request about a minute of CPU). Rows of the same block start, stored end and origin are listed
/// once, with the reason of the first moved (`GROUP BY` with `min(id)`), and so are those whose ends, cut by
/// [`span_end`], are the same. BOUND: `max` blocks, whatever the table holds; the read stops at `max` + 1 rows of the
/// `GROUP BY`, each counted, so `more` tells of more such rows, not of more distinct blocks once cut.
pub fn raw_blocks_of(
    conn: &Connection,
    group: GroupId,
    series: SeriesId,
    from: Timestamp,
    to: Timestamp,
    max: usize,
) -> rusqlite::Result<QuarantinedBlocks> {
    if from >= to {
        return Ok(QuarantinedBlocks::default());
    }
    crate::interrupt::check()?;
    // Item 624 (BC-3711): the groups are formed from the key columns and `min(id)` alone, and each returned group's
    // first row is then read by its id for its block and its cut reason. A `reason` among the grouped columns (a bare
    // column of the GROUP BY) went into SQLite's sorter whole for every matching row, before the LIMIT and the
    // `substr` applied: 100 rows of 1 MiB held about 103 MiB at peak for 2 or 3 rows returned.
    let mut st = conn.prepare(&format!(
        "SELECT q.ts, q.block_end, substr(q.reason, 1, {REASON_CHARS}), q.origin FROM \
         (SELECT min(id) AS first FROM quarantine \
          WHERE ((origin = 'raw_chunk' AND series = ?1) OR (origin = 'raw_ticks' AND sample_group = ?2)) \
          AND {} GROUP BY ts, block_end, origin ORDER BY ts, min(id) LIMIT ?6) AS g \
         JOIN quarantine q ON q.id = g.first ORDER BY q.ts, q.id",
        meets_sql("?3", "?4", "?5")
    ))?;
    // One row past `max` tells that more meet the range.
    let limit = i64::try_from(max).unwrap_or(i64::MAX).saturating_add(1);
    let rows = st.query_map(
        (
            i64::from(series.0),
            i64::from(group.0),
            from.micros(),
            to.micros(),
            day_of(from),
            limit,
        ),
        |r| block_row(r, 0),
    )?;
    let mut out = QuarantinedBlocks::default();
    let mut seen: std::collections::HashSet<(i64, i64, bool)> = std::collections::HashSet::new();
    for (n, row) in rows.enumerate() {
        let block = row?;
        if n >= max {
            out.more = true;
            break;
        }
        if seen.insert((block.ts.micros(), block.end.micros(), block.chunk)) {
            out.blocks.push(block);
        }
    }
    Ok(out)
}

/// The blocks of one series moved to quarantine whose block meets a range ([`raw_blocks_of`]).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct QuarantinedBlocks {
    /// At most the `max` the read was given, each block once, in time order.
    pub blocks: Vec<QuarantinedBlock>,
    /// More than `max` quarantine rows of the series, distinct by block start, stored end and origin, meet the range:
    /// those after `blocks` were not read. The bound counts these rows, not the blocks once cut ([`span_end`]): two rows
    /// of one start whose damaged ends are both cut at the end of the day count twice against `max` and give one
    /// block, so `more` can be set with `max` distinct blocks or fewer (review 609-tests-1). Only a damaged file holds
    /// such rows; a reader takes the range as unknown either way.
    pub more: bool,
}

/// The block of a quarantine row read as `ts, block_end, reason, origin` from column `first` on, its end cut by
/// [`span_end`].
fn block_row(r: &rusqlite::Row<'_>, first: usize) -> rusqlite::Result<QuarantinedBlock> {
    let ts: i64 = r.get(first)?;
    Ok(QuarantinedBlock {
        ts: Timestamp::from_micros(ts),
        end: Timestamp::from_micros(span_end(ts, r.get(first + 1)?)),
        reason: r.get(first + 2)?,
        chunk: r.get::<_, String>(first + 3)? == Origin::RawChunk.table(),
    })
}

/// The group and series of a quarantine row read as `sample_group, series` (item 528): `None` when either is out of
/// range, which only a damaged file holds.
fn place_of(group: i64, series: Option<i64>) -> Option<(GroupId, Option<SeriesId>)> {
    let group = GroupId(u16::try_from(group).ok()?);
    match series.map(u32::try_from) {
        None => Some((group, None)),
        Some(Ok(s)) => Some((group, Some(SeriesId(s)))),
        Some(Err(_)) => None,
    }
}

/// A raw row moved to quarantine since schema v3 (item 529), with where its data lay: its sample group, its series (a
/// chunk; `None` for a ticks row, which held the ticks of every series of the group) and its block.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QuarantinedRaw {
    pub group: GroupId,
    pub series: Option<SeriesId>,
    pub block: QuarantinedBlock,
}

/// The raw rows of some sample groups moved to quarantine whose block meets a range ([`raw_rows_of_groups`]).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct QuarantinedRawRead {
    /// At most the `max` the read was given, in time order.
    pub rows: Vec<QuarantinedRaw>,
    /// More rows than `max` meet the range: those after `rows` were not read.
    pub more: bool,
}

/// The raw rows of the sample groups `groups` moved to quarantine since schema v3 (item 529) whose block meets
/// `[from, to)`: their chunks and their ticks rows, in time order, at most `max` of them (item 528, the recompute's
/// read of a slice of seconds; [`QuarantinedRawRead::more`] tells that more meet the range). A row moved before v3,
/// or whose group or series is out of range, is not listed; such a row still counts against `max` (528-robustness-1:
/// skipped uncounted, it let a read that met more than `max` rows end as a whole one). BOUND: `max` rows, whatever the
/// table holds (one row per stored row moved, unless the file is damaged).
pub fn raw_rows_of_groups(
    conn: &Connection,
    groups: &[GroupId],
    from: Timestamp,
    to: Timestamp,
    max: usize,
) -> rusqlite::Result<QuarantinedRawRead> {
    if from >= to || groups.is_empty() {
        return Ok(QuarantinedRawRead::default());
    }
    crate::interrupt::check()?;
    // Group ids are `u16`: written into the statement, they need no placeholder per group.
    let list = groups
        .iter()
        .map(|g| g.0.to_string())
        .collect::<Vec<_>>()
        .join(", ");
    let mut st = conn.prepare(&format!(
        "SELECT sample_group, series, ts, block_end, substr(reason, 1, {REASON_CHARS}), origin FROM quarantine \
         WHERE origin IN ('raw_chunk', 'raw_ticks') AND sample_group IN ({list}) AND {} \
         ORDER BY ts, id LIMIT ?4",
        meets_sql("?1", "?2", "?3")
    ))?;
    // One row past `max` tells that more meet the range.
    let limit = i64::try_from(max).unwrap_or(i64::MAX).saturating_add(1);
    let rows = st.query_map((from.micros(), to.micros(), day_of(from), limit), |r| {
        Ok((
            r.get::<_, i64>(0)?,
            r.get::<_, Option<i64>>(1)?,
            block_row(r, 2)?,
        ))
    })?;
    let mut out = QuarantinedRawRead::default();
    let mut seen = 0usize;
    for row in rows {
        let (group, series, block) = row?;
        seen = seen.saturating_add(1);
        if seen > max {
            out.more = true;
            break;
        }
        if let Some((group, series)) = place_of(group, series) {
            out.rows.push(QuarantinedRaw {
                group,
                series,
                block,
            });
        }
    }
    Ok(out)
}

/// The raw rows moved to quarantine since schema v3 whose block meets `[from, to)`, of every group and series, in time
/// order (one query for the readers of many series, the label rollups). A row moved before v3, or whose group or series
/// is out of range, is not listed. BOUND: one row per stored row moved.
pub(crate) fn raw_rows_in(
    conn: &Connection,
    from: Timestamp,
    to: Timestamp,
) -> rusqlite::Result<Vec<QuarantinedRaw>> {
    if from >= to {
        return Ok(Vec::new());
    }
    crate::interrupt::check()?;
    let mut st = conn.prepare(&format!(
        "SELECT sample_group, series, ts, block_end, substr(reason, 1, {REASON_CHARS}), origin FROM quarantine \
         WHERE origin IN ('raw_chunk', 'raw_ticks') AND sample_group IS NOT NULL AND {} ORDER BY ts, id",
        meets_sql("?1", "?2", "?3")
    ))?;
    let rows = st.query_map((from.micros(), to.micros(), day_of(from)), |r| {
        Ok((
            r.get::<_, i64>(0)?,
            r.get::<_, Option<i64>>(1)?,
            block_row(r, 2)?,
        ))
    })?;
    let mut out = Vec::new();
    for row in rows {
        let (group, series, block) = row?;
        if let Some((group, series)) = place_of(group, series) {
            out.push(QuarantinedRaw {
                group,
                series,
                block,
            });
        }
    }
    Ok(out)
}

/// Where the data of a raw row of `origin` (`raw_chunk` or `raw_ticks`) lies, for its quarantine row (item 529): its
/// sample group, its series (a chunk only) and the end of its block (`relabel::block_end`, read while the row is still
/// stored). Nothing for the other origins, for a row no longer stored, or for a group out of range.
pub(crate) fn raw_place(
    conn: &Connection,
    origin: Origin,
    id: i64,
) -> rusqlite::Result<(Option<i64>, Option<i64>, Option<i64>)> {
    let sql = match origin {
        Origin::RawChunk => {
            "SELECT s.sample_group, c.series, c.block_start FROM raw_chunk c \
             LEFT JOIN series s ON s.id = c.series WHERE c.id = ?1"
        }
        Origin::RawTicks => "SELECT sample_group, NULL, block_start FROM raw_ticks WHERE id = ?1",
        Origin::Stage | Origin::Rollup | Origin::ProcBlock => return Ok((None, None, None)),
    };
    let place: Option<(Option<i64>, Option<i64>, i64)> = conn
        .query_row(sql, [id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
        .optional()?;
    let Some((group, series, start)) = place else {
        return Ok((None, None, None));
    };
    let end = match group.and_then(|g| u16::try_from(g).ok()) {
        Some(g) => Some(
            crate::relabel::block_end(conn, GroupId(g), Timestamp::from_micros(start))?.micros(),
        ),
        None => None,
    };
    Ok((group, series, end))
}

/// Moves `row` to the quarantine table and records the event; returns the quarantine id, or `None` if the
/// row no longer exists (already moved). Only a blob is copied, and only up to its origin's cap
/// ([`Origin::max_blob`]): a longer blob would be read whole by the copy, which every read of it refuses (item 518,
/// BC-3327, BC-3425), and a value that is no blob (NULL, or another type in a damaged file) cannot be stored in the
/// quarantine's `data BLOB NOT NULL`, so the move of such a row failed (BC-3426). The quarantine row keeps an empty
/// blob in their place, and its reason, which the read's refusal gave, names the cap or the value that is no blob.
/// A raw row's quarantine row keeps its group, series and block end (item 529, [`raw_blocks_of`]).
pub fn move_row(conn: &Connection, row: &CorruptRow) -> rusqlite::Result<Option<i64>> {
    let tx = rusqlite::Transaction::new_unchecked(conn, rusqlite::TransactionBehavior::Immediate)?;
    let table = row.origin.table();
    let (group, series, end) = raw_place(&tx, row.origin, row.id)?;
    // `typeof` and `octet_length` read the type and the length from the record header, without the value
    // (`capped::capped_blob!`).
    let data = match row.origin.max_blob() {
        Some(max) => {
            format!(
                "CASE WHEN typeof(data) = 'blob' AND octet_length(data) <= {max} THEN data ELSE x'' END"
            )
        }
        None => "CASE WHEN typeof(data) = 'blob' THEN data ELSE x'' END".to_owned(),
    };
    let copied = tx.execute(
        &format!(
            "INSERT INTO quarantine (ts, origin, origin_id, reason, data, sample_group, series, block_end) \
             SELECT ?1, ?2, id, ?3, {data}, ?5, ?6, ?7 FROM {table} WHERE id = ?4"
        ),
        (
            row.ts.micros(),
            table,
            &row.reason,
            row.id,
            group,
            series,
            end,
        ),
    )?;
    if copied == 0 {
        return Ok(None);
    }
    let quarantine_id = tx.last_insert_rowid();
    tx.execute(&format!("DELETE FROM {table} WHERE id = ?1"), [row.id])?;
    if row.origin == Origin::Stage {
        // A stage row removed outside the seal: readers' shared open blocks are rebuilt (R8-F02).
        crate::writer::bump_epoch(&tx)?;
    }
    event::insert(
        &tx,
        &Event::Quarantine {
            ts: row.ts,
            quarantine_id,
        },
    )?;
    tx.commit()?;
    Ok(Some(quarantine_id))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::{
        BASE, DAY, HOUR, SECOND, TestRow, fixture, frame, loosened, no_flush, proc_section, ts,
    };
    use crate::writer::StagePolicy;
    use perfy_model::frame::{GroupId, SampleFlags};
    use perfy_testkit::TestDir;

    /// Item 518 (BC-3426): chunk rows whose value is no blob, which only a damaged file holds (a text after one
    /// flipped bit of its serial type, NULL, an integer, a real), are reported by the reader and all moved to
    /// quarantine, each with an empty blob; the reader then reads their blocks with the series' samples invalid and
    /// reports nothing. The quarantine's `data BLOB NOT NULL` refused such a value as it was: the first move failed,
    /// and the rows after it stayed.
    #[test]
    fn values_that_are_no_blob_are_moved_to_quarantine_with_an_empty_blob() {
        use crate::chunk::ChunkSample;
        use crate::open_block::Columns;
        use crate::seal::{encode_block, insert_block};
        const G1: GroupId = GroupId(1);
        let dir = TestDir::new("quarantine-no-blob");
        let (w, series) = fixture(dir.path(), StagePolicy::default());
        no_flush(&w);
        let s = series[&G1][0];
        // Five sealed 4 h blocks, one tick a minute.
        for block in 0..5 {
            let start = BASE + block * 4 * HOUR;
            let ticks: Vec<_> = (0..240).map(|i| ts(start + i * 60 * SECOND)).collect();
            let columns: Columns = series[&G1]
                .iter()
                .map(|id| {
                    let sample = ChunkSample {
                        value: Some(1),
                        flags: SampleFlags::NONE,
                    };
                    (*id, vec![sample; ticks.len()])
                })
                .collect();
            let block = encode_block(G1, ts(start), &ticks, &columns).expect("block");
            insert_block(w.connection(), &block).expect("insert");
        }
        drop(w);
        let path = dir.join("perfy.db");
        let damaged = loosened(
            &path,
            "raw_chunk",
            ("data BLOB NOT NULL", "data BLOB"),
            &format!(
                "UPDATE raw_chunk SET data = CASE block_start WHEN {} THEN 'text in place of a blob' \
                 WHEN {} THEN NULL WHEN {} THEN 7 ELSE 2.5 END WHERE series = {} AND block_start < {}",
                BASE,
                BASE + 4 * HOUR,
                BASE + 8 * HOUR,
                s.0,
                BASE + 16 * HOUR
            ),
        );
        let mut w = crate::writer::Writer::resume(
            crate::db::open(&path, crate::db::Access::ReadWrite).expect("open"),
            StagePolicy::default(),
        )
        .expect("writer");
        crate::testutil::no_flush(&w);
        // The points read, those with a value, and the rows reported.
        let read = |w: &crate::writer::Writer| {
            let read =
                crate::reader::read_series(w.connection(), None, s, ts(BASE), ts(BASE + DAY))
                    .expect("read");
            let valued = read.points.iter().filter(|p| p.value.is_some()).count();
            (read.points.len(), valued, read.corrupt)
        };
        let before = read(&w);
        let moved = w.quarantine(&before.2).map_err(|e| e.to_string());
        let quarantined: Vec<(String, String, String, i64)> = w
            .connection()
            .prepare(
                "SELECT origin, reason, typeof(data), length(data) FROM quarantine ORDER BY id",
            )
            .expect("prepare")
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))
            .expect("query")
            .collect::<Result<_, _>>()
            .expect("rows");
        let after = read(&w);
        let no_blob = (
            "raw_chunk".to_owned(),
            "invalid data: chunk row value that is no blob".to_owned(),
            "blob".to_owned(),
            0,
        );
        // Before the move the four blocks read as gaps; after it, as blocks whose samples of the series are invalid.
        assert_eq!(
            (
                damaged,
                (before.0, before.1, before.2.len()),
                moved,
                quarantined,
                (after.0, after.1, after.2.len())
            ),
            (
                4,
                (240, 240, 4),
                Ok(4),
                vec![no_blob.clone(), no_blob.clone(), no_blob.clone(), no_blob],
                (1200, 240, 0)
            )
        );
    }

    /// Item 513 (BC-3401): `rows_in` lists the process block the writer moved to quarantine by its block start and
    /// reason, only within its range and only for its origin.
    #[test]
    fn a_quarantined_process_block_is_listed_by_its_start_and_reason() {
        const G1: GroupId = GroupId(1);
        let dir = TestDir::new("quarantine-rows-in");
        let (mut w, series) = fixture(dir.path(), StagePolicy::default());
        no_flush(&w);
        let s = series[&G1][0];
        let rows: Vec<TestRow> = vec![(100, 1, 4, "cargo.exe", 156_250, 1 << 20, 0)];
        // One tick in each of three 4 h blocks and one in the fourth, which seals the third.
        for block in 0..4 {
            let tick = BASE + block * 4 * HOUR;
            let f = frame(G1, tick, &[(s, Some(1.0), SampleFlags::NONE)]);
            w.accept_with_processes(&f, Some(&proc_section(G1, tick, &rows)))
                .expect("accept");
        }
        let middle = BASE + 4 * HOUR;
        w.connection()
            .execute(
                "UPDATE proc_block SET tick_count = tick_count + 1 WHERE block_start = ?1",
                [middle],
            )
            .expect("corrupt");
        let read = crate::proc_query::read_procs(w.connection(), None, ts(BASE), ts(BASE + DAY))
            .expect("read");
        assert_eq!(w.quarantine(&read.corrupt).expect("quarantine"), 1);
        let listed = |origin: Origin, from: i64, to: i64| {
            rows_in(w.connection(), origin, ts(from), ts(to)).expect("rows")
        };
        assert_eq!(
            (
                listed(Origin::ProcBlock, BASE, BASE + DAY),
                listed(Origin::ProcBlock, BASE, middle),
                listed(Origin::ProcBlock, middle + SECOND, BASE + DAY),
                listed(Origin::RawChunk, BASE, BASE + DAY),
            ),
            (
                vec![Quarantined {
                    ts: ts(middle),
                    reason: "1 ticks and 1 rows for a row of 2 ticks and 1 rows".to_owned(),
                }],
                Vec::new(),
                Vec::new(),
                Vec::new(),
            )
        );
    }

    /// Item 528 (BC-977): `raw_rows_of_groups` lists the raw rows of the groups asked for whose block meets the range,
    /// chunks with their series and ticks rows without, in time order, and at most `max` of them, saying that more meet
    /// the range. A row of another group, one moved before schema v3 (no group, series or block end) and one whose
    /// block ends at the range's start are not listed. 528-robustness-1: a row whose series is out of range, which only
    /// a damaged file holds, is not listed but counts against the bound; skipped uncounted, the read of at most 2 rows
    /// met it among the 3 it asked for and ended without saying that more meet the range.
    #[test]
    fn the_raw_rows_of_some_groups_are_read_up_to_their_bound() {
        const G1: GroupId = GroupId(1);
        let dir = TestDir::new("quarantine-raw-rows-of-groups");
        let (w, _) = fixture(dir.path(), StagePolicy::default());
        no_flush(&w);
        // (block start, group, series, block end), in hours from BASE: `None` for a row moved before v3.
        type Row = (i64, Option<i64>, Option<i64>, Option<i64>);
        let rows: [Row; 8] = [
            (0, Some(1), Some(1 << 40), Some(8)),
            (0, Some(1), Some(7), Some(4)),
            (4, Some(1), Some(7), Some(8)),
            (4, Some(1), None, Some(8)),
            (4, Some(3), Some(9), Some(8)),
            (4, None, None, None),
            (8, Some(1), Some(8), Some(12)),
            (12, Some(1), Some(7), Some(16)),
        ];
        for (k, (start, group, series, end)) in rows.into_iter().enumerate() {
            let origin = if series.is_some() || group.is_none() {
                "raw_chunk"
            } else {
                "raw_ticks"
            };
            w.connection()
                .execute(
                    "INSERT INTO quarantine (ts, origin, origin_id, reason, data, sample_group, series, block_end) \
                     VALUES (?1, ?2, ?3, ?4, x'', ?5, ?6, ?7)",
                    (
                        BASE + start * HOUR,
                        origin,
                        i64::try_from(k).expect("id"),
                        format!("row {k}"),
                        group,
                        series,
                        end.map(|e| BASE + e * HOUR),
                    ),
                )
                .expect("insert");
        }
        let read = |max: usize| {
            let read = raw_rows_of_groups(
                w.connection(),
                &[G1],
                ts(BASE + 4 * HOUR),
                ts(BASE + 12 * HOUR),
                max,
            )
            .expect("read");
            let rows: Vec<(i64, Option<u32>, i64, String)> = read
                .rows
                .iter()
                .map(|q| {
                    (
                        (q.block.ts.micros() - BASE) / HOUR,
                        q.series.map(|s| s.0),
                        (q.block.end.micros() - BASE) / HOUR,
                        q.block.reason.clone(),
                    )
                })
                .collect();
            (rows, read.more)
        };
        let all = vec![
            (4, Some(7), 8, "row 2".to_owned()),
            (4, None, 8, "row 3".to_owned()),
            (8, Some(8), 12, "row 6".to_owned()),
        ];
        // The damaged row is the first the read meets.
        assert_eq!(
            (read(4), read(3), read(2), read(0)),
            (
                (all.clone(), false),
                (all.iter().take(2).cloned().collect(), true),
                (all.into_iter().take(1).collect(), true),
                (Vec::new(), true)
            )
        );
    }

    /// 528-robustness-2: a stored block end past the end of its block's UTC day, which only a damaged file holds (here
    /// `i64::MAX`), is cut at that day's end by each reader of the raw rows moved since v3, and a row whose stored end
    /// is not after its start has no span and is not listed. Before, the first row's block met every later range: the
    /// relabel kept every later second's label, and Explain read every later second without its series.
    #[test]
    fn a_damaged_block_end_is_cut_at_the_end_of_its_day() {
        const G1: GroupId = GroupId(1);
        let dir = TestDir::new("quarantine-raw-rows-damaged-end");
        let (w, series) = fixture(dir.path(), StagePolicy::default());
        no_flush(&w);
        let s = series[&G1][0];
        // (block start, block end) in µs; the series and the group are those read.
        let rows = [
            (BASE + 4 * HOUR, i64::MAX),
            (BASE + 8 * HOUR, BASE + 8 * HOUR),
            (BASE + 12 * HOUR, BASE + 4 * HOUR),
        ];
        for (k, (start, end)) in rows.into_iter().enumerate() {
            w.connection()
                .execute(
                    "INSERT INTO quarantine (ts, origin, origin_id, reason, data, sample_group, series, block_end) \
                     VALUES (?1, 'raw_chunk', ?2, 'damaged', x'', 1, ?3, ?4)",
                    (start, i64::try_from(k).expect("id"), i64::from(s.0), end),
                )
                .expect("insert");
        }
        let c = w.connection();
        let spans = |from: i64, to: i64| {
            let of_groups: Vec<(i64, i64)> = raw_rows_of_groups(c, &[G1], ts(from), ts(to), 16)
                .expect("rows of groups")
                .rows
                .iter()
                .map(|q| (q.block.ts.micros(), q.block.end.micros()))
                .collect();
            let of_series: Vec<(i64, i64)> = raw_blocks_of(c, G1, s, ts(from), ts(to), 16)
                .expect("blocks of the series")
                .blocks
                .iter()
                .map(|b| (b.ts.micros(), b.end.micros()))
                .collect();
            let in_range: Vec<(i64, i64)> = raw_rows_in(c, ts(from), ts(to))
                .expect("rows in")
                .iter()
                .map(|q| (q.block.ts.micros(), q.block.end.micros()))
                .collect();
            (of_groups, of_series, in_range)
        };
        let cut = vec![(BASE + 4 * HOUR, BASE + DAY)];
        assert_eq!(
            (spans(BASE, BASE + DAY), spans(BASE + DAY, BASE + 2 * DAY)),
            (
                (cut.clone(), cut.clone(), cut),
                (Vec::new(), Vec::new(), Vec::new())
            )
        );
    }

    /// Item 529: a raw chunk moved to quarantine keeps its group, series and block end, and is listed among the
    /// quarantined blocks of its series only, while its block meets the range read; its end stays that of its 4 h block
    /// once a compaction merged the day's blocks around it (the store's next block then starts the next day). A ticks
    /// row moved to quarantine is listed for every series of its group, never for another group's.
    #[test]
    fn a_quarantined_raw_row_keeps_its_group_series_and_block_end() {
        const G1: GroupId = GroupId(1);
        const G3: GroupId = GroupId(3);
        let dir = TestDir::new("quarantine-raw-place");
        let (mut w, series) = fixture(dir.path(), StagePolicy::default());
        no_flush(&w);
        let (s, sibling, s3) = (series[&G1][0], series[&G1][1], series[&G3][0]);
        // A tick a minute in the four 4 h blocks of the first 16 h, in both groups, and one the next day, which seals
        // them.
        let ticks = (0..16 * 60)
            .map(|i| BASE + i * 60 * SECOND)
            .chain([BASE + DAY]);
        for t in ticks {
            for (g, ids) in [(G1, &series[&G1]), (G3, &series[&G3])] {
                let samples: Vec<_> = ids
                    .iter()
                    .map(|id| (*id, Some(1.0), SampleFlags::NONE))
                    .collect();
                w.accept(&frame(g, t, &samples)).expect("accept");
            }
        }
        w.stage().expect("stage");
        let row_id = |sql: &str, key: i64, start: i64| -> i64 {
            w.connection()
                .query_row(sql, (key, start), |r| r.get(0))
                .expect("row")
        };
        let chunk = row_id(
            "SELECT id FROM raw_chunk WHERE series = ?1 AND block_start = ?2",
            i64::from(s.0),
            BASE + 4 * HOUR,
        );
        let ticks_row = row_id(
            "SELECT id FROM raw_ticks WHERE sample_group = ?1 AND block_start = ?2",
            i64::from(G3.0),
            BASE + 4 * HOUR,
        );
        let corrupt = |origin, id| CorruptRow {
            origin,
            id,
            ts: ts(BASE + 4 * HOUR),
            reason: "spoiled".to_owned(),
        };
        let moved = w
            .quarantine(&[
                corrupt(Origin::RawChunk, chunk),
                corrupt(Origin::RawTicks, ticks_row),
            ])
            .expect("quarantine");
        // Per quarantine row: its origin, group, series and block end.
        type Place = (String, Option<i64>, Option<i64>, Option<i64>);
        let place: Vec<Place> = w
            .connection()
            .prepare("SELECT origin, sample_group, series, block_end FROM quarantine ORDER BY id")
            .expect("prepare")
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))
            .expect("query")
            .collect::<Result<_, _>>()
            .expect("rows");
        let blocks = |w: &crate::writer::Writer, g: GroupId, id: SeriesId, from: i64, to: i64| {
            raw_blocks_of(w.connection(), g, id, ts(from), ts(to), 16)
                .expect("blocks")
                .blocks
                .iter()
                .map(|b| (b.ts.micros(), b.end.micros()))
                .collect::<Vec<_>>()
        };
        let four_h = vec![(BASE + 4 * HOUR, BASE + 8 * HOUR)];
        let before = (
            blocks(&w, G1, s, BASE, BASE + DAY),
            blocks(&w, G1, sibling, BASE, BASE + DAY),
            blocks(&w, G1, s, BASE + 8 * HOUR, BASE + DAY),
            blocks(&w, G1, s, BASE + 8 * HOUR - SECOND, BASE + 8 * HOUR),
            blocks(&w, G3, s3, BASE, BASE + DAY),
            blocks(&w, G3, series[&G3][2], BASE, BASE + DAY),
        );
        let compacted = crate::compact::compact_days(w.connection(), ts(BASE + DAY), ts(BASE))
            .expect("compaction")
            .group_days;
        let merged_end = crate::relabel::block_end(w.connection(), G1, ts(BASE + 4 * HOUR))
            .expect("block end")
            .micros();
        assert_eq!(
            (
                moved,
                place,
                before,
                (compacted, merged_end),
                blocks(&w, G1, s, BASE, BASE + DAY)
            ),
            (
                2,
                vec![
                    (
                        "raw_chunk".to_owned(),
                        Some(1),
                        Some(i64::from(s.0)),
                        Some(BASE + 8 * HOUR)
                    ),
                    ("raw_ticks".to_owned(), Some(3), None, Some(BASE + 8 * HOUR)),
                ],
                (
                    four_h.clone(),
                    Vec::new(),
                    Vec::new(),
                    four_h.clone(),
                    four_h.clone(),
                    four_h.clone()
                ),
                (1, BASE + DAY),
                four_h
            )
        );
    }

    /// Item 609 (BC-3712, BC-3570, BC-3711): `raw_blocks_of` lists each block of the series once, however many
    /// quarantine rows name it (a table without a unique key), with the reason of the first moved cut at
    /// `REASON_CHARS` characters; two rows whose ends are cut to the same day end are one block; a chunk and the
    /// group's ticks row of one block are two. At most `max` blocks, saying that more meet the range, every row
    /// returned counting against the bound (the rows the cut makes alike included). `rows_in` cuts the reason too.
    #[test]
    fn the_moved_blocks_of_a_series_are_read_once_each_up_to_their_bound() {
        const G1: GroupId = GroupId(1);
        let dir = TestDir::new("quarantine-raw-blocks-bound");
        let (w, series) = fixture(dir.path(), StagePolicy::default());
        no_flush(&w);
        let s = series[&G1][0];
        let long = "x".repeat(1 << 20);
        // (origin, block start, block end, reason, copies), in hours from BASE (`Err(n)`: a damaged end,
        // `i64::MAX - n`, which the reader cuts at the end of the block's day).
        type Row<'a> = (&'a str, i64, Result<i64, i64>, &'a str, usize);
        let rows: [Row<'_>; 6] = [
            ("raw_chunk", 0, Ok(4), &long, 1),
            ("raw_chunk", 0, Ok(4), "a copy", 2),
            ("raw_chunk", 4, Ok(8), "four", 2),
            ("raw_ticks", 4, Ok(8), "ticks", 1),
            ("raw_chunk", 8, Err(0), "late", 1),
            ("raw_chunk", 8, Err(1), "late", 1),
        ];
        let mut id = 0i64;
        for (origin, start, end, reason, copies) in rows {
            for _ in 0..copies {
                id += 1;
                w.connection()
                    .execute(
                        "INSERT INTO quarantine (ts, origin, origin_id, reason, data, sample_group, series, block_end) \
                         VALUES (?1, ?2, ?3, ?4, x'', 1, ?5, ?6)",
                        (
                            BASE + start * HOUR,
                            origin,
                            id,
                            reason,
                            (origin == "raw_chunk").then_some(i64::from(s.0)),
                            end.map_or_else(|less| i64::MAX - less, |e| BASE + e * HOUR),
                        ),
                    )
                    .expect("insert");
            }
        }
        let read = |max: usize| {
            let read =
                raw_blocks_of(w.connection(), G1, s, ts(BASE), ts(BASE + DAY), max).expect("read");
            let blocks: Vec<(i64, i64, bool, usize)> = read
                .blocks
                .iter()
                .map(|b| {
                    (
                        (b.ts.micros() - BASE) / HOUR,
                        (b.end.micros() - BASE) / HOUR,
                        b.chunk,
                        b.reason.chars().count(),
                    )
                })
                .collect();
            (blocks, read.more)
        };
        let process_reason = {
            w.connection()
                .execute(
                    "INSERT INTO quarantine (ts, origin, origin_id, reason, data) VALUES (?1, 'proc_block', 99, ?2, x'')",
                    (BASE, &long),
                )
                .expect("insert");
            rows_in(w.connection(), Origin::ProcBlock, ts(BASE), ts(BASE + DAY))
                .expect("rows")
                .iter()
                .map(|q| q.reason.chars().count())
                .collect::<Vec<_>>()
        };
        let all = vec![
            (0, 4, true, REASON_CHARS),
            (4, 8, true, 4),
            (4, 8, false, 5),
            (8, 24, true, 4),
        ];
        assert_eq!(
            (read(5), read(4), read(3), process_reason),
            (
                (all.clone(), false),
                (all.clone(), true),
                (all.into_iter().take(3).collect(), true),
                vec![REASON_CHARS]
            )
        );
    }

    /// Item 581 (BC-3571): a series' quarantined raw blocks tell its chunk, whose ticks the group's ticks row still
    /// gives, from its group's ticks row, which leaves the block without ticks.
    #[test]
    fn a_quarantined_raw_block_tells_a_chunk_from_a_ticks_row() {
        const G1: GroupId = GroupId(1);
        let dir = TestDir::new("quarantine-raw-kind");
        let (mut w, series) = fixture(dir.path(), StagePolicy::default());
        no_flush(&w);
        let s = series[&G1][0];
        for t in (0..8 * 60)
            .map(|i| BASE + i * 60 * SECOND)
            .chain([BASE + DAY])
        {
            let samples: Vec<_> = series[&G1]
                .iter()
                .map(|id| (*id, Some(1.0), SampleFlags::NONE))
                .collect();
            w.accept(&frame(G1, t, &samples)).expect("accept");
        }
        w.stage().expect("stage");
        let row_id = |sql: &str, key: i64, start: i64| -> i64 {
            w.connection()
                .query_row(sql, (key, start), |r| r.get(0))
                .expect("row")
        };
        let chunk = row_id(
            "SELECT id FROM raw_chunk WHERE series = ?1 AND block_start = ?2",
            i64::from(s.0),
            BASE,
        );
        let ticks_row = row_id(
            "SELECT id FROM raw_ticks WHERE sample_group = ?1 AND block_start = ?2",
            i64::from(G1.0),
            BASE + 4 * HOUR,
        );
        let corrupt = |origin, id, start| CorruptRow {
            origin,
            id,
            ts: ts(start),
            reason: "spoiled".to_owned(),
        };
        w.quarantine(&[
            corrupt(Origin::RawChunk, chunk, BASE),
            corrupt(Origin::RawTicks, ticks_row, BASE + 4 * HOUR),
        ])
        .expect("quarantine");
        let kinds: Vec<(i64, bool)> =
            raw_blocks_of(w.connection(), G1, s, ts(BASE), ts(BASE + DAY), 16)
                .expect("blocks")
                .blocks
                .iter()
                .map(|b| (b.ts.micros(), b.chunk))
                .collect();
        assert_eq!(kinds, vec![(BASE, true), (BASE + 4 * HOUR, false)]);
    }

    /// `raw_blocks_of` as it was before item 624, its query whole (the reason a bare column of the GROUP BY): the
    /// reference of [`the_moved_blocks_are_those_the_former_query_gave`].
    fn blocks_before_624(
        conn: &Connection,
        group: GroupId,
        series: SeriesId,
        from: Timestamp,
        to: Timestamp,
        max: usize,
    ) -> QuarantinedBlocks {
        if from >= to {
            return QuarantinedBlocks::default();
        }
        let mut st = conn
            .prepare(&format!(
                "SELECT ts, block_end, substr(reason, 1, {REASON_CHARS}), origin, min(id) FROM quarantine \
                 WHERE ((origin = 'raw_chunk' AND series = ?1) OR (origin = 'raw_ticks' AND sample_group = ?2)) \
                 AND {} GROUP BY ts, block_end, origin ORDER BY ts, min(id) LIMIT ?6",
                meets_sql("?3", "?4", "?5")
            ))
            .expect("prepare");
        let limit = i64::try_from(max).unwrap_or(i64::MAX).saturating_add(1);
        let rows = st
            .query_map(
                (
                    i64::from(series.0),
                    i64::from(group.0),
                    from.micros(),
                    to.micros(),
                    day_of(from),
                    limit,
                ),
                |r| block_row(r, 0),
            )
            .expect("query");
        let mut out = QuarantinedBlocks::default();
        let mut seen = std::collections::HashSet::new();
        for (n, row) in rows.enumerate() {
            let block = row.expect("row");
            if n >= max {
                out.more = true;
                break;
            }
            if seen.insert((block.ts.micros(), block.end.micros(), block.chunk)) {
                out.blocks.push(block);
            }
        }
        out
    }

    /// Item 624 (BC-3711): over crafted quarantine tables (both raw origins and a process block, rows of the series,
    /// of another series or group and without either, copies of one block with other reasons, ids out of time order,
    /// damaged, inverted and missing ends, blocks across midnight, reasons longer than the cut in two-byte
    /// characters) and ranges and bounds, `raw_blocks_of`, which groups without the reason and reads each first row's
    /// reason by its id, returns the same blocks, reasons and `more` as the former query.
    #[test]
    fn the_moved_blocks_are_those_the_former_query_gave() {
        const G1: GroupId = GroupId(1);
        let dir = TestDir::new("quarantine-raw-blocks-differential");
        let (w, series) = fixture(dir.path(), StagePolicy::default());
        no_flush(&w);
        let s = series[&G1][0];
        let conn = w.connection();
        let long = "\u{e9}".repeat(REASON_CHARS + 60);
        let mut returned = 0usize;
        let mut cut = 0usize;
        perfy_testkit::check("quarantine-raw-blocks-differential", 400, |rng, _| {
            conn.execute_batch("BEGIN; DELETE FROM quarantine")
                .map_err(|e| e.to_string())?;
            let offset = rng.range_i64(0, 10_000);
            let n = rng.range_i64(0, 24);
            for i in 0..n {
                let origin =
                    ["raw_chunk", "raw_chunk", "raw_ticks", "proc_block"][rng.below(4) as usize];
                let start =
                    BASE + rng.range_i64(-6, 30) * HOUR + rng.range_i64(0, 2) * 20 * 60 * SECOND;
                let end = match rng.below(8) {
                    0 => None,
                    1 => Some(i64::MAX - rng.range_i64(0, 1)),
                    _ => Some(start + rng.range_i64(-1, 6) * HOUR),
                };
                let in_series =
                    |rng: &mut perfy_testkit::Rng, own: i64, other: i64| match rng.below(6) {
                        0 => None,
                        1 => Some(other),
                        _ => Some(own),
                    };
                let row_series = in_series(rng, i64::from(s.0), i64::from(s.0) + 1);
                let group = in_series(rng, i64::from(G1.0), i64::from(G1.0) + 1);
                for copy in 0..rng.range_i64(1, 3) {
                    let reason = match rng.below(5) {
                        0 => long.clone(),
                        r => format!("reason {r} {copy}"),
                    };
                    // Distinct ids out of the rows' order (10,007 is prime).
                    let id = (offset + (i * 3 + copy) * 7_919) % 10_007 + 1;
                    conn.execute(
                        "INSERT INTO quarantine (id, ts, origin, origin_id, reason, data, sample_group, series, \
                         block_end) VALUES (?1, ?2, ?3, ?1, ?4, x'', ?5, ?6, ?7)",
                        (id, start, origin, &reason, group, row_series, end),
                    )
                    .map_err(|e| e.to_string())?;
                }
            }
            conn.execute_batch("COMMIT").map_err(|e| e.to_string())?;
            let from = BASE + rng.range_i64(-6, 30) * HOUR;
            let to = from + rng.range_i64(-1, 30) * HOUR;
            let max = rng.range_i64(0, 8) as usize;
            let got =
                raw_blocks_of(conn, G1, s, ts(from), ts(to), max).map_err(|e| e.to_string())?;
            let want = blocks_before_624(conn, G1, s, ts(from), ts(to), max);
            returned += got.blocks.len();
            cut += got
                .blocks
                .iter()
                .filter(|b| b.reason.chars().count() == REASON_CHARS)
                .count();
            (got == want).then_some(()).ok_or_else(|| {
                format!("[{from}, {to}) max {max}: {got:?}, before item 624 {want:?}")
            })
        });
        if perfy_testkit::prop::whole_campaigns() {
            assert!(
                returned > 400 && cut > 40,
                "the campaign returned blocks ({returned}) and cut reasons ({cut})"
            );
        }
    }

    /// Item 624 (BC-3711): with SQLite's heap limited to 8 MiB, each reader of the quarantine table reads blocks
    /// among 16 rows whose reasons are 1 MiB each, and returns them cut. `raw_blocks_of` grouped the matching rows
    /// with their whole reason in SQLite's sorter before the LIMIT and the `substr` applied, so the call needed the sum
    /// of the reasons (about 16 MiB here) and failed out of memory. The others sort result rows whose reason is
    /// already cut. Alone in a process of its own: the heap limit is the whole process's.
    #[test]
    fn the_readers_hold_one_whole_reason_at_a_time() {
        use crate::inventory::tests::fresh;
        const NAME: &str = "quarantine::tests::the_readers_hold_one_whole_reason_at_a_time";
        if !fresh::is_child(NAME) {
            return fresh::run(NAME);
        }
        const G1: GroupId = GroupId(1);
        const ROWS: i64 = 16;
        const LIMIT: i64 = 8 << 20;
        let dir = TestDir::new("quarantine-sorter-memory");
        let (w, series) = fixture(dir.path(), StagePolicy::default());
        no_flush(&w);
        let s = series[&G1][0];
        let conn = w.connection();
        // One chunk of the series per hour, each its own block, in one transaction (each reason is written once).
        conn.execute_batch("BEGIN").expect("begin");
        for i in 0..ROWS {
            conn.execute(
                "INSERT INTO quarantine (ts, origin, origin_id, reason, data, sample_group, series, block_end) \
                 VALUES (?1, 'raw_chunk', ?2, printf('%.*c', ?3, 'x'), x'', 1, ?4, ?5)",
                (
                    BASE + i * HOUR,
                    i,
                    1i64 << 20,
                    i64::from(s.0),
                    BASE + (i + 1) * HOUR,
                ),
            )
            .expect("insert");
        }
        conn.execute_batch("COMMIT").expect("commit");
        let limit = crate::testutil::heap_limit(conn, LIMIT);
        let (from, to) = (ts(BASE), ts(BASE + DAY));
        let lengths = |reasons: Vec<&String>| -> Vec<usize> {
            reasons.into_iter().map(|r| r.chars().count()).collect()
        };
        let blocks = raw_blocks_of(conn, G1, s, from, to, 4)
            .map(|r| {
                (
                    lengths(r.blocks.iter().map(|b| &b.reason).collect()),
                    r.more,
                )
            })
            .map_err(|e| e.to_string());
        let of_groups = raw_rows_of_groups(conn, &[G1], from, to, 4)
            .map(|r| {
                (
                    lengths(r.rows.iter().map(|q| &q.block.reason).collect()),
                    r.more,
                )
            })
            .map_err(|e| e.to_string());
        let all = raw_rows_in(conn, from, to)
            .map(|r| r.len())
            .map_err(|e| e.to_string());
        let listed = rows_in(conn, Origin::RawChunk, from, to)
            .map(|r| r.len())
            .map_err(|e| e.to_string());
        let four = vec![REASON_CHARS; 4];
        assert_eq!(
            (limit, blocks, of_groups, all, listed),
            (
                LIMIT,
                Ok((four.clone(), true)),
                Ok((four, true)),
                Ok(16),
                Ok(16)
            ),
            "the heap limit set; every reader returned its rows with the reasons cut"
        );
    }

    /// Item 646 (BC-3893): `starts_in` tells whether a row of its origin starts in the range, its start included and
    /// its end excluded; rows of other origins do not count, nor do a row whose start is a real and one whose origin
    /// is a longer text, which only a damaged file holds.
    #[test]
    fn the_existence_test_finds_a_row_of_its_origin_that_starts_in_the_range() {
        let dir = TestDir::new("quarantine-starts-in");
        let (w, _) = fixture(dir.path(), StagePolicy::default());
        no_flush(&w);
        drop(w);
        let at = |hours: i64| BASE + hours * HOUR;
        let rows = [
            format!(
                "({}, 'raw_ticks', 1, 'ticks', x'', 1, NULL, {})",
                at(1),
                at(2)
            ),
            format!(
                "({}, 'raw_ticks', 2, 'ticks', x'', 1, NULL, {})",
                at(3),
                at(4)
            ),
            format!("({}, 'raw_chunk', 3, 'chunk', x'', 1, 1, {})", at(5), at(6)),
            format!(
                "({}, 'proc_block', 4, 'proc', x'', NULL, NULL, NULL)",
                at(7)
            ),
            format!(
                "({}.5, 'raw_ticks', 5, 'real start', x'', 1, NULL, {})",
                at(9),
                at(10)
            ),
            format!(
                "({}, 'raw_ticks and more', 6, 'long origin', x'', 1, NULL, {})",
                at(11),
                at(12)
            ),
        ];
        let inserted = loosened(
            &dir.join("perfy.db"),
            "quarantine",
            (
                "origin TEXT NOT NULL CHECK (origin IN ('stage', 'raw_ticks', 'raw_chunk', 'rollup', 'proc_block'))",
                "origin TEXT NOT NULL",
            ),
            &format!(
                "INSERT INTO quarantine (ts, origin, origin_id, reason, data, sample_group, series, block_end) \
                 VALUES {}",
                rows.join(", ")
            ),
        );
        let conn =
            crate::db::open(&dir.join("perfy.db"), crate::db::Access::ReadOnly).expect("open");
        let found = |from: i64, to: i64| {
            starts_in(&conn, Origin::RawTicks, ts(from), ts(to)).expect("exists")
        };
        assert_eq!(
            (
                inserted,
                found(BASE, BASE + DAY),
                found(at(1), at(1) + 1),
                found(BASE, at(1)),
                found(at(4), at(9)),
                found(at(9), at(13)),
                found(at(3), at(1)),
            ),
            (6, true, true, false, false, false, false)
        );
    }

    /// Item 646 (BC-3893): with SQLite's heap limited to 8 MiB, `starts_in` answers over 10^5 moved ticks rows that
    /// start in the range (reasons of 240 characters) and over a row whose start, and one whose origin, is a text of
    /// 9 MiB, which only a damaged file holds; `rows_in`, which the timeline read only to test whether it was empty,
    /// fails out of memory there. Alone in a process of its own: the heap limit is the whole process's.
    #[test]
    fn the_existence_test_holds_no_row() {
        use crate::inventory::tests::fresh;
        const NAME: &str = "quarantine::tests::the_existence_test_holds_no_row";
        if !fresh::is_child(NAME) {
            return fresh::run(NAME);
        }
        const LIMIT: i64 = 8 << 20;
        let dir = TestDir::new("quarantine-starts-in-memory");
        let (w, _) = fixture(dir.path(), StagePolicy::default());
        no_flush(&w);
        w.connection()
            .execute(
                "WITH RECURSIVE n(k) AS (SELECT 0 UNION ALL SELECT k + 1 FROM n WHERE k < 99999) \
                 INSERT INTO quarantine (ts, origin, origin_id, reason, data, sample_group, series, block_end) \
                 SELECT ?1 + k, 'raw_ticks', k, printf('%.*c', 240, 'x'), x'', 1, NULL, ?2 FROM n",
                (BASE, BASE + HOUR),
            )
            .expect("rows");
        drop(w);
        let big = "printf('%.*c', 9437184, 'x')";
        let damaged = loosened(
            &dir.join("perfy.db"),
            "quarantine",
            (
                "origin TEXT NOT NULL CHECK (origin IN ('stage', 'raw_ticks', 'raw_chunk', 'rollup', 'proc_block'))",
                "origin TEXT NOT NULL",
            ),
            &format!(
                "INSERT INTO quarantine (ts, origin, origin_id, reason, data, sample_group, series, block_end) \
                 VALUES ({big}, 'raw_ticks', 1, 'start', x'', 1, NULL, {e}), ({s}, {big}, 2, 'origin', x'', 1, NULL, {e})",
                s = BASE + 2 * HOUR,
                e = BASE + 3 * HOUR
            ),
        );
        let conn =
            crate::db::open(&dir.join("perfy.db"), crate::db::Access::ReadOnly).expect("open");
        let limit = crate::testutil::heap_limit(&conn, LIMIT);
        let found = |from: i64| {
            starts_in(&conn, Origin::RawTicks, ts(from), ts(BASE + DAY)).map_err(|e| e.to_string())
        };
        let listed = rows_in(&conn, Origin::RawTicks, ts(BASE), ts(BASE + DAY))
            .map(|r| r.len())
            .map_err(|e| e.to_string());
        assert_eq!(
            (
                damaged,
                limit,
                found(BASE),
                found(BASE + HOUR),
                listed.as_ref().is_err_and(|e| e.contains("out of memory"))
            ),
            (2, LIMIT, Ok(true), Ok(false), true),
            "the existence test answers within the limit; the listing ({listed:?}) does not"
        );
    }
}
