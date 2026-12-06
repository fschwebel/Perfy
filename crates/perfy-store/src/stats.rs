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

fn u(v: i64) -> u64 {
    u64::try_from(v).unwrap_or(0)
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
        samples: u(r.get(2)?),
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
        "SELECT count(*), coalesce(sum(length(c.data)), 0), coalesce(sum(t.tick_count), 0), \
         count(DISTINCT c.block_start - (c.block_start % {DAY_US})), coalesce(sum(c.valid_count), 0) \
         FROM raw_chunk c JOIN series s ON s.id = c.series LEFT JOIN raw_ticks t \
         ON t.sample_group = s.sample_group AND t.block_start = c.block_start"
    )
}

/// Reads the statistics (a few aggregate queries; no blob is decoded). The chunk table, the largest of the
/// store, is walked once: its row, byte, slot, day and valid-sample sums come from one statement (a second
/// statement for the valid samples read every leaf page of the table again, P-F07 of the 0.2.4 audit).
pub fn efficiency(conn: &Connection) -> rusqlite::Result<Efficiency> {
    let day = DAY_US;
    #[cfg(test)]
    CHUNK_SCANS.with(|n| n.set(n.get().saturating_add(1)));
    let (raw_chunks, raw_valid_samples) =
        conn.query_row(&chunk_totals_sql(), [], |r| Ok((tier_of(r)?, u(r.get(4)?))))?;
    let raw_ticks = tier(
        conn,
        &format!(
            "SELECT count(*), coalesce(sum(length(data)), 0), coalesce(sum(tick_count), 0), \
             count(DISTINCT block_start - (block_start % {day})) FROM raw_ticks"
        ),
    )?;
    let stage = tier(
        conn,
        &format!(
            "SELECT count(*), coalesce(sum(length(data)), 0), 0, \
             count(DISTINCT t0 - (t0 % {day})) FROM stage"
        ),
    )?;
    let proc_blocks = tier(
        conn,
        &format!(
            "SELECT count(*), coalesce(sum(length(data)), 0), coalesce(sum(row_count), 0), \
             count(DISTINCT block_start - (block_start % {day})) FROM proc_block"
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
                "SELECT count(*), coalesce(sum(length(data)), 0), count(*) * {}, count(DISTINCT day) \
                 FROM rollup WHERE level = {}",
                l.rows(),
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
/// read older than what a shortening deletes (the window then asks: the safe side).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct TierSpan {
    pub raw: Option<Timestamp>,
    pub minute: Option<Timestamp>,
    pub history: Option<Timestamp>,
}

/// Reads [`TierSpan`] (min queries; the large tables by their time or day index).
pub fn tier_span(conn: &Connection) -> rusqlite::Result<TierSpan> {
    let oldest = |queries: &[&str]| -> rusqlite::Result<Option<Timestamp>> {
        let mut out: Option<i64> = None;
        for q in queries {
            let v: Option<i64> = conn.query_row(q, [], |r| r.get(0))?;
            out = match (out, v) {
                (Some(a), Some(b)) => Some(a.min(b)),
                (a, b) => a.or(b),
            };
        }
        Ok(out.map(Timestamp::from_micros))
    };
    let history = oldest(&[
        "SELECT min(day) FROM rollup WHERE level = 3600",
        "SELECT min(day) FROM label_rollup WHERE level = 3600",
        "SELECT min(day) FROM proc_day",
        "SELECT min(end_ts) FROM episode",
        "SELECT min(end_ts) FROM workload_session",
        "SELECT min(end_ts) FROM session",
        "SELECT min(ts) FROM quarantine",
    ])?;
    let event =
        oldest_history_event(conn, crate::event::LOOKBACK_ROWS)?.map(Timestamp::from_micros);
    Ok(TierSpan {
        raw: oldest(&[
            "SELECT min(block_start) FROM raw_ticks",
            "SELECT min(block_start) FROM raw_chunk",
            "SELECT min(block_start) FROM proc_block",
        ])?,
        minute: oldest(&[
            "SELECT min(day) FROM rollup WHERE level = 60",
            "SELECT min(day) FROM label_rollup WHERE level = 60",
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
fn oldest_history_event(conn: &Connection, rows: usize) -> rusqlite::Result<Option<i64>> {
    let limit = i64::try_from(rows).unwrap_or(i64::MAX);
    let found: Option<i64> = conn.query_row(
        "SELECT min(ts) FROM event WHERE id IN (SELECT id FROM event ORDER BY ts LIMIT ?1) AND kind <> 6",
        [limit],
        |r| r.get(0),
    )?;
    if found.is_some() {
        return Ok(found);
    }
    let (read, last): (i64, Option<i64>) = conn.query_row(
        "SELECT count(*), max(ts) FROM (SELECT ts FROM event ORDER BY ts LIMIT ?1)",
        [limit.saturating_add(1)],
        |r| Ok((r.get(0)?, r.get(1)?)),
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
            "SELECT coalesce(sum(length(data)), 0), count(*) FROM label_rollup WHERE level = ?1",
            [level.seconds()],
            |r| Ok((u(r.get(0)?), u(r.get(1)?))),
        )
    };
    // One label rollup row per level and day.
    let (label_l1, label_l1_days) = label(Level::L1)?;
    let (label_l2, label_l2_days) = label(Level::L2)?;
    let rest = [
        "SELECT coalesce(sum(length(data)), 0) FROM event".to_owned(),
        "SELECT coalesce(sum(length(top) + length(CAST(entity AS BLOB))), 0) FROM episode"
            .to_owned(),
        "SELECT coalesce(sum(length(summary)), 0) FROM workload_session".to_owned(),
        "SELECT coalesce(sum(length(data)), 0) FROM inventory_snapshot".to_owned(),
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

/// [`HistoryProfile::recording_share`].
fn recording_share(conn: &Connection, now: Timestamp) -> rusqlite::Result<Option<f64>> {
    let window = now.micros().saturating_sub(RECORDING_WINDOW_US);
    let (first, ticks): (Option<i64>, Option<i64>) = conn.query_row(
        "SELECT first, n FROM (SELECT min(t.block_start) AS first, sum(t.tick_count) AS n FROM raw_ticks t \
         JOIN sample_group g ON g.id = t.sample_group WHERE g.period_us = ?3 AND t.block_start >= ?1 \
         AND t.block_start < ?2 GROUP BY t.sample_group) ORDER BY n DESC LIMIT 1",
        (window, now.micros(), RECORDED_PERIOD_US),
        |r| Ok((r.get(0)?, r.get(1)?)),
    )
    .optional()?
    .unwrap_or((None, None));
    let (Some(first), Some(ticks)) = (first, ticks) else {
        return Ok(None);
    };
    let elapsed_us = now.micros().saturating_sub(first.max(window));
    Ok((elapsed_us > 0).then(|| {
        let seconds = ticks as f64 * RECORDED_PERIOD_US as f64;
        (seconds / elapsed_us as f64).clamp(0.0, 1.0)
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chunk::decode_chunk;
    use crate::jobs::JobPolicy;
    use crate::testutil::{BASE, DAY, HOUR, SECOND, fixture, frame, ts};
    use crate::writer::{StagePolicy, Writer};
    use perfy_model::frame::{GroupId, SampleFlags};

    /// The writer's commits no longer wait for the disk: these tests count rows and bytes, not durability, and
    /// commit thousands of times.
    fn no_flush(w: &Writer) {
        w.connection()
            .pragma_update(None, "synchronous", "OFF")
            .expect("synchronous");
    }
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
