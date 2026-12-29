//! The one-time repair of the stored Ryzen Master SDK records (item 301; storage.md §10, sensors.md §3.4).
//!
//! Records that the broker's judgement refuses today (`perfy_model::rmsdk::judge`) were stored as readings before it
//! existed: on the development PC, from 2026-11-06 to 2026-11-10, runs of records of zeros (Tctl 0 °C, PPT 0 W) beside
//! impossible limits (an EDC limit of 9.8e8 A), and the records of #152 (a PPT limit of 0 or 0.2 W). Their zeros
//! reach the minute and hour rollups, so Measurements showed a Tctl minimum of 0 °C over 7 and 30 days. The repair
//! judges every stored record of the `rmsdk` source with the same function and flags IMPLAUSIBLE (DEC-125) the samples
//! of each record it refuses, and each value it drops (a reading or clock setting of exactly 0, a single limit below
//! 1 other than the PPT limit); then it writes the minute and hour rollups of the series-days it changed again, from
//! the usable values.
//!
//! - **Scope**: the series of source [`SOURCE`] whose metric is a stored field of the record
//!   (`Field::from_metric`), per sample group and entity ([`Target`]); a record is their samples at one tick of the
//!   group (the collector writes the ten values of one broker sample at each tick). Only their sealed raw chunks are
//!   read, and only the chunks holding a sample to flag are written; no other series, table or tier is touched,
//!   except the rollups of the changed series-days.
//! - **Flags, not deletion**: a chunk stores its flags in its blob, so flagging rewrites the blob (decode, set the
//!   flag, encode: the values and the validity do not change), which a deletion (validity off) would cost as well.
//!   A flagged sample keeps its value: the raw reader returns it with its flag, while queries, exports and analyses
//!   leave it out (`RawPoint::usable`); and the repair can be undone from the data: an `rmsdk` sample flagged
//!   IMPLAUSIBLE with a value inside its metric's range was flagged by the repair (the provider and the writer flag
//!   only values outside it, DEC-125; the provider writes each value as the store keeps it, so the flag is that of the
//!   stored value, integration follow-up review SR-05). Samples stored by a collector before that change may carry its
//!   flag on a bound of their range (a value read within half a step outside it, stored on the bound). A rewritten
//!   chunk takes a new row id, one above the largest of the table, so
//!   that a reader that keeps what it computed from the sealed rows of a day, and checks those rows by their count
//!   and newest id, sees the rewrite (its count does not change).
//! - **Cover**: the repair covers the records stored before the first start of a build that has it: the cover is
//!   the tick after the latest tick of the target groups committed or in the open block at the first maintenance
//!   pass that reaches the repair, at most the writer's clock plus 1 µs ([`Progress::Capped`], review I5: a stored
//!   tick after the clock would cover the broker's records to come), kept in `job_state` (`<done key>/cover`) so
//!   that a restart keeps it; a clock behind records actually stored (a tick of the open block after it, or a target
//!   group's sealed-until mark after it, the bound the writer refuses frames before) keeps no cover and judges nothing
//!   until a pass whose clock lies after them ([`Progress::ClockBehind`], integration security review I2, integration
//!   follow-up review SR-04); a
//!   stage that judges records without a cover judges nothing and fails ([`RepairError::NoCover`], review I4). That
//!   pass is normally the one at start, before the writer takes any frame; a later one when that pass ran the daily job
//!   or the rewrite of older blobs (the repair takes a pass of its own, BC-2990), failed, or met failing commits (the
//!   repair waits while they fail), and its cover then also covers the frames taken meanwhile. Only the records before
//!   the cover are judged: a block that holds ticks on both sides of it (the 4 h block of the upgrade, or the day block
//!   of that day once the daily job compacted it) is judged up to it. The records after it are the broker's, whose
//!   helper judges each record with the same function (sensors.md §3.4), so a change of what the broker refuses or
//!   drops raises `perfy_model::rmsdk::VERSION`, and the repair runs again, with a cover of its own, over the records
//!   stored until then (`perfy-broker` `broker::rmsdk_version_tests` compares the broker's verdicts with the
//!   judgement's and pins the version). The repair waits until every tick of the target
//!   groups before the cover is sealed (at most one block, 4 h for the 1 s group), since only sealed chunks are
//!   rewritten.
//! - **Steps**, one per maintenance pass at least (`Writer::continue_repair`): the dry run counts what the repair
//!   will change ([`Progress::Planned`], logged by the host from the writer's status); the next pass starts the
//!   apply, one transaction per target and UTC day the dry run found something to flag in (the day's chunks and the
//!   rollups of its changed series); then one transaction writes the done mark ([`done_key`]) with the counts. Each
//!   pass stops after [`BUDGET`] (and at least one day). The guard ([`held`], review L1) holds a plan that refuses
//!   more than a quarter of the judged records, or more than half of them on more than three group-days: nothing is
//!   changed, a held mark with the plan's counts replaces the done mark, and the host logs the plan at Warn
//!   ([`Progress::Held`]); a later build, or a decision, acts on it. A plan the guard lets through is marked
//!   (`<done key>/planned`) before the apply starts, and a dry run again after a kill keeps that decision
//!   (integration security review I3).
//! - **Idempotent and crash-safe**: a sample already flagged is not counted or written again, so a repair run twice
//!   changes nothing the second time; a kill leaves every day either repaired with its rollups or as it was, and,
//!   the done mark being absent, the next start repairs again what is left.
//! - **Rollups**: a changed series-day whose rollups are stored gets them written again from its raw samples
//!   (`jobs::roll_up_series_again`; kept as they were when a row of the day does not decode or is in quarantine,
//!   counted). A day not rolled up yet is rolled up later from the flagged samples. Days whose raw data retention
//!   deleted keep their rollups: the repair cannot tell their refused records any more.
//! - **Version**: the done mark names `perfy_model::rmsdk::VERSION`; a later judgement that refuses more raises it,
//!   and the repair runs again with its own cover. Version 4 (item 304) runs on stores that 0.2.850's repair
//!   (version 3) processed: each version's marks are its own, every record before version 4's cover is judged again,
//!   the samples version 3 flagged are neither counted nor flagged again, and the guard counts every record version 4
//!   refuses, those version 3 refused included (storage.md §10, "Second run").
//! - **Reported fields** (item 304, DEC-220): the judgement refuses a stored reading of exactly 0 in a field the
//!   machine reports; the repair takes, per target, the stored readings with a usable sample other than 0 ([`reported`],
//!   read once before the dry run and kept with the planned mark, so that a dry run again after a kill during the
//!   apply judges with the same sets, follow-up review L4), so it never refuses a record for a field whose every
//!   stored sample is 0.
//! - **Bounds**: the memory of one block, counted per pass ([`Progress::Done`] `peak_bytes`): its ticks, its blobs,
//!   the values of its target series as `f64` with one flag each, one decoded chunk and one bit per sample to flag
//!   (about 10.7 MB for a day block of 86 400 ticks and ten series). The apply holds less: the columns are gone when
//!   it decodes and encodes a chunk again. A block holds at most 2^20 ticks (`decode_ticks`, `decode_chunk`): about
//!   0.13 GB plus its blobs, each at most its kind's cap (`ticks::MAX_BLOB`, `chunk::MAX_BLOB`, item 518).
//!
//! Decoding never panics: a row that does not decode, or whose blob is longer than its kind's cap (refused unread,
//! item 518), skips its day (counted), as the daily job does.

