//! The daily job (storage.md §10): rollups of completed UTC days, day compaction, retention and the
//! incremental vacuum. It runs once per UTC
//! day from 00:05 UTC, catches up missed days, works in small transactions and keeps its progress in
//! `job_state`, so a crash resumes where the last commit left off and a second run changes nothing.
//!
//! Progress marks (`job_state.done_until`, µs UTC):
//! - `rollup`: every day before it has its L1 and L2 rollups; `rollup/next_series`: within the day at the
//!   `rollup` mark, the series below this id are done. A batch of series is committed with the cursor.
//! - `retention/raw`: raw ticks and chunks before it are deleted (only days before the `rollup` mark; none while
//!   [`JobPolicy::raw_days`] keeps them forever).
//! - `retention/l1`: L1 rollups before it are deleted (none while [`JobPolicy::l1_days`] keeps them forever).
//! - `retention/label_l1`, `retention/l2`, `retention/history`: with a bounded history tier
//!   ([`JobPolicy::history_days`], #87), the label rollups of level 60, the hour rollups (numeric and label) and the
//!   rest of the history (events other than inventory changes, episodes, workload sessions, process aggregates)
//!   before it are deleted ([`crate::retention`]). Without one, they are kept forever.
//! - `compact`, `vacuum`: see [`crate::compact`].
//! - `proc_day`: every day before it has its process aggregates ([`crate::proc_jobs`]); raw retention waits
//!   for it, and deletes the day's process blobs and old instances with the raw rows.
//! - `label_rollup`: every day before it has its label rollups ([`crate::label_rollup`], M6b); raw retention
//!   waits for it.
//! - `daily`: the UTC day of the last complete run (the job is due once per day).
//!
//! Every time is UTC; local time and DST play no part. The job reads sealed rows only: the caller seals
//! every block that ended before the day it runs on first ([`crate::writer::Writer::run_daily`] does).

use crate::compact::{self, CompactReport};
use crate::damaged_key::{LeftRows, whole_or_by_row};
use crate::failpoint;
use crate::key_repair::{Compared, KeyCheck, KeyRepairs};
use crate::proc_jobs::{self, ProcJobReport};
use crate::quarantine::CorruptRow;
use crate::reader::{ReadError, read_samples};
use crate::rollup::{self, DAY_US, Level, StoreError, day_start};
use perfy_model::identity::SeriesId;
use perfy_model::time::Timestamp;
use rusqlite::{Connection, OptionalExtension, TransactionBehavior};
use std::cell::Cell;
use std::collections::BTreeSet;
use std::fmt;
use std::time::{Duration, Instant};

pub const ROLLUP_KEY: &str = "rollup";
pub const ROLLUP_CURSOR_KEY: &str = "rollup/next_series";
pub const RETENTION_RAW_KEY: &str = "retention/raw";
pub const RETENTION_L1_KEY: &str = "retention/l1";
pub const DAILY_KEY: &str = "daily";

/// Item 633 (BC-3745): the longest `job_state` name, in bytes, that a statement reads to test it by its prefix. Every
/// name the store writes is shorter (a kept mark's is at most 54 bytes), and `name` is a TEXT of any length in a
/// damaged or tampered file (nothing limits its length), which `substr` reads whole, up to 10^9 bytes. The
/// statements that test a name by its prefix take its length from the record header first (`octet_length`) and leave
/// a longer name unread.
pub(crate) const MAX_MARK_NAME_READ: i64 = 128;

/// The job starts this long after UTC midnight.
pub const START_AFTER_MIDNIGHT_US: i64 = 5 * 60 * 1_000_000;

