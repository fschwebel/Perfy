//! Numeric rollups (storage.md §10): per series and UTC day, one row per 60 s bucket (level L1) or per
//! 3600 s bucket (level L2), computed from the valid raw samples in quantized units.
//!
//! Statistics per row: count of valid samples, min, max, exact sum (mean = sum / count), exact
//! nearest-rank p95 (the smallest value with at least 95 % of the samples at or below it) and n_hot
//! (samples above the metric's hot threshold, when the metric has one). L2 adds a fixed-edge histogram
//! when the metric has edges: bucket 0 counts values below the first edge, bucket i values in
//! `[edge(i-1), edge(i))`, the last bucket values at or above the last edge. Histograms with the same
//! edges merge across any range. Thresholds and edges are SI values compared with the dequantized
//! sample; the blob records the ones it was computed with.
//!
//! Rollup blob: envelope kind [`BlobKind::Rollup`], format version [`VERSION`], codec byte 0 (each column
//! carries its own codec). Payload: level (varint, 60 or 3600) | column directory: flags (u8; bit 0 n_hot,
//! bit 1 histogram, histogram only on L2), the hot threshold (f64 LE) if n_hot, the edge count (varint,
//! 1-64) and edges (f64 LE, finite, strictly increasing) if histogram | the count column, one value per
//! row (86 400 / level rows; count 0 marks a gap) | for the non-empty rows only, the columns min, max,
//! sum low 64 bits, sum high 64 bits, p95, then n_hot and the histogram buckets if present. Each column is
//! a codec byte followed by values encoded with [`for64::encode`]. The decoder caps every count before
//! allocating, rejects trailing bytes and checks each row (min <= p95 <= max, count * min <= sum <=
//! count * max, n_hot <= count, histogram total = count).

use crate::bytes::{DecodeError, Reader, Writer, varint_len};
use crate::capped::capped;
use crate::envelope::{self, BlobKind, EnvelopeError};
use crate::for64::{self, Codec};
use crate::quarantine::{CorruptRow, Origin};
use perfy_model::identity::SeriesId;
use perfy_model::time::Timestamp;
use perfy_model::units::Resolution;
use rusqlite::types::ValueRef;
use rusqlite::{Connection, OptionalExtension};
use std::fmt;

/// Format version written by [`encode`] and accepted by [`decode`].
pub const VERSION: u8 = 0;
/// One UTC day in microseconds.
pub const DAY_US: i64 = 86_400_000_000;
/// The most histogram edges a metric may have.
pub const MAX_EDGES: usize = 64;

/// The most bytes of a column of `n` values ([`put_column`]): its codec byte and the values ([`for64::max_len`]).
const fn max_column_len(n: usize) -> usize {
    1 + for64::max_len(n)
}

/// An upper bound of the bytes [`encode`] writes for a rollup of `level` (item 518, BC-3327): the envelope, the
/// level, the flags, a hot threshold, the edges and the histogram on L2 ([`MAX_EDGES`] edges, one bucket more), and
/// every column at its longest for one value per row of the level: the count, minimum, maximum, the two halves of the
/// sum, p95, the hot count and the buckets.
pub const fn max_blob(level: Level) -> usize {
    let rows = level.rows();
    let (edges, buckets) = match level {
        Level::L1 => (0, 0),
        Level::L2 => (varint_len(MAX_EDGES as u64) + 8 * MAX_EDGES, MAX_EDGES + 1),
    };
    envelope::OVERHEAD
        + varint_len(level.seconds() as u64)
        + 1
        + 8
        + edges
        + (7 + buckets) * max_column_len(rows)
}

/// An upper bound of the bytes of a stored rollup blob, of either level (item 518): [`max_blob`] of L1, whose 1 440
/// rows outweigh the histogram of L2 (81 674 bytes against 16 085). Every read of the `rollup` table refuses a longer
/// blob unread ([`rollup_data!`]).
pub const MAX_BLOB: usize = if max_blob(Level::L1) > max_blob(Level::L2) {
    max_blob(Level::L1)
} else {
    max_blob(Level::L2)
};

