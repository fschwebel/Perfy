//! Sealing: the samples of one sample group over one UTC block become one `raw_ticks` row (the group's
//! ticks blob) and one `raw_chunk` row per series (chunk blob, valid count, min, max).
//!
//! Blocks are aligned on UTC: 4 h blocks for groups sampled at least every 1.4 s, daily blocks for slower
//! groups (storage.md §6). Rows are inserted with `ON CONFLICT DO NOTHING`, so re-running a seal changes
//! nothing. The caller (the writer) runs the inserts, the group's sealed-until mark in `job_state` and the
//! deletion of the stage rows the seal covers in one transaction; stage rows still needed by another group
//! stay, and replay skips every tick before the group's sealed-until mark, so a sealed sample is never
//! restored into the open block.

use crate::chunk::{ChunkError, ChunkSample, encode_chunk};
use crate::open_block::Columns;
use crate::ticks::{TicksError, encode_ticks};
use perfy_model::frame::{GroupId, SampleFlags};
use perfy_model::time::Timestamp;
use rusqlite::{Connection, OptionalExtension};

/// Four hours in microseconds: the block of groups sampled at least every 1.4 s.
pub const BLOCK_4H_US: i64 = 4 * 3600 * 1_000_000;
/// One day in microseconds: the block of slower groups.
pub const BLOCK_DAY_US: i64 = 24 * 3600 * 1_000_000;
/// Groups with a period above this seal daily.
pub const DAILY_ABOVE_PERIOD_US: i64 = 1_400_000;

/// The block span of a group with this sampling period.
pub fn block_span_us(period_us: i64) -> i64 {
    if period_us > DAILY_ABOVE_PERIOD_US {
        BLOCK_DAY_US
    } else {
        BLOCK_4H_US
    }
}

/// The start of the block (of `span_us`, aligned on the UTC epoch) that contains `t`; within the first,
/// partial block of the `i64` range it is the oldest representable time (BC-66: never an overflow panic).
pub fn block_start(t: Timestamp, span_us: i64) -> Timestamp {
    Timestamp::from_micros(t.micros().saturating_sub(t.micros().rem_euclid(span_us)))
}

/// The `job_state` name holding a group's sealed-until mark.
pub fn sealed_until_key(group: GroupId) -> String {
    format!("seal/{}", group.0)
}

/// A group's sealed-until mark: every tick before it is sealed (and refused if it arrives again).
pub fn sealed_until(conn: &Connection, group: GroupId) -> rusqlite::Result<Option<Timestamp>> {
    conn.query_row(
        "SELECT done_until FROM job_state WHERE name = ?1",
        [sealed_until_key(group)],
        |r| r.get(0).map(Timestamp::from_micros),
    )
    .optional()
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SealError {
    Ticks(TicksError),
    Chunk(ChunkError),
    /// A column does not have one sample per tick.
    Misaligned,
    /// The columns are not in strictly increasing series id order (a series given twice).
    SeriesOrder,
}

impl std::fmt::Display for SealError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            SealError::Ticks(e) => write!(f, "{e}"),
            SealError::Chunk(e) => write!(f, "{e}"),
            SealError::Misaligned => f.write_str("a column does not have one sample per tick"),
            SealError::SeriesOrder => {
                f.write_str("columns not in strictly increasing series order")
            }
        }
    }
}

impl std::error::Error for SealError {}

