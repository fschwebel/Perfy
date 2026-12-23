//! Relabel after a classifier change (RELABEL, DEC-153; analytics.md §11.3, storage.md §10): the store side.
//!
//! The collector's relabel worker finds the sealed blocks of the `labels` group that hold seconds of an older
//! classifier version ([`pending_blocks`]), reads what it needs of one ([`read_label_block`], [`label_chunk`]),
//! computes the new labels from the stored measurements, builds the block's new chunks ([`patch_chunk`]) and hands
//! a [`Rewrite`] to the writer thread, which applies it in one transaction ([`apply`], through
//! `Writer::relabel_block`): the block's `label.*` chunks, the spans of their series, the episodes and workload
//! sessions that start at its relabelled seconds (those of an older version, and those of the current version that
//! a row of the rewrite replaces: [`delete_replaced_rows`]), the day's label rollups and the numeric rollups of the
//! day's label series when the daily job already wrote them, and the `relabel/kept/*` row of a block that keeps
//! older seconds. The block's ticks row is never rewritten: it must still be the one the worker read, so a block
//! compacted or deleted meanwhile is left as it is ([`Applied::Stale`]) and planned again.
//!
//! No schema change: the stored data is the cursor. A block is pending while the minimum of its `label.version`
//! chunk is below the version, or its version chunk counts fewer valid samples than its `label.state` chunk, unless
//! a `job_state` row `relabel/kept/<block start µs>/<tick count>` records it as kept for that version (seconds
//! whose inputs are gone keep their older labels).
//!
//! Decoding is bounded and never panics: a row that does not decode is an error for its block, never a crash
//! (AGENTS.md §15). A blob longer than its kind's cap (`ticks::MAX_BLOB`, `chunk::MAX_BLOB`), or a value that is no
//! blob, is refused unread as a row that does not decode, [`RelabelError::Corrupt`] (item 518, BC-3327), so that the
//! worker records its block as kept, as for any row of the block that does not decode; a refused `label.version`
//! chunk is known by its row and length ([`ChunkRead::Refused`]), with which that record applies (N3R-F04).

use crate::bytes::DecodeError;
use crate::capped::CappedBlob;
use crate::catalogue::{self, CatalogueError, SeriesSpan};
use crate::chunk::{ChunkSample, chunk_data, decode_chunk, encode_chunk};
use crate::failpoint;
use crate::jobs::{self, JobError};
use crate::label_rollup;
use crate::labels::{self, EpisodeRow, SessionRow};
use crate::open_block::OpenBlock;
use crate::reader::{ReadError, read_samples};
use crate::rollup::{DAY_US, day_start};
use crate::seal::SealedChunk;
use crate::ticks::{decode_ticks, ticks_data};
use perfy_model::frame::{GroupId, SampleFlags};
use perfy_model::identity::SeriesId;
use perfy_model::time::Timestamp;
use perfy_model::units::{Quantized, Resolution};
use rusqlite::{Connection, OptionalExtension, TransactionBehavior};
use std::fmt;

/// Prefix of the `job_state` rows of kept blocks: `relabel/kept/<block start µs>/<tick count>`, the version as
/// `done_until`.
pub const KEPT_PREFIX: &str = "relabel/kept/";

/// The metric of the classifier version of a labelled second.
pub const VERSION_METRIC: &str = "label.version";
/// The metric of the state of a labelled second.
pub const STATE_METRIC: &str = "label.state";
/// The sample group of the per-second records (storage.md §4: `labels`, id 10, registered by the collector): the
/// only group the relabel reads as labels or rewrites (N3R-F07).
pub const LABEL_GROUP_ID: GroupId = GroupId(10);
/// The prefix of every label metric; a series of the label group without it is never rewritten (N3R-F07).
pub const LABEL_METRIC_PREFIX: &str = "label.";

#[derive(Debug)]
pub enum RelabelError {
    Sqlite(rusqlite::Error),
    Catalogue(CatalogueError),
    Read(ReadError),
    Job(JobError),
    /// A stored row that does not decode, or does not match its block.
    Corrupt(String),
    /// A rewrite that does not fit the block (a series of another group, a chunk of another length, a row that
    /// starts outside the block or cannot be stored).
    Invalid(&'static str),
}

impl fmt::Display for RelabelError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            RelabelError::Sqlite(e) => write!(f, "SQLite: {e}"),
            RelabelError::Catalogue(e) => write!(f, "{e}"),
            RelabelError::Read(e) => write!(f, "{e}"),
            RelabelError::Job(e) => write!(f, "{e}"),
            RelabelError::Corrupt(e) => write!(f, "corrupt label block: {e}"),
            RelabelError::Invalid(e) => write!(f, "invalid relabel: {e}"),
        }
    }
}

impl std::error::Error for RelabelError {}

impl From<rusqlite::Error> for RelabelError {
    fn from(e: rusqlite::Error) -> Self {
        RelabelError::Sqlite(e)
    }
}

impl From<CatalogueError> for RelabelError {
    fn from(e: CatalogueError) -> Self {
        RelabelError::Catalogue(e)
    }
}

impl From<ReadError> for RelabelError {
    fn from(e: ReadError) -> Self {
        RelabelError::Read(e)
    }
}

impl From<JobError> for RelabelError {
    fn from(e: JobError) -> Self {
        RelabelError::Job(e)
    }
}

