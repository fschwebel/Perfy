//! Efficiency statistics (storage.md §9): bytes per sample per tier, MB per day, totals and a one-year
//! projection, as shown by `doctor`, Diagnostics and the About page.
//!
//! Bytes are blob bytes (envelope included), not SQLite pages; the file size and its free pages are given
//! separately. A raw sample is one slot of a stored chunk (one series at one tick of its group, valid or
//! not); series without a chunk in a block (all samples invalid) cost nothing and count no samples. A
//! rollup sample is one bucket (1440 per L1 day, 24 per L2 day). The one-year projection assumes the
//! retention of storage.md §10 (30 days raw, 365 days of L1 and L2) at the current per-day averages, and
//! scales the blob bytes by the current ratio of file bytes to blob bytes for the file estimate.
//!
//! Process data (M1b.20): the sealed process blobs count their stored rows (one process at one tick); a day of
//! data costs its raw and process blob bytes together (the target of 100 MB per day includes processes), and
//! process blobs are kept 30 days like raw data.
//!
//! History size (#87): [`HistoryProfile`] gives the bytes of a recorded day per retention tier, the file-to-blob
//! overhead and the share of the last 30 days that was recorded, from which the Settings page estimates the size of
//! each history choice.

use crate::rollup::{DAY_US, Level};
use perfy_model::time::Timestamp;
use rusqlite::{Connection, OptionalExtension};

/// Targets of storage.md §9.
pub const TARGET_RAW_BYTES_PER_SAMPLE: f64 = 1.0;
pub const TARGET_MB_PER_DAY: f64 = 100.0;
pub const TARGET_GB_PER_YEAR: f64 = 5.0;

/// Rows, blob bytes and samples of one kind of row.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct TierStats {
    pub rows: u64,
    pub bytes: u64,
    /// Raw: sample slots of the chunks (or ticks); rollups: buckets.
    pub samples: u64,
    /// Distinct UTC days with rows.
    pub days: u64,
}

impl TierStats {
    pub fn bytes_per_sample(&self) -> Option<f64> {
        (self.samples > 0).then(|| self.bytes as f64 / self.samples as f64)
    }

    /// Blob bytes per day with rows.
    pub fn bytes_per_day(&self) -> Option<f64> {
        (self.days > 0).then(|| self.bytes as f64 / self.days as f64)
    }
}

/// The efficiency of the store.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Efficiency {
    /// Sealed chunks; `samples` = sample slots.
    pub raw_chunks: TierStats,
    /// Valid samples in the sealed chunks.
    pub raw_valid_samples: u64,
    /// Ticks rows; `samples` = ticks.
    pub raw_ticks: TierStats,
    /// Stage rows (crash recovery only); `samples` is not counted.
    pub stage: TierStats,
    /// Sealed process blobs; `samples` = process rows, `days` = UTC days with blobs.
    pub proc_blocks: TierStats,
    /// Rows of `proc_instance` and `proc_image`.
    pub proc_instances: u64,
    pub proc_images: u64,
    pub l1: TierStats,
    pub l2: TierStats,
    /// `page_count × page_size`.
    pub file_bytes: u64,
    /// Free pages × page size (returned by the incremental vacuum).
    pub free_bytes: u64,
}

impl Efficiency {
    /// Raw bytes (chunks and ticks) per raw sample slot.
    pub fn raw_bytes_per_sample(&self) -> Option<f64> {
        (self.raw_chunks.samples > 0).then(|| {
            (self.raw_chunks.bytes + self.raw_ticks.bytes) as f64 / self.raw_chunks.samples as f64
        })
    }

    /// Raw megabytes (10^6 bytes) per day with raw data.
    pub fn raw_mb_per_day(&self) -> Option<f64> {
        (self.raw_ticks.days > 0).then(|| {
            (self.raw_chunks.bytes + self.raw_ticks.bytes) as f64 / self.raw_ticks.days as f64 / 1e6
        })
    }

    /// Process blob bytes per stored process row.
    pub fn bytes_per_process_row(&self) -> Option<f64> {
        self.proc_blocks.bytes_per_sample()
    }

    /// Process blob megabytes (10^6 bytes) per day with process data.
    pub fn proc_mb_per_day(&self) -> Option<f64> {
        self.proc_blocks.bytes_per_day().map(|b| b / 1e6)
    }

    /// Raw and process megabytes per day: the day's total that the 100 MB target bounds.
    pub fn day_mb(&self) -> Option<f64> {
        match (self.raw_mb_per_day(), self.proc_mb_per_day()) {
            (None, None) => None,
            (raw, procs) => Some(raw.unwrap_or(0.0) + procs.unwrap_or(0.0)),
        }
    }

    /// Every blob byte in the database.
    pub fn blob_bytes(&self) -> u64 {
        self.raw_chunks.bytes
            + self.raw_ticks.bytes
            + self.stage.bytes
            + self.proc_blocks.bytes
            + self.l1.bytes
            + self.l2.bytes
    }

    /// Blob bytes after one year at the current per-day averages: 30 days of raw and process data, 365 days
    /// of L1 and L2 rollups.
    pub fn projected_year_blob_bytes(&self) -> Option<f64> {
        let day = self.day_mb()? * 1e6;
        let l1 = self.l1.bytes_per_day().unwrap_or(0.0);
        let l2 = self.l2.bytes_per_day().unwrap_or(0.0);
        Some(30.0 * day + 365.0 * (l1 + l2))
    }

    /// The projected file size: the blob projection scaled by the current file-to-blob ratio.
    pub fn projected_year_file_bytes(&self) -> Option<f64> {
        let blobs = self.blob_bytes();
        let projection = self.projected_year_blob_bytes()?;
        (blobs > 0).then(|| {
            projection * (self.file_bytes.saturating_sub(self.free_bytes)) as f64 / blobs as f64
        })
    }

