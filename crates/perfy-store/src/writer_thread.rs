//! The writer thread (storage.md §6): the only owner of the write connection.
//!
//! It applies frames from a bounded queue (back-pressure on the samplers), answers flushes and status
//! requests, and runs the store's maintenance on the same connection: once at start and then every
//! [`ThreadConfig::maintenance_every`] (and on request), `Writer::seal_due(now)` seals the blocks of idle
//! groups, and when `jobs::is_due(now)` says so (once per UTC day from 00:05 UTC) `Writer::run_daily` rolls
//! up, compacts, applies retention and vacuums (storage.md §10), under the job policy in force: the one set at start
//! or by [`FrameSender::set_policy`] (#87), kept at least as long as the previous one until its grace ends
//! ([`crate::retention::policy_in_force`], RS-1). `now` comes from the injected clock; the
//! interval is measured on the monotonic clock. On shutdown, or when every sender is gone, the pending
//! samples are committed as a last stage row.
//!
//! Process sections ([`FrameSender::send_processes`]) are queued just before the frame of their tick; the
//! thread keeps the last one and hands it to `Writer::accept_with_processes` with the next frame of its group
//! (frames of other groups, sent by other threads, may come in between). A section not followed by its frame
//! is dropped and counted.
//!
//! Lifecycle events ([`FrameSender::event`]: Suspend, Resume, clock steps) are committed with the next stage
//! row or flush, so a Suspend followed by a flush is durable when the flush answers.

use crate::catalogue;
use crate::event::Event;
use crate::jobs::{self, DAILY_KEY, JobPolicy, JobReport};
use crate::labels::{EpisodeRow, SessionRow};
use crate::retention::{self, Grace};
use crate::writer::{CommitFailure, ProcStats, Writer, WriterError};
use perfy_model::frame::{GroupFrame, GroupId};
use perfy_model::identity::{SeriesDesc, SeriesId};
use perfy_model::inventory::Snapshot;
use perfy_model::process::ProcessSection;
use perfy_model::time::{Clock, Timestamp};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

/// Commands queued before a sender blocks.
pub const DEFAULT_CAPACITY: usize = 1024;
/// Time between two maintenance passes.
pub const DEFAULT_MAINTENANCE_EVERY: Duration = Duration::from_secs(60);
/// What a timed maintenance pass may spend in the daily job before the thread goes back to its queue (P-F19 of
/// the 0.2.4 audit: a job of seconds held every frame behind it). The job goes on at the next pass, which
/// follows at once.
pub const DEFAULT_DAILY_PASS_BUDGET: Duration = Duration::from_millis(200);

const STOPPED: &str = "the writer thread has stopped";
/// The error of a `try_` request that the full queue refused (a stalled writer): callers that keep the request for a
/// retry compare with it (S6-R2).
pub const QUEUE_FULL: &str = "the writer queue is full";

/// How the writer thread runs.
pub struct ThreadConfig {
    /// Bound of the command queue (back-pressure).
    pub capacity: usize,
    /// The UTC time of maintenance passes (`seal_due` and the daily job).
    pub clock: Arc<dyn Clock>,
    /// A maintenance pass at start and then at this interval; `None`: only on request
    /// ([`WriterHandle::maintain`]).
    pub maintenance_every: Option<Duration>,
    pub jobs: JobPolicy,
    /// A retention change still in its grace when the thread starts (RS-1; the collector keeps it across a
    /// restart): until it ends, retention keeps at least what its policy keeps.
    pub grace: Option<Grace>,
    /// What a timed maintenance pass may spend in the daily job ([`JobPolicy::pass_budget`]); `None`: the whole
    /// job in one pass. A pass on request ([`WriterHandle::maintain`]) always runs the whole job.
    pub daily_pass_budget: Option<Duration>,
}

impl ThreadConfig {
    /// The defaults: a queue of [`DEFAULT_CAPACITY`] commands, maintenance every
    /// [`DEFAULT_MAINTENANCE_EVERY`], the default job policy, [`DEFAULT_DAILY_PASS_BUDGET`] per timed pass.
    pub fn new(clock: Arc<dyn Clock>) -> ThreadConfig {
        ThreadConfig {
            capacity: DEFAULT_CAPACITY,
            clock,
            maintenance_every: Some(DEFAULT_MAINTENANCE_EVERY),
            jobs: JobPolicy::default(),
            grace: None,
            daily_pass_budget: Some(DEFAULT_DAILY_PASS_BUDGET),
        }
    }
}

/// Requests to the writer thread.
enum Command {
    Frame(GroupFrame),
    /// The process rows of the next frame's tick.
    Processes(Box<ProcessSection>),
    /// A lifecycle event, committed with the next stage row.
    Event(Event),
    /// Commit everything pending now; the answer comes after the commit.
    Flush(mpsc::Sender<Result<FlushReport, String>>),
    Status(mpsc::Sender<WriterStatus>),
    /// Run a maintenance pass now.
    Maintain(mpsc::Sender<Result<Maintenance, String>>),
    /// Commit everything pending, then stop.
    Shutdown(mpsc::Sender<Result<FlushReport, String>>),
    /// An inventory snapshot, stored at once if its facts changed (with its change events).
    Inventory(Box<Snapshot>),
    /// The facts of some families read again, stored at once onto the latest snapshot if they changed.
    InventoryFamilies(Box<crate::inventory::FamiliesReading>),
    /// A limiter episode or a workload session, committed with the next stage row.
    Episode(Box<EpisodeRow>),
    Session(Box<SessionRow>),
    /// Register a series described after start (device or configuration change).
    Register(
        Box<SeriesDesc>,
        GroupId,
        mpsc::Sender<Result<SeriesId, String>>,
    ),
    /// A new retention policy, effective from the first daily run scheduled at or after the timestamp (RS-1).
    SetPolicy(
        JobPolicy,
        Timestamp,
        mpsc::Sender<Result<Option<Grace>, String>>,
    ),
    /// The relabel of one sealed label block (RELABEL), committed at once in its own transaction.
    Relabel(
        Box<crate::relabel::Rewrite>,
        mpsc::Sender<Result<crate::relabel::Applied, RelabelRefusal>>,
    ),
    /// A batch of the System-log reader (G-01), stored at once in its own transaction; the answer comes after the
    /// commit.
    SystemEvents(
        Box<crate::system_event::Batch>,
        mpsc::Sender<Result<crate::system_event::Stored, String>>,
    ),
}

