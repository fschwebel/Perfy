//! The writer: the single owner of the write connection. It registers series in the catalogue, applies
//! frames to the open block and commits a stage row (one stage blob) when the pending samples span the stage
//! interval (5 s of tick time by default) or exceed a sample count, or when asked to flush. With
//! `synchronous=FULL`, a committed stage row survives a process crash; the loss bound is therefore the stage
//! interval. Stage rows are replayed in id order after a crash.
//!
//! Sealing (storage.md §6): when a group's tick enters a new UTC block, every earlier block of that group
//! is sealed out of the open block in one transaction: the ticks and chunk rows, the group's sealed-until
//! mark in `job_state`, and the deletion of the stage rows whose groups are all sealed past their last
//! tick. A stage row that still holds unsealed ticks of another group stays; replay skips the ticks of
//! each group before its sealed-until mark, so sealed samples are never restored twice. Ticks before a
//! group's mark are refused from then on.
//!
//! Monotonic timestamps (storage.md §6, sensors.md §15): ticks are strictly increasing per group. After a
//! backward clock step, every tick that is not after the group's last stored tick (or that lies before its
//! sealed-until mark) is dropped until UTC passes it again, and one `TimeStep` event is written per group
//! and step. A forward step leaves a gap. Events are committed with the next stage row.
//!
//! Failing commits (storage.md §6): when a commit fails, nothing is lost: the samples stay in the open block
//! (pending), sampling continues in memory, and the commits (completed seals, then the stage row) are retried
//! later in tick time: once per stage interval while the disk is full (SQLITE_FULL), and after any other error
//! with a back-off that doubles from one stage interval to [`COMMIT_RETRY_MAX_US`] (S-F06 of the 0.2.4 audit:
//! such an error was retried at every frame, with no bound on the pending samples). While commits fail, frames
//! beyond a memory bound are dropped (a gap) and counted ([`Writer::commit_failure`]); the bound counts what the
//! writer took in since the episode began, staged or not. The first stage commit that succeeds while no seal is
//! owed ends the episode (BC-790); an episode with a full disk records a `DiskFull` event (from, until, dropped
//! frames). A flush answers with an error while commits fail, so nothing unwritten is acknowledged.
//!
//! Quarantine: at startup, a stage row that fails to decode or contradicts the catalogue is moved to the
//! `quarantine` table with a `Quarantine` event, and replay continues with the other rows.
//!
//! Process data (M1b.20): [`Writer::accept_with_processes`] takes the process section of a frame's tick with
//! the frame. Its rows are quantized ([`crate::procs`]), their instances interned ([`ProcCatalogue`]) and the
//! tick's rows attached to the open block, so they are staged, replayed and sealed with their tick: stage
//! rows carry them (stage format version 1) and a seal writes one `proc_block` row per group and block. The
//! instance and image rows they need are written in the same transaction as the rows, and `last_ts` follows
//! the committed rows. A section is dropped when its frame is, when it does not match the frame's group and
//! tick, and while the disk is full once the pending rows reach half the stage-blob limit.
//!
//! Idle thinning (M1b.22, storage.md §5): a section whose keep hint (`ProcessSection::activity`) says IDLE is
//! stored only on the 10 s UTC grid ([`procs::IDLE_GRID_US`]); ACTIVE and Unknown sections are stored every
//! tick. The hint comes from the analytics idle gate, which the collector's online classifier runs on each
//! second before the section reaches the writer (M6b); a host without it sends Unknown and every second is
//! kept.

use crate::catalogue::{self, CatalogueError, SeriesSpan};
use crate::chunk::ChunkSample;
use crate::damaged_key::{LeftRows, Why};
use crate::db::DbError;
use crate::event::{self, Event};
use crate::failpoint;
use crate::jobs::{self, JobError, JobPolicy, JobReport};
use crate::key_repair::{KeyCheck, KeyRepairs};
use crate::labels::{self, EpisodeRow, SessionRow};
use crate::open_block::{BlockError, OpenBlock, SeriesInfo, last_ticks};
use crate::proc_catalogue::ProcCatalogue;
use crate::procs::{self, ProcBlockError, ProcTick, ProcTicks};
use crate::quarantine::{self, CorruptRow, Moved, Origin};
use crate::seal::{self, SealError, block_span_us, block_start, encode_block_from, insert_block};
use crate::stage::{self, StageError, encode_stage};
use crate::stage_rows::{self, StageData};
use perfy_model::frame::{GroupFrame, GroupId, SampleFlags};
use perfy_model::identity::{SeriesDesc, SeriesId};
use perfy_model::process::ProcessSection;
use perfy_model::time::Timestamp;
use perfy_model::units::Resolution;
use rusqlite::{Connection, TransactionBehavior};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fmt;

/// The most stage rows one start moves to quarantine; the others stay in the table until the next start. Each is
/// held as its number and its reason, a short text: under 1 MiB in all.
pub(crate) const REFUSED_MAX: usize = 4_096;

/// Past this number the last stage row is given another one ([`Writer::replay_stage`]). At one row every 5 s the
/// writer's own numbers do not reach it.
const STAGE_NUMBER_MAX: i64 = i64::MAX >> 1;

/// A stage row that does not replay, with the numbers stored before and after its own.
struct Refused {
    row: CorruptRow,
    before: Option<i64>,
    after: Option<i64>,
}

/// The stage rows a start could neither replay nor move to quarantine: how many, and the first one's number and
/// reason.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct StageLeft {
    rows: u64,
    first: Option<(i64, String)>,
}

impl StageLeft {
    fn add(&mut self, id: i64, reason: &str) {
        self.rows = self.rows.saturating_add(1);
        self.first.get_or_insert_with(|| (id, reason.to_owned()));
    }
}

impl fmt::Display for StageLeft {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{} row(s) of the samples not yet sealed do not read, because the store file is damaged: their samples \
             (about 5 s each) are missing from the history; every other row was restored",
            self.rows
        )?;
        match &self.first {
            Some((id, reason)) => write!(f, " (first: stage row {id}: {reason})"),
            None => Ok(()),
        }
    }
}

/// Adds stage row `id`, which holds each group of `last` up to its tick, to `rows`. A damaged file can hold two rows
/// of one number: the entry then covers both, so that a seal deletes neither before every group of both is sealed.
fn note_stage_row(
    rows: &mut BTreeMap<i64, Vec<(GroupId, Timestamp)>>,
    id: i64,
    last: Vec<(GroupId, Timestamp)>,
) {
    let entry = rows.entry(id).or_default();
    if entry.is_empty() {
        *entry = last;
        return;
    }
    for (group, tick) in last {
        match entry.iter_mut().find(|(g, _)| *g == group) {
            Some((_, t)) => *t = tick.max(*t),
            None => entry.push((group, tick)),
        }
    }
}

/// An analytics row waiting for the next stage commit.
#[derive(Debug, Clone, PartialEq)]
enum LabelRow {
    Episode(EpisodeRow),
    Session(SessionRow),
}

/// When the writer commits a stage row on its own.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StagePolicy {
    /// Commit once the pending ticks span this many microseconds.
    pub interval_us: i64,
    /// Commit once this many samples are pending (about 64 KiB of stage blob at worst).
    pub max_pending_samples: usize,
    /// While commits fail (a full disk or any other error), frames are dropped once this many samples are
    /// pending (memory bound).
    pub max_pending_while_full: usize,
}

/// The longest wait, in tick time, between two attempts of commits that fail with another error than
/// SQLITE_FULL: the wait starts at the stage interval and doubles at each failure in a row up to this (BC-91).
pub const COMMIT_RETRY_MAX_US: i64 = 60_000_000;

impl Default for StagePolicy {
    fn default() -> Self {
        StagePolicy {
            interval_us: 5_000_000,
            max_pending_samples: 32_768,
            max_pending_while_full: stage::MAX_SAMPLES / 2,
        }
    }
}

#[derive(Debug)]
pub enum WriterError {
    Db(DbError),
    Catalogue(CatalogueError),
    Block(BlockError),
    Stage(StageError),
    Seal(SealError),
    /// A frame or a stage row names a sample group that is not registered.
    UnknownGroup(GroupId),
    /// A commit failed with SQLITE_FULL; the samples are kept in memory.
    DiskFull,
    /// The daily job failed (its committed progress is kept; the next run resumes).
    Job(JobError),
    /// A continued vacuum pass failed (best effort: nothing else stops).
    Vacuum(String),
    /// A pass of the blob rewrite failed (R2-F02; best effort: the rewrite stops until the next start).
    Rewrite(String),
    /// The relabel of a block failed (RELABEL; nothing of the block was written).
    Relabel(String),
    /// A pass of the Ryzen Master records' repair failed (item 301; the repair stops until the next start, and its
    /// day under way was not written).
    Repair(String),
    /// Process rows that cannot be encoded.
    Procs(ProcBlockError),
}

impl fmt::Display for WriterError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            WriterError::Db(e) => write!(f, "{e}"),
            WriterError::Catalogue(e) => write!(f, "{e}"),
            WriterError::Block(e) => write!(f, "{e}"),
            WriterError::Stage(e) => write!(f, "{e}"),
            WriterError::Seal(e) => write!(f, "{e}"),
            WriterError::UnknownGroup(g) => write!(f, "sample group {} is not registered", g.0),
            WriterError::DiskFull => {
                f.write_str("the database is full; samples are kept in memory until space returns")
            }
            WriterError::Job(e) => write!(f, "daily job: {e}"),
            WriterError::Vacuum(e) => write!(f, "vacuum: {e}"),
            WriterError::Rewrite(e) => write!(f, "blob rewrite: {e}"),
            WriterError::Relabel(e) => write!(f, "relabel: {e}"),
            WriterError::Repair(e) => write!(f, "rmsdk repair: {e}"),
            WriterError::Procs(e) => write!(f, "{e}"),
        }
    }
}