impl RelabelError {
    /// Whether the error is SQLITE_FULL, however it is wrapped (the rollups written again fail as `JobError`;
    /// BC-2987): the writer keeps the block pending and reports a full disk.
    pub fn is_disk_full(&self) -> bool {
        let sqlite = match self {
            RelabelError::Sqlite(e) => Some(e),
            RelabelError::Catalogue(e) => e.sqlite(),
            RelabelError::Read(e) => e.sqlite(),
            RelabelError::Job(e) => e.sqlite(),
            RelabelError::Corrupt(_) | RelabelError::Invalid(_) => None,
        };
        sqlite.is_some_and(crate::db::is_full)
    }
}

/// The label series of the store.
#[derive(Debug, Clone, PartialEq)]
pub struct LabelSeries {
    /// The group of the label series (`labels`).
    pub group: GroupId,
    pub version: SeriesId,
    pub version_resolution: Resolution,
    pub state: SeriesId,
    /// Every series of the group, by id, with its resolution.
    pub series: Vec<(SeriesId, Resolution)>,
}

/// The label series of the store, `None` before the online classifier registered them.
pub fn label_series(conn: &Connection) -> Result<Option<LabelSeries>, RelabelError> {
    let entries = catalogue::load(conn)?;
    // N3R-F07: the label group is pinned; label metrics registered in another group are never read as labels.
    let in_group = |e: &&catalogue::SeriesEntry| e.group == LABEL_GROUP_ID;
    let Some(version) = entries
        .iter()
        .filter(in_group)
        .find(|e| e.metric == VERSION_METRIC)
    else {
        return Ok(None);
    };
    let Some(state) = entries
        .iter()
        .filter(in_group)
        .find(|e| e.metric == STATE_METRIC)
    else {
        return Ok(None);
    };
    let Some(version_resolution) = Resolution::new(version.scale) else {
        return Ok(None);
    };
    let series = entries
        .iter()
        .filter(in_group)
        .filter(|e| e.metric.starts_with(LABEL_METRIC_PREFIX))
        .filter_map(|e| Some((e.id, Resolution::new(e.scale)?)))
        .collect();
    Ok(Some(LabelSeries {
        group: version.group,
        version: version.id,
        version_resolution,
        state: state.id,
        series,
    }))
}

/// The stored form of a version (`None` when it does not quantize to a value).
fn quantized_version(labels: &LabelSeries, version: u32) -> Option<i64> {
    match labels.version_resolution.quantize(f64::from(version)) {
        Quantized::Value(q) => Some(q),
        Quantized::Clamped(_) | Quantized::Invalid => None,
    }
}

/// The `job_state` row of a kept block.
pub fn kept_key(start: Timestamp, tick_count: u64) -> String {
    format!("{KEPT_PREFIX}{}/{tick_count}", start.micros())
}

/// A sealed block of the label group with seconds of an older version.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PendingBlock {
    pub start: Timestamp,
    pub tick_count: u64,
}

/// The sealed blocks of the label group that hold seconds labelled by a version below `version` (or without a
/// version), newest first, without the blocks kept for `version`.
pub fn pending_blocks(
    conn: &Connection,
    labels: &LabelSeries,
    version: u32,
) -> rusqlite::Result<Vec<PendingBlock>> {
    let Some(q) = quantized_version(labels, version) else {
        return Ok(Vec::new());
    };
    let mut st = conn.prepare(
        "SELECT t.block_start, t.tick_count FROM raw_ticks t \
         JOIN raw_chunk s ON s.series = ?2 AND s.block_start = t.block_start \
         LEFT JOIN raw_chunk v ON v.series = ?3 AND v.block_start = t.block_start \
         WHERE t.sample_group = ?1 AND s.valid_count > 0 \
         AND (v.id IS NULL OR v.min_value IS NULL OR v.min_value < ?4 OR v.valid_count < s.valid_count) \
         AND NOT EXISTS (SELECT 1 FROM job_state j WHERE j.name = ?5 || t.block_start || '/' || t.tick_count \
         AND j.done_until >= ?6) \
         ORDER BY t.block_start DESC",
    )?;
    let rows = st.query_map(
        (
            i64::from(labels.group.0),
            i64::from(labels.state.0),
            i64::from(labels.version.0),
            q,
            KEPT_PREFIX,
            i64::from(version),
        ),
        |r| {
            Ok(PendingBlock {
                start: Timestamp::from_micros(r.get(0)?),
                tick_count: u64::try_from(r.get::<_, i64>(1)?).unwrap_or(0),
            })
        },
    )?;
    rows.collect()
}

/// The ticks of every sealed block of the label group (RELABEL-PROGRESS, DEC-170: the whole of what a relabel
/// covers), one aggregate over the group's ticks rows. Summed in `f64` (`TOTAL`, which never overflows) and capped:
/// a sum beyond `u64` gives `u64::MAX` (the schema keeps each count at 0 or more), never an error or a panic
/// (N3R-F11).
pub fn label_seconds(conn: &Connection, labels: &LabelSeries) -> rusqlite::Result<u64> {
    let total: f64 = conn.query_row(
        "SELECT TOTAL(tick_count) FROM raw_ticks WHERE sample_group = ?1",
        [i64::from(labels.group.0)],
        |r| r.get(0),
    )?;
    Ok(if total.is_finite() && total > 0.0 {
        // `as` saturates at u64::MAX.
        total as u64
    } else {
        0
    })
}

