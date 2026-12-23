//! Tiered queries (storage.md §11): the M4 envelope of one series over `[from, to)` in `px` pixel columns,
//! from raw samples, 1-min rollups (L1) or 1-h rollups (L2), with the tier used and the gaps.
//!
//! Tier choice: the finest tier whose number of input points over the range is at most
//! [`MAX_POINTS_PER_PX`] per pixel column (raw: range / sampling period; L1: range / 60 s; L2: range /
//! 3600 s), and whose data still exists at `from` (raw data before the `retention/raw` mark and L1 rollups
//! before the `retention/l1` mark are deleted). L2 has no coarser tier: with a bounded history tier (#87), its days
//! before the `retention/l2` mark are deleted and read as gaps, like the L1 days before `retention/l1`. For a 1 Hz
//! series and 1920 columns this gives raw up to
//! 26.7 h, L1 up to 66.7 days and L2 beyond, the research thresholds ("about 1 day", "about 2 months").
//!
//! Rollup tiers read the stored rollups of the days before the `rollup` mark and compute the buckets of
//! later days (today, and yesterday before the daily job ran) from the raw samples on the fly, with the
//! values a rollup holds ([`rollup::envelope`]); the sealed part of such a day is kept for the views of a
//! database ([`crate::sealed_days`]), and a range that starts after it does not read it. A rollup bucket enters
//! the envelope at its start (or at `from` for the first, partial bucket) with its minimum, maximum, mean and sample
//! count. A bucket with one valid sample is no gap, so the time a column's data covers is its sample count times the
//! series' sampling period ([`QueryResult::period_us`]), not the column less its gaps.
//!
//! Gaps: on the raw tier, every interval between consecutive ticks of the series' group longer than 1.5
//! sampling periods (and before the first or after the last tick of the range); on rollup tiers, every
//! run of buckets without a valid sample. Gaps are clipped to `[from, to)`. Rollup gaps that touch are merged (a run
//! of empty buckets, days without a rollup); raw-tier gaps that touch are kept apart (item 548): they touch only at a
//! tick, which holds a sample, and a gap runs from the last tick before it to the first tick after it, so one gap
//! over both would hide that sample and its time from the gap parts ([`crate::event::GapCauses::parts`]).
//!
//! IMPLAUSIBLE samples (DEC-125) enter no tier: the raw envelope and the rollups skip them like invalid samples
//! (they are not gaps on the raw tier, whose gaps follow the ticks).
//!
//! Kept blocks (item 506): a caller that asks the same series again over ranges of the same sealed blocks (a pipe
//! connection's `QuerySeries` requests, `perfy export`'s 2 h windows of a compacted day) passes a
//! [`DecodedBlocks`] ([`crate::view::StoreView::query_series_kept`]); the raw tier then reads through it, and a block
//! whose rows hold the bytes it was decoded from is not decoded again ([`crate::kept_blocks`]). The result is that
//! of the query without it.

use crate::chunk::ChunkSample;
use crate::event::GapSlack;
use crate::jobs::{self, RETENTION_L1_KEY, RETENTION_RAW_KEY, ROLLUP_KEY};
use crate::kept_blocks::DecodedBlocks;
use crate::m4::{Column, Item, M4Builder, M4Error};
use crate::open_block::OpenBlock;
use crate::quarantine::CorruptRow;
use crate::reader::{
    ReadError, SeriesMeta, read_open_samples, read_samples_of, read_samples_with, series_meta,
};
use crate::retention::RETENTION_L2_KEY;
use crate::rollup::{self, BucketEnvelope, DAY_US, Level, day_start};
use crate::seal;
use crate::sealed_days::{Key, Rows, SealedDays};
use perfy_model::frame::GroupId;
use perfy_model::identity::SeriesId;
use perfy_model::time::Timestamp;
use rusqlite::Connection;
use std::cell::RefCell;
use std::collections::BTreeMap;
use std::fmt;
use std::sync::Arc;

/// The most input points per pixel column a tier may give.
pub const MAX_POINTS_PER_PX: i64 = 50;