/// Retention and batch sizes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct JobPolicy {
    /// Days of raw data kept before the current UTC day; `None`: kept forever (the "Keep everything" choice,
    /// DEC-193).
    pub raw_days: Option<i64>,
    /// Days of L1 rollups kept before the current UTC day; `None`: kept forever ("Keep everything").
    pub l1_days: Option<i64>,
    /// Days kept before the current UTC day of the history tier (DEC-185 RS-2): hour rollups, events other than
    /// inventory changes (annotations and marks among them), episodes, workload sessions, process aggregates and
    /// the image names nothing references any more; with it, the label rollups of level 60 follow `l1_days`.
    /// `None`: kept forever (the "Keep summaries" and "Keep everything" choices, and the behaviour before #87).
    /// Inventory snapshots and inventory changes are always kept ([`crate::retention`]).
    pub history_days: Option<i64>,
    /// Series rolled up per transaction.
    pub rollup_batch: usize,
    /// Days between two incremental vacuums (1: every night, so the pages freed by sealing, compaction and
    /// retention go back to the file system the same night; DB-FREE).
    pub vacuum_every_days: i64,
    /// Pages released per vacuum transaction.
    pub vacuum_step_pages: u32,
    /// Pages released per maintenance pass at most (T4-F05): a larger free list is released over the next
    /// passes, so a catch-up after weeks without the service does not hold the writer thread for long.
    pub vacuum_budget_pages: u64,
    /// What one maintenance pass may spend on the rewrite of blobs older than this build writes (R2-F02):
    /// [`REWRITE_BUDGET_ROWS`] rows or [`REWRITE_BUDGET_TIME`], so that the writer thread goes back to its
    /// frames within about a quarter of a second.
    pub rewrite_budget: crate::migrate::Budget,
    /// The time one call of the daily job may work before it returns with the job unfinished
    /// ([`JobReport::pending`]); the next call continues from the marks. `None`: the whole job in one call. The
    /// writer thread gives its timed maintenance passes a budget, so that frames do not wait behind a job of
    /// seconds (P-F19 of the 0.2.4 audit).
    pub pass_budget: Option<Duration>,
}

/// Until when one call of the daily job may work (no instant: until the job is done), shared by its steps. Each
/// step asks [`Deadline::stop`] before a unit of work (one transaction, or one day) and calls
/// [`Deadline::worked`] after it: a call that finds work always does one unit, and stops before the next one
/// once the deadline has passed, so it overruns its budget by one unit at most, whichever step the units
/// belong to.
#[derive(Debug)]
pub(crate) struct Deadline {
    at: Option<Instant>,
    worked: Cell<bool>,
}

impl Deadline {
    /// No deadline.
    pub(crate) fn none() -> Deadline {
        Deadline::after(None)
    }

    /// `budget` from now (no deadline without a budget).
    pub(crate) fn after(budget: Option<Duration>) -> Deadline {
        Deadline {
            at: budget.and_then(|b| Instant::now().checked_add(b)),
            worked: Cell::new(false),
        }
    }

    /// True when the call must stop before its next unit of work: it did one already, and the deadline passed.
    pub(crate) fn stop(&self) -> bool {
        self.worked.get() && self.at.is_some_and(|at| Instant::now() >= at)
    }

    /// Notes a unit of work done (committed).
    pub(crate) fn worked(&self) {
        self.worked.set(true);
    }
}

/// Rows scanned per maintenance pass by the blob rewrite at most.
pub const REWRITE_BUDGET_ROWS: usize = 4096;
/// Time spent per maintenance pass by the blob rewrite at most (plus the decode of one row).
pub const REWRITE_BUDGET_TIME: std::time::Duration = std::time::Duration::from_millis(200);

impl Default for JobPolicy {
    fn default() -> Self {
        JobPolicy {
            raw_days: Some(30),
            l1_days: Some(365),
            history_days: None,
            rollup_batch: 32,
            vacuum_every_days: 1,
            vacuum_step_pages: 256,
            vacuum_budget_pages: 16_384,
            rewrite_budget: crate::migrate::Budget {
                rows: REWRITE_BUDGET_ROWS,
                time: REWRITE_BUDGET_TIME,
            },
            pass_budget: None,
        }
    }
}

#[derive(Debug)]
pub enum JobError {
    Sqlite(rusqlite::Error),
    Read(ReadError),
    Rollup(StoreError),
    Catalogue(crate::catalogue::CatalogueError),
}

impl fmt::Display for JobError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            JobError::Sqlite(e) => write!(f, "SQLite: {e}"),
            JobError::Read(e) => write!(f, "{e}"),
            JobError::Rollup(e) => write!(f, "{e}"),
            JobError::Catalogue(e) => write!(f, "{e}"),
        }
    }
}

impl JobError {
    /// The SQLite error it wraps, at any depth: a job's own statements, its reads, the rollups it stores, the
    /// catalogue (`None`: another error; BC-2987).
    pub fn sqlite(&self) -> Option<&rusqlite::Error> {
        match self {
            JobError::Sqlite(e) => Some(e),
            JobError::Read(e) => e.sqlite(),
            JobError::Rollup(e) => e.sqlite(),
            JobError::Catalogue(e) => e.sqlite(),
        }
    }
}