/// The encoded rows of one sealed block.
#[derive(Debug, Clone, PartialEq)]
pub struct SealedBlock {
    pub group: GroupId,
    pub block_start: Timestamp,
    pub tick_count: usize,
    pub ticks_blob: Vec<u8>,
    pub chunks: Vec<SealedChunk>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct SealedChunk {
    pub series: perfy_model::identity::SeriesId,
    pub valid_count: usize,
    pub min: Option<i64>,
    pub max: Option<i64>,
    pub blob: Vec<u8>,
}

const UNSET: ChunkSample = ChunkSample {
    value: None,
    flags: SampleFlags::NONE,
};

/// Encodes one block. Series whose samples are all invalid and unflagged get no chunk: a missing chunk
/// reads as invalid samples.
pub fn encode_block(
    group: GroupId,
    block_start: Timestamp,
    ticks: &[Timestamp],
    columns: &Columns,
) -> Result<SealedBlock, SealError> {
    encode_block_from(
        group,
        block_start,
        ticks,
        columns.iter().map(|(id, c)| (*id, c.as_slice())),
    )
}

/// [`encode_block`] over columns given one at a time, in strictly increasing series id (refused otherwise),
/// so that only one column needs to be decoded at a time (V5: the memory of a seal or a day compaction stays
/// bounded by one column, not the whole block).
pub fn encode_block_from<S: AsRef<[ChunkSample]>>(
    group: GroupId,
    block_start: Timestamp,
    ticks: &[Timestamp],
    columns: impl IntoIterator<Item = (perfy_model::identity::SeriesId, S)>,
) -> Result<SealedBlock, SealError> {
    let ticks_blob = encode_ticks(ticks).map_err(SealError::Ticks)?;
    let mut chunks = Vec::new();
    let mut previous = None;
    for (series, samples) in columns {
        let samples = samples.as_ref();
        if samples.len() != ticks.len() {
            return Err(SealError::Misaligned);
        }
        // A series given twice would get two chunks, and the insert would keep the first (CR-R5-F02).
        if previous.is_some_and(|p| p >= series) {
            return Err(SealError::SeriesOrder);
        }
        previous = Some(series);
        if samples.iter().all(|s| *s == UNSET) {
            continue;
        }
        // IMPLAUSIBLE samples (DEC-125) are stored in the blob but not counted, as in the rollups (R27-F03).
        let values = samples.iter().filter_map(ChunkSample::usable);
        let (valid_count, min, max) = values.fold((0usize, None, None), |(n, lo, hi), v| {
            (
                n + 1,
                Some(lo.map_or(v, |l: i64| l.min(v))),
                Some(hi.map_or(v, |h: i64| h.max(v))),
            )
        });
        chunks.push(SealedChunk {
            series,
            valid_count,
            min,
            max,
            blob: encode_chunk(samples).map_err(SealError::Chunk)?,
        });
    }
    Ok(SealedBlock {
        group,
        block_start,
        tick_count: ticks.len(),
        ticks_blob,
        chunks,
    })
}

/// Inserts the rows of a sealed block; rows that already exist are left as they are.
pub fn insert_block(conn: &Connection, block: &SealedBlock) -> rusqlite::Result<()> {
    conn.execute(
        "INSERT INTO raw_ticks (sample_group, block_start, tick_count, data) VALUES (?1, ?2, ?3, ?4) \
         ON CONFLICT (sample_group, block_start) DO NOTHING",
        (
            i64::from(block.group.0),
            block.block_start.micros(),
            block.tick_count as i64,
            &block.ticks_blob,
        ),
    )?;
    let mut insert = conn.prepare(
        "INSERT INTO raw_chunk (series, block_start, valid_count, min_value, max_value, data) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6) ON CONFLICT (series, block_start) DO NOTHING",
    )?;
    for c in &block.chunks {
        insert.execute((
            i64::from(c.series.0),
            block.block_start.micros(),
            c.valid_count as i64,
            c.min,
            c.max,
            &c.blob,
        ))?;
    }
    Ok(())
}

/// The process blob of one group and block (storage.md §7), written by the same seal transaction.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SealedProcs {
    pub group: GroupId,
    pub block_start: Timestamp,
    pub tick_count: usize,
    pub row_count: usize,
    pub blob: Vec<u8>,
}

/// Inserts a process blob; a row that already exists is left as it is.
pub fn insert_procs(conn: &Connection, procs: &SealedProcs) -> rusqlite::Result<()> {
    conn.execute(
        "INSERT INTO proc_block (sample_group, block_start, tick_count, row_count, data) \
         VALUES (?1, ?2, ?3, ?4, ?5) ON CONFLICT (sample_group, block_start) DO NOTHING",
        (
            i64::from(procs.group.0),
            procs.block_start.micros(),
            procs.tick_count as i64,
            procs.row_count as i64,
            &procs.blob,
        ),
    )?;
    Ok(())
}

