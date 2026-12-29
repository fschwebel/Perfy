//! Relabel after a classifier change (RELABEL, DEC-153; analytics.md §11.3, storage.md §10): the store side.
//!
//! The collector's relabel worker finds the sealed blocks of the `labels` group that hold seconds of an older
//! classifier version ([`pending_blocks`]), reads what it needs of one ([`read_label_block`], [`label_chunk`]),
//! computes the new labels from the stored measurements, builds the block's new chunks ([`patch_chunk`]) and hands
//! a [`Rewrite`] to the writer thread, which applies it in one transaction ([`apply`], through
//! `Writer::relabel_block`): the block's `label.*` chunks, the spans of their series, the episodes and workload
//! sessions that start at its relabelled seconds (those of an older version, and those of the current version that
//! a row of the rewrite replaces) and those of the current version past the block that a row of the rewrite contains
//! ([`delete_replaced_rows`]), the day's label rollups and the numeric rollups of the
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
/// The period of [`LABEL_GROUP_ID`] in µs (the collector registers it at 1 s): a stored episode or session ends one
/// period after its last labelled second, so a row whose last second is a block's last tick ends at that tick + 1 s
/// ([`delete_replaced_rows`], BC-3720).
pub const LABEL_PERIOD_US: i64 = 1_000_000;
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

/// The SQL expression of [`kept_key`] for the ticks row `t`, the prefix bound as `$prefix`: NULL, which names no row,
/// when the row's start or tick count is not an integer (review 633-correctness-2, BC-3745). `typeof` takes the type
/// from the record header; the concatenation of a text that a damaged file holds there (STRICT checks the types on
/// write only) read it whole, once per row and per mark compared.
macro_rules! kept_key_sql {
    ($prefix:literal) => {
        concat!(
            "CASE WHEN typeof(t.block_start) = 'integer' AND typeof(t.tick_count) = 'integer' THEN ",
            $prefix,
            " || t.block_start || '/' || t.tick_count END"
        )
    };
}

/// A sealed block of the label group with seconds of an older version.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PendingBlock {
    pub start: Timestamp,
    pub tick_count: u64,
}

/// The sealed blocks of the label group that hold seconds labelled by a version below `version` (or without a
/// version), newest first, without the blocks kept for `version`.
///
/// A ticks row whose start or tick count is not an integer, which only a damaged file holds (STRICT checks the types
/// on write only), is left out (review 633-correctness-2, BC-3745): `typeof` takes the type from the record header,
/// where the kept-mark key built from a text (`kept_key_sql!`) read it whole, and `get::<i64>` failed the whole read on
/// a real. Such a block is not relabelled.
pub fn pending_blocks(
    conn: &Connection,
    labels: &LabelSeries,
    version: u32,
) -> rusqlite::Result<Vec<PendingBlock>> {
    let Some(q) = quantized_version(labels, version) else {
        return Ok(Vec::new());
    };
    let mut st = conn.prepare(concat!(
        "SELECT t.block_start, t.tick_count FROM raw_ticks t \
         JOIN raw_chunk s ON s.series = ?2 AND s.block_start = t.block_start \
         LEFT JOIN raw_chunk v ON v.series = ?3 AND v.block_start = t.block_start \
         WHERE t.sample_group = ?1 AND typeof(t.block_start) = 'integer' AND typeof(t.tick_count) = 'integer' \
         AND s.valid_count > 0 \
         AND (v.id IS NULL OR v.min_value IS NULL OR v.min_value < ?4 OR v.valid_count < s.valid_count) \
         AND NOT EXISTS (SELECT 1 FROM job_state j WHERE j.name = ",
        kept_key_sql!("?5"),
        " AND j.done_until >= ?6) ORDER BY t.block_start DESC"
    ))?;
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
    /// The repairs of damaged keys the store has had ([`crate::key_repair::repairs`]), read before the rows.
    pub repairs: Option<i64>,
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
    let repairs = crate::key_repair::repairs(conn)?;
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
        repairs,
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
    /// this version or a later one only where a row of the rewrite replaces them, and past the block where a row of
    /// the rewrite contains them ([`delete_replaced_rows`], items 607 and 626).
    pub replace_below: u32,
    /// The block keeps seconds of an older version (their inputs are gone): it is recorded as kept for this
    /// version.
    pub kept_for: Option<u32>,
    /// The runs `[first, last + 1 µs)` of the relabelled seconds ([`runs_of`]): only the rows that start in them are
    /// replaced, and every inserted row starts in one, so the rows of kept seconds, of seconds of the current version,
    /// of later hours and of a block gone from the day stay (N3R-F03), except a row of the current version past the
    /// block that a row of the rewrite contains (item 626).
    pub replace_rows_in: Vec<(Timestamp, Timestamp)>,
    /// The block's `label.version` series and its chunk as the plan read it ([`chunk_read`]): the rewrite applies only
    /// to those labels, so a rewrite applied a second time (after a commit timeout, the same plan queued twice) is
    /// `Stale` instead of inserting its rows again (N3R-F04). A chunk refused by its size cap is known by its row and
    /// length (item 518): the kept record of its block applies while they are unchanged.
    pub labels_read: Option<(SeriesId, ChunkRead)>,
    /// The repairs of damaged keys the store had had when the plan read the block ([`LabelBlock::repairs`]): a repair
    /// since then makes chunks readable that the plan did not find, so the rewrite is `Stale` (item 635).
    pub repairs: Option<i64>,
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
            repairs: None,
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
    let next = conn.query_row(
        "SELECT min(block_start) FROM raw_ticks WHERE sample_group = ?1 AND block_start > ?2",
        (i64::from(group.0), start.micros()),
        |r| crate::typed::time_at(r, 0),
    )?;
    let day_end = day_start(start).micros().saturating_add(DAY_US);
    let sealed = crate::seal::sealed_until(conn, group)?.map_or(day_end, Timestamp::micros);
    let end = next.map_or(day_end, |n| n.min(day_end)).min(sealed);
    Ok(Timestamp::from_micros(
        end.max(start.micros().saturating_add(1)),
    ))
}

