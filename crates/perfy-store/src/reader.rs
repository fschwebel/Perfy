//! Raw reader: the samples of one series over `[from, to)`, from the sealed blocks in the database followed
//! by the open block (storage.md §11).
//!
//! One point per tick of the series' sample group in the range: the dequantized SI value (`None` for an
//! invalid sample, or a tick at which the series has no sample) and the sample's flags. Sealed blocks are
//! found by their UTC block start; the open block only holds ticks after every sealed one, so the result is
//! strictly increasing in time. The writer passes its open block; a reader without one (another
//! connection) sees the sealed part only, or rebuilds the writer's open block from the committed stage rows
//! ([`open_block_from_stage`]). A sealed row that fails to decode is skipped (its block reads as a gap) and
//! reported, so that the writer can move it to quarantine ([`crate::writer::Writer::quarantine`]).
//! [`latest`] finds the latest sample of a series without a scan, from the open block or from the
//! series' committed last tick (`series.last_ts`).

use crate::catalogue;
use crate::chunk::{ChunkError, ChunkSample, decode_chunk};
use crate::open_block::{OpenBlock, SeriesInfo};
use crate::quarantine::{CorruptRow, Origin};
use crate::seal::{self, BLOCK_DAY_US, block_start};
use crate::ticks::{TicksError, decode_ticks};
use perfy_model::frame::{GroupId, SampleFlags};
use perfy_model::identity::SeriesId;
use perfy_model::time::Timestamp;
use perfy_model::units::Resolution;
use rusqlite::{Connection, OptionalExtension};
use std::fmt;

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

/// One sealed block of a series as stored.
struct BlockRows {
    start: i64,
    ticks_id: i64,
    /// The row's `tick_count`, checked against the decoded ticks (T4-F06).
    tick_count: i64,
    ticks_blob: Vec<u8>,
    chunk: Option<(i64, Vec<u8>)>,
}

/// Decodes one sealed block of a series (a missing chunk means every sample is invalid); a row that fails
/// to decode is returned as corrupt.
fn decode_block(block: &BlockRows) -> Result<(Vec<Timestamp>, Vec<ChunkSample>), CorruptRow> {
    let corrupt = |origin, id, reason: String| CorruptRow {
        origin,
        id,
        ts: Timestamp::from_micros(block.start),
        reason,
    };
    let ticks = decode_ticks(&block.ticks_blob)
        .map_err(|e: TicksError| corrupt(Origin::RawTicks, block.ticks_id, e.to_string()))?;
    if i64::try_from(ticks.len()).ok() != Some(block.tick_count) {
        return Err(corrupt(
            Origin::RawTicks,
            block.ticks_id,
            format!(
                "{} ticks for a row of {} ticks",
                ticks.len(),
                block.tick_count
            ),
        ));
    }
    let samples = match &block.chunk {
        Some((id, blob)) => {
            let samples = decode_chunk(blob)
                .map_err(|e: ChunkError| corrupt(Origin::RawChunk, *id, e.to_string()))?;
            if samples.len() != ticks.len() {
                return Err(corrupt(
                    Origin::RawChunk,
                    *id,
                    format!("{} samples for {} ticks", samples.len(), ticks.len()),
                ));
            }
            samples
        }
        None => vec![INVALID; ticks.len()],
    };
    Ok((ticks, samples))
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
    // Every block (4 h, daily, or a day compacted into one block) starts at or after the UTC day of
    // the first tick it holds. BOUND (BC-975): the blocks of a group do not overlap, so a block followed by
    // another one starting at or before `from` ends before the range and is not decoded (a one-hour read of a
    // 1 Hz series decoded up to six 4 h blocks); this holds for 4 h and compacted day blocks alike.
    let lowest = block_start(from, BLOCK_DAY_US);
    let blocks: Vec<BlockRows> = if in_open_block {
        Vec::new()
    } else {
        let mut st = conn.prepare(
            "SELECT t.block_start, t.id, t.data, c.id, c.data, t.tick_count FROM raw_ticks t \
             LEFT JOIN raw_chunk c ON c.series = ?1 AND c.block_start = t.block_start \
             WHERE t.sample_group = ?2 AND t.block_start >= ?3 AND t.block_start < ?4 \
             AND NOT EXISTS (SELECT 1 FROM raw_ticks n WHERE n.sample_group = t.sample_group \
             AND n.block_start > t.block_start AND n.block_start <= ?5) \
             ORDER BY t.block_start",
        )?;
        st.query_map(
            (
                i64::from(series.0),
                i64::from(group.0),
                lowest.micros(),
                to.micros(),
                from.micros(),
            ),
            |r| {
                let chunk_id: Option<i64> = r.get(3)?;
                let chunk_blob: Option<Vec<u8>> = r.get(4)?;
                Ok(BlockRows {
                    start: r.get(0)?,
                    ticks_id: r.get(1)?,
                    tick_count: r.get(5)?,
                    ticks_blob: r.get(2)?,
                    chunk: chunk_id.zip(chunk_blob),
                })
            },
        )?
        .collect::<Result<_, _>>()?
    };
    for block in &blocks {
        crate::interrupt::check()?;
        let (ticks, samples) = match decode_block(block) {
            Ok(decoded) => decoded,
            Err(row) => {
                read.corrupt.push(row);
                continue;
            }
        };
        read.points.extend(
            ticks
                .into_iter()
                .zip(samples)
                .filter(|(t, _)| *t >= from && *t < to),
        );
    }
    push_open_samples(&mut read.points, open, series, group, from, to);
    Ok(read)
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
    let mut st = conn.prepare("SELECT data FROM stage ORDER BY id")?;
    let mut rows = st.query([])?;
    while let Some(row) = rows.next()? {
        let blob: Vec<u8> = row.get(0)?;
        if replay
            .block
            .replay_stage_row(&blob, |g| marks.get(&g).copied())
            .is_err()
        {
            replay.skipped += 1;
        }
    }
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::{
        BASE, DAY, HOUR, Oracle, SECOND, desc, fixture, frame, random_frame, ts,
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
}

#[cfg(test)]
#[path = "reader_replay_tests.rs"]
mod replay_tests;