impl std::error::Error for WriterError {}

/// What [`Writer::quarantine_rows`] did: the rows moved, those that stay in place, and the first error met.
#[derive(Debug, Default)]
struct Quarantined {
    moved: usize,
    left: LeftRows,
    error: Option<rusqlite::Error>,
}

impl From<rusqlite::Error> for WriterError {
    fn from(e: rusqlite::Error) -> Self {
        WriterError::Db(DbError::Sqlite(e))
    }
}

impl From<CatalogueError> for WriterError {
    fn from(e: CatalogueError) -> Self {
        WriterError::Catalogue(e)
    }
}

impl From<BlockError> for WriterError {
    fn from(e: BlockError) -> Self {
        WriterError::Block(e)
    }
}

impl From<StageError> for WriterError {
    fn from(e: StageError) -> Self {
        WriterError::Stage(e)
    }
}

impl From<SealError> for WriterError {
    fn from(e: SealError) -> Self {
        WriterError::Seal(e)
    }
}

impl From<ProcBlockError> for WriterError {
    fn from(e: ProcBlockError) -> Self {
        WriterError::Procs(e)
    }
}

/// Counters of the process sections the writer received.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ProcStats {
    /// Sections whose rows are in the open block (or committed).
    pub sections: u64,
    /// Rows of those sections.
    pub rows: u64,
    /// Sections dropped: their frame was refused, they did not match the frame's group and tick, or the
    /// disk was full and the pending rows reached their bound.
    pub dropped_sections: u64,
    /// Rows left out because their PID does not fit the store's range (folded into "other").
    pub unstored_rows: u64,
    /// IDLE sections not stored because their tick is off the 10 s grid.
    pub thinned_sections: u64,
}

impl WriterError {
    /// SQLITE_FULL becomes [`WriterError::DiskFull`]; other errors are kept.
    fn classify(self) -> WriterError {
        match self {
            WriterError::Db(DbError::Sqlite(rusqlite::Error::SqliteFailure(e, _)))
                if e.code == rusqlite::ErrorCode::DiskFull =>
            {
                WriterError::DiskFull
            }
            other => other,
        }
    }
}

/// A disk-full episode: an episode of failing commits whose last failure was SQLITE_FULL.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DiskFullState {
    /// The latest tick when the first commit failed.
    pub since: Timestamp,
    /// Frames dropped because the memory bound was reached.
    pub dropped_frames: u64,
    /// The next commit attempt waits for a tick at or after this.
    retry_at: Timestamp,
}

/// An episode of failing commits, as [`Writer::commit_failure`] reports it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommitFailure {
    /// The latest tick when the first commit of the episode failed.
    pub since: Timestamp,
    /// Frames dropped because the memory bound was reached.
    pub dropped_frames: u64,
    /// The last failure was SQLITE_FULL.
    pub disk_full: bool,
    /// Failures in a row of commits that failed with another error than SQLITE_FULL (they set the back-off).
    pub failures: u32,
    /// The last failure.
    pub reason: String,
}

/// An episode of failing commits: from the first commit that failed to the first stage commit that succeeds while
/// no seal is owed.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Failing {
    since: Timestamp,
    dropped_frames: u64,
    /// The next commit attempt waits for a tick at or after this.
    retry_at: Timestamp,
    /// The last failure was SQLITE_FULL.
    full: bool,
    /// A failure of the episode was SQLITE_FULL: its end records a `DiskFull` event.
    was_full: bool,
    reason: String,
}

/// The wait before the next attempt after `failures` failures in a row (at least 1) with another error than
/// SQLITE_FULL: one stage interval, doubled at each failure, at most [`COMMIT_RETRY_MAX_US`] (or the interval
/// when it is longer).
fn retry_wait(interval_us: i64, failures: u32) -> i64 {
    let interval = interval_us.max(1);
    let doublings = failures.saturating_sub(1).min(32);
    interval
        .saturating_mul(1i64 << doublings)
        .min(COMMIT_RETRY_MAX_US.max(interval))
}

/// What the writer knows about a sample group.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct GroupMeta {
    span_us: i64,
    /// Every tick before this is sealed.
    sealed_until: Option<Timestamp>,
    /// The latest tick of the group that passed the time check since the writer opened; `None` after a restart
    /// until the first one. A refused tick after it is a late frame, not a backward clock step (item 447).
    last_tick: Option<Timestamp>,
}

pub struct Writer {
    conn: Connection,
    block: OpenBlock,
    policy: StagePolicy,
    groups: BTreeMap<GroupId, GroupMeta>,
    /// Committed stage rows: row id, then the last tick of each group the row holds.
    stage_rows: BTreeMap<i64, Vec<(GroupId, Timestamp)>>,
    /// What the start left in `stage` ([`Writer::stage_rows_left`]).
    stage_left: StageLeft,
    /// Frames refused because their tick was not after the group's last stored tick.
    refused: u64,
    /// Groups refusing ticks since a backward clock step (one event per group and step).
    stepping: BTreeSet<GroupId>,
    /// Events committed with the next stage row.
    pending_events: Vec<Event>,
    /// Episodes and sessions of the online classifier, committed with the next stage row.
    pending_labels: Vec<LabelRow>,
    /// The episode of failing commits, if commits are failing.
    failing: Option<Failing>,
    /// Commits failed in a row with another error than SQLITE_FULL (the back-off); reset by a stage commit that
    /// succeeds while no seal is owed.
    failures: u32,
    /// The latest tick of a frame that was not refused (the retry waits count from it).
    latest_tick: Option<Timestamp>,
    /// The last daily job's vacuum stopped at its page budget or was skipped on a full disk: maintenance
    /// passes continue it ([`Writer::continue_vacuum`]).
    vacuum_pending: bool,
    /// Where the rewrite of older blobs stands (R2-F02), while the store may hold blobs older than this build
    /// writes: maintenance passes continue it ([`Writer::continue_rewrite`]).
    rewrite: Option<crate::migrate::Cursor>,
    /// The one-time repair of the stored Ryzen Master records (item 301), while its done mark is missing:
    /// maintenance passes continue it ([`Writer::continue_repair`]).
    repair: Option<crate::rmsdk_repair::Repair>,
    /// Blocks sealed since the writer was opened.
    sealed: u64,
    /// Stage rows committed since the writer was opened.
    stage_commits: u64,
    /// Transactions found open on the connection before a stage or seal commit, and rolled back (BC-2980).
    left_open: u64,
    /// The committed span of each series (`series.first_ts` and `last_ts`).
    spans: HashMap<SeriesId, SeriesSpan>,
    /// Process instances and images.
    procs: ProcCatalogue,
    proc_stats: ProcStats,
    /// The keys of the stored inventory snapshots, read once (R18-F01).
    inventory_keys: crate::inventory::KeysSeen,
    /// The pace of flapping inventory facts (decision 491).
    inventory_pace: crate::inventory::Pace,
    /// Advanced by each registration that added a series or failed (item 258, [`catalogue::Revision`]).
    catalogue: catalogue::Revision,
    /// The rows that damage in the store kept in place since the last line about them, and those of that line (item 635,
    /// [`crate::damaged_key`]).
    left: LeftRows,
    left_told: LeftRows,
    /// The last such line and its UTC day ([`Writer::rows_left`]).
    left_line: Option<(i64, String)>,
    /// Where the day's check of the block tables' keys stands, and what it did (item 635, [`crate::key_repair`]).
    keys: KeyCheck,
    key_repairs: (Option<i64>, KeyRepairs),
}

impl Writer {
    /// Takes ownership of the write connection (opened with [`crate::db::open`]).
    pub fn new(conn: Connection, policy: StagePolicy) -> Writer {
        Writer {
            conn,
            block: OpenBlock::new(),
            policy,
            groups: BTreeMap::new(),
            stage_rows: BTreeMap::new(),
            stage_left: StageLeft::default(),
            refused: 0,
            stepping: BTreeSet::new(),
            pending_events: Vec::new(),
            pending_labels: Vec::new(),
            failing: None,
            failures: 0,
            latest_tick: None,
            vacuum_pending: false,
            rewrite: None,
            repair: None,
            sealed: 0,
            stage_commits: 0,
            left_open: 0,
            spans: HashMap::new(),
            procs: ProcCatalogue::new(),
            proc_stats: ProcStats::default(),
            inventory_keys: crate::inventory::KeysSeen::new(),
            inventory_pace: crate::inventory::Pace::new(),
            catalogue: catalogue::Revision::default(),
            left: LeftRows::default(),
            left_told: LeftRows::default(),
            left_line: None,
            keys: KeyCheck::default(),
            key_repairs: (None, KeyRepairs::default()),
        }
    }

    pub fn register_group(
        &mut self,
        id: GroupId,
        name: &str,
        period_us: i64,
    ) -> Result<(), WriterError> {
        catalogue::register_group(&self.conn, id, name, period_us)?;
        self.load_group(id, period_us)
    }

    fn load_group(&mut self, id: GroupId, period_us: i64) -> Result<(), WriterError> {
        let sealed_until = seal::sealed_until(&self.conn, id)?;
        self.groups.insert(
            id,
            GroupMeta {
                span_us: block_span_us(period_us),
                sealed_until,
                last_tick: None,
            },
        );
        Ok(())
    }