// `rollup_data!` states the cap as a number: a change of the limits fails the build until it is updated.
const _: () = assert!(MAX_BLOB == 81_674 && max_blob(Level::L2) == 16_085);

/// Why a rollup blob longer than [`MAX_BLOB`] is refused.
pub const TOO_LONG: DecodeError = DecodeError::TooLarge {
    what: "rollup blob size in bytes",
    max: MAX_BLOB as u64,
};

/// Why a rollup value that is no blob is refused (NULL included: the column is NOT NULL).
const NO_BLOB: &str = "rollup that is no blob";

/// The value of a `rollup` row's `data` column `$col` that every read selects in its place (item 518,
/// [`crate::capped::capped_blob!`] with the cap [`MAX_BLOB`] written as a number): the blob when it has at most that
/// many bytes, else -1, unread.
macro_rules! rollup_data {
    ($col:literal) => {
        crate::capped::capped_blob!($col, "81674")
    };
}
pub(crate) use rollup_data;

/// The blob of a rollup row as [`rollup_data!`] selects it; a blob longer than [`MAX_BLOB`] (selected as -1) and a
/// value that is no blob are refused with their reason.
pub(crate) fn stored(value: ValueRef<'_>) -> Result<&[u8], DecodeError> {
    capped(value, TOO_LONG, NO_BLOB)?.ok_or(DecodeError::Invalid(NO_BLOB))
}

/// The most bytes of `metric.histogram_edges` (item 518): [`MAX_EDGES`] edges of 8 bytes ([`edges_to_blob`]); a
/// longer value is refused unread, as edges that are ignored ([`series_params`]).
pub const MAX_EDGES_BLOB: usize = 8 * MAX_EDGES;

// `edges_data!` states the cap as a number: a change of the limits fails the build until it is updated.
const _: () = assert!(MAX_EDGES_BLOB == 512);

/// Why edges longer than [`MAX_EDGES_BLOB`] are refused.
const EDGES_TOO_LONG: DecodeError = DecodeError::TooLarge {
    what: "histogram edges size in bytes",
    max: MAX_EDGES_BLOB as u64,
};

/// Why edges whose length is not a whole number of `f64` values are refused.
const EDGES_UNEVEN: DecodeError = DecodeError::Invalid("histogram edges of an uneven length");

/// The value of `metric.histogram_edges` (of the metric `m`) that [`series_params`] selects in its place (item 518,
/// with the cap [`MAX_EDGES_BLOB`] written as a number): the edges when they have at most that many bytes, else -1,
/// unread.
macro_rules! edges_data {
    () => {
        crate::capped::capped_blob!("m.histogram_edges", "512")
    };
}
// For the test of the numbers (`capped::tests`); the read of this module uses the macro in place.
#[cfg(test)]
pub(crate) use edges_data;

const FLAG_HOT: u8 = 1;
const FLAG_HISTOGRAM: u8 = 2;

/// Rollup level: the bucket length.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Level {
    /// 60 s buckets, kept [`crate::jobs::JobPolicy::l1_days`] (365 days by default; `None`: forever).
    L1,
    /// 3600 s buckets with histograms, kept forever unless the history tier is bounded
    /// ([`crate::jobs::JobPolicy::history_days`]).
    L2,
}

impl Level {
    pub const ALL: [Level; 2] = [Level::L1, Level::L2];

    /// Bucket length in seconds (the `level` column of the `rollup` table).
    pub const fn seconds(self) -> i64 {
        match self {
            Level::L1 => 60,
            Level::L2 => 3600,
        }
    }

    pub const fn bucket_us(self) -> i64 {
        self.seconds() * 1_000_000
    }

    /// Rows per day: 1440 or 24.
    pub const fn rows(self) -> usize {
        (86_400 / self.seconds()) as usize
    }

    pub fn from_seconds(s: i64) -> Option<Level> {
        Level::ALL.into_iter().find(|l| l.seconds() == s)
    }
}

/// The start of the UTC day that contains `t`; within the first, partial day of the `i64` range it is the
/// oldest representable time (BC-66: never an overflow panic).
pub fn day_start(t: Timestamp) -> Timestamp {
    Timestamp::from_micros(t.micros().saturating_sub(t.micros().rem_euclid(DAY_US)))
}