/// Why the writer did not apply a relabel rewrite (N3R-F05).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RelabelRefusal {
    /// The database is full: the block stays pending until space returns.
    DiskFull,
    /// The writer did not answer in time, or has stopped.
    Unanswered(String),
    /// The rewrite's transaction failed (a refused rewrite, a SQLite error): the cause may last.
    Failed(String),
}

impl std::fmt::Display for RelabelRefusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            RelabelRefusal::DiskFull => f.write_str("the database is full"),
            RelabelRefusal::Unanswered(e) | RelabelRefusal::Failed(e) => f.write_str(e),
        }
    }
}

/// The answer to a flush or shutdown.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FlushReport {
    /// Samples written by this flush.
    pub written: usize,
    /// Frames refused or dropped since the thread started.
    pub rejected_frames: u64,
}

/// What one maintenance pass did.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Maintenance {
    /// Blocks sealed by this pass (idle groups, and the seals of the daily job).
    pub blocks_sealed: u64,
    /// The daily job's report, if it was due.
    pub daily: Option<JobReport>,
    /// Pages released by the continuation of a vacuum that stopped at its budget (T4-F05); the daily job's
    /// own vacuum is in `daily`.
    pub vacuumed_pages: u64,
    /// What this pass's share of the blob rewrite did (R2-F02).
    pub rewrite: crate::migrate::Report,
}

/// The writer thread's counters and state.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct WriterStatus {
    /// Frames applied since the thread started.
    pub frames_accepted: u64,
    /// Frames refused since the thread started: a tick not after the group's last one, in a sealed block,
    /// dropped while the disk is full, or an error.
    pub frames_rejected: u64,
    /// Series in the catalogue.
    pub series: u64,
    /// Samples in memory, not yet in a stage row or a sealed block.
    pub pending_samples: usize,
    /// Blocks sealed since the writer was opened (on a new block's first tick, by maintenance, by the
    /// daily job and at resume).
    pub blocks_sealed: u64,
    /// The UTC day of the last complete daily job.
    pub daily_done: Option<Timestamp>,
    /// While commits fail with SQLITE_FULL: the latest tick when the episode began.
    pub disk_full_since: Option<Timestamp>,
    /// The last error of a frame, a flush or a maintenance pass.
    pub last_error: Option<String>,
    /// When the thread last committed a stage row (its clock's UTC, after the command that committed it).
    pub last_stage_commit: Option<Timestamp>,
    /// Process sections and rows received, and those dropped.
    pub processes: ProcStats,
    /// Where the one-time repair of the stored Ryzen Master records stands (item 301; `None`: done before the
    /// thread started, or no maintenance pass yet).
    pub repair: Option<crate::rmsdk_repair::Progress>,
    /// Item 635 (BC-3931): the stored rows that damage in the store keeps in place, as the log line of the last daily job
    /// that met some and the start (µs) of its UTC day (`Writer::rows_left`): the host logs each new one at Warn. No
    /// write failed, so it stays out of `last_error`, which the Health page reads as "Writes failed" (BC-2988).
    pub rows_left: Option<(i64, String)>,
    /// Security review quarantine-readers-1 (BC-3980): the table of the rows moved to quarantine does not read, as the
    /// log line of the last daily job that met it and the start (µs) of its UTC day: the host logs each new one at Warn.
    /// The job did its work without the table, so it stays out of `last_error`, as [`WriterStatus::rows_left`] does.
    pub quarantine_unread: Option<(i64, String)>,
    /// Security review stagewalk-4 (BC-3746): series that are not found by their number and got no rollups, as the log
    /// line of the last daily job that met some and the start (µs) of its UTC day: the host logs each new one at Warn.
    pub series_not_found: Option<(i64, String)>,
    /// Item 635: the log line on the damaged keys that the last check met, repaired or not (`Writer::key_repairs`); the
    /// host logs each new one at Warn.
    pub keys_repaired: Option<(i64, String)>,
    /// Item 632 (BC-3800): the log line on SQLite's planner statistics that the store holds, and the start (µs) of the UTC
    /// day whose first maintenance pass found them; the host logs each new one at Warn.
    pub statistics: Option<(i64, String)>,
}