    pub fn register_series(
        &mut self,
        desc: &SeriesDesc,
        group: GroupId,
        now: Timestamp,
    ) -> Result<SeriesId, WriterError> {
        let registered = catalogue::register(&self.conn, desc, group, now);
        // Item 258: after the commit, or after a failure (which may follow a commit), never for a series the
        // catalogue already held.
        if !matches!(registered, Ok((_, false))) {
            self.catalogue.advance();
        }
        let (id, _) = registered?;
        if !self.spans.contains_key(&id) {
            let span = catalogue::series_span(&self.conn, id)?;
            self.spans.insert(id, span);
        }
        self.block.register(
            id,
            SeriesInfo {
                group,
                resolution: desc.resolution,
            },
        );
        Ok(id)
    }

    /// Applies one frame; seals the group's earlier blocks when the frame starts a new block, and commits
    /// a stage row if the policy says so. Returns `Ok(false)` if the frame was dropped: its tick was not
    /// after the group's last tick, or lies in a sealed block (a backward clock step).
    pub fn accept(&mut self, frame: &GroupFrame) -> Result<bool, WriterError> {
        self.accept_with_processes(frame, None)
    }

    /// Applies one frame with the process section of its tick (see [`Writer::accept`]). The section is
    /// dropped and counted when the frame is dropped or when it names another group or tick.
    pub fn accept_with_processes(
        &mut self,
        frame: &GroupFrame,
        section: Option<&ProcessSection>,
    ) -> Result<bool, WriterError> {
        let mut section = section;
        if section.is_some_and(|s| s.group != frame.group || s.tick != frame.tick) {
            self.proc_stats.dropped_sections += 1;
            section = None;
        }
        if section.is_some_and(|s| !procs::keeps(s.activity, s.tick)) {
            self.proc_stats.thinned_sections += 1;
            section = None;
        }
        let accepted = self.accept_inner(frame, section)?;
        if !accepted && section.is_some() {
            self.proc_stats.dropped_sections += 1;
        }
        Ok(accepted)
    }

    /// The stored form of a section: rows bounded, instances interned, values quantized.
    fn proc_tick(&mut self, section: &ProcessSection) -> Result<ProcTick, WriterError> {
        let mut data = section.data.clone();
        data.bound();
        let mut rows = Vec::with_capacity(data.rows.len());
        let mut other = data.other;
        let mut foreground = None;
        for row in &data.rows {
            match self.procs.intern(&self.conn, row, section.tick)? {
                Some(id) => {
                    if data.foreground == Some(row.key()) {
                        foreground = Some(id);
                    }
                    rows.push(procs::quantize_row(row, id));
                }
                None => {
                    other.absorb(row);
                    self.proc_stats.unstored_rows += 1;
                }
            }
        }
        rows.sort_by_key(|r| r.instance);
        Ok(ProcTick {
            tick: section.tick,
            other: procs::quantize_other(&other),
            rows,
            foreground,
        })
    }

    fn accept_inner(
        &mut self,
        frame: &GroupFrame,
        mut section: Option<&ProcessSection>,
    ) -> Result<bool, WriterError> {
        let meta = *self
            .groups
            .get(&frame.group)
            .ok_or(WriterError::UnknownGroup(frame.group))?;
        let last = self.block.tick_range(frame.group).map(|(_, last)| last);
        let in_sealed = meta.sealed_until.is_some_and(|s| frame.tick < s);
        let not_after_last = last.is_some_and(|l| frame.tick <= l);
        // A frame that comes after the group's latest tick but inside a sealed block is late, not stepped
        // back: a lane's tick taken just before the PC slept arrives after the wake, once maintenance has sealed
        // the hours of the sleep. It is refused like a step, but recording it as a step put "a sample time went
        // back by 6 h 03 min" in Sessions & events after most wakes (item 447, BC-3250).
        let late = !not_after_last && meta.last_tick.is_some_and(|l| frame.tick > l);
        if in_sealed || not_after_last {
            self.refused += 1;
            if !late && self.stepping.insert(frame.group) {
                // The stored timeline continues from the last tick (or, when the open block holds none of the
                // group's ticks, from its latest tick of this run, else from the sealed-until mark).
                let reference = last
                    .or(meta.last_tick)
                    .or(meta.sealed_until)
                    .unwrap_or(frame.tick);
                self.pending_events.push(Event::TimeStep {
                    ts: reference,
                    group: Some(frame.group),
                    delta_us: frame.tick.micros().saturating_sub(reference.micros()),
                });
            }
            return Ok(false);
        }
        self.stepping.remove(&frame.group);
        if let Some(m) = self.groups.get_mut(&frame.group) {
            m.last_tick = Some(m.last_tick.map_or(frame.tick, |t| t.max(frame.tick)));
        }
        // The wait of a failed commit counts from the latest frame, also one that the memory bound dropped.
        self.latest_tick = Some(self.latest_tick.map_or(frame.tick, |t| t.max(frame.tick)));
        if self
            .failing
            .as_ref()
            .is_some_and(|f| frame.tick >= f.retry_at)
        {
            // Retry the commits once the wait is over: seal what is complete, then stage.
            self.tolerate_failure(Writer::seal_completed)?;
            self.tolerate_failure(Writer::stage)?;
        }
        if let Some(failing) = &mut self.failing {
            // The bounds count what the writer took in since the episode began, staged or not (BC-790: counting
            // only the unstaged part let the staged but unsealed ticks grow without bound while a seal kept failing
            // and the stage commits succeeded).
            let since = failing.since;
            let samples = self
                .block
                .samples_since(since)
                .saturating_add(frame.samples.len().max(1));
            if samples > self.policy.max_pending_while_full
                || self.block.ticks_since(frame.group, since) >= stage::MAX_TICKS
            {
                failing.dropped_frames = failing.dropped_frames.saturating_add(1);
                return Ok(false);
            }
            if section.is_some() && self.block.proc_rows_since(since) >= stage::MAX_PROC_ROWS / 2 {
                self.proc_stats.dropped_sections += 1;
                section = None;
            }
        }
        let procs = section.map(|s| self.proc_tick(s)).transpose()?;
        if !self.block.push(frame)? {
            return Ok(false);
        }
        if let Some(p) = procs {
            self.proc_stats.rows += p.rows.len() as u64;
            self.proc_stats.sections += 1;
            self.block.attach_procs(frame.group, p)?;
        }
        if self.failing.is_some() {
            return Ok(true);
        }
        let current = block_start(frame.tick, meta.span_us);
        if self
            .block
            .tick_range(frame.group)
            .is_some_and(|(first, _)| first < current)
        {
            self.tolerate_failure(|w| w.seal_group(frame.group, current))?;
        }
        let due = self.block.pending_span().is_some_and(|(first, last)| {
            last.micros().saturating_sub(first.micros()) >= self.policy.interval_us
        }) || self.block.pending_samples() >= self.policy.max_pending_samples;
        if due {
            self.tolerate_failure(Writer::stage)?;
        }
        Ok(true)
    }

    /// Runs a commit; a commit that failed is not an error here: [`Writer::note_failure`] started or continued
    /// the episode, and the samples stay in memory.
    fn tolerate_failure<T>(
        &mut self,
        commit: impl FnOnce(&mut Writer) -> Result<T, WriterError>,
    ) -> Result<(), WriterError> {
        match commit(self) {
            Ok(_) => Ok(()),
            Err(e) if self.failing.is_none() => Err(e),
            Err(_) => Ok(()),
        }
    }

    /// Notes a commit (a seal or a stage row) that failed with `error`: the episode starts or goes on, and the
    /// next attempt waits one stage interval of tick time on a full disk, or the back-off of the failures in a
    /// row ([`retry_wait`]) after any other error.
    fn note_failure(&mut self, error: &WriterError) {
        let in_block = self
            .block
            .group_ids()
            .into_iter()
            .filter_map(|g| self.block.tick_range(g).map(|(_, last)| last))
            .max();
        // Ticks dropped at the memory bound are not in the block: the wait counts from the latest frame seen
        // (BC-91: counted from the block's last tick, every frame after the bound was a new attempt).
        let latest = in_block
            .max(self.latest_tick)
            .unwrap_or(Timestamp::from_micros(0));
        let full = matches!(error, WriterError::DiskFull);
        let wait = if full {
            self.policy.interval_us
        } else {
            self.failures = self.failures.saturating_add(1);
            retry_wait(self.policy.interval_us, self.failures)
        };
        let retry_at = Timestamp::from_micros(latest.micros().saturating_add(wait));
        let reason = error.to_string();
        match &mut self.failing {
            Some(f) => {
                f.retry_at = retry_at;
                f.full = full;
                f.was_full |= full;
                f.reason = reason;
            }
            None => {
                self.failing = Some(Failing {
                    since: latest,
                    dropped_frames: 0,
                    retry_at,
                    full,
                    was_full: full,
                    reason,
                })
            }
        }
    }

    /// True when a group's open block holds ticks of a block that ended before its last tick (a seal is owed).
    fn seal_owed(&self) -> bool {
        self.block.group_ids().into_iter().any(|g| {
            match (self.block.tick_range(g), self.groups.get(&g)) {
                (Some((first, last)), Some(meta)) => first < block_start(last, meta.span_us),
                _ => false,
            }
        })
    }

    /// The current disk-full episode: commits are failing, the last one with SQLITE_FULL.
    pub fn disk_full(&self) -> Option<DiskFullState> {
        self.failing
            .as_ref()
            .filter(|f| f.full)
            .map(|f| DiskFullState {
                since: f.since,
                dropped_frames: f.dropped_frames,
                retry_at: f.retry_at,
            })
    }

    /// The current episode of failing commits, whatever their error (S-F06 of the 0.2.4 audit).
    pub fn commit_failure(&self) -> Option<CommitFailure> {
        self.failing.as_ref().map(|f| CommitFailure {
            since: f.since,
            dropped_frames: f.dropped_frames,
            disk_full: f.full,
            failures: self.failures,
            reason: f.reason.clone(),
        })
    }