impl std::error::Error for JobError {}

impl From<rusqlite::Error> for JobError {
    fn from(e: rusqlite::Error) -> Self {
        JobError::Sqlite(e)
    }
}

impl From<ReadError> for JobError {
    fn from(e: ReadError) -> Self {
        JobError::Read(e)
    }
}

impl From<StoreError> for JobError {
    fn from(e: StoreError) -> Self {
        JobError::Rollup(e)
    }
}

/// What one run did.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct JobReport {
    /// Days whose rollups were completed by this run.
    pub days_rolled_up: Vec<Timestamp>,
    /// Series-days rolled up by this run (each gives one L1 and one L2 row).
    pub series_days: u64,
    /// Days whose raw rows were deleted.
    pub raw_days_deleted: u64,
    /// Raw ticks and chunk rows deleted.
    pub raw_rows_deleted: u64,
    /// L1 rollup rows deleted.
    pub l1_rows_deleted: u64,
    /// What the history-tier retention deleted (#87; nothing without `JobPolicy::history_days`).
    pub history: crate::retention::HistoryReport,
    /// Day compaction.
    pub compact: CompactReport,
    /// Pages returned to the file system by the incremental vacuum.
    pub vacuumed_pages: u64,
    /// The error that stopped the vacuum (T4-F04: the vacuum is best effort; the job is still done for the
    /// day, and the vacuum mark is left unchanged so that the next night retries).
    pub vacuum_error: Option<String>,
    /// The vacuum stopped at its page budget, or was skipped while the disk is full: the writer continues it
    /// at its next maintenance passes (T4-F05).
    pub vacuum_pending: bool,
    /// Sealed rows that failed to decode while rolling up or compacting (their blocks are missing from the
    /// rollups; their group-days are not compacted).
    pub corrupt: Vec<CorruptRow>,
    /// The rows that damage in the store kept in place in this run, with the reason, and what the maintenance did not do
    /// because of it (item 635, BC-3930, BC-3931, [`crate::damaged_key`]).
    pub left: LeftRows,
    /// The series that have samples in a completed day and that the search by their number does not find, because a
    /// number of the `series` table is damaged: how many times one was met, and the first with its day. They have no
    /// rollups of that day; the other series, the day and the retention went on (security review stagewalk-4, BC-3746).
    pub series_not_found: Option<(u64, SeriesId, Timestamp)>,
    /// What the check of the block tables' keys repaired, or could not (item 635, [`crate::key_repair`]).
    pub keys: KeyRepairs,
    /// Process aggregates and retention.
    pub procs: ProcJobReport,
    /// Label rollups (M6b).
    pub labels: crate::label_rollup::LabelJobReport,
    /// The call stopped at its budget ([`JobPolicy::pass_budget`]) before the job was done: the `daily` mark is
    /// not set, and the next call continues.
    pub pending: bool,
}

/// A `job_state` mark. Item 635 (BC-3804): a mark that is not an integer (only a damaged file holds one) is no mark, so
/// that its step starts again from the data (the rollup from the first raw day, the retention from the oldest row) and
/// sets the mark anew. Read with `get::<i64>`, such a mark failed every daily run before any step (`is_due`, `retain`),
/// and the raw retention stopped for good. A step that goes over days it did before does not replace a stored row by one
/// computed from fewer rows (`label_rollup::completed_day`, `proc_jobs::aggregate_days_within`, `rollup::store`).
pub fn mark(conn: &Connection, key: &str) -> rusqlite::Result<Option<Timestamp>> {
    Ok(conn
        .query_row(
            "SELECT done_until FROM job_state WHERE name = ?1",
            [key],
            |r| crate::typed::integer_at(r, 0),
        )
        .optional()?
        .flatten()
        .map(Timestamp::from_micros))
}

pub(crate) fn set_mark(conn: &Connection, key: &str, t: Timestamp) -> rusqlite::Result<()> {
    conn.execute(
        "INSERT INTO job_state (name, done_until) VALUES (?1, ?2) \
         ON CONFLICT (name) DO UPDATE SET done_until = excluded.done_until",
        (key, t.micros()),
    )?;
    Ok(())
}