/// The oldest `from` a query accepts: 2000-01-01T00:00:00Z. Query ranges come from pipe clients, so they are
/// bounded before any arithmetic on them (BC-66), and a range of every representable time cannot keep a query
/// thread busy for hours.
pub const QUERY_MIN: Timestamp = Timestamp::from_secs(946_684_800);
/// The latest `to` a query accepts: 2200-01-01T00:00:00Z.
pub const QUERY_MAX: Timestamp = Timestamp::from_secs(7_258_118_400);

/// Whether `[from, to)` lies within [`QUERY_MIN`, `QUERY_MAX`].
pub fn range_is_valid(from: Timestamp, to: Timestamp) -> bool {
    QUERY_MIN <= from && to <= QUERY_MAX
}

/// Where the values of a query come from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Tier {
    Raw,
    L1,
    L2,
}

impl Tier {
    fn level(self) -> Option<Level> {
        match self {
            Tier::Raw => None,
            Tier::L1 => Some(Level::L1),
            Tier::L2 => Some(Level::L2),
        }
    }
}

/// An interval without data.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Gap {
    pub from: Timestamp,
    pub to: Timestamp,
}

/// The answer to a query.
#[derive(Debug, Clone, PartialEq)]
pub struct QueryResult {
    pub tier: Tier,
    /// The series' sampling period, µs: with a column's sample count ([`Column::count`]) it gives the time the
    /// column's data covers, on every tier.
    pub period_us: i64,
    pub columns: Vec<Column>,
    pub gaps: Vec<Gap>,
    /// Stored rows that failed to decode (their data reads as a gap).
    pub corrupt: Vec<CorruptRow>,
    /// Item 584 (BC-977): where the stored rollups the query read start within the range: the range's start, or on a
    /// rollup tier the start of the first day the tier's retention did not delete (the days that start before its
    /// mark read as gaps, whatever else is stored), whichever is later; the range's end when the retention deleted
    /// every day of it. The range reads stored rollups over `[rolled_from, raw_from)`. Item 610: a day boundary the
    /// query used, not the mark itself, which only a damaged or edited store holds off a midnight.
    pub rolled_from: Timestamp,
    /// Item 584 (BC-977): where the part of the range read from raw data starts; it runs to the range's end. The
    /// range's start on the raw tier; on a rollup tier, the start of the first day that starts at or after the daily
    /// job's rollup mark ([`crate::jobs::ROLLUP_KEY`]; the days that start before it read their stored rollups) and
    /// that the retention did not delete, or the range's start when later; the range's end when the query read no raw
    /// data. Never before [`QueryResult::rolled_from`]. A reader learns from it whether a raw row moved to quarantine
    /// lay in what the query read from raw data (where it reads as a gap) or in a day read from its stored rollup.
    pub raw_from: Timestamp,
}

/// The least join and window of a result's gaps, µs ([`QueryResult::gap_slack`]): the time a source may take, beyond
/// its period, to give its first sample after a resume. Measured on the development PC over the 21 resumes stored in
/// the 60 days to 2026-12-20 (each stored Suspend and Resume and every series' stored gaps around them, read over the
/// pipe): the gaps of the series of a 1 s period ended at most 3.5 s after the Resume, 22 s for a disk latency series
/// on the minute tier. A minute keeps that inside the sleep. The frame timing, the classifier's label series, the
/// agent's game list and the disk latencies (no read or write) started 1 to 9 minutes after some resumes: a time
/// without data of their own, which keeps its part.
pub const MIN_GAP_SLACK_US: i64 = 60_000_000;