/// A blob that a read refused by its size cap, or a value that is no blob (item 518, BC-3327), as a row of the block
/// that does not decode.
fn refused(reason: &DecodeError) -> RelabelError {
    RelabelError::Corrupt(reason.to_string())
}

/// The stored ticks row of a block: its blob and tick count (`None`: no such block). A blob longer than
/// `ticks::MAX_BLOB`, or a value that is no blob, is refused unread: [`RelabelError::Corrupt`] (item 518, BC-3327).
pub fn ticks_row(
    conn: &Connection,
    group: GroupId,
    start: Timestamp,
) -> Result<Option<(Vec<u8>, u64)>, RelabelError> {
    let row: Option<(CappedBlob, u64)> = conn
        .query_row(
            concat!(
                "SELECT ",
                ticks_data!("data"),
                ", tick_count FROM raw_ticks WHERE sample_group = ?1 AND block_start = ?2"
            ),
            (i64::from(group.0), start.micros()),
            |r| {
                Ok((
                    crate::ticks::stored(r.get_ref(0)?).map(<[u8]>::to_vec),
                    u64::try_from(r.get::<_, i64>(1)?).unwrap_or(0),
                ))
            },
        )
        .optional()?;
    row.map(|(blob, n)| Ok((blob.map_err(|e| refused(&e))?, n)))
        .transpose()
}

/// The chunk of a series in a block as a read found it (item 518): the blob, or a blob that its size cap refused,
/// known without reading it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ChunkRead {
    /// No chunk: every sample of the series is invalid in the block.
    Missing,
    Blob(Vec<u8>),
    /// A blob longer than `chunk::MAX_BLOB`, or a value that is no blob, refused unread (BC-3327): its row id and its
    /// length in bytes (`None`: NULL), which SQLite reads from the row's header, and the refusal.
    Refused {
        row: i64,
        bytes: Option<i64>,
        reason: DecodeError,
    },
}

impl From<Option<Vec<u8>>> for ChunkRead {
    /// A chunk blob as read (`None`: no chunk).
    fn from(blob: Option<Vec<u8>>) -> ChunkRead {
        blob.map_or(ChunkRead::Missing, ChunkRead::Blob)
    }
}

/// The chunk of `series` in the block that starts at `start`, through its size cap ([`ChunkRead`]). A refused blob is
/// known by its row and length, so that the labels a rewrite applies to (N3R-F04) also have an identity when their
/// `label.version` chunk is refused: the block's kept record then applies while the row is the one its plan found.
pub fn chunk_read(
    conn: &Connection,
    series: SeriesId,
    start: Timestamp,
) -> rusqlite::Result<ChunkRead> {
    conn.query_row(
        concat!(
            "SELECT id, octet_length(data), ",
            chunk_data!("data"),
            " FROM raw_chunk WHERE series = ?1 AND block_start = ?2"
        ),
        (i64::from(series.0), start.micros()),
        |r| {
            Ok(match crate::chunk::stored(r.get_ref(2)?) {
                Ok(blob) => ChunkRead::Blob(blob.to_vec()),
                Err(reason) => ChunkRead::Refused {
                    row: r.get(0)?,
                    bytes: r.get(1)?,
                    reason,
                },
            })
        },
    )
    .optional()
    .map(|read| read.unwrap_or(ChunkRead::Missing))
}

/// The chunk blob of a series in a block (`None`: no chunk, every sample invalid). A blob longer than
/// `chunk::MAX_BLOB`, or a value that is no blob, is refused unread: [`RelabelError::Corrupt`] (item 518, BC-3327).
pub fn label_chunk(
    conn: &Connection,
    series: SeriesId,
    start: Timestamp,
) -> Result<Option<Vec<u8>>, RelabelError> {
    match chunk_read(conn, series, start)? {
        ChunkRead::Missing => Ok(None),
        ChunkRead::Blob(blob) => Ok(Some(blob)),
        ChunkRead::Refused { reason, .. } => Err(refused(&reason)),
    }
}

/// The samples of a chunk blob for a block of `n` ticks (none: every sample invalid).
fn samples_of(blob: Option<&[u8]>, n: usize) -> Result<Vec<ChunkSample>, RelabelError> {
    match blob {
        None => Ok(vec![UNSET; n]),
        Some(b) => {
            let samples = decode_chunk(b).map_err(|e| RelabelError::Corrupt(e.to_string()))?;
            if samples.len() == n {
                Ok(samples)
            } else {
                Err(RelabelError::Corrupt(format!(
                    "{} samples for {n} ticks",
                    samples.len()
                )))
            }
        }
    }
}

const UNSET: ChunkSample = ChunkSample {
    value: None,
    flags: SampleFlags::NONE,
};

/// A sealed block of the label group as the relabel reads it.
#[derive(Debug, Clone, PartialEq)]
pub struct LabelBlock {
    pub start: Timestamp,
    pub ticks: Vec<Timestamp>,
    /// The stored ticks row, which the rewrite must find unchanged.
    pub ticks_blob: Vec<u8>,
    /// The stored version of each tick (`None`: no valid version sample).
    pub versions: Vec<Option<u32>>,
    /// Whether each tick has a valid state.
    pub states: Vec<bool>,
}