struct State {
    writer: Writer,
    clock: Arc<dyn Clock>,
    jobs: JobPolicy,
    grace: Option<Grace>,
    /// What a timed pass may spend in the daily job.
    daily_pass_budget: Option<Duration>,
    accepted: u64,
    rejected: u64,
    last_error: Option<String>,
    /// [`WriterStatus::quarantine_unread`] and [`WriterStatus::series_not_found`].
    quarantine_unread: Option<(i64, String)>,
    series_not_found: Option<(i64, String)>,
    /// The process section waiting for its frame.
    section: Option<ProcessSection>,
    /// Stage commits seen, and the time the last new one was seen.
    stage_commits: u64,
    last_stage_commit: Option<Timestamp>,
    /// Transactions left open and rolled back by the writer, as last seen (BC-2980).
    left_open: u64,
    /// The episode of failing commits seen after the last command.
    failure: Option<CommitFailure>,
    /// The bound of the command queue: the most commands a drain before a timed pass handles.
    capacity: usize,
    /// The UTC day (its start, µs) of the last look for planner statistics, and their line ([`WriterStatus::statistics`]).
    statistics_day: Option<i64>,
    statistics: Option<(i64, String)>,
}

/// The log line of a daily job whose label rollups could not read the table of the rows moved to quarantine, for `why`
/// ([`WriterStatus::quarantine_unread`]).
fn quarantine_unread_line(why: &str) -> String {
    format!(
        "the table of the damaged rows set aside (`quarantine`) does not read ({why}): the daily totals of the labels were \
         written without it, leaving out the seconds around each row ever set aside that day; recording, the other daily \
         work and the pages of the window go on"
    )
}

/// The log line of a daily job that met series that the search by their number does not find
/// ([`crate::jobs::JobReport::series_not_found`]).
fn series_not_found_line((met, first, day): &(u64, SeriesId, Timestamp)) -> String {
    format!(
        "{met} stored series could not be found by number, because the store file is damaged (first: series {} on {}): \
         the 1 min and 1 h totals of these days are missing for them; recording, the totals of the other series and the \
         deletion of old data go on",
        first.0,
        perfy_model::log::utc_day(*day)
    )
}

/// The log line on the planner statistics `tables` in the store (item 632).
fn statistics_line(tables: &[&str]) -> String {
    format!(
        "the store file holds SQLite planner statistics ({}), written by a program that ran ANALYZE or PRAGMA optimize on \
         it; Perfy leaves them there and records and reads as usual, but some reads may take longer",
        tables.join(", ")
    )
}

impl State {
    fn new(writer: Writer, config: ThreadConfig) -> State {
        State {
            statistics_day: None,
            statistics: None,
            stage_commits: writer.stage_commits(),
            last_stage_commit: None,
            left_open: writer.transactions_rolled_back(),
            failure: None,
            writer,
            clock: config.clock,
            jobs: config.jobs,
            grace: config.grace,
            daily_pass_budget: config.daily_pass_budget,
            accepted: 0,
            rejected: 0,
            last_error: None,
            quarantine_unread: None,
            series_not_found: None,
            section: None,
            capacity: config.capacity,
        }
    }

    /// Handles the commands that wait in the queue before a timed pass (`next` takes one without waiting), at most
    /// the queue's capacity of them, which bounds what was queued when the drain began (std's channel has no
    /// length; `Supervisor::drain` of perfy-collect is bounded the same way). Draining until the queue is empty
    /// never ended while frames arrived at least as fast as the writer handles them (a slow disk), and the pass,
    /// with its seals, daily job and retention, never ran (BC-2981). True when one of them was the shutdown.
    fn drain_queued(&mut self, mut next: impl FnMut() -> Option<Command>) -> bool {
        for _ in 0..self.capacity.max(1) {
            match next() {
                Some(command) => {
                    if self.handle(command) {
                        return true;
                    }
                }
                None => break,
            }
        }
        false
    }

    /// Records the time of a stage commit made by the command just handled, and reports the start, a change of
    /// reason and the end of an episode of failing commits in `last_error` (S-F06 of the 0.2.4 audit). A full
    /// disk has its own field ([`WriterStatus::disk_full_since`]); its end is not repeated here.
    fn note_commits(&mut self) {
        let commits = self.writer.stage_commits();
        if commits != self.stage_commits {
            self.stage_commits = commits;
            self.last_stage_commit = Some(self.clock.now_utc());
        }
        let left_open = self.writer.transactions_rolled_back();
        if left_open != self.left_open {
            self.left_open = left_open;
            self.last_error = Some(format!(
                "a transaction left open on the write connection was rolled back before a commit ({left_open} \
                 since start)"
            ));
        }
        let failure = self.writer.commit_failure();
        match (&self.failure, &failure) {
            (was, Some(now))
                if !now.disk_full
                    && was
                        .as_ref()
                        .is_none_or(|w| w.since != now.since || w.reason != now.reason) =>
            {
                self.last_error = Some(format!(
                    "commits are failing since {}: {}; the samples are kept in memory (frames past their bound \
                     are dropped and counted) and the commits are retried with a back-off",
                    perfy_model::log::utc_millis(now.since),
                    now.reason
                ));
            }
            (Some(was), None) if !was.disk_full => {
                self.last_error = Some(format!(
                    "commits succeed again after failing since {}; {} frame(s) dropped",
                    perfy_model::log::utc_millis(was.since),
                    was.dropped_frames
                ));
            }
            _ => {}
        }
        self.failure = failure;
    }

    fn processes(&mut self, section: ProcessSection) {
        if self.section.replace(section).is_some() {
            self.writer.count_dropped_section();
        }
    }