impl QueryResult {
    /// The margins of this result's gaps ([`crate::event::GapCauses::parts`]), µs:
    ///
    /// - the join, the longest piece of a gap that nothing explains and that still joins the sleep (or other cause)
    ///   beside it: 2.5 times the series' period, and at least [`MIN_GAP_SLACK_US`]. A series' last tick comes at
    ///   most a period before a Suspend. After a Resume, a counter's first sample is invalid (its baseline is dropped
    ///   at the resume), so its first valid sample, which ends its gap on a rollup tier, is its second tick, up to two
    ///   periods after the lane wakes; the half period allows for a lane that wakes late, as the gap limit does (1.5
    ///   periods). Measured over the same 21 resumes: the gap of an NVMe counter (period 30 s, join 75 s) ended up to
    ///   59.6 s after the Resume on the minute tier, and once 109.4 s, when the slow lane's first tick came late (that
    ///   time stays no data); the volume series (period 60 s, join 150 s) 109.4 s; the ATA series (period 600 s)
    ///   591.4 s;
    /// - the window, how far from a gap's ends its events count: the join, and at least one bucket on a rollup tier,
    ///   whose gaps are whole empty buckets: the Suspend and the Resume of a sleep lie in the partly filled buckets
    ///   beside them, up to an hour away on the hour tier. The bucket stays out of the join, so a series' own hour
    ///   without data beside a sleep of seconds keeps its part there.
    pub fn gap_slack(&self) -> GapSlack {
        let join = (self.period_us.saturating_mul(5) / 2).max(MIN_GAP_SLACK_US);
        let bucket = self.tier.level().map_or(0, Level::bucket_us);
        GapSlack {
            window_us: join.max(bucket),
            join_us: join,
        }
    }
}

#[derive(Debug)]
pub enum QueryError {
    /// `from` or `to` lies outside [`QUERY_MIN`, `QUERY_MAX`].
    Range {
        from: Timestamp,
        to: Timestamp,
    },
    Read(ReadError),
    Sqlite(rusqlite::Error),
    M4(M4Error),
}

impl fmt::Display for QueryError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            QueryError::Range { from, to } => write!(
                f,
                "the range [{}, {}) µs leaves 2000-01-01 to 2200-01-01 UTC",
                from.micros(),
                to.micros()
            ),
            QueryError::Read(e) => write!(f, "{e}"),
            QueryError::Sqlite(e) => write!(f, "SQLite: {e}"),
            QueryError::M4(e) => write!(f, "{e}"),
        }
    }
}

impl std::error::Error for QueryError {}

impl From<ReadError> for QueryError {
    fn from(e: ReadError) -> Self {
        QueryError::Read(e)
    }
}

impl From<rusqlite::Error> for QueryError {
    fn from(e: rusqlite::Error) -> Self {
        QueryError::Sqlite(e)
    }
}

impl From<M4Error> for QueryError {
    fn from(e: M4Error) -> Self {
        QueryError::M4(e)
    }
}

/// The tier for a range of `span_us` in `px` columns of a series sampled every `period_us`, by the
/// points-per-pixel rule only.
pub fn tier_for_span(period_us: i64, span_us: i64, px: u32) -> Tier {
    let budget = MAX_POINTS_PER_PX.saturating_mul(i64::from(px));
    let points = |step: i64| span_us / step.max(1);
    if points(period_us) <= budget {
        Tier::Raw
    } else if points(Level::L1.bucket_us()) <= budget {
        Tier::L1
    } else {
        Tier::L2
    }
}

/// What the queries of one snapshot share (P-F14 of the 0.2.4 audit): the job marks and the sealed-until marks
/// they read, each read once, and the readers' cache of sealed days. Inside one read transaction the marks do
/// not change, and every series of a request asked for them again. A memo must not outlive its snapshot: a
/// view keeps one for its life, and a caller without a view passes a new one per query.
#[derive(Debug, Default)]
pub struct SnapshotMemo {
    marks: RefCell<BTreeMap<&'static str, Option<Timestamp>>>,
    sealed_until: RefCell<BTreeMap<GroupId, Option<Timestamp>>>,
    /// Count and newest id of the ticks rows of a group and UTC day.
    ticks_rows: RefCell<BTreeMap<(GroupId, Timestamp), (i64, i64)>>,
    sealed_days: Option<Arc<SealedDays>>,
}

impl SnapshotMemo {
    /// A memo whose queries keep the sealed part of the days they compute in `sealed_days`.
    pub fn with_sealed_days(sealed_days: Arc<SealedDays>) -> SnapshotMemo {
        SnapshotMemo {
            sealed_days: Some(sealed_days),
            ..SnapshotMemo::default()
        }
    }

    /// A `job_state` mark, read once.
    fn mark(&self, conn: &Connection, key: &'static str) -> rusqlite::Result<Option<Timestamp>> {
        if let Some(mark) = self.marks.borrow().get(key) {
            return Ok(*mark);
        }
        let mark = jobs::mark(conn, key)?;
        self.marks.borrow_mut().insert(key, mark);
        Ok(mark)
    }