use crate::capped::CappedBlob;
use crate::catalogue;
use crate::chunk::{ChunkSample, chunk_data, decode_chunk, encode_chunk};
use crate::failpoint;
use crate::jobs::{self, JobError};
use crate::rollup::{DAY_US, day_start};
use crate::ticks::{decode_ticks, ticks_data};
use perfy_model::frame::{GroupId, SampleFlags};
use perfy_model::identity::SeriesId;
use perfy_model::rmsdk::{self, Field, Refusal, Reported, Verdict};
use perfy_model::time::Timestamp;
use perfy_model::units::Resolution;
use rusqlite::{Connection, OptionalExtension, TransactionBehavior};
use std::collections::BTreeSet;
use std::fmt;
use std::time::{Duration, Instant};

/// The source of the repaired series.
pub const SOURCE: &str = "rmsdk";

/// What one maintenance pass spends on the repair at most (plus one day), as on the blob rewrite: the writer thread
/// goes back to its frames within about a quarter of a second.
pub const BUDGET: Duration = Duration::from_millis(200);

/// The `job_state` row that marks the repair of this judgement's version done (`done_until`: its cover, µs).
pub fn done_key() -> String {
    done_key_of(rmsdk::VERSION)
}

/// The done mark of the repair of the judgement of `version`: each version's repair has its own marks and cover
/// (item 304: the repair of version 4 runs on a store that the repair of version 3, in 0.2.850, already marked done).
fn done_key_of(version: u32) -> String {
    format!("repair/rmsdk/v{version}")
}

/// A `job_state` row under the done key: `cover` (µs), `refused` and `flagged` (counts), `first` and `last` (µs).
fn key(part: &str) -> String {
    key_of(rmsdk::VERSION, part)
}

/// A `job_state` row under the done key of `version`.
fn key_of(version: u32, part: &str) -> String {
    format!("{}/{part}", done_key_of(version))
}

/// The judgement a repair applies and the version its marks name: this build's ([`Judgement::CURRENT`]); a test stands
/// in the repair of an earlier build with its own (`Repair::of_judgement`).
#[derive(Debug, Clone, Copy)]
struct Judgement {
    version: u32,
    judge: fn(&rmsdk::Values, Reported) -> Verdict,
}

impl Judgement {
    /// [`rmsdk::VERSION`] and [`rmsdk::judge`], with the fields the store's samples report.
    const CURRENT: Judgement = Judgement {
        version: rmsdk::VERSION,
        judge: rmsdk::judge,
    };
}

/// How the records of one target are judged: the judgement, and the fields the store's samples of the target report
/// (item 304, [`reported`]).
#[derive(Debug, Clone, Copy)]
struct Judge {
    judge: fn(&rmsdk::Values, Reported) -> Verdict,
    reported: Reported,
}

impl Judge {
    fn verdict(&self, values: &rmsdk::Values) -> Verdict {
        (self.judge)(values, self.reported)
    }
}

/// How the records of target `at` are judged: `judgement` with the fields of `reported` (one set per target).
fn judge_of(judgement: Judgement, reported: &[Reported], at: usize) -> Judge {
    Judge {
        judge: judgement.judge,
        reported: reported.get(at).copied().unwrap_or(Reported::NONE),
    }
}

#[derive(Debug)]
pub enum RepairError {
    Sqlite(rusqlite::Error),
    Catalogue(catalogue::CatalogueError),
    Job(JobError),
    /// A stage that judges records found no cover (review I4: the first stage sets it, so this is a fault of the
    /// repair; without a cover it would judge the broker's records too, so it judges nothing).
    NoCover,
}

impl fmt::Display for RepairError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            RepairError::Sqlite(e) => write!(f, "SQLite: {e}"),
            RepairError::Catalogue(e) => write!(f, "{e}"),
            RepairError::Job(e) => write!(f, "{e}"),
            RepairError::NoCover => f.write_str("the repair has no cover"),
        }
    }
}

impl std::error::Error for RepairError {}

impl From<rusqlite::Error> for RepairError {
    fn from(e: rusqlite::Error) -> Self {
        RepairError::Sqlite(e)
    }
}

impl From<catalogue::CatalogueError> for RepairError {
    fn from(e: catalogue::CatalogueError) -> Self {
        RepairError::Catalogue(e)
    }
}

impl From<JobError> for RepairError {
    fn from(e: JobError) -> Self {
        RepairError::Job(e)
    }
}

impl RepairError {
    /// Whether the error is SQLITE_FULL, however it is wrapped (the rollups written again fail as
    /// `JobError::Rollup`; BC-2987): the repair stays where it is and tries again at a later pass.
    pub fn is_disk_full(&self) -> bool {
        let sqlite = match self {
            RepairError::Sqlite(e) => Some(e),
            RepairError::Catalogue(e) => e.sqlite(),
            RepairError::Job(e) => e.sqlite(),
            RepairError::NoCover => None,
        };
        sqlite.is_some_and(crate::db::is_full)
    }
}

/// The `rmsdk` series of one sample group and entity: the records of the group's ticks.
#[derive(Debug, Clone, PartialEq)]
pub struct Target {
    pub group: GroupId,
    pub entity: String,
    /// Each series with the record field it stores and its resolution, by series id.
    pub series: Vec<(SeriesId, Field, Resolution)>,
}

/// The targets of the store: the series of source [`SOURCE`] whose metric is a stored field, by group and entity.
pub fn targets(conn: &Connection) -> Result<Vec<Target>, RepairError> {
    let mut out: Vec<Target> = Vec::new();
    for e in catalogue::load(conn)?
        .into_iter()
        .filter(|e| e.source == SOURCE)
    {
        let (Some(field), Some(resolution)) =
            (Field::from_metric(&e.metric), Resolution::new(e.scale))
        else {
            continue;
        };
        match out
            .iter_mut()
            .find(|t| t.group == e.group && t.entity == e.entity)
        {
            Some(t) => t.series.push((e.id, field, resolution)),
            None => out.push(Target {
                group: e.group,
                entity: e.entity,
                series: vec![(e.id, field, resolution)],
            }),
        }
    }
    Ok(out)
}

