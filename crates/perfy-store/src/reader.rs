//! Raw reader: the samples of one series over `[from, to)`, from the sealed blocks in the database followed
//! by the open block (storage.md §11).
//!
//! One point per tick of the series' sample group in the range: the dequantized SI value (`None` for an
//! invalid sample, or a tick at which the series has no sample) and the sample's flags. Sealed blocks are
//! found by their UTC block start; the open block only holds ticks after every sealed one, so the result is
//! strictly increasing in time. The writer passes its open block; a reader without one (another
//! connection) sees the sealed part only, or rebuilds the writer's open block from the committed stage rows
//! ([`open_block_from_stage`]). A sealed row that fails to decode is skipped (its block reads as a gap) and
//! reported, so that the writer can move it to quarantine ([`crate::writer::Writer::quarantine`]); so is a row
//! whose blob is longer than its kind's cap (`ticks::MAX_BLOB`, `chunk::MAX_BLOB`), which is refused unread (item
//! 518, BC-3327).
//! [`latest`] finds the latest sample of a series without a scan, from the open block or from the
//! series' committed last tick (`series.last_ts`).

use crate::bytes::DecodeError;
use crate::catalogue;
use crate::chunk::{ChunkError, ChunkSample, chunk_data, decode_chunk};
use crate::kept_blocks::{DecodedBlocks, KeptColumn, KeptTicks};
use crate::open_block::{OpenBlock, SeriesInfo};
use crate::quarantine::{CorruptRow, Origin};
use crate::seal::{self, BLOCK_DAY_US, block_start};
use crate::stage_rows::StageData;
use crate::ticks::{TicksError, decode_ticks, ticks_data};
use perfy_model::frame::{GroupId, SampleFlags};
use perfy_model::identity::SeriesId;
use perfy_model::time::Timestamp;
use perfy_model::units::Resolution;
use rusqlite::{Connection, OptionalExtension};
use std::collections::VecDeque;
use std::fmt;
use std::sync::Arc;

/// One sample of a series.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RawPoint {
    pub ts: Timestamp,
    /// SI value; `None` when the sample is invalid. An IMPLAUSIBLE sample keeps the value it read (DEC-125):
    /// analyses use [`RawPoint::usable`].
    pub value: Option<f64>,
    pub flags: SampleFlags,
}

impl RawPoint {
    /// The value analytics, comparisons and advice may use: none for an IMPLAUSIBLE sample (DEC-125).
    pub fn usable(&self) -> Option<f64> {
        self.flags.usable(self.value)
    }
}

/// The result of a read.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct RawRead {
    pub points: Vec<RawPoint>,
    /// Sealed rows that failed to decode; their blocks are missing from `points`.
    pub corrupt: Vec<CorruptRow>,
}

#[derive(Debug)]
pub enum ReadError {
    Sqlite(rusqlite::Error),
    UnknownSeries(SeriesId),
    /// A stored series scale that is not a positive number.
    BadScale(SeriesId),
}

impl fmt::Display for ReadError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ReadError::Sqlite(e) => write!(f, "SQLite: {e}"),
            ReadError::UnknownSeries(s) => write!(f, "series {} does not exist", s.0),
            ReadError::BadScale(s) => write!(f, "series {} has an invalid scale", s.0),
        }
    }
}

impl ReadError {
    /// The SQLite error it wraps (`None`: another error; BC-2987).
    pub fn sqlite(&self) -> Option<&rusqlite::Error> {
        match self {
            ReadError::Sqlite(e) => Some(e),
            ReadError::UnknownSeries(_) | ReadError::BadScale(_) => None,
        }
    }
}

impl std::error::Error for ReadError {}

impl From<rusqlite::Error> for ReadError {
    fn from(e: rusqlite::Error) -> Self {
        ReadError::Sqlite(e)
    }
}

const INVALID: ChunkSample = ChunkSample {
    value: None,
    flags: SampleFlags::NONE,
};

fn point(ts: Timestamp, sample: ChunkSample, resolution: Resolution) -> RawPoint {
    RawPoint {
        ts,
        value: sample.value.map(|q| resolution.dequantize(q)),
        flags: sample.flags,
    }
}

/// The ticks of one fetched block: the row's bytes, the kept ticks when the row holds their bytes, or why the row's
/// blob was refused unread (item 518: longer than `ticks::MAX_BLOB`, or no blob).
enum TicksRow {
    Bytes(Vec<u8>),
    Kept(Arc<KeptTicks>),
    Refused(DecodeError),
}

/// The chunk of one fetched block: none (every sample is invalid), the row's id and bytes, the kept column when the
/// row holds its bytes, or the row's id and why its blob was refused unread (item 518: longer than
/// `chunk::MAX_BLOB`, or no blob).
enum ChunkRow {
    Missing,
    Bytes(i64, Vec<u8>),
    Kept(KeptColumn),
    Refused(i64, DecodeError),
}

/// One sealed block of a series as fetched.
struct BlockRows {
    start: i64,
    ticks_id: i64,
    /// The row's `tick_count`, checked against the decoded ticks (T4-F06).
    tick_count: i64,
    ticks: TicksRow,
    chunk: ChunkRow,
}

/// The ticks of the ticks row `id` of the sealed block that starts at `start`, checked against the row's
/// `tick_count` (T4-F06); a row that fails, or whose blob a capped read refused (`blob` is its reason, item 518), is
/// returned as corrupt.
pub(crate) fn decode_ticks_row(
    start: i64,
    id: i64,
    tick_count: i64,
    blob: Result<&[u8], &DecodeError>,
) -> Result<Vec<Timestamp>, CorruptRow> {
    let corrupt = |reason: String| CorruptRow {
        origin: Origin::RawTicks,
        id,
        ts: Timestamp::from_micros(start),
        reason,
    };
    let blob = blob.map_err(|e| corrupt(e.to_string()))?;
    let decoded = decode_ticks(blob).map_err(|e: TicksError| corrupt(e.to_string()))?;
    if i64::try_from(decoded.len()).ok() != Some(tick_count) {
        return Err(corrupt(format!(
            "{} ticks for a row of {} ticks",
            decoded.len(),
            tick_count
        )));
    }
    Ok(decoded)
}