    /// Each target of storage.md §9 with whether the current data meets it (`None`: no data yet).
    pub fn targets(&self) -> [(&'static str, Option<bool>); 3] {
        [
            (
                "raw bytes per sample <= 1.0",
                self.raw_bytes_per_sample()
                    .map(|b| b <= TARGET_RAW_BYTES_PER_SAMPLE),
            ),
            (
                "raw and process MB per day <= 100",
                self.day_mb().map(|mb| mb <= TARGET_MB_PER_DAY),
            ),
            (
                "projected GB after one year <= 5",
                self.projected_year_file_bytes()
                    .map(|b| b / 1e9 <= TARGET_GB_PER_YEAR),
            ),
        ]
    }
}

/// Item 633 (BC-3745): the SQL term for the INTEGER column `col` of a total: its value when the record header says
/// INTEGER, NULL otherwise. STRICT checks a type only on write and the open runs no `quick_check`, so a damaged or
/// tampered file can hold a text of up to 10^9 bytes there, which `sum()` and `count(DISTINCT ...)` load whole (and
/// a text that `sum()` converts turns the total into a REAL, which fails the whole scan). `typeof` takes the type
/// from the header without reading the value.
fn integer_of(col: &str) -> String {
    format!("CASE WHEN typeof({col}) = 'integer' THEN {col} END")
}

/// The SQL term for the start of the UTC day of the INTEGER column `col` (NULL for any other type: [`integer_of`]),
/// which `count(DISTINCT ...)` counts as the days of a table.
fn day_of(col: &str) -> String {
    format!("CASE WHEN typeof({col}) = 'integer' THEN {col} - ({col} % {DAY_US}) END")
}

fn u(v: i64) -> u64 {
    u64::try_from(v).unwrap_or(0)
}

/// Column `i` of a count summed with `total()` (review 633-robustness-3, N3R-F11): `sum()` raised "integer overflow"
/// past `i64`, which counts that each pass the schema's check (`tick_count >= 0`, up to `i64::MAX`) reach in a
/// damaged or tampered file, and failed the whole totals scan. `total()` sums in `f64` and never fails; the result is
/// capped to `u64` (a cast saturates), and a negative, an infinite or another type gives 0. Exact below 2^53.
fn count_at(r: &rusqlite::Row<'_>, i: usize) -> rusqlite::Result<u64> {
    Ok(match r.get_ref(i)? {
        rusqlite::types::ValueRef::Integer(v) => u(v),
        rusqlite::types::ValueRef::Real(f) if f.is_finite() && f > 0.0 => f as u64,
        rusqlite::types::ValueRef::Real(_)
        | rusqlite::types::ValueRef::Null
        | rusqlite::types::ValueRef::Text(_)
        | rusqlite::types::ValueRef::Blob(_) => 0,
    })
}

#[cfg(test)]
thread_local! {
    /// Statements this thread ran over the chunk table (test seam: the totals walk it once).
    static CHUNK_SCANS: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
}

fn tier_of(r: &rusqlite::Row<'_>) -> rusqlite::Result<TierStats> {
    Ok(TierStats {
        rows: u(r.get(0)?),
        bytes: u(r.get(1)?),
        samples: count_at(r, 2)?,
        days: u(r.get(3)?),
    })
}

fn tier(conn: &Connection, sql: &str) -> rusqlite::Result<TierStats> {
    conn.query_row(sql, [], tier_of)
}

/// The one statement over the chunk table: rows, blob bytes, sample slots, days and valid samples.
fn chunk_totals_sql() -> String {
    // `raw_chunk.series` references `series (id)` with foreign keys enforced, so the join drops no chunk.
    format!(
        "SELECT count(*), coalesce(sum(octet_length(c.data)), 0), total({ticks}), \
         count(DISTINCT {days}), total({valid}) \
         FROM raw_chunk c JOIN series s ON s.id = c.series LEFT JOIN raw_ticks t \
         ON t.sample_group = s.sample_group AND t.block_start = {start}",
        start = integer_of("c.block_start"),
        ticks = integer_of("t.tick_count"),
        days = day_of("c.block_start"),
        valid = integer_of("c.valid_count"),
    )
}

/// Reads the statistics (a few aggregate queries; no blob is decoded). The chunk table, the largest of the
/// store, is walked once: its row, byte, slot, day and valid-sample sums come from one statement (a second
/// statement for the valid samples read every leaf page of the table again, P-F07 of the 0.2.4 audit).
pub fn efficiency(conn: &Connection) -> rusqlite::Result<Efficiency> {
    #[cfg(test)]
    CHUNK_SCANS.with(|n| n.set(n.get().saturating_add(1)));
    let (raw_chunks, raw_valid_samples) = conn.query_row(&chunk_totals_sql(), [], |r| {
        Ok((tier_of(r)?, count_at(r, 4)?))
    })?;
    let raw_ticks = tier(
        conn,
        &format!(
            "SELECT count(*), coalesce(sum(octet_length(data)), 0), total({ticks}), \
             count(DISTINCT {days}) FROM raw_ticks",
            ticks = integer_of("tick_count"),
            days = day_of("block_start"),
        ),
    )?;
    let stage = tier(
        conn,
        &format!(
            "SELECT count(*), coalesce(sum(octet_length(data)), 0), 0, \
             count(DISTINCT {days}) FROM stage",
            days = day_of("t0"),
        ),
    )?;
    let proc_blocks = tier(
        conn,
        &format!(
            "SELECT count(*), coalesce(sum(octet_length(data)), 0), total({rows}), \
             count(DISTINCT {days}) FROM proc_block",
            rows = integer_of("row_count"),
            days = day_of("block_start"),
        ),
    )?;
    let count = |table: &str| {
        conn.query_row(&format!("SELECT count(*) FROM {table}"), [], |r| {
            r.get::<_, i64>(0)
        })
        .map(u)
    };
    let level = |l: Level| {
        tier(
            conn,
            &format!(
                "SELECT count(*), coalesce(sum(octet_length(data)), 0), count(*) * {}, count(DISTINCT {}) \
                 FROM rollup WHERE level = {}",
                l.rows(),
                integer_of("day"),
                l.seconds()
            ),
        )
    };
    let pragma = |name: &str| {
        conn.pragma_query_value(None, name, |r| r.get::<_, i64>(0))
            .map(u)
    };
    let page_size = pragma("page_size")?;
    Ok(Efficiency {
        raw_chunks,
        raw_valid_samples,
        raw_ticks,
        stage,
        proc_blocks,
        proc_instances: count("proc_instance")?,
        proc_images: count("proc_image")?,
        l1: level(Level::L1)?,
        l2: level(Level::L2)?,
        file_bytes: pragma("page_count")? * page_size,
        free_bytes: pragma("freelist_count")? * page_size,
    })
}

/// Bytes counted per `proc_day` row, which has no blob: nine integers of about five bytes and the record header
/// (an estimate; [`HistoryProfile::overhead_ratio`] absorbs the difference).
pub const PROC_DAY_ROW_BYTES: u64 = 48;
/// The window of [`HistoryProfile::recording_share`]: 30 days.
pub const RECORDING_WINDOW_US: i64 = 30 * DAY_US;
/// The sampling period of the groups whose ticks [`HistoryProfile::recording_share`] counts: 1 s.
const RECORDED_PERIOD_US: i64 = 1_000_000;

/// What one recorded day costs per retention tier, and how much of the recent time was recorded (#87): the inputs
/// of the history size estimate of the Settings page.
///
/// Bytes are blob bytes (with the entity key text of episodes), as in [`Efficiency`]; the file costs about
/// `overhead_ratio` times as much. A tier's bytes per day are its bytes divided by its days with rows (UTC days with at
/// least one row), so the cost of a day does not depend on the days the PC was off. `None`: no such row yet.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct HistoryProfile {
    /// The raw tier, bytes per day: raw chunks and ticks per day with ticks, plus process blobs per day with
    /// process blobs ([`Efficiency::day_mb`]).
    pub raw_bytes_per_day: Option<f64>,
    /// The minute tier, bytes per day: numeric and label rollups of level 60, per day with rollups of level 60.
    pub minute_bytes_per_day: Option<f64>,
    /// Hour rollups, bytes per day: numeric and label rollups of level 3600, per day with rollups of level 3600.
    pub hour_bytes_per_day: Option<f64>,
    /// The rest, bytes per recorded day (days with hour rollups, or with raw ticks if more): events, episodes,
    /// workload sessions, process aggregates ([`PROC_DAY_ROW_BYTES`] each) and inventory snapshots.
    pub rest_bytes_per_day: Option<f64>,
    /// File bytes in use (file less free pages) per blob byte (every tier above, stage rows included): the B-tree,
    /// index and page overhead, a ratio (above 1 in practice).
    pub overhead_ratio: Option<f64>,
    /// Recorded seconds over elapsed seconds, 0-1: the ticks of the 1 s sample group with most ticks, over the
    /// 30 days before `now` ([`RECORDING_WINDOW_US`]), or since that group's first sealed block if later. Only
    /// sealed ticks count (not the open block, up to 4 h) and only the raw data kept, so with a raw retention under
    /// 30 days the share covers that retention.
    pub recording_share: Option<f64>,
}

/// The oldest row of each retention tier (item 219), in the time the retention job compares with its cutoff
/// (`jobs::retain`, `retention::retain_history`): `None` for a tier without rows. An inventory change is kept
/// whatever the choice (RS-2) and is left out; the one recording change the history tier keeps is not, so a tier may
/// read older than what a shortening deletes (the window then asks: the safe side). The history tier covers every
/// table the history pass deletes by time, the System-log events among them, which the first read imports from the
/// 30 days before the install: it may therefore start before Perfy recorded anything.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct TierSpan {
    pub raw: Option<Timestamp>,
    pub minute: Option<Timestamp>,
    pub history: Option<Timestamp>,
}