/// Whether the repair of this judgement's version is still to do: neither its done mark nor its held mark (the guard
/// kept its dry run from being applied, [`held`]).
pub fn pending(conn: &Connection) -> rusqlite::Result<bool> {
    Ok(jobs::mark(conn, &done_key())?.is_none() && jobs::mark(conn, &key("held"))?.is_none())
}

/// More group-days than this whose refused records are more than half of their judged records hold the plan
/// ([`held`]).
pub const HELD_DAYS: u64 = 3;

/// The guard of the apply (item 301 review L1): the dry run's plan is held, not applied, when the records it refuses
/// are more than a quarter of the records judged, or more than half of the records judged on more than [`HELD_DAYS`]
/// group-days. A judgement that refuses that much of a store is more likely wrong for its machine (a bound below one
/// of its settings or readings, which would refuse every record of it) than the SDK failing that often, and the apply
/// cannot be undone once raw retention deletes the flagged samples; the development PC's stored records lie within
/// both bounds (item 301's dry run on its exports).
pub fn held(plan: &Counts) -> bool {
    plan.refused().saturating_mul(4) > plan.judged || plan.days_over_half > HELD_DAYS
}

/// What the repair found (the dry run) or changed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Counts {
    /// Records the judgement refuses, by reason: every reading 0, a low limit (#152), a high limit, a value out of
    /// its range (item 301), a single limit below 0 other than the PPT limit (item 305), a reading of 0 in a field the
    /// store's samples report (item 304).
    pub unfilled: u64,
    pub low_limit: u64,
    pub high_limit: u64,
    pub out_of_range: u64,
    pub negative_limit: u64,
    pub reported_zero: u64,
    /// The fields the store's samples report, of every target judged (item 304, [`reported`]): the dry run judged
    /// with them.
    pub reported: Reported,
    /// Values the records it keeps drop: a reading or clock setting of exactly 0 in a field not reported, a single
    /// limit from 0 to below 1 other than the PPT limit.
    pub dropped: u64,
    /// Records judged: the ticks before the cover that hold a sample of a target series.
    pub judged: u64,
    /// Group-days whose refused records are more than half of their judged records (the dry run, [`held`]).
    pub days_over_half: u64,
    /// Samples of those records and values not flagged IMPLAUSIBLE yet: to flag (dry run) or flagged.
    pub samples: u64,
    /// Chunks holding such samples.
    pub chunks: u64,
    /// Group-days holding a refused record or a dropped value.
    pub days: u64,
    /// Series-days whose stored rollups were written again, and those kept as they were (a row of the day does not
    /// decode or is in quarantine).
    pub rollups: u64,
    pub rollups_kept: u64,
    /// Group-days skipped because one of their rows does not decode.
    pub corrupt_days: u64,
    /// The first and the last tick of a refused record or a dropped value.
    pub first: Option<Timestamp>,
    pub last: Option<Timestamp>,
}

impl Counts {
    /// Records refused, every reason.
    pub fn refused(&self) -> u64 {
        self.unfilled
            .saturating_add(self.low_limit)
            .saturating_add(self.high_limit)
            .saturating_add(self.out_of_range)
            .saturating_add(self.negative_limit)
            .saturating_add(self.reported_zero)
    }

    fn refusal(&mut self, refusal: &Refusal) {
        let n = match refusal {
            Refusal::Unfilled => &mut self.unfilled,
            Refusal::LowLimit(..) => &mut self.low_limit,
            Refusal::HighLimit(..) => &mut self.high_limit,
            Refusal::OutOfRange(..) => &mut self.out_of_range,
            Refusal::NegativeLimit(..) => &mut self.negative_limit,
            Refusal::Zero(..) => &mut self.reported_zero,
        };
        *n = n.saturating_add(1);
    }

    fn seen(&mut self, t: Timestamp) {
        self.first = Some(self.first.map_or(t, |f| f.min(t)));
        self.last = Some(self.last.map_or(t, |l| l.max(t)));
    }

    fn add(&mut self, other: &Counts) {
        self.unfilled = self.unfilled.saturating_add(other.unfilled);
        self.low_limit = self.low_limit.saturating_add(other.low_limit);
        self.high_limit = self.high_limit.saturating_add(other.high_limit);
        self.out_of_range = self.out_of_range.saturating_add(other.out_of_range);
        self.negative_limit = self.negative_limit.saturating_add(other.negative_limit);
        self.reported_zero = self.reported_zero.saturating_add(other.reported_zero);
        self.reported = self.reported.union(other.reported);
        self.dropped = self.dropped.saturating_add(other.dropped);
        self.judged = self.judged.saturating_add(other.judged);
        self.days_over_half = self.days_over_half.saturating_add(other.days_over_half);
        self.samples = self.samples.saturating_add(other.samples);
        self.chunks = self.chunks.saturating_add(other.chunks);
        self.days = self.days.saturating_add(other.days);
        self.rollups = self.rollups.saturating_add(other.rollups);
        self.rollups_kept = self.rollups_kept.saturating_add(other.rollups_kept);
        self.corrupt_days = self.corrupt_days.saturating_add(other.corrupt_days);
        if let Some(t) = other.first {
            self.seen(t);
        }
        if let Some(t) = other.last {
            self.seen(t);
        }
    }
}

/// Where the repair stands, as the writer's status shows it; the host logs each new state once.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Progress {
    /// The cover was capped at the writer's clock plus 1 µs (review I5): the latest stored tick of the target groups,
    /// `latest`, lies after it (a damaged or future `series.last_ts`, or a clock set back), and a cover after the clock
    /// would also cover the broker's records to come. The repair goes on at the next pass.
    Capped { cover: Timestamp, latest: Timestamp },
    /// The writer's clock lies before records stored (integration security review I2: the service started before the
    /// clock was set, a dead RTC battery, or a clock set back past them): the open block of a target group holds a
    /// tick after it, or the group's sealed-until mark lies after it, so that a sealed block may hold ticks after it
    /// (integration follow-up review SR-04: the bound the writer refuses frames before); `latest` is the latest stored
    /// tick. Nothing is judged and no cover is kept: each
    /// pass looks again, and the first one whose clock lies after them sets the cover as at a start. A cover capped at
    /// that clock would have covered none of the stored records, and the done mark would have ended this version's
    /// repair for good.
    ClockBehind { latest: Timestamp },
    /// Waiting until every tick of the target groups before the cover is sealed.
    Waiting { cover: Timestamp },
    /// The dry run is done: what the repair will change, from the next maintenance pass.
    Planned { cover: Timestamp, plan: Counts },
    /// The dry run is done and the guard holds it ([`held`]): nothing changed, and the held mark with its counts
    /// (`<done key>/held`) keeps this version's repair from running again; a later build or a decision acts on it.
    Held { cover: Timestamp, plan: Counts },
    /// Done, the done mark committed (`cover` `None`: the store held no `rmsdk` sample); `peak_bytes`: the most
    /// memory one block took.
    Done {
        cover: Option<Timestamp>,
        plan: Counts,
        done: Counts,
        peak_bytes: u64,
    },
    /// Stopped by an error until the next start.
    Failed { error: String },
}

