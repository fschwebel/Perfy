//! Quarantine: a stored row whose blob fails to decode (or whose content contradicts the catalogue) is moved
//! to the `quarantine` table with the reason, and a `Quarantine` event is recorded, in one transaction. The
//! data is kept for inspection, except a blob longer than its origin's cap, which is not read, and a value that is no
//! blob (item 518); startup and queries continue without it.

use crate::damaged_key::Why;
use crate::event::{self, Event};
use crate::quarantine_events::{self, MovedStarts, does_not_read};
use crate::seal::BLOCK_4H_US;
use crate::stage_rows::is_damage;
use crate::typed::integer_at;
use perfy_model::frame::GroupId;
use perfy_model::identity::SeriesId;
use perfy_model::time::Timestamp;
use rusqlite::types::ValueRef;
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
    /// Every origin: the names that the CHECK of the quarantine table lists.
    pub(crate) const ALL: [Origin; 5] = [
        Origin::Stage,
        Origin::RawTicks,
        Origin::RawChunk,
        Origin::Rollup,
        Origin::ProcBlock,
    ];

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
/// [`raw_rows_of_groups`]) read, the length the Advice readers keep of a cause
/// (`advice_reads::NotReadSeries::entries`). The reason is an uncapped TEXT that only a damaged or tampered file makes
/// long (the store writes the reason a read's refusal gave, a short text); read whole, a reason of 1 MiB was copied
/// into every span and cause its row gave.
///
/// Item 624: the cut applies before any sorter of SQLite holds the reason. `rows_in` and `raw_rows_of_groups` sort
/// their result rows, whose reason is already cut; `raw_blocks_of` groups the matching rows without their reason and
/// then reads the cut reason of each returned group's first row by its id.
///
/// Item 635 (BC-3747, BC-3803): SQLite cuts the reason at [`REASON_BYTES`] bytes and the reader decodes them lossily
/// (bytes that are not UTF-8 become U+FFFD) and keeps the first `REASON_CHARS` characters ([`reason_at`]). SQLite
/// does not check that a TEXT is UTF-8, so a damaged row's reason read as a Rust `String` failed the whole read; and
/// `substr` by characters is no bound on such bytes (SQLite counts a byte from 0xC0 and every continuation byte after
/// it as one character: `substr(x, 1, 240)` returned 100,001 bytes of a crafted text, SQLite 3.50.4). For a reason
/// that is UTF-8 the result is the same as `substr(reason, 1, 240)`: its first 240 characters lie in its first 960
/// bytes.
///
/// Item 633 (BC-3745): the readers select the reason through [`reason_data!`], which tests its length first: a reason
/// longer than [`MAX_REASON_READ`] bytes is not read and reads as "reason of N bytes, not read". `substr` makes SQLite
/// load the whole value before it cuts it, up to SQLite's limit of 10^9 bytes, each read running at the same time
/// with its own copy; `octet_length` takes the length from the row's header. BOUND, per call: at most
/// [`MAX_REASON_READ`] bytes of one stored reason at a time, plus, per row returned, its reason (at most
/// [`REASON_BYTES`] bytes from SQLite, then at most `REASON_CHARS` characters) and about 60 bytes of the rest of the
/// row; `rows_in` and `raw_rows_of_groups` return at most their caller's `max` rows and `raw_blocks_of` its `max`
/// blocks (test `quarantine::tests::a_reason_of_several_mib_is_not_read`). The rest of the row holds that much in a
/// damaged or tampered file too: the readers take every other column through [`column_data!`], which reads no text or
/// blob longer than [`MAX_COLUMN_READ`] bytes (review 633-robustness-1, test
/// `quarantine::tests::a_long_text_in_another_column_is_not_read`). Not bounded by the number returned:
/// `raw_blocks_of` groups every matching row of its series by its key (block start, stored end, origin and the
/// smallest id) in SQLite's sorter, which `temp_store=MEMORY` keeps in memory: about 64 bytes a row, about 64 MB for
/// 10^6 matching rows, which only a damaged or tampered file holds. Measured as the smallest `hard_heap_limit` under
/// which the statement still runs on a table of matching rows (SQLite 3.50.4, `cache_size=-256`): 7.0 MB for 10^5
/// rows, 32.6 MB for 5 x 10^5, 64.6 MB for 10^6.
pub const REASON_CHARS: usize = 240;

/// The bytes of a quarantine row's reason that SQLite returns to its readers: [`REASON_CHARS`] characters of at most
/// 4 bytes each. The readers select `substr(CAST(reason AS BLOB), 1, REASON_BYTES)` ([`reason_data!`]): `substr` of a
/// BLOB counts bytes.
pub(crate) const REASON_BYTES: usize = 4 * REASON_CHARS;

/// Item 633 (BC-3745): the longest stored reason, in bytes, that the readers read ([`reason_data!`]): a longer one is
/// not read. The store's own reasons are short texts (the text of a read's refusal), so only a damaged or
/// tampered file holds a longer one; four times [`REASON_BYTES`] keeps the cut of a reason somewhat longer than the
/// bytes returned, for at most 3,840 bytes read at a time.
pub(crate) const MAX_REASON_READ: usize = 4 * REASON_BYTES;

/// The SQL expression that a reader selects in place of the reason column `$col` (item 633, BC-3745): a reason of more
/// than [`MAX_REASON_READ`] bytes (3,840) gives the text "reason of N bytes, not read", its length taken from the
/// row's header without reading the value; a shorter one its first [`REASON_BYTES`] bytes (960) as a BLOB, which
/// [`reason_at`] decodes. A macro, as the other capped reads are (`capped::capped_blob!`); the numbers it writes are
/// checked against the constants by the assertion below and by the test
/// `capped::tests::every_cap_written_as_a_number_is_its_kinds_cap`.
macro_rules! reason_data {
    ($col:literal) => {
        concat!(
            "CASE WHEN octet_length(",
            $col,
            ") > 3840 THEN 'reason of ' || octet_length(",
            $col,
            ") || ' bytes, not read' ELSE substr(CAST(",
            $col,
            " AS BLOB), 1, 960) END"
        )
    };
}
// The cap test reads the macro by its path; the readers of this module by its name.
#[cfg(test)]
pub(crate) use reason_data;
const _: () = assert!(MAX_REASON_READ == 3840 && REASON_BYTES == 960);

/// Review 633-robustness-1 (BC-3745): the longest text or blob, in bytes, that the readers read of a quarantine column
/// other than the reason (`ts`, `origin`, `sample_group`, `series`, `block_end`; `id` is the rowid, an integer). The
/// longest value the store writes there is the origin `proc_block`, 10 bytes; the other columns hold integers. STRICT
/// checks the types only on write, so a damaged or tampered file can hold a text of up to 10^9 bytes in any of them,
/// and each reader loaded such a value whole for its conditions and copied it into its sorter, once per matching row.
pub(crate) const MAX_COLUMN_READ: usize = 16;

/// The SQL expression that a reader uses in place of the quarantine column `$col` other than the reason (review
/// 633-robustness-1, BC-3745): an integer, a real or NULL as it is; a text or a blob of at most [`MAX_COLUMN_READ`]
/// bytes (16) as it is; a longer text as the empty text and a longer blob as the empty blob, `typeof` and
/// `octet_length` taking the type and the length from the row's header without reading the value. The empty values
/// keep what the readers make of a value of their type: SQLite ranks a text above every number and a blob above every
/// text, so a long text end still meets every range (and reads as unknown, [`block_row`]), a long text start meets
/// none, and a long origin is none of the origins, as before. The number it writes is checked against the constant by
/// the assertion below and by the test `capped::tests::every_cap_written_as_a_number_is_its_kinds_cap`.
macro_rules! column_data {
    ($col:literal) => {
        concat!(
            "CASE WHEN typeof(",
            $col,
            ") IN ('integer', 'real', 'null') OR octet_length(",
            $col,
            ") <= 16 THEN ",
            $col,
            " WHEN typeof(",
            $col,
            ") = 'blob' THEN x'' ELSE '' END"
        )
    };
}
// The statements of other modules (the retention) and the cap test read the macro by its path.
pub(crate) use column_data;
const _: () = assert!(MAX_COLUMN_READ == 16);