/// The runs of a rewrite as microsecond ranges, sorted by start, with those that overlap or touch joined, so that a
/// time is in one of the rewrite's runs exactly when [`in_runs`] finds it in these (`apply` checks only each run's
/// bounds, so the runs it is given may overlap or come in any order).
fn merged_runs(runs: &[(Timestamp, Timestamp)]) -> Vec<(i64, i64)> {
    let mut sorted: Vec<(i64, i64)> = runs
        .iter()
        .map(|(a, b)| (a.micros(), b.micros()))
        .filter(|(a, b)| a < b)
        .collect();
    sorted.sort_unstable();
    let mut out: Vec<(i64, i64)> = Vec::with_capacity(sorted.len());
    for (a, b) in sorted {
        match out.last_mut() {
            Some(last) if a <= last.1 => last.1 = last.1.max(b),
            _ => out.push((a, b)),
        }
    }
    out
}

/// Whether `t` is in one of `runs` ([`merged_runs`]): a binary search.
fn in_runs(runs: &[(i64, i64)], t: i64) -> bool {
    let after = runs.partition_point(|(a, _)| *a <= t);
    after
        .checked_sub(1)
        .and_then(|i| runs.get(i))
        .is_some_and(|(_, b)| t < *b)
}

/// The time spans of the rewrite's rows of one key, sorted by start, each with the latest end of the spans up to it.
#[derive(Default)]
struct KeySpans {
    starts: Vec<i64>,
    latest_end: Vec<i64>,
}

impl KeySpans {
    fn new(mut spans: Vec<(i64, i64)>) -> KeySpans {
        spans.sort_unstable();
        let mut latest = i64::MIN;
        let latest_end = spans
            .iter()
            .map(|(_, end)| {
                latest = latest.max(*end);
                latest
            })
            .collect();
        KeySpans {
            starts: spans.iter().map(|(start, _)| *start).collect(),
            latest_end,
        }
    }

    /// Whether one of the spans overlaps `[start, end)`: it starts before `end` and ends after `start`.
    fn overlap(&self, start: i64, end: i64) -> bool {
        let before = self.starts.partition_point(|s| *s < end);
        before
            .checked_sub(1)
            .and_then(|i| self.latest_end.get(i))
            .is_some_and(|e| *e > start)
    }