/// True when the daily run of the UTC day of `now` is due: from 00:05 UTC, once per day.
pub fn is_due(conn: &Connection, now: Timestamp) -> rusqlite::Result<bool> {
    let today = day_start(now);
    if now.micros() < today.micros() + START_AFTER_MIDNIGHT_US {
        return Ok(false);
    }
    Ok(mark(conn, DAILY_KEY)?.is_none_or(|done| done < today))
}

/// The UTC day of the first sealed tick at or after `from`, if any.
pub(crate) fn next_raw_day(
    conn: &Connection,
    from: Option<Timestamp>,
) -> rusqlite::Result<Option<Timestamp>> {
    // Item 635 (BC-3804): a block start that is not an integer names no day (`quarantine::stray_rows` finds its row).
    let first = conn.query_row(
        concat!(
            "SELECT min(block_start) FROM raw_ticks WHERE block_start >= ?1 AND ",
            crate::typed::is_time!("block_start")
        ),
        [from.map_or(i64::MIN, Timestamp::micros)],
        |r| crate::typed::integer_at(r, 0),
    )?;
    Ok(first.map(|t| day_start(Timestamp::from_micros(t))))
}

/// Runs the daily job for the UTC day of `now`: rollups of every completed day not yet rolled up, then
/// retention. Safe to call at any time and any number of times.
pub fn run_daily(
    conn: &Connection,
    now: Timestamp,
    policy: &JobPolicy,
) -> Result<JobReport, JobError> {
    run_daily_keeping(conn, now, policy, &Keep::default(), false)
}

/// What the daily job keeps whatever the retention: the rows the writer still holds in memory refer to them.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Keep {
    /// Process instances the open block holds rows of (kept whatever their last committed row).
    pub instances: BTreeSet<i64>,
    /// Image ids of the instances not committed yet (the history retention keeps them, #87).
    pub images: BTreeSet<i64>,
}

/// [`run_daily`], keeping what `keep` names. While `disk_full`, the vacuum is skipped (and reported pending).
pub fn run_daily_keeping(
    conn: &Connection,
    now: Timestamp,
    policy: &JobPolicy,
    keep: &Keep,
    disk_full: bool,
) -> Result<JobReport, JobError> {
    let mut report = JobReport::default();
    let mut keys = KeyCheck::default();
    run_daily_into(conn, now, policy, keep, disk_full, &mut keys, &mut report)?;
    Ok(report)
}

/// [`run_daily_keeping`] into `report`, which keeps what the steps did also when one of them failed: the steps
/// after a failed one still run and move their marks past the corrupt rows they meet, so the caller quarantines
/// `report.corrupt` whatever the result (BC-2509). `keys` says where the check of the block tables' keys stands on the
/// UTC day of `now` ([`crate::key_repair`]); the caller keeps it for the next call.
pub fn run_daily_into(
    conn: &Connection,
    now: Timestamp,
    policy: &JobPolicy,
    keep: &Keep,
    disk_full: bool,
    keys: &mut KeyCheck,
    report: &mut JobReport,
) -> Result<(), JobError> {
    let deadline = Deadline::after(policy.pass_budget);
    if !steps(conn, now, policy, keep, disk_full, keys, report, &deadline)? {
        report.pending = true;
        return Ok(());
    }
    if disk_full {
        // The vacuum writes its relocated pages to the WAL first: it would fail too. The writer continues
        // it once commits succeed again.
        report.vacuum_pending = true;
    } else {
        vacuum(conn, now, policy, report);
    }
    set_mark(conn, DAILY_KEY, day_start(now))?;
    Ok(())
}