impl LabelBlock {
    /// The ticks to relabel for `version`: a valid state, and a version below it or none.
    pub fn older(&self, version: u32) -> Vec<bool> {
        self.versions
            .iter()
            .zip(&self.states)
            .map(|(v, s)| *s && v.is_none_or(|v| v < version))
            .collect()
    }
}

/// Reads a sealed block of the label group (`None`: no such block); a row that does not decode, or whose blob is
/// longer than its kind's cap (refused unread, item 518), is an error.
pub fn read_label_block(
    conn: &Connection,
    labels: &LabelSeries,
    start: Timestamp,
) -> Result<Option<LabelBlock>, RelabelError> {
    let Some((ticks_blob, tick_count)) = ticks_row(conn, labels.group, start)? else {
        return Ok(None);
    };
    let ticks = decode_ticks(&ticks_blob).map_err(|e| RelabelError::Corrupt(e.to_string()))?;
    if u64::try_from(ticks.len()).ok() != Some(tick_count) {
        return Err(RelabelError::Corrupt(format!(
            "{} ticks for a row of {tick_count} ticks",
            ticks.len()
        )));
    }
    let n = ticks.len();
    let version_blob = label_chunk(conn, labels.version, start)?;
    let state_blob = label_chunk(conn, labels.state, start)?;
    let versions = samples_of(version_blob.as_deref(), n)?
        .iter()
        .map(|s| {
            s.usable().and_then(|q| {
                let v = labels.version_resolution.dequantize(q);
                (v.is_finite() && v >= 0.0 && v <= f64::from(u32::MAX)).then(|| v.round() as u32)
            })
        })
        .collect();
    let states = samples_of(state_blob.as_deref(), n)?
        .iter()
        .map(|s| s.usable().is_some())
        .collect();
    Ok(Some(LabelBlock {
        start,
        ticks,
        ticks_blob,
        versions,
        states,
    }))
}

/// The stored form of a label value at a series' resolution, as the writer stores a frame's sample (a value out
/// of range is clamped and flagged, a non-finite one is invalid and flagged IMPLAUSIBLE).
pub fn stored_sample(resolution: Resolution, value: Option<f64>) -> ChunkSample {
    crate::open_block::quantize_sample(resolution, value, SampleFlags::NONE)
}

/// What [`patch_chunk`] made of one series' chunk.
#[derive(Debug, Clone, PartialEq)]
pub enum Patch {
    /// No sample changes: the chunk stays.
    Unchanged,
    /// The new chunk (`None`: every sample is invalid and unflagged, so the block has no chunk for the series),
    /// with the first and last tick index that holds a valid or flagged sample.
    Replace(Option<SealedChunk>, Option<(usize, usize)>),
}

/// The chunk of `series` after the relabel: the stored samples (`old`, the series' blob in the block; none: every
/// sample invalid) with the samples of the relabelled ticks (`mask`) taken from `new`, one per relabelled tick in
/// tick order (missing ones are invalid).
pub fn patch_chunk(
    series: SeriesId,
    old: Option<&[u8]>,
    mask: &[bool],
    new: impl IntoIterator<Item = ChunkSample>,
) -> Result<Patch, RelabelError> {
    let before = samples_of(old, mask.len())?;
    let mut after = before.clone();
    let mut new = new.into_iter();
    for (slot, relabel) in after.iter_mut().zip(mask) {
        if *relabel {
            *slot = new.next().unwrap_or(UNSET);
        }
    }
    if after == before {
        return Ok(Patch::Unchanged);
    }
    let set = |s: &ChunkSample| *s != UNSET;
    let span = after.iter().position(set).zip(after.iter().rposition(set));
    if span.is_none() {
        return Ok(Patch::Replace(None, None));
    }
    let values = after.iter().filter_map(ChunkSample::usable);
    let (valid_count, min, max) = values.fold((0usize, None, None), |(n, lo, hi), v| {
        (
            n + 1,
            Some(lo.map_or(v, |l: i64| l.min(v))),
            Some(hi.map_or(v, |h: i64| h.max(v))),
        )
    });
    let blob = encode_chunk(&after).map_err(|e| RelabelError::Corrupt(e.to_string()))?;
    Ok(Patch::Replace(
        Some(SealedChunk {
            series,
            valid_count,
            min,
            max,
            blob,
        }),
        span,
    ))
}

/// The new chunk of one series of a rewritten block (`None`: no chunk, every sample invalid), with the first and
/// last tick of its valid or flagged samples.
pub type NewChunk = (
    SeriesId,
    Option<SealedChunk>,
    Option<(Timestamp, Timestamp)>,
);