    /// Frames dropped since the writer started: ticks not after the group's last tick, or in a sealed
    /// block. Frames dropped while commits fail are counted in [`Writer::commit_failure`].
    pub fn dropped_frames(&self) -> u64 {
        self.block.dropped() + self.refused
    }

    /// Counters of the process sections received since the writer was opened.
    pub fn proc_stats(&self) -> ProcStats {
        self.proc_stats
    }

    /// Counts a process section that never met its frame.
    pub fn count_dropped_section(&mut self) {
        self.proc_stats.dropped_sections += 1;
    }

    /// Blocks sealed since the writer was opened: on a new block's first tick, by [`Writer::seal_due`],
    /// by the daily job and at resume.
    pub fn sealed_blocks(&self) -> u64 {
        self.sealed
    }

    /// Stage rows committed since the writer was opened (by the stage policy, a flush or a shutdown).
    pub fn stage_commits(&self) -> u64 {
        self.stage_commits
    }

    /// Transactions found open on the write connection before a stage or seal commit and rolled back, since the
    /// writer was opened (BC-2980).
    pub fn transactions_rolled_back(&self) -> u64 {
        self.left_open
    }

    /// Called just before the IMMEDIATE transaction of a stage or seal commit is opened: a transaction that
    /// something left open on the connection (a COMMIT that failed and was not rolled back, BC-2980) is rolled back
    /// and counted; otherwise that BEGIN, and every later one, would fail until a restart. Nothing durable is lost:
    /// what that transaction holds was never committed, and its caller saw the error.
    fn roll_back_left_open(&mut self) {
        if !self.conn.is_autocommit() {
            let _ = self.conn.execute_batch("ROLLBACK");
            self.left_open = self.left_open.saturating_add(1);
        }
    }

    /// Records a wall-clock step reported by the runtime (TIMECHANGE or the step detector): `delta_us`
    /// is the step, `at` the UTC time after it. Committed with the next stage row.
    pub fn time_step(&mut self, at: Timestamp, delta_us: i64) {
        self.pending_events.push(Event::TimeStep {
            ts: at,
            group: None,
            delta_us,
        });
    }

    /// Records a lifecycle event of the collector (Suspend, Resume; storage.md §5 gap labels), committed with
    /// the next stage row or flush.
    pub fn record(&mut self, event: Event) {
        self.pending_events.push(event);
    }

    /// Queues a limiter episode, committed with the next stage row or flush. Returns false (and keeps
    /// nothing) for a row that cannot be stored ([`EpisodeRow::valid`]).
    pub fn record_episode(&mut self, episode: EpisodeRow) -> bool {
        let ok = episode.valid();
        if ok {
            self.pending_labels.push(LabelRow::Episode(episode));
        }
        ok
    }

    /// Queues a workload session, committed with the next stage row or flush ([`SessionRow::valid`]).
    pub fn record_session(&mut self, session: SessionRow) -> bool {
        let ok = session.valid();
        if ok {
            self.pending_labels.push(LabelRow::Session(session));
        }
        ok
    }

    /// Commits everything pending (samples as one stage row, and the pending events) in one transaction;
    /// returns the number of samples written (0: no samples were pending, no row). Fails with
    /// [`WriterError::DiskFull`] while the database is full, or with the error of the commit; the samples then
    /// stay pending and the episode of failing commits starts or goes on ([`Writer::commit_failure`]).
    pub fn stage(&mut self) -> Result<usize, WriterError> {
        let result = self.stage_inner().map_err(WriterError::classify);
        if let Err(e) = &result {
            self.note_failure(e);
        }
        result
    }

    fn stage_inner(&mut self) -> Result<usize, WriterError> {
        let span = self.block.pending_span();
        // The commit ends the episode of failing commits only when no seal is owed (BC-790): a seal that keeps
        // failing while stage rows commit (a nearly full disk) keeps the episode, and with it the memory bound, open.
        let ends = !self.seal_owed();
        // While commits fail, a commit is made even with nothing pending: it may end the episode.
        if span.is_none()
            && self.pending_events.is_empty()
            && self.pending_labels.is_empty()
            && self.failing.is_none()
        {
            return Ok(0);
        }
        let groups = self.block.pending();
        let samples = self.block.pending_samples();
        let spans = self.grown_spans(groups.iter().flat_map(|g| {
            g.series
                .iter()
                .map(|s| (s.id, column_span(&g.ticks, &s.samples)))
        }));
        self.roll_back_left_open();
        let tx = rusqlite::Transaction::new_unchecked(&self.conn, TransactionBehavior::Immediate)?;
        catalogue::extend_spans(&tx, &spans)?;
        let instances = self
            .procs
            .write(&tx, groups.iter().flat_map(|g| g.procs.iter()))?;
        let mut row = None;
        if let Some((t0, t1)) = span {
            let blob = encode_stage(&groups)?;
            tx.execute(
                "INSERT INTO stage (t0, t1, data) VALUES (?1, ?2, ?3)",
                (t0.micros(), t1.micros(), blob),
            )?;
            row = Some(tx.last_insert_rowid());
        }
        for e in &self.pending_events {
            event::insert(&tx, e)?;
        }
        for row in &self.pending_labels {
            match row {
                LabelRow::Episode(e) => labels::insert_episode(&tx, e)?,
                LabelRow::Session(s) => labels::insert_session(&tx, s)?,
            }
        }
        if let Some(failing) = self.failing.as_ref().filter(|f| ends && f.was_full) {
            let until = span.map_or(failing.since, |(_, t1)| t1);
            event::insert(
                &tx,
                &Event::DiskFull {
                    ts: failing.since,
                    until,
                    dropped_frames: failing.dropped_frames,
                },
            )?;
        }
        failpoint::hit(failpoint::STAGE_BEFORE_COMMIT);
        tx.commit()?;
        failpoint::hit(failpoint::STAGE_AFTER_COMMIT);
        self.left.append(&instances.left);
        self.procs.committed(instances);
        self.spans.extend(spans);
        self.pending_events.clear();
        self.pending_labels.clear();
        // A seal still owed may be what fails: the episode and its back-off go on until it succeeds as well.
        if ends {
            self.failing = None;
            self.failures = 0;
        }
        if let Some(id) = row {
            note_stage_row(&mut self.stage_rows, id, last_ticks(&groups));
            self.block.mark_staged();
            self.stage_commits = self.stage_commits.saturating_add(1);
            Ok(samples)
        } else {
            Ok(0)
        }
    }

    /// Seals every block of `group` that ends at or before `limit` (a block boundary): one transaction
    /// inserts the rows, raises the sealed-until mark to `limit` and deletes the stage rows that no longer
    /// hold an unsealed tick. Returns the number of blocks sealed.
    ///
    /// BC-2500: the seal stores ticks that may not be staged yet, while the events and labels queued with them commit
    /// only with a stage row; so when something is to be sealed and such rows are pending, everything pending is
    /// staged first (one more commit), and no tick is ever stored without the rows queued with it.
    fn seal_group(&mut self, group: GroupId, limit: Timestamp) -> Result<usize, WriterError> {
        let to_seal = self
            .block
            .group(group)
            .is_some_and(|(ticks, _)| ticks.first().is_some_and(|t| *t < limit));
        if to_seal && !(self.pending_labels.is_empty() && self.pending_events.is_empty()) {
            self.stage()?;
        }
        let result = self.seal_inner(group, limit).map_err(WriterError::classify);
        if let Err(e) = &result {
            self.note_failure(e);
        }
        result
    }