/// The steps of the daily job before the vacuum, each from its own mark, until `deadline`: false when it passed
/// before they were done.
///
/// A step that fails does not hold the steps after it (S-F06 of the 0.2.4 audit, BC-700): each step reads only
/// what is committed, and retention deletes only what every step is done with (the rollup, process and label
/// marks bound its cutoffs), so the job goes on with the next step, and the first error is returned once every
/// step ran (the `daily` mark stays unset, so the next pass retries the failed step). A step that stops at the
/// deadline stops the call.
#[allow(clippy::too_many_arguments)]
fn steps(
    conn: &Connection,
    now: Timestamp,
    policy: &JobPolicy,
    keep: &Keep,
    disk_full: bool,
    keys: &mut KeyCheck,
    report: &mut JobReport,
    deadline: &Deadline,
) -> Result<bool, JobError> {
    let today = day_start(now);
    let oldest = Timestamp::from_micros(cutoff(today.micros(), policy.raw_days));
    let mut failed = None;
    // Before every search of the steps (item 635, BC-3931): the damaged keys whose right value is proven are repaired, so
    // that the rollups, the compaction and the retention find every intact row. The others stay, and the steps go past
    // them.
    // A mark that does not read fails its own step, not the others: here it is none, and every key is compared.
    let done_until = |key| {
        let mark = mark(conn, key).ok().flatten();
        mark.map_or(i64::MIN, Timestamp::micros)
    };
    let compared = Compared {
        from: done_until(ROLLUP_KEY).min(done_until(compact::COMPACT_KEY)),
        until: oldest.micros(),
    };
    if !keys.run(
        conn,
        today.micros(),
        compared,
        disk_full,
        deadline,
        &mut report.keys,
    )? {
        return Ok(false);
    }
    // Then, once per UTC day, so that the rows no step meets are reported before the steps run (BC-3807): a row whose
    // start is not an integer is in no day's range. An index that does not read does not fail the job.
    if keys.first_search() {
        match crate::quarantine::stray_rows(conn) {
            Ok(rows) => report.corrupt.extend(rows),
            Err(e) => report.left.note(&format!(
                "the search for rows whose key is not an integer failed ({e})"
            )),
        }
    }
    let done = settle(roll_up(conn, now, policy, report, deadline), &mut failed)
        && {
            if keys.compacts() {
                // Into the job's report, also when it fails: the days before the failure are past the `compact`
                // mark, with their corrupt rows (BC-2509).
                let compacted = compact::compact_days_within(
                    conn,
                    today,
                    oldest,
                    deadline,
                    &mut report.compact,
                );
                report.corrupt.append(&mut report.compact.corrupt);
                settle(compacted.map_err(JobError::from), &mut failed)
            } else {
                // The `compact` mark stays: the days are compacted once the keys are repaired.
                report.left.note(compact::NOT_COMPACTED);
                true
            }
        }
        && settle(
            proc_jobs::aggregate_days_within(
                conn,
                today,
                &mut report.procs,
                &mut report.corrupt,
                deadline,
            )
            .map_err(JobError::from),
            &mut failed,
        )
        && settle(
            crate::label_rollup::roll_up_days_within(
                conn,
                today,
                &mut report.labels,
                &mut report.corrupt,
                deadline,
            ),
            &mut failed,
        )
        && settle(
            retain(conn, now, policy, keep, report, deadline),
            &mut failed,
        );
    // A row the search above found and a step met too is reported once.
    let mut seen = BTreeSet::new();
    report
        .corrupt
        .retain(|row| seen.insert((row.origin.table(), row.id)));
    match failed {
        Some(e) => Err(e),
        None => Ok(done),
    }
}

/// The outcome of one step for [`steps`]: true when the job goes on with the next step (the step is done, or
/// it failed and its error is kept in `failed` unless an earlier one is), false when it stopped at the deadline.
fn settle(outcome: Result<bool, JobError>, failed: &mut Option<JobError>) -> bool {
    match outcome {
        Ok(done) => done,
        Err(e) => {
            failed.get_or_insert(e);
            true
        }
    }
}

/// One best-effort pass of the incremental vacuum (T4-F04, T4-F05): its pages, or its error, go to
/// `report`, and `vacuum_pending` says whether a later pass should continue it.
pub fn vacuum(conn: &Connection, now: Timestamp, policy: &JobPolicy, report: &mut JobReport) {
    match compact::vacuum_if_due(
        conn,
        day_start(now),
        policy.vacuum_every_days,
        policy.vacuum_step_pages,
        policy.vacuum_budget_pages,
    ) {
        Ok(pass) => {
            report.vacuumed_pages += pass.released;
            report.vacuum_pending = !pass.complete;
        }
        Err(e) => {
            report.vacuum_error = Some(e.to_string());
            report.vacuum_pending = false;
        }
    }
}