    /// Whether one of the spans contains `[start, end)`: it starts at or before `start` and ends at or after `end`.
    fn contains(&self, start: i64, end: i64) -> bool {
        let upto = self.starts.partition_point(|s| *s <= start);
        upto.checked_sub(1)
            .and_then(|i| self.latest_end.get(i))
            .is_some_and(|e| *e >= end)
    }

    /// Whether one of the spans ends at or after `end` (the latest end of them all).
    fn reaches(&self, end: i64) -> bool {
        self.latest_end.last().is_some_and(|e| *e >= end)
    }
}

/// The key of a stored or rewritten row as bytes (sessions: the workload; episodes: the resource and the entity), each
/// value tagged and an entity's text with its length, so that two keys are equal exactly when their values are. The
/// stored entity is compared as the bytes SQLite holds, never decoded as UTF-8, as the SQL comparison did.
fn key_bytes(values: &[rusqlite::types::ValueRef<'_>]) -> Vec<u8> {
    use rusqlite::types::ValueRef;
    let mut out = Vec::new();
    for v in values {
        match v {
            ValueRef::Integer(i) => {
                out.push(1);
                out.extend_from_slice(&i.to_le_bytes());
            }
            ValueRef::Text(t) | ValueRef::Blob(t) => {
                out.push(if matches!(v, ValueRef::Text(_)) { 2 } else { 3 });
                out.extend_from_slice(&u64::try_from(t.len()).unwrap_or(u64::MAX).to_le_bytes());
                out.extend_from_slice(t);
            }
            ValueRef::Real(r) => {
                out.push(4);
                out.extend_from_slice(&r.to_bits().to_le_bytes());
            }
            // NULL equals no value in SQL: a key with a NULL matches no row of the rewrite.
            ValueRef::Null => return Vec::new(),
        }
    }
    out
}

/// What [`delete_replaced_rows`] did: the rows it deleted, the rows its searches read (each stored row that ends
/// after the first run's start, once per table), the most ids of rows to delete it held at once, and the steps of a
/// full table scan and the sorts its searches ran (SQLite's statement counters; both 0 while the searches use the end
/// index in its order, item 632).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
struct ReplacedRows {
    deleted: usize,
    read: usize,
    most_held: usize,
    scan_steps: u64,
    sorts: u64,
}

/// The rows of one batch of [`delete_replaced_rows`]: it reads at most this many rows, keeps the ids of those to
/// replace (8 bytes each, at most 32 KiB) and deletes them before it reads the next batch.
const DELETE_BATCH: usize = 4_096;

/// The tables of [`delete_replaced_rows`] and [`row_spans`]: name and key columns (a fixed list, never from the
/// store). The entity is read through its length cap ([`labels::entity_data!`]): NULL past [`labels::MAX_TEXT`]
/// bytes, a key that no row of a rewrite holds ([`key_bytes`]).
const ROW_TABLES: [(&str, &[&str]); 2] = [
    ("episode", &["resource", labels::entity_data!()]),
    ("workload_session", &["workload"]),
];

/// Deletes the stored episodes and sessions that start in one of the runs of relabelled seconds of `rewrite`
/// (`replace_rows_in`) and that its rows replace; returns how many, and how many rows its searches read. A row of a
/// version below `rewrite.replace_below` is always replaced. A row of that version or a later one is replaced only by a
/// row of the rewrite of the same key (sessions: the workload; episodes: the resource and the entity) that overlaps it
/// in time: the same episode or session, derived again; when it ends after the end of the block's last second (the
/// last tick, `past` less 1 µs, plus [`LABEL_PERIOD_US`]: it has a second past the block's last tick), only if a row
/// of the rewrite of its key also ends at or after its end.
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
///
/// Corrected 2026-12-28 (BC-3720): a live row that a row of the rewrite overlaps but that runs on past `past` and
/// past every row of the rewrite of its key is kept too. The replay's later row of that key starts past the block and
/// is not inserted, and the next block is current (never relabelled), so deleting the live row on the overlap alone
/// left its seconds past the rewrite's row in no row: a VRAM episode of 23:30 to 00:40 replaced by a replayed one of
/// 23:30 to 23:58 (the replay read less VRAM, or its warm classifier ended the run before the cold live one after an
/// engine restart) lost 42 minutes. The kept row's seconds up to the rewrite's row's end are stored twice, the cost
/// item 626 accepts past the block. A live row that ends at or before the end of the block's last second lies in the
/// block, whose seconds the replay derives again.
///
/// Corrected 2026-12-29 (BC-3720): that bound was `past` itself, the block's last tick + 1 µs, but a stored row ends
/// at its last second + 1 s, so a live row whose last second is the block's last tick (a row open at the stop that
/// ends the block's data) counted as running on past the block although none of its seconds lies past it, and was
/// kept beside a shorter replayed row of its key: its overlap stored twice, and its seconds after the replayed row's
/// end in a row that the relabelled labels contradict.
///
/// Item 614 (BC-3723): each table is searched once per rewrite, over the rows that end after the first run's start
/// ([`row_search_sql`], the end index), and the runs and the rewrite's rows are tested in memory by binary searches;
/// the rows to replace are then deleted by id. Two deletes per run (and one per row of the rewrite) each searched the
/// end index from the run's start, so a rewrite read (runs) x (rows ending after each run's start): with 43,200 runs
/// and 1,000,000 rows that end far in the future, about 4.3e10 reads in one transaction on the writer thread, which
/// commits no frame meanwhile. A row that ends after the run's start and starts in it is read once here, as before
/// by its run.
///
/// Item 626 (BC-3721): a row of that version or a later one that starts at or after `past` (the block's last tick +
/// 1 µs) is also deleted when a row of the rewrite of the same key contains it in time (starts at or before it and
/// ends at or after it). The replay continues an episode or session across a restart that the stored rows do not show
/// (a restart of the analytics engine without a gap, a stop after which the restarted classifier began no row of the
/// same key within the merge gap, the rows past `ROW_SPANS_MAX`), where the live classifier ended it and began
/// another; when that other row starts past the block, no rule above replaces it, and its seconds were stored twice:
/// in the rewrite's row and in it. The rewrite's row covers each of its seconds. A row that runs on past the
/// rewrite's row is kept (its later seconds would be lost), and so is a row of an older version (the relabel of its
/// own block replaces it). `past` is after every run (`apply` refuses a run that ends after it), so such a row ends
/// after the first run's start and the search reads it with the others, in the same batches.
///
/// Item 628 (BC-3746): the search reads the rows in batches of [`DELETE_BATCH`], in the order of the end index, and
/// deletes each batch's rows to replace before it reads the next, from after the last row read ([`row_search_sql`]),
/// so each row is still read once and at most [`DELETE_BATCH`] ids are held at once. Collecting every id before the
/// first delete held one id per replaced row on the writer thread: a crafted store of 10,000,000 replaceable episodes
/// made a list of about 134 MB (capacity 2^24) in the service, above DEC-81's 100 MB. Each row read must come after
/// the last one in (end, id) order, or the delete fails with SQLITE_CORRUPT ([`out_of_order`]): in an end index whose
/// entries are out of order (a damaged or crafted file), a batch could end before rows it had already read and the
/// next batch read them again, without end, on the writer thread, which has no interrupt. With the check, each index
/// entry is read at most once, so the pass ends whatever the file holds.
///
/// Item 632 (BC-3800): the batches read each row once only while both searches use the end index in its order. A
/// `sqlite_stat1` row in the file that marks the index `unordered` made each search scan or sort its table, (rows /
/// [`DELETE_BATCH`]) scans per rewrite; the opens keep planner statistics out of every connection
/// ([`crate::db::PLANNER_STATISTICS`]), and [`ReplacedRows`] counts the scan steps and sorts of the searches.
fn delete_replaced_rows(
    conn: &Connection,
    rewrite: &Rewrite,
    past: i64,
) -> rusqlite::Result<ReplacedRows> {
    delete_replaced_rows_in_batches(conn, rewrite, past, DELETE_BATCH)
}

/// [`delete_replaced_rows`] with batches of `batch` rows (at least 1): a test reads batches smaller than
/// [`DELETE_BATCH`] to cross their bounds within a few rows.
fn delete_replaced_rows_in_batches(
    conn: &Connection,
    rewrite: &Rewrite,
    past: i64,
    batch: usize,
) -> rusqlite::Result<ReplacedRows> {
    let batch = batch.max(1);
    let runs = merged_runs(&rewrite.replace_rows_in);
    let mut done = ReplacedRows::default();
    let Some(first) = runs.first().map(|(a, _)| *a) else {
        return Ok(done);
    };
    let below = i64::from(rewrite.replace_below);
    // The end of the block's last second: a row that ends at or before it has no second past the block (BC-3720).
    let last_second_end = past.saturating_sub(1).saturating_add(LABEL_PERIOD_US);
    let spans_by_key = |rows: Vec<(Vec<u8>, i64, i64)>| {
        let mut by_key: std::collections::HashMap<Vec<u8>, Vec<(i64, i64)>> =
            std::collections::HashMap::new();
        for (key, start, end) in rows {
            by_key.entry(key).or_default().push((start, end));
        }
        by_key
            .into_iter()
            .map(|(k, v)| (k, KeySpans::new(v)))
            .collect::<std::collections::HashMap<_, _>>()
    };
    let episodes = spans_by_key(
        rewrite
            .episodes
            .iter()
            .map(|e| {
                use rusqlite::types::ValueRef;
                (
                    key_bytes(&[
                        ValueRef::Integer(i64::from(e.resource)),
                        ValueRef::Text(e.entity.as_bytes()),
                    ]),
                    e.start.micros(),
                    e.end.micros(),
                )
            })
            .collect(),
    );
    let sessions = spans_by_key(
        rewrite
            .sessions
            .iter()
            .map(|s| {
                (
                    key_bytes(&[rusqlite::types::ValueRef::Integer(i64::from(s.workload))]),
                    s.start.micros(),
                    s.end.micros(),
                )
            })
            .collect(),
    );
    for ((table, key), spans) in ROW_TABLES.into_iter().zip([&episodes, &sessions]) {
        let [same_end, later_end] = row_search_sql(table, key);
        let mut same_end = conn.prepare(&same_end)?;
        let mut later_end = conn.prepare(&later_end)?;
        let mut delete = conn.prepare(&format!("DELETE FROM {table} WHERE id = ?1"))?;
        let mut ids = Vec::with_capacity(batch.min(DELETE_BATCH));
        // The first batch starts after (first run's start, the largest id): the rows that end after the start.
        let mut after = (first, i64::MAX);
        loop {
            let mut read = 0usize;
            for search in [&mut same_end, &mut later_end] {
                // The rows of the end of the batch's start all end there, so `after.0` is still that end here.
                let left = i64::try_from(batch.saturating_sub(read)).unwrap_or(i64::MAX);
                if left == 0 {
                    break;
                }
                let mut rows = search.query((after.0, after.1, left))?;
                while let Some(row) = rows.next()? {
                    read = read.saturating_add(1);
                    let id: i64 = row.get(0)?;
                    let start: i64 = row.get(1)?;
                    let end: i64 = row.get(2)?;
                    // Each row read must come after the last one in (end, id) order: an end index whose entries are
                    // out of order (a damaged or crafted file that `quick_check` accepts) would otherwise send a
                    // batch back to rows already read, and the loop, whose batches start after the last row read,
                    // would read them again without end (item 628, BC-3746). With this check, no index entry is read
                    // twice, so the search ends after at most one read per entry.
                    if (end, id) <= after {
                        return Err(out_of_order(table));
                    }
                    after = (end, id);
                    // Outside the runs, only a row that starts past the block can be replaced (item 626).
                    let past_block = !in_runs(&runs, start);
                    if past_block && start < past {
                        continue;
                    }
                    let replaced = if row.get::<_, i64>(3)? < below {
                        !past_block
                    } else {
                        let mut values = Vec::with_capacity(key.len());
                        for i in 0..key.len() {
                            values.push(row.get_ref(4 + i)?);
                        }
                        let k = key_bytes(&values);
                        !k.is_empty()
                            && spans.get(&k).is_some_and(|s| {
                                if past_block {
                                    s.contains(start, end)
                                } else {
                                    // A row with a second past the block's last tick that runs on past the
                                    // rewrite's rows of its key stays: its later seconds are in no row of the
                                    // rewrite (BC-3720).
                                    s.overlap(start, end)
                                        && (end <= last_second_end || s.reaches(end))
                                }
                            })
                    };
                    if replaced {
                        ids.push(id);
                    }
                }
            }
            done.read = done.read.saturating_add(read);
            done.most_held = done.most_held.max(ids.len());
            for id in ids.drain(..) {
                done.deleted = done.deleted.saturating_add(delete.execute([id])?);
            }
            if read < batch {
                break;
            }
        }
        for search in [&same_end, &later_end] {
            let count = |status| u64::try_from(search.get_status(status)).unwrap_or(0);
            done.scan_steps = done
                .scan_steps
                .saturating_add(count(rusqlite::StatementStatus::FullscanStep));
            done.sorts = done
                .sorts
                .saturating_add(count(rusqlite::StatementStatus::Sort));
        }
    }
    Ok(done)
}

/// The error of [`delete_replaced_rows`] when the end index of `table` gives a row that does not come after the last
/// one read: the file is damaged (SQLITE_CORRUPT), and the rewrite fails as on any other damaged page.
fn out_of_order(table: &str) -> rusqlite::Error {
    rusqlite::Error::SqliteFailure(
        rusqlite::ffi::Error::new(rusqlite::ffi::SQLITE_CORRUPT),
        Some(format!(
            "the end index of {table} gives its rows out of order"
        )),
    )
}

/// The two searches of a batch of [`delete_replaced_rows`] (`table` and `key`, from [`ROW_TABLES`]), each giving the
/// id, start, end, version and key of at most `?3` rows in the order of end and id: the rows of the end `?1` after
/// the id `?2`, then the rows that end after `?1`. A batch reads the first, then the second up to its size, from
/// after the last row read; the first batch from after (the first run's start, the largest id), that is the rows that
/// end after the start. A row that starts in a run, or at or after the `past` of [`delete_replaced_rows`] (after
/// every run, item 626), ends after the first run's start (CHECK `end_ts > start_ts`), so the first batch keeps every
/// such row, and SQLite searches the end index (`episode_end`, `workload_session_end`, whose entries hold the id after
/// the end) from each batch's first row, in its order: it never scans the whole table, which is kept forever, nor
/// reads again the rows of an end that two batches share (N3R-F06; `the_row_delete_searches_the_end_index`). One
/// search `(end_ts, id) > (?1, ?2)` would: SQLite seeks it by the end only (measured with 1,000,000 rows of one end:
/// 50 ms for a batch of 10, against 0.02 ms for `end_ts = ?1 AND id > ?2`). The start is tested in memory, so that
/// each row the search reads is counted ([`ReplacedRows::read`]); SQLite reads the row for its start either way,
/// which the index does not hold.
fn row_search_sql(table: &str, key: &[&str]) -> [String; 2] {
    let key = key.join(", ");
    let select = format!("SELECT id, start_ts, end_ts, version, {key} FROM {table}");
    [
        format!("{select} WHERE end_ts = ?1 AND id > ?2 ORDER BY id LIMIT ?3"),
        // `?2` is bound and unused (SQLite counts the parameters up to `?3`), so both take the same parameters.
        format!("{select} WHERE end_ts > ?1 ORDER BY end_ts, id LIMIT ?3"),
    ]
}

/// A stored episode or session as the relabel's restart rule reads it ([`row_spans`]): its table, a hash of its key
/// (sessions: the workload; episodes: the resource and the entity, [`key_bytes`]), its start and its end.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RowSpan {
    /// A session (`workload_session`); an episode otherwise.
    pub session: bool,
    /// A hash of the key: equal keys have equal hashes.
    pub key: u64,
    pub start: Timestamp,
    pub end: Timestamp,
}