/// The rewrite of one sealed block of the label group.
#[derive(Debug, Clone, PartialEq)]
pub struct Rewrite {
    pub group: GroupId,
    pub start: Timestamp,
    /// The ticks row as read: the rewrite applies only to this block, unchanged.
    pub ticks_blob: Vec<u8>,
    /// The new chunk of each changed series.
    pub chunks: Vec<NewChunk>,
    /// The episodes and sessions that start in the block at a relabelled second ([`delete_replaced_rows`]).
    pub episodes: Vec<EpisodeRow>,
    pub sessions: Vec<SessionRow>,
    /// The episodes and sessions of a version below this that start in `replace_rows_in` are deleted first; those of
    /// this version or a later one only where a row of the rewrite replaces them ([`delete_replaced_rows`], item 607).
    pub replace_below: u32,
    /// The block keeps seconds of an older version (their inputs are gone): it is recorded as kept for this
    /// version.
    pub kept_for: Option<u32>,
    /// The runs `[first, last + 1 µs)` of the relabelled seconds ([`runs_of`]): only the rows that start in them are
    /// replaced, and every inserted row starts in one, so the rows of kept seconds, of seconds of the current version,
    /// of later hours and of a block gone from the day stay (N3R-F03).
    pub replace_rows_in: Vec<(Timestamp, Timestamp)>,
    /// The block's `label.version` series and its chunk as the plan read it ([`chunk_read`]): the rewrite applies only
    /// to those labels, so a rewrite applied a second time (after a commit timeout, the same plan queued twice) is
    /// `Stale` instead of inserting its rows again (N3R-F04). A chunk refused by its size cap is known by its row and
    /// length (item 518): the kept record of its block applies while they are unchanged.
    pub labels_read: Option<(SeriesId, ChunkRead)>,
}

/// The runs of consecutive ticks whose `mask` is set, each as `[first tick, last tick + 1 µs)`. A run also ends
/// where the next tick comes more than `period_us` (the group's period) after the previous one, so a run never spans
/// a gap in the ticks: rows that start in a gap are not the block's relabelled seconds (N3R-F17).
pub fn runs_of(ticks: &[Timestamp], mask: &[bool], period_us: i64) -> Vec<(Timestamp, Timestamp)> {
    let mut out = Vec::new();
    let mut run: Option<(Timestamp, Timestamp)> = None;
    let close =
        |(s, e): (Timestamp, Timestamp)| (s, Timestamp::from_micros(e.micros().saturating_add(1)));
    for (t, on) in ticks.iter().zip(mask) {
        if *on {
            run = Some(match run {
                Some((s, last)) if t.micros().saturating_sub(last.micros()) <= period_us => (s, *t),
                Some(r) => {
                    out.push(close(r));
                    (*t, *t)
                }
                None => (*t, *t),
            });
        } else if let Some(r) = run.take() {
            out.push(close(r));
        }
    }
    out.extend(run.map(close));
    out
}

impl Rewrite {
    /// A rewrite of the block at `start` (its ticks row `ticks_blob`) to `version` that changes nothing yet.
    pub fn new(group: GroupId, start: Timestamp, ticks_blob: Vec<u8>, version: u32) -> Rewrite {
        Rewrite {
            group,
            start,
            ticks_blob,
            chunks: Vec::new(),
            episodes: Vec::new(),
            sessions: Vec::new(),
            replace_below: version,
            kept_for: None,
            replace_rows_in: Vec::new(),
            labels_read: None,
        }
    }

    /// Whether it changes labels (and so the rows and rollups derived from them).
    fn relabels(&self) -> bool {
        !self.chunks.is_empty() || !self.episodes.is_empty() || !self.sessions.is_empty()
    }
}

/// What [`apply`] did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Applied {
    /// Committed: the chunks replaced, the rows deleted and inserted, whether the day's label rollups and the
    /// numeric rollups of its label series were written again, and whether some were kept as they were because a
    /// sealed row of the day does not decode (N3R-F03).
    Done {
        chunks: usize,
        rows_deleted: usize,
        rows_inserted: usize,
        label_rollup: bool,
        numeric_rollups: bool,
        rollups_kept: bool,
    },
    /// The block's ticks row is gone or changed (compacted, deleted by retention): nothing was written.
    Stale,
}

/// The end (exclusive) of a sealed block: the next block's start, the end of its UTC day (a block never crosses
/// midnight) or the group's sealed-until mark, whichever comes first.
pub fn block_end(
    conn: &Connection,
    group: GroupId,
    start: Timestamp,
) -> rusqlite::Result<Timestamp> {
    let next: Option<i64> = conn.query_row(
        "SELECT min(block_start) FROM raw_ticks WHERE sample_group = ?1 AND block_start > ?2",
        (i64::from(group.0), start.micros()),
        |r| r.get(0),
    )?;
    let day_end = day_start(start).micros().saturating_add(DAY_US);
    let sealed = crate::seal::sealed_until(conn, group)?.map_or(day_end, Timestamp::micros);
    let end = next.map_or(day_end, |n| n.min(day_end)).min(sealed);
    Ok(Timestamp::from_micros(
        end.max(start.micros().saturating_add(1)),
    ))
}