/// The series with at least one chunk in `[day, day + 1 day)`, in id order: one walk of the `series` table, whose
/// rows' numbers may be out of order in a damaged file (BC-3746). Each batch of a day used to search for the numbers
/// from the last one on: with one damaged number, the search left out series, whose rollups of the day were never
/// written, or went back to series already done, in every daily run.
fn series_of_day(conn: &Connection, day: Timestamp) -> rusqlite::Result<BTreeSet<SeriesId>> {
    let mut st = conn.prepare(
        "SELECT s.id FROM series s WHERE EXISTS (SELECT 1 FROM raw_chunk c \
         WHERE c.series = s.id AND c.block_start >= ?1 AND c.block_start < ?2) ORDER BY s.id",
    )?;
    let ids = st.query_map((day.micros(), day.micros() + DAY_US), |r| {
        r.get::<_, i64>(0)
    })?;
    ids.filter_map(|id| match id {
        // A number past the range of an id is a damaged one, and names no chunk's series.
        Ok(id) => u32::try_from(id).ok().map(|id| Ok(SeriesId(id))),
        Err(e) => Some(Err(e)),
    })
    .collect()
}

/// Computes and stores the L1 and L2 rollups of one series and day; returns the corrupt rows met.
fn roll_up_series(
    conn: &Connection,
    series: SeriesId,
    day: Timestamp,
) -> Result<Vec<CorruptRow>, JobError> {
    let end = Timestamp::from_micros(day.micros() + DAY_US);
    let (meta, read) = read_samples(conn, None, series, day, end)?;
    store_series_day(conn, series, day, meta.resolution, &read.points)?;
    Ok(read.corrupt)
}

/// The L1 and L2 rollups of one series and day written again (the relabel, N3R-F03), only when every sealed row of
/// the day decodes and none of the day's sealed rows is in quarantine (N3R-F18: `moved`,
/// [`crate::quarantine::holds_sealed_rows`], which the caller asks once for the day, before its transaction): otherwise
/// the stored rollups stay as they are and the result is false.
pub(crate) fn roll_up_series_again(
    conn: &Connection,
    series: SeriesId,
    day: Timestamp,
    moved: bool,
) -> Result<bool, JobError> {
    if moved {
        return Ok(false);
    }
    let end = Timestamp::from_micros(day.micros().saturating_add(DAY_US));
    let (meta, read) = read_samples(conn, None, series, day, end)?;
    if !read.corrupt.is_empty() {
        return Ok(false);
    }
    conn.execute(
        "DELETE FROM rollup WHERE series = ?1 AND day = ?2",
        (i64::from(series.0), day.micros()),
    )?;
    store_series_day(conn, series, day, meta.resolution, &read.points)?;
    Ok(true)
}

/// Both levels of the rollups of one series and day from its stored samples.
fn store_series_day(
    conn: &Connection,
    series: SeriesId,
    day: Timestamp,
    resolution: perfy_model::units::Resolution,
    points: &[(Timestamp, crate::chunk::ChunkSample)],
) -> Result<(), JobError> {
    let params = rollup::series_params(conn, series)?
        .map(|p| p.1)
        .unwrap_or_default();
    // IMPLAUSIBLE samples are left out of the rollups (DEC-125).
    let valid: Vec<(Timestamp, i64)> = points
        .iter()
        .filter_map(|(t, s)| s.usable().map(|v| (*t, v)))
        .collect();
    for level in Level::ALL {
        let r = rollup::compute(level, day, &valid, resolution, &params);
        rollup::store(conn, series, day, &r)?;
    }
    Ok(())
}