    /// A group's sealed-until mark, read once.
    fn sealed_until(
        &self,
        conn: &Connection,
        group: GroupId,
    ) -> rusqlite::Result<Option<Timestamp>> {
        if let Some(mark) = self.sealed_until.borrow().get(&group) {
            return Ok(*mark);
        }
        let mark = seal::sealed_until(conn, group)?;
        self.sealed_until.borrow_mut().insert(group, mark);
        Ok(mark)
    }

    /// Count and newest id of the ticks rows of `group` that start in `[day, next)`, read once.
    fn ticks_rows(
        &self,
        conn: &Connection,
        group: GroupId,
        day: Timestamp,
        next: Timestamp,
    ) -> rusqlite::Result<(i64, i64)> {
        if let Some(rows) = self.ticks_rows.borrow().get(&(group, day)) {
            return Ok(*rows);
        }
        let rows = conn.query_row(
            "SELECT count(*), coalesce(max(id), 0) FROM raw_ticks \
             WHERE sample_group = ?1 AND block_start >= ?2 AND block_start < ?3",
            (i64::from(group.0), day.micros(), next.micros()),
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        self.ticks_rows.borrow_mut().insert((group, day), rows);
        Ok(rows)
    }
}

/// The tier of a query: [`tier_for_span`], made coarser while its data before `from` was deleted.
pub fn choose_tier(
    conn: &Connection,
    meta: &SeriesMeta,
    from: Timestamp,
    to: Timestamp,
    px: u32,
) -> rusqlite::Result<Tier> {
    choose_tier_in(conn, &SnapshotMemo::default(), meta, from, to, px)
}

fn choose_tier_in(
    conn: &Connection,
    memo: &SnapshotMemo,
    meta: &SeriesMeta,
    from: Timestamp,
    to: Timestamp,
    px: u32,
) -> rusqlite::Result<Tier> {
    let mut tier = tier_for_span(meta.period_us, to.micros_since(from), px);
    if tier == Tier::Raw
        && memo
            .mark(conn, RETENTION_RAW_KEY)?
            .is_some_and(|m| from < m)
    {
        tier = Tier::L1;
    }
    if tier == Tier::L1 && memo.mark(conn, RETENTION_L1_KEY)?.is_some_and(|m| from < m) {
        tier = Tier::L2;
    }
    Ok(tier)
}

/// The envelope of `series` over `[from, to)` in `px` columns, from the tier [`choose_tier`] picks.
pub fn query_series(
    conn: &Connection,
    open: Option<&OpenBlock>,
    series: SeriesId,
    from: Timestamp,
    to: Timestamp,
    px: u32,
) -> Result<QueryResult, QueryError> {
    query_series_in(conn, open, &SnapshotMemo::default(), series, from, to, px)
}

/// [`query_series`] for one query of several on the snapshot `memo` belongs to (the queries of a view).
pub fn query_series_in(
    conn: &Connection,
    open: Option<&OpenBlock>,
    memo: &SnapshotMemo,
    series: SeriesId,
    from: Timestamp,
    to: Timestamp,
    px: u32,
) -> Result<QueryResult, QueryError> {
    query_series_kept_in(conn, open, memo, series, (from, to), px, None)
}

/// [`query_series_in`]; with `kept`, the raw tier reads the sealed blocks through it (item 506,
/// [`DecodedBlocks`]): a block whose rows hold the bytes of a block kept by an earlier read, of this snapshot or of
/// another one, is not decoded again, and the result is the same. Rollup tiers read as without it.
pub(crate) fn query_series_kept_in(
    conn: &Connection,
    open: Option<&OpenBlock>,
    memo: &SnapshotMemo,
    series: SeriesId,
    (from, to): (Timestamp, Timestamp),
    px: u32,
    kept: Option<&mut DecodedBlocks>,
) -> Result<QueryResult, QueryError> {
    if !range_is_valid(from, to) {
        return Err(QueryError::Range { from, to });
    }
    M4Builder::new(from, to, px)?;
    let meta = series_meta(conn, series)?;
    let tier = choose_tier_in(conn, memo, &meta, from, to, px)?;
    tier_in(conn, open, memo, &meta, series, (from, to), px, tier, kept)
}

/// Adds `[a, b)` clipped to `[from, to)` to `gaps`, merging it with the last gap when they touch (rollup tiers).
fn push_gap(gaps: &mut Vec<Gap>, a: i64, b: i64, from: Timestamp, to: Timestamp) {
    add_gap(gaps, (a, b), (from, to), true);
}

/// Adds the raw-tier gap `[a, b)` clipped to `[from, to)` to `gaps`, apart from the last gap even when they touch:
/// two raw gaps touch only at a tick, whose sample lies between them (item 548).
fn push_raw_gap(gaps: &mut Vec<Gap>, a: i64, b: i64, from: Timestamp, to: Timestamp) {
    add_gap(gaps, (a, b), (from, to), false);
}

/// Adds `[a, b)` clipped to `[from, to)` to `gaps`, merged with the last gap when they overlap, or when they touch
/// and `touching` is set. Raw ticks come in time order, so a raw gap never starts before the last one ends.
fn add_gap(
    gaps: &mut Vec<Gap>,
    (a, b): (i64, i64),
    (from, to): (Timestamp, Timestamp),
    touching: bool,
) {
    let (a, b) = (a.max(from.micros()), b.min(to.micros()));
    if a >= b {
        return;
    }
    match gaps.last_mut() {
        Some(g) if g.to.micros() > a || (touching && g.to.micros() == a) => {
            g.to = Timestamp::from_micros(b.max(g.to.micros()));
        }
        _ => gaps.push(Gap {
            from: Timestamp::from_micros(a),
            to: Timestamp::from_micros(b),
        }),
    }
}

/// The envelope of `series` over `[from, to)` from a given tier.
pub fn query_tier(
    conn: &Connection,
    open: Option<&OpenBlock>,
    series: SeriesId,
    from: Timestamp,
    to: Timestamp,
    px: u32,
    tier: Tier,
) -> Result<QueryResult, QueryError> {
    if !range_is_valid(from, to) {
        return Err(QueryError::Range { from, to });
    }
    M4Builder::new(from, to, px)?;
    let meta = series_meta(conn, series)?;
    tier_in(
        conn,
        open,
        &SnapshotMemo::default(),
        &meta,
        series,
        (from, to),
        px,
        tier,
        None,
    )
}

/// The usable samples of a read as `(tick, quantized value)` (IMPLAUSIBLE samples left out, DEC-125).
fn usable(points: &[(Timestamp, ChunkSample)]) -> impl Iterator<Item = (Timestamp, i64)> + '_ {
    points
        .iter()
        .filter_map(|(t, s)| s.usable().map(|v| (*t, v)))
}