/// Per-metric rollup parameters (SI values).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct RollupParams {
    pub hot_threshold: Option<f64>,
    /// Histogram edges (empty: no histogram).
    pub edges: Vec<f64>,
}

impl RollupParams {
    /// Checks the parameters: a finite threshold, at most [`MAX_EDGES`] finite, strictly increasing edges.
    pub fn validate(&self) -> Result<(), &'static str> {
        if self.hot_threshold.is_some_and(|t| !t.is_finite()) {
            return Err("the hot threshold is not finite");
        }
        if self.edges.len() > MAX_EDGES {
            return Err("too many histogram edges");
        }
        if self.edges.iter().any(|e| !e.is_finite()) || self.edges.windows(2).any(|w| w[0] >= w[1])
        {
            return Err("histogram edges must be finite and strictly increasing");
        }
        Ok(())
    }

    /// The histogram bucket of an SI value.
    pub fn bucket(&self, si: f64) -> usize {
        self.edges.partition_point(|e| *e <= si)
    }
}

/// One bucket. A gap (no valid sample) has every field zero.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct RollupRow {
    pub count: u32,
    pub min: i64,
    pub max: i64,
    pub sum: i128,
    pub p95: i64,
    /// Samples above the hot threshold (0 when the metric has none).
    pub n_hot: u32,
    /// Histogram bucket counts (`edges + 1` values, or empty without histogram).
    pub hist: Vec<u32>,
}

impl RollupRow {
    /// The mean in quantized units (`None` for a gap).
    pub fn mean(&self) -> Option<f64> {
        (self.count > 0).then(|| self.sum as f64 / f64::from(self.count))
    }
}

/// The rollup of one series over one UTC day at one level.
#[derive(Debug, Clone, PartialEq)]
pub struct Rollup {
    pub level: Level,
    /// Parameters the rollup was computed with (the histogram is used on L2 only).
    pub params: RollupParams,
    /// [`Level::rows`] rows.
    pub rows: Vec<RollupRow>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RollupError {
    Envelope(EnvelopeError),
    Decode(DecodeError),
    UnknownCodec(u8),
    /// The rollup to encode is inconsistent (wrong row count, histogram length, parameters).
    Inconsistent(&'static str),
}

impl fmt::Display for RollupError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            RollupError::Envelope(e) => write!(f, "rollup envelope: {e}"),
            RollupError::Decode(e) => write!(f, "rollup payload: {e}"),
            RollupError::UnknownCodec(c) => write!(f, "unknown rollup column codec {c}"),
            RollupError::Inconsistent(what) => write!(f, "inconsistent rollup: {what}"),
        }
    }
}

impl std::error::Error for RollupError {}

impl From<EnvelopeError> for RollupError {
    fn from(e: EnvelopeError) -> Self {
        RollupError::Envelope(e)
    }
}

impl From<DecodeError> for RollupError {
    fn from(e: DecodeError) -> Self {
        RollupError::Decode(e)
    }
}

/// Nearest-rank p95 of `values` (reordered in place); `values` must not be empty.
fn p95(values: &mut [i64]) -> i64 {
    let n = values.len();
    // The smallest rank r with r / n >= 0.95, in integers.
    let rank = (95 * n).div_ceil(100).max(1);
    *values.select_nth_unstable(rank - 1).1
}