/// Rolls up the completed days from the `rollup` mark on, a batch of series per transaction, until `deadline`:
/// false when it passed before every day was rolled up (the cursor says where the next call goes on).
fn roll_up(
    conn: &Connection,
    now: Timestamp,
    policy: &JobPolicy,
    report: &mut JobReport,
    deadline: &Deadline,
) -> Result<bool, JobError> {
    let today = day_start(now);
    let batch = policy.rollup_batch.max(1);
    let mut of_day: Option<(Timestamp, BTreeSet<SeriesId>)> = None;
    loop {
        let day = match mark(conn, ROLLUP_KEY)? {
            Some(day) => day,
            None => match next_raw_day(conn, None)? {
                Some(first) => first,
                None => return Ok(true),
            },
        };
        if day >= today {
            return Ok(true);
        }
        if deadline.stop() {
            return Ok(false);
        }
        let next = mark(conn, ROLLUP_CURSOR_KEY)?.map_or(0, Timestamp::micros);
        let all = match of_day.take() {
            Some((d, all)) if d == day => all,
            _ => series_of_day(conn, day)?,
        };
        let series: Vec<SeriesId> = all
            .iter()
            .copied()
            .filter(|s| i64::from(s.0) >= next)
            .take(batch)
            .collect();
        of_day = Some((day, all));
        let tx = rusqlite::Transaction::new_unchecked(conn, TransactionBehavior::Immediate)?;
        if let Some(last) = series.last() {
            let mut rolled_up = 0;
            for s in &series {
                match roll_up_series(&tx, *s, day) {
                    Ok(corrupt) => {
                        report.corrupt.extend(corrupt);
                        rolled_up += 1;
                    }
                    // `series_of_day` just met it: a sound series that a damaged number near it hides from the search.
                    Err(JobError::Read(ReadError::UnknownSeries(_))) => {
                        let (met, ..) = report.series_not_found.get_or_insert((0, *s, day));
                        *met = met.saturating_add(1);
                    }
                    Err(e) => return Err(e),
                }
            }
            set_mark(
                &tx,
                ROLLUP_CURSOR_KEY,
                Timestamp::from_micros(i64::from(last.0) + 1),
            )?;
            tx.commit()?;
            report.series_days += rolled_up;
            failpoint::hit(failpoint::ROLLUP_MID);
        } else {
            // The day is complete: move to the next day with raw data (empty days have nothing to roll
            // up), or to today.
            let following = Timestamp::from_micros(day.micros() + DAY_US);
            let target = next_raw_day(&tx, Some(following))?.map_or(today, |d| d.min(today));
            set_mark(&tx, ROLLUP_KEY, target.max(following))?;
            tx.execute("DELETE FROM job_state WHERE name = ?1", [ROLLUP_CURSOR_KEY])?;
            tx.commit()?;
            report.days_rolled_up.push(day);
        }
        deadline.worked();
    }
}

/// The retention cutoff (µs UTC, exclusive) of a tier kept `days` before the UTC day starting at `today`:
/// `i64::MIN`, before every row, for a tier kept forever (`None`), so that nothing is deleted.
fn cutoff(today: i64, days: Option<i64>) -> i64 {
    days.map_or(i64::MIN, |d| today.saturating_sub(d.saturating_mul(DAY_US)))
}