/// The buckets of the sealed part `[day, sealed_end)` of a day without a stored rollup, `count` of them: from
/// the readers' cache when the snapshot holds the sealed rows the entry was computed from, else from the sealed
/// blocks (and kept, unless a row was corrupt). `None`: no sealed block of the group starts in the day (the
/// days before the first data of a store, which a long range asks for every series), so nothing is read.
#[allow(clippy::too_many_arguments)]
fn sealed_buckets(
    conn: &Connection,
    memo: &SnapshotMemo,
    series: SeriesId,
    meta: &SeriesMeta,
    level: Level,
    (day, next): (Timestamp, Timestamp),
    sealed_end: Timestamp,
    count: usize,
    corrupt: &mut Vec<CorruptRow>,
) -> Result<Option<Arc<[BucketEnvelope]>>, QueryError> {
    let ticks = memo.ticks_rows(conn, meta.group, day, next)?;
    if ticks.0 == 0 {
        return Ok(None);
    }
    // The relabel rewrites the chunks of the label group in place: its series are computed each time.
    let cache = memo
        .sealed_days
        .as_deref()
        .filter(|_| meta.group != crate::relabel::LABEL_GROUP_ID);
    let entry = match cache {
        Some(cache) => {
            let chunks = conn.query_row(
                "SELECT count(*), coalesce(max(id), 0) FROM raw_chunk \
                 WHERE series = ?1 AND block_start >= ?2 AND block_start < ?3",
                (i64::from(series.0), day.micros(), next.micros()),
                |r| Ok((r.get(0)?, r.get(1)?)),
            )?;
            let rows = Rows {
                sealed_end,
                ticks,
                chunks,
            };
            let key = Key { series, level, day };
            if let Some(hit) = cache.get(key, rows) {
                return Ok(Some(hit));
            }
            Some((cache, key, rows))
        }
        None => None,
    };
    let read = read_samples_of(conn, None, series, meta, day, sealed_end)?;
    let mut buckets = rollup::envelope(level, day, usable(&read.points));
    buckets.truncate(count);
    let buckets: Arc<[BucketEnvelope]> = buckets.into();
    if let Some((cache, key, rows)) = entry
        && read.corrupt.is_empty()
    {
        cache.put(key, rows, Arc::clone(&buckets));
    }
    corrupt.extend(read.corrupt);
    Ok(Some(buckets))
}