/// The samples of the chunk row `id` of the sealed block that starts at `start` and holds `ticks` ticks; a row that
/// fails to decode, holds another number of samples or whose blob a capped read refused (`blob` is its reason, item
/// 518) is returned as corrupt.
pub(crate) fn decode_chunk_row(
    start: i64,
    id: i64,
    blob: Result<&[u8], &DecodeError>,
    ticks: usize,
) -> Result<Vec<ChunkSample>, CorruptRow> {
    let corrupt = |reason: String| CorruptRow {
        origin: Origin::RawChunk,
        id,
        ts: Timestamp::from_micros(start),
        reason,
    };
    let blob = blob.map_err(|e| corrupt(e.to_string()))?;
    let samples = decode_chunk(blob).map_err(|e: ChunkError| corrupt(e.to_string()))?;
    if samples.len() != ticks {
        return Err(corrupt(crate::quarantine::count_mismatch(
            samples.len(),
            ticks,
        )));
    }
    Ok(samples)
}

/// Decodes one sealed block of a series, or takes it from the kept blocks, and appends its samples of
/// `[from, to)` to `points`; with `kept`, a block decoded here is kept in `columns` when it fits. A missing chunk
/// means every sample is invalid; a row that fails to decode is returned as corrupt and nothing of it is kept.
fn decode_block(
    block: BlockRows,
    group: GroupId,
    (from, to): (Timestamp, Timestamp),
    mut kept: Option<&mut DecodedBlocks>,
    columns: &mut Vec<KeptColumn>,
    points: &mut Vec<(Timestamp, ChunkSample)>,
) -> Result<(), CorruptRow> {
    let ticks: Arc<KeptTicks> = match block.ticks {
        TicksRow::Kept(t) => t,
        TicksRow::Refused(e) => {
            return decode_ticks_row(block.start, block.ticks_id, block.tick_count, Err(&e))
                .map(|_| ());
        }
        TicksRow::Bytes(blob) => {
            if let Some(k) = kept.as_deref_mut() {
                k.count_decode();
            }
            let decoded =
                decode_ticks_row(block.start, block.ticks_id, block.tick_count, Ok(&blob))?;
            let t = KeptTicks {
                blob,
                tick_count: block.tick_count,
                ticks: decoded,
            };
            match kept.as_deref_mut() {
                Some(k) => k.keep_ticks(group, block.start, t),
                None => Arc::new(t),
            }
        }
    };
    // The decoded ticks are strictly increasing, so the range's ticks are one run of them.
    let first = ticks.ticks.partition_point(|t| *t < from);
    let end = ticks.ticks.partition_point(|t| *t < to).max(first);
    let range = ticks.ticks.get(first..end).unwrap_or_default();
    match block.chunk {
        ChunkRow::Missing => points.extend(range.iter().map(|t| (*t, INVALID))),
        ChunkRow::Kept(column) => {
            points.extend(range.iter().copied().zip(column.samples.iter_from(first)));
            columns.push(column);
        }
        ChunkRow::Refused(id, e) => {
            decode_chunk_row(block.start, id, Err(&e), ticks.ticks.len())?;
        }
        ChunkRow::Bytes(id, blob) => {
            if let Some(k) = kept.as_deref_mut() {
                k.count_decode();
            }
            let samples = decode_chunk_row(block.start, id, Ok(&blob), ticks.ticks.len())?;
            points.extend(
                range
                    .iter()
                    .copied()
                    .zip(samples.get(first..end).unwrap_or_default().iter().copied()),
            );
            if let Some(k) = kept
                && k.holds_ticks(group, block.start, &ticks)
                && let Some(column) = k.column(block.start, Arc::clone(&ticks), blob, &samples)
            {
                columns.push(column);
            }
        }
    }
    Ok(())
}

/// What the reader needs to know about a series.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SeriesMeta {
    pub group: GroupId,
    pub resolution: Resolution,
    pub period_us: i64,
}

/// Looks up a series' group, resolution and sampling period.
pub fn series_meta(conn: &Connection, series: SeriesId) -> Result<SeriesMeta, ReadError> {
    let (group, scale, period_us): (i64, f64, i64) = conn
        .query_row(
            "SELECT s.sample_group, s.scale, g.period_us FROM series s \
             JOIN sample_group g ON g.id = s.sample_group WHERE s.id = ?1",
            [i64::from(series.0)],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()?
        .ok_or(ReadError::UnknownSeries(series))?;
    let resolution = Resolution::new(scale).ok_or(ReadError::BadScale(series))?;
    let group = GroupId(u16::try_from(group).map_err(|_| ReadError::UnknownSeries(series))?);
    Ok(SeriesMeta {
        group,
        resolution,
        period_us,
    })
}

/// The stored samples of a series (quantized), one per tick of its group.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct SampleRead {
    pub points: Vec<(Timestamp, ChunkSample)>,
    /// Sealed rows that failed to decode; their blocks are missing from `points`.
    pub corrupt: Vec<CorruptRow>,
}

/// Reads the stored samples of `series` over `[from, to)` without dequantizing them.
pub fn read_samples(
    conn: &Connection,
    open: Option<&OpenBlock>,
    series: SeriesId,
    from: Timestamp,
    to: Timestamp,
) -> Result<(SeriesMeta, SampleRead), ReadError> {
    // R2-F03: each series read and each block decode starts with the job's interrupt check.
    crate::interrupt::check()?;
    let meta = series_meta(conn, series)?;
    let read = read_samples_of(conn, open, series, &meta, from, to)?;
    Ok((meta, read))
}

/// [`read_samples`] for a caller that holds the series' [`SeriesMeta`] (one statement less per series).
pub(crate) fn read_samples_of(
    conn: &Connection,
    open: Option<&OpenBlock>,
    series: SeriesId,
    meta: &SeriesMeta,
    from: Timestamp,
    to: Timestamp,
) -> Result<SampleRead, ReadError> {
    read_samples_with(conn, open, series, meta, from, to, None)
}