    fn accept(&mut self, frame: &GroupFrame) {
        // A frame of another group (sent by another thread, for example the label frames of the online
        // classifier) leaves the section waiting for the frame of its own group.
        let section = match &self.section {
            Some(s) if s.group != frame.group => None,
            _ => self.section.take(),
        };
        match self.writer.accept_with_processes(frame, section.as_ref()) {
            Ok(true) => self.accepted += 1,
            Ok(false) => self.rejected += 1,
            Err(e) => {
                self.rejected += 1;
                self.last_error = Some(e.to_string());
            }
        }
    }

    fn flush(&mut self) -> Result<FlushReport, String> {
        let written = self.writer.stage().map_err(|e| e.to_string());
        if let Err(e) = &written {
            self.last_error = Some(format!("flush: {e}"));
        }
        Ok(FlushReport {
            written: written?,
            rejected_frames: self.rejected,
        })
    }

    /// Item 632 (BC-3800): looks for SQLite's planner statistics in the store once per UTC day, in its first pass (one
    /// search of the schema), and keeps their log line. Nothing else depends on them (DEC-261).
    fn look_for_statistics(&mut self, now: Timestamp) {
        let day = crate::rollup::day_start(now).micros();
        if self.statistics_day == Some(day) {
            return;
        }
        self.statistics_day = Some(day);
        if let Ok(tables) = crate::db::planner_statistics(self.writer.connection())
            && !tables.is_empty()
        {
            self.statistics = Some((day, statistics_line(&tables)));
        }
    }

    /// A maintenance pass; the daily job, when due, works at most `daily_budget` (`None`: until it is done).
    fn maintain(&mut self, daily_budget: Option<Duration>) -> Result<Maintenance, String> {
        let now = self.clock.now_utc();
        self.look_for_statistics(now);
        let before = self.writer.sealed_blocks();
        let (daily, vacuumed_pages) = self.maintain_at(now, daily_budget).map_err(|e| {
            let e = format!("maintenance: {e}");
            self.last_error = Some(e.clone());
            e
        })?;
        // The rewrite of older blobs as it stood at the start of the pass (its last rows may end it in this pass).
        let rewriting = self.writer.rewrite_pending();
        // R2-F02: best effort, after the seals and the daily job; an error ends the rewrite for this run and
        // is reported, the rest of the pass stands.
        let rewrite = self
            .writer
            .continue_rewrite(self.jobs.rewrite_budget)
            .unwrap_or_else(|e| {
                self.last_error = Some(format!("maintenance: {e}"));
                crate::migrate::Report::default()
            });
        // Item 301: the one-time repair of the stored Ryzen Master records, best effort as the rewrite, in a pass of
        // its own: not one that ran the daily job (the job spent the pass's budget, and one stopped at it runs again
        // at once) nor one that rewrote older blobs (BC-2990). So a pass spends at most one budget of 200 ms besides
        // its seals and a vacuum's continuation, as before the repair: the longest pass is still the daily job's
        // (200 ms and one unit) followed by the rewrite's (200 ms and one row). The writer leaves it alone while
        // commits fail (`Writer::continue_repair`). A pass that fails stops the repair until the next start and
        // reaches the host through the status (`WriterStatus::repair`, `Progress::Failed`), which logs it once at
        // Warn. It is not a failed write, so it stays out of `last_error`, which the Health page reads as "Writes
        // failed" until the next start (BC-2988).
        if daily.is_none() && !rewriting {
            let _ = self
                .writer
                .continue_repair(now, crate::rmsdk_repair::BUDGET);
        }
        Ok(Maintenance {
            blocks_sealed: self.writer.sealed_blocks() - before,
            daily,
            vacuumed_pages,
            rewrite,
        })
    }

    /// Seals due blocks, then runs the daily job if it is due, or else continues its vacuum (T4-F05).
    fn maintain_at(
        &mut self,
        now: Timestamp,
        daily_budget: Option<Duration>,
    ) -> Result<(Option<JobReport>, u64), WriterError> {
        self.writer.seal_due(now)?;
        if jobs::is_due(self.writer.connection(), now)? {
            let policy = JobPolicy {
                pass_budget: daily_budget,
                ..retention::policy_in_force(&self.jobs, self.grace.as_ref(), now)
            };
            let report = self.writer.run_daily(now, &policy)?;
            if !report.pending && self.grace.is_some_and(|g| !g.holds_at(now)) {
                // This run applied the new policy alone: the grace is over.
                self.grace = None;
            }
            if let Some(e) = &report.vacuum_error {
                // Best effort (T4-F04): reported, and the job is done for the day.
                self.last_error = Some(format!("maintenance: vacuum: {e}"));
            }
            let day = crate::rollup::day_start(now).micros();
            let lines = [
                report
                    .labels
                    .quarantine_unread
                    .as_deref()
                    .map(quarantine_unread_line),
                report.series_not_found.as_ref().map(series_not_found_line),
            ];
            let kept = [&mut self.quarantine_unread, &mut self.series_not_found];
            for (kept, line) in kept.into_iter().zip(lines) {
                if let Some(line) = line
                    && kept.as_ref().is_none_or(|(d, _)| *d != day)
                {
                    *kept = Some((day, line));
                }
            }
            return Ok((Some(report), 0));
        }
        Ok((None, self.writer.continue_vacuum(now, &self.jobs)?))
    }

    /// Applies a new retention policy (RS-1): what the current state keeps stays kept until the first daily run
    /// scheduled at or after `not_before`. Returns the grace now running, if any.
    fn set_policy(&mut self, policy: JobPolicy, not_before: Timestamp) -> Option<Grace> {
        let now = self.clock.now_utc();
        self.grace = retention::grace_after_change(
            &self.jobs,
            self.grace.as_ref(),
            &policy,
            not_before,
            now,
        );
        self.jobs = policy;
        self.grace
    }