/// The buckets of the day `[day, next)`, which has no stored rollup, from raw samples: the sealed part
/// ([`sealed_buckets`]) and the open block's part, split at the group's sealed-until mark (every sealed tick
/// lies before it, every tick of the open block at or after it). A query whose range starts at or after the end of
/// the sealed part (`from`) does not read it (item 516): every bucket of it ends at or before that end, and
/// [`tier_in`] uses no bucket that ends at or before `from`. Without this, a range of the open block on a rollup tier
/// (the series picker's 15 minutes in one column, every 15 s) read or computed the whole sealed part of today for
/// every series, more of it at each seal of the day (BC-980).
#[allow(clippy::too_many_arguments)]
fn live_day(
    conn: &Connection,
    open: Option<&OpenBlock>,
    memo: &SnapshotMemo,
    series: SeriesId,
    meta: &SeriesMeta,
    level: Level,
    (day, next): (Timestamp, Timestamp),
    from: Timestamp,
    corrupt: &mut Vec<CorruptRow>,
) -> Result<Vec<BucketEnvelope>, QueryError> {
    // The split needs a mark on the bucket grid (marks are block starts: whole hours). Without a mark (no
    // writer sealed the group yet) the day is read whole, as a store filled without a writer needs.
    let split = memo
        .sealed_until(conn, meta.group)?
        .map(|mark| mark.clamp(day, next))
        .and_then(|end| {
            let sealed_us = end.micros().saturating_sub(day.micros());
            (sealed_us % level.bucket_us() == 0)
                .then(|| usize::try_from(sealed_us / level.bucket_us()).ok())
                .flatten()
                .map(|count| (end, count))
        });
    let Some((sealed_end, count)) = split else {
        let read = read_samples_of(conn, open, series, meta, day, next)?;
        let buckets = rollup::envelope(level, day, usable(&read.points));
        corrupt.extend(read.corrupt);
        return Ok(buckets);
    };
    let open_part = read_open_samples(open, series, meta, sealed_end, next);
    let mut buckets = rollup::envelope(level, day, usable(&open_part));
    if count > 0
        && from < sealed_end
        && let Some(sealed) = sealed_buckets(
            conn,
            memo,
            series,
            meta,
            level,
            (day, next),
            sealed_end,
            count,
            corrupt,
        )?
    {
        for (slot, bucket) in buckets.iter_mut().zip(sealed.iter()) {
            *slot = *bucket;
        }
    }
    Ok(buckets)
}