/// [`read_samples_of`], with the decoded sealed blocks kept in `kept` between reads (item 260,
/// [`DecodedBlocks`]): a block whose rows hold the bytes of a kept block is not decoded again, and the result is
/// the same.
pub(crate) fn read_samples_with(
    conn: &Connection,
    open: Option<&OpenBlock>,
    series: SeriesId,
    meta: &SeriesMeta,
    from: Timestamp,
    to: Timestamp,
    mut kept: Option<&mut DecodedBlocks>,
) -> Result<SampleRead, ReadError> {
    crate::interrupt::check()?;
    let group = meta.group;
    let mut read = SampleRead::default();
    if from >= to {
        return Ok(read);
    }
    let open_group = open.and_then(|b| b.group(group));
    // The open block holds only ticks after every sealed one of its group, so a range that starts at or after
    // its first tick holds no sealed tick: the day's last sealed block is neither fetched nor decoded (a chart
    // that follows the last minutes read and dropped one 4 h block per series and request).
    let in_open_block =
        open_group.is_some_and(|(ticks, _)| ticks.first().is_some_and(|t| *t <= from));
    if !in_open_block {
        // Item 260: the series' columns of its last read are taken while this read runs, and the read always
        // ends with `put_columns`, also when it fails.
        // In the order of their blocks, as the read fetches them: the next one is found at the front.
        let mut taken: VecDeque<KeptColumn> = kept
            .as_deref_mut()
            .map(|k| k.take_columns(series))
            .unwrap_or_default()
            .into();
        let mut columns: Vec<KeptColumn> = Vec::new();
        let mut touched: Vec<(GroupId, i64)> = Vec::new();
        let sealed = read_sealed(
            conn,
            (series, group),
            (from, to),
            kept.as_deref_mut(),
            &mut taken,
            (&mut columns, &mut touched),
            &mut read,
        );
        if let Some(k) = kept {
            k.put_columns(series, columns, &touched);
        }
        sealed?;
    }
    push_open_samples(&mut read.points, open, series, group, from, to);
    Ok(read)
}

/// The sealed blocks of `series` (of `group`) that can overlap `[from, to)`, appended to `read`; with `kept`, a
/// block whose rows hold the bytes of a kept one (its ticks, or the column in `taken`) is not copied out of the
/// row and not decoded, and the blocks this read keeps are added to `columns` (`touched`: the blocks fetched).
///
/// BOUND (item 543, BC-3496): each block is decoded as it is fetched, so the read holds the rows of one block at a
/// time (at most `ticks::MAX_BLOB` and `chunk::MAX_BLOB`, 19.2 MB) besides its decoded samples, where it held every
/// row of its range before decoding them (about 115 MB for a day of 4 h blocks at the caps).
fn read_sealed(
    conn: &Connection,
    (series, group): (SeriesId, GroupId),
    (from, to): (Timestamp, Timestamp),
    mut kept: Option<&mut DecodedBlocks>,
    taken: &mut VecDeque<KeptColumn>,
    (columns, touched): (&mut Vec<KeptColumn>, &mut Vec<(GroupId, i64)>),
    read: &mut SampleRead,
) -> Result<(), ReadError> {
    // Every block (4 h, daily, or a day compacted into one block) starts at or after the UTC day of
    // the first tick it holds. BOUND (BC-975): the blocks of a group do not overlap, so a block followed by
    // another one starting at or before `from` ends before the range and is not decoded (a one-hour read of a
    // 1 Hz series decoded up to six 4 h blocks); this holds for 4 h and compacted day blocks alike.
    let lowest = block_start(from, BLOCK_DAY_US);
    // Item 518 (BC-3327): each blob through its size cap, so a longer one is refused unread.
    let mut st = conn.prepare(concat!(
        "SELECT t.block_start, t.id, ",
        ticks_data!("t.data"),
        ", c.id, ",
        chunk_data!("c.data"),
        ", t.tick_count FROM raw_ticks t \
         LEFT JOIN raw_chunk c ON c.series = ?1 AND c.block_start = t.block_start \
         WHERE t.sample_group = ?2 AND t.block_start >= ?3 AND t.block_start < ?4 \
         AND NOT EXISTS (SELECT 1 FROM raw_ticks n WHERE n.sample_group = t.sample_group \
         AND n.block_start > t.block_start AND n.block_start <= ?5) \
         ORDER BY t.block_start"
    ))?;
    let mut rows = st.query((
        i64::from(series.0),
        i64::from(group.0),
        lowest.micros(),
        to.micros(),
        from.micros(),
    ))?;
    while let Some(r) = rows.next()? {
        let (block, _held) = match block_rows(r, (group, from), kept.as_deref(), taken)? {
            Ok(rows) => rows,
            Err(row) => {
                read.corrupt.push(row);
                continue;
            }
        };
        crate::interrupt::check()?;
        touched.push((group, block.start));
        if let Err(row) = decode_block(
            block,
            group,
            (from, to),
            kept.as_deref_mut(),
            columns,
            &mut read.points,
        ) {
            read.corrupt.push(row);
        }
    }
    Ok(())
}

/// A ticks row's tick count: the stored one, or the number of its ticks when the stored one is not an integer, which
/// only a damaged file holds (item 635): the ticks are whole, and the count is only a check of them. 0 when they do
/// not decode, which their own read reports.
pub(crate) fn tick_count_of(stored: Option<i64>, ticks: Option<&[u8]>) -> i64 {
    stored
        .or_else(|| {
            let ticks = crate::ticks::decode_ticks(ticks?).ok()?;
            i64::try_from(ticks.len()).ok()
        })
        .unwrap_or(0)
}

/// The rows of one block as [`read_sealed`]'s statement returns them, copied out of the row unless they hold the
/// bytes of a kept block (`known`; a kept column is taken out of `taken`), with the bytes copied
/// ([`crate::capped::Held`]). Item 635 (BC-3804): a ticks row whose block start is not an integer is its corrupt row
/// (`Err`), which the read leaves out and the daily job moves to quarantine; read with `get::<i64>`, it failed the
/// whole read, the rollup of its day on every daily run, and with it the raw retention. A tick count that is not an
/// integer is taken from the ticks ([`tick_count_of`]).
fn block_rows(
    r: &rusqlite::Row<'_>,
    (group, from): (GroupId, Timestamp),
    known: Option<&DecodedBlocks>,
    taken: &mut VecDeque<KeptColumn>,
) -> rusqlite::Result<Result<(BlockRows, crate::capped::Held), CorruptRow>> {
    let mut held = crate::capped::Held::default();
    let ticks_id: i64 = r.get(1)?;
    let Some(start) = crate::typed::integer_at(r, 0)? else {
        return Ok(Err(crate::typed::not_integer(
            Origin::RawTicks,
            ticks_id,
            crate::typed::integer_at(r, 0)?,
            from,
        )));
    };
    let ticks_blob = crate::ticks::stored(r.get_ref(2)?);
    let tick_count = tick_count_of(
        crate::typed::integer_at(r, 5)?,
        ticks_blob.as_ref().ok().copied(),
    );
    let same_ticks = ticks_blob
        .as_ref()
        .ok()
        .and_then(|b| known.and_then(|k| k.same_ticks(group, start, b, tick_count)))
        .map(Arc::clone);
    let chunk_id: Option<i64> = r.get(3)?;
    let chunk = match chunk_id {
        None => ChunkRow::Missing,
        Some(id) => match crate::chunk::stored(r.get_ref(4)?) {
            Err(e) => ChunkRow::Refused(id, e),
            Ok(bytes) => {
                // The kept column is used only with the kept ticks it was checked against.
                let same = same_ticks.as_ref().and_then(|t| {
                    taken.iter().position(|c| {
                        c.start == start && Arc::ptr_eq(&c.ticks, t) && c.chunk == bytes
                    })
                });
                match same.and_then(|i| taken.remove(i)) {
                    Some(column) => ChunkRow::Kept(column),
                    None => {
                        held.add(bytes.len());
                        ChunkRow::Bytes(id, bytes.to_vec())
                    }
                }
            }
        },
    };
    let ticks = match (same_ticks, ticks_blob) {
        (Some(t), _) => TicksRow::Kept(t),
        (None, Ok(bytes)) => {
            held.add(bytes.len());
            TicksRow::Bytes(bytes.to_vec())
        }
        (None, Err(e)) => TicksRow::Refused(e),
    };
    Ok(Ok((
        BlockRows {
            start,
            ticks_id,
            tick_count,
            ticks,
            chunk,
        },
        held,
    )))
}