/// The reason read from column `i`, selected as a BLOB of at most [`REASON_BYTES`] bytes: decoded lossily and cut at
/// [`REASON_CHARS`] characters (empty for a value that holds no bytes, which only a damaged file stores).
fn reason_at(r: &rusqlite::Row<'_>, i: usize) -> rusqlite::Result<String> {
    let bytes = match r.get_ref(i)? {
        ValueRef::Text(b) | ValueRef::Blob(b) => b,
        ValueRef::Null | ValueRef::Integer(_) | ValueRef::Real(_) => &[],
    };
    Ok(String::from_utf8_lossy(bytes)
        .chars()
        .take(REASON_CHARS)
        .collect())
}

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
/// a row by its own stored rows. At most one row per stored row that started in the range (a row moves once), unless
/// the file is damaged. A row whose start is not an integer, which only a damaged file holds, is not listed (item 635,
/// BC-3804); it still counts against `max`.
///
/// Item 633 (BC-3745): at most `max` rows ([`QuarantinedRead::more`] tells that more start in the range). The table has
/// no unique key, so a damaged or tampered file can hold any number of rows in a range, and the read held them all.
/// BOUND: `max` rows, whatever the table holds.
///
/// A table with a damaged page gives the blocks of the moves' events ([`MovedStarts`]), whatever their origin: the
/// caller leaves out those it still finds stored.
pub fn rows_in(
    conn: &Connection,
    origin: Origin,
    from: Timestamp,
    to: Timestamp,
    max: usize,
) -> rusqlite::Result<QuarantinedRead> {
    match read_rows_in(conn, origin, from, to, max) {
        Err(e) if is_damage(&e) => {
            let moved = MovedStarts::read(conn, from, to, max)?;
            let mut rows: Vec<Quarantined> = moved
                .starts
                .iter()
                .map(|t| Quarantined {
                    ts: match origin {
                        Origin::Stage => *t,
                        _ => crate::seal::block_start(*t, BLOCK_4H_US),
                    },
                    reason: quarantine_events::reason(&e),
                })
                .filter(|q| q.ts >= from)
                .collect();
            rows.dedup_by_key(|q| q.ts);
            Ok(QuarantinedRead {
                rows,
                more: moved.more,
            })
        }
        read => read,
    }
}

/// [`rows_in`] from the table alone.
fn read_rows_in(
    conn: &Connection,
    origin: Origin,
    from: Timestamp,
    to: Timestamp,
    max: usize,
) -> rusqlite::Result<QuarantinedRead> {
    if from >= to {
        return Ok(QuarantinedRead::default());
    }
    crate::interrupt::check()?;
    let mut st = conn.prepare(&format!(
        "SELECT {ts}, {reason} FROM quarantine \
         WHERE {origin} = ?1 AND {ts} >= ?2 AND {ts} < ?3 ORDER BY {ts}, id LIMIT ?4",
        ts = column_data!("ts"),
        origin = column_data!("origin"),
        reason = reason_data!("reason")
    ))?;
    // One row past `max` tells that more start in the range.
    let limit = i64::try_from(max).unwrap_or(i64::MAX).saturating_add(1);
    let rows = st.query_map((origin.table(), from.micros(), to.micros(), limit), |r| {
        let Some(ts) = integer_at(r, 0)? else {
            return Ok(None);
        };
        Ok(Some(Quarantined {
            ts: Timestamp::from_micros(ts),
            reason: reason_at(r, 1)?,
        }))
    })?;
    let mut out = QuarantinedRead::default();
    for (n, row) in rows.enumerate() {
        let row = row?;
        if n >= max {
            out.more = true;
            break;
        }
        out.rows.extend(row);
    }
    Ok(out)
}

/// The rows of one origin moved to quarantine that start in a range ([`rows_in`]).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct QuarantinedRead {
    /// At most the `max` the read was given, in time order.
    pub rows: Vec<Quarantined>,
    /// More rows than `max` start in the range: those after `rows`, which start at or after the last of `rows`, were
    /// not read.
    pub more: bool,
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
///
/// With a table that does not read, whether the event of a move of any origin lies in the range ([`quarantine_events::any`]).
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
    let read = conn.query_row(
        &format!(
            "SELECT EXISTS (SELECT 1 FROM quarantine WHERE \
             CASE WHEN typeof(origin) = 'text' AND octet_length(origin) <= {ORIGIN_READ} THEN origin = ?1 ELSE 0 END \
             AND CASE WHEN typeof(ts) = 'integer' THEN ts >= ?2 AND ts < ?3 ELSE 0 END)"
        ),
        (origin.table(), from.micros(), to.micros()),
        |r| r.get(0),
    );
    match read {
        Err(e) if does_not_read(&e) => quarantine_events::any(conn, from, to),
        read => read,
    }
}

/// Whether a sealed row (`raw_ticks` or `raw_chunk`, of any group or series) whose block starts in
/// `[from, to)` was moved to quarantine: rollups written before the move hold seconds that the rows no longer have,
/// so they are not written again from what is left (the relabel, N3R-F18). Also for every day rolled up before the step to
/// schema v3 when it set a damaged table aside: rows that did not read are not in the new one
/// ([`crate::quarantine_step::hides_rows`], BC-3976). With a damaged page in the table, whether the event of a move of any
/// origin lies in the range ([`quarantine_events::any`]).
///
/// To be asked before the transaction that writes: inside one, SQLite refuses every later write of a transaction in
/// which a statement met a damaged page.
pub fn holds_sealed_rows(
    conn: &Connection,
    from: Timestamp,
    to: Timestamp,
) -> rusqlite::Result<bool> {
    if crate::quarantine_step::hides_rows(conn, from)? {
        return Ok(true);
    }
    let read = conn.query_row(
        concat!(
            "SELECT EXISTS (SELECT 1 FROM quarantine WHERE ",
            column_data!("origin"),
            " IN ('raw_ticks', 'raw_chunk') AND ",
            column_data!("ts"),
            " >= ?1 AND ",
            column_data!("ts"),
            " < ?2)"
        ),
        (from.micros(), to.micros()),
        |r| r.get(0),
    );
    match read {
        Err(e) if is_damage(&e) => quarantine_events::any(conn, from, to),
        read => read,
    }
}