    fn status(&mut self) -> WriterStatus {
        let conn = self.writer.connection();
        let series = catalogue::epoch(conn).map_err(|e| e.to_string());
        let daily_done = jobs::mark(conn, DAILY_KEY).map_err(|e| e.to_string());
        for e in [series.as_ref().err(), daily_done.as_ref().err()]
            .into_iter()
            .flatten()
        {
            self.last_error = Some(format!("status: {e}"));
        }
        WriterStatus {
            frames_accepted: self.accepted,
            frames_rejected: self.rejected,
            series: series.unwrap_or(0),
            pending_samples: self.writer.block().pending_samples(),
            blocks_sealed: self.writer.sealed_blocks(),
            daily_done: daily_done.ok().flatten(),
            disk_full_since: self.writer.disk_full().map(|f| f.since),
            last_error: self.last_error.clone(),
            quarantine_unread: self.quarantine_unread.clone(),
            series_not_found: self.series_not_found.clone(),
            last_stage_commit: self.last_stage_commit,
            processes: self.writer.proc_stats(),
            repair: self.writer.repair_progress(),
            rows_left: self.writer.rows_left().cloned(),
            keys_repaired: self.writer.key_repairs(),
            statistics: self.statistics.clone(),
        }
    }

    /// Applies one command; true when it was the shutdown.
    fn handle(&mut self, command: Command) -> bool {
        match command {
            Command::Frame(frame) => {
                self.accept(&frame);
                self.note_commits();
            }
            Command::Processes(section) => self.processes(*section),
            Command::Event(event) => self.writer.record(event),
            Command::Episode(e) => {
                if !self.writer.record_episode(*e) {
                    self.last_error = Some("an episode that cannot be stored was dropped".into());
                }
            }
            Command::Session(s) => {
                if !self.writer.record_session(*s) {
                    self.last_error = Some("a session that cannot be stored was dropped".into());
                }
            }
            Command::Inventory(snapshot) => {
                if let Err(e) = self.writer.record_inventory(&snapshot) {
                    self.last_error = Some(format!("inventory: {e}"));
                }
            }
            Command::InventoryFamilies(reading) => {
                if let Err(e) = self.writer.record_inventory_families(&reading) {
                    self.last_error = Some(format!("inventory: {e}"));
                }
            }
            Command::SystemEvents(batch, answer) => {
                let stored = self.writer.record_system_events(&batch).map_err(|e| {
                    let text = format!("system events: {e}");
                    self.last_error = Some(text.clone());
                    text
                });
                let _ = answer.send(stored);
            }
            Command::Flush(answer) => {
                let report = self.flush();
                self.note_commits();
                let _ = answer.send(report);
            }
            Command::Status(answer) => {
                let _ = answer.send(self.status());
            }
            Command::Maintain(answer) => {
                // On request: the whole daily job, so that the answer says what the pass did.
                let pass = self.maintain(None);
                self.note_commits();
                let _ = answer.send(pass);
            }
            Command::Shutdown(answer) => {
                let _ = answer.send(self.flush());
                return true;
            }
            Command::Register(desc, group, answer) => {
                let now = self.clock.now_utc();
                let _ = answer.send(
                    self.writer
                        .register_series(&desc, group, now)
                        .map_err(|e| e.to_string()),
                );
            }
            Command::SetPolicy(policy, not_before, answer) => {
                let _ = answer.send(Ok(self.set_policy(policy, not_before)));
            }
            Command::Relabel(rewrite, answer) => {
                let applied = self.writer.relabel_block(&rewrite).map_err(|e| match e {
                    WriterError::DiskFull => RelabelRefusal::DiskFull,
                    other => RelabelRefusal::Failed(other.to_string()),
                });
                if let Err(e) = &applied {
                    self.last_error = Some(format!("relabel: {e}"));
                }
                let _ = answer.send(applied);
            }
        }
        false
    }

    /// A timed maintenance pass; returns when the next one is due: after `every`, or at once when the daily job
    /// stopped at its budget (the commands that are waiting go first, see [`State::run`]).
    fn timed_pass(&mut self, every: Duration) -> Instant {
        let unfinished = self
            .maintain(self.daily_pass_budget)
            .is_ok_and(|pass| pass.daily.is_some_and(|daily| daily.pending));
        // The pass stages and seals: an episode of failing commits may start or end in it.
        self.note_commits();
        if unfinished {
            Instant::now()
        } else {
            Instant::now() + every
        }
    }

    fn run(mut self, receiver: mpsc::Receiver<Command>, every: Option<Duration>) {
        let mut next = every.map(|every| self.timed_pass(every));
        loop {
            let message = match next {
                Some(at) => receiver.recv_timeout(at.saturating_duration_since(Instant::now())),
                None => receiver.recv().map_err(|_| RecvTimeoutError::Disconnected),
            };
            match message {
                Ok(command) => {
                    if self.handle(command) {
                        return;
                    }
                }
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => {
                    // Every handle is gone: keep what is pending.
                    let _ = self.flush();
                    return;
                }
            }
            if let (Some(at), Some(every)) = (next, every)
                && Instant::now() >= at
            {
                // The commands that arrived meanwhile go first: a daily job that goes on pass after pass must
                // not hold the frames that wait behind it.
                if self.drain_queued(|| receiver.try_recv().ok()) {
                    return;
                }
                next = Some(self.timed_pass(every));
            }
        }
    }
}