/// One unit of work: a UTC day of a target.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Unit {
    target: usize,
    day: Timestamp,
}

#[derive(Debug)]
enum Stage {
    /// The cover is read or set at the first pass.
    Start,
    /// Until every tick of the target groups before the cover is sealed.
    Wait,
    /// The dry run, at unit `at`.
    Plan { at: usize, plan: Counts },
    /// The dry run is done; the apply starts at the next pass.
    Planned { plan: Counts },
    /// The apply, at unit `at`.
    Apply {
        at: usize,
        plan: Counts,
        done: Counts,
    },
    /// Done, failed, or nothing to do.
    Finished,
}

/// The repair's state across the writer's maintenance passes.
#[derive(Debug)]
pub struct Repair {
    stage: Stage,
    cover: Option<Timestamp>,
    targets: Vec<Target>,
    /// The fields the store's samples of each target report (item 304, [`reported`]), read once before the dry run;
    /// the apply judges with the same sets.
    reported: Vec<Reported>,
    /// The judgement applied and the version the marks name ([`Judgement::CURRENT`]).
    judgement: Judgement,
    /// The days the dry run reads, then the days it found something to flag in, which the apply writes.
    units: Vec<Unit>,
    affected: Vec<Unit>,
    progress: Option<Progress>,
    peak_bytes: u64,
}

impl Default for Repair {
    fn default() -> Self {
        Repair::new()
    }
}

impl Repair {
    pub fn new() -> Repair {
        Repair::with(Judgement::CURRENT)
    }

    /// The repair of the judgement of `version`, `judge`: a test stands in the repair of an earlier build (0.2.850's,
    /// version 3) to repair a store before this build's repair runs on it (item 304).
    #[cfg(test)]
    pub(crate) fn of_judgement(
        version: u32,
        judge: fn(&rmsdk::Values, Reported) -> Verdict,
    ) -> Repair {
        Repair::with(Judgement { version, judge })
    }

    fn with(judgement: Judgement) -> Repair {
        Repair {
            stage: Stage::Start,
            cover: None,
            targets: Vec::new(),
            reported: Vec::new(),
            judgement,
            units: Vec::new(),
            affected: Vec::new(),
            progress: None,
            peak_bytes: 0,
        }
    }

    /// Where the repair stands (`None` before its first pass).
    pub fn progress(&self) -> Option<&Progress> {
        self.progress.as_ref()
    }

    /// Whether the repair has nothing left to do in this process (done, or stopped by an error).
    pub fn is_finished(&self) -> bool {
        matches!(self.stage, Stage::Finished)
    }

    /// Stops the repair until the next start, with the error that stopped it.
    pub fn fail(&mut self, error: String) {
        self.stage = Stage::Finished;
        self.progress = Some(Progress::Failed { error });
    }