/// The most rows of each table [`row_spans`] returns: 65,536 of 32 bytes, 2 MiB per table.
pub const ROW_SPANS_MAX: usize = 1 << 16;

/// The stored episodes and sessions that overlap `[from, to)` (end after `from`, start before `to`), at most
/// [`ROW_SPANS_MAX`] of each table, those that end first; rows whose key is NULL, or whose entity is longer than
/// [`labels::MAX_TEXT`] bytes (read through its cap, [`ROW_TABLES`]), are left out. One search of each
/// table over its end index (`end_ts > from`, as [`row_search_sql`]): each row that ends after `from` is read once
/// (BC-3723), whatever the number of gaps the caller tests afterwards. Only the key, start and end are read, never a
/// blob, so a row whose summary or top images do not decode is read like any other.
pub fn row_spans(
    conn: &Connection,
    from: Timestamp,
    to: Timestamp,
) -> rusqlite::Result<Vec<RowSpan>> {
    use std::hash::{Hash, Hasher};
    let mut out = Vec::new();
    for (table, key) in ROW_TABLES {
        let key_count = key.len();
        let mut st = conn.prepare(&row_spans_sql(table, key))?;
        let cap = i64::try_from(ROW_SPANS_MAX).unwrap_or(i64::MAX);
        let mut rows = st.query((from.micros(), to.micros(), cap))?;
        while let Some(row) = rows.next()? {
            let mut values = Vec::with_capacity(key_count);
            for i in 0..key_count {
                values.push(row.get_ref(2 + i)?);
            }
            let k = key_bytes(&values);
            if k.is_empty() {
                continue;
            }
            let mut h = std::hash::DefaultHasher::new();
            k.hash(&mut h);
            out.push(RowSpan {
                session: table == "workload_session",
                key: h.finish(),
                start: Timestamp::from_micros(row.get(0)?),
                end: Timestamp::from_micros(row.get(1)?),
            });
        }
    }
    Ok(out)
}