/// Computes the rollup of one day from the series' valid samples `(tick, quantized value)` in time
/// order; samples outside `[day, day + 1 day)` are ignored.
pub fn compute(
    level: Level,
    day: Timestamp,
    samples: &[(Timestamp, i64)],
    resolution: Resolution,
    params: &RollupParams,
) -> Rollup {
    let histogram = level == Level::L2 && !params.edges.is_empty();
    let buckets = if histogram { params.edges.len() + 1 } else { 0 };
    let mut rows = vec![
        RollupRow {
            hist: vec![0; buckets],
            ..RollupRow::default()
        };
        level.rows()
    ];
    let mut scratch: Vec<i64> = Vec::new();
    let mut current: Option<usize> = None;
    let flush = |row: &mut RollupRow, scratch: &mut Vec<i64>| {
        if !scratch.is_empty() {
            row.p95 = p95(scratch);
            scratch.clear();
        }
    };
    for &(t, q) in samples {
        let offset = t.micros().wrapping_sub(day.micros());
        if !(0..DAY_US).contains(&offset) {
            continue;
        }
        let index = (offset / level.bucket_us()) as usize;
        if current != Some(index) {
            if let Some(c) = current {
                flush(&mut rows[c], &mut scratch);
            }
            current = Some(index);
        }
        let row = &mut rows[index];
        if row.count == 0 {
            row.min = q;
            row.max = q;
        } else {
            row.min = row.min.min(q);
            row.max = row.max.max(q);
        }
        row.count += 1;
        row.sum += i128::from(q);
        scratch.push(q);
        if params.hot_threshold.is_some() || histogram {
            let si = resolution.dequantize(q);
            if params.hot_threshold.is_some_and(|h| si > h) {
                row.n_hot += 1;
            }
            if histogram {
                row.hist[params.bucket(si)] += 1;
            }
        }
    }
    if let Some(c) = current {
        flush(&mut rows[c], &mut scratch);
    }
    let params = RollupParams {
        hot_threshold: params.hot_threshold,
        edges: if histogram {
            params.edges.clone()
        } else {
            Vec::new()
        },
    };
    Rollup {
        level,
        params,
        rows,
    }
}

/// What a tiered query reads of one bucket: its valid samples, their minimum and maximum and their mean, in
/// quantized units. `count` 0 is a gap.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct BucketEnvelope {
    pub count: u32,
    pub min: i64,
    pub max: i64,
    /// [`RollupRow::mean`]; 0 for a gap.
    pub mean: f64,
}

impl From<&RollupRow> for BucketEnvelope {
    fn from(row: &RollupRow) -> Self {
        BucketEnvelope {
            count: row.count,
            min: row.min,
            max: row.max,
            mean: row.mean().unwrap_or(0.0),
        }
    }
}

/// The [`BucketEnvelope`] of every bucket of one day from the series' valid samples `(tick, quantized value)`:
/// the counts, minima, maxima and means [`compute`] gives, without its percentile, hot count and histogram (a
/// query of a day without a stored rollup reads none of them). Samples outside `[day, day + 1 day)` are ignored.
pub fn envelope(
    level: Level,
    day: Timestamp,
    samples: impl IntoIterator<Item = (Timestamp, i64)>,
) -> Vec<BucketEnvelope> {
    let mut sums: Vec<(u32, i64, i64, i128)> = vec![(0, 0, 0, 0); level.rows()];
    for (t, q) in samples {
        let offset = t.micros().wrapping_sub(day.micros());
        if !(0..DAY_US).contains(&offset) {
            continue;
        }
        let bucket = usize::try_from(offset / level.bucket_us())
            .ok()
            .and_then(|i| sums.get_mut(i));
        let Some((count, min, max, sum)) = bucket else {
            continue;
        };
        if *count == 0 {
            *min = q;
            *max = q;
        } else {
            *min = (*min).min(q);
            *max = (*max).max(q);
        }
        *count = count.saturating_add(1);
        *sum = sum.saturating_add(i128::from(q));
    }
    sums.into_iter()
        .map(|(count, min, max, sum)| BucketEnvelope {
            count,
            min,
            max,
            mean: if count > 0 {
                sum as f64 / f64::from(count)
            } else {
                0.0
            },
        })
        .collect()
}

fn put_column(w: &mut Writer, values: &[i64]) {
    let (codec, bytes) = for64::encode(values);
    w.u8(codec as u8);
    w.bytes(&bytes);
}

fn get_column(r: &mut Reader, n: usize) -> Result<Vec<i64>, RollupError> {
    let byte = r.u8()?;
    let codec = Codec::from_byte(byte).ok_or(RollupError::UnknownCodec(byte))?;
    Ok(for64::decode(codec, n, r)?)
}