    /// One maintenance pass of at most `budget` (and at least one day) at the writer's clock `now`: `unsealed` gives
    /// the first and the last tick of a group that are not sealed yet (the writer's open block). On an error the
    /// repair stays where it was; the caller decides whether it tries again ([`RepairError::is_disk_full`]) or stops
    /// ([`Repair::fail`]).
    pub fn pass(
        &mut self,
        conn: &Connection,
        now: Timestamp,
        budget: Duration,
        unsealed: impl Fn(GroupId) -> Option<(Timestamp, Timestamp)>,
    ) -> Result<(), RepairError> {
        let started = Instant::now();
        let version = self.judgement.version;
        loop {
            match &mut self.stage {
                Stage::Start => {
                    self.targets = targets(conn)?;
                    // The open block at the first pass holds the stage rows of the build before (the pass runs
                    // before the writer takes any frame): they are covered too.
                    let open = self
                        .targets
                        .iter()
                        .filter_map(|t| unsealed(t.group).map(|(_, last)| last))
                        .max();
                    let cover = match jobs::mark(conn, &key_of(version, "cover"))? {
                        Some(cover) => cover,
                        None => match latest_stored(conn)?.max(open) {
                            Some(latest) => {
                                let after =
                                    Timestamp::from_micros(latest.micros().saturating_add(1));
                                // Review I5: at most the writer's clock plus 1 µs, so that a stored tick after the
                                // clock (a damaged or future `last_ts`, a clock set back) does not cover the
                                // broker's records to come.
                                let ceiling =
                                    Timestamp::from_micros(now.micros().saturating_add(1));
                                // Integration security review I2: a clock behind records actually stored (a tick of
                                // the open block after it, or a sealed-until mark after it, SR-04; not a damaged
                                // `last_ts` alone) keeps no cover; the stage stays here and the next pass looks again.
                                if after > ceiling
                                    && (open.is_some_and(|last| last > now)
                                        || stored_after(conn, &self.targets, now)?)
                                {
                                    self.progress = Some(Progress::ClockBehind { latest });
                                    return Ok(());
                                }
                                let cover = after.min(ceiling);
                                jobs::set_mark(conn, &key_of(version, "cover"), cover)?;
                                if after > ceiling {
                                    // The host logs the cap (at Warn) before the next pass goes on.
                                    self.cover = Some(cover);
                                    self.stage = Stage::Wait;
                                    self.progress = Some(Progress::Capped { cover, latest });
                                    return Ok(());
                                }
                                cover
                            }
                            None => {
                                // Nothing stored from the source: nothing to repair, ever, with this judgement.
                                finish(conn, version, None, &Counts::default())?;
                                self.stage = Stage::Finished;
                                self.progress = Some(Progress::Done {
                                    cover: None,
                                    plan: Counts::default(),
                                    done: Counts::default(),
                                    peak_bytes: 0,
                                });
                                return Ok(());
                            }
                        },
                    };
                    self.cover = Some(cover);
                    self.stage = Stage::Wait;
                }
                Stage::Wait => {
                    let Some(cover) = self.cover else {
                        // Review I4: without a cover the stage would judge the broker's records too: nothing is
                        // judged, and the error stops the repair until the next start.
                        return Err(RepairError::NoCover);
                    };
                    if self
                        .targets
                        .iter()
                        .any(|t| unsealed(t.group).is_some_and(|(first, _)| first < cover))
                    {
                        self.progress = Some(Progress::Waiting { cover });
                        return Ok(());
                    }
                    self.units = units(conn, &self.targets, cover)?;
                    // Item 304 follow-up review L4: a dry run again after a kill during the apply judges with
                    // the sets of the dry run that decided to apply, kept with its planned mark.
                    let planned = jobs::mark(conn, &key_of(version, "planned"))?.is_some();
                    self.reported = Vec::with_capacity(self.targets.len());
                    for target in &self.targets {
                        let kept = if planned {
                            jobs::mark(conn, &reported_key(version, target))?
                                .and_then(|bits| u16::try_from(bits.micros()).ok())
                                .and_then(Reported::from_bits)
                        } else {
                            None
                        };
                        self.reported.push(match kept {
                            Some(set) => set,
                            None => reported(conn, target)?,
                        });
                    }
                    self.stage = Stage::Plan {
                        at: 0,
                        plan: Counts {
                            reported: self
                                .reported
                                .iter()
                                .fold(Reported::NONE, |all, r| all.union(*r)),
                            ..Counts::default()
                        },
                    };
                }
                Stage::Plan { at, plan } => {
                    let Some(cover) = self.cover else {
                        // Review I4: without a cover the stage would judge the broker's records too: nothing is
                        // judged, and the error stops the repair until the next start.
                        return Err(RepairError::NoCover);
                    };
                    let mut steps = 0u32;
                    while let Some(unit) = self.units.get(*at) {
                        if steps > 0 && started.elapsed() >= budget {
                            return Ok(());
                        }
                        let Some(target) = self.targets.get(unit.target) else {
                            break;
                        };
                        let judge = judge_of(self.judgement, &self.reported, unit.target);
                        let (counts, peak) = scan_day(conn, target, judge, unit.day, cover)?;
                        self.peak_bytes = self.peak_bytes.max(peak);
                        if counts.samples > 0 {
                            self.affected.push(*unit);
                        }
                        plan.add(&counts);
                        *at = at.saturating_add(1);
                        steps = steps.saturating_add(1);
                    }
                    let plan = *plan;
                    if plan.samples == 0 {
                        // Nothing to flag (an earlier run did it all, or the store holds no refused record).
                        finish(conn, version, Some(cover), &plan)?;
                        self.stage = Stage::Finished;
                        self.progress = Some(Progress::Done {
                            cover: Some(cover),
                            plan,
                            done: Counts::default(),
                            peak_bytes: self.peak_bytes,
                        });
                    } else if held(&plan)
                        && jobs::mark(conn, &key_of(version, "planned"))?.is_none()
                    {
                        // Review L1: too much of the store refused; the host logs the plan at Warn.
                        hold(conn, version, cover, &plan)?;
                        self.stage = Stage::Finished;
                        self.progress = Some(Progress::Held { cover, plan });
                    } else {
                        // Integration security review I3: the guard's decision to apply is kept before the apply
                        // starts, so that a dry run again after a kill during the apply applies too. Its refused
                        // share can rise meanwhile (raw retention removes older days, refused or not), and holding
                        // then would leave the store partly repaired under a held mark that says nothing changed.
                        plan_apply(conn, version, cover, &self.targets, &self.reported)?;
                        self.stage = Stage::Planned { plan };
                        self.progress = Some(Progress::Planned { cover, plan });
                    }
                    // The apply starts at the next pass, after the host logged the dry run.
                    return Ok(());
                }
                Stage::Planned { plan } => {
                    self.stage = Stage::Apply {
                        at: 0,
                        plan: *plan,
                        // Item 304 follow-up review I5: the done counts name the fields judged with, as the
                        // plan does (the done log line showed none).
                        done: Counts {
                            reported: plan.reported,
                            ..Counts::default()
                        },
                    };
                }
                Stage::Apply { at, plan, done } => {
                    let Some(cover) = self.cover else {
                        // Review I4: without a cover the stage would judge the broker's records too: nothing is
                        // judged, and the error stops the repair until the next start.
                        return Err(RepairError::NoCover);
                    };
                    let mut steps = 0u32;
                    while let Some(unit) = self.affected.get(*at) {
                        if steps > 0 && started.elapsed() >= budget {
                            return Ok(());
                        }
                        let Some(target) = self.targets.get(unit.target) else {
                            break;
                        };
                        let judge = judge_of(self.judgement, &self.reported, unit.target);
                        let (counts, peak) = apply_day(conn, target, judge, unit.day, cover)?;
                        self.peak_bytes = self.peak_bytes.max(peak);
                        done.add(&counts);
                        *at = at.saturating_add(1);
                        steps = steps.saturating_add(1);
                    }
                    let (plan, done) = (*plan, *done);
                    finish(conn, version, Some(cover), &done)?;
                    self.stage = Stage::Finished;
                    self.progress = Some(Progress::Done {
                        cover: Some(cover),
                        plan,
                        done,
                        peak_bytes: self.peak_bytes,
                    });
                    return Ok(());
                }
                Stage::Finished => return Ok(()),
            }
        }
    }
}

/// The latest committed tick of a stored `rmsdk` sample (`series.last_ts`), `None` when there is none.
fn latest_stored(conn: &Connection) -> Result<Option<Timestamp>, RepairError> {
    let mut latest: Option<Timestamp> = None;
    for e in catalogue::load(conn)?
        .into_iter()
        .filter(|e| e.source == SOURCE && Field::from_metric(&e.metric).is_some())
    {
        latest = latest.max(e.last_ts);
    }
    Ok(latest)
}

/// Whether the sealed ticks of a target group may lie after `now`: its sealed-until mark lies after it (integration
/// security review I2; integration follow-up review SR-04). Every tick before the mark is sealed, so a sealed block that
/// starts before the clock may hold ticks after it, and the writer refuses every frame before the mark
/// (`Writer::accept`): the repair waits as long as the writer does. Before, only a sealed block that starts after the
/// clock counted, and a clock inside the last sealed block (the newest ticks sealed before a stop) capped the cover
/// before the records after it.
fn stored_after(
    conn: &Connection,
    targets: &[Target],
    now: Timestamp,
) -> Result<bool, RepairError> {
    for t in targets {
        if crate::seal::sealed_until(conn, t.group)?.is_some_and(|mark| mark > now) {
            return Ok(true);
        }
    }
    Ok(false)
}