/// The condition on a quarantine row's block (`ts`, `block_end`) that meets the range `[?from, ?to)` of a read of the
/// raw rows moved since schema v3, `?day` being the start of the UTC day of `?from` ([`span_end`]'s rule in SQL: the
/// end, cut at the end of the block's UTC day, lies after `?from`, which needs a start on that day or later).
/// Each column is read through [`column_data!`].
fn meets_sql(from: &str, to: &str, day: &str) -> String {
    let (ts, end) = (column_data!("ts"), column_data!("block_end"));
    format!("{end} > {ts} AND {ts} < {to} AND {end} > {from} AND {ts} >= {day}")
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
///
/// A table that does not read gives the blocks around the moves' events that are no longer stored ([`MovedStarts`]).
pub fn raw_blocks_of(
    conn: &Connection,
    group: GroupId,
    series: SeriesId,
    from: Timestamp,
    to: Timestamp,
    max: usize,
) -> rusqlite::Result<QuarantinedBlocks> {
    match read_raw_blocks_of(conn, group, series, from, to, max) {
        Err(e) if does_not_read(&e) => {
            quarantine_events::blocks_of(conn, (group, series), (from, to), max, &e)
        }
        read => read,
    }
}

/// [`raw_blocks_of`] from the table alone.
pub(crate) fn read_raw_blocks_of(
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
    // Review 633-robustness-1: every other column through `column_data!`, in the conditions, the keys and the result.
    let mut st = conn.prepare(&format!(
        "SELECT {q_ts}, {q_end}, {reason}, {q_origin} FROM \
         (SELECT min(id) AS first FROM quarantine \
          WHERE (({origin} = 'raw_chunk' AND {series} = ?1) OR ({origin} = 'raw_ticks' AND {group} = ?2)) \
          AND {} GROUP BY {ts}, {end}, {origin} ORDER BY {ts}, min(id) LIMIT ?6) AS g \
         JOIN quarantine q ON q.id = g.first ORDER BY {q_ts}, q.id",
        meets_sql("?3", "?4", "?5"),
        q_ts = column_data!("q.ts"),
        q_end = column_data!("q.block_end"),
        q_origin = column_data!("q.origin"),
        ts = column_data!("ts"),
        end = column_data!("block_end"),
        origin = column_data!("origin"),
        series = column_data!("series"),
        group = column_data!("sample_group"),
        reason = reason_data!("q.reason")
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
        let Some(block) = block else {
            continue;
        };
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

/// The block of a quarantine row read as `ts, block_end, reason, origin` from column `first` on (the reason selected
/// as a BLOB of at most [`REASON_BYTES`] bytes), its end cut by [`span_end`]. Item 635 (BC-3804): `None` for a start
/// that is not an integer, which only a damaged file holds (the block has no place on the timeline); a stored end that
/// is not an integer is unknown, and the block is taken to the end of its UTC day, as a damaged end past it is.
fn block_row(r: &rusqlite::Row<'_>, first: usize) -> rusqlite::Result<Option<QuarantinedBlock>> {
    let Some(ts) = integer_at(r, first)? else {
        return Ok(None);
    };
    let end = integer_at(r, first + 1)?.unwrap_or(i64::MAX);
    let chunk = matches!(
        r.get_ref(first + 3)?,
        ValueRef::Text(t) if t == Origin::RawChunk.table().as_bytes()
    );
    Ok(Some(QuarantinedBlock {
        ts: Timestamp::from_micros(ts),
        end: Timestamp::from_micros(span_end(ts, end)),
        reason: reason_at(r, first + 2)?,
        chunk,
    }))
}

/// The group and series of a quarantine row read as `sample_group, series` (item 528): `None` when the group is absent,
/// when either is out of range and, since item 635 (BC-3804), when either is not an integer, which only a damaged file
/// holds.
fn place_at(r: &rusqlite::Row<'_>) -> rusqlite::Result<Option<(GroupId, Option<SeriesId>)>> {
    let Some(group) = integer_at(r, 0)?.and_then(|g| u16::try_from(g).ok()) else {
        return Ok(None);
    };
    let series = match r.get_ref(1)? {
        ValueRef::Null => None,
        ValueRef::Integer(s) => match u32::try_from(s) {
            Ok(s) => Some(SeriesId(s)),
            Err(_) => return Ok(None),
        },
        ValueRef::Real(_) | ValueRef::Text(_) | ValueRef::Blob(_) => return Ok(None),
    };
    Ok(Some((GroupId(group), series)))
}

/// A row of [`raw_rows_of_groups`] (`sample_group, series, ts, block_end, reason, origin`): `None`
/// for a row whose place or block a damaged file left unreadable ([`place_at`], [`block_row`]).
fn raw_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<Option<QuarantinedRaw>> {
    let (Some((group, series)), Some(block)) = (place_at(r)?, block_row(r, 2)?) else {
        return Ok(None);
    };
    Ok(Some(QuarantinedRaw {
        group,
        series,
        block,
    }))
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
    /// The table does not read, for this reason: `rows` are the blocks around the moves' events that are no longer
    /// stored ([`MovedStarts`]).
    pub unread: Option<String>,
}

#[cfg(test)]
thread_local! {
    /// The SQLite error with which the next [`read_raw_rows_of_groups`] of the test's thread fails.
    pub(crate) static FAIL_ONCE: std::cell::Cell<Option<i32>> = const { std::cell::Cell::new(None) };
}

/// The raw rows of the sample groups `groups` moved to quarantine since schema v3 (item 529) whose block meets
/// `[from, to)`: their chunks and their ticks rows, in time order, at most `max` of them (item 528, the recompute's
/// read of a slice of seconds; [`QuarantinedRawRead::more`] tells that more meet the range). A row moved before v3,
/// whose group or series is out of range, or whose group, series or start is not an integer (item 635), is not
/// listed; such a row still counts against `max` (528-robustness-1: skipped uncounted, it let a read that met more than
/// `max` rows end as a whole one). BOUND: `max` rows, whatever the table holds (one row per stored row moved, unless
/// the file is damaged).
///
/// The daily job's label rollups read the label groups' rows of a day here (`label_rollup::quarantined_spans`; item
/// 633, BC-3745: their read of every group's rows, `raw_rows_in`, had no bound). The reason is read lossily
/// ([`reason_at`]) and a damaged row is left out, so that one damaged row does not fail the label rollups of its day:
/// their mark would stay and hold the raw retention (`jobs::retain`, item 635).
///
/// A table with a damaged page gives the blocks around the moves' events that are no longer stored
/// ([`QuarantinedRawRead::unread`]). An I/O error is the caller's: the daily job stores what it makes of these rows once
/// and for good, and its next pass reads the table again.
pub fn raw_rows_of_groups(
    conn: &Connection,
    groups: &[GroupId],
    from: Timestamp,
    to: Timestamp,
    max: usize,
) -> rusqlite::Result<QuarantinedRawRead> {
    match read_raw_rows_of_groups(conn, groups, from, to, max) {
        Err(e) if is_damage(&e) => {
            quarantine_events::rows_of_groups(conn, groups, (from, to), max, &e)
        }
        read => read,
    }
}

/// [`raw_rows_of_groups`] from the table alone.
fn read_raw_rows_of_groups(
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
    #[cfg(test)]
    if let Some(code) = FAIL_ONCE.take() {
        return Err(rusqlite::Error::SqliteFailure(
            rusqlite::ffi::Error::new(code),
            None,
        ));
    }
    // Group ids are `u16`: written into the statement, they need no placeholder per group.
    let list = groups
        .iter()
        .map(|g| g.0.to_string())
        .collect::<Vec<_>>()
        .join(", ");
    // Review 633-robustness-1: every other column through `column_data!`, in the conditions, the order and the result.
    let mut st = conn.prepare(&format!(
        "SELECT {group}, {series}, {ts}, {end}, {reason}, {origin} \
         FROM quarantine \
         WHERE {origin} IN ('raw_chunk', 'raw_ticks') AND {group} IN ({list}) AND {} \
         ORDER BY {ts}, id LIMIT ?4",
        meets_sql("?1", "?2", "?3"),
        group = column_data!("sample_group"),
        series = column_data!("series"),
        ts = column_data!("ts"),
        end = column_data!("block_end"),
        origin = column_data!("origin"),
        reason = reason_data!("reason")
    ))?;
    // One row past `max` tells that more meet the range.
    let limit = i64::try_from(max).unwrap_or(i64::MAX).saturating_add(1);
    let rows = st.query_map((from.micros(), to.micros(), day_of(from), limit), raw_row)?;
    let mut out = QuarantinedRawRead::default();
    let mut seen = 0usize;
    for row in rows {
        let row = row?;
        seen = seen.saturating_add(1);
        if seen > max {
            out.more = true;
            break;
        }
        out.rows.extend(row);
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
    // Item 635 (BC-3804): a value of another type is unknown, so that the move of a row whose block start is not an
    // integer (the reason it is moved) goes through instead of failing on every daily run.
    let place = conn
        .query_row(sql, [id], |r| {
            Ok((
                integer_at(r, 0)?,
                integer_at(r, 1)?,
                integer_at(r, 2)?,
                crate::typed::integer_at(r, 2)?,
            ))
        })
        .optional()?;
    let Some((group, series, whole_start, start)) = place else {
        return Ok((None, None, None));
    };
    // A ticks row's block start that is not an integer: its first tick gives the day (review 635-robustness-1), where
    // the floor of the real one flipped serial-type bit gives (about 8.8e-309) is 1970-01-01.
    let start = match (origin, whole_start) {
        (Origin::RawTicks, None) => first_tick(conn, id)?.or(start),
        _ => start,
    };
    let end = match (
        group.and_then(|g| u16::try_from(g).ok()),
        whole_start,
        start,
    ) {
        (Some(g), Some(start), _) => Some(
            crate::relabel::block_end(conn, GroupId(g), Timestamp::from_micros(start))?.micros(),
        ),
        // A start that is not an integer (review quarantine-1 of item 635): the search of `relabel::block_end` for
        // the next block, from the start's floor, found the damaged row itself (its start is above the floor), so
        // the stored end was the start plus 1 µs and the readers took the rest of the block as seconds without
        // ticks. The block is taken to the end of the start's UTC day (a ticks row's first tick when it decodes), as a
        // stored end that is not an integer is.
        (Some(_), None, Some(start)) => Some(
            crate::rollup::day_start(Timestamp::from_micros(start))
                .micros()
                .saturating_add(crate::rollup::DAY_US),
        ),
        _ => None,
    };
    Ok((group, series, end))
}

/// The first tick of the `raw_ticks` row `id`, when its blob (read up to its cap) decodes; `None` otherwise or for a
/// row no longer stored. The ticks are absolute times, so they give a block's place whatever its stored start.
fn first_tick(conn: &Connection, id: i64) -> rusqlite::Result<Option<i64>> {
    Ok(conn
        .query_row(
            &format!(
                "SELECT {} FROM raw_ticks WHERE id = ?1",
                crate::ticks::ticks_data!("data")
            ),
            [id],
            |r| {
                Ok(crate::ticks::stored(r.get_ref(0)?)
                    .ok()
                    .and_then(|blob| crate::ticks::decode_ticks(blob).ok())
                    .and_then(|ticks| ticks.first().map(|t| t.micros())))
            },
        )
        .optional()?
        .flatten())
}

/// The most rows of each table [`stray_rows`] reports in one call (the others in the next daily pass, once these
/// are moved): a bound on what one call holds for a file whose rows are damaged by the thousand.
pub(crate) const STRAY_ROWS: i64 = 256;

/// The raw and process rows whose block start or group (a chunk's series) is not an integer, as corrupt rows
/// ([`crate::typed::not_integer`]), up to [`STRAY_ROWS`] per table.
///
/// Item 635 (BC-3807, review 635-robustness-1): every step of the daily job selects these rows by a time range
/// (`block_start >= ?`) or by a group or series, and the raw retention starts from its mark. One flipped serial-type
/// bit (6 to 7) turns a block start of about 1.79e15 µs into a real of about 8.8e-309, below every range: no step met
/// the row, nothing reported it, its samples were missing from every read with no corrupt report, and it stayed in
/// its table for good; a row whose group or series is not an integer was never selected either. These rows are
/// found by type: `typeof` reads the record header only, and each table's unique index on (group or series, block
/// start) holds both columns, so the search reads the index, not the blobs. The time of a ticks row is its first
/// tick when its blob decodes; otherwise the stored start as `typed::time_of` takes it (0, 1970-01-01, for such a
/// real), else 0: a time no read range meets, so that no read shows a quarantined block at a time the row may not
/// have held.
pub(crate) fn stray_rows(conn: &Connection) -> rusqlite::Result<Vec<CorruptRow>> {
    let tables = [
        (Origin::RawTicks, "raw_ticks", "sample_group"),
        (Origin::RawChunk, "raw_chunk", "series"),
        (Origin::ProcBlock, "proc_block", "sample_group"),
    ];
    let mut out = Vec::new();
    for (origin, table, owner) in tables {
        let mut st = conn.prepare(&format!(
            "SELECT id, block_start FROM {table} WHERE typeof(block_start) <> 'integer' \
             OR typeof({owner}) <> 'integer' LIMIT {STRAY_ROWS}"
        ))?;
        let found = st
            .query_map([], |r| {
                Ok((r.get::<_, i64>(0)?, crate::typed::integer_at(r, 1)?))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        for (id, start) in found {
            let start = match origin {
                Origin::RawTicks => first_tick(conn, id)?.or(start),
                _ => start,
            };
            out.push(crate::typed::not_integer(
                origin,
                id,
                start,
                Timestamp::from_micros(0),
            ));
        }
    }
    Ok(out)
}

/// Moves `row` to the quarantine table and records the event; returns the quarantine id, or `None` if the
/// row no longer exists (already moved). Only a blob is copied, and only up to its origin's cap
/// ([`Origin::max_blob`]): a longer blob would be read whole by the copy, which every read of it refuses (item 518,
/// BC-3327, BC-3425), and a value that is no blob (NULL, or another type in a damaged file) cannot be stored in the
/// quarantine's `data BLOB NOT NULL`, so the move of such a row failed (BC-3426). The quarantine row keeps an empty
/// blob in their place, and its reason, which the read's refusal gave, names the cap or the value that is no blob.
/// A raw row's quarantine row keeps its group, series and block end (item 529, [`raw_blocks_of`]).
///
/// Item 635 (BC-3931): `None` also for a row that stays in place ([`Moved::Left`]).
pub fn move_row(conn: &Connection, row: &CorruptRow) -> rusqlite::Result<Option<i64>> {
    Ok(
        match move_row_within(conn, row, &mut RecordSearch::default())? {
            Moved::To(id) => Some(id),
            Moved::Gone | Moved::Left(_) => None,
        },
    )
}

/// What a move did to its row.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Moved {
    /// Moved, with its quarantine id.
    To(i64),
    /// No longer stored (moved already).
    Gone,
    /// Left in its table, for this reason (item 635, BC-3931, [`crate::damaged_key`]): the reason of the row is not true of
    /// the stored records ([`stays`]), or its delete does not find its index entry (SQLITE_CORRUPT_INDEX), and then every
    /// read finds the row as before.
    Left(Why),
}

/// [`move_row`], with the searches of the ticks records of several moves bounded together by `search`.
pub(crate) fn move_row_within(
    conn: &Connection,
    row: &CorruptRow,
    search: &mut RecordSearch,
) -> rusqlite::Result<Moved> {
    match move_once(conn, row, search) {
        Err(e) if crate::damaged_key::is_corrupt_index(&e) => Ok(Moved::Left(Why::KeyDiffers)),
        done => done,
    }
}

/// The reason of the compaction's chunk whose block start names no ticks row of its group-day.
pub(crate) const CHUNK_WITHOUT_TICKS: &str = "a chunk without ticks";

/// The reason of a chunk whose sample count does not match the ticks of the block its start named.
pub(crate) fn count_mismatch(samples: usize, ticks: usize) -> String {
    format!("{samples} samples for {ticks} ticks")
}

/// True for a reason that joins a chunk to the ticks of its block by their keys: a chunk without ticks
/// ([`CHUNK_WITHOUT_TICKS`]) or a sample count that does not match them ([`count_mismatch`]).
fn joins_ticks(reason: &str) -> bool {
    let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    reason == CHUNK_WITHOUT_TICKS
        || reason
            .strip_suffix(" ticks")
            .and_then(|r| r.split_once(" samples for "))
            .is_some_and(|(samples, ticks)| digits(samples) && digits(ticks))
}

/// The most ticks records that the moves of one call read in search of the ticks of their chunks ([`has_its_ticks`]):
/// about a hundred years of blocks compacted into days for ten sample groups. The walk reads the leaf pages of
/// `raw_ticks` only.
const TICKS_RECORDS_MAX: usize = 1 << 19;

/// The records that the searches of one call may still read ([`TICKS_RECORDS_MAX`] in all).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct RecordSearch {
    left: usize,
}

impl Default for RecordSearch {
    fn default() -> Self {
        RecordSearch {
            left: TICKS_RECORDS_MAX,
        }
    }
}

/// Why `row` stays in its table: its reason does not hold in the stored records, read without the indexes, or they could
/// not be searched. `None`: it is moved, as is every row whose reason was drawn from its blob, which only its record
/// holds.
///
/// Item 635 (BC-3931): the searches of the daily job take a row's group or series and its block start from an index
/// entry, which may be the damaged copy (one flipped bit): the row's own, or, for the two reasons that join a chunk to
/// its ticks, the entry of the ticks row. An intact row was then moved to quarantine, its samples lost to every read;
/// the records now decide.
fn stays(
    tx: &Connection,
    row: &CorruptRow,
    search: &mut RecordSearch,
) -> rusqlite::Result<Option<Why>> {
    if row.reason == crate::typed::NOT_INTEGER {
        Ok((!still_not_integer(tx, row.origin, row.id)?).then_some(Why::RecordWhole))
    } else if row.origin == Origin::RawChunk && joins_ticks(&row.reason) {
        has_its_ticks(tx, row.id, search)
    } else {
        Ok(None)
    }
}

/// [`stays`] for a chunk reported without ticks or with another count: when the ticks record of some group starts where
/// the chunk's record does and holds as many ticks as the chunk holds samples. Of any group, not of the chunk's: the group
/// is read from the record of the series, whose damaged value makes every chunk of the series look wrong (review
/// damage-6). The records are read from the newest on, as many as `search` still allows; past that bound, which only a
/// damaged or crafted file reaches, the chunk stays.
fn has_its_ticks(
    tx: &Connection,
    id: i64,
    search: &mut RecordSearch,
) -> rusqlite::Result<Option<Why>> {
    let chunk = tx
        .query_row(
            &format!(
                "SELECT block_start, {} FROM raw_chunk NOT INDEXED WHERE id = ?1",
                crate::chunk::chunk_data!("data")
            ),
            [id],
            |r| {
                let samples = crate::chunk::stored(r.get_ref(1)?)
                    .ok()
                    .and_then(|blob| crate::chunk::decode_chunk(blob).ok())
                    .map(|samples| samples.len());
                Ok(integer_at(r, 0)?.zip(samples))
            },
        )
        .optional()?
        .flatten();
    let Some((start, samples)) = chunk else {
        return Ok(None);
    };
    let mut ticks = tx.prepare(&format!(
        "SELECT {} FROM raw_ticks NOT INDEXED WHERE id = ?1",
        crate::ticks::ticks_data!("data")
    ))?;
    let mut st =
        tx.prepare("SELECT id, block_start FROM raw_ticks NOT INDEXED ORDER BY id DESC")?;
    let mut rows = st.query([])?;
    while let Some(r) = rows.next()? {
        let Some(left) = search.left.checked_sub(1) else {
            return Ok(Some(Why::NotSearched));
        };
        search.left = left;
        if integer_at(r, 1)? != Some(start) {
            continue;
        }
        let count = ticks.query_row([r.get::<_, i64>(0)?], |r| {
            Ok(crate::ticks::stored(r.get_ref(0)?)
                .ok()
                .and_then(|blob| crate::ticks::decode_ticks(blob).ok())
                .map(|ticks| ticks.len()))
        })?;
        if count == Some(samples) {
            return Ok(Some(Why::RecordWhole));
        }
    }
    Ok(None)
}

/// The block start in the record of a raw or process row, when it is an integer: the row's place on the timeline,
/// where the search that reported the row may have read its index entry.
fn recorded_start(tx: &Connection, row: &CorruptRow) -> rusqlite::Result<Option<i64>> {
    match row.origin {
        Origin::RawTicks | Origin::RawChunk | Origin::ProcBlock => Ok(tx
            .query_row(
                &format!(
                    "SELECT block_start FROM {} NOT INDEXED WHERE id = ?1",
                    row.origin.table()
                ),
                [row.id],
                |r| integer_at(r, 0),
            )
            .optional()?
            .flatten()),
        Origin::Stage | Origin::Rollup => Ok(None),
    }
}

/// True unless the table record of row `id` of `origin` holds integers in every column whose type
/// [`crate::typed::not_integer`] checks (the group or series and the block start; a process block's group within a u16). `NOT INDEXED` reads the record by its rowid, never an index's copy of a key. A row that is gone, or
/// of another origin, counts as still corrupt (the move then finds no row, or moves it as before).
fn still_not_integer(tx: &Connection, origin: Origin, id: i64) -> rusqlite::Result<bool> {
    let (table, intact) = match origin {
        Origin::RawTicks => (
            "raw_ticks",
            "typeof(sample_group) = 'integer' AND typeof(block_start) = 'integer'",
        ),
        Origin::RawChunk => (
            "raw_chunk",
            "typeof(series) = 'integer' AND typeof(block_start) = 'integer'",
        ),
        Origin::ProcBlock => (
            "proc_block",
            "typeof(sample_group) = 'integer' AND sample_group BETWEEN 0 AND 65535 \
             AND typeof(block_start) = 'integer'",
        ),
        _ => return Ok(true),
    };
    let intact: Option<bool> = tx
        .query_row(
            &format!("SELECT {intact} FROM {table} NOT INDEXED WHERE id = ?1"),
            [id],
            |r| r.get(0),
        )
        .optional()?;
    Ok(intact != Some(true))
}

/// The transaction of [`move_row`]: everything the quarantine row holds is read in it, but the
/// reason, which [`stays`] checks, and the time of a row whose record holds no integer start.
fn move_once(
    conn: &Connection,
    row: &CorruptRow,
    search: &mut RecordSearch,
) -> rusqlite::Result<Moved> {
    let tx = rusqlite::Transaction::new_unchecked(conn, rusqlite::TransactionBehavior::Immediate)?;
    if let Some(why) = stays(&tx, row, search)? {
        return Ok(Moved::Left(why));
    }
    let ts = recorded_start(&tx, row)?.map_or(row.ts, Timestamp::from_micros);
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
            ts.micros(),
            table,
            &row.reason,
            row.id,
            group,
            series,
            end,
        ),
    )?;
    if copied == 0 {
        return Ok(Moved::Gone);
    }
    let quarantine_id = tx.last_insert_rowid();
    tx.execute(&format!("DELETE FROM {table} WHERE id = ?1"), [row.id])?;
    if row.origin == Origin::Stage {
        // A stage row removed outside the seal: readers' shared open blocks are rebuilt (R8-F02).
        crate::writer::bump_epoch(&tx)?;
    }
    event::insert(&tx, &Event::Quarantine { ts, quarantine_id })?;
    tx.commit()?;
    Ok(Moved::To(quarantine_id))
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
            rows_in(w.connection(), origin, ts(from), ts(to), 16)
                .expect("rows")
                .rows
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
            (of_groups, of_series)
        };
        let cut = vec![(BASE + 4 * HOUR, BASE + DAY)];
        assert_eq!(
            (spans(BASE, BASE + DAY), spans(BASE + DAY, BASE + 2 * DAY)),
            ((cut.clone(), cut), (Vec::new(), Vec::new()))
        );
    }

    /// Item 635, review quarantine-1 (BC-3804): a ticks row whose block start is a real (`BASE + 4 h + 0.5 µs`) is
    /// moved to quarantine with the end of its start's UTC day as its block end. `relabel::block_end`, asked from the
    /// start's floor, found the damaged row itself as the next block (its start is above the floor), so the stored end
    /// was the start plus 1 µs and the readers took the rest of the block as seconds without ticks.
    #[test]
    fn a_ticks_row_whose_start_is_not_an_integer_is_moved_with_the_end_of_its_day() {
        const G1: GroupId = GroupId(1);
        let dir = TestDir::new("quarantine-635-real-start");
        {
            let (mut w, series) = fixture(dir.path(), StagePolicy::default());
            no_flush(&w);
            let s = series[&G1][0];
            // A tick a minute over the first 12 h (three 4 h blocks), sealed by a tick the next day.
            for t in (0..12 * 60)
                .map(|i| BASE + i * 60 * SECOND)
                .chain([BASE + DAY])
            {
                w.accept(&frame(G1, t, &[(s, Some(1.0), SampleFlags::NONE)]))
                    .expect("accept");
            }
            w.stage().expect("stage");
        }
        let start = BASE + 4 * HOUR;
        let pair = ("data BLOB NOT NULL", "data BLOB NOT NULL");
        let sql = format!(
            "UPDATE raw_ticks SET block_start = block_start + 0.5 WHERE sample_group = 1 AND block_start = {start}"
        );
        assert_eq!(loosened(&dir.join("perfy.db"), "raw_ticks", pair, &sql), 1);
        let (mut w, _) = fixture(dir.path(), StagePolicy::default());
        no_flush(&w);
        let id: i64 = w
            .connection()
            .query_row(
                "SELECT id FROM raw_ticks WHERE typeof(block_start) = 'real'",
                [],
                |r| r.get(0),
            )
            .expect("damaged row");
        let row = CorruptRow {
            origin: Origin::RawTicks,
            id,
            ts: ts(start),
            reason: "a group, a block start or a count that is not an integer".to_owned(),
        };
        w.quarantine(&[row]).expect("quarantine");
        let end: Option<i64> = w
            .connection()
            .query_row("SELECT block_end FROM quarantine", [], |r| r.get(0))
            .expect("quarantine row");
        assert_eq!(end, Some(BASE + DAY));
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
        let long = "x".repeat(MAX_REASON_READ);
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
            rows_in(
                w.connection(),
                Origin::ProcBlock,
                ts(BASE),
                ts(BASE + DAY),
                16,
            )
            .expect("rows")
            .rows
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
            let Some(block) = block else {
                continue;
            };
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

    /// Item 635 (BC-3747, BC-3804): quarantine rows damaged on disk (a reason that is not UTF-8, a start that is a
    /// real, a stored end that is a text, a series that is a text: one flipped bit of a value's serial type, which
    /// SQLite does not check on read) leave every reader going. The reason is read lossily, a row whose start is not an
    /// integer is left out, an end that is not an integer is unknown and taken to the end of the block's day, and a raw
    /// row whose series is not an integer has no place and is left out. Each of these rows failed the whole read.
    #[test]
    fn damaged_quarantine_rows_are_read_lossily_or_left_out() {
        const G1: GroupId = GroupId(1);
        let dir = TestDir::new("quarantine-damaged-rows");
        let (w, series) = fixture(dir.path(), StagePolicy::default());
        no_flush(&w);
        let s = i64::from(series[&G1][0].0);
        drop(w);
        let path = dir.join("perfy.db");
        let at = |hours: i64| BASE + hours * HOUR;
        let rows = [
            format!(
                "({}, 'raw_chunk', 1, CAST(x'41ff42' AS TEXT), x'', 1, {s}, {})",
                at(0),
                at(1)
            ),
            format!(
                "({}.5, 'raw_chunk', 2, 'real start', x'', 1, {s}, {})",
                at(2),
                at(3)
            ),
            format!(
                "({}, 'raw_chunk', 3, 'text end', x'', 1, {s}, 'damaged')",
                at(4)
            ),
            format!(
                "({}, 'raw_chunk', 4, 'text series', x'', 1, 'damaged', {})",
                at(6),
                at(7)
            ),
            format!(
                "({}, 'proc_block', 5, CAST(x'ff' AS TEXT), x'', NULL, NULL, NULL)",
                at(0)
            ),
            format!(
                "({}.5, 'proc_block', 6, 'real start', x'', NULL, NULL, NULL)",
                at(1)
            ),
        ];
        let inserted = loosened(
            &path,
            "quarantine",
            // Only STRICT goes: the INTEGER and TEXT columns keep a value of another type as it is.
            ("reason TEXT NOT NULL", "reason TEXT NOT NULL"),
            &format!(
                "INSERT INTO quarantine (ts, origin, origin_id, reason, data, sample_group, series, block_end) \
                 VALUES {}",
                rows.join(", ")
            ),
        );
        let conn = crate::db::open(&path, crate::db::Access::ReadWrite).expect("open");
        let (from, to) = (ts(BASE), ts(BASE + DAY));
        let hours = |b: &QuarantinedBlock| {
            (
                (b.ts.micros() - BASE) / HOUR,
                (b.end.micros() - BASE) / HOUR,
                b.reason.clone(),
            )
        };
        let blocks = raw_blocks_of(&conn, G1, series[&G1][0], from, to, 16)
            .map(|r| r.blocks.iter().map(hours).collect::<Vec<_>>())
            .map_err(|e| e.to_string());
        let of_groups = raw_rows_of_groups(&conn, &[G1], from, to, 16)
            .map(|r| r.rows.iter().map(|q| hours(&q.block)).collect::<Vec<_>>())
            .map_err(|e| e.to_string());
        let processes = rows_in(&conn, Origin::ProcBlock, from, to, 16)
            .map(|r| {
                r.rows
                    .iter()
                    .map(|q| (q.ts.micros(), q.reason.clone()))
                    .collect::<Vec<_>>()
            })
            .map_err(|e| e.to_string());
        let read = vec![
            (0, 1, "A\u{fffd}B".to_owned()),
            (4, 24, "text end".to_owned()),
        ];
        assert_eq!(
            (inserted, blocks, of_groups, processes),
            (
                6,
                Ok(read.clone()),
                Ok(read),
                Ok(vec![(BASE, "\u{fffd}".to_owned())])
            )
        );
    }

    /// Item 624 (BC-3711): with SQLite's heap limited to 8 MiB, each reader of the quarantine table reads blocks
    /// among 16 rows whose reasons are 1 MiB each. `raw_blocks_of` grouped the matching rows with their whole reason
    /// in SQLite's sorter before the LIMIT and the `substr` applied, so the call needed the sum of the reasons (about
    /// 16 MiB here) and failed out of memory. The others sort result rows whose reason is already cut. Since item 633
    /// no reader loads such a reason (longer than `MAX_REASON_READ`): each reads as its length. Alone in a process of
    /// its own: the heap limit is the whole process's.
    #[test]
    fn the_readers_hold_one_whole_reason_at_a_time() {
        use crate::inventory::tests::fresh;
        const NAME: &str = "quarantine::tests::the_readers_hold_one_whole_reason_at_a_time";
        if !fresh::is_child(NAME) {
            return fresh::run(NAME);
        }
        read_under_a_heap_limit(
            "quarantine-sorter-memory",
            "printf('%.*c', ?3, 'x')",
            (16, 1 << 20),
            "reason of 1048576 bytes, not read",
        );
    }

    /// Item 635 (BC-3803, BC-3747): as [`the_readers_hold_one_whole_reason_at_a_time`], with reasons that are not
    /// UTF-8: a byte 0xC0 followed by 1 MiB of continuation bytes 0x80, which SQLite counts as one character.
    /// `substr(reason, 1, 240)` returned each reason whole (1 MiB), so every reader failed out of memory; and a reason
    /// read as a Rust `String` failed the whole read. Since item 633 each reads as its length.
    #[test]
    fn the_readers_hold_one_whole_reason_at_a_time_when_it_is_not_utf8() {
        use crate::inventory::tests::fresh;
        const NAME: &str =
            "quarantine::tests::the_readers_hold_one_whole_reason_at_a_time_when_it_is_not_utf8";
        if !fresh::is_child(NAME) {
            return fresh::run(NAME);
        }
        read_under_a_heap_limit(
            "quarantine-sorter-memory-not-utf8",
            "CAST(x'c0' || unhex(replace(hex(zeroblob(?3)), '00', '80')) AS TEXT)",
            (16, 1 << 20),
            "reason of 1048577 bytes, not read",
        );
    }

    /// Item 633 (BC-3745): with SQLite's heap limited to 8 MiB, each reader returns the rows of two reasons of 12 MiB
    /// as "reason of 12582912 bytes, not read". `substr` made SQLite load each whole reason before it cut it, more than
    /// the heap holds, and every reader failed out of memory; `octet_length` takes the length from the row's header.
    /// Alone in a process of its own: the heap limit is the whole process's.
    #[test]
    fn a_reason_of_several_mib_is_not_read() {
        use crate::inventory::tests::fresh;
        const NAME: &str = "quarantine::tests::a_reason_of_several_mib_is_not_read";
        if !fresh::is_child(NAME) {
            return fresh::run(NAME);
        }
        read_under_a_heap_limit(
            "quarantine-reason-cap",
            "printf('%.*c', ?3, 'x')",
            (2, 12 << 20),
            "reason of 12582912 bytes, not read",
        );
    }

    /// The body of the tests of the readers' memory: `rows` quarantine rows whose reason is `reason` (an SQL expression
    /// of its size `?3`, `size`), read by each reader with at most 4 rows and SQLite's heap limited to 8 MiB; each
    /// reader gives `want` for every row it returns. Only in a process of its own: the heap limit is the whole
    /// process's.
    fn read_under_a_heap_limit(dir_name: &str, reason: &str, (rows, size): (i64, i64), want: &str) {
        const G1: GroupId = GroupId(1);
        const LIMIT: i64 = 8 << 20;
        const MAX: usize = 4;
        let dir = TestDir::new(dir_name);
        let (w, series) = fixture(dir.path(), StagePolicy::default());
        no_flush(&w);
        let s = series[&G1][0];
        let conn = w.connection();
        // One chunk of the series per hour, each its own block, in one transaction (each reason is written once).
        conn.execute_batch("BEGIN").expect("begin");
        for i in 0..rows {
            conn.execute(
                &format!(
                    "INSERT INTO quarantine (ts, origin, origin_id, reason, data, sample_group, series, \
                     block_end) VALUES (?1, 'raw_chunk', ?2, {reason}, x'', 1, ?4, ?5)"
                ),
                (BASE + i * HOUR, i, size, i64::from(s.0), BASE + (i + 1) * HOUR),
            )
            .expect("insert");
        }
        conn.execute_batch("COMMIT").expect("commit");
        let limit = crate::testutil::heap_limit(conn, LIMIT);
        let (from, to) = (ts(BASE), ts(BASE + DAY));
        let texts =
            |reasons: Vec<&String>| -> Vec<String> { reasons.into_iter().cloned().collect() };
        let blocks = raw_blocks_of(conn, G1, s, from, to, MAX)
            .map(|r| (texts(r.blocks.iter().map(|b| &b.reason).collect()), r.more))
            .map_err(|e| e.to_string());
        let of_groups = raw_rows_of_groups(conn, &[G1], from, to, MAX)
            .map(|r| {
                (
                    texts(r.rows.iter().map(|q| &q.block.reason).collect()),
                    r.more,
                )
            })
            .map_err(|e| e.to_string());
        let listed = rows_in(conn, Origin::RawChunk, from, to, MAX)
            .map(|r| (texts(r.rows.iter().map(|q| &q.reason).collect()), r.more))
            .map_err(|e| e.to_string());
        let returned = usize::try_from(rows).expect("rows").min(MAX);
        let each = Ok((vec![want.to_owned(); returned], rows > 4));
        assert_eq!(
            (limit, blocks, of_groups, listed),
            (LIMIT, each.clone(), each.clone(), each),
            "the heap limit set; every reader returned its rows with the reasons not read"
        );
    }

    /// Item 633 (BC-3745): a reason of `MAX_REASON_READ` bytes is read and cut at `REASON_CHARS` characters; one byte
    /// more and it is not read, and reads as its length.
    #[test]
    fn a_reason_is_read_up_to_its_read_length() {
        let dir = TestDir::new("quarantine-reason-read-length");
        let (w, _) = fixture(dir.path(), StagePolicy::default());
        no_flush(&w);
        for (id, len) in [(1, MAX_REASON_READ), (2, MAX_REASON_READ + 1)] {
            w.connection()
                .execute(
                    "INSERT INTO quarantine (ts, origin, origin_id, reason, data) \
                     VALUES (?1, 'proc_block', ?2, ?3, x'')",
                    (BASE + id * HOUR, id, "x".repeat(len)),
                )
                .expect("insert");
        }
        let reasons: Vec<String> = rows_in(
            w.connection(),
            Origin::ProcBlock,
            ts(BASE),
            ts(BASE + DAY),
            16,
        )
        .expect("rows")
        .rows
        .into_iter()
        .map(|q| q.reason)
        .collect();
        assert_eq!(
            reasons,
            [
                "x".repeat(REASON_CHARS),
                format!("reason of {} bytes, not read", MAX_REASON_READ + 1)
            ]
        );
    }

    /// Item 633 (BC-3745): `rows_in` returns at most `max` rows, in time order, and says that more start in the range;
    /// with exactly `max` rows it reads them all. It had no bound, so a damaged or tampered file's rows were all held.
    #[test]
    fn rows_in_reads_up_to_its_bound() {
        let dir = TestDir::new("quarantine-rows-in-bound");
        let (w, _) = fixture(dir.path(), StagePolicy::default());
        no_flush(&w);
        for k in 0..5i64 {
            w.connection()
                .execute(
                    "INSERT INTO quarantine (ts, origin, origin_id, reason, data) \
                     VALUES (?1, 'proc_block', ?2, 'moved', x'')",
                    (BASE + k * HOUR, k),
                )
                .expect("insert");
        }
        let read = |max: usize| {
            let read = rows_in(
                w.connection(),
                Origin::ProcBlock,
                ts(BASE),
                ts(BASE + DAY),
                max,
            )
            .expect("rows");
            let hours: Vec<i64> = read
                .rows
                .iter()
                .map(|q| (q.ts.micros() - BASE) / HOUR)
                .collect();
            (hours, read.more)
        };
        assert_eq!(
            (read(0), read(3), read(5)),
            (
                (Vec::new(), true),
                (vec![0, 1, 2], true),
                (vec![0, 1, 2, 3, 4], false)
            )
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
        let listed = rows_in(
            &conn,
            Origin::RawTicks,
            ts(BASE),
            ts(BASE + DAY),
            usize::MAX,
        )
        .map(|r| r.rows.len())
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

    /// Review 633-tests-2: a row whose start is a real, which only a damaged file holds, is not listed by `rows_in`
    /// but counts against `max`: with `max` 1 the read of that row and a later valid row says that more start in the
    /// range. Skipped uncounted, the cut listing would read as a whole one (528-robustness-1).
    #[test]
    fn a_row_whose_start_is_not_an_integer_counts_against_the_bound_of_rows_in() {
        let dir = TestDir::new("quarantine-rows-in-real-start");
        let (w, _) = fixture(dir.path(), StagePolicy::default());
        no_flush(&w);
        drop(w);
        let path = dir.join("perfy.db");
        loosened(
            &path,
            "quarantine",
            ("reason TEXT NOT NULL", "reason TEXT NOT NULL"),
            &format!(
                "INSERT INTO quarantine (ts, origin, origin_id, reason, data) VALUES \
                 ({}.5, 'proc_block', 1, 'real start', x''), ({}, 'proc_block', 2, 'valid', x'')",
                BASE,
                BASE + HOUR
            ),
        );
        let conn = crate::db::open(&path, crate::db::Access::ReadWrite).expect("open");
        let read = |max: usize| {
            let read =
                rows_in(&conn, Origin::ProcBlock, ts(BASE), ts(BASE + DAY), max).expect("rows");
            let hours: Vec<i64> = read
                .rows
                .iter()
                .map(|q| (q.ts.micros() - BASE) / HOUR)
                .collect();
            (hours, read.more)
        };
        assert_eq!((read(1), read(2)), ((Vec::new(), true), (vec![1], false)));
    }

    /// Review 633-robustness-1 (BC-3745): with SQLite's heap limited to 8 MiB, the readers read quarantine rows
    /// whose series, block end, start, origin or group holds a text of 9 MiB (one column per row, which only a damaged
    /// or tampered file holds: STRICT checks the types only on write) without loading it. A long series or group is
    /// none of the reader's, a long start meets no range and a long origin is none of the origins, as before; a long
    /// end still meets the range and reads as unknown, to the end of the block's day. Each reader loaded such a value
    /// whole for its conditions and copied it into its sorter, and failed out of memory. Alone in a process of its
    /// own: the heap limit is the whole process's.
    #[test]
    fn a_long_text_in_another_column_is_not_read() {
        use crate::inventory::tests::fresh;
        const NAME: &str = "quarantine::tests::a_long_text_in_another_column_is_not_read";
        if !fresh::is_child(NAME) {
            return fresh::run(NAME);
        }
        const G1: GroupId = GroupId(1);
        const LIMIT: i64 = 8 << 20;
        let dir = TestDir::new("quarantine-column-cap");
        let (w, series) = fixture(dir.path(), StagePolicy::default());
        no_flush(&w);
        let s = series[&G1][0];
        drop(w);
        let path = dir.join("perfy.db");
        let at = |hours: i64| BASE + hours * HOUR;
        let big = "printf('%.*c', 9437184, 'x')";
        let rows = [
            format!(
                "({}, 'raw_chunk', 1, 'series', x'', 1, {big}, {})",
                at(0),
                at(1)
            ),
            format!("({}, 'raw_ticks', 2, 'end', x'', 1, NULL, {big})", at(2)),
            format!(
                "({big}, 'raw_chunk', 3, 'start', x'', 1, {}, {})",
                s.0,
                at(5)
            ),
            format!(
                "({}, {big}, 4, 'origin', x'', 1, {}, {})",
                at(6),
                s.0,
                at(7)
            ),
            format!(
                "({}, 'raw_ticks', 5, 'group', x'', {big}, NULL, {})",
                at(8),
                at(9)
            ),
            format!(
                "({}, 'raw_chunk', 6, 'valid', x'', 1, {}, {})",
                at(10),
                s.0,
                at(11)
            ),
        ];
        let inserted = loosened(
            &path,
            "quarantine",
            // STRICT and the origin's CHECK go: the columns keep a text of another length or type as it is.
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
        let conn = crate::db::open(&path, crate::db::Access::ReadWrite).expect("open");
        let limit = crate::testutil::heap_limit(&conn, LIMIT);
        let (from, to) = (ts(BASE), ts(BASE + DAY));
        let hours = |b: &QuarantinedBlock| {
            (
                (b.ts.micros() - BASE) / HOUR,
                (b.end.micros() - BASE) / HOUR,
                b.reason.clone(),
            )
        };
        let blocks = raw_blocks_of(&conn, G1, s, from, to, 16)
            .map(|r| r.blocks.iter().map(hours).collect::<Vec<_>>())
            .map_err(|e| e.to_string());
        let of_groups = raw_rows_of_groups(&conn, &[G1], from, to, 16)
            .map(|r| r.rows.iter().map(|q| hours(&q.block)).collect::<Vec<_>>())
            .map_err(|e| e.to_string());
        let listed = rows_in(&conn, Origin::RawChunk, from, to, 16)
            .map(|r| {
                r.rows
                    .iter()
                    .map(|q| ((q.ts.micros() - BASE) / HOUR, q.reason.clone()))
                    .collect::<Vec<_>>()
            })
            .map_err(|e| e.to_string());
        let read = vec![(2, 24, "end".to_owned()), (10, 11, "valid".to_owned())];
        assert_eq!(
            (limit, inserted, blocks, of_groups, listed),
            (
                LIMIT,
                6,
                Ok(read.clone()),
                Ok(read),
                Ok(vec![(0, "series".to_owned()), (10, "valid".to_owned())])
            )
        );
    }

    /// Item 633 (BC-3745): the sealed-rows test (`holds_sealed_rows`, called by the relabel and the RMSDK repair for
    /// each rewritten series) reads the origin and the time through [`column_data!`]: a TEXT of 9 MiB in either, as a
    /// damaged or tampered file holds it (STRICT checks a type only on write), is not read under a SQLite heap limit
    /// of 8 MiB, and the rows around it are tested as before. The rows before the matching one hold the long
    /// texts, so that a statement that read them fails for lack of memory. In a process of its own, as the heap
    /// limit is the process's.
    #[test]
    fn a_long_text_in_the_time_or_origin_is_not_read_by_the_sealed_rows_test() {
        use crate::inventory::tests::fresh;
        const NAME: &str = "quarantine::tests::a_long_text_in_the_time_or_origin_is_not_read_by_the_sealed_rows_test";
        if !fresh::is_child(NAME) {
            return fresh::run(NAME);
        }
        const LIMIT: i64 = 8 << 20;
        let dir = TestDir::new("quarantine-sealed-rows");
        let (w, _) = fixture(dir.path(), StagePolicy::default());
        no_flush(&w);
        drop(w);
        let path = dir.join("perfy.db");
        let big = "printf('%.*c', 9437184, 'x')";
        let inserted = loosened(
            &path,
            "quarantine",
            // STRICT and the origin's CHECK go: the columns keep a text of another length or type as it is.
            (
                "origin TEXT NOT NULL CHECK (origin IN ('stage', 'raw_ticks', 'raw_chunk', 'rollup', 'proc_block'))",
                "origin TEXT NOT NULL",
            ),
            &format!(
                "INSERT INTO quarantine (ts, origin, origin_id, reason, data) VALUES \
                 ({big}, 'raw_chunk', 1, 'time', x''), ({}, {big}, 2, 'origin', x''), \
                 ({}, 'raw_ticks', 3, 'sealed', x'')",
                BASE + 3 * HOUR,
                BASE + 4 * HOUR
            ),
        );
        let conn = crate::db::open(&path, crate::db::Access::ReadWrite).expect("open");
        let limit = crate::testutil::heap_limit(&conn, LIMIT);
        let held = |from_h: i64, to_h: i64| {
            holds_sealed_rows(&conn, ts(BASE + from_h * HOUR), ts(BASE + to_h * HOUR))
                .map_err(|e| e.to_string())
        };
        assert_eq!(
            (limit, inserted, held(3, 5), held(5, 9)),
            (LIMIT, 3, Ok(true), Ok(false))
        );
    }

    /// Item 635: the search of a chunk's ticks among the records is bounded. A chunk that has none is moved
    /// after a search of the one ticks row stored, and stays when the search may read no record.
    #[test]
    fn the_search_of_a_chunks_ticks_in_the_records_is_bounded() {
        use crate::seal::{encode_block, insert_block};
        const G1: GroupId = GroupId(1);
        let dir = TestDir::new("quarantine-record-search");
        let (w, series) = fixture(dir.path(), StagePolicy::default());
        no_flush(&w);
        let conn = w.connection();
        let s = series[&G1][0];
        let sample = crate::chunk::ChunkSample {
            value: Some(1),
            flags: SampleFlags::NONE,
        };
        for start in [BASE, BASE + 4 * HOUR] {
            let block = encode_block(
                G1,
                ts(start),
                &[ts(start)],
                &std::iter::once((s, vec![sample])).collect(),
            )
            .expect("block");
            insert_block(conn, &block).expect("insert");
        }
        conn.execute("DELETE FROM raw_ticks WHERE block_start = ?1", [BASE])
            .expect("no ticks");
        let id: i64 = conn
            .query_row(
                "SELECT id FROM raw_chunk WHERE block_start = ?1",
                [BASE],
                |r| r.get(0),
            )
            .expect("chunk");
        let row = CorruptRow {
            origin: Origin::RawChunk,
            id,
            ts: ts(BASE),
            reason: CHUNK_WITHOUT_TICKS.to_owned(),
        };
        let moved = |left: usize| {
            let mut search = RecordSearch { left };
            let moved = move_row_within(conn, &row, &mut search).expect("move");
            (matches!(moved, Moved::To(_)), search.left)
        };
        assert_eq!([moved(0), moved(2)], [(false, 0), (true, 1)]);
    }

    /// Item 635: the reasons that join a chunk to its ticks, which the move checks in the records
    /// of both, are told from a key that is not an integer and from the reasons drawn from a blob (the readers'
    /// refusals of a blob over its cap, of a value that is no blob and of a chunk that does not decode).
    #[test]
    fn the_reasons_that_join_a_chunk_to_its_ticks_are_told_from_the_others() {
        let undecodable = crate::chunk::decode_chunk(&[0xff, 0x00, 0xff])
            .err()
            .map(|e| e.to_string())
            .expect("an undecodable chunk");
        let reasons = [
            crate::typed::NOT_INTEGER.to_owned(),
            CHUNK_WITHOUT_TICKS.to_owned(),
            count_mismatch(239, 240),
            crate::chunk::TOO_LONG.to_string(),
            crate::chunk::stored(rusqlite::types::ValueRef::Null)
                .err()
                .map(|e| e.to_string())
                .expect("no blob"),
            undecodable,
            "samples for ticks".to_owned(),
        ];
        let joined: Vec<bool> = reasons.iter().map(|r| joins_ticks(r)).collect();
        assert_eq!(joined, [false, true, true, false, false, false, false]);
    }
}