/// Appends the open block's samples of `series` over `[from, to)`: one per tick of its group there.
fn push_open_samples(
    points: &mut Vec<(Timestamp, ChunkSample)>,
    open: Option<&OpenBlock>,
    series: SeriesId,
    group: GroupId,
    from: Timestamp,
    to: Timestamp,
) {
    if let Some((ticks, columns)) = open.and_then(|b| b.group(group)) {
        let first = ticks.partition_point(|t| *t < from);
        let end = ticks.partition_point(|t| *t < to);
        let mut column = columns.get(&series).map(|c| c.iter_from(first));
        for t in ticks.iter().take(end).skip(first) {
            let sample = column.as_mut().and_then(Iterator::next).unwrap_or(INVALID);
            points.push((*t, sample));
        }
    }
}

/// The open block's samples of `series` over `[from, to)`, without a look at the sealed blocks: for a range
/// that starts at or after the group's sealed-until mark, which holds no sealed tick.
pub(crate) fn read_open_samples(
    open: Option<&OpenBlock>,
    series: SeriesId,
    meta: &SeriesMeta,
    from: Timestamp,
    to: Timestamp,
) -> Vec<(Timestamp, ChunkSample)> {
    let mut points = Vec::new();
    if from < to {
        push_open_samples(&mut points, open, series, meta.group, from, to);
    }
    points
}

/// The writer's open block as a reader rebuilds it.
#[derive(Debug, Default)]
pub struct StageReplay {
    /// Every committed sample that is not sealed, as `Writer::resume` restores it.
    pub block: OpenBlock,
    /// Stage rows that could not be replayed (the writer moves them to quarantine when it next starts).
    pub skipped: usize,
}

/// Rebuilds the writer's open block from the committed stage rows, exactly as `Writer::resume` replays
/// them (in id order, skipping each group's ticks before its sealed-until mark), without writing: a
/// reader on another connection then sees what the writer has committed, up to its last stage commit.
pub fn open_block_from_stage(conn: &Connection) -> Result<StageReplay, ReadError> {
    let mut replay = StageReplay::default();
    let series: Vec<(SeriesId, i64, f64)> = {
        let mut st = conn.prepare("SELECT id, sample_group, scale FROM series ORDER BY id")?;
        st.query_map([], |r| Ok((SeriesId(r.get(0)?), r.get(1)?, r.get(2)?)))?
            .collect::<Result<_, _>>()?
    };
    for (id, group, scale) in series {
        let resolution = Resolution::new(scale).ok_or(ReadError::BadScale(id))?;
        let group = u16::try_from(group).map_err(|_| ReadError::UnknownSeries(id))?;
        replay.block.register(
            id,
            SeriesInfo {
                group: GroupId(group),
                resolution,
            },
        );
    }
    let mut marks = std::collections::BTreeMap::new();
    let groups: Vec<i64> = {
        let mut st = conn.prepare("SELECT id FROM sample_group ORDER BY id")?;
        st.query_map([], |r| r.get(0))?.collect::<Result<_, _>>()?
    };
    for group in groups {
        let Ok(group) = u16::try_from(group).map(GroupId) else {
            continue;
        };
        marks.insert(group, seal::sealed_until(conn, group)?);
    }
    let StageReplay { block, skipped } = &mut replay;
    crate::stage_rows::for_each(conn, None, |row| {
        // Item 635 (BC-3426): data that is no blob is a row that does not replay (the writer moves it to quarantine
        // at its next start), where `get::<Vec<u8>>` failed every rebuild of the open block until then.
        let replayed = match row.data {
            StageData::Blob(blob) => block
                .replay_stage_row(blob, |g| marks.get(&g).copied())
                .is_ok(),
            StageData::NoBlob | StageData::Unreadable(_) => false,
        };
        if !replayed {
            *skipped += 1;
        }
    })?;
    Ok(replay)
}

/// A sample that is invalid and unflagged: the series had no sample at that tick.
fn is_unset(sample: &ChunkSample) -> bool {
    *sample == INVALID
}

/// The latest sample of `series` that is valid or flagged: the last one in the open block if it holds
/// one, else the one at the series' committed last tick (`series.last_ts`), read from its sealed block.
/// No scan: at most one block is decoded. `points` is empty when the series has no such sample (or its
/// block failed to decode, reported in `corrupt`).
pub fn latest(
    conn: &Connection,
    open: Option<&OpenBlock>,
    series: SeriesId,
) -> Result<RawRead, ReadError> {
    let meta = series_meta(conn, series)?;
    if let Some((ticks, columns)) = open.and_then(|b| b.group(meta.group))
        && let Some(column) = columns.get(&series)
        && let Some((i, sample)) = column.last_set()
        && let Some(t) = ticks.get(i)
    {
        return Ok(RawRead {
            points: vec![point(*t, sample, meta.resolution)],
            corrupt: Vec::new(),
        });
    }
    let span = catalogue::series_span(conn, series).map_err(|e| match e {
        catalogue::CatalogueError::Db(crate::db::DbError::Sqlite(e)) => ReadError::Sqlite(e),
        _ => ReadError::UnknownSeries(series),
    })?;
    let Some(last) = span.last else {
        return Ok(RawRead::default());
    };
    let end = last.checked_add_micros(1).unwrap_or(last);
    let (meta, read) = read_samples(conn, None, series, last, end)?;
    Ok(RawRead {
        points: read
            .points
            .into_iter()
            .filter(|(_, s)| !is_unset(s))
            .map(|(t, s)| point(t, s, meta.resolution))
            .collect(),
        corrupt: read.corrupt,
    })
}