/// The fields that the store's samples of `target` report (item 304, DEC-220): each stored reading with a usable sample
/// other than 0 in a sealed chunk, before the cover or after it. Read from the chunk rows' minimum and maximum, which
/// leave the IMPLAUSIBLE samples out (as the seal does, and as the apply keeps them), so a value the collector flagged
/// (outside its range) or an earlier repair flagged (a record that was not readings) reports nothing; and a field
/// whose every stored sample is 0 (a CPU that does not support it) is not reported, so its zeros are dropped as
/// before, never refused.
fn reported(conn: &Connection, target: &Target) -> Result<Reported, RepairError> {
    let mut st = conn.prepare(
        "SELECT EXISTS (SELECT 1 FROM raw_chunk WHERE series = ?1 AND valid_count > 0 \
         AND (min_value <> 0 OR max_value <> 0))",
    )?;
    let mut out = Reported::NONE;
    for (series, field, _) in &target.series {
        if Reported::can_hold(*field) && st.query_row([i64::from(series.0)], |r| r.get(0))? {
            out = out.with(*field);
        }
    }
    Ok(out)
}

/// The `job_state` row that keeps, with the planned mark, the fields the store's samples of `target` reported to the
/// dry run that decided to apply (item 304 follow-up review L4; `done_until`: the bits, [`Reported::bits`]).
fn reported_key(version: u32, target: &Target) -> String {
    key_of(
        version,
        &format!("planned/reported/{}/{}", target.group.0, target.entity),
    )
}

/// Writes the planned mark (the guard's decision to apply, its cover) with the fields of each target the dry run
/// judged with, in one transaction (item 304 follow-up review L4): a dry run again after a kill during the apply
/// takes the same sets, whatever the samples read then (raw retention, a sample flagged meanwhile), so the apply and
/// its continuation judge alike.
fn plan_apply(
    conn: &Connection,
    version: u32,
    cover: Timestamp,
    targets: &[Target],
    reported: &[Reported],
) -> Result<(), RepairError> {
    let tx = rusqlite::Transaction::new_unchecked(conn, TransactionBehavior::Immediate)?;
    for (target, set) in targets.iter().zip(reported) {
        jobs::set_mark(
            &tx,
            &reported_key(version, target),
            Timestamp::from_micros(i64::from(set.bits())),
        )?;
    }
    jobs::set_mark(&tx, &key_of(version, "planned"), cover)?;
    tx.commit()?;
    Ok(())
}

/// Writes the done mark with the counts of what was changed, in one transaction.
fn finish(
    conn: &Connection,
    version: u32,
    cover: Option<Timestamp>,
    done: &Counts,
) -> Result<(), RepairError> {
    let tx = rusqlite::Transaction::new_unchecked(conn, TransactionBehavior::Immediate)?;
    let count = |n: u64| Timestamp::from_micros(i64::try_from(n).unwrap_or(i64::MAX));
    jobs::set_mark(&tx, &key_of(version, "refused"), count(done.refused()))?;
    jobs::set_mark(&tx, &key_of(version, "flagged"), count(done.samples))?;
    for (part, t) in [("first", done.first), ("last", done.last)] {
        if let Some(t) = t {
            jobs::set_mark(&tx, &key_of(version, part), t)?;
        }
    }
    jobs::set_mark(
        &tx,
        &done_key_of(version),
        cover.unwrap_or(Timestamp::from_micros(0)),
    )?;
    tx.commit()?;
    Ok(())
}

/// Writes the held mark (`<done key>/held`, its cover) with the counts of the plan the guard held (`.../held/judged`,
/// `.../held/refused`, `.../held/days_over_half`, `.../held/samples`), in one transaction, instead of the done mark.
fn hold(
    conn: &Connection,
    version: u32,
    cover: Timestamp,
    plan: &Counts,
) -> Result<(), RepairError> {
    let tx = rusqlite::Transaction::new_unchecked(conn, TransactionBehavior::Immediate)?;
    let count = |n: u64| Timestamp::from_micros(i64::try_from(n).unwrap_or(i64::MAX));
    for (part, n) in [
        ("held/judged", plan.judged),
        ("held/refused", plan.refused()),
        ("held/days_over_half", plan.days_over_half),
        ("held/samples", plan.samples),
    ] {
        jobs::set_mark(&tx, &key_of(version, part), count(n))?;
    }
    jobs::set_mark(&tx, &key_of(version, "held"), cover)?;
    tx.commit()?;
    Ok(())
}

/// The UTC days of each target with a sealed block that starts before the cover, in order.
fn units(
    conn: &Connection,
    targets: &[Target],
    cover: Timestamp,
) -> Result<Vec<Unit>, RepairError> {
    let mut out = Vec::new();
    let mut st = conn.prepare(
        "SELECT block_start FROM raw_ticks WHERE sample_group = ?1 AND block_start < ?2 ORDER BY block_start",
    )?;
    for (i, t) in targets.iter().enumerate() {
        let starts: Vec<i64> = st
            .query_map((i64::from(t.group.0), cover.micros()), |r| r.get(0))?
            .collect::<Result<_, _>>()?;
        let mut last: Option<Timestamp> = None;
        for s in starts {
            let day = day_start(Timestamp::from_micros(s));
            if last != Some(day) {
                out.push(Unit { target: i, day });
                last = Some(day);
            }
        }
    }
    Ok(out)
}

/// The sealed blocks of `group` in the UTC day `day` that start before the cover.
fn block_starts(
    conn: &Connection,
    group: GroupId,
    day: Timestamp,
    cover: Timestamp,
) -> rusqlite::Result<Vec<Timestamp>> {
    let end = day.micros().saturating_add(DAY_US).min(cover.micros());
    let mut st = conn.prepare(
        "SELECT block_start FROM raw_ticks WHERE sample_group = ?1 AND block_start >= ?2 AND block_start < ?3 \
         ORDER BY block_start",
    )?;
    st.query_map((i64::from(group.0), day.micros(), end), |r| {
        r.get(0).map(Timestamp::from_micros)
    })?
    .collect()
}

/// One sealed block of a target as the repair reads it.
struct Block {
    ticks: Vec<Timestamp>,
    /// The stored chunk of each series of the target, in the target's order (`None`: no chunk).
    blobs: Vec<Option<Vec<u8>>>,
}