/// Raises a group's sealed-until mark (never lowers it).
pub fn set_sealed_until(
    conn: &Connection,
    group: GroupId,
    until: Timestamp,
) -> rusqlite::Result<()> {
    conn.execute(
        "INSERT INTO job_state (name, done_until) VALUES (?1, ?2) \
         ON CONFLICT (name) DO UPDATE SET done_until = max(done_until, excluded.done_until)",
        (sealed_until_key(group), until.micros()),
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chunk::decode_chunk;
    use crate::db::{Access, open};
    use crate::ticks::decode_ticks;
    use perfy_model::identity::SeriesId;
    use perfy_testkit::TestDir;

    #[test]
    fn blocks_are_aligned_on_utc() {
        assert_eq!(block_span_us(1_000_000), BLOCK_4H_US);
        assert_eq!(block_span_us(1_400_000), BLOCK_4H_US);
        assert_eq!(block_span_us(2_000_000), BLOCK_DAY_US);
        let t = Timestamp::from_micros(BLOCK_4H_US * 3 + 17);
        assert_eq!(
            block_start(t, BLOCK_4H_US),
            Timestamp::from_micros(BLOCK_4H_US * 3)
        );
        // Before the epoch, the block still starts at or before the tick.
        let before = Timestamp::from_micros(-1);
        assert_eq!(
            block_start(before, BLOCK_DAY_US),
            Timestamp::from_micros(-BLOCK_DAY_US)
        );
    }

    fn sample(v: Option<i64>) -> ChunkSample {
        ChunkSample {
            value: v,
            flags: SampleFlags::NONE,
        }
    }

    fn table_dump(conn: &Connection) -> Vec<String> {
        let mut out = Vec::new();
        for sql in [
            "SELECT id, sample_group, block_start, tick_count, hex(data) FROM raw_ticks ORDER BY id",
            "SELECT id, series, block_start, valid_count, min_value, max_value, hex(data) \
             FROM raw_chunk ORDER BY id",
        ] {
            let mut st = conn.prepare(sql).expect("prepare");
            let n = st.column_count();
            let rows = st
                .query_map([], |r| {
                    (0..n)
                        .map(|i| {
                            r.get::<_, rusqlite::types::Value>(i)
                                .map(|v| format!("{v:?}"))
                        })
                        .collect::<Result<Vec<_>, _>>()
                        .map(|v| v.join("|"))
                })
                .expect("query")
                .collect::<Result<Vec<_>, _>>()
                .expect("rows");
            out.extend(rows);
        }
        out
    }

    #[test]
    fn re_running_a_seal_changes_nothing() {
        let dir = TestDir::new("seal-rerun");
        let conn = open(&dir.join("perfy.db"), Access::ReadWrite).expect("open");
        conn.execute_batch(
            "INSERT INTO sample_group (id, name, period_us) VALUES (1, 'g', 1000000);
             INSERT INTO metric (id, name, unit, kind) VALUES (1, 'm', 1, 1);
             INSERT INTO entity (id, stable_key, first_seen, last_seen) VALUES (1, 'cpu/pkg0', 0, 0);
             INSERT INTO series (id, metric, entity, source, sample_group, scale) VALUES (1, 1, 1, 'a', 1, 1.0);
             INSERT INTO series (id, metric, entity, source, sample_group, scale) VALUES (2, 1, 1, 'b', 1, 1.0);
             INSERT INTO series (id, metric, entity, source, sample_group, scale) VALUES (3, 1, 1, 'c', 1, 1.0);",
        )
        .expect("catalogue");
        let ticks: Vec<Timestamp> = (0..4)
            .map(|i| Timestamp::from_micros(i * 1_000_000))
            .collect();
        let mut columns = Columns::new();
        columns.insert(
            SeriesId(1),
            vec![
                sample(Some(5)),
                sample(None),
                sample(Some(-2)),
                sample(Some(9)),
            ],
        );
        columns.insert(SeriesId(2), vec![sample(None); 4]);
        columns.insert(
            SeriesId(3),
            vec![
                ChunkSample {
                    value: None,
                    flags: SampleFlags::STALE,
                };
                4
            ],
        );
        let block =
            encode_block(GroupId(1), Timestamp::from_micros(0), &ticks, &columns).expect("encode");
        assert_eq!(
            block.chunks.iter().map(|c| c.series).collect::<Vec<_>>(),
            [SeriesId(1), SeriesId(3)],
            "an all-invalid unflagged series gets no chunk"
        );
        let c = &block.chunks[0];
        assert_eq!((c.valid_count, c.min, c.max), (3, Some(-2), Some(9)));
        // DEC-125 (R27-F03): an IMPLAUSIBLE sample stays in the blob but not in the count, minimum or maximum.
        let mut flagged = columns.clone();
        flagged.insert(
            SeriesId(1),
            vec![
                sample(Some(4)),
                ChunkSample {
                    value: Some(65_535),
                    flags: SampleFlags::IMPLAUSIBLE,
                },
                sample(Some(-2)),
                sample(None),
            ],
        );
        let b =
            encode_block(GroupId(1), Timestamp::from_micros(0), &ticks, &flagged).expect("encode");
        let f = &b.chunks[0];
        assert_eq!((f.valid_count, f.min, f.max), (2, Some(-2), Some(4)));
        assert_eq!(
            decode_chunk(&f.blob).expect("decode")[1].value,
            Some(65_535),
            "kept in the blob"
        );
        insert_block(&conn, &block).expect("first seal");
        let first = table_dump(&conn);
        assert_eq!(first.len(), 3);
        insert_block(&conn, &block).expect("second seal");
        assert_eq!(table_dump(&conn), first);
        // Even a different encoding of the same block leaves the first rows in place.
        let mut other = block.clone();
        other.chunks[0].blob = crate::chunk::encode_chunk(&[sample(Some(1))]).expect("chunk");
        insert_block(&conn, &other).expect("third seal");
        assert_eq!(table_dump(&conn), first);
        let stored: Vec<u8> = conn
            .query_row("SELECT data FROM raw_chunk WHERE series = 1", [], |r| {
                r.get(0)
            })
            .expect("chunk");
        assert_eq!(
            decode_chunk(&stored).expect("decode"),
            columns[&SeriesId(1)]
        );
        let stored: Vec<u8> = conn
            .query_row("SELECT data FROM raw_ticks", [], |r| r.get(0))
            .expect("ticks");
        assert_eq!(decode_ticks(&stored).expect("decode"), ticks);
    }

    #[test]
    fn the_sealed_until_mark_never_moves_back() {
        let dir = TestDir::new("seal-mark");
        let conn = open(&dir.join("perfy.db"), Access::ReadWrite).expect("open");
        assert_eq!(sealed_until(&conn, GroupId(4)).expect("read"), None);
        set_sealed_until(&conn, GroupId(4), Timestamp::from_micros(50)).expect("set");
        set_sealed_until(&conn, GroupId(4), Timestamp::from_micros(20)).expect("lower");
        assert_eq!(
            sealed_until(&conn, GroupId(4)).expect("read"),
            Some(Timestamp::from_micros(50))
        );
    }

    /// CR-R5-F02 (BC-153): a series given twice or out of id order is refused (before, the second chunk of
    /// the same series was encoded and then ignored by the insert's ON CONFLICT DO NOTHING).
    #[test]
    fn series_out_of_order_are_refused() {
        let ticks = [Timestamp::from_micros(0)];
        for ids in [[1, 1], [2, 1]] {
            let columns = ids.map(|id| (SeriesId(id), vec![sample(Some(1))]));
            assert_eq!(
                encode_block_from(GroupId(1), Timestamp::from_micros(0), &ticks, columns),
                Err(SealError::SeriesOrder),
                "{ids:?}"
            );
        }
    }

    #[test]
    fn misaligned_columns_are_refused() {
        let mut columns = Columns::new();
        columns.insert(SeriesId(1), vec![sample(Some(1))]);
        assert_eq!(
            encode_block(GroupId(1), Timestamp::from_micros(0), &[], &columns),
            Err(SealError::Misaligned)
        );
    }
}