/// Deletes what the policy no longer keeps, one UTC day per transaction, until `deadline`: false when it passed
/// before the retention was done (each tier's mark says where the next call goes on).
fn retain(
    conn: &Connection,
    now: Timestamp,
    policy: &JobPolicy,
    keep: &Keep,
    report: &mut JobReport,
    deadline: &Deadline,
) -> Result<bool, JobError> {
    let today = day_start(now).micros();
    // Raw data: only days that have their rollups, their process aggregates and their label rollups.
    let rolled = mark(conn, ROLLUP_KEY)?.map_or(i64::MIN, Timestamp::micros);
    let aggregated = proc_jobs::aggregated_until(conn, day_start(now))?;
    let labelled = crate::label_rollup::labelled_until(conn, day_start(now))?;
    let raw_cutoff = cutoff(today, policy.raw_days)
        .min(rolled)
        .min(aggregated)
        .min(labelled);
    loop {
        let from = mark(conn, RETENTION_RAW_KEY)?;
        let Some(day) = next_raw_day(conn, from)? else {
            break;
        };
        if day.micros() >= raw_cutoff {
            break;
        }
        if deadline.stop() {
            return Ok(false);
        }
        let end = day.micros() + DAY_US;
        // Item 635 (BC-3931): a row whose key differs between its table record and an index entry fails its delete with
        // SQLITE_CORRUPT_INDEX, and the retention stopped at its day for good. The day's other rows are now deleted,
        // the row stays and is reported, and the mark passes the day.
        let ((rows, procs), left, done) = whole_or_by_row(deadline, |pass| {
            let tx = rusqlite::Transaction::new_unchecked(conn, TransactionBehavior::Immediate)?;
            let bind = |st: &mut rusqlite::Statement<'_>| {
                st.raw_bind_parameter(1, day.micros())?;
                st.raw_bind_parameter(2, end)
            };
            let mut rows = 0u64;
            for sql in [
                "DELETE FROM raw_chunk WHERE series IN (SELECT id FROM series) AND block_start >= ?1 AND block_start < ?2",
                "DELETE FROM raw_ticks WHERE block_start >= ?1 AND block_start < ?2",
            ] {
                rows = rows.saturating_add(pass.delete(&tx, sql, bind)?);
            }
            let mut procs = ProcJobReport::default();
            proc_jobs::delete_day(&tx, day.micros(), end, &keep.instances, pass, &mut procs)?;
            if !pass.stopped() {
                set_mark(&tx, RETENTION_RAW_KEY, Timestamp::from_micros(end))?;
            }
            failpoint::hit(failpoint::RETENTION_MID);
            tx.commit()?;
            Ok((rows, procs))
        })?;
        report.left.append(&left);
        report.procs.blocks_deleted += procs.blocks_deleted;
        report.procs.instances_deleted += procs.instances_deleted;
        report.raw_rows_deleted += rows;
        if !done {
            return Ok(false);
        }
        report.raw_days_deleted += 1;
        deadline.worked();
    }
    // L1 rollups: one transaction per day, only before the day the rollup works on (its mark, or the first raw
    // day before it has one): that day may be half rolled up (a failed or stopped run), and its later series
    // would write L1 rows behind the retention mark, kept for good.
    let rolling = match mark(conn, ROLLUP_KEY)? {
        Some(m) => m.micros(),
        None => next_raw_day(conn, None)?.map_or(i64::MAX, Timestamp::micros),
    };
    let l1_cutoff = cutoff(today, policy.l1_days).min(rolling);
    loop {
        let from = mark(conn, RETENTION_L1_KEY)?.map_or(i64::MIN, Timestamp::micros);
        let first = conn.query_row(
            concat!(
                "SELECT min(day) FROM rollup WHERE level = ?1 AND day >= ?2 AND ",
                crate::typed::is_time!("day")
            ),
            (Level::L1.seconds(), from),
            |r| crate::typed::integer_at(r, 0),
        )?;
        let Some(first) = first.filter(|d| *d < l1_cutoff) else {
            break;
        };
        // Item 643 (BC-3890): the whole UTC day of the oldest row, up to the cutoff, with the rows at a `day` that is
        // not a midnight (which no writer stores). Before, the row's own `day` was deleted and the mark set 24 h after
        // it: from a row at D + k µs the mark skipped the midnight row of the next day, kept for good.
        let day = day_start(Timestamp::from_micros(first)).micros();
        let end = day.saturating_add(DAY_US).min(l1_cutoff);
        if deadline.stop() {
            return Ok(false);
        }
        // Item 635 (BC-3931): as the raw days above.
        let (n, left, done) = whole_or_by_row(deadline, |pass| {
            let tx = rusqlite::Transaction::new_unchecked(conn, TransactionBehavior::Immediate)?;
            let n = pass.delete(
                &tx,
                "DELETE FROM rollup WHERE level = ?1 AND day >= ?2 AND day < ?3",
                |st| {
                    st.raw_bind_parameter(1, Level::L1.seconds())?;
                    st.raw_bind_parameter(2, day)?;
                    st.raw_bind_parameter(3, end)
                },
            )?;
            if !pass.stopped() {
                set_mark(&tx, RETENTION_L1_KEY, Timestamp::from_micros(end))?;
            }
            failpoint::hit(failpoint::RETENTION_MID);
            tx.commit()?;
            Ok(n)
        })?;
        report.left.append(&left);
        report.l1_rows_deleted += n;
        if !done {
            return Ok(false);
        }
        deadline.worked();
    }
    // The history tier (#87): only when it is bounded, and only days that are rolled up, aggregated and labelled
    // (a later rollup would write rows again that the tier already deleted).
    if let Some(days) = policy.history_days {
        let done = rolled.min(aggregated).min(labelled);
        let cutoffs = crate::retention::Cutoffs {
            label_l1: l1_cutoff.min(done),
            history: today.saturating_sub(days.saturating_mul(DAY_US)).min(done),
        };
        return crate::retention::retain_history(
            conn,
            &cutoffs,
            &keep.images,
            &mut report.left,
            &mut report.history,
            deadline,
        );
    }
    Ok(true)
}

#[cfg(test)]
#[path = "jobs_tests.rs"]
mod tests;