/// Encodes a rollup blob.
pub fn encode(rollup: &Rollup) -> Result<Vec<u8>, RollupError> {
    let level = rollup.level;
    let p = &rollup.params;
    p.validate().map_err(RollupError::Inconsistent)?;
    if rollup.rows.len() != level.rows() {
        return Err(RollupError::Inconsistent(
            "row count differs from the level",
        ));
    }
    if level == Level::L1 && !p.edges.is_empty() {
        return Err(RollupError::Inconsistent("histograms exist on L2 only"));
    }
    let buckets = if p.edges.is_empty() {
        0
    } else {
        p.edges.len() + 1
    };
    if rollup.rows.iter().any(|r| r.hist.len() != buckets) {
        return Err(RollupError::Inconsistent(
            "histogram length differs from the edges",
        ));
    }
    let mut w = Writer::new();
    w.varint(level.seconds() as u64);
    let flags = if p.hot_threshold.is_some() {
        FLAG_HOT
    } else {
        0
    } | if buckets > 0 { FLAG_HISTOGRAM } else { 0 };
    w.u8(flags);
    if let Some(h) = p.hot_threshold {
        w.bytes(&h.to_le_bytes());
    }
    if buckets > 0 {
        w.varint(p.edges.len() as u64);
        for e in &p.edges {
            w.bytes(&e.to_le_bytes());
        }
    }
    put_column(
        &mut w,
        &rollup
            .rows
            .iter()
            .map(|r| i64::from(r.count))
            .collect::<Vec<_>>(),
    );
    let full: Vec<&RollupRow> = rollup.rows.iter().filter(|r| r.count > 0).collect();
    let column = |f: &dyn Fn(&RollupRow) -> i64| full.iter().map(|r| f(r)).collect::<Vec<i64>>();
    put_column(&mut w, &column(&|r| r.min));
    put_column(&mut w, &column(&|r| r.max));
    put_column(&mut w, &column(&|r| r.sum as i64));
    put_column(&mut w, &column(&|r| (r.sum >> 64) as i64));
    put_column(&mut w, &column(&|r| r.p95));
    if p.hot_threshold.is_some() {
        put_column(&mut w, &column(&|r| i64::from(r.n_hot)));
    }
    for b in 0..buckets {
        put_column(&mut w, &column(&|r| i64::from(r.hist[b])));
    }
    Ok(envelope::seal(BlobKind::Rollup, VERSION, 0, &w.into_vec()))
}

fn f64_le(r: &mut Reader) -> Result<f64, DecodeError> {
    let bytes = r.bytes(8)?;
    let mut a = [0u8; 8];
    a.copy_from_slice(bytes);
    Ok(f64::from_le_bytes(a))
}

fn to_u32(v: i64, what: &'static str) -> Result<u32, DecodeError> {
    u32::try_from(v).map_err(|_| DecodeError::Invalid(what))
}