/// [`query_tier`] with the series' meta and the snapshot's memo; the raw tier reads through `kept` when given
/// ([`query_series_kept_in`]).
#[allow(clippy::too_many_arguments)]
pub(crate) fn tier_in(
    conn: &Connection,
    open: Option<&OpenBlock>,
    memo: &SnapshotMemo,
    meta: &SeriesMeta,
    series: SeriesId,
    (from, to): (Timestamp, Timestamp),
    px: u32,
    tier: Tier,
    kept: Option<&mut DecodedBlocks>,
) -> Result<QueryResult, QueryError> {
    let mut m4 = M4Builder::new(from, to, px)?;
    let mut gaps = Vec::new();
    let mut corrupt = Vec::new();
    let (mut rolled_from, mut raw_from) = (from, from);
    match tier.level() {
        None => {
            let read = read_samples_with(conn, open, series, meta, from, to, kept)?;
            corrupt = read.corrupt;
            let limit = meta.period_us.saturating_mul(3) / 2;
            let mut previous = from.micros();
            for (t, sample) in &read.points {
                if t.micros().saturating_sub(previous) > limit {
                    push_raw_gap(&mut gaps, previous, t.micros(), from, to);
                }
                previous = t.micros();
                if let Some(q) = sample.usable() {
                    m4.push(Item::point(*t, meta.resolution.dequantize(q)))?;
                }
            }
            if to.micros().saturating_sub(previous) > limit || read.points.is_empty() {
                push_raw_gap(&mut gaps, previous, to.micros(), from, to);
            }
        }
        Some(level) => {
            // The days the retention deleted read as gaps (#87: with a bounded history tier, hour rollups go
            // too), whatever is left of them.
            let deleted_until = memo
                .mark(
                    conn,
                    match level {
                        Level::L1 => RETENTION_L1_KEY,
                        Level::L2 => RETENTION_L2_KEY,
                    },
                )?
                .map_or(i64::MIN, Timestamp::micros);
            let rolled = memo.mark(conn, ROLLUP_KEY)?;
            let first_day = day_start(from);
            let stored_end = rolled.map_or(first_day, |r| r.max(first_day)).min(to);
            // Item 584: the days before `deleted_until` read as gaps, those before `stored_end` their stored rollups,
            // the others raw data, in that order of precedence. Item 610 (BC-977): a day goes whole to the part its
            // start falls in, so the parts start at the day the loop first reads that way (the range's end when it
            // never does), not at the marks: a mark that is not a midnight (a damaged or edited store) lies inside a
            // day read whole one way.
            let (mut rolled_at, mut raw_at) = (None, None);
            let stored = rollup::load(conn, series, level, first_day, stored_end)?;
            corrupt.extend(stored.corrupt);
            let mut days = stored.days.into_iter().peekable();
            let mut day = first_day;
            while day < to {
                let next = Timestamp::from_micros(day.micros().saturating_add(DAY_US));
                if day.micros() >= deleted_until {
                    rolled_at.get_or_insert(day.max(from));
                    if day >= stored_end {
                        raw_at.get_or_insert(day.max(from));
                    }
                }
                let buckets: Option<Vec<BucketEnvelope>> = if day.micros() < deleted_until {
                    None
                } else if day < stored_end {
                    match days.peek() {
                        Some((d, _)) if *d == day => days
                            .next()
                            .map(|(_, r)| r.rows.iter().map(BucketEnvelope::from).collect()),
                        _ => None,
                    }
                } else {
                    Some(live_day(
                        conn,
                        open,
                        memo,
                        series,
                        meta,
                        level,
                        (day, next),
                        from,
                        &mut corrupt,
                    )?)
                };
                match buckets {
                    None => push_gap(&mut gaps, day.micros(), next.micros(), from, to),
                    Some(buckets) => {
                        for (i, bucket) in buckets.iter().enumerate() {
                            let start = day
                                .micros()
                                .saturating_add((i as i64).saturating_mul(level.bucket_us()));
                            let end = start.saturating_add(level.bucket_us());
                            if end <= from.micros() || start >= to.micros() {
                                continue;
                            }
                            if bucket.count == 0 {
                                push_gap(&mut gaps, start, end, from, to);
                                continue;
                            }
                            let min = meta.resolution.dequantize(bucket.min);
                            let max = meta.resolution.dequantize(bucket.max);
                            // The mean lies within [min, max]; the clamp absorbs f64 rounding.
                            let mean = (bucket.mean * meta.resolution.lsb()).clamp(min, max);
                            m4.push(Item::bucket(
                                Timestamp::from_micros(start.max(from.micros())),
                                min,
                                max,
                                mean,
                                u64::from(bucket.count),
                            ))?;
                        }
                    }
                }
                day = next;
            }
            rolled_from = rolled_at.unwrap_or(to);
            raw_from = raw_at.unwrap_or(to);
        }
    }
    Ok(QueryResult {
        tier,
        period_us: meta.period_us,
        columns: m4.finish(),
        gaps,
        corrupt,
        rolled_from,
        raw_from,
    })
}

#[cfg(test)]
#[path = "query_tests.rs"]
mod tests;