/// Deletes the stored episodes and sessions that start in `[from, to)`, a run of relabelled seconds, and that the
/// rows of `rewrite` replace; returns how many. A row of a version below `rewrite.replace_below` is always replaced. A
/// row of that version or a later one is replaced only by a row of the rewrite of the same key (sessions: the workload;
/// episodes: the resource and the entity) that overlaps it in time: the same episode or session, derived again.
///
/// Item 607 (BC-3700, BC-3720): the seconds of the current version are relabelled when their versions are unknown
/// (their block's `label.version` chunk moved to quarantine), although the live classifier wrote their rows at the
/// current version. Deleting only the older rows left such a live row beside the replay's row of the same episode or
/// session: stored twice. Deleting every row of the run whatever its version deleted a live row that the rewrite
/// does not write again: the replay continues the episode or session from a second before the run (in the previous
/// block, or a current second of the block) when the live classifier began a new one at the run's first second after
/// a restart (the stop ended the first one), so the replay's row starts at a second it does not own and is not
/// inserted, and the live row was lost (sessions are kept forever). A live row that no row of the rewrite overlaps
/// is kept: its seconds are of the current version, and the replay's rows were derived at that version.
fn delete_replaced_rows(
    conn: &Connection,
    rewrite: &Rewrite,
    (from, to): (Timestamp, Timestamp),
) -> rusqlite::Result<usize> {
    let below = i64::from(rewrite.replace_below);
    let (from_us, to_us) = (from.micros(), to.micros());
    let mut deleted = 0;
    for table in ["episode", "workload_session"] {
        deleted += conn.execute(&delete_older_rows_sql(table), (from_us, to_us, below))?;
    }
    // A stored row overlaps a row of the rewrite when it ends after the row's start and starts before its end; it
    // starts in the run, so it also ends after `from`.
    let after = |start: Timestamp| start.micros().max(from_us);
    let mut episode = conn.prepare(&delete_replaced_sql(
        "episode",
        "resource = ?6 AND entity = ?7",
    ))?;
    for e in &rewrite.episodes {
        deleted += episode.execute(rusqlite::params![
            after(e.start),
            from_us,
            to_us,
            e.end.micros(),
            below,
            i64::from(e.resource),
            e.entity,
        ])?;
    }
    let mut session = conn.prepare(&delete_replaced_sql("workload_session", "workload = ?6"))?;
    for s in &rewrite.sessions {
        deleted += session.execute(rusqlite::params![
            after(s.start),
            from_us,
            to_us,
            s.end.micros(),
            below,
            i64::from(s.workload),
        ])?;
    }
    Ok(deleted)
}

/// The delete of the older rows of [`delete_replaced_rows`] (`table`, one of a fixed list): those of a version below
/// `?3` that start in `[?1, ?2)`. A row that starts there ends after `?1` (CHECK `end_ts > start_ts`), so
/// `end_ts > ?1` changes nothing but lets SQLite search the end index (`episode_end`, `workload_session_end`) instead
/// of scanning the whole table, which is kept forever (N3R-F06; `the_row_delete_searches_the_end_index`).
fn delete_older_rows_sql(table: &str) -> String {
    format!(
        "DELETE FROM {table} WHERE end_ts > ?1 AND start_ts >= ?1 AND start_ts < ?2 AND version < ?3"
    )
}

/// The delete of the current rows of [`delete_replaced_rows`] (`table`, one of a fixed list; `key`, its key columns
/// against `?6` and on): those of version `?5` or later that start in `[?2, ?3)` and overlap a row of the rewrite that
/// starts at or before `?1` and ends at `?4`. `?1` is the later of that row's start and `?2`, so the end index is
/// searched as for the older rows (`the_row_delete_searches_the_end_index`).
fn delete_replaced_sql(table: &str, key: &str) -> String {
    format!(
        "DELETE FROM {table} WHERE end_ts > ?1 AND start_ts >= ?2 AND start_ts < ?3 AND start_ts < ?4 \
         AND version >= ?5 AND {key}"
    )
}