/// Verifies and decodes a rollup blob.
pub fn decode(blob: &[u8]) -> Result<Rollup, RollupError> {
    let opened = envelope::open(blob, BlobKind::Rollup, &[VERSION])?;
    if opened.codec != 0 {
        return Err(RollupError::UnknownCodec(opened.codec));
    }
    let mut r = Reader::new(opened.payload);
    let seconds = r.varint()?;
    let level = i64::try_from(seconds)
        .ok()
        .and_then(Level::from_seconds)
        .ok_or(DecodeError::Invalid("unknown rollup level"))?;
    let flags = r.u8()?;
    if flags & !(FLAG_HOT | FLAG_HISTOGRAM) != 0 {
        return Err(DecodeError::Invalid("unknown rollup column flags").into());
    }
    let hot_threshold = if flags & FLAG_HOT != 0 {
        Some(f64_le(&mut r)?)
    } else {
        None
    };
    let mut edges = Vec::new();
    if flags & FLAG_HISTOGRAM != 0 {
        if level != Level::L2 {
            return Err(DecodeError::Invalid("histograms exist on L2 only").into());
        }
        let k = r.count("histogram edges", MAX_EDGES as u64)?;
        if k == 0 {
            return Err(DecodeError::Invalid("a histogram without edges").into());
        }
        for _ in 0..k {
            edges.push(f64_le(&mut r)?);
        }
    }
    let params = RollupParams {
        hot_threshold,
        edges,
    };
    params
        .validate()
        .map_err(|_| DecodeError::Invalid("invalid hot threshold or histogram edges"))?;
    let counts = get_column(&mut r, level.rows())?;
    let mut rows = Vec::with_capacity(level.rows());
    for c in counts {
        rows.push(RollupRow {
            count: to_u32(c, "rollup count out of range")?,
            ..RollupRow::default()
        });
    }
    let m = rows.iter().filter(|row| row.count > 0).count();
    let mins = get_column(&mut r, m)?;
    let maxs = get_column(&mut r, m)?;
    let lows = get_column(&mut r, m)?;
    let highs = get_column(&mut r, m)?;
    let p95s = get_column(&mut r, m)?;
    let hots = if hot_threshold.is_some() {
        Some(get_column(&mut r, m)?)
    } else {
        None
    };
    let buckets = if params.edges.is_empty() {
        0
    } else {
        params.edges.len() + 1
    };
    let mut hist_columns = Vec::with_capacity(buckets);
    for _ in 0..buckets {
        hist_columns.push(get_column(&mut r, m)?);
    }
    r.finish()?;
    let mut k = 0;
    for row in rows.iter_mut() {
        row.hist = vec![0; buckets];
        if row.count == 0 {
            continue;
        }
        row.min = mins[k];
        row.max = maxs[k];
        row.sum = (i128::from(highs[k]) << 64) | i128::from(lows[k] as u64);
        row.p95 = p95s[k];
        if let Some(h) = &hots {
            row.n_hot = to_u32(h[k], "n_hot out of range")?;
        }
        let mut total: u64 = 0;
        for (b, column) in hist_columns.iter().enumerate() {
            row.hist[b] = to_u32(column[k], "histogram count out of range")?;
            total += u64::from(row.hist[b]);
        }
        let n = i128::from(row.count);
        let consistent = row.min <= row.p95
            && row.p95 <= row.max
            && n * i128::from(row.min) <= row.sum
            && row.sum <= n * i128::from(row.max)
            && row.n_hot <= row.count
            && (buckets == 0 || total == u64::from(row.count));
        if !consistent {
            return Err(DecodeError::Invalid("rollup row statistics are inconsistent").into());
        }
        k += 1;
    }
    Ok(Rollup {
        level,
        params,
        rows,
    })
}

/// A histogram over a range: fixed edges and merged bucket counts.
#[derive(Debug, Clone, PartialEq)]
pub struct Histogram {
    pub edges: Vec<f64>,
    pub counts: Vec<u64>,
}

impl Histogram {
    pub fn new(edges: &[f64]) -> Histogram {
        Histogram {
            edges: edges.to_vec(),
            counts: vec![0; edges.len() + 1],
        }
    }

    /// Adds the histogram of every row; returns false (and adds nothing) if the edges differ.
    pub fn merge(&mut self, rollup: &Rollup) -> bool {
        if rollup.params.edges != self.edges || self.edges.is_empty() {
            return false;
        }
        for row in &rollup.rows {
            for (total, n) in self.counts.iter_mut().zip(&row.hist) {
                *total += u64::from(*n);
            }
        }
        true
    }

    /// Samples at or above edge `i` (for example, time above a threshold at 1 Hz).
    pub fn at_or_above(&self, edge: usize) -> u64 {
        self.counts.iter().skip(edge.saturating_add(1)).sum()
    }
}