/// Queues frames for the writer thread; cloneable for several samplers.
#[derive(Clone)]
pub struct FrameSender(mpsc::SyncSender<Command>);

impl FrameSender {
    /// Queues a frame; blocks while the queue is full. Fails once the writer thread has stopped.
    pub fn send(&self, frame: GroupFrame) -> Result<(), String> {
        self.0
            .send(Command::Frame(frame))
            .map_err(|_| STOPPED.to_owned())
    }

    /// Queues the process rows of the frame sent next (same group and tick); blocks while the queue is full.
    pub fn send_processes(&self, section: ProcessSection) -> Result<(), String> {
        self.0
            .send(Command::Processes(Box::new(section)))
            .map_err(|_| STOPPED.to_owned())
    }

    /// Queues a lifecycle event (Suspend, Resume, clock step), committed with the next stage row or flush.
    pub fn event(&self, event: Event) -> Result<(), String> {
        self.0
            .send(Command::Event(event))
            .map_err(|_| STOPPED.to_owned())
    }

    /// Queues an event without waiting: `Err` when the queue is full or the writer thread has stopped (a
    /// caller that must not block, such as a pipe session storing an annotation).
    pub fn try_event(&self, event: Event) -> Result<(), String> {
        self.0.try_send(Command::Event(event)).map_err(|e| match e {
            mpsc::TrySendError::Full(_) => QUEUE_FULL.to_owned(),
            mpsc::TrySendError::Disconnected(_) => STOPPED.to_owned(),
        })
    }

    /// Queues a limiter episode of the online classifier, committed with the next stage row or flush.
    pub fn episode(&self, episode: EpisodeRow) -> Result<(), String> {
        self.0
            .send(Command::Episode(Box::new(episode)))
            .map_err(|_| STOPPED.to_owned())
    }

    /// Queues a workload session of the online classifier, committed with the next stage row or flush.
    pub fn session(&self, session: SessionRow) -> Result<(), String> {
        self.0
            .send(Command::Session(Box::new(session)))
            .map_err(|_| STOPPED.to_owned())
    }

    /// Queues an inventory snapshot; the writer stores it at once if its facts changed, with its change
    /// events (sensors.md section 12).
    pub fn inventory(&self, snapshot: Snapshot) -> Result<(), String> {
        self.0
            .send(Command::Inventory(Box::new(snapshot)))
            .map_err(|_| STOPPED.to_owned())
    }

    /// Queues the facts of some families read again without waiting; the writer stores them onto the latest
    /// snapshot if they changed, with their change events (`inventory::record_families_with`, N3L-F05). `Err` when
    /// the queue is full or the writer thread has stopped (N3L-F04: the Advice evaluation that sends them must not
    /// wait for a stalled writer; the reading is then not stored).
    pub fn try_inventory_families(
        &self,
        reading: crate::inventory::FamiliesReading,
    ) -> Result<(), String> {
        self.0
            .try_send(Command::InventoryFamilies(Box::new(reading)))
            .map_err(|e| match e {
                mpsc::TrySendError::Full(_) => QUEUE_FULL.to_owned(),
                mpsc::TrySendError::Disconnected(_) => STOPPED.to_owned(),
            })
    }

    /// Stores a batch of the System-log reader (G-01) and waits at most `timeout` for the commit, without waiting for
    /// room in the queue: `Err` at once when it is full ([`QUEUE_FULL`]) or the writer thread has stopped, and when
    /// the commit failed or did not answer in time. The reader keeps its batch and position on `Err` and reads them
    /// again (the store keeps an event read twice once).
    pub fn try_system_events(
        &self,
        batch: crate::system_event::Batch,
        timeout: Duration,
    ) -> Result<crate::system_event::Stored, String> {
        self.try_ask(
            |answer| Command::SystemEvents(Box::new(batch), answer),
            timeout,
        )
    }

    /// Sends a request and waits for its answer at most `timeout` after it is queued.
    fn ask<T>(
        &self,
        command: impl FnOnce(mpsc::Sender<Result<T, String>>) -> Command,
        timeout: Duration,
    ) -> Result<T, String> {
        let (answer, wait) = mpsc::channel();
        self.0
            .send(command(answer))
            .map_err(|_| STOPPED.to_owned())?;
        wait.recv_timeout(timeout).map_err(|e| match e {
            RecvTimeoutError::Timeout => "the writer thread did not answer in time".to_owned(),
            RecvTimeoutError::Disconnected => STOPPED.to_owned(),
        })?
    }

    /// Sends a request without waiting for room in the queue (BC-2203), then waits at most `timeout` for its
    /// answer: `Err` at once when the queue is full or the writer thread has stopped. A request that times out stays
    /// queued and is applied when the writer reads it.
    fn try_ask<T>(
        &self,
        command: impl FnOnce(mpsc::Sender<Result<T, String>>) -> Command,
        timeout: Duration,
    ) -> Result<T, String> {
        let (answer, wait) = mpsc::channel();
        self.0.try_send(command(answer)).map_err(|e| match e {
            mpsc::TrySendError::Full(_) => QUEUE_FULL.to_owned(),
            mpsc::TrySendError::Disconnected(_) => STOPPED.to_owned(),
        })?;
        wait.recv_timeout(timeout).map_err(|e| match e {
            RecvTimeoutError::Timeout => "the writer thread did not answer in time".to_owned(),
            RecvTimeoutError::Disconnected => STOPPED.to_owned(),
        })?
    }

