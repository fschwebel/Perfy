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
//! Rollup tiers read the stored rollups of the days before the `rollup` mark and compute the rollups of
//! later days (today, and yesterday before the daily job ran) from the raw samples on the fly, with the
//! same function. A rollup bucket enters the envelope at its start (or at `from` for the first, partial
//! bucket) with its minimum, maximum, mean and sample count. A bucket with one valid sample is no gap, so the time
//! a column's data covers is its sample count times the series' sampling period ([`QueryResult::period_us`]), not
//! the column less its gaps.
//!
//! Gaps: on the raw tier, every interval between consecutive ticks of the series' group longer than 1.5
//! sampling periods (and before the first or after the last tick of the range); on rollup tiers, every
//! run of buckets without a valid sample. Gaps are clipped to `[from, to)` and merged when adjacent.
//!
//! IMPLAUSIBLE samples (DEC-125) enter no tier: the raw envelope and the rollups skip them like invalid samples
//! (they are not gaps on the raw tier, whose gaps follow the ticks).

use crate::jobs::{self, RETENTION_L1_KEY, RETENTION_RAW_KEY, ROLLUP_KEY};
use crate::m4::{Column, Item, M4Builder, M4Error};
use crate::open_block::OpenBlock;
use crate::quarantine::CorruptRow;
use crate::reader::{ReadError, SeriesMeta, read_samples, series_meta};
use crate::retention::RETENTION_L2_KEY;
use crate::rollup::{self, DAY_US, Level, Rollup, day_start};
use perfy_model::identity::SeriesId;
use perfy_model::time::Timestamp;
use rusqlite::Connection;
use std::fmt;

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

/// The tier of a query: [`tier_for_span`], made coarser while its data before `from` was deleted.
pub fn choose_tier(
    conn: &Connection,
    meta: &SeriesMeta,
    from: Timestamp,
    to: Timestamp,
    px: u32,
) -> rusqlite::Result<Tier> {
    let mut tier = tier_for_span(meta.period_us, to.micros_since(from), px);
    if tier == Tier::Raw && jobs::mark(conn, RETENTION_RAW_KEY)?.is_some_and(|m| from < m) {
        tier = Tier::L1;
    }
    if tier == Tier::L1 && jobs::mark(conn, RETENTION_L1_KEY)?.is_some_and(|m| from < m) {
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
    if !range_is_valid(from, to) {
        return Err(QueryError::Range { from, to });
    }
    M4Builder::new(from, to, px)?;
    let meta = series_meta(conn, series)?;
    let tier = choose_tier(conn, &meta, from, to, px)?;
    query_tier(conn, open, series, from, to, px, tier)
}

/// Adds `[a, b)` clipped to `[from, to)` to `gaps`, merging it with the last gap when they touch.
fn push_gap(gaps: &mut Vec<Gap>, a: i64, b: i64, from: Timestamp, to: Timestamp) {
    let (a, b) = (a.max(from.micros()), b.min(to.micros()));
    if a >= b {
        return;
    }
    match gaps.last_mut() {
        Some(g) if g.to.micros() >= a => g.to = Timestamp::from_micros(b.max(g.to.micros())),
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
    let mut m4 = M4Builder::new(from, to, px)?;
    let mut gaps = Vec::new();
    let mut corrupt = Vec::new();
    let period_us;
    match tier.level() {
        None => {
            let (meta, read) = read_samples(conn, open, series, from, to)?;
            period_us = meta.period_us;
            corrupt = read.corrupt;
            let limit = meta.period_us.saturating_mul(3) / 2;
            let mut previous = from.micros();
            for (t, sample) in &read.points {
                if t.micros().saturating_sub(previous) > limit {
                    push_gap(&mut gaps, previous, t.micros(), from, to);
                }
                previous = t.micros();
                if let Some(q) = sample.usable() {
                    m4.push(Item::point(*t, meta.resolution.dequantize(q)))?;
                }
            }
            if to.micros().saturating_sub(previous) > limit || read.points.is_empty() {
                push_gap(&mut gaps, previous, to.micros(), from, to);
            }
        }
        Some(level) => {
            let meta = series_meta(conn, series)?;
            period_us = meta.period_us;
            let params = rollup::series_params(conn, series)?
                .map(|p| p.1)
                .unwrap_or_default();
            // The days the retention deleted read as gaps (#87: with a bounded history tier, hour rollups go
            // too), whatever is left of them.
            let deleted_until = jobs::mark(
                conn,
                match level {
                    Level::L1 => RETENTION_L1_KEY,
                    Level::L2 => RETENTION_L2_KEY,
                },
            )?
            .map_or(i64::MIN, Timestamp::micros);
            let rolled = jobs::mark(conn, ROLLUP_KEY)?;
            let first_day = day_start(from);
            let stored_end = rolled.map_or(first_day, |r| r.max(first_day)).min(to);
            let stored = rollup::load(conn, series, level, first_day, stored_end)?;
            corrupt.extend(stored.corrupt);
            let mut days = stored.days.into_iter().peekable();
            let mut day = first_day;
            while day < to {
                let next = Timestamp::from_micros(day.micros().saturating_add(DAY_US));
                let rows: Option<Rollup> = if day.micros() < deleted_until {
                    None
                } else if day < stored_end {
                    match days.peek() {
                        Some((d, _)) if *d == day => days.next().map(|(_, r)| r),
                        _ => None,
                    }
                } else {
                    let (_, read) = read_samples(conn, open, series, day, next)?;
                    corrupt.extend(read.corrupt);
                    let valid: Vec<(Timestamp, i64)> = read
                        .points
                        .iter()
                        .filter_map(|(t, s)| s.usable().map(|v| (*t, v)))
                        .collect();
                    Some(rollup::compute(
                        level,
                        day,
                        &valid,
                        meta.resolution,
                        &params,
                    ))
                };
                match rows {
                    None => push_gap(&mut gaps, day.micros(), next.micros(), from, to),
                    Some(r) => {
                        for (i, row) in r.rows.iter().enumerate() {
                            let start = day
                                .micros()
                                .saturating_add((i as i64).saturating_mul(level.bucket_us()));
                            let end = start.saturating_add(level.bucket_us());
                            if end <= from.micros() || start >= to.micros() {
                                continue;
                            }
                            let Some(mean) = row.mean() else {
                                push_gap(&mut gaps, start, end, from, to);
                                continue;
                            };
                            let min = meta.resolution.dequantize(row.min);
                            let max = meta.resolution.dequantize(row.max);
                            // The mean lies within [min, max]; the clamp absorbs f64 rounding.
                            let mean = (mean * meta.resolution.lsb()).clamp(min, max);
                            m4.push(Item::bucket(
                                Timestamp::from_micros(start.max(from.micros())),
                                min,
                                max,
                                mean,
                                u64::from(row.count),
                            ))?;
                        }
                    }
                }
                day = next;
            }
        }
    }
    Ok(QueryResult {
        tier,
        period_us,
        columns: m4.finish(),
        gaps,
        corrupt,
    })
}

#[cfg(test)]
#[path = "query_tests.rs"]
mod tests;