/// Reads `series` over `[from, to)`.
pub fn read_series(
    conn: &Connection,
    open: Option<&OpenBlock>,
    series: SeriesId,
    from: Timestamp,
    to: Timestamp,
) -> Result<RawRead, ReadError> {
    let (meta, read) = read_samples(conn, open, series, from, to)?;
    Ok(RawRead {
        points: read
            .points
            .into_iter()
            .map(|(t, s)| point(t, s, meta.resolution))
            .collect(),
        corrupt: read.corrupt,
    })
}

/// [`read_series`], keeping the decoded sealed blocks in `kept` for the next reads (item 260, [`DecodedBlocks`]):
/// the same result, without decoding again a block whose rows did not change.
pub fn read_series_kept(
    conn: &Connection,
    open: Option<&OpenBlock>,
    series: SeriesId,
    from: Timestamp,
    to: Timestamp,
    kept: &mut DecodedBlocks,
) -> Result<RawRead, ReadError> {
    crate::interrupt::check()?;
    let meta = series_meta(conn, series)?;
    let read = read_samples_with(conn, open, series, &meta, from, to, Some(kept))?;
    Ok(RawRead {
        points: read
            .points
            .into_iter()
            .map(|(t, s)| point(t, s, meta.resolution))
            .collect(),
        corrupt: read.corrupt,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::kept_blocks::DecodedBlocks;
    use crate::testutil::{
        BASE, DAY, HOUR, Oracle, SECOND, desc, fixture, frame, no_flush, random_frame, ts,
    };
    use crate::writer::{StagePolicy, Writer};
    use perfy_testkit::{TestDir, check};
    use std::collections::BTreeMap;

    const G1: GroupId = GroupId(1);

    fn read(w: &Writer, s: SeriesId, from: i64, to: i64) -> Vec<RawPoint> {
        let read = read_series(w.connection(), Some(w.block()), s, ts(from), ts(to)).expect("read");
        assert!(read.corrupt.is_empty());
        read.points
    }

    /// BOUND (BC-975): a read decodes only the sealed blocks that can overlap its range: with every sealed tick
    /// block of the 1 Hz group made corrupt, a one-hour read at 09:30 reports only the 08:00 block, not the
    /// blocks of 00:00 and 04:00 of the same day; a read in a gap after the last block still reads that block.
    #[test]
    fn a_read_decodes_only_the_blocks_that_can_overlap_it() {
        let dir = TestDir::new("reader-overlap");
        let (mut w, series) = fixture(dir.path(), StagePolicy::default());
        no_flush(&w);
        let s = series[&G1][0];
        // One tick per hour from 00:00 to 12:00: the 4 h blocks 00:00, 04:00 and 08:00 are sealed.
        for h in 0..13 {
            w.accept(&frame(
                G1,
                BASE + h * HOUR,
                &[(s, Some(1.0), SampleFlags::NONE)],
            ))
            .expect("accept");
        }
        w.connection()
            .execute("UPDATE raw_ticks SET tick_count = tick_count + 1", [])
            .expect("update");
        let starts = |from: i64, to: i64| -> Vec<i64> {
            let read = read_series(w.connection(), None, s, ts(from), ts(to)).expect("read");
            read.corrupt.iter().map(|c| c.ts.micros() - BASE).collect()
        };
        let half = 30 * 60 * SECOND;
        assert_eq!(
            starts(BASE + 9 * HOUR + half, BASE + 10 * HOUR + half),
            [8 * HOUR]
        );
        assert_eq!(
            starts(BASE + 3 * HOUR, BASE + 5 * HOUR),
            [0, 4 * HOUR],
            "a range across a boundary reads both blocks"
        );
    }

    /// BOUND-FOLLOW (BC-975): the block skip keeps every tick a read covers next to a gap and on a block end.
    /// Ticks every hour from 00:00 to 07:00, then 20:00: the blocks 00:00 and 04:00 are sealed and the last one
    /// is followed by a 12 h gap. A read that starts in the last sealed block and ends in the gap gets its ticks,
    /// a read inside the gap gets none, and a read starting on the end of the 00:00 block (04:00) gets the ticks
    /// of 04:00 onwards without decoding the 00:00 block.
    #[test]
    fn a_read_next_to_a_gap_or_on_a_block_end_keeps_every_tick_it_covers() {
        let dir = TestDir::new("reader-gap");
        let (mut w, series) = fixture(dir.path(), StagePolicy::default());
        no_flush(&w);
        let s = series[&G1][0];
        for h in (0..8).chain([20]) {
            w.accept(&frame(
                G1,
                BASE + h * HOUR,
                &[(s, Some(h as f64), SampleFlags::NONE)],
            ))
            .expect("accept");
        }
        let hours = |from: i64, to: i64| -> Vec<i64> {
            read_series(
                w.connection(),
                None,
                s,
                ts(BASE + from * HOUR),
                ts(BASE + to * HOUR),
            )
            .expect("read")
            .points
            .iter()
            .map(|p| (p.ts.micros() - BASE) / HOUR)
            .collect()
        };
        assert_eq!(hours(6, 10), [6, 7], "from the last block into the gap");
        assert_eq!(hours(9, 12), [0_i64; 0], "inside the gap");
        assert_eq!(hours(4, 6), [4, 5], "on the end of the 00:00 block");
        assert_eq!(hours(3, 5), [3, 4], "across the boundary");
        w.connection()
            .execute("UPDATE raw_ticks SET tick_count = tick_count + 1", [])
            .expect("update");
        let read = read_series(
            w.connection(),
            None,
            s,
            ts(BASE + 4 * HOUR),
            ts(BASE + 5 * HOUR),
        )
        .expect("read");
        let starts: Vec<i64> = read.corrupt.iter().map(|c| c.ts.micros() - BASE).collect();
        assert_eq!(
            starts,
            [4 * HOUR],
            "the 00:00 block ends where the read starts"
        );
    }

    /// A read that starts inside the open block fetches no sealed block. Ticks every hour from 00:00 to 10:00: the
    /// blocks 00:00 and 04:00 are sealed, 08:00 to 10:00 are in the open block. With every sealed ticks row made
    /// corrupt, a read from the open block's first tick on reports none of them and returns the open ticks; a read
    /// that starts one microsecond earlier still reads the day's last sealed block.
    #[test]
    fn a_read_inside_the_open_block_fetches_no_sealed_block() {
        let dir = TestDir::new("reader-open-only");
        let (mut w, series) = fixture(dir.path(), StagePolicy::default());
        no_flush(&w);
        let s = series[&G1][0];
        for h in 0..11 {
            w.accept(&frame(
                G1,
                BASE + h * HOUR,
                &[(s, Some(h as f64), SampleFlags::NONE)],
            ))
            .expect("accept");
        }
        w.connection()
            .execute("UPDATE raw_ticks SET tick_count = tick_count + 1", [])
            .expect("update");
        let read = |from: i64, to: i64| -> (Vec<i64>, Vec<i64>) {
            let read = read_series(
                w.connection(),
                Some(w.block()),
                s,
                ts(BASE + from),
                ts(BASE + to),
            )
            .expect("read");
            (
                read.points
                    .iter()
                    .map(|p| (p.ts.micros() - BASE) / HOUR)
                    .collect(),
                read.corrupt.iter().map(|c| c.ts.micros() - BASE).collect(),
            )
        };
        assert_eq!(
            read(8 * HOUR, 11 * HOUR),
            (vec![8, 9, 10], vec![]),
            "from the open block's first tick"
        );
        assert_eq!(
            read(9 * HOUR + 1, 10 * HOUR + 1),
            (vec![10], vec![]),
            "later in the open block"
        );
        assert_eq!(
            read(8 * HOUR - 1, 11 * HOUR),
            (vec![8, 9, 10], vec![4 * HOUR]),
            "one microsecond before the open block, the last sealed block is read"
        );
    }

    /// T4-F06 (BC-793): a sealed tick block whose decoded ticks differ from its row's `tick_count` is reported
    /// corrupt, and none of its samples is read.
    #[test]
    fn a_tick_block_that_disagrees_with_its_count_is_reported_corrupt() {
        let dir = TestDir::new("reader-tick-count");
        let (mut w, series) = fixture(dir.path(), StagePolicy::default());
        no_flush(&w);
        let s = series[&G1][0];
        let boundary = BASE + 4 * HOUR;
        for i in -3..1 {
            let t = boundary + i * SECOND;
            w.accept(&frame(G1, t, &[(s, Some(1.0), SampleFlags::NONE)]))
                .expect("accept");
        }
        w.connection()
            .execute("UPDATE raw_ticks SET tick_count = tick_count + 1", [])
            .expect("update");
        let read = read_series(w.connection(), None, s, ts(BASE), ts(boundary)).expect("read");
        assert_eq!(
            (read.points.len(), read.corrupt.len()),
            (0, 1),
            "{:?}",
            read.corrupt
        );
    }

    #[test]
    fn a_read_across_a_seal_boundary_joins_sealed_and_open_samples() {
        let dir = TestDir::new("reader-boundary");
        let (mut w, series) = fixture(dir.path(), StagePolicy::default());
        no_flush(&w);
        let s = series[&G1][0];
        let boundary = BASE + 4 * HOUR;
        for i in -3..3 {
            let value = (i != 1).then_some(i as f64);
            let flags = if i == -1 {
                SampleFlags::LATE
            } else {
                SampleFlags::NONE
            };
            w.accept(&frame(G1, boundary + i * SECOND, &[(s, value, flags)]))
                .expect("accept");
        }
        let points = read(&w, s, boundary - 2 * SECOND, boundary + 3 * SECOND);
        let expected: Vec<RawPoint> = (-2..3)
            .map(|i| RawPoint {
                ts: ts(boundary + i * SECOND),
                value: (i != 1).then_some(i as f64),
                flags: if i == -1 {
                    SampleFlags::LATE
                } else {
                    SampleFlags::NONE
                },
            })
            .collect();
        assert_eq!(points, expected);
        // Without the open block, only the sealed part is visible.
        let sealed =
            read_series(w.connection(), None, s, ts(BASE), ts(boundary + HOUR)).expect("read");
        assert_eq!(sealed.points.len(), 3);
        assert!(read(&w, s, boundary, boundary).is_empty());
        assert!(matches!(
            read_series(w.connection(), None, SeriesId(999), ts(0), ts(1)),
            Err(ReadError::UnknownSeries(SeriesId(999)))
        ));
    }

    #[test]
    fn values_are_dequantized_with_the_series_resolution() {
        let dir = TestDir::new("reader-scale");
        let (mut w, _) = fixture(dir.path(), StagePolicy::default());
        no_flush(&w);
        let s = w
            .register_series(&desc("temp.fine", 0.1), G1, ts(BASE))
            .expect("series");
        w.accept(&frame(G1, BASE, &[(s, Some(42.04), SampleFlags::NONE)]))
            .expect("accept");
        w.accept(&frame(
            G1,
            BASE + DAY,
            &[(s, Some(-3.0), SampleFlags::NONE)],
        ))
        .expect("accept");
        let values: Vec<_> = read(&w, s, BASE, BASE + 2 * DAY)
            .into_iter()
            .map(|p| p.value.map(|v| (v * 10.0).round() as i64))
            .collect();
        assert_eq!(values, [Some(420), Some(-30)]);
    }

    /// A corrupt chunk or ticks row is skipped and reported; the writer moves it to quarantine with an
    /// event, and the other blocks stay readable.
    #[test]
    fn corrupt_sealed_rows_are_skipped_reported_and_quarantined() {
        let dir = TestDir::new("reader-corrupt");
        let (mut w, series) = fixture(dir.path(), StagePolicy::default());
        no_flush(&w);
        let (s, other) = (series[&G1][0], series[&G1][1]);
        for block in 0..3 {
            let t = BASE + block * 4 * HOUR;
            w.accept(&frame(
                G1,
                t,
                &[
                    (s, Some(block as f64), SampleFlags::NONE),
                    (other, Some(5.0), SampleFlags::NONE),
                ],
            ))
            .expect("accept");
        }
        let conn = w.connection();
        let flip = "UPDATE {table} SET data = CAST(substr(data, 1, length(data) - 1) || x'00' AS BLOB) \
         WHERE block_start = ?1";
        conn.execute(
            &format!("{flip} AND series = ?2").replace("{table}", "raw_chunk"),
            (BASE, i64::from(s.0)),
        )
        .expect("corrupt a chunk");
        conn.execute(&flip.replace("{table}", "raw_ticks"), [BASE + 4 * HOUR])
            .expect("corrupt a ticks row");
        let first = read_series(w.connection(), Some(w.block()), s, ts(BASE), ts(BASE + DAY))
            .expect("read");
        assert_eq!(
            first.points.iter().map(|p| p.value).collect::<Vec<_>>(),
            [Some(2.0)],
            "only the intact block (here the open one) is read"
        );
        assert_eq!(
            first.corrupt.iter().map(|c| c.origin).collect::<Vec<_>>(),
            [Origin::RawChunk, Origin::RawTicks]
        );
        assert_eq!(w.quarantine(&first.corrupt).expect("quarantine"), 2);
        assert_eq!(
            w.quarantine(&first.corrupt).expect("again"),
            0,
            "already moved"
        );
        let again = read_series(w.connection(), Some(w.block()), s, ts(BASE), ts(BASE + DAY))
            .expect("read");
        assert!(again.corrupt.is_empty());
        assert_eq!(
            again.points.len(),
            2,
            "block 0 now reads as invalid samples"
        );
        assert_eq!(again.points[0].value, None);
        let other_points = read(&w, other, BASE, BASE + DAY);
        assert_eq!(
            other_points.iter().map(|p| p.value).collect::<Vec<_>>(),
            [Some(5.0), Some(5.0)],
            "the other series keeps block 0; block 1 lost its ticks"
        );
        let (n, events): (i64, i64) = w
            .connection()
            .query_row(
                "SELECT (SELECT count(*) FROM quarantine), (SELECT count(*) FROM event WHERE kind = 3)",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .expect("count");
        assert_eq!((n, events), (2, 2));
    }

    /// Random frames over three groups with seals and restarts; random ranges read back equal the naive
    /// oracle (every tick of the group in the range, invalid where the series has no sample).
    #[test]
    fn reads_equal_the_oracle() {
        check("reader-oracle", 24, |rng, case| {
            let dir = TestDir::new("reader-oracle");
            let policy = StagePolicy::default();
            let (mut w, series) = fixture(dir.path(), policy);
            no_flush(&w);
            let mut oracle = Oracle::default();
            let mut clock: BTreeMap<GroupId, i64> = BTreeMap::new();
            let start = BASE + 4 * HOUR - rng.range_i64(0, 300) * SECOND;
            for _ in 0..300 {
                let (g, period) = crate::testutil::GROUPS[rng.below(3) as usize];
                let group = GroupId(g);
                let last = clock.entry(group).or_insert(start);
                *last += if rng.chance(0.02) {
                    rng.range_i64(1, 30) * HOUR
                } else {
                    period
                };
                let f = random_frame(rng, group, *last, &series[&group]);
                oracle.accept(&f);
                w.accept(&f).map_err(|e| e.to_string())?;
                if rng.chance(0.02) {
                    w.stage().map_err(|e| e.to_string())?;
                    drop(w);
                    w = fixture(dir.path(), policy).0;
                    no_flush(&w);
                }
            }
            let end = clock.values().copied().max().unwrap_or(start) + HOUR;
            for _ in 0..40 {
                let (g, _) = crate::testutil::GROUPS[rng.below(3) as usize];
                let group = GroupId(g);
                let s = series[&group][rng.below(series[&group].len() as u64) as usize];
                let a = rng.range_i64(start - HOUR, end);
                let b = if rng.chance(0.2) {
                    rng.range_i64(start - HOUR, end)
                } else {
                    a + rng.range_i64(0, 6 * HOUR)
                };
                let expected: Vec<RawPoint> = oracle
                    .data
                    .get(&group)
                    .map(|ticks| {
                        ticks
                            .iter()
                            .filter(|(t, _)| t.micros() >= a && t.micros() < b)
                            .map(|(t, samples)| {
                                let sample = samples.get(&s).copied().unwrap_or(INVALID);
                                RawPoint {
                                    ts: *t,
                                    value: sample.value.map(|q| q as f64),
                                    flags: sample.flags,
                                }
                            })
                            .collect()
                    })
                    .unwrap_or_default();
                let actual = read_series(w.connection(), Some(w.block()), s, ts(a), ts(b))
                    .map_err(|e| e.to_string())?
                    .points;
                if actual != expected {
                    return Err(format!(
                        "case {case}: series {} over [{a}, {b}): {} points, expected {}",
                        s.0,
                        actual.len(),
                        expected.len()
                    ));
                }
            }
            Ok(())
        });
    }

    /// Item 260 (P-F20): reads that keep their decoded blocks give what reads that decode give: random stores
    /// over three groups, reads that move forward in slices and jump at random, with a small or a large budget;
    /// between reads the stored rows change (a chunk spoiled or deleted, a ticks row spoiled or given another tick
    /// count, the day compacted), and every result (points and corrupt rows) equals a read without kept blocks. The
    /// bytes kept never pass the budget.
    #[test]
    fn kept_reads_equal_reads_as_the_rows_change() {
        check("reader-kept", 24, |rng, case| {
            let dir = TestDir::new("reader-kept");
            let (mut w, series) = fixture(dir.path(), StagePolicy::default());
            no_flush(&w);
            let start = BASE;
            let mut clock: BTreeMap<GroupId, i64> = BTreeMap::new();
            for _ in 0..600 {
                let (g, period) = crate::testutil::GROUPS[rng.below(3) as usize];
                let group = GroupId(g);
                let last = clock.entry(group).or_insert(start);
                *last += if rng.chance(0.01) {
                    rng.range_i64(1, 6) * HOUR
                } else {
                    period * rng.range_i64(1, 120)
                };
                let f = random_frame(rng, group, *last, &series[&group]);
                w.accept(&f).map_err(|e| e.to_string())?;
            }
            let end = clock.values().copied().max().unwrap_or(start) + HOUR;
            w.seal_due(ts(end + 2 * DAY)).map_err(|e| e.to_string())?;
            let budget = if rng.chance(0.5) {
                1 << 30
            } else {
                rng.range_i64(0, 4000) as usize
            };
            let mut kept = DecodedBlocks::new(budget);
            let all: Vec<SeriesId> = series.values().flatten().copied().collect();
            let mut from = start - HOUR;
            for step in 0..120 {
                if rng.chance(0.05) {
                    let conn = w.connection();
                    let (table, sql) = [
                        (
                            "raw_chunk",
                            "UPDATE raw_chunk SET data = CAST(substr(data, 1, length(data) - 1) || x'00' AS BLOB) \
                             WHERE id = ?1",
                        ),
                        ("raw_chunk", "DELETE FROM raw_chunk WHERE id = ?1"),
                        (
                            "raw_ticks",
                            "UPDATE raw_ticks SET data = CAST(substr(data, 1, length(data) - 1) || x'00' AS BLOB) \
                             WHERE id = ?1",
                        ),
                        // The same ticks blob with another count (BC-3413: the count is part of the identity).
                        (
                            "raw_ticks",
                            "UPDATE raw_ticks SET tick_count = tick_count + 1 WHERE id = ?1",
                        ),
                    ][rng.below(4) as usize];
                    if rng.chance(0.3) {
                        // A compaction that meets a spoiled row may refuse the day: the rows stay as they are.
                        let _ =
                            crate::compact::compact_days(conn, ts(end + 2 * DAY), ts(BASE - DAY));
                    } else {
                        let ids: Vec<i64> = conn
                            .prepare(&format!("SELECT id FROM {table} ORDER BY id"))
                            .and_then(|mut st| st.query_map([], |r| r.get(0))?.collect())
                            .map_err(|e| e.to_string())?;
                        if !ids.is_empty() {
                            let id = ids[rng.below(ids.len() as u64) as usize];
                            conn.execute(sql, [id]).map_err(|e| e.to_string())?;
                        }
                    }
                }
                let s = all[rng.below(all.len() as u64) as usize];
                let (a, b) = if rng.chance(0.1) {
                    let a = rng.range_i64(start - HOUR, end);
                    (a, a + rng.range_i64(0, 6 * HOUR))
                } else {
                    if s == all[0] || rng.chance(0.2) {
                        from += 30 * 60 * SECOND;
                    }
                    (from, from + 30 * 60 * SECOND)
                };
                let expected = read_series(w.connection(), None, s, ts(a), ts(b))
                    .map_err(|e| e.to_string())?;
                let actual = read_series_kept(w.connection(), None, s, ts(a), ts(b), &mut kept)
                    .map_err(|e| e.to_string())?;
                if actual != expected {
                    return Err(format!(
                        "case {case}, step {step}: series {} over [{a}, {b}): {} points and {} corrupt, \
                         expected {} and {}",
                        s.0,
                        actual.points.len(),
                        actual.corrupt.len(),
                        expected.points.len(),
                        expected.corrupt.len()
                    ));
                }
                if kept.bytes() > budget || kept.peak_bytes() > budget {
                    return Err(format!(
                        "case {case}: {} bytes kept for a budget of {budget}",
                        kept.peak_bytes()
                    ));
                }
            }
            Ok(())
        });
    }

    /// Item 260: a 4 h block read in eight 30-minute slices is decoded once (its ticks and its chunk), not eight
    /// times; with a budget of 0 nothing is kept and each slice decodes it.
    #[test]
    fn a_block_read_in_slices_is_decoded_once() {
        let dir = TestDir::new("reader-kept-once");
        let (mut w, series) = fixture(dir.path(), StagePolicy::default());
        no_flush(&w);
        let s = series[&G1][0];
        for i in 0..(4 * 3600 + 1) {
            w.accept(&frame(
                G1,
                BASE + i * SECOND,
                &[(s, Some((i % 7) as f64), SampleFlags::NONE)],
            ))
            .expect("accept");
        }
        w.seal_due(ts(BASE + DAY)).expect("seal");
        let decodes = |budget: usize| {
            let mut kept = DecodedBlocks::new(budget);
            let mut points = 0;
            for k in 0..8 {
                let a = BASE + k * 30 * 60 * SECOND;
                points += read_series_kept(
                    w.connection(),
                    None,
                    s,
                    ts(a),
                    ts(a + 30 * 60 * SECOND),
                    &mut kept,
                )
                .expect("read")
                .points
                .len();
            }
            (points, kept.decodes(), kept.bytes() > 0)
        };
        assert_eq!(
            (decodes(1 << 30), decodes(0)),
            ((14_400, 2, true), (14_400, 16, false))
        );
    }

    /// Item 506 (BC-3415): once the budget is full, a read packs no column it cannot keep. A 4 h block of three
    /// series read through a budget that holds its ticks and the first series' column: the first read packs and
    /// keeps that column, the next two decode their chunks for their reads only, without packing them, and every
    /// read gives the points of a read without kept blocks.
    #[test]
    fn a_column_that_cannot_fit_is_not_packed() {
        let dir = TestDir::new("reader-kept-full");
        let (mut w, series) = fixture(dir.path(), StagePolicy::default());
        no_flush(&w);
        let ids = &series[&G1];
        for i in 0..(4 * 3600 + 1) {
            let samples: Vec<(SeriesId, Option<f64>, SampleFlags)> = ids
                .iter()
                .zip(1i64..)
                .map(|(s, k)| (*s, Some(((i * k) % 7) as f64), SampleFlags::NONE))
                .collect();
            w.accept(&frame(G1, BASE + i * SECOND, &samples))
                .expect("accept");
        }
        w.seal_due(ts(BASE + DAY)).expect("seal");
        let read = |kept: &mut DecodedBlocks, s: SeriesId| {
            read_series_kept(w.connection(), None, s, ts(BASE), ts(BASE + HOUR), kept)
                .expect("read")
        };
        // The bytes of the block's ticks and of the first series' column.
        let mut sized = DecodedBlocks::new(1 << 30);
        read(&mut sized, ids[0]);
        let mut full = DecodedBlocks::new(sized.bytes());
        let mut same = true;
        for s in ids {
            let plain =
                read_series(w.connection(), None, *s, ts(BASE), ts(BASE + HOUR)).expect("read");
            same &= read(&mut full, *s) == plain;
        }
        assert_eq!(
            (same, full.packed(), full.decodes(), full.bytes()),
            (true, 1, 4, sized.bytes())
        );
    }
}

#[cfg(test)]
#[path = "reader_replay_tests.rs"]
mod replay_tests;