/// The resolution and rollup parameters of a series (from its metric).
pub fn series_params(
    conn: &Connection,
    series: SeriesId,
) -> rusqlite::Result<Option<(Resolution, RollupParams)>> {
    // Item 518 (BC-3327): the edges through their size cap, so a longer value is refused unread (and ignored, as
    // edges that do not decode).
    type Edges = Result<Option<Vec<f64>>, DecodeError>;
    let row: Option<(f64, Option<f64>, Edges)> = conn
        .query_row(
            concat!(
                "SELECT s.scale, m.hot_threshold, ",
                edges_data!(),
                " FROM series s JOIN metric m ON m.id = s.metric WHERE s.id = ?1"
            ),
            [i64::from(series.0)],
            |r| {
                let edges = capped(r.get_ref(2)?, EDGES_TOO_LONG, "edges that are no blob")
                    .map(|b| b.map(edges_from_blob));
                Ok((
                    r.get(0)?,
                    r.get(1)?,
                    edges.and_then(|e| e.map(|e| e.ok_or(EDGES_UNEVEN)).transpose()),
                ))
            },
        )
        .optional()?;
    Ok(row.and_then(|(scale, hot, edges)| {
        let resolution = Resolution::new(scale)?;
        // Parameters are validated when they are set; anything else is ignored rather than trusted.
        let params = match edges {
            Err(_) => None,
            Ok(Some(edges)) => Some(RollupParams {
                hot_threshold: hot,
                edges,
            }),
            Ok(None) => Some(RollupParams {
                hot_threshold: hot,
                edges: Vec::new(),
            }),
        }
        .filter(|p| p.validate().is_ok())
        .unwrap_or_default();
        Some((resolution, params))
    }))
}

/// Edges as stored in `metric.histogram_edges`: f64 little-endian values.
pub fn edges_to_blob(edges: &[f64]) -> Vec<u8> {
    edges.iter().flat_map(|e| e.to_le_bytes()).collect()
}

/// Edges from `metric.histogram_edges`; `None` if the length is not a whole number of f64 values.
fn edges_from_blob(blob: &[u8]) -> Option<Vec<f64>> {
    let (values, rest) = blob.as_chunks::<8>();
    rest.is_empty()
        .then(|| values.iter().map(|c| f64::from_le_bytes(*c)).collect())
}

/// Inserts a rollup row; an existing row for the same level, series and day is left as it is.
pub fn store(
    conn: &Connection,
    series: SeriesId,
    day: Timestamp,
    rollup: &Rollup,
) -> Result<(), StoreError> {
    let blob = encode(rollup).map_err(StoreError::Rollup)?;
    conn.execute(
        "INSERT INTO rollup (level, series, day, data) VALUES (?1, ?2, ?3, ?4) \
         ON CONFLICT (level, series, day) DO NOTHING",
        (
            rollup.level.seconds(),
            i64::from(series.0),
            day.micros(),
            blob,
        ),
    )
    .map_err(StoreError::Sqlite)?;
    Ok(())
}

#[derive(Debug)]
pub enum StoreError {
    Sqlite(rusqlite::Error),
    Rollup(RollupError),
}

impl fmt::Display for StoreError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            StoreError::Sqlite(e) => write!(f, "SQLite: {e}"),
            StoreError::Rollup(e) => write!(f, "{e}"),
        }
    }
}

impl StoreError {
    /// The SQLite error it wraps (`None`: another error; BC-2987).
    pub fn sqlite(&self) -> Option<&rusqlite::Error> {
        match self {
            StoreError::Sqlite(e) => Some(e),
            StoreError::Rollup(_) => None,
        }
    }
}

impl std::error::Error for StoreError {}

impl From<rusqlite::Error> for StoreError {
    fn from(e: rusqlite::Error) -> Self {
        StoreError::Sqlite(e)
    }
}

/// The stored rollups of a series at one level for the days in `[from_day, to_day)`, in day order;
/// rows that fail to decode, or whose blob is longer than [`MAX_BLOB`] (refused unread, item 518), are reported as
/// corrupt (their days read as gaps). Only the rows whose `day` is a UTC midnight are read ([`load`], item 643).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct StoredRollups {
    pub days: Vec<(Timestamp, Rollup)>,
    pub corrupt: Vec<CorruptRow>,
}