/// Applies `rewrite` in one transaction (the writer thread's `Writer::relabel_block`); `spans` are the grown spans
/// of the rewritten series, written with it. A rewrite that does not fit its block is refused before anything is
/// written.
pub(crate) fn apply(
    conn: &Connection,
    rewrite: &Rewrite,
    spans: &[(SeriesId, SeriesSpan)],
) -> Result<Applied, RelabelError> {
    // N3R-F07: only the label group is rewritten, whatever the catalogue says.
    if rewrite.group != LABEL_GROUP_ID {
        return Err(RelabelError::Invalid("a group other than the label group"));
    }
    let tx = rusqlite::Transaction::new_unchecked(conn, TransactionBehavior::Immediate)?;
    let (ticks_blob, tick_count) = match ticks_row(&tx, rewrite.group, rewrite.start) {
        Ok(Some(row)) => row,
        // Gone, or refused by its size cap (item 518): a plan never reads such a row, so it is not the one planned.
        Ok(None) | Err(RelabelError::Corrupt(_)) => return Ok(Applied::Stale),
        Err(e) => return Err(e),
    };
    if ticks_blob != rewrite.ticks_blob {
        return Ok(Applied::Stale);
    }
    // N3R-F04: the labels must still be the ones the plan read (a first application changed the versions).
    if let Some((series, read)) = &rewrite.labels_read {
        let found: Option<(i64, String)> = tx
            .query_row(
                "SELECT s.sample_group, m.name FROM series s JOIN metric m ON m.id = s.metric WHERE s.id = ?1",
                [i64::from(series.0)],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        if found != Some((i64::from(LABEL_GROUP_ID.0), VERSION_METRIC.to_owned())) {
            return Err(RelabelError::Invalid(
                "labels read from a series other than the version",
            ));
        }
        if chunk_read(&tx, *series, rewrite.start)? != *read {
            return Ok(Applied::Stale);
        }
    }
    let n = usize::try_from(tick_count).map_err(|_| RelabelError::Invalid("tick count"))?;
    let start = rewrite.start;
    // N3R-F03: the rows the rewrite replaces end at the block's last tick, never past it.
    let ticks = decode_ticks(&ticks_blob).map_err(|e| RelabelError::Corrupt(e.to_string()))?;
    let after_last = ticks.last().map_or(start, |t| {
        Timestamp::from_micros(t.micros().saturating_add(1))
    });
    if rewrite
        .replace_rows_in
        .iter()
        .any(|(a, b)| *a < start || b > &after_last || a >= b)
    {
        return Err(RelabelError::Invalid(
            "a run of relabelled seconds outside the block",
        ));
    }
    let in_runs = |t: Timestamp| {
        rewrite
            .replace_rows_in
            .iter()
            .any(|(a, b)| t >= *a && t < *b)
    };
    if rewrite
        .episodes
        .iter()
        .any(|e| !in_runs(e.start) || !e.valid())
        || rewrite
            .sessions
            .iter()
            .any(|s| !in_runs(s.start) || !s.valid())
    {
        return Err(RelabelError::Invalid(
            "a row that does not start at a relabelled second or cannot be stored",
        ));
    }
    let mut chunks = 0;
    {
        let mut group_of = tx.prepare(
            "SELECT s.sample_group, m.name FROM series s JOIN metric m ON m.id = s.metric WHERE s.id = ?1",
        )?;
        let mut delete =
            tx.prepare("DELETE FROM raw_chunk WHERE series = ?1 AND block_start = ?2")?;
        let mut insert = tx.prepare(
            "INSERT INTO raw_chunk (series, block_start, valid_count, min_value, max_value, data) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        )?;
        for (series, chunk, _) in &rewrite.chunks {
            let found: Option<(i64, String)> = group_of
                .query_row([i64::from(series.0)], |r| Ok((r.get(0)?, r.get(1)?)))
                .optional()?;
            let Some((group, metric)) = found else {
                return Err(RelabelError::Invalid("a series that does not exist"));
            };
            if group != i64::from(LABEL_GROUP_ID.0) {
                return Err(RelabelError::Invalid("a series of another group"));
            }
            if !metric.starts_with(LABEL_METRIC_PREFIX) {
                return Err(RelabelError::Invalid("a series that is not a label series"));
            }
            if let Some(c) = chunk {
                // A chunk of another length would misalign every read of the block.
                let samples = decode_chunk(&c.blob)
                    .map_err(|_| RelabelError::Invalid("a chunk that does not decode"))?;
                if samples.len() != n || c.series != *series {
                    return Err(RelabelError::Invalid("a chunk of another block"));
                }
            }
            delete.execute((i64::from(series.0), start.micros()))?;
            if let Some(c) = chunk {
                insert.execute((
                    i64::from(series.0),
                    start.micros(),
                    i64::try_from(c.valid_count).unwrap_or(i64::MAX),
                    c.min,
                    c.max,
                    &c.blob,
                ))?;
            }
            chunks += 1;
        }
    }
    catalogue::extend_spans(&tx, spans)?;
    let mut rows_deleted = 0;
    let mut rows_inserted = 0;
    if rewrite.relabels() {
        for run in &rewrite.replace_rows_in {
            rows_deleted += delete_replaced_rows(&tx, rewrite, *run)?;
        }
        for e in &rewrite.episodes {
            labels::insert_episode(&tx, e)?;
            rows_inserted += 1;
        }
        for s in &rewrite.sessions {
            labels::insert_session(&tx, s)?;
            rows_inserted += 1;
        }
    }
    // A finished day's rollups are written again only from rows that all decode; otherwise the stored ones stay
    // (N3R-F03: partial rollups, kept forever, would lose the seconds of the rows that do not decode).
    let day = day_start(start);
    let mut rollups_kept = false;
    let mut label_rollup = false;
    if !rewrite.chunks.is_empty()
        && jobs::mark(&tx, label_rollup::LABEL_ROLLUP_KEY)?.is_some_and(|m| day < m)
    {
        label_rollup = label_rollup::write_day_if_whole(&tx, day)?;
        rollups_kept |= !label_rollup;
    }
    let mut numeric_rollups = false;
    if !rewrite.chunks.is_empty() && jobs::mark(&tx, jobs::ROLLUP_KEY)?.is_some_and(|m| day < m) {
        for (series, _, _) in &rewrite.chunks {
            let written = jobs::roll_up_series_again(&tx, *series, day)?;
            numeric_rollups |= written;
            rollups_kept |= !written;
        }
    }
    // Kept marks of blocks that no longer exist (compacted, deleted by retention), and the block's own.
    tx.execute(
        "DELETE FROM job_state WHERE substr(name, 1, length(?1)) = ?1 AND NOT EXISTS (SELECT 1 FROM raw_ticks t \
         WHERE t.sample_group = ?2 AND job_state.name = ?1 || t.block_start || '/' || t.tick_count)",
        (KEPT_PREFIX, i64::from(rewrite.group.0)),
    )?;
    let own = kept_key(start, tick_count);
    match rewrite.kept_for {
        Some(v) => {
            tx.execute(
                "INSERT INTO job_state (name, done_until) VALUES (?1, ?2) \
                 ON CONFLICT (name) DO UPDATE SET done_until = excluded.done_until",
                (own, i64::from(v)),
            )?;
        }
        None => {
            tx.execute("DELETE FROM job_state WHERE name = ?1", [own])?;
        }
    }
    failpoint::hit(failpoint::RELABEL_BEFORE_COMMIT);
    tx.commit()?;
    Ok(Applied::Done {
        chunks,
        rows_deleted,
        rows_inserted,
        label_rollup,
        numeric_rollups,
        rollups_kept,
    })
}

/// Labelled seconds by version over a range.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct VersionCounts {
    /// Seconds labelled by the version (or a later one).
    pub current: u64,
    /// Seconds of an older version (or without one) that the relabel has still to do.
    pub older: u64,
    /// Seconds of an older version in blocks kept for the version (their inputs are gone).
    pub kept: u64,
}

/// One sealed block of the label group with the statistics of its version and state chunks.
struct BlockStats {
    start: Timestamp,
    tick_count: u64,
    /// Valid samples, minimum and maximum of the version chunk (none without a chunk).
    versions: (u64, Option<i64>, Option<i64>),
    /// Valid samples of the state chunk.
    states: u64,
}

/// Counts the labelled seconds of `[from, to)` by version: sealed blocks from their chunk statistics (decoding
/// only the blocks that mix versions or cross the range), the open block from its samples. A sealed block that
/// does not decode is an error.
pub fn version_counts(
    conn: &Connection,
    open: Option<&OpenBlock>,
    labels: &LabelSeries,
    from: Timestamp,
    to: Timestamp,
    version: u32,
) -> Result<VersionCounts, RelabelError> {
    let mut out = VersionCounts::default();
    let Some(q) = quantized_version(labels, version) else {
        return Ok(out);
    };
    if from >= to {
        return Ok(out);
    }
    let count = |v: i64| u64::try_from(v).unwrap_or(0);
    let blocks: Vec<BlockStats> = {
        let mut st = conn.prepare(
            "SELECT t.block_start, t.tick_count, coalesce(v.valid_count, 0), v.min_value, v.max_value, \
             coalesce(s.valid_count, 0) FROM raw_ticks t \
             LEFT JOIN raw_chunk v ON v.series = ?2 AND v.block_start = t.block_start \
             LEFT JOIN raw_chunk s ON s.series = ?3 AND s.block_start = t.block_start \
             WHERE t.sample_group = ?1 AND t.block_start >= ?4 AND t.block_start < ?5 \
             ORDER BY t.block_start",
        )?;
        st.query_map(
            (
                i64::from(labels.group.0),
                i64::from(labels.version.0),
                i64::from(labels.state.0),
                day_start(from).micros(),
                to.micros(),
            ),
            |r| {
                Ok(BlockStats {
                    start: Timestamp::from_micros(r.get(0)?),
                    tick_count: count(r.get(1)?),
                    versions: (count(r.get(2)?), r.get(3)?, r.get(4)?),
                    states: count(r.get(5)?),
                })
            },
        )?
        .collect::<Result<_, _>>()?
    };
    let sealed = crate::seal::sealed_until(conn, labels.group)?;
    let ends: Vec<Timestamp> = (0..blocks.len())
        .map(|i| {
            let start = blocks[i].start;
            let day_end = day_start(start).micros().saturating_add(DAY_US);
            let next = blocks
                .get(i + 1)
                .map_or(day_end, |b| b.start.micros().min(day_end));
            Timestamp::from_micros(next.min(sealed.map_or(day_end, Timestamp::micros)))
        })
        .collect();
    for (b, end) in blocks.iter().zip(ends) {
        if end <= from {
            continue;
        }
        let kept = conn
            .query_row(
                "SELECT done_until FROM job_state WHERE name = ?1",
                [kept_key(b.start, b.tick_count)],
                |r| r.get::<_, i64>(0),
            )
            .optional()?
            .is_some_and(|v| v >= i64::from(version));
        // The counts are plain columns, outside the blobs' CRC (N3R-F11): a block counts at most its ticks, and the
        // sums saturate (overflow checks are on in release builds).
        let (valid, min, max) = b.versions;
        let valid = valid.min(b.tick_count);
        let states = b.states.min(b.tick_count);
        if b.start >= from && end <= to && valid == states {
            if min.is_some_and(|m| m >= q) {
                out.current = out.current.saturating_add(valid);
                continue;
            }
            if max.is_none_or(|m| m < q) {
                if kept {
                    out.kept = out.kept.saturating_add(states);
                } else {
                    out.older = out.older.saturating_add(states);
                }
                continue;
            }
        }
        // A block that mixes versions or crosses the range: its ticks one by one.
        let Some(block) = read_label_block(conn, labels, b.start)? else {
            continue;
        };
        for ((t, v), s) in block.ticks.iter().zip(&block.versions).zip(&block.states) {
            if *t < from || *t >= to || !*s {
                continue;
            }
            match v {
                Some(v) if *v >= version => out.current = out.current.saturating_add(1),
                _ if kept => out.kept = out.kept.saturating_add(1),
                _ => out.older = out.older.saturating_add(1),
            }
        }
    }
    // The open block: every committed label second not sealed yet.
    let open_from = sealed.map_or(from, |s| s.max(from));
    if open.is_some() && open_from < to {
        let (_, versions) = read_samples(conn, open, labels.version, open_from, to)?;
        let (_, states) = read_samples(conn, open, labels.state, open_from, to)?;
        for ((_, v), (_, s)) in versions.points.iter().zip(&states.points) {
            if s.usable().is_none() {
                continue;
            }
            if v.usable().is_some_and(|v| v >= q) {
                out.current = out.current.saturating_add(1);
            } else {
                out.older = out.older.saturating_add(1);
            }
        }
    }
    Ok(out)
}

#[cfg(test)]
#[path = "relabel_tests.rs"]
mod tests;