    /// Commits every frame sent before and waits at most `timeout` for the commit (before a suspend).
    pub fn flush(&self, timeout: Duration) -> Result<FlushReport, String> {
        self.ask(Command::Flush, timeout)
    }

    /// [`FrameSender::flush`] for a thread that must not wait for room in the queue (a pipe request, BC-2203):
    /// `Err` at once on a full queue; the wait for the commit is at most `timeout` (`Duration::ZERO`: queue the
    /// flush and do not wait).
    pub fn try_flush(&self, timeout: Duration) -> Result<FlushReport, String> {
        self.try_ask(Command::Flush, timeout)
    }

    /// Applies the relabel of one sealed label block (RELABEL, `Writer::relabel_block`) and waits at most `timeout`
    /// for its commit; a refusal says whether it may last (N3R-F05).
    pub fn relabel(
        &self,
        rewrite: crate::relabel::Rewrite,
        timeout: Duration,
    ) -> Result<crate::relabel::Applied, RelabelRefusal> {
        let (answer, wait) = mpsc::channel();
        self.0
            .send(Command::Relabel(Box::new(rewrite), answer))
            .map_err(|_| RelabelRefusal::Unanswered(STOPPED.to_owned()))?;
        wait.recv_timeout(timeout).map_err(|e| {
            RelabelRefusal::Unanswered(match e {
                RecvTimeoutError::Timeout => "the writer thread did not answer in time".to_owned(),
                RecvTimeoutError::Disconnected => STOPPED.to_owned(),
            })
        })?
    }

    /// Replaces the retention policy (#87, RS-1) and waits at most `timeout` for the thread to take it. The new
    /// policy applies from the first daily run scheduled at or after `not_before`; until then each tier keeps at
    /// least what the current state keeps, so a change back before `not_before` (an Undo) deletes nothing that the
    /// current policy keeps. Returns the grace now running (`None`: the new policy deletes nothing more and applies
    /// at once), for the caller to keep across a restart ([`ThreadConfig::grace`]).
    pub fn set_policy(
        &self,
        policy: JobPolicy,
        not_before: Timestamp,
        timeout: Duration,
    ) -> Result<Option<Grace>, String> {
        self.ask(
            |answer| Command::SetPolicy(policy, not_before, answer),
            timeout,
        )
    }

    /// [`FrameSender::set_policy`] for a thread that must not wait for room in the queue (a pipe request,
    /// BC-2203): `Err` at once on a full queue (the caller keeps the policy elsewhere, the settings file, and the
    /// writer starts with it); the wait for the answer is at most `timeout`, and a request that times out stays queued.
    pub fn try_set_policy(
        &self,
        policy: JobPolicy,
        not_before: Timestamp,
        timeout: Duration,
    ) -> Result<Option<Grace>, String> {
        self.try_ask(
            |answer| Command::SetPolicy(policy, not_before, answer),
            timeout,
        )
    }

    /// The writer thread's counters (a full disk among them), waiting at most `timeout` after the request is
    /// queued.
    pub fn status(&self, timeout: Duration) -> Result<WriterStatus, String> {
        let (answer, wait) = mpsc::channel();
        self.0
            .send(Command::Status(answer))
            .map_err(|_| STOPPED.to_owned())?;
        wait.recv_timeout(timeout).map_err(|e| match e {
            RecvTimeoutError::Timeout => "the writer thread did not answer in time".to_owned(),
            RecvTimeoutError::Disconnected => STOPPED.to_owned(),
        })
    }

    /// [`FrameSender::status`] for a thread that must not wait for room in the queue (BC-2203): `Err` at once on a
    /// full queue ([`QUEUE_FULL`]); the wait for the answer is at most `timeout`.
    pub fn try_status(&self, timeout: Duration) -> Result<WriterStatus, String> {
        let (answer, wait) = mpsc::channel();
        self.0
            .try_send(Command::Status(answer))
            .map_err(|e| match e {
                mpsc::TrySendError::Full(_) => QUEUE_FULL.to_owned(),
                mpsc::TrySendError::Disconnected(_) => STOPPED.to_owned(),
            })?;
        wait.recv_timeout(timeout).map_err(|e| match e {
            RecvTimeoutError::Timeout => "the writer thread did not answer in time".to_owned(),
            RecvTimeoutError::Disconnected => STOPPED.to_owned(),
        })
    }

    /// Registers a series described after start in `group` and returns its id (the same id for a known
    /// key); waits at most `timeout`.
    pub fn register_series(
        &self,
        desc: &SeriesDesc,
        group: GroupId,
        timeout: Duration,
    ) -> Result<SeriesId, String> {
        self.ask(
            |answer| Command::Register(Box::new(desc.clone()), group, answer),
            timeout,
        )
    }

    /// [`FrameSender::register_series`] for a thread that must not wait for room in the queue (BC-2203): `Err` at
    /// once on a full queue ([`QUEUE_FULL`]); the wait for the answer is at most `timeout`, and a registration that
    /// times out stays queued and is applied when the writer reads it.
    pub fn try_register_series(
        &self,
        desc: &SeriesDesc,
        group: GroupId,
        timeout: Duration,
    ) -> Result<SeriesId, String> {
        self.try_ask(
            |answer| Command::Register(Box::new(desc.clone()), group, answer),
            timeout,
        )
    }
}