/// Reads a block (`Ok(None)`: gone); `Err` with the reason for a row that does not decode, or whose blob is longer
/// than its kind's cap (refused unread, item 518, BC-3327).
fn read_block(
    conn: &Connection,
    target: &Target,
    start: Timestamp,
) -> Result<Result<Option<Block>, String>, RepairError> {
    let row: Option<(CappedBlob, i64)> = conn
        .query_row(
            concat!(
                "SELECT ",
                ticks_data!("data"),
                ", tick_count FROM raw_ticks WHERE sample_group = ?1 AND block_start = ?2"
            ),
            (i64::from(target.group.0), start.micros()),
            |r| {
                Ok((
                    crate::ticks::stored(r.get_ref(0)?).map(<[u8]>::to_vec),
                    r.get(1)?,
                ))
            },
        )
        .optional()?;
    let Some((ticks_blob, tick_count)) = row else {
        return Ok(Ok(None));
    };
    let decoded = ticks_blob
        .map_err(|e| e.to_string())
        .and_then(|b| decode_ticks(&b).map_err(|e| e.to_string()));
    let ticks = match decoded {
        Ok(t) => t,
        Err(e) => return Ok(Err(format!("ticks: {e}"))),
    };
    if i64::try_from(ticks.len()).ok() != Some(tick_count) {
        return Ok(Err(format!(
            "{} ticks for a row of {tick_count}",
            ticks.len()
        )));
    }
    let mut chunk = conn.prepare(concat!(
        "SELECT ",
        chunk_data!("data"),
        " FROM raw_chunk WHERE series = ?1 AND block_start = ?2"
    ))?;
    let mut blobs = Vec::with_capacity(target.series.len());
    for (series, _, _) in &target.series {
        let blob = chunk
            .query_row((i64::from(series.0), start.micros()), |r| {
                Ok(crate::chunk::stored(r.get_ref(0)?).map(<[u8]>::to_vec))
            })
            .optional()?;
        match blob.transpose() {
            Ok(blob) => blobs.push(blob),
            Err(e) => return Ok(Err(format!("chunk: {e}"))),
        }
    }
    Ok(Ok(Some(Block { ticks, blobs })))
}

/// The samples of a block to flag: per series of the target, one bit per tick of the block (bit `i % 64` of word
/// `i / 64`). One bit per sample keeps the plan of a day block of ten series at about 108 KB whatever it flags (a
/// list of tick indexes took 8 bytes per sample to flag: 6.9 MB when every record of the block is refused).
#[derive(Debug)]
struct Fix {
    bits: Vec<Vec<u64>>,
}

impl Fix {
    /// Nothing to flag, for `series` series of `ticks` ticks.
    fn new(series: usize, ticks: usize) -> Fix {
        Fix {
            bits: vec![vec![0; ticks.div_ceil(64)]; series],
        }
    }

    /// Marks the sample of series `series` at tick `tick`.
    fn set(&mut self, series: usize, tick: usize) {
        if let Some(word) = self
            .bits
            .get_mut(series)
            .and_then(|words| words.get_mut(tick / 64))
        {
            *word |= 1u64 << (tick % 64);
        }
    }

    /// Whether series `series` has a sample to flag.
    fn any(&self, series: usize) -> bool {
        self.bits
            .get(series)
            .is_some_and(|words| words.iter().any(|w| *w != 0))
    }

    /// The ticks to flag of series `series`, in order.
    fn ticks(&self, series: usize) -> impl Iterator<Item = usize> + '_ {
        self.bits.get(series).into_iter().flat_map(|words| {
            words.iter().enumerate().flat_map(|(w, word)| {
                (0..64usize)
                    .filter(move |b| word & (1u64 << b) != 0)
                    .map(move |b| w.saturating_mul(64).saturating_add(b))
            })
        })
    }

    /// The series with a sample to flag.
    fn series(&self) -> usize {
        (0..self.bits.len()).filter(|s| self.any(*s)).count()
    }

    /// The bytes it holds.
    fn bytes(&self) -> usize {
        self.bits
            .iter()
            .map(|words| words.capacity().saturating_mul(size_of::<u64>()))
            .fold(0usize, usize::saturating_add)
    }
}

/// Judges every record of a block before the cover (module documentation, Cover: the records at or after it are the
/// broker's), with `judge` (item 304: the fields the store's samples report): counts what the judgement refuses and drops into
/// `counts`, and returns the samples to flag and the bytes the block took; `Err` with the reason for a chunk that does
/// not decode or does not match the block. A record is judged on its stored values, flagged or not, so a record whose
/// 0 an earlier repair flagged as dropped is refused once its field is reported; its samples flagged already are
/// neither counted nor flagged again.
fn judge_block(
    target: &Target,
    judge: Judge,
    block: &Block,
    cover: Timestamp,
    counts: &mut Counts,
) -> Result<(Fix, u64), String> {
    let n = block.ticks.len();
    // Per series: the value of each tick (NaN: none; the store holds finite values only) and whether it is flagged
    // IMPLAUSIBLE already.
    let mut columns: Vec<(Vec<f64>, Vec<bool>)> = Vec::with_capacity(target.series.len());
    let mut decoded_bytes = 0usize;
    for ((_, _, resolution), blob) in target.series.iter().zip(&block.blobs) {
        let column = match blob {
            None => (vec![f64::NAN; n], vec![false; n]),
            Some(b) => {
                let samples = decode_chunk(b).map_err(|e| format!("chunk: {e}"))?;
                if samples.len() != n {
                    return Err(format!("{} samples for {n} ticks", samples.len()));
                }
                decoded_bytes =
                    decoded_bytes.max(samples.capacity().saturating_mul(size_of::<ChunkSample>()));
                samples
                    .iter()
                    .map(|s| {
                        (
                            s.value.map_or(f64::NAN, |q| resolution.dequantize(q)),
                            !s.flags.is_usable(),
                        )
                    })
                    .unzip()
            }
        };
        columns.push(column);
    }
    let mut fix = Fix::new(target.series.len(), n);
    let mut affected = false;
    // The ticks are in order: the records before the cover come first.
    for (i, tick) in block
        .ticks
        .iter()
        .enumerate()
        .take_while(|(_, t)| **t < cover)
    {
        let mut record = [None; rmsdk::COUNT];
        for ((_, field, _), (values, _)) in target.series.iter().zip(&columns) {
            if let (Some(slot), Some(v)) = (record.get_mut(field.index()), values.get(i))
                && !v.is_nan()
            {
                *slot = Some(*v);
            }
        }
        if record.iter().all(Option::is_none) {
            // No sample of a target series at this tick: no record.
            continue;
        }
        counts.judged = counts.judged.saturating_add(1);
        let verdict = judge.verdict(&record);
        let flag_if = |field: Field| match &verdict {
            Verdict::Refuse(_) => true,
            Verdict::Keep(dropped) => dropped.contains(field),
        };
        match &verdict {
            Verdict::Keep(dropped) if dropped.is_empty() => continue,
            Verdict::Keep(dropped) => {
                counts.dropped = counts
                    .dropped
                    .saturating_add(u64::try_from(dropped.fields().count()).unwrap_or(u64::MAX));
            }
            Verdict::Refuse(refusal) => counts.refusal(refusal),
        }
        counts.seen(*tick);
        affected = true;
        for (s, ((_, field, _), (values, flagged))) in
            target.series.iter().zip(&columns).enumerate()
        {
            let has_value = values.get(i).is_some_and(|v| !v.is_nan());
            let already = flagged.get(i).copied().unwrap_or(true);
            if has_value && !already && flag_if(*field) {
                fix.set(s, i);
                counts.samples = counts.samples.saturating_add(1);
            }
        }
    }
    if affected {
        counts.days = counts.days.saturating_add(1);
    }
    counts.chunks = counts
        .chunks
        .saturating_add(u64::try_from(fix.series()).unwrap_or(0));
    // Everything the judgement holds (review F6): the ticks, the blobs, the columns, one decoded chunk (while the
    // columns are built) and the samples to flag. The apply holds less: the columns are gone when it decodes and
    // encodes a chunk again.
    let tick_bytes = n.saturating_mul(size_of::<Timestamp>());
    let blob_bytes = block
        .blobs
        .iter()
        .flatten()
        .fold(0usize, |n, blob| n.saturating_add(blob.len()));
    let column_bytes = target
        .series
        .len()
        .saturating_mul(n)
        .saturating_mul(size_of::<f64>() + size_of::<bool>());
    let bytes = tick_bytes
        .saturating_add(blob_bytes)
        .saturating_add(column_bytes)
        .saturating_add(decoded_bytes)
        .saturating_add(fix.bytes());
    Ok((fix, u64::try_from(bytes).unwrap_or(u64::MAX)))
}