/// The search of [`row_spans`] (`table` and `key`, from [`ROW_TABLES`]): the start, end and key of the rows that
/// end after `?1` and start before `?2`, by end, at most `?3`; SQLite searches the end index
/// (`the_row_spans_search_the_end_index`).
fn row_spans_sql(table: &str, key: &[&str]) -> String {
    let key = key.join(", ");
    format!(
        "SELECT start_ts, end_ts, {key} FROM {table} WHERE end_ts > ?1 AND start_ts < ?2 ORDER BY end_ts LIMIT ?3"
    )
}

/// Deletes the kept marks ([`kept_key`]) of the group's blocks that no longer exist (compacted, deleted by
/// retention). Item 633 (BC-3745): a name longer than [`jobs::MAX_MARK_NAME_READ`] bytes is no kept mark and is left
/// unread: `substr` of a stored TEXT reads it whole, up to 10^9 bytes (a CASE evaluates in order, and
/// `octet_length` takes the length from the record header). A ticks row whose start or tick count is not an integer
/// keeps no mark, and its text is not read (`kept_key_sql!`, review 633-correctness-2).
fn delete_stale_kept_marks(conn: &Connection, group: GroupId) -> rusqlite::Result<usize> {
    conn.execute(
        concat!(
            "DELETE FROM job_state WHERE CASE WHEN octet_length(name) > ?3 THEN 0 ELSE \
             substr(name, 1, length(?1)) = ?1 AND NOT EXISTS (SELECT 1 FROM raw_ticks t \
             WHERE t.sample_group = ?2 AND job_state.name = ",
            kept_key_sql!("?1"),
            ") END"
        ),
        (KEPT_PREFIX, i64::from(group.0), jobs::MAX_MARK_NAME_READ),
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
    if ticks_blob != rewrite.ticks_blob || crate::key_repair::repairs(&tx)? != rewrite.repairs {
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
    // N3R-F03: the runs of relabelled seconds end at the block's last tick, never past it. A row that starts past
    // the block's last tick is deleted only when it is of the current version or a later one and a rewritten row of
    // its key contains it in time (item 626, `delete_replaced_rows`).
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
    // A binary search over the runs (item 614, BC-3723: a test of every run for each row of the rewrite).
    let runs = merged_runs(&rewrite.replace_rows_in);
    let starts_in_a_run = |t: Timestamp| in_runs(&runs, t.micros());
    if rewrite
        .episodes
        .iter()
        .any(|e| !starts_in_a_run(e.start) || !e.valid())
        || rewrite
            .sessions
            .iter()
            .any(|s| !starts_in_a_run(s.start) || !s.valid())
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
        rows_deleted = delete_replaced_rows(&tx, rewrite, after_last.micros())?.deleted;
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
    delete_stale_kept_marks(&tx, rewrite.group)?;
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