/// Reads [`TierSpan`] (min queries; the large tables by their time or day index where one orders the column).
///
/// Each time is read as the retention compares it (review 633-correctness-1, BC-3812, [`crate::typed::time_of`]):
/// an integer as it is, a finite real at its floor (the day of its floor is the one a retention pass deletes it
/// with), and an infinite real, a text or a blob, which no pass lists, not at all. `typeof` takes the type from the
/// record header, so a text that a damaged file holds in a column no index orders is not read (`min()` loaded it
/// whole), and a real no longer fails the reply (`Option<i64>` refused it). A column that an index orders keeps the
/// index walk (`typed::is_time!`); the key comparisons of SQLite's b-tree may still load a text key whole (BC-3813,
/// storage.md).
pub fn tier_span(conn: &Connection) -> rusqlite::Result<TierSpan> {
    use crate::typed::{is_time, time_data};
    let oldest = |queries: &[&str]| -> rusqlite::Result<Option<Timestamp>> {
        let mut out: Option<i64> = None;
        for q in queries {
            let v = conn.query_row(q, [], |r| crate::typed::time_at(r, 0))?;
            out = match (out, v) {
                (Some(a), Some(b)) => Some(a.min(b)),
                (a, b) => a.or(b),
            };
        }
        Ok(out.map(Timestamp::from_micros))
    };
    let history = oldest(&[
        // `UNIQUE (level, series, day)` does not order the days of a level: the walk reads every entry.
        concat!(
            "SELECT min(",
            time_data!("day"),
            ") FROM rollup WHERE level = 3600"
        ),
        concat!(
            "SELECT min(day) FROM label_rollup WHERE level = 3600 AND ",
            is_time!("day")
        ),
        concat!("SELECT min(day) FROM proc_day WHERE ", is_time!("day")),
        concat!("SELECT min(end_ts) FROM episode WHERE ", is_time!("end_ts")),
        concat!(
            "SELECT min(end_ts) FROM workload_session WHERE ",
            is_time!("end_ts")
        ),
        concat!("SELECT min(", time_data!("end_ts"), ") FROM session"),
        concat!("SELECT min(", time_data!("ts"), ") FROM quarantine"),
        // Item 633 (review span-1, BC-3812): the System-log events, which the history pass deletes by their time and
        // whose first read imports the 30 days before the install, so that they are older than every row Perfy
        // recorded itself. `UNIQUE (ts, kind, record)` orders the time: the index walk.
        concat!("SELECT min(ts) FROM system_event WHERE ", is_time!("ts")),
    ])?;
    let event =
        oldest_history_event(conn, crate::event::LOOKBACK_ROWS)?.map(Timestamp::from_micros);
    Ok(TierSpan {
        // The unique keys start with the group or the series: the walk reads every entry.
        raw: oldest(&[
            concat!("SELECT min(", time_data!("block_start"), ") FROM raw_ticks"),
            concat!("SELECT min(", time_data!("block_start"), ") FROM raw_chunk"),
            concat!(
                "SELECT min(",
                time_data!("block_start"),
                ") FROM proc_block"
            ),
        ])?,
        minute: oldest(&[
            concat!(
                "SELECT min(",
                time_data!("day"),
                ") FROM rollup WHERE level = 60"
            ),
            concat!(
                "SELECT min(day) FROM label_rollup WHERE level = 60 AND ",
                is_time!("day")
            ),
        ])?,
        history: match (history, event) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        },
    })
}

/// The time of the oldest event other than an inventory change (kind 6), for [`TierSpan::history`], looked for among
/// the `rows` oldest event rows, picked from the `ts` index alone (R476-B3). The filter on `kind`, which no index
/// holds, walked every inventory change older than the first other event: they are kept whatever the history size
/// (RS-2), so under a bounded history every change older than its cutoff. When those rows are all inventory changes,
/// the time of the next row stands for the answer: no later than the real one, so the tier reads older and the window
/// asks before a shortening (the safe side of [`TierSpan`]). `None` without such an event.
///
/// The times are read as the history pass compares them (BC-3812, `retention::HISTORY`), through
/// `typed::time_data!`: a real at its floor, where `Option<i64>` failed the reply.
fn oldest_history_event(conn: &Connection, rows: usize) -> rusqlite::Result<Option<i64>> {
    use crate::typed::time_data;
    let limit = i64::try_from(rows).unwrap_or(i64::MAX);
    let found = conn.query_row(
        concat!(
            "SELECT min(",
            time_data!("ts"),
            ") FROM event WHERE id IN (SELECT id FROM event ORDER BY ts LIMIT ?1) AND kind <> 6"
        ),
        [limit],
        |r| crate::typed::time_at(r, 0),
    )?;
    if found.is_some() {
        return Ok(found);
    }
    let (read, last): (i64, Option<i64>) = conn.query_row(
        concat!(
            "SELECT count(*), max(t) FROM (SELECT ",
            time_data!("ts"),
            " AS t FROM event ORDER BY ts LIMIT ?1)"
        ),
        [limit.saturating_add(1)],
        |r| Ok((r.get(0)?, crate::typed::time_at(r, 1)?)),
    )?;
    Ok(last.filter(|_| read > limit))
}

/// [`Efficiency`] and [`HistoryProfile`] of one read: what Diagnostics and the Settings page show.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Totals {
    pub efficiency: Efficiency,
    pub history: HistoryProfile,
}

/// Reads [`Totals`] at `now` with one walk of the chunk table: the history profile is derived from the
/// efficiency read beside it. A caller that needs both asks for them here; [`efficiency`] followed by
/// [`history_profile`] walks the table twice.
pub fn totals(conn: &Connection, now: Timestamp) -> rusqlite::Result<Totals> {
    let efficiency = efficiency(conn)?;
    let history = history_profile_of(conn, &efficiency, now)?;
    Ok(Totals {
        efficiency,
        history,
    })
}

/// Reads [`HistoryProfile`] at `now` (aggregate queries only; no blob is decoded).
pub fn history_profile(conn: &Connection, now: Timestamp) -> rusqlite::Result<HistoryProfile> {
    history_profile_of(conn, &efficiency(conn)?, now)
}

/// [`history_profile`] from an [`Efficiency`] already read on `conn` (the same snapshot for both when the
/// connection holds a read transaction).
pub fn history_profile_of(
    conn: &Connection,
    e: &Efficiency,
    now: Timestamp,
) -> rusqlite::Result<HistoryProfile> {
    let sum = |sql: &str| conn.query_row(sql, [], |r| r.get::<_, i64>(0)).map(u);
    let label = |level: Level| {
        conn.query_row(
            "SELECT coalesce(sum(octet_length(data)), 0), count(*) FROM label_rollup WHERE level = ?1",
            [level.seconds()],
            |r| Ok((u(r.get(0)?), u(r.get(1)?))),
        )
    };
    // One label rollup row per level and day.
    let (label_l1, label_l1_days) = label(Level::L1)?;
    let (label_l2, label_l2_days) = label(Level::L2)?;
    let rest = [
        "SELECT coalesce(sum(octet_length(data)), 0) FROM event".to_owned(),
        // Every size is `octet_length`, taken from the record header (BC-3745, items 628 and 634): `length()` of a
        // TEXT value (in the entity column, or stored in a BLOB column of a damaged or crafted file, which STRICT
        // checks only on write) reads it whole, up to 10^9 bytes.
        "SELECT coalesce(sum(octet_length(top) + octet_length(entity)), 0) FROM episode".to_owned(),
        "SELECT coalesce(sum(octet_length(summary)), 0) FROM workload_session".to_owned(),
        "SELECT coalesce(sum(octet_length(data)), 0) FROM inventory_snapshot".to_owned(),
        format!("SELECT count(*) * {PROC_DAY_ROW_BYTES} FROM proc_day"),
    ]
    .iter()
    .try_fold(0u64, |acc, sql| {
        Ok::<_, rusqlite::Error>(acc.saturating_add(sum(sql)?))
    })?;
    let per_day = |bytes: u64, days: u64| (days > 0).then(|| bytes as f64 / days as f64);
    let hour_days = e.l2.days.max(label_l2_days);
    let blobs = e
        .blob_bytes()
        .saturating_add(label_l1)
        .saturating_add(label_l2)
        .saturating_add(rest);
    Ok(HistoryProfile {
        raw_bytes_per_day: e.day_mb().map(|mb| mb * 1e6),
        minute_bytes_per_day: per_day(
            e.l1.bytes.saturating_add(label_l1),
            e.l1.days.max(label_l1_days),
        ),
        hour_bytes_per_day: per_day(e.l2.bytes.saturating_add(label_l2), hour_days),
        rest_bytes_per_day: per_day(rest, hour_days.max(e.raw_ticks.days)),
        overhead_ratio: (blobs > 0)
            .then(|| e.file_bytes.saturating_sub(e.free_bytes) as f64 / blobs as f64),
        recording_share: recording_share(conn, now)?,
    })
}