    fn seal_inner(&mut self, group: GroupId, limit: Timestamp) -> Result<usize, WriterError> {
        let meta = *self
            .groups
            .get(&group)
            .ok_or(WriterError::UnknownGroup(group))?;
        let Some((ticks, columns)) = self.block.group(group) else {
            return Ok(0);
        };
        let n = ticks.partition_point(|t| *t < limit);
        if n == 0 {
            return Ok(0);
        }
        // The sealed ticks' process rows stay packed: the encoder and the catalogue walk them (V5).
        let mut proc_spans = crate::proc_catalogue::Spans::new();
        if let Some(sealed) = self
            .block
            .proc_range(group, Timestamp::from_micros(i64::MIN), limit)
        {
            sealed.visit(&mut |t| crate::proc_catalogue::add_spans(&mut proc_spans, t))?;
        }
        let mut blocks = Vec::new();
        let mut proc_blocks = Vec::new();
        // Per series, the first and the last sealed sample that is valid or flagged (indexes into `ticks`), read
        // off the columns as they are decoded for the encoder: one decode of a column per seal. Asking the
        // packed column decoded it once more whenever it goes on after the sealed part, which is every seal
        // made at the first tick of a new block (P-F19 of the 0.2.4 audit).
        let mut bounds: BTreeMap<SeriesId, (usize, usize)> = BTreeMap::new();
        let mut i = 0;
        while i < n {
            let start = block_start(ticks[i], meta.span_us);
            let end = start.micros().saturating_add(meta.span_us);
            let j = i + ticks[i..n].partition_point(|t| t.micros() < end);
            // One column decoded at a time (V5).
            let slices = columns.iter().map(|(id, column)| {
                let samples = column.range_vec(i, j);
                let first = samples.iter().position(|s| *s != UNSET);
                let last = samples.iter().rposition(|s| *s != UNSET);
                if let (Some(first), Some(last)) = (first, last) {
                    bounds
                        .entry(*id)
                        .and_modify(|b| b.1 = i + last)
                        .or_insert((i + first, i + last));
                }
                (*id, samples)
            });
            blocks.push(encode_block_from(group, start, &ticks[i..j], slices)?);
            let to = Timestamp::from_micros(end).min(limit);
            if let Some(in_block) = self.block.proc_range(group, start, to) {
                let (mut tick_count, mut row_count) = (0, 0);
                in_block.visit(&mut |t| {
                    tick_count += 1;
                    row_count += t.rows.len();
                })?;
                if tick_count > 0 {
                    proc_blocks.push(seal::SealedProcs {
                        group,
                        block_start: start,
                        tick_count,
                        row_count,
                        blob: procs::encode_proc_block_from(&in_block)?,
                    });
                }
            }
            i = j;
        }
        let spans = self.grown_spans(bounds.iter().map(|(id, (first, last))| {
            let span = ticks.get(*first).copied().zip(ticks.get(*last).copied());
            (*id, span)
        }));
        let covered: Vec<i64> = self
            .stage_rows
            .iter()
            .filter(|(_, row)| {
                row.iter().all(|(g, last)| {
                    let until = if *g == group {
                        Some(limit)
                    } else {
                        self.groups.get(g).and_then(|m| m.sealed_until)
                    };
                    until.is_some_and(|u| *last < u)
                })
            })
            .map(|(id, _)| *id)
            .collect();
        self.roll_back_left_open();
        // `None`: the delete of a covered stage row met a damaged page of `stage`; nothing was stored or deleted.
        let write = |delete_covered: bool| -> Result<Option<_>, WriterError> {
            let tx =
                rusqlite::Transaction::new_unchecked(&self.conn, TransactionBehavior::Immediate)?;
            for b in &blocks {
                insert_block(&tx, b)?;
            }
            let instances = self.procs.write_spans(&tx, &proc_spans)?;
            for p in &proc_blocks {
                seal::insert_procs(&tx, p)?;
            }
            catalogue::extend_spans(&tx, &spans)?;
            seal::set_sealed_until(&tx, group, limit)?;
            failpoint::hit(failpoint::SEAL_BEFORE_DELETE);
            if delete_covered {
                let mut delete = tx.prepare("DELETE FROM stage WHERE id = ?1")?;
                for id in &covered {
                    match delete.execute([id]) {
                        Ok(_) => {}
                        Err(e) if stage_rows::is_damage(&e) => return Ok(None),
                        Err(e) => return Err(e.into()),
                    }
                }
            }
            tx.commit()?;
            Ok(Some(instances))
        };
        // Security review stage-1: one damaged row number can make the delete of its neighbours fail (SQLite then
        // refuses every write of the transaction), and every seal failed until the service lost its samples. The block
        // is now sealed without the deletes: the covered rows, whose ticks lie before the marks, restore nothing at
        // the next start, and a seal after it tries their deletes again. The daily job's line names them
        // ([`Writer::rows_left`]).
        let written = match write(true)? {
            Some(instances) => Some(instances),
            None => {
                let written = write(false)?;
                for id in &covered {
                    self.left.add(Why::SealKept, Origin::Stage.table(), *id);
                }
                written
            }
        };
        failpoint::hit(failpoint::SEAL_AFTER_COMMIT);
        let Some(instances) = written else {
            return Ok(0);
        };
        self.left.append(&instances.left);
        self.procs.committed(instances);
        self.sealed += blocks.len() as u64;
        self.spans.extend(spans);
        self.block.take_front(group, n);
        let oldest = self
            .block
            .group_ids()
            .into_iter()
            .filter_map(|g| self.block.first_proc_tick(g))
            .min();
        self.procs.evict(oldest);
        if let Some(m) = self.groups.get_mut(&group) {
            m.sealed_until = Some(m.sealed_until.map_or(limit, |s| s.max(limit)));
        }
        for id in covered {
            self.stage_rows.remove(&id);
        }
        Ok(blocks.len())
    }

    /// Seals, for every group, the blocks that ended at or before `now` (startup after a long stop, or a
    /// group that stopped producing frames). Returns the number of blocks sealed.
    pub fn seal_due(&mut self, now: Timestamp) -> Result<usize, WriterError> {
        let mut sealed = 0;
        for group in self.block.group_ids() {
            let meta = *self
                .groups
                .get(&group)
                .ok_or(WriterError::UnknownGroup(group))?;
            sealed += self.seal_group(group, block_start(now, meta.span_us))?;
        }
        Ok(sealed)
    }

    /// Seals the blocks that end before each group's last tick (a block whose seal did not commit before
    /// a crash).
    fn seal_completed(&mut self) -> Result<usize, WriterError> {
        let mut sealed = 0;
        for group in self.block.group_ids() {
            let meta = *self
                .groups
                .get(&group)
                .ok_or(WriterError::UnknownGroup(group))?;
            if let Some((_, last)) = self.block.tick_range(group) {
                sealed += self.seal_group(group, block_start(last, meta.span_us))?;
            }
        }
        Ok(sealed)
    }

    /// Opens the writer on an existing database after a restart or a crash: every catalogued group and
    /// series is registered, the stage rows are replayed into the open block in id order (skipping the
    /// ticks each group has already sealed), and blocks that were complete but not yet sealed are sealed.
    /// The open block then holds every committed sample that is not sealed, exactly once.
    pub fn resume(conn: Connection, policy: StagePolicy) -> Result<Writer, WriterError> {
        // A new epoch before anything else: a reader's shared open block built under an earlier writer is
        // not reused (R8-F02).
        bump_epoch(&conn)?;
        let mut w = Writer::new(conn, policy);
        for group in catalogue::load_groups(&w.conn)? {
            w.load_group(group.id, group.period_us)?;
        }
        for entry in catalogue::load(&w.conn)? {
            w.spans.insert(
                entry.id,
                SeriesSpan {
                    first: entry.first_ts,
                    last: entry.last_ts,
                },
            );
            let resolution = Resolution::new(entry.scale).ok_or(WriterError::Db(
                DbError::SettingNotApplied("series scale must be positive"),
            ))?;
            w.block.register(
                entry.id,
                SeriesInfo {
                    group: entry.group,
                    resolution,
                },
            );
        }
        w.replay_stage()?;
        w.seal_completed()?;
        // R2-F02: a store migrated at start keeps its older blobs (every version decodes); maintenance passes
        // rewrite them, unless the mark says this build's versions are reached.
        if crate::migrate::rewrite_needed(&w.conn)? {
            // Freeze review I2: from the position of the last committed batch, not from the first row.
            w.rewrite = Some(crate::migrate::saved_cursor(&w.conn)?);
        }
        // Track S follow-up 6: a vacuum the last daily job left unfinished (stopped at its budget, skipped on a
        // full disk, or failed) is continued after a restart too: its mark is set only once the free list is
        // empty, so it is older than the daily mark. `continue_vacuum` checks again whether it is due.
        w.vacuum_pending = match crate::jobs::mark(&w.conn, crate::jobs::DAILY_KEY)? {
            Some(daily) => crate::jobs::mark(&w.conn, crate::compact::VACUUM_KEY)?
                .is_none_or(|vacuum| vacuum < daily),
            None => false,
        };
        // Item 301: until its done mark is written, maintenance passes repair the stored Ryzen Master records.
        if crate::rmsdk_repair::pending(&w.conn)? {
            w.repair = Some(crate::rmsdk_repair::Repair::new());
        }
        Ok(w)
    }

    /// Replays the stage rows into the open block, one row at a time in stored order ([`stage_rows::for_each`]), so
    /// that the start holds the largest stage blob and not their sum (item 541, BC-3327: a stage row has no size cap,
    /// since its encoder's limits allow a blob above SQLite's value limit, so a damaged or tampered table could make
    /// the start hold every row whole). A row that does not replay is moved to quarantine once every row was read.
    ///
    /// Security review stage-1 (BC-3746): each row was read by a search for the next number after the last one, so one
    /// damaged row number made the start skip sound rows or quarantine rows it had replayed, and could keep it going
    /// round for ever. Now each row is read once, and a refused row stays in the table when its move could cost a sound
    /// one: when a replayed row has the same number, which the move would take instead, or when the number does not
    /// fit between its neighbours' ([`stage_rows::number_fits`]). A refused row past [`STAGE_NUMBER_MAX`] whose move
    /// fails is deleted: the numbers of the next rows depend on the last one ([`Writer::renumber_last_stage_row`]).
    fn replay_stage(&mut self) -> Result<(), WriterError> {
        let mut refused: Vec<Refused> = Vec::new();
        // Whether the last row given is the last one in `refused`, whose next number is then to come.
        let mut open_end = false;
        let mut left = StageLeft::default();
        // The number of the last row given.
        let mut previous: Option<i64> = None;
        let (block, groups, stage_rows) = (&mut self.block, &self.groups, &mut self.stage_rows);
        stage_rows::for_each(&self.conn, None, |row| {
            if std::mem::take(&mut open_end)
                && let Some(r) = refused.last_mut()
            {
                r.after = Some(row.id);
            }
            let before = previous.replace(row.id);
            // Item 635 (BC-3804, BC-3426): `t0` and `data` through their types, where `get::<i64>` and
            // `get::<Vec<u8>>` failed the start on a `t0` that is not an integer or on data that is no blob (one
            // flipped bit of a serial type: integer to real, blob to text), so the service did not start.
            let replayed = match row.data {
                StageData::Unreadable(why) => {
                    // It cannot be copied, and its delete would free the overflow pages that the damaged cell names,
                    // which may be another table's.
                    left.add(row.id, &why);
                    return;
                }
                _ if row.t0.is_none() => Err("a start that is not an integer".to_owned()),
                StageData::NoBlob => Err("data that is no blob".to_owned()),
                StageData::Blob(blob) => {
                    let _held = crate::capped::Held::new(blob.len());
                    block.replay_stage_row(blob, |g| groups.get(&g).map(|m| m.sealed_until))
                }
            };
            match replayed {
                Ok(last) => note_stage_row(stage_rows, row.id, last),
                Err(reason) if refused.len() < REFUSED_MAX => {
                    refused.push(Refused {
                        row: CorruptRow {
                            origin: Origin::Stage,
                            id: row.id,
                            ts: Timestamp::from_micros(row.time),
                            reason,
                        },
                        before,
                        after: None,
                    });
                    open_end = true;
                }
                Err(reason) => left.add(row.id, &reason),
            }
        })?;
        for Refused { row, before, after } in &refused {
            if self.stage_rows.contains_key(&row.id)
                || !stage_rows::number_fits(*before, row.id, *after)
            {
                left.add(row.id, &row.reason);
                continue;
            }
            let moved = match quarantine::move_row(&self.conn, row) {
                // `None`: the search by its number does not find it, as the number of another row of its page is damaged.
                Ok(to) => to.is_some(),
                Err(e) if stage_rows::is_damage(&e) => false,
                Err(e) => return Err(e.into()),
            };
            if !moved {
                left.add(row.id, &row.reason);
                if row.id > STAGE_NUMBER_MAX {
                    self.delete_stage_row(row.id)?;
                }
            }
        }
        self.renumber_last_stage_row()?;
        self.stage_left = left;
        Ok(())
    }