/// The dry run of one day of a target: what the repair would change (read only), and the most bytes a block took.
fn scan_day(
    conn: &Connection,
    target: &Target,
    judge: Judge,
    day: Timestamp,
    cover: Timestamp,
) -> Result<(Counts, u64), RepairError> {
    let mut counts = Counts::default();
    let mut day_counts = Counts::default();
    let mut peak = 0u64;
    for start in block_starts(conn, target.group, day, cover)? {
        let block = match read_block(conn, target, start)? {
            Ok(Some(b)) => b,
            Ok(None) => continue,
            Err(_) => {
                counts.corrupt_days = 1;
                return Ok((counts, peak));
            }
        };
        match judge_block(target, judge, &block, cover, &mut day_counts) {
            Ok((_, bytes)) => peak = peak.max(bytes),
            Err(_) => {
                counts.corrupt_days = 1;
                return Ok((counts, peak));
            }
        }
    }
    // A day counts once, however many blocks hold it.
    day_counts.days = day_counts.days.min(1);
    // Review L1: the share of the day's judged records that the judgement refuses, for the guard ([`held`]).
    day_counts.days_over_half =
        u64::from(day_counts.refused().saturating_mul(2) > day_counts.judged);
    counts.add(&day_counts);
    Ok((counts, peak))
}

/// Repairs one day of a target in one transaction: flags the samples of its blocks and writes the stored rollups of
/// the changed series again. Returns what it changed and the most bytes a block took; a day with a row that does not
/// decode is left as it is (counted).
fn apply_day(
    conn: &Connection,
    target: &Target,
    judge: Judge,
    day: Timestamp,
    cover: Timestamp,
) -> Result<(Counts, u64), RepairError> {
    // Before the transaction, whose later writes a page of the quarantine that does not read would refuse.
    let moved = crate::quarantine::holds_sealed_rows(
        conn,
        day,
        Timestamp::from_micros(day.micros().saturating_add(crate::rollup::DAY_US)),
    )?;
    let tx = rusqlite::Transaction::new_unchecked(conn, TransactionBehavior::Immediate)?;
    let mut counts = Counts::default();
    let mut peak = 0u64;
    let mut changed: BTreeSet<SeriesId> = BTreeSet::new();
    let skip = |mut counts: Counts| {
        counts.corrupt_days = 1;
        counts
    };
    for start in block_starts(&tx, target.group, day, cover)? {
        let block = match read_block(&tx, target, start)? {
            Ok(Some(b)) => b,
            Ok(None) => continue,
            Err(_) => return Ok((skip(Counts::default()), peak)),
        };
        let (fix, bytes) = match judge_block(target, judge, &block, cover, &mut counts) {
            Ok(f) => f,
            Err(_) => return Ok((skip(Counts::default()), peak)),
        };
        peak = peak.max(bytes);
        for (s, ((series, _, _), blob)) in target.series.iter().zip(&block.blobs).enumerate() {
            let Some(blob) = blob.as_ref().filter(|_| fix.any(s)) else {
                continue;
            };
            let Ok(mut samples) = decode_chunk(blob) else {
                return Ok((skip(Counts::default()), peak));
            };
            for i in fix.ticks(s) {
                if let Some(sample) = samples.get_mut(i) {
                    sample.flags = sample.flags.with(SampleFlags::IMPLAUSIBLE);
                }
            }
            // IMPLAUSIBLE samples stay in the blob but leave the count, minimum and maximum (R27-F03, as the seal).
            let (valid, min, max) = samples.iter().filter_map(ChunkSample::usable).fold(
                (0i64, None, None),
                |(n, lo, hi), v| {
                    (
                        n.saturating_add(1),
                        Some(lo.map_or(v, |l: i64| l.min(v))),
                        Some(hi.map_or(v, |h: i64| h.max(v))),
                    )
                },
            );
            let Ok(encoded) = encode_chunk(&samples) else {
                return Ok((skip(Counts::default()), peak));
            };
            // A new row id, one above the largest (module documentation, Flags): a reader that keeps what it computed
            // from a day's sealed rows checks them by their count and newest id. `None` only at the largest id
            // SQLite allows: the row keeps its own.
            let newest: i64 =
                tx.query_row("SELECT coalesce(max(id), 0) FROM raw_chunk", [], |r| {
                    r.get(0)
                })?;
            tx.execute(
                "UPDATE raw_chunk SET id = coalesce(?7, id), valid_count = ?3, min_value = ?4, max_value = ?5, \
                 data = ?6 WHERE series = ?1 AND block_start = ?2",
                (
                    i64::from(series.0),
                    start.micros(),
                    valid,
                    min,
                    max,
                    encoded,
                    newest.checked_add(1),
                ),
            )?;
            changed.insert(*series);
        }
    }
    for series in &changed {
        let stored: bool = tx.query_row(
            "SELECT EXISTS (SELECT 1 FROM rollup WHERE series = ?1 AND day = ?2)",
            (i64::from(series.0), day.micros()),
            |r| r.get(0),
        )?;
        if !stored {
            // Not rolled up yet: the daily job rolls the day up from the flagged samples.
            continue;
        }
        if jobs::roll_up_series_again(&tx, *series, day, moved)? {
            counts.rollups = counts.rollups.saturating_add(1);
        } else {
            counts.rollups_kept = counts.rollups_kept.saturating_add(1);
        }
    }
    counts.days = counts.days.min(1);
    failpoint::hit(failpoint::REPAIR_BEFORE_COMMIT);
    tx.commit()?;
    Ok((counts, peak))
}

#[cfg(test)]
#[path = "rmsdk_repair_tests.rs"]
mod tests;