/// [`HistoryProfile::recording_share`]. The ticks are summed with `total()` (review 633-robustness-3: `sum()` failed
/// with "integer overflow" past `i64`), NULL for a group without an integer count; a real block start in the window
/// counts at its floor (`typed::time_at`), where `Option<i64>` failed the share.
fn recording_share(conn: &Connection, now: Timestamp) -> rusqlite::Result<Option<f64>> {
    let window = now.micros().saturating_sub(RECORDING_WINDOW_US);
    let (first, ticks): (Option<i64>, Option<f64>) = conn.query_row(
        "SELECT first, n FROM (SELECT min(t.block_start) AS first, \
         CASE WHEN count(CASE WHEN typeof(t.tick_count) = 'integer' THEN 1 END) > 0 \
         THEN total(CASE WHEN typeof(t.tick_count) = 'integer' THEN t.tick_count END) END AS n FROM raw_ticks t \
         JOIN sample_group g ON g.id = t.sample_group WHERE g.period_us = ?3 AND t.block_start >= ?1 \
         AND t.block_start < ?2 GROUP BY t.sample_group) ORDER BY n DESC LIMIT 1",
        (window, now.micros(), RECORDED_PERIOD_US),
        |r| Ok((crate::typed::time_at(r, 0)?, r.get(1)?)),
    )
    .optional()?
    .unwrap_or((None, None));
    let (Some(first), Some(ticks)) = (first, ticks) else {
        return Ok(None);
    };
    let elapsed_us = now.micros().saturating_sub(first.max(window));
    Ok((elapsed_us > 0).then(|| {
        let seconds = ticks * RECORDED_PERIOD_US as f64;
        (seconds / elapsed_us as f64).clamp(0.0, 1.0)
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chunk::decode_chunk;
    use crate::jobs::JobPolicy;
    use crate::testutil::{BASE, DAY, HOUR, SECOND, fixture, frame, no_flush, ts};
    use crate::writer::StagePolicy;
    use perfy_model::frame::{GroupId, SampleFlags};

    use perfy_testkit::{Rng, TestDir};

    #[test]
    fn an_empty_store_has_no_ratios() {
        let dir = TestDir::new("stats-empty");
        let conn =
            crate::db::open(&dir.join("perfy.db"), crate::db::Access::ReadWrite).expect("open");
        let e = efficiency(&conn).expect("stats");
        assert_eq!(e.blob_bytes(), 0);
        assert!(e.file_bytes > 0);
        assert_eq!(e.raw_bytes_per_sample(), None);
        assert_eq!(e.projected_year_file_bytes(), None);
        assert_eq!(e.targets().map(|t| t.1), [None, None, None]);
        assert_eq!(
            history_profile(&conn, ts(BASE)).expect("profile"),
            HistoryProfile::default()
        );
    }

    /// One hour of 1 Hz ticks on each of two days (and 2 Hz ticks that do not count): the share is the sealed
    /// ticks over the time since the first block; 30 days later nothing is left in the window.
    #[test]
    fn the_recording_share_is_the_seconds_with_ticks_over_the_elapsed_seconds() {
        let dir = TestDir::new("stats-share");
        let (mut w, series) = fixture(dir.path(), StagePolicy::default());
        no_flush(&w);
        let (a, fast) = (series[&GroupId(1)][0], series[&GroupId(3)][0]);
        for day in 0..2 {
            for i in 0..3600 {
                let t = BASE + day * DAY + i * SECOND;
                w.accept(&frame(GroupId(1), t, &[(a, Some(1.0), SampleFlags::NONE)]))
                    .expect("accept");
                w.accept(&frame(
                    GroupId(3),
                    t,
                    &[(fast, Some(1.0), SampleFlags::NONE)],
                ))
                .expect("accept");
            }
        }
        let now = BASE + 2 * DAY + HOUR;
        w.seal_due(ts(now)).expect("seal");
        let share = |t: i64| {
            history_profile(w.connection(), ts(t))
                .expect("profile")
                .recording_share
        };
        assert_eq!(
            [share(now), share(BASE + 40 * DAY)],
            [Some(7200.0 / ((2 * DAY + HOUR) / SECOND) as f64), None]
        );
    }

    /// Item 219: an empty store has no tier span; after two days of samples, rolled up, each tier starts at the
    /// first day (raw by block start, the rollups by UTC day), and an inventory change, kept whatever the choice, is
    /// left out of the history tier.
    #[test]
    fn the_tier_span_is_the_oldest_row_of_each_tier() {
        let dir = TestDir::new("stats-span");
        let (mut w, series) = fixture(dir.path(), StagePolicy::default());
        no_flush(&w);
        assert_eq!(
            tier_span(w.connection()).expect("span"),
            TierSpan::default()
        );
        let a = series[&GroupId(1)][0];
        for i in 0..2 * DAY / (60 * SECOND) {
            let t = BASE + i * 60 * SECOND;
            let f = frame(
                GroupId(1),
                t,
                &[(a, Some((i % 7) as f64), SampleFlags::NONE)],
            );
            w.accept(&f).expect("accept");
        }
        crate::event::insert(
            w.connection(),
            &crate::event::Event::Suspend {
                ts: ts(BASE + HOUR),
            },
        )
        .expect("event");
        w.connection()
            .execute(
                "INSERT INTO event (ts, kind, data) VALUES (?1, 6, x'00')",
                [BASE - 10 * DAY],
            )
            .expect("an inventory change");
        w.run_daily(ts(BASE + 2 * DAY + HOUR), &JobPolicy::default())
            .expect("daily job");
        let s = tier_span(w.connection()).expect("span");
        let first_day = BASE - BASE.rem_euclid(DAY);
        assert!(
            s.raw
                .is_some_and(|r| (first_day..=BASE).contains(&r.micros())),
            "{s:?}"
        );
        assert_eq!(s.minute, Some(ts(first_day)), "{s:?}");
        assert_eq!(s.history, Some(ts(first_day)), "{s:?}");
    }

    /// Item 633 (review span-1, BC-3812): the history pass deletes the System-log events by their time, and the first
    /// read imports those of the 30 days before the install, older than every row Perfy recorded itself: the history
    /// tier starts at the oldest of them, so that the window asks before a shortening that deletes them (left out, a
    /// shortening within the first weeks deleted them with no question and no pending notice).
    #[test]
    fn the_history_span_starts_at_an_older_system_log_event() {
        let dir = TestDir::new("stats-span-system-log");
        let (w, _) = fixture(dir.path(), StagePolicy::default());
        no_flush(&w);
        crate::event::insert(
            w.connection(),
            &crate::event::Event::Suspend {
                ts: ts(BASE + HOUR),
            },
        )
        .expect("event");
        w.connection()
            .execute(
                "INSERT INTO system_event (ts, kind, record) VALUES (?1, 4, 1), (?2, 4, 2)",
                [BASE - 20 * DAY, BASE - 3 * DAY],
            )
            .expect("System-log events");
        assert_eq!(
            tier_span(w.connection()).expect("span").history,
            Some(ts(BASE - 20 * DAY))
        );
    }

    /// Item 633 (BC-3745, BC-3812): the history tier's span takes the oldest quarantine row by its time as the
    /// retention compares it. A TEXT of 3 MiB in a time is not read (a heap limit of 2 MiB; `min()` loaded it whole);
    /// a finite REAL (a flipped serial type) counts at its floor, the day the history pass deletes it with (review
    /// 633-correctness-1: left out, it let a shortening delete a row older than the span); an infinite one, which no
    /// pass lists, does not count. In a process of its own, as the heap limit is the process's.
    #[test]
    fn the_history_span_takes_the_quarantine_times_as_the_retention_compares_them() {
        use crate::inventory::tests::fresh;
        const NAME: &str = "stats::tests::the_history_span_takes_the_quarantine_times_as_the_retention_compares_them";
        const TEXT: usize = 3 * 1024 * 1024;
        const LIMIT: i64 = 2 * 1024 * 1024;
        if !fresh::is_child(NAME) {
            return fresh::run(NAME);
        }
        let dir = TestDir::new("stats-span-quarantine");
        let (w, _) = fixture(dir.path(), StagePolicy::default());
        no_flush(&w);
        drop(w);
        let path = dir.join("perfy.db");
        let inserted = crate::testutil::loosened(
            &path,
            "quarantine",
            ("ts INTEGER NOT NULL", "ts INTEGER NOT NULL"),
            &format!(
                "INSERT INTO quarantine (ts, origin, origin_id, reason, data) VALUES \
                 (printf('%.*c', {TEXT}, 'x'), 'stage', 1, 'text', x''), \
                 ({}.5, 'stage', 2, 'real', x''), (-9e999, 'stage', 3, 'infinite', x''), \
                 ({}, 'stage', 4, 'late', x''), ({}, 'stage', 5, 'early', x'')",
                BASE + HOUR,
                BASE + 5 * DAY,
                BASE + DAY
            ),
        );
        let conn = crate::db::open(&path, crate::db::Access::ReadWrite).expect("open");
        let limit = crate::testutil::heap_limit(&conn, LIMIT);
        let span = tier_span(&conn)
            .map(|s| s.history)
            .map_err(|e| e.to_string());
        assert_eq!(
            (limit, inserted, span),
            (LIMIT, 5, Ok(Some(ts(BASE + HOUR))))
        );
    }

    /// Review 633-tests-1 and 633-robustness-2 (BC-3812): the span reads no TEXT in a time that no index orders: the
    /// session end, and the block starts of the raw tables, whose unique keys start with the group or the series. Each
    /// holds a TEXT of 3 MiB under a heap limit of 2 MiB, where `min()` loaded it whole and failed the HistorySpan
    /// reply; the span comes from the other rows (the raw tier from one chunk at 3). In a process of its own, as the
    /// heap limit is the process's.
    #[test]
    fn the_tier_span_reads_no_text_in_a_time_that_no_index_orders() {
        use crate::inventory::tests::fresh;
        const NAME: &str =
            "stats::tests::the_tier_span_reads_no_text_in_a_time_that_no_index_orders";
        const TEXT: usize = 3 * 1024 * 1024;
        const LIMIT: i64 = 2 * 1024 * 1024;
        if !fresh::is_child(NAME) {
            return fresh::run(NAME);
        }
        let dir = TestDir::new("stats-span-text");
        let path = store_with_a_blob_row_in_each_table(&dir);
        {
            let conn = rusqlite::Connection::open(&path).expect("open");
            conn.execute_batch(
                "INSERT INTO session (boot, start_ts, end_ts) VALUES (1, 1, 7), (1, 1, 8); \
                 INSERT INTO raw_chunk (series, block_start, valid_count, data) \
                 VALUES ((SELECT min(id) FROM series), 3, 1, zeroblob(7));",
            )
            .expect("rows");
        }
        let text = format!("printf('%.*c', {TEXT}, 'x')");
        let mut changed = crate::testutil::loosened(
            &path,
            "session",
            ("end_ts INTEGER", "end_ts INTEGER"),
            &format!("UPDATE session SET end_ts = {text} WHERE end_ts = 8"),
        );
        for table in ["raw_ticks", "raw_chunk", "proc_block"] {
            changed += crate::testutil::loosened(
                &path,
                table,
                ("block_start INTEGER", "block_start INTEGER"),
                &format!("UPDATE {table} SET block_start = {text} WHERE block_start = 1"),
            );
        }
        let conn = crate::db::open(&path, crate::db::Access::ReadWrite).expect("open");
        let limit = crate::testutil::heap_limit(&conn, LIMIT);
        let span = tier_span(&conn).map_err(|e| e.to_string());
        assert_eq!(
            (limit, changed, span),
            (
                LIMIT,
                4,
                Ok(TierSpan {
                    raw: Some(ts(3)),
                    minute: Some(ts(1)),
                    history: Some(ts(1)),
                })
            )
        );
    }

    /// Review 633-robustness-2 (BC-3812): a REAL time in any table of the span (a flipped serial type; STRICT checks
    /// the types on write only) counts at its floor, the day a retention pass deletes it with, where `Option<i64>`
    /// refused it and failed the whole HistorySpan reply; an infinite one (in the quarantine), which no pass lists, does
    /// not count. Every
    /// time of the store is a REAL: half a microsecond past its value, except the oldest of each tier, half a
    /// microsecond before.
    #[test]
    fn the_tier_span_takes_a_real_time_at_its_floor() {
        let dir = TestDir::new("stats-span-real");
        let path = store_with_a_blob_row_in_each_table(&dir);
        {
            let conn = rusqlite::Connection::open(&path).expect("open");
            conn.execute_batch(
                "INSERT INTO session (boot, start_ts, end_ts) VALUES (1, 1, 7); \
                 INSERT INTO proc_image (id, name) VALUES (1, 'a.exe'); \
                 INSERT INTO proc_day (day, image, instances, rows, cpu_time, cpu_time_max, private_max, \
                 working_set_max, io_bytes) VALUES (1, 1, 1, 1, 0, 0, 0, 0, 0); \
                 INSERT INTO quarantine (ts, origin, origin_id, reason, data) VALUES (1, 'stage', 1, 'r', x''); \
                 INSERT INTO system_event (ts, kind, record) VALUES (1, 4, 1);",
            )
            .expect("rows");
        }
        // Each table's condition for the rows moved before their value: the oldest of each tier.
        for (table, column, oldest) in [
            ("rollup", "day", "level = 60"),
            ("label_rollup", "day", "0"),
            ("proc_day", "day", "0"),
            ("event", "ts", "0"),
            ("episode", "end_ts", "0"),
            ("workload_session", "end_ts", "0"),
            ("session", "end_ts", "0"),
            ("quarantine", "ts", "1"),
            ("system_event", "ts", "0"),
            ("raw_ticks", "block_start", "0"),
            ("raw_chunk", "block_start", "1"),
            ("proc_block", "block_start", "0"),
        ] {
            let changed = crate::testutil::loosened(
                &path,
                table,
                (column, column),
                &format!(
                    "UPDATE {table} SET {column} = {column} + CASE WHEN {oldest} THEN -0.5 ELSE 0.5 END"
                ),
            );
            assert!(changed > 0, "{table}");
        }
        // Counted, it would make the quarantine's oldest time unknown and the span that of the other history rows.
        crate::testutil::loosened(
            &path,
            "quarantine",
            ("ts", "ts"),
            "INSERT INTO quarantine (ts, origin, origin_id, reason, data) VALUES (-9e999, 'stage', 2, 'r', x'')",
        );
        let conn = crate::db::open(&path, crate::db::Access::ReadWrite).expect("open");
        // The oldest of each tier, at 1 - 0.5, floor 0: the chunk (raw), the minute rollup, the quarantine row (history;
        // every other history time is 1 + 0.5 or later, floor 1 or later).
        assert_eq!(
            tier_span(&conn).map_err(|e| e.to_string()),
            Ok(TierSpan {
                raw: Some(ts(0)),
                minute: Some(ts(0)),
                history: Some(ts(0)),
            })
        );
    }

    /// R476-B3: the oldest event of the history tier is looked for among the oldest rows of the `ts` index; when they
    /// are all inventory changes, the next row's time stands for it (no later than the real one: the safe side), and
    /// a store of inventory changes only has none. The `kind` filter walked every older inventory change.
    #[test]
    fn the_oldest_history_event_is_looked_for_among_the_oldest_rows() {
        let dir = TestDir::new("stats-oldest-event");
        let conn = crate::db::open(&dir.join("e.db"), crate::db::Access::ReadWrite).expect("open");
        let change = |t: i64| {
            conn.execute(
                "INSERT INTO event (ts, kind, data) VALUES (?1, 6, x'00')",
                [t],
            )
            .expect("an inventory change");
        };
        for t in 1..=5 {
            change(t);
        }
        let only_changes = [
            oldest_history_event(&conn, 3),
            oldest_history_event(&conn, 10),
        ]
        .map(|r| r.expect("read"));
        crate::event::insert(&conn, &crate::event::Event::Suspend { ts: ts(10) }).expect("event");
        let with_event = [
            oldest_history_event(&conn, 3),
            oldest_history_event(&conn, 10),
        ]
        .map(|r| r.expect("read"));
        assert_eq!(
            (only_changes, with_event),
            ([Some(4), None], [Some(4), Some(10)])
        );
    }

    /// The tables whose blob bytes the totals sum: the table, the column summed, the blob length of the one row that
    /// [`store_with_a_blob_row_in_each_table`] writes (each its own, so that a total names its table) and the
    /// statement that writes it.
    const BLOB_ROWS: [(&str, &str, usize, &str); 12] = [
        (
            "stage",
            "data",
            3,
            "INSERT INTO stage (t0, t1, data) VALUES (1, 2, zeroblob(3))",
        ),
        (
            "raw_ticks",
            "data",
            5,
            "INSERT INTO raw_ticks (sample_group, block_start, tick_count, data) \
             VALUES (1, 1, 1, zeroblob(5))",
        ),
        (
            "raw_chunk",
            "data",
            7,
            "INSERT INTO raw_chunk (series, block_start, valid_count, data) \
             VALUES ((SELECT min(id) FROM series), 1, 1, zeroblob(7))",
        ),
        (
            "rollup",
            "data",
            11,
            "INSERT INTO rollup (level, series, day, data) \
             VALUES (60, (SELECT min(id) FROM series), 1, zeroblob(11))",
        ),
        (
            "rollup",
            "data",
            13,
            "INSERT INTO rollup (level, series, day, data) \
             VALUES (3600, (SELECT min(id) FROM series), 1, zeroblob(13))",
        ),
        (
            "proc_block",
            "data",
            17,
            "INSERT INTO proc_block (sample_group, block_start, tick_count, row_count, data) \
             VALUES (1, 1, 1, 1, zeroblob(17))",
        ),
        (
            "label_rollup",
            "data",
            19,
            "INSERT INTO label_rollup (level, day, data) VALUES (60, 1, zeroblob(19))",
        ),
        (
            "label_rollup",
            "data",
            23,
            "INSERT INTO label_rollup (level, day, data) VALUES (3600, 1, zeroblob(23))",
        ),
        (
            "event",
            "data",
            29,
            "INSERT INTO event (ts, kind, data) VALUES (1, 1, zeroblob(29))",
        ),
        (
            "episode",
            "top",
            31,
            "INSERT INTO episode (resource, entity, start_ts, end_ts, sustained, tags, confidence, version, top) \
             VALUES (1, 'ab', 1, 2, 0, 0, 0.5, 0, zeroblob(31))",
        ),
        (
            "workload_session",
            "summary",
            37,
            "INSERT INTO workload_session (workload, start_ts, end_ts, seconds, version, summary) \
             VALUES (1, 1, 2, 1, 0, zeroblob(37))",
        ),
        (
            "inventory_snapshot",
            "data",
            41,
            "INSERT INTO inventory_snapshot (ts, data) VALUES (1, zeroblob(41))",
        ),
    ];

    /// A store with the rows of [`BLOB_ROWS`], closed, at `dir`'s `perfy.db`.
    fn store_with_a_blob_row_in_each_table(dir: &TestDir) -> std::path::PathBuf {
        let (w, _) = fixture(dir.path(), StagePolicy::default());
        no_flush(&w);
        for (_, _, _, insert) in BLOB_ROWS {
            w.connection().execute(insert, []).expect(insert);
        }
        drop(w);
        dir.join("perfy.db")
    }

    /// The sizes the totals give: the bytes of the stage, ticks, chunk, process, minute and hour tiers, then the
    /// bytes per day of the minute, hour and rest tiers.
    type Sizes = ([u64; 6], [Option<f64>; 3]);

    fn sizes(t: &Totals) -> Sizes {
        let e = &t.efficiency;
        (
            [
                e.stage.bytes,
                e.raw_ticks.bytes,
                e.raw_chunks.bytes,
                e.proc_blocks.bytes,
                e.l1.bytes,
                e.l2.bytes,
            ],
            [
                t.history.minute_bytes_per_day,
                t.history.hour_bytes_per_day,
                t.history.rest_bytes_per_day,
            ],
        )
    }

    /// Item 634: the totals of a store with one blob row in each table, each of its own length, give each table's
    /// bytes: the stage, ticks, chunk, process and rollup bytes of the efficiency; the rollups and label rollups of
    /// the minute and hour tiers; the events, episodes (their entity text too), sessions and snapshots of the rest.
    #[test]
    fn the_totals_sum_the_blob_bytes_of_each_table() {
        let dir = TestDir::new("stats-blob-rows");
        let path = store_with_a_blob_row_in_each_table(&dir);
        let conn = crate::db::open(&path, crate::db::Access::ReadWrite).expect("open");
        let read = totals(&conn, ts(BASE + DAY)).expect("totals");
        assert_eq!(
            sizes(&read),
            (
                [3, 5, 7, 17, 11, 13],
                [
                    Some(f64::from(11 + 19)),
                    Some(f64::from(13 + 23)),
                    // The events, the episode's top images and entity text, the sessions and the snapshots.
                    Some(f64::from(29 + 31 + 2 + 37 + 41)),
                ],
            )
        );
    }

    /// Item 634 (BC-3745): a TEXT value in a column of BLOB (STRICT checks a type only on write, and the open runs
    /// no `quick_check`) is summed by its byte length without being read: `octet_length()` takes it from the
    /// record header, where `length()` reads a TEXT whole. Each table of [`BLOB_ROWS`] holds a TEXT of 3 MiB under
    /// a SQLite heap limit of 2 MiB, so that a sum that read the values would fail for lack of memory; the totals
    /// are read and give each table's bytes. In a process of its own, as the heap limit is the process's.
    #[test]
    fn a_text_value_in_a_blob_column_is_summed_without_being_read() {
        use crate::inventory::tests::fresh;
        const NAME: &str =
            "stats::tests::a_text_value_in_a_blob_column_is_summed_without_being_read";
        const TEXT: usize = 3 * 1024 * 1024;
        const LIMIT: i64 = 2 * 1024 * 1024;
        if !fresh::is_child(NAME) {
            return fresh::run(NAME);
        }
        let dir = TestDir::new("stats-text-in-blob");
        let path = store_with_a_blob_row_in_each_table(&dir);
        let mut done = std::collections::BTreeSet::new();
        for (table, column, _, _) in BLOB_ROWS {
            if !done.insert(table) {
                continue;
            }
            // Only STRICT goes: the column keeps the TEXT as it is.
            let changed = crate::testutil::loosened(
                &path,
                table,
                ("BLOB", "BLOB"),
                &format!("UPDATE {table} SET {column} = printf('%.*c', {TEXT}, 'x')"),
            );
            assert!(changed > 0, "{table}");
        }
        let conn = crate::db::open(&path, crate::db::Access::ReadWrite).expect("open");
        let limit = crate::testutil::heap_limit(&conn, LIMIT);
        let read = totals(&conn, ts(BASE + DAY))
            .map(|t| sizes(&t))
            .map_err(|e| e.to_string());
        let text = TEXT as f64;
        assert_eq!(
            (limit, read),
            (
                LIMIT,
                Ok((
                    [TEXT as u64; 6],
                    [
                        Some(2.0 * text),
                        Some(2.0 * text),
                        // The events, the episode's top images and its 2-byte entity, the sessions, the snapshots.
                        Some(4.0 * text + 2.0),
                    ],
                )),
            ),
            "the heap limit set; every table's bytes summed unread"
        );
    }

    /// Item 633 (BC-3745): a TEXT value in an INTEGER column that a total sums or counts by day (STRICT checks a type
    /// only on write) is not read: the terms take `typeof` from the record header, where `sum()` and `count(DISTINCT)`
    /// loaded the value whole and `sum()` turned into a REAL that failed the scan. The columns of a unique index
    /// (`rollup.day`) are not covered: an index search compares the stored key whole. Each column holds a TEXT of 3 MiB
    /// under a SQLite heap limit of 2 MiB; the totals are read, and the rows of the table still count. In a process
    /// of its own, as the heap limit is the process's.
    #[test]
    fn a_text_value_in_an_integer_column_is_left_out_of_the_totals_unread() {
        use crate::inventory::tests::fresh;
        const NAME: &str =
            "stats::tests::a_text_value_in_an_integer_column_is_left_out_of_the_totals_unread";
        const TEXT: usize = 3 * 1024 * 1024;
        const LIMIT: i64 = 2 * 1024 * 1024;
        if !fresh::is_child(NAME) {
            return fresh::run(NAME);
        }
        let dir = TestDir::new("stats-text-in-integer");
        let path = store_with_a_blob_row_in_each_table(&dir);
        let mut changed = 0;
        for (table, columns) in [
            ("raw_ticks", &["tick_count"][..]),
            ("raw_chunk", &["valid_count", "block_start"]),
            ("proc_block", &["row_count"]),
            ("stage", &["t0"]),
        ] {
            let set = columns
                .iter()
                .map(|c| format!("{c} = printf('%.*c', {TEXT}, 'x')"))
                .collect::<Vec<_>>()
                .join(", ");
            // STRICT goes, and the stage's check on its times: the column keeps the TEXT as it is.
            changed += crate::testutil::loosened(
                &path,
                table,
                ("CHECK (t1 >= t0)", ""),
                &format!("UPDATE {table} SET {set}"),
            );
        }
        let conn = crate::db::open(&path, crate::db::Access::ReadWrite).expect("open");
        let limit = crate::testutil::heap_limit(&conn, LIMIT);
        let read = efficiency(&conn)
            .map(|e| {
                [&e.raw_ticks, &e.raw_chunks, &e.proc_blocks, &e.stage, &e.l1]
                    .map(|t| (t.rows, t.samples, t.days))
            })
            .map_err(|e| e.to_string());
        assert_eq!(
            (limit, changed, read),
            (
                LIMIT,
                4,
                // Each table keeps its one row; the TEXT counts for no slot and no day (rows, slots, days). The
                // chunk's TEXT start matches no tick row, so its slots are 0 too; the rollups are untouched.
                Ok([(1, 0, 1), (1, 0, 0), (1, 0, 1), (1, 0, 0), (1, 1440, 1)])
            )
        );
    }

    /// Item 633 (BC-3745): the recording share sums the tick counts of the blocks in its window; a TEXT in a tick
    /// count is left out unread (3 MiB under a heap limit of 2 MiB), where it was read whole and made the sum a
    /// REAL that failed the share (and with it the history profile). In a process of its own.
    #[test]
    fn a_text_value_in_a_tick_count_leaves_the_recording_share_going() {
        use crate::inventory::tests::fresh;
        const NAME: &str =
            "stats::tests::a_text_value_in_a_tick_count_leaves_the_recording_share_going";
        const TEXT: usize = 3 * 1024 * 1024;
        const LIMIT: i64 = 2 * 1024 * 1024;
        if !fresh::is_child(NAME) {
            return fresh::run(NAME);
        }
        let dir = TestDir::new("stats-text-tick-count");
        let (w, _) = fixture(dir.path(), StagePolicy::default());
        no_flush(&w);
        for (at, ticks) in [(BASE + HOUR, 3600), (BASE + 2 * HOUR, 1800)] {
            w.connection()
                .execute(
                    "INSERT INTO raw_ticks (sample_group, block_start, tick_count, data) \
                     VALUES (1, ?1, ?2, zeroblob(5))",
                    (at, ticks),
                )
                .expect("ticks");
        }
        drop(w);
        let path = dir.join("perfy.db");
        let changed = crate::testutil::loosened(
            &path,
            "raw_ticks",
            ("INTEGER", "INTEGER"),
            &format!(
                "UPDATE raw_ticks SET tick_count = printf('%.*c', {TEXT}, 'x') WHERE block_start = {}",
                BASE + HOUR
            ),
        );
        let conn = crate::db::open(&path, crate::db::Access::ReadWrite).expect("open");
        let limit = crate::testutil::heap_limit(&conn, LIMIT);
        let now = BASE + 3 * HOUR;
        let share = recording_share(&conn, ts(now)).map_err(|e| e.to_string());
        // The window starts at the first block, whose ticks are left out: 1800 s of ticks over the two hours
        // since it.
        let elapsed = (now - (BASE + HOUR)) / SECOND;
        assert_eq!(
            (limit, changed, share),
            (LIMIT, 1, Ok(Some(1800.0 / elapsed as f64)))
        );
    }

    /// Review 633-robustness-3 (N3R-F11): tick counts whose sum passes `i64` (each within the schema's check, which
    /// only a damaged or tampered file holds this large) are summed in `f64` and capped, where `sum()` failed the totals
    /// and the recording share with "integer overflow": the ticks tier counts 2^63 slots, and the share is the whole
    /// window.
    #[test]
    fn tick_counts_past_the_integer_range_are_summed_without_failing() {
        let dir = TestDir::new("stats-count-overflow");
        let (w, _) = fixture(dir.path(), StagePolicy::default());
        no_flush(&w);
        for (at, ticks) in [(BASE + HOUR, i64::MAX), (BASE + 2 * HOUR, 1)] {
            w.connection()
                .execute(
                    "INSERT INTO raw_ticks (sample_group, block_start, tick_count, data) \
                     VALUES (1, ?1, ?2, zeroblob(5))",
                    (at, ticks),
                )
                .expect("ticks");
        }
        let conn = w.connection();
        let read = efficiency(conn)
            .map(|e| e.raw_ticks.samples)
            .map_err(|e| e.to_string());
        let share = recording_share(conn, ts(BASE + 3 * HOUR)).map_err(|e| e.to_string());
        assert_eq!((read, share), (Ok(1u64 << 63), Ok(Some(1.0))));
    }

    /// Two days of minute samples, rolled up, with events and process aggregates: each tier's bytes per
    /// recorded day are the blob bytes of its rows over its days, and the overhead is the file over every blob.
    #[test]
    fn the_history_profile_gives_the_bytes_of_a_day_per_tier() {
        let dir = TestDir::new("stats-profile");
        let (mut w, series) = fixture(dir.path(), StagePolicy::default());
        no_flush(&w);
        let a = series[&GroupId(1)][0];
        for i in 0..2 * DAY / (60 * SECOND) {
            let t = BASE + i * 60 * SECOND;
            let section =
                crate::testutil::proc_section(GroupId(1), t, &crate::testutil::daily_rows(t));
            let f = frame(
                GroupId(1),
                t,
                &[(a, Some((i % 7) as f64), SampleFlags::NONE)],
            );
            w.accept_with_processes(&f, Some(&section)).expect("accept");
        }
        let conn_events = [
            crate::event::Event::Suspend {
                ts: ts(BASE + HOUR),
            },
            crate::event::Event::RecordingChange {
                ts: ts(BASE + DAY),
                on: false,
                sid: "S-1-5-21-1-2-3-1001".to_owned(),
            },
        ];
        for e in &conn_events {
            crate::event::insert(w.connection(), e).expect("event");
        }
        w.run_daily(ts(BASE + 2 * DAY + HOUR), &JobPolicy::default())
            .expect("daily job");
        let conn = w.connection();
        let sum = |sql: &str| {
            conn.query_row(sql, [], |r| r.get::<_, i64>(0))
                .expect("sum") as f64
        };
        let e = efficiency(conn).expect("stats");
        let rest = sum("SELECT sum(length(data)) FROM event")
            + 48.0 * sum("SELECT count(*) FROM proc_day");
        let blobs = e.blob_bytes() as f64 + rest;
        let p = history_profile(conn, ts(BASE + 2 * DAY + HOUR)).expect("profile");
        assert_eq!(
            (
                p.raw_bytes_per_day,
                p.minute_bytes_per_day,
                p.hour_bytes_per_day,
                p.rest_bytes_per_day,
                p.overhead_ratio
            ),
            (
                e.day_mb().map(|mb| mb * 1e6),
                Some(sum("SELECT sum(length(data)) FROM rollup WHERE level = 60") / 2.0),
                Some(sum("SELECT sum(length(data)) FROM rollup WHERE level = 3600") / 2.0),
                Some(rest / 2.0),
                Some((e.file_bytes - e.free_bytes) as f64 / blobs),
            )
        );
    }

    /// The chunk-table statements this thread ran while `read` ran.
    fn chunk_scans(read: impl FnOnce()) -> u32 {
        let before = CHUNK_SCANS.with(std::cell::Cell::get);
        read();
        CHUNK_SCANS.with(std::cell::Cell::get) - before
    }

    /// P-F07 of the 0.2.4 audit: the totals walk the chunk table once. Two days of minute samples on two series,
    /// rolled up: `totals` gives the efficiency and the history profile that the two calls give, with one
    /// statement over the chunk table where the two calls take two; that statement names the table once and
    /// gives the valid samples a separate sum gives.
    #[test]
    fn the_totals_walk_the_chunk_table_once() {
        let dir = TestDir::new("stats-totals");
        let (mut w, series) = fixture(dir.path(), StagePolicy::default());
        no_flush(&w);
        let (a, b) = (series[&GroupId(1)][0], series[&GroupId(1)][1]);
        for i in 0..2 * DAY / (60 * SECOND) {
            let f = frame(
                GroupId(1),
                BASE + i * 60 * SECOND,
                &[
                    (a, Some((i % 7) as f64), SampleFlags::NONE),
                    (b, (i % 3 == 0).then_some(1.0), SampleFlags::NONE),
                ],
            );
            w.accept(&f).expect("accept");
        }
        let now = ts(BASE + 2 * DAY + HOUR);
        w.run_daily(now, &JobPolicy::default()).expect("daily job");
        let conn = w.connection();
        let mut separate = None;
        assert_eq!(
            chunk_scans(|| {
                let e = efficiency(conn).expect("stats");
                let p = history_profile(conn, now).expect("profile");
                separate = Some((e, p));
            }),
            2,
            "one per call"
        );
        let mut both = None;
        assert_eq!(
            chunk_scans(|| both = Some(totals(conn, now).expect("totals"))),
            1
        );
        let (e, p) = separate.expect("read");
        assert!(e.raw_chunks.rows > 0 && e.raw_valid_samples > 0, "{e:?}");
        let valid: i64 = conn
            .query_row("SELECT sum(valid_count) FROM raw_chunk", [], |r| r.get(0))
            .expect("sum");
        assert_eq!(e.raw_valid_samples, valid as u64);
        assert_eq!(
            both,
            Some(Totals {
                efficiency: e,
                history: p
            })
        );
        // One scan, of the chunk table (alias `c`); the series and the ticks row of each chunk are looked up.
        let plan = crate::testutil::query_plan(conn, &chunk_totals_sql());
        let scans: Vec<&String> = plan
            .iter()
            .filter(|line| line.starts_with("SCAN"))
            .collect();
        assert_eq!(scans, ["SCAN c"], "{plan:?}");
    }

    /// Two days of a ±3 LSB random walk at 1 Hz on two series (one of them invalid half of the time),
    /// rolled up and compacted: the statistics equal the counts and sizes of the stored rows.
    #[test]
    fn statistics_match_the_stored_rows() {
        let dir = TestDir::new("stats-rows");
        let policy = StagePolicy {
            interval_us: HOUR,
            ..StagePolicy::default()
        };
        let (mut w, series) = fixture(dir.path(), policy);
        no_flush(&w);
        let (a, b) = (series[&GroupId(1)][0], series[&GroupId(1)][1]);
        let mut rng = Rng::new(9);
        let (mut x, mut y) = (0i64, 0i64);
        for i in 0..2 * DAY / SECOND {
            x += rng.range_i64(-3, 3);
            y += rng.range_i64(-3, 3);
            let valid_b = (i / 3600) % 2 == 0;
            let f = frame(
                GroupId(1),
                BASE + i * SECOND,
                &[
                    (a, Some(x as f64), SampleFlags::NONE),
                    (b, valid_b.then_some(y as f64), SampleFlags::NONE),
                ],
            );
            w.accept(&f).expect("accept");
        }
        let report = w
            .run_daily(ts(BASE + 2 * DAY + 3600 * SECOND), &JobPolicy::default())
            .expect("daily job");
        assert_eq!(report.compact.group_days, 2);
        let conn = w.connection();
        let e = efficiency(conn).expect("stats");
        // Recount from the rows themselves.
        let chunks: Vec<Vec<u8>> = conn
            .prepare("SELECT data FROM raw_chunk")
            .expect("prepare")
            .query_map([], |r| r.get(0))
            .expect("query")
            .collect::<Result<_, _>>()
            .expect("rows");
        let slots: u64 = chunks
            .iter()
            .map(|c| decode_chunk(c).expect("chunk").len() as u64)
            .sum();
        let valid: u64 = chunks
            .iter()
            .map(|c| {
                decode_chunk(c)
                    .expect("chunk")
                    .iter()
                    .filter(|s| s.usable().is_some())
                    .count() as u64
            })
            .sum();
        let bytes: u64 = chunks.iter().map(|c| c.len() as u64).sum();
        assert_eq!(
            e.raw_chunks,
            TierStats {
                rows: 4,
                bytes,
                samples: slots,
                days: 2
            }
        );
        assert_eq!(slots, 2 * 2 * 86_400, "two series, two compacted days");
        assert_eq!(e.raw_valid_samples, valid);
        assert_eq!(valid, 2 * 86_400 + 86_400);
        assert_eq!(
            (e.raw_ticks.rows, e.raw_ticks.samples, e.raw_ticks.days),
            (2, 2 * 86_400, 2)
        );
        assert_eq!((e.l1.rows, e.l1.samples, e.l1.days), (4, 4 * 1440, 2));
        assert_eq!((e.l2.rows, e.l2.samples, e.l2.days), (4, 4 * 24, 2));
        let raw = (e.raw_chunks.bytes + e.raw_ticks.bytes) as f64;
        assert_eq!(e.raw_bytes_per_sample(), Some(raw / slots as f64));
        assert_eq!(e.raw_mb_per_day(), Some(raw / 2.0 / 1e6));
        let year = 30.0 * raw / 2.0 + 365.0 * (e.l1.bytes as f64 / 2.0 + e.l2.bytes as f64 / 2.0);
        assert_eq!(e.projected_year_blob_bytes(), Some(year));
        assert!(e.file_bytes > e.blob_bytes());
        // A ±3 LSB random walk stays below the raw target of 1 byte per sample.
        assert!(
            e.raw_bytes_per_sample().is_some_and(|b| b < 1.0),
            "{:?}",
            e.raw_bytes_per_sample()
        );
        assert_eq!(e.targets()[0].1, Some(true));
    }

    /// Process rows of a busy machine: 24 rows per second out of 40 instances (a few new ones each
    /// minute), CPU time in clock ticks, slowly moving memory, sparse I/O.
    pub(crate) fn busy_section(
        rng: &mut Rng,
        tick: i64,
        memory: &mut [u64],
    ) -> perfy_model::process::ProcessSection {
        use perfy_model::process::{GpuUse, OtherBucket, ProcessRow, ProcessSection, ProcessTick};
        let generation = tick / (60 * SECOND);
        let mut pids: Vec<u64> = (0..40u64).collect();
        for i in (1..pids.len()).rev() {
            pids.swap(i, rng.below(i as u64 + 1) as usize);
        }
        pids.truncate(24);
        pids.sort_unstable();
        let rows = pids
            .into_iter()
            .map(|k| {
                let slot = &mut memory[k as usize];
                if rng.chance(0.2) {
                    *slot = slot.saturating_add_signed(rng.range_i64(-64, 64) * 4096);
                }
                // Five of the forty are short-lived: a new instance every minute.
                let create_time = if k < 5 {
                    generation * 100 + k as i64
                } else {
                    k as i64
                };
                ProcessRow {
                    pid: 1000 + k,
                    create_time,
                    parent_pid: 4,
                    image: std::sync::Arc::from(format!("app{}.exe", k % 25)),
                    cpu_time: Some(rng.range_i64(0, 64) * 156_250),
                    working_set: *slot + (8 << 20),
                    private_bytes: *slot,
                    io_read_bytes: Some(if rng.chance(0.1) {
                        rng.range_i64(0, 1 << 20) as u64
                    } else {
                        0
                    }),
                    io_write_bytes: Some(if rng.chance(0.05) { 4096 } else { 0 }),
                    threads: 10,
                    max_thread_busy: None,
                    busiest_thread_id: None,
                    saturated_threads: 0,
                    // GPU engine use (M8.13): a game-like process with a noisy 3D load, a video decode
                    // in a browser-like process, a compositor-like process with a little 3D, zero for the
                    // rest; values come from PDH at 0.1 % resolution.
                    gpu: Some(match k {
                        5 => GpuUse {
                            util_3d: 0.55 + rng.range_i64(0, 100) as f64 / 1000.0,
                            ..GpuUse::default()
                        },
                        6 => GpuUse {
                            util_video_codec: 0.04 + rng.range_i64(0, 20) as f64 / 1000.0,
                            ..GpuUse::default()
                        },
                        7 => GpuUse {
                            util_3d: rng.range_i64(0, 30) as f64 / 1000.0,
                            ..GpuUse::default()
                        },
                        _ => GpuUse::default(),
                    }),
                    session: None,
                    in_run: false,
                    run_render: false,
                }
            })
            .collect::<Vec<ProcessRow>>();
        // The game-like process is the foreground whenever it has a row.
        let foreground = rows.iter().find(|r| r.pid == 1005).map(ProcessRow::key);
        ProcessSection {
            group: GroupId(1),
            tick: ts(tick),
            activity: perfy_model::process::Activity::Unknown,
            data: ProcessTick {
                rows,
                other: OtherBucket {
                    processes: 380,
                    cpu_time: rng.range_i64(0, 200) * 156_250,
                    private_bytes: 6 << 30,
                    io_bytes: rng.range_i64(0, 1 << 16) as u64,
                },
                foreground,
            },
        }
    }

    /// Four hours of process rows, sealed: the statistics count the stored rows and their bytes.
    #[test]
    fn process_rows_are_counted_with_their_bytes() {
        let dir = TestDir::new("stats-procs");
        let (mut w, series) = fixture(dir.path(), StagePolicy::default());
        no_flush(&w);
        let a = series[&GroupId(1)][0];
        let mut rng = Rng::new(17);
        let mut memory: Vec<u64> = (0..40).map(|k| (20 + 30 * k) << 20).collect();
        let ticks = 4 * HOUR / SECOND;
        for i in 0..ticks {
            let tick = BASE + i * SECOND;
            let section = busy_section(&mut rng, tick, &mut memory);
            let f = frame(GroupId(1), tick, &[(a, Some(1.0), SampleFlags::NONE)]);
            assert!(w.accept_with_processes(&f, Some(&section)).expect("accept"));
        }
        w.seal_due(ts(BASE + DAY)).expect("seal");
        let e = efficiency(w.connection()).expect("stats");
        let bytes: i64 = w
            .connection()
            .query_row("SELECT sum(length(data)) FROM proc_block", [], |r| r.get(0))
            .expect("bytes");
        assert_eq!(
            e.proc_blocks,
            TierStats {
                rows: 1,
                bytes: bytes as u64,
                samples: 24 * ticks as u64,
                days: 1
            }
        );
        assert_eq!(e.proc_images, 25);
        assert_eq!(e.proc_instances, 35 + 5 * 240);
        let per_row = e.bytes_per_process_row().expect("rows");
        println!(
            "process rows: {per_row:.2} B per row, {:.1} MB per day at 24 rows per second",
            per_row * 24.0 * 86_400.0 / 1e6
        );
        assert!(per_row < 6.0, "{per_row} B per row");
        assert!(
            e.day_mb()
                .is_some_and(|mb| mb > e.raw_mb_per_day().unwrap_or(0.0))
        );
    }
}