    /// Deletes stage row `id`, when a damaged page does not prevent it.
    fn delete_stage_row(&self, id: i64) -> Result<(), WriterError> {
        let deleted = (|| -> rusqlite::Result<()> {
            let tx =
                rusqlite::Transaction::new_unchecked(&self.conn, TransactionBehavior::Immediate)?;
            tx.execute("DELETE FROM stage WHERE id = ?1", [id])?;
            bump_epoch(&tx)?;
            tx.commit()
        })();
        match deleted {
            Err(e) if !stage_rows::is_damage(&e) => Err(e.into()),
            _ => Ok(()),
        }
    }

    /// Gives the last stage row the number after the one before it when its own is past [`STAGE_NUMBER_MAX`], which
    /// only a damaged or tampered file holds. SQLite numbers a new row one past the last row, and at random once that
    /// one is `i64::MAX`: the rows staged from then on would lie in no order of time, and the next start would refuse
    /// most of them.
    fn renumber_last_stage_row(&mut self) -> Result<(), WriterError> {
        let last_two = || -> rusqlite::Result<Vec<i64>> {
            let mut st = self
                .conn
                .prepare("SELECT id FROM stage ORDER BY id DESC LIMIT 2")?;
            st.query_map([], |r| r.get(0))?.collect()
        };
        let ids = match last_two() {
            Ok(ids) => ids,
            Err(e) if stage_rows::is_damage(&e) => return Ok(()),
            Err(e) => return Err(e.into()),
        };
        let last = ids.first().copied().unwrap_or(0);
        let next = ids.get(1).map_or(1, |b| b.saturating_add(1));
        // A row that did not replay stays as it is (`stage_rows::number_fits`).
        if last <= STAGE_NUMBER_MAX
            || next > STAGE_NUMBER_MAX
            || !self.stage_rows.contains_key(&last)
        {
            return Ok(());
        }
        let changed = (|| -> rusqlite::Result<usize> {
            let tx =
                rusqlite::Transaction::new_unchecked(&self.conn, TransactionBehavior::Immediate)?;
            // OR IGNORE: the number may be another row's in a table with more than one damaged number.
            let changed = tx.execute(
                "UPDATE OR IGNORE stage SET id = ?1 WHERE id = ?2",
                (next, last),
            )?;
            // Readers' shared open blocks, which name rows by number, are rebuilt (R8-F02).
            bump_epoch(&tx)?;
            tx.commit()?;
            Ok(changed)
        })();
        match changed {
            Ok(0) => {}
            Ok(_) => {
                if let Some(row) = self.stage_rows.remove(&last) {
                    note_stage_row(&mut self.stage_rows, next, row);
                }
            }
            Err(e) if stage_rows::is_damage(&e) => {}
            Err(e) => return Err(e.into()),
        }
        Ok(())
    }

    /// The stage rows that the start could neither replay nor move to quarantine, as a log line (`None`: none).
    pub fn stage_rows_left(&self) -> Option<String> {
        (self.stage_left.rows > 0).then(|| self.stage_left.to_string())
    }

    /// Moves rows that a reader found corrupt (sealed ticks or chunks) to the quarantine table; returns
    /// how many were moved (rows already moved are skipped). A row that cannot be moved does not stop the others
    /// ([`Writer::quarantine_rows`]); the first error is returned once every row was tried.
    pub fn quarantine(&mut self, rows: &[CorruptRow]) -> Result<usize, WriterError> {
        let outcome = self.quarantine_rows(rows);
        self.left.append(&outcome.left);
        match outcome.error {
            Some(e) => Err(e.into()),
            None => Ok(outcome.moved),
        }
    }

    /// Moves each of `rows` to the quarantine table. Item 635 (review stray-1, BC-3930): a move that fails is
    /// recorded and the next row is moved. The first failure used to end the call, so one row whose move always
    /// failed kept every corrupt row after it in place at every daily pass. A row that a damaged key keeps in place
    /// (its own, or that of its block's ticks row, BC-3931) goes to `left`, which is no error.
    /// The searches of the moves in the ticks records share one bound ([`quarantine::RecordSearch`]).
    fn quarantine_rows(&mut self, rows: &[CorruptRow]) -> Quarantined {
        let mut outcome = Quarantined::default();
        let mut search = quarantine::RecordSearch::default();
        for row in rows {
            match quarantine::move_row_within(&self.conn, row, &mut search) {
                Ok(Moved::To(_)) => outcome.moved += 1,
                Ok(Moved::Gone) => {}
                Ok(Moved::Left(why)) => outcome.left.add(why, row.origin.table(), row.id),
                Err(e) => {
                    outcome
                        .left
                        .add(Why::MoveFailed, row.origin.table(), row.id);
                    outcome
                        .left
                        .note(&format!("a move to quarantine failed ({e})"));
                    outcome.error.get_or_insert(e);
                }
            }
        }
        outcome
    }

    /// The rows a damaged key keeps in place, as the log line of the last daily job that met some and the start (µs) of
    /// its UTC day (item 635, [`crate::damaged_key`]): one line per UTC day, whatever the number of jobs that day.
    pub fn rows_left(&self) -> Option<&(i64, String)> {
        self.left_line.as_ref()
    }

    /// Makes the daily job of `now`'s UTC day run without the check of the keys, as when it could not repair them.
    #[cfg(test)]
    pub(crate) fn without_key_check(&mut self, now: Timestamp) {
        self.keys = KeyCheck::unrepaired(&self.conn, crate::rollup::day_start(now).micros());
    }

    /// What the last check of the block tables' keys that met a damaged one did, as a log line, and the start (µs) of its
    /// UTC day (item 635, [`crate::key_repair`]): at most one entry per table and day.
    pub fn key_repairs(&self) -> Option<(i64, String)> {
        let (day, done) = &self.key_repairs;
        day.map(|day| (day, done.to_string()))
    }

    /// What ends a repair of the keys under way, with nothing changed, once it is set.
    pub(crate) fn stopping(&self) -> std::sync::Arc<std::sync::atomic::AtomicBool> {
        std::sync::Arc::clone(&self.keys.stopping)
    }

    /// Makes the line of the rows left since the last one, once the UTC day of `now` has none yet. Rows met after the
    /// day's line wait in memory for the line of the next daily job, without those the day's line named: a stop of the
    /// service before it loses them until a step meets them again.
    fn report_left(&mut self, now: Timestamp) {
        let day = crate::rollup::day_start(now).micros();
        if self.left_line.as_ref().is_some_and(|(d, _)| *d == day) {
            self.left = std::mem::take(&mut self.left).without(&self.left_told);
        } else if !self.left.is_empty() {
            self.left_line = Some((day, self.left.to_string()));
            self.left_told = std::mem::take(&mut self.left);
        }
    }

    /// The daily job (storage.md §10): seals every block that ended before the block of `now`, so the
    /// completed days are final, then runs rollups and retention ([`jobs::run_daily`]) and moves the
    /// corrupt rows the rollups met to quarantine.
    pub fn run_daily(
        &mut self,
        now: Timestamp,
        policy: &JobPolicy,
    ) -> Result<JobReport, WriterError> {
        // Commit the pending rows first (their instances get their latest `last_ts`); retention keeps the
        // instances the open block still names in any case (a commit that failed). A seal that fails stops the
        // job: its days are not final.
        self.tolerate_failure(Writer::stage)?;
        self.seal_due(now)?;
        let mut keep = jobs::Keep {
            images: self.procs.pending_images(),
            ..jobs::Keep::default()
        };
        for g in self.block.group_ids() {
            self.block
                .for_each_proc(g, |t| {
                    keep.instances.extend(t.rows.iter().map(|r| r.instance));
                })
                .map_err(|e| WriterError::Procs(ProcBlockError::Decode(e)))?;
        }
        let mut report = JobReport::default();
        let disk_full = self.disk_full().is_some();
        let result = jobs::run_daily_into(
            &self.conn,
            now,
            policy,
            &keep,
            disk_full,
            &mut self.keys,
            &mut report,
        );
        let day = Some(crate::rollup::day_start(now).micros());
        if !report.keys.is_empty() {
            if self.key_repairs.0 != day {
                self.key_repairs = (day, KeyRepairs::default());
            }
            self.key_repairs.1.append(&report.keys);
        }
        // Retention may have deleted instances, also in a run that failed at another step (retention runs
        // after a failed step, S-F06): look the committed ones up again from now on.
        self.procs.forget_committed();
        // The corrupt rows the steps found go to quarantine also when a step failed: the steps after it moved
        // their marks past them (BC-2509). Rows that cannot be moved are reported with the rows left, not as a failed
        // job (item 635, BC-3930): the job did its work, and the next daily job that reports them tries them again.
        report
            .left
            .append(&self.quarantine_rows(&report.corrupt).left);
        self.left.append(&report.left);
        // A job stopped at its budget goes on at once: its rows are reported with the last call's.
        if !report.pending {
            self.report_left(now);
        }
        result.map_err(WriterError::Job)?;
        self.vacuum_pending = report.vacuum_pending;
        Ok(report)
    }