/// The controlling side of a running writer thread.
pub struct WriterHandle {
    sender: mpsc::SyncSender<Command>,
    /// Ends a repair of damaged keys at a shutdown ([`Writer::stopping`]).
    stopping: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

/// Starts the writer thread. With [`ThreadConfig::maintenance_every`] set, a maintenance pass runs before
/// the first command is read.
pub fn spawn(writer: Writer, config: ThreadConfig) -> std::io::Result<WriterHandle> {
    let (sender, receiver) = mpsc::sync_channel::<Command>(config.capacity);
    let every = config.maintenance_every;
    let stopping = writer.stopping();
    let state = State::new(writer, config);
    let thread = std::thread::Builder::new()
        .name("perfy-writer".to_owned())
        .spawn(move || state.run(receiver, every))?;
    Ok(WriterHandle {
        sender,
        stopping,
        thread: Some(thread),
    })
}

/// A sender whose queue no writer thread reads, with room for `capacity` commands: a stalled writer as its senders
/// see it (tests of callers that must not wait for the writer, N3L-F04). The queue stays open while the returned
/// [`Unread`] lives.
pub fn unread(capacity: usize) -> (FrameSender, Unread) {
    let (sender, receiver) = mpsc::sync_channel::<Command>(capacity);
    (FrameSender(sender), Unread(receiver))
}

/// The queue of [`unread`].
pub struct Unread(mpsc::Receiver<Command>);

impl Unread {
    /// Takes every queued command and returns how many there were.
    pub fn drain(&self) -> usize {
        self.0.try_iter().count()
    }

    /// Takes the next command once it is queued, within `timeout`, and keeps it unanswered while the returned value
    /// lives: a writer that has read a command and not answered it yet (busy in a daily job). `None` when no command
    /// came. Tests wait on it instead of sleeping (R477-F9).
    pub fn take_unanswered(&self, timeout: Duration) -> Option<Unanswered> {
        self.0
            .recv_timeout(timeout)
            .ok()
            .map(|command| Unanswered { _command: command })
    }
}

/// A command taken from an [`Unread`] queue and never answered: its caller waits for an answer until its own time
/// limit, or until this is dropped.
pub struct Unanswered {
    _command: Command,
}

impl WriterHandle {
    fn request<T>(
        &self,
        command: impl FnOnce(mpsc::Sender<T>) -> Command,
    ) -> Result<mpsc::Receiver<T>, String> {
        let (answer, wait) = mpsc::channel();
        self.sender
            .send(command(answer))
            .map_err(|_| STOPPED.to_owned())?;
        Ok(wait)
    }

    /// Queues a frame; blocks while the queue is full.
    pub fn send(&self, frame: GroupFrame) -> Result<(), String> {
        self.sender
            .send(Command::Frame(frame))
            .map_err(|_| STOPPED.to_owned())
    }

    /// Queues the process rows of the frame sent next (same group and tick).
    pub fn send_processes(&self, section: ProcessSection) -> Result<(), String> {
        self.sender
            .send(Command::Processes(Box::new(section)))
            .map_err(|_| STOPPED.to_owned())
    }

    /// A sender of frames for another thread.
    pub fn sender(&self) -> FrameSender {
        FrameSender(self.sender.clone())
    }

    /// Commits everything sent so far and waits for the commit.
    pub fn flush(&self) -> Result<FlushReport, String> {
        self.request(Command::Flush)?
            .recv()
            .map_err(|_| STOPPED.to_owned())?
    }

    /// The thread's counters once it has applied every command sent before; an error if it does not
    /// answer within `timeout` (busy with a long daily job, or the queue is full).
    pub fn status(&self, timeout: Duration) -> Result<WriterStatus, String> {
        let deadline = Instant::now() + timeout;
        let (answer, wait) = mpsc::channel();
        let mut command = Command::Status(answer);
        loop {
            match self.sender.try_send(command) {
                Ok(()) => break,
                Err(mpsc::TrySendError::Disconnected(_)) => return Err(STOPPED.to_owned()),
                Err(mpsc::TrySendError::Full(back)) => {
                    if Instant::now() >= deadline {
                        return Err("the writer thread is busy".to_owned());
                    }
                    command = back;
                    std::thread::sleep(Duration::from_millis(5));
                }
            }
        }
        wait.recv_timeout(deadline.saturating_duration_since(Instant::now()))
            .map_err(|e| match e {
                RecvTimeoutError::Timeout => "the writer thread is busy".to_owned(),
                RecvTimeoutError::Disconnected => STOPPED.to_owned(),
            })
    }

    /// Runs a maintenance pass now and waits for it.
    pub fn maintain(&self) -> Result<Maintenance, String> {
        self.request(Command::Maintain)?
            .recv()
            .map_err(|_| STOPPED.to_owned())?
    }

    /// Whether the writer thread has ended (it ends only at `shutdown()`, or after a panic): nothing sent is
    /// stored any more.
    pub fn is_stopped(&self) -> bool {
        self.thread.as_ref().is_none_or(JoinHandle::is_finished)
    }

    /// Commits everything pending and stops the thread.
    pub fn shutdown(mut self) -> Result<FlushReport, String> {
        self.stopping.store(true, Ordering::SeqCst);
        let report = self
            .request(Command::Shutdown)?
            .recv()
            .map_err(|_| STOPPED.to_owned())?;
        if let Some(thread) = self.thread.take() {
            thread
                .join()
                .map_err(|_| "the writer thread panicked".to_owned())?;
        }
        report
    }
}

#[cfg(test)]
#[path = "writer_thread_tests.rs"]
mod tests;