/// [`StoredRollups`] of `series` at `level` for the days in `[from_day, to_day)`.
///
/// Item 643 (BC-3890): a row whose `day` is not a UTC midnight (`day % DAY_US != 0`, which no writer stores: a damaged
/// or crafted store) is left unread, neither decoded nor reported, and its day reads as its midnight row gives it.
/// Before, every such row in the range was decoded and held, so the UNIQUE (level, series, day) key no longer bounded
/// the read of one day to one row (rows at `day` = D + k µs were all decoded by a read of day D, about 115 KB each),
/// and the day merge of [`crate::query`] never consumed such a row, so every later day of the series and level read as
/// a gap.
///
/// BOUND: at most one row per UTC midnight in the range held, each blob through [`MAX_BLOB`] and decoded as it is read,
/// then dropped or kept in [`StoredRollups::days`]. Time: one step of the key's index per row of the series and level
/// stored in the range, a row left out included (the midnight filter is checked row by row, without a read of its
/// blob), so the rows of a crafted store at `day` = D + k µs still add one step each; a reader of one day reads it by
/// its key ([`load_day`]).
pub fn load(
    conn: &Connection,
    series: SeriesId,
    level: Level,
    from_day: Timestamp,
    to_day: Timestamp,
) -> rusqlite::Result<StoredRollups> {
    // Item 518 (BC-3327): each blob through its size cap, decoded as it is read (one blob at a time).
    let mut st = conn.prepare(concat!(
        "SELECT id, day, ",
        rollup_data!("data"),
        " FROM rollup WHERE level = ?1 AND series = ?2 AND day >= ?3 AND day < ?4 AND day % ?5 = 0 \
         ORDER BY day"
    ))?;
    let rows = st.query((
        level.seconds(),
        i64::from(series.0),
        from_day.micros(),
        to_day.micros(),
        DAY_US,
    ))?;
    read_rows(rows, level)
}

/// The query of [`load_day`]: the row of the key (level, series, day).
const DAY_SQL: &str = concat!(
    "SELECT id, day, ",
    rollup_data!("data"),
    " FROM rollup WHERE level = ?1 AND series = ?2 AND day = ?3"
);

/// [`StoredRollups`] of `series` at `level` for the UTC day that starts at `day`, read by its key (level, series, day);
/// nothing when `day` is not a UTC midnight.
///
/// Item 643 (review 643-correctness-1, BC-3890): the reader of one day (`timeline` in perfy-collector, the ticks of a
/// label block whose raw rows are gone) read it with [`load`] over `[day, day + 24 h)`, which holds one row but steps
/// through every index entry of the range, so rows of a crafted store at `day` = D + k µs made each read take time in
/// proportion to their number (about 20 ms per read at 3 × 10^5 such rows, measured with SQLite 3.50.4 outside the
/// bundled build), and a per-minute timeline repeats that read for each block left out.
///
/// BOUND: one search of the UNIQUE key's index, whatever else the series and level hold, and at most one row, its blob
/// through [`MAX_BLOB`] and decoded as it is read.
pub fn load_day(
    conn: &Connection,
    series: SeriesId,
    level: Level,
    day: Timestamp,
) -> rusqlite::Result<StoredRollups> {
    if day.micros().rem_euclid(DAY_US) != 0 {
        return Ok(StoredRollups::default());
    }
    let mut st = conn.prepare(DAY_SQL)?;
    let rows = st.query((level.seconds(), i64::from(series.0), day.micros()))?;
    read_rows(rows, level)
}

/// The rows of a query of `rollup` selecting `id, day` and [`rollup_data!`], decoded one at a time ([`StoredRollups`]).
fn read_rows(mut rows: rusqlite::Rows<'_>, level: Level) -> rusqlite::Result<StoredRollups> {
    let mut out = StoredRollups::default();
    while let Some(r) = rows.next()? {
        let id: i64 = r.get(0)?;
        let day = Timestamp::from_micros(r.get(1)?);
        let decoded = stored(r.get_ref(2)?)
            .map_err(|e| e.to_string())
            .and_then(|blob| decode(blob).map_err(|e| e.to_string()));
        let reason = match decoded {
            Ok(rollup) if rollup.level == level => {
                out.days.push((day, rollup));
                continue;
            }
            Ok(_) => "rollup level differs from its row".to_owned(),
            Err(reason) => reason,
        };
        out.corrupt.push(CorruptRow {
            origin: Origin::Rollup,
            id,
            ts: day,
            reason,
        });
    }
    Ok(out)
}

#[cfg(test)]
#[path = "rollup_tests.rs"]
mod tests;