    /// Continues the vacuum of the last daily job if it stopped at its page budget or was skipped on a full
    /// disk (T4-F05): one more pass of at most `policy.vacuum_budget_pages` pages, not while the disk is
    /// full. Returns the pages released; an error ends the continuation (the next night retries).
    pub fn continue_vacuum(
        &mut self,
        now: Timestamp,
        policy: &JobPolicy,
    ) -> Result<u64, WriterError> {
        if !self.vacuum_pending || self.disk_full().is_some() {
            return Ok(0);
        }
        let mut report = JobReport::default();
        jobs::vacuum(&self.conn, now, policy, &mut report);
        self.vacuum_pending = report.vacuum_pending;
        match report.vacuum_error {
            Some(e) => Err(WriterError::Vacuum(e)),
            None => Ok(report.vacuumed_pages),
        }
    }

    /// Continues the rewrite of blobs older than this build writes (R2-F02): one pass within `budget`, not
    /// while the disk is full. Returns what the pass did; the rewrite ends when every table is done, or at its
    /// first error (best effort: the next writer start begins it again).
    pub fn continue_rewrite(
        &mut self,
        budget: crate::migrate::Budget,
    ) -> Result<crate::migrate::Report, WriterError> {
        let mut report = crate::migrate::Report::default();
        let Some(mut cursor) = self.rewrite else {
            return Ok(report);
        };
        if self.disk_full().is_some() {
            return Ok(report);
        }
        let pass = crate::migrate::rewrite_pass(&self.conn, &mut cursor, budget, &mut report);
        self.left.append(&report.left);
        match pass {
            Ok(done) => {
                self.rewrite = (!done).then_some(cursor);
                Ok(report)
            }
            Err(e) => {
                self.rewrite = None;
                Err(WriterError::Rewrite(e.to_string()))
            }
        }
    }

    /// Applies the relabel of one sealed block of the label group (RELABEL, DEC-153; [`crate::relabel::apply`]):
    /// its label chunks, the spans of their series, the episodes and sessions of its relabelled seconds and the day's
    /// rollups, in one transaction. Not while the disk is full (the block stays pending).
    pub fn relabel_block(
        &mut self,
        rewrite: &crate::relabel::Rewrite,
    ) -> Result<crate::relabel::Applied, WriterError> {
        if self.disk_full().is_some() {
            return Err(WriterError::DiskFull);
        }
        let spans = self.grown_spans(rewrite.chunks.iter().map(|(id, _, span)| (*id, *span)));
        match crate::relabel::apply(&self.conn, rewrite, &spans) {
            Ok(applied) => {
                if matches!(applied, crate::relabel::Applied::Done { .. }) {
                    self.spans.extend(spans);
                }
                Ok(applied)
            }
            Err(e) if e.is_disk_full() => Err(WriterError::DiskFull),
            Err(e) => Err(WriterError::Relabel(e.to_string())),
        }
    }

    /// Continues the one-time repair of the stored Ryzen Master records (item 301, [`crate::rmsdk_repair`]): one pass
    /// within `budget` (and at least one day), not while commits fail ([`Writer::commit_failure`]: a full disk or any
    /// other error), so that the repair adds no write to an episode whose commits the writer retries with a back-off
    /// (its own transactions would meet the same error). `now` is the writer thread's clock (UTC), which bounds the
    /// repair's cover. A pass that meets a full disk leaves the repair where it was, for a later pass; any other error
    /// stops it until the next start.
    pub fn continue_repair(
        &mut self,
        now: Timestamp,
        budget: std::time::Duration,
    ) -> Result<(), WriterError> {
        if self.failing.is_some() {
            return Ok(());
        }
        let Some(repair) = self.repair.as_mut() else {
            return Ok(());
        };
        if repair.is_finished() {
            return Ok(());
        }
        let block = &self.block;
        match repair.pass(&self.conn, now, budget, |group| block.tick_range(group)) {
            Ok(()) => Ok(()),
            Err(e) if e.is_disk_full() => Ok(()),
            Err(e) => {
                repair.fail(e.to_string());
                Err(WriterError::Repair(e.to_string()))
            }
        }
    }

    /// Where the repair of the stored Ryzen Master records stands (`None`: done before this writer was opened, or
    /// no pass yet).
    pub fn repair_progress(&self) -> Option<crate::rmsdk_repair::Progress> {
        self.repair.as_ref().and_then(|r| r.progress().cloned())
    }

    /// True while blobs older than this build's may wait for the rewrite of the next maintenance passes.
    pub fn rewrite_pending(&self) -> bool {
        self.rewrite.is_some()
    }

    /// True while a vacuum stopped at its budget waits for the next maintenance pass.
    pub fn vacuum_pending(&self) -> bool {
        self.vacuum_pending
    }

    /// The spans of `columns` merged into the known spans, for the series whose span grows (the rows to
    /// update with the next commit).
    fn grown_spans(
        &self,
        columns: impl Iterator<Item = (SeriesId, Option<(Timestamp, Timestamp)>)>,
    ) -> Vec<(SeriesId, SeriesSpan)> {
        columns
            .filter_map(|(id, span)| {
                let (first, last) = span?;
                let known = self.spans.get(&id).copied().unwrap_or_default();
                let grown = known.cover(first, last);
                (grown != known).then_some((id, grown))
            })
            .collect()
    }

    /// The committed span of a series (`series.first_ts` and `last_ts`).
    pub fn series_span(&self, id: SeriesId) -> SeriesSpan {
        self.spans.get(&id).copied().unwrap_or_default()
    }

    pub fn block(&self) -> &OpenBlock {
        &self.block
    }

    /// Test seam: the open block, to corrupt it in place.
    #[cfg(test)]
    pub(crate) fn block_mut(&mut self) -> &mut OpenBlock {
        &mut self.block
    }

    pub fn connection(&self) -> &Connection {
        &self.conn
    }

    /// The revision of the catalogue this writer advances ([`catalogue::Revision`]): readers that keep what they
    /// built from the catalogue (the collector's `Catalog` reply) use it while it has not advanced.
    pub fn catalogue_revision(&self) -> catalogue::Revision {
        self.catalogue.clone()
    }

    /// Stores an inventory snapshot if its facts changed and it does not wait for the pace of flapping facts, with
    /// its change events, in a transaction of its own ([`crate::inventory::record_with`]; the stored keys are read
    /// once per writer, R18-F01; [`crate::inventory::Pace`], decision 491).
    pub fn record_inventory(
        &mut self,
        snapshot: &perfy_model::inventory::Snapshot,
    ) -> Result<crate::inventory::Recorded, WriterError> {
        crate::inventory::record_with(
            &mut self.conn,
            snapshot,
            &mut self.inventory_keys,
            &mut self.inventory_pace,
        )
        .map_err(|e| WriterError::from(e).classify())
    }

    /// Stores the facts of some families read again onto the latest stored snapshot, with its change events, in a
    /// transaction of its own ([`crate::inventory::record_families_with`], N3L-F05), at the same pace.
    pub fn record_inventory_families(
        &mut self,
        reading: &crate::inventory::FamiliesReading,
    ) -> Result<crate::inventory::Recorded, WriterError> {
        crate::inventory::record_families_with(
            &mut self.conn,
            reading,
            &mut self.inventory_keys,
            &mut self.inventory_pace,
        )
        .map_err(|e| WriterError::from(e).classify())
    }

    /// Stores a batch of the System-log reader (G-01) with its coverage, in a transaction of its own
    /// ([`crate::system_event::record`]).
    pub fn record_system_events(
        &mut self,
        batch: &crate::system_event::Batch,
    ) -> Result<crate::system_event::Stored, WriterError> {
        crate::system_event::record(&mut self.conn, batch)
            .map_err(|e| WriterError::from(e).classify())
    }
}

/// A sample that is invalid and unflagged: the series had no sample at that tick.
/// The `job_state` name of the writer epoch (R8-F02): a counter (not a timestamp) that every writer start
/// ([`Writer::resume`]) and every quarantined stage row increments, in the transaction that changes the stage
/// rows outside the seal. The readers' shared open block ([`crate::shared_open`]) is reused only within one
/// epoch: stage rows keep their identity only while one writer deletes them, and only through the seal.
pub const EPOCH_KEY: &str = "writer/epoch";

/// Increments the writer epoch ([`EPOCH_KEY`]); call it inside the transaction that changes the stage rows. Item 635
/// (BC-3804): a stored epoch that is not an integer is replaced by 1, where `done_until + 1` on a real that is not a
/// whole number gave a real that the STRICT column refused, and `Writer::resume`, which bumps the epoch first, failed
/// at every start. A reader reads such an epoch as none ([`epoch`]), which differs from the epoch of every shared
/// open block it kept, so it rebuilds the block.
pub(crate) fn bump_epoch(conn: &Connection) -> rusqlite::Result<()> {
    conn.execute(
        "INSERT INTO job_state (name, done_until) VALUES (?1, 1) \
         ON CONFLICT (name) DO UPDATE SET done_until = CASE WHEN typeof(done_until) = 'integer' \
         THEN done_until + 1 ELSE 1 END",
        [EPOCH_KEY],
    )?;
    Ok(())
}

/// The writer epoch ([`EPOCH_KEY`]; `None`: no writer of this build has started on the database, or the stored epoch
/// is not an integer, item 635: a reader's shared open block is then rebuilt, and the writer's next bump replaces it).
pub fn epoch(conn: &Connection) -> rusqlite::Result<Option<i64>> {
    use rusqlite::OptionalExtension;
    Ok(conn
        .query_row(
            "SELECT done_until FROM job_state WHERE name = ?1",
            [EPOCH_KEY],
            |r| crate::typed::integer_at(r, 0),
        )
        .optional()?
        .flatten())
}

const UNSET: ChunkSample = ChunkSample {
    value: None,
    flags: SampleFlags::NONE,
};

/// The first and the last tick at which a column holds a sample that is valid or flagged.
fn column_span(ticks: &[Timestamp], column: &[ChunkSample]) -> Option<(Timestamp, Timestamp)> {
    let first = column.iter().position(|s| *s != UNSET)?;
    let last = column.iter().rposition(|s| *s != UNSET)?;
    Some((*ticks.get(first)?, *ticks.get(last)?))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::{Access, open};
    use crate::stage::decode_stage;
    use perfy_model::frame::{Sample, SampleFlags};
    use perfy_model::identity::{EntityKey, MetricName, SeriesKey, SeriesKind, SourceName};
    use perfy_model::units::{Resolution, Unit};
    use perfy_testkit::TestDir;

    fn writer(dir: &TestDir, policy: StagePolicy) -> (Writer, SeriesId) {
        let conn = open(&dir.join("perfy.db"), Access::ReadWrite).expect("open");
        let mut w = Writer::new(conn, policy);
        crate::testutil::no_flush(&w);
        w.register_group(GroupId(1), "1 Hz", 1_000_000)
            .expect("group");
        let desc = SeriesDesc {
            key: SeriesKey {
                metric: MetricName::new("cpu.busy").expect("metric"),
                entity: EntityKey::cpu_package(0),
                source: SourceName::new("pdh").expect("source"),
            },
            unit: Unit::Ratio,
            kind: SeriesKind::Gauge,
            resolution: Resolution::new(0.001).expect("resolution"),
            counter_bits: None,
        };
        let id = w
            .register_series(&desc, GroupId(1), Timestamp::from_micros(0))
            .expect("series");
        (w, id)
    }

    fn frame(id: SeriesId, second: i64, value: f64) -> GroupFrame {
        GroupFrame {
            group: GroupId(1),
            tick: Timestamp::from_micros(second * 1_000_000),
            samples: vec![(
                id,
                Sample {
                    value: Some(value),
                    flags: SampleFlags::NONE,
                },
            )],
        }
    }

    fn stage_rows(w: &Writer) -> Vec<(i64, i64, Vec<u8>)> {
        let mut st = w
            .connection()
            .prepare("SELECT t0, t1, data FROM stage ORDER BY id")
            .expect("prepare");
        st.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
            .expect("query")
            .collect::<Result<_, _>>()
            .expect("rows")
    }

    #[test]
    fn a_stage_row_is_committed_once_the_interval_is_covered() {
        let dir = TestDir::new("writer-interval");
        let (mut w, id) = writer(&dir, StagePolicy::default());
        for s in 0..5 {
            w.accept(&frame(id, s, 0.5)).expect("accept");
        }
        assert!(stage_rows(&w).is_empty(), "4 s of ticks: not due yet");
        w.accept(&frame(id, 5, 0.25)).expect("accept");
        let rows = stage_rows(&w);
        assert_eq!(rows.len(), 1);
        assert_eq!((rows[0].0, rows[0].1), (0, 5_000_000));
        let groups = decode_stage(&rows[0].2).expect("decode");
        assert_eq!(groups[0].ticks.len(), 6);
        assert_eq!(groups[0].series[0].samples[5].value, Some(250));
        // The next row holds only the new ticks.
        w.accept(&frame(id, 6, 1.0)).expect("accept");
        assert_eq!(w.stage().expect("flush"), 1);
        let rows = stage_rows(&w);
        assert_eq!(rows.len(), 2);
        assert_eq!(decode_stage(&rows[1].2).expect("decode")[0].ticks.len(), 1);
        assert_eq!(w.stage().expect("nothing pending"), 0);
        assert_eq!(stage_rows(&w).len(), 2);
    }

    #[test]
    fn the_sample_cap_commits_early() {
        let dir = TestDir::new("writer-cap");
        let policy = StagePolicy {
            interval_us: i64::MAX,
            max_pending_samples: 3,
            ..StagePolicy::default()
        };
        let (mut w, id) = writer(&dir, policy);
        for s in 0..3 {
            w.accept(&frame(id, s, 0.1)).expect("accept");
        }
        assert_eq!(stage_rows(&w).len(), 1);
    }

    #[test]
    fn resume_replays_every_committed_sample() {
        let dir = TestDir::new("writer-resume");
        let expected = {
            let (mut w, id) = writer(&dir, StagePolicy::default());
            for s in 0..8 {
                w.accept(&frame(id, s, s as f64 / 10.0)).expect("accept");
            }
            w.stage().expect("flush");
            let (ticks, columns) = w.block().group(GroupId(1)).expect("group");
            (ticks.to_vec(), columns.clone())
        };
        let conn = open(&dir.join("perfy.db"), Access::ReadWrite).expect("reopen");
        let mut w = Writer::resume(conn, StagePolicy::default()).expect("resume");
        crate::testutil::no_flush(&w);
        let (ticks, columns) = w.block().group(GroupId(1)).expect("group");
        assert_eq!((ticks.to_vec(), columns.clone()), expected);
        assert!(w.block().pending().is_empty());
        // The series is registered again: new frames continue the block.
        let id = expected.1.keys().next().copied().expect("series");
        assert!(w.accept(&frame(id, 8, 0.9)).expect("accept"));
        assert!(!w.accept(&frame(id, 7, 0.9)).expect("stale"));
    }

    fn span(w: &Writer, id: SeriesId) -> (Option<i64>, Option<i64>) {
        let entry = crate::catalogue::load(w.connection())
            .expect("catalogue")
            .into_iter()
            .find(|e| e.id == id)
            .expect("series");
        assert_eq!(
            w.series_span(id),
            crate::catalogue::SeriesSpan {
                first: entry.first_ts,
                last: entry.last_ts
            },
            "the writer's span is the stored one"
        );
        (
            entry.first_ts.map(|t| t.micros() / 1_000_000),
            entry.last_ts.map(|t| t.micros() / 1_000_000),
        )
    }

    /// `first_ts` and `last_ts` follow the committed samples that are valid or flagged; ticks without a
    /// sample of the series do not move them, and a restart keeps them.
    #[test]
    fn series_spans_follow_the_committed_samples() {
        let dir = TestDir::new("writer-spans");
        let (mut w, id) = writer(&dir, StagePolicy::default());
        assert_eq!(span(&w, id), (None, None));
        for s in 2..5 {
            w.accept(&frame(id, s, 0.5)).expect("accept");
        }
        assert_eq!(span(&w, id), (None, None), "nothing committed yet");
        w.stage().expect("flush");
        assert_eq!(span(&w, id), (Some(2), Some(4)));
        let empty = |second: i64| GroupFrame {
            group: GroupId(1),
            tick: Timestamp::from_micros(second * 1_000_000),
            samples: Vec::new(),
        };
        w.accept(&empty(5)).expect("accept");
        w.stage().expect("flush");
        assert_eq!(span(&w, id), (Some(2), Some(4)), "no sample at tick 5");
        let mut flagged = frame(id, 6, 0.0);
        flagged.samples[0].1 = Sample {
            value: None,
            flags: SampleFlags::STALE,
        };
        w.accept(&flagged).expect("accept");
        w.accept(&empty(7)).expect("accept");
        w.stage().expect("flush");
        assert_eq!(span(&w, id), (Some(2), Some(6)), "a flagged sample counts");
        drop(w);
        let conn = open(&dir.join("perfy.db"), Access::ReadWrite).expect("reopen");
        let mut w = Writer::resume(conn, StagePolicy::default()).expect("resume");
        crate::testutil::no_flush(&w);
        assert_eq!(span(&w, id), (Some(2), Some(6)));
        w.accept(&frame(id, 8, 0.5)).expect("accept");
        w.stage().expect("flush");
        assert_eq!(span(&w, id), (Some(2), Some(8)));
    }

    /// Only committed stage rows survive the loss of the process (the open block is memory only).
    #[test]
    fn committed_rows_survive_and_pending_samples_do_not() {
        let dir = TestDir::new("writer-crash");
        {
            let (mut w, id) = writer(&dir, StagePolicy::default());
            for s in 0..7 {
                w.accept(&frame(id, s, 0.5)).expect("accept");
            }
            // Ticks 0-5 were staged at tick 5; tick 6 is pending when the writer goes away.
        }
        let conn = open(&dir.join("perfy.db"), Access::ReadOnly).expect("reopen");
        let (n, t1): (i64, i64) = conn
            .query_row("SELECT count(*), max(t1) FROM stage", [], |r| {
                Ok((r.get(0)?, r.get(1)?))
            })
            .expect("count");
        assert_eq!((n, t1), (1, 5_000_000));
    }
}

#[cfg(test)]
#[path = "writer_seal_tests.rs"]
mod seal_tests;

#[cfg(test)]
#[path = "writer_time_tests.rs"]
mod time_tests;

#[cfg(test)]
#[path = "writer_full_tests.rs"]
mod full_tests;

#[cfg(test)]
#[path = "writer_fail_tests.rs"]
mod fail_tests;

#[cfg(test)]
#[path = "writer_proc_tests.rs"]
mod proc_tests;
