//! The relabel worker (RELABEL, DEC-153; docs/design/analytics.md §11.3): the thread `perfy-relabel` that runs
//! the relabel passes in the background.
//!
//! - A pass takes the pending blocks newest first ([`crate::relabel::plan_block`]); each rewrite is committed by the
//!   writer thread in one transaction (`FrameSender::relabel`). When none is left, the worker logs the pass, asks
//!   the Advice worker for a new evaluation and looks again every [`Options::idle_wait`] (the open block's older
//!   seconds become pending when they are sealed).
//! - Pacing ([`Pacer`]): below-normal priority, at most [`Budget::ms_per_s`] of busy time per second of wall time in
//!   steps of at most [`Budget::step_ms`], measured on the wall clock (an upper bound of the CPU time); paused while
//!   the live classifier labels a GAME or VR second, or a second LIMITED by memory, commit or the store's disk
//!   ([`LiveLoad`], for [`LOAD_WINDOW`] after it), and while the PC runs on battery; a host stop ends it between two
//!   steps.
//! - Read turns ([`Turn`], [`crate::read_turns`]): the relabel reads the store only while it holds its turn, which it
//!   gives back whenever it sleeps, pauses, waits for a commit or idles; while an Advice evaluation runs or waits it
//!   takes none, and a step ends at its next pacing point when an evaluation asks. So the two never read at the
//!   same time and their memory peaks do not add up.
//! - AGENTS.md §15: a block that cannot be planned (a row that does not decode, a panic of the classifier, caught
//!   per block) is logged and recorded as kept for the version, and the pass goes on; a block whose commit is refused
//!   for a reason that may last (a refused rewrite, a constraint, a damaged page) is failed the same way after
//!   [`REFUSALS`] refusals; a block whose commit fails for a full disk or a writer that does not answer stays pending
//!   for the next pass, and no block is planned while the writer reports a full disk. A block whose plans meet
//!   [`TRANSIENTS`] transient errors in a row is skipped until the process restarts, so the pass can end; the Advice
//!   Inputs line of the process counts the skipped blocks. Nothing here stops the online classifier, the writer, the
//!   samplers or the pipes.

use crate::read_turns::ReadTurns;
use crate::relabel::{Host, PlanError, PlanStats, Planned, plan_block, sealed, sealed_end};
use perfy_analyze::ClassifierConfig;
use perfy_analyze::label::State;
use perfy_analyze::pipeline::TickLabel;
use perfy_analyze::score::{ResourceId, ResourceKind};
use perfy_analyze::workload::Workload;
use perfy_model::identity::{EntityKey, SeriesDesc, SeriesId};
use perfy_model::inventory::Snapshot;
use perfy_model::log::Logger;
use perfy_model::time::Timestamp;
use perfy_store::relabel::{Applied, PendingBlock, Rewrite};
use perfy_store::writer_thread::{FrameSender, RelabelRefusal};
use std::collections::{HashMap, HashSet};
use std::path::{Component, Path, PathBuf, Prefix};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

/// A live second that pauses the relabel ([`LiveLoad::loads`]) does so for this long (the second, then 60 s of
/// calm).
pub const LOAD_WINDOW: Duration = Duration::from_secs(70);
/// One UTC day.
const DAY_US: i64 = 86_400 * 1_000_000;
/// How long the writer may take to commit a rewrite (a daily job can hold its queue for minutes).
const COMMIT_TIMEOUT: Duration = Duration::from_secs(300);
/// How long a series registration may take.
const REGISTER_TIMEOUT: Duration = Duration::from_secs(30);
/// How long the full-disk check may wait for the writer's counters.
const STATUS_TIMEOUT: Duration = Duration::from_secs(10);
/// A rewrite the store refuses this many times for a reason that may last records its block as failed (N3R-F05).
pub const REFUSALS: u32 = 3;
/// A block whose plans meet this many transient errors in a row is skipped until the process restarts (N3R-F19).
pub const TRANSIENTS: u32 = 3;
/// The longest single sleep, so that a stop is seen promptly.
const SLEEP_CHUNK: Duration = Duration::from_millis(100);
/// How often a pause condition is checked again.
const PAUSE_POLL: Duration = Duration::from_secs(1);
/// Errors logged per kind and pass, at most.
const LOG_LIMIT: u32 = 3;
/// How long the worker waits before it looks for older blocks again (the open block's older seconds become
/// pending when they are sealed, every 4 h).
pub const IDLE_WAIT: Duration = Duration::from_secs(600);

/// The live seconds that pause the relabel (DEC-153; N3R-F16 option C, accepted by the orchestrator from the
/// reviewer's recommendation on 2026-10-16): a GAME or
/// VR second, and a LIMITED second whose bottleneck the relabel competes for: memory (MEM), commit (COMMIT) or the
/// disk that holds the store. A LIMITED second of another resource (a build saturating the CPU) does not pause it:
/// the below-normal priority and the budget keep it behind. The latest such second is noted on the monotonic clock,
/// so a step of the system clock neither extends nor shortens the pause.
#[derive(Debug)]
pub struct LiveLoad {
    origin: Instant,
    /// Nanoseconds from `origin` to the latest loaded note, plus one (0: none yet).
    last: AtomicU64,
    /// The model of the disk that holds the store ([`store_disk_model`]; `None`: unknown, any disk counts).
    store_disk: Option<String>,
}

impl Default for LiveLoad {
    fn default() -> LiveLoad {
        LiveLoad::new(None)
    }
}

impl LiveLoad {
    pub fn new(store_disk: Option<String>) -> LiveLoad {
        LiveLoad {
            origin: Instant::now(),
            last: AtomicU64::new(0),
            store_disk,
        }
    }

    /// Whether `label` pauses the relabel; `bound` maps its resources to their entities (the engine's binding).
    pub fn loads(&self, label: &TickLabel, bound: &[(ResourceId, EntityKey)]) -> bool {
        if matches!(label.workload, Some(Workload::Game | Workload::Vr)) {
            return true;
        }
        if label.state != State::Limited {
            return false;
        }
        match label.dominant {
            Some(r) if matches!(r.kind, ResourceKind::Mem | ResourceKind::Commit) => true,
            Some(r) if r.kind == ResourceKind::Disk => {
                self.store_disk.as_deref().is_none_or(|store| {
                    bound
                        .iter()
                        .find(|(id, _)| *id == r)
                        .and_then(|(_, e)| perfy_analyze::mapper::disk_model(e))
                        .is_none_or(|model| model == store)
                })
            }
            _ => false,
        }
    }

    /// Notes a live label (the analytics thread, every second).
    pub fn note(&self, label: &TickLabel, bound: &[(ResourceId, EntityKey)]) {
        self.note_at(label, bound, Instant::now());
    }

    /// [`LiveLoad::note`] at `at`.
    pub fn note_at(&self, label: &TickLabel, bound: &[(ResourceId, EntityKey)], at: Instant) {
        if self.loads(label, bound) {
            let ns = u64::try_from(at.saturating_duration_since(self.origin).as_nanos())
                .unwrap_or(u64::MAX);
            self.last.fetch_max(ns.saturating_add(1), Ordering::Relaxed);
        }
    }

    /// Whether a loaded second was noted within [`LOAD_WINDOW`].
    pub fn loaded(&self) -> bool {
        self.loaded_at(Instant::now())
    }

    /// Whether a loaded second was noted within [`LOAD_WINDOW`] before `now`.
    pub fn loaded_at(&self, now: Instant) -> bool {
        let last = self.last.load(Ordering::Relaxed);
        last > 0
            && self
                .origin
                .checked_add(Duration::from_nanos(last.saturating_sub(1)))
                .is_some_and(|noted| now.saturating_duration_since(noted) <= LOAD_WINDOW)
    }
}

/// The model of the disk that holds `path` in an inventory snapshot: the disk `N` whose `disk.N.volumes` lists the
/// path's drive letter, by its `disk.N.model`. `None` when it cannot be told (a path without a drive letter, a
/// letter on no listed disk, no model): every DISK bottleneck then pauses the relabel.
pub fn store_disk_model(snapshot: &Snapshot, path: &Path) -> Option<String> {
    // A relative data directory (console host) is on the current directory's drive.
    let path = std::path::absolute(path).ok()?;
    let letter = match path.components().next()? {
        Component::Prefix(p) => match p.kind() {
            Prefix::Disk(l) | Prefix::VerbatimDisk(l) => l.to_ascii_uppercase(),
            _ => return None,
        },
        _ => return None,
    };
    let want = format!("{}:", char::from(letter));
    snapshot.items().iter().find_map(|item| {
        let disk = item.key.strip_prefix("disk.")?.strip_suffix(".volumes")?;
        item.value
            .split(' ')
            .any(|v| v.eq_ignore_ascii_case(&want))
            .then(|| snapshot.get(&format!("disk.{disk}.model")))
            .flatten()
            .map(str::to_owned)
    })
}

/// How much the relabel may work: at most `ms_per_s` of busy time per second of wall time, in steps of at most
/// `step_ms`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Budget {
    pub ms_per_s: u32,
    pub step_ms: u32,
}

/// DEC-153 [P]: 50 ms per second (5 % of one logical processor) in steps of 50 ms.
pub const BUDGET: Budget = Budget {
    ms_per_s: 50,
    step_ms: 50,
};

/// Why the relabel waits (`None`: it may work).
pub type PauseCheck<'a> = dyn Fn() -> Option<&'static str> + 'a;

/// The relabel thread's read turn ([`ReadTurns`]): taken before every read phase, given back while the thread
/// sleeps, pauses, waits for a commit or idles. Without turns (no Advice worker in the process) it is always free.
pub struct Turn {
    turns: Option<Arc<ReadTurns>>,
    held: bool,
}

impl Turn {
    pub fn new(turns: Option<Arc<ReadTurns>>) -> Turn {
        Turn { turns, held: false }
    }

    /// Takes the turn (waits while an Advice evaluation runs or waits); false once `stop` is set.
    pub fn take(&mut self, stop: &AtomicBool) -> bool {
        if stop.load(Ordering::Relaxed) {
            return false;
        }
        match &self.turns {
            Some(t) if !self.held => {
                self.held = t.take_relabel(stop);
                self.held
            }
            _ => true,
        }
    }

    pub fn release(&mut self) {
        if self.held {
            if let Some(t) = &self.turns {
                t.release_relabel();
            }
            self.held = false;
        }
    }

    /// Whether an Advice evaluation waits for the turn: the step ends at the next pacing point.
    fn wanted(&self) -> bool {
        self.turns.as_ref().is_some_and(|t| t.advice_waits())
    }
}

impl Drop for Turn {
    fn drop(&mut self) {
        self.release();
    }
}

/// Paces the work: after each step of `step_ms`, a sleep that keeps the busy time within the budget, then a wait
/// while a pause condition holds; false once `stop` is set. The read turn is given back for the sleep and the
/// pause and taken again before the next step; a step also ends early when an Advice evaluation asks for the turn.
pub struct Pacer<'a> {
    budget: Budget,
    stop: &'a AtomicBool,
    pause: &'a PauseCheck<'a>,
    turn: &'a mut Turn,
    step_started: Instant,
    /// Busy time (wall time of the steps, an upper bound of the CPU time).
    pub busy: Duration,
    /// Time slept for the budget and paused.
    pub slept: Duration,
}

impl<'a> Pacer<'a> {
    pub fn new(
        budget: Budget,
        stop: &'a AtomicBool,
        pause: &'a PauseCheck<'a>,
        turn: &'a mut Turn,
    ) -> Pacer<'a> {
        Pacer {
            budget,
            stop,
            pause,
            turn,
            step_started: Instant::now(),
            busy: Duration::ZERO,
            slept: Duration::ZERO,
        }
    }

    fn sleep(&mut self, mut d: Duration) -> bool {
        while !d.is_zero() {
            if self.stop.load(Ordering::Relaxed) {
                return false;
            }
            let chunk = d.min(SLEEP_CHUNK);
            std::thread::sleep(chunk);
            self.slept += chunk;
            d = d.saturating_sub(chunk);
        }
        !self.stop.load(Ordering::Relaxed)
    }

    /// Gives the read turn back, sleeps `d`, waits while a pause condition holds, then takes the turn again (after
    /// an Advice evaluation that asked for it); false once stopped. None of it is busy time.
    fn rest(&mut self, d: Duration) -> bool {
        self.turn.release();
        let mut ok = self.sleep(d);
        while ok && (self.pause)().is_some() {
            ok = self.sleep(PAUSE_POLL);
        }
        ok = ok && self.turn.take(self.stop);
        self.step_started = Instant::now();
        ok && !self.stop.load(Ordering::Relaxed)
    }

    /// Waits while a pause condition holds (the read turn given back meanwhile); false once stopped. The wait is
    /// not busy time.
    pub fn wait_while_paused(&mut self) -> bool {
        self.rest(Duration::ZERO)
    }

    /// Ends the step if it ran its time, or at once when an Advice evaluation waits for the read turn: sleeps for
    /// the budget, then waits while paused. False once stopped.
    pub fn pace(&mut self) -> bool {
        if self.stop.load(Ordering::Relaxed) {
            return false;
        }
        if !self.turn.wanted()
            && self.step_started.elapsed() < Duration::from_millis(u64::from(self.budget.step_ms))
        {
            return true;
        }
        self.end_step()
    }

    /// Ends the current step whatever its length: sleeps for the budget, then waits while paused.
    pub fn end_step(&mut self) -> bool {
        let worked = self.step_started.elapsed();
        self.busy += worked;
        // `self.relabel.busy` (N3R-F09): the own-cost card and doctor name the relabel when it runs.
        perfy_collect::providers::self_cost::note_relabel_busy(worked);
        let ms = self.budget.ms_per_s.clamp(1, 1000);
        let rest = worked.saturating_mul(1000 - ms) / ms;
        self.rest(rest)
    }
}

/// The writer thread as the worker uses it: [`FrameSender`] in the host; tests wrap it to refuse rewrites.
pub trait Committer: Send + Sync {
    /// Applies a rewrite in one transaction and waits for its commit.
    fn relabel(&self, rewrite: Rewrite) -> Result<Applied, RelabelRefusal>;
    /// Whether the writer reports a full disk (`WriterStatus::disk_full_since`); false when it does not answer.
    fn disk_full(&self) -> bool;
    /// Registers a series in the label group.
    fn register(&self, desc: &SeriesDesc) -> Result<SeriesId, String>;
}

impl Committer for FrameSender {
    fn relabel(&self, rewrite: Rewrite) -> Result<Applied, RelabelRefusal> {
        FrameSender::relabel(self, rewrite, COMMIT_TIMEOUT)
    }

    fn disk_full(&self) -> bool {
        self.status(STATUS_TIMEOUT)
            .is_ok_and(|s| s.disk_full_since.is_some())
    }

    fn register(&self, desc: &SeriesDesc) -> Result<SeriesId, String> {
        self.register_series(
            desc,
            perfy_collect::groups::LABEL_GROUP.id,
            REGISTER_TIMEOUT,
        )
    }
}

/// The planner's host on the worker thread: the pacer, and registration through the writer thread.
struct WorkerHost<'a, 'b> {
    pacer: &'a mut Pacer<'b>,
    sender: &'a dyn Committer,
}

impl Host for WorkerHost<'_, '_> {
    fn pace(&mut self) -> bool {
        self.pacer.pace()
    }

    fn register(&mut self, desc: &SeriesDesc) -> Result<SeriesId, String> {
        self.sender.register(desc)
    }
}

/// What the worker is doing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Phase {
    /// Nothing older to relabel (or not looked yet).
    #[default]
    Idle,
    Working,
    /// Waiting for a pause condition to end.
    Paused(&'static str),
}

/// Totals of the current or last pass.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Totals {
    /// Blocks rewritten.
    pub blocks: u64,
    pub relabelled: u64,
    pub kept: u64,
    /// Rewrites that found their block changed (compacted or deleted), and plans not ready yet.
    pub stale: u64,
    pub not_ready: u64,
    /// Blocks that could not be planned (recorded as kept).
    pub failed: u64,
    /// Plans that met a transient error (the block stays pending).
    pub transient: u64,
    /// Rewrites the store refused for a reason that may last (a block refused [`REFUSALS`] times is failed).
    pub refused: u64,
    /// Days whose stored rollups were kept (a sealed row of the day does not decode or is in quarantine, N3R-F18).
    pub rollups_kept: u64,
    /// Seconds the replays stepped (warm-ups and tails included).
    pub replayed: u64,
    /// Busy time of the planner.
    pub busy: Duration,
    /// Time the writer thread took to answer the rewrites (its transactions, and the commands queued before
    /// them), in all and the longest.
    pub commits: Duration,
    pub longest_commit: Duration,
}

/// The worker's state, for the log and the host.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Status {
    pub phase: Phase,
    pub totals: Totals,
    pub last_error: Option<String>,
}

/// What the worker needs.
pub struct Options {
    pub db: PathBuf,
    /// The writer thread (`Arc::new(store.sender())`).
    pub sender: Arc<dyn Committer>,
    /// The classifier configuration in use (the `[analytics]` app map).
    pub config: Arc<dyn Fn() -> ClassifierConfig + Send + Sync>,
    pub live: Arc<LiveLoad>,
    /// Whether the PC runs on battery.
    pub on_battery: Arc<dyn Fn() -> bool + Send + Sync>,
    pub log: Arc<Logger>,
    pub budget: Budget,
    /// The classifier version the stored labels are brought to (this build's).
    pub version: u32,
    /// Called when a pass ends (the Advice worker's trigger).
    pub on_pass_end: Option<Box<dyn Fn() + Send>>,
    /// How long the worker waits before it looks for older blocks again.
    pub idle_wait: Duration,
    /// The read turns shared with the Advice worker (`IpcServer::read_turns`): the relabel does not read while an
    /// Advice evaluation runs. `None` without an Advice worker.
    pub turns: Option<Arc<ReadTurns>>,
}

/// The relabel thread.
pub struct Worker {
    stop: Arc<AtomicBool>,
    status: Arc<Mutex<Status>>,
    thread: Option<JoinHandle<()>>,
}

impl Worker {
    /// Starts the thread `perfy-relabel`.
    pub fn spawn(options: Options) -> std::io::Result<Worker> {
        let stop = Arc::new(AtomicBool::new(false));
        let status = Arc::new(Mutex::new(Status::default()));
        let thread = {
            let stop = Arc::clone(&stop);
            let status = Arc::clone(&status);
            std::thread::Builder::new()
                .name("perfy-relabel".to_owned())
                .spawn(move || run(&options, &stop, &status))?
        };
        Ok(Worker {
            stop,
            status,
            thread: Some(thread),
        })
    }

    pub fn status(&self) -> Status {
        self.status.lock().map(|s| s.clone()).unwrap_or_default()
    }

    /// Stops the thread between two steps and waits for it at most `wait`; true when it has ended. A thread waiting
    /// for the writer's answer ends when the writer answers or stops (`FrameSender::relabel` is bounded), so the
    /// host's stop never waits for a long daily job.
    pub fn stop_within(&mut self, wait: Duration) -> bool {
        self.stop.store(true, Ordering::Relaxed);
        let deadline = Instant::now() + wait;
        while self.thread.as_ref().is_some_and(|t| !t.is_finished()) && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(10));
        }
        match self.thread.take() {
            Some(t) if t.is_finished() => {
                let _ = t.join();
                true
            }
            Some(t) => {
                // Left to end on its own (detached).
                drop(t);
                false
            }
            None => true,
        }
    }

    /// Stops the thread and waits for it (at most [`STOP_WAIT`]).
    pub fn stop(&mut self) {
        let _ = self.stop_within(STOP_WAIT);
    }
}

/// How long a stop waits for the thread (a step, a sleep chunk, or a commit the writer is applying).
pub const STOP_WAIT: Duration = Duration::from_secs(5);

impl Drop for Worker {
    fn drop(&mut self) {
        self.stop();
    }
}

fn set_status(status: &Mutex<Status>, f: impl FnOnce(&mut Status)) {
    if let Ok(mut s) = status.lock() {
        f(&mut s);
    }
}

/// Sleeps up to `d`, waking every [`SLEEP_CHUNK`] to see a stop; false once stopped.
fn wait(stop: &AtomicBool, d: Duration) -> bool {
    let deadline = Instant::now() + d;
    while Instant::now() < deadline {
        if stop.load(Ordering::Relaxed) {
            return false;
        }
        std::thread::sleep(SLEEP_CHUNK.min(deadline.saturating_duration_since(Instant::now())));
    }
    !stop.load(Ordering::Relaxed)
}

/// The pending blocks, newest first, and the end of the sealed data.
fn pending(db: &Path, version: u32) -> Result<(Vec<PendingBlock>, Option<Timestamp>), String> {
    let view = sealed(db)?;
    let Some(labels) = view.label_series().map_err(|e| e.to_string())? else {
        return Ok((Vec::new(), None));
    };
    let blocks = view
        .pending_relabel(&labels, version)
        .map_err(|e| e.to_string())?;
    Ok((blocks, sealed_end(&view, &labels)?))
}

/// The block a plan is about to read: its group and ticks row (`None`: gone meanwhile).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PlannedBlock {
    pub group: perfy_model::frame::GroupId,
    pub start: Timestamp,
    pub ticks_blob: Vec<u8>,
    /// The `label.version` series and its chunk blob in the block (N3R-F04).
    pub labels_read: (SeriesId, Option<Vec<u8>>),
}

/// Reads the block a plan is about to read.
fn planned_block(db: &Path, start: Timestamp) -> Result<Option<PlannedBlock>, String> {
    let view = sealed(db)?;
    let Some(labels) = view.label_series().map_err(|e| e.to_string())? else {
        return Ok(None);
    };
    let Some((ticks_blob, _)) = view
        .ticks_row(labels.group, start)
        .map_err(|e| e.to_string())?
    else {
        return Ok(None);
    };
    let version = view
        .label_chunk(labels.version, start)
        .map_err(|e| e.to_string())?;
    Ok(Some(PlannedBlock {
        group: labels.group,
        start,
        ticks_blob,
        labels_read: (labels.version, version),
    }))
}

/// Records the block a plan could not plan as kept for `version`, so that the next passes skip it. The rewrite holds
/// the ticks row the plan read: a block changed since (compacted, deleted) is `Stale` and stays pending (N3R-F01).
pub(crate) fn keep(
    sender: &dyn Committer,
    version: u32,
    block: &PlannedBlock,
) -> Result<Applied, RelabelRefusal> {
    let mut rewrite = Rewrite::new(block.group, block.start, block.ticks_blob.clone(), version);
    rewrite.kept_for = Some(version);
    rewrite.labels_read = Some(block.labels_read.clone());
    sender.relabel(rewrite)
}

/// What became of one block.
enum Outcome {
    Planned(Planned),
    /// The block's own rows do not decode, or the classifier panicked: recorded as kept.
    Failed(String),
    /// A read error, a registration timeout: the block stays pending (N3R-F01).
    Transient(String),
}

/// Plans one block within the pacer; a panic of the planner is caught here.
fn plan(o: &Options, pacer: &mut Pacer<'_>, start: Timestamp) -> Outcome {
    let cfg = (o.config)();
    let planned = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        if !pacer.wait_while_paused() {
            return Ok(Planned::Stopped);
        }
        let planned = {
            let mut host = WorkerHost {
                pacer: &mut *pacer,
                sender: &*o.sender,
            };
            plan_block(&o.db, start, o.version, &cfg, &mut host)
        };
        // The plan's last step, before the commit.
        if !pacer.end_step() {
            return Ok(Planned::Stopped);
        }
        planned
    }));
    match planned {
        Ok(Ok(p)) => Outcome::Planned(p),
        Ok(Err(PlanError::Block(e))) => Outcome::Failed(e),
        Ok(Err(PlanError::Transient(e))) => Outcome::Transient(e),
        Err(payload) => Outcome::Failed(format!(
            "the classifier panicked: {}",
            payload
                .downcast_ref::<&str>()
                .map(|s| (*s).to_owned())
                .or_else(|| payload.downcast_ref::<String>().cloned())
                .unwrap_or_else(|| "non-text panic".to_owned())
        )),
    }
}

fn run(o: &Options, stop: &AtomicBool, status: &Mutex<Status>) {
    // Background work: it waits behind every normal-priority thread (the samplers, the writer, the classifier).
    if let Err(e) = perfy_win::sched::below_normal_priority() {
        o.log.warn("relabel", &format!("priority not lowered: {e}"));
    }
    let pause_check = {
        let live = Arc::clone(&o.live);
        let battery = Arc::clone(&o.on_battery);
        move || -> Option<&'static str> {
            let why = if live.loaded() {
                Some(
                    "a game, a VR app, or memory, commit or the store's disk saturated in the last minute",
                )
            } else if battery() {
                Some("the PC runs on battery")
            } else {
                None
            };
            set_status(status, |s| {
                s.phase = why.map_or(Phase::Working, Phase::Paused);
            });
            why
        }
    };
    let mut in_pass = false;
    let mut logged = 0u32;
    // Blocks not ready, with the end of the sealed data when they were planned: not planned again before it moves.
    let mut not_ready: HashMap<i64, Option<Timestamp>> = HashMap::new();
    // Refusals and transient errors of each block, and the blocks skipped until the process restarts (N3R-F05,
    // N3R-F19).
    let mut per_block = PerBlock::default();
    // The days whose kept rollups were logged in this pass (N3R-F18).
    let mut kept_days: HashSet<i64> = HashSet::new();
    // Every read phase holds the read turn; it is given back while the thread waits (after an Advice evaluation).
    let mut turn = Turn::new(o.turns.clone());
    loop {
        if !turn.take(stop) {
            return;
        }
        let (blocks, sealed_to) = match pending(&o.db, o.version) {
            Ok(found) => found,
            Err(e) => {
                turn.release();
                if logged < LOG_LIMIT {
                    o.log
                        .warn("relabel", &format!("pending blocks not read: {e}"));
                    logged += 1;
                }
                set_status(status, |s| s.last_error = Some(e));
                if !wait(stop, o.idle_wait) {
                    return;
                }
                continue;
            }
        };
        // Only the blocks still listed: a block merged into its day block by compaction is gone, and waiting for it
        // would keep the pass from ending (N3R-F10).
        let listed: HashSet<i64> = blocks.iter().map(|b| b.start.micros()).collect();
        not_ready.retain(|start, _| listed.contains(start));
        per_block.retain(&listed);
        let blocks: Vec<PendingBlock> = blocks
            .into_iter()
            .filter(|b| {
                !per_block.given_up.contains(&b.start.micros())
                    && not_ready
                        .get(&b.start.micros())
                        .is_none_or(|at| *at != sealed_to)
            })
            .collect();
        if blocks.is_empty() {
            turn.release();
            if in_pass && not_ready.is_empty() {
                in_pass = false;
                end_pass(o, status);
            }
            set_status(status, |s| s.phase = Phase::Idle);
            if !wait(stop, o.idle_wait) {
                return;
            }
            continue;
        }
        if !in_pass {
            in_pass = true;
            logged = 0;
            set_status(status, |s| s.totals = Totals::default());
            kept_days.clear();
            o.log.info(
                "relabel",
                &format!(
                    "relabelling {} block(s) of stored labels to classifier version {}, newest first",
                    blocks.len(),
                    o.version
                ),
            );
        }
        let mut progressed = false;
        for block in blocks {
            if !turn.take(stop) {
                return;
            }
            // No plan while the disk is full: its rewrite would be refused (N3R-F05). The pass waits.
            if o.sender.disk_full() {
                set_status(status, |s| {
                    s.phase = Phase::Paused("the store's disk is full");
                    s.last_error = Some(RelabelRefusal::DiskFull.to_string());
                });
                break;
            }
            // The block as it is before the plan reads it: a failed plan records this one, not a block that replaced
            // it meanwhile (N3R-F01).
            let planned = match planned_block(&o.db, block.start) {
                Ok(Some(p)) => p,
                Ok(None) => {
                    progressed = true;
                    continue;
                }
                Err(e) => {
                    transient(o, status, block.start, &e, &mut logged, &mut per_block);
                    continue;
                }
            };
            let outcome = {
                let mut pacer = Pacer::new(o.budget, stop, &pause_check, &mut turn);
                let outcome = plan(o, &mut pacer, block.start);
                set_status(status, |s| s.totals.busy += pacer.busy);
                outcome
            };
            // The commit is the writer thread's work: no read phase of the relabel.
            turn.release();
            if !matches!(outcome, Outcome::Transient(_)) {
                per_block.transients.remove(&block.start.micros());
            }
            match outcome {
                Outcome::Planned(Planned::Rewrite(rewrite, stats)) => {
                    match commit(o, status, *rewrite, stats, &mut kept_days) {
                        Ok(done) => {
                            progressed |= done;
                            not_ready.remove(&block.start.micros());
                            per_block.refusals.remove(&block.start.micros());
                        }
                        Err(RelabelRefusal::Failed(e)) => {
                            // A refused rewrite, a constraint, a damaged page: the cause may last, so the block is
                            // failed after a few refusals and the pass goes on (N3R-F05).
                            let n = per_block.refusals.entry(block.start.micros()).or_insert(0);
                            *n = n.saturating_add(1);
                            let n = *n;
                            set_status(status, |s| {
                                s.totals.refused += 1;
                                s.last_error = Some(e.clone());
                            });
                            if n >= REFUSALS {
                                per_block.refusals.remove(&block.start.micros());
                                let why = format!("the store refused its rewrite {n} times: {e}");
                                if failed(o, status, &planned, &why) {
                                    per_block.give_up(block.start);
                                }
                                progressed = true;
                            } else if logged < LOG_LIMIT {
                                o.log.warn(
                                    "relabel",
                                    &format!(
                                        "block {} not written ({n} of {REFUSALS}): {e}",
                                        crate::format::utc(block.start)
                                    ),
                                );
                                logged += 1;
                            }
                        }
                        Err(e) => {
                            if logged < LOG_LIMIT {
                                o.log.warn(
                                    "relabel",
                                    &format!(
                                        "block {} not written: {e}",
                                        crate::format::utc(block.start)
                                    ),
                                );
                                logged += 1;
                            }
                            set_status(status, |s| s.last_error = Some(e.to_string()));
                            // A full disk or a writer that does not answer: the next pass tries again.
                            break;
                        }
                    }
                }
                Outcome::Planned(Planned::NotReady) => {
                    not_ready.insert(block.start.micros(), sealed_to);
                    set_status(status, |s| s.totals.not_ready += 1);
                }
                Outcome::Planned(Planned::Nothing) => {
                    not_ready.remove(&block.start.micros());
                }
                Outcome::Planned(Planned::Changed) => {
                    // Compacted or deleted meanwhile: the next listing has its new form.
                    set_status(status, |s| s.totals.stale += 1);
                    progressed = true;
                }
                Outcome::Planned(Planned::Stopped) => return,
                Outcome::Failed(e) => {
                    if failed(o, status, &planned, &e) {
                        per_block.give_up(block.start);
                    }
                    progressed = true;
                }
                Outcome::Transient(e) => {
                    transient(o, status, block.start, &e, &mut logged, &mut per_block);
                }
            }
            if stop.load(Ordering::Relaxed) {
                return;
            }
        }
        turn.release();
        if !progressed && !wait(stop, o.idle_wait) {
            return;
        }
    }
}

/// Commits a rewrite; true when the block was rewritten.
fn commit(
    o: &Options,
    status: &Mutex<Status>,
    rewrite: Rewrite,
    stats: PlanStats,
    kept_days: &mut HashSet<i64>,
) -> Result<bool, RelabelRefusal> {
    let start = rewrite.start;
    let asked = Instant::now();
    let answer = o.sender.relabel(rewrite);
    let took = asked.elapsed();
    set_status(status, |s| {
        s.totals.commits += took;
        s.totals.longest_commit = s.totals.longest_commit.max(took);
    });
    match answer? {
        Applied::Done { rollups_kept, .. } => {
            // N3R-F18: a day that keeps its rollups is logged once per pass.
            let day = start.micros().div_euclid(DAY_US).saturating_mul(DAY_US);
            let first = rollups_kept && kept_days.insert(day);
            if first {
                o.log.warn(
                    "relabel",
                    &format!(
                        "the day of block {} keeps its stored rollups: one of its sealed rows does not decode or is in \
                         quarantine, so its labels and its rollups differ for the relabelled seconds",
                        crate::format::utc(start)
                    ),
                );
            }
            set_status(status, |s| {
                s.totals.blocks += 1;
                s.totals.relabelled += stats.relabelled;
                s.totals.kept += stats.kept;
                s.totals.replayed += stats.replayed;
                s.totals.rollups_kept += u64::from(first);
            });
            Ok(true)
        }
        Applied::Stale => {
            set_status(status, |s| s.totals.stale += 1);
            Ok(true)
        }
    }
}

/// The relabel part of the console host's status line: nothing while idle.
pub fn status_text(status: &Status) -> String {
    match status.phase {
        Phase::Idle => String::new(),
        Phase::Working => format!(
            " | relabel: {} block(s), {} s done",
            status.totals.blocks, status.totals.relabelled
        ),
        Phase::Paused(why) => format!(" | relabel paused: {why}"),
    }
}

/// The line of a pass's totals (the log, and the console host's status while a pass runs).
pub fn totals_text(version: u32, totals: &Totals) -> String {
    format!(
        "relabel to classifier version {version}: {} block(s), {} s relabelled, {} s kept (no stored measurements), \
         {} block(s) failed, {} transient error(s), {} rewrite(s) refused, {} day(s) kept their rollups, {} changed \
         meanwhile, {} waiting for a seal; {} s replayed in {:.1} s busy; commits {:.1} s, the longest {} ms",
        totals.blocks,
        totals.relabelled,
        totals.kept,
        totals.failed,
        totals.transient,
        totals.refused,
        totals.rollups_kept,
        totals.stale,
        totals.not_ready,
        totals.replayed,
        totals.busy.as_secs_f64(),
        totals.commits.as_secs_f64(),
        totals.longest_commit.as_millis()
    )
}

/// The end of a pass: logged, and the Advice worker asked for a new evaluation.
fn end_pass(o: &Options, status: &Mutex<Status>) {
    let totals = status.lock().map(|s| s.totals).unwrap_or_default();
    o.log.info(
        "relabel",
        &format!("{}; done", totals_text(o.version, &totals)),
    );
    if let Some(f) = &o.on_pass_end {
        f();
    }
}

/// A block that cannot be planned or whose rewrite the store refuses: logged, recorded as kept for the version so that
/// the relabel goes on. True when the store refused that record too for a reason that may last: the caller then skips
/// the block until the process restarts.
fn failed(o: &Options, status: &Mutex<Status>, block: &PlannedBlock, e: &str) -> bool {
    let at = crate::format::utc(block.start);
    o.log
        .warn("relabel", &format!("block {at} keeps its labels: {e}"));
    set_status(status, |s| {
        s.totals.failed += 1;
        s.last_error = Some(e.to_owned());
    });
    match keep(&*o.sender, o.version, block) {
        Ok(Applied::Done { .. }) => false,
        Ok(Applied::Stale) => {
            o.log.info(
                "relabel",
                &format!("block {at} changed since it was planned: it stays pending"),
            );
            false
        }
        Err(e) => {
            o.log
                .warn("relabel", &format!("block {at} not recorded as kept: {e}"));
            matches!(e, RelabelRefusal::Failed(_))
        }
    }
}

/// What the worker keeps per block while the block is listed: the errors in a row, and the blocks it skips until
/// the process restarts.
#[derive(Default)]
struct PerBlock {
    /// Refusals of each block's rewrite (N3R-F05).
    refusals: HashMap<i64, u32>,
    /// Transient planning errors of each block in a row (N3R-F19).
    transients: HashMap<i64, u32>,
    /// Blocks skipped until the process restarts: their kept record was refused, or their plans kept meeting
    /// transient errors. The Advice Inputs line of this process counts them.
    given_up: HashSet<i64>,
}

impl PerBlock {
    /// Keeps only the blocks still listed.
    fn retain(&mut self, listed: &HashSet<i64>) {
        self.refusals.retain(|start, _| listed.contains(start));
        self.transients.retain(|start, _| listed.contains(start));
        self.given_up.retain(|start| listed.contains(start));
        crate::relabel::set_skipped_blocks(self.given_up.len());
    }

    fn give_up(&mut self, start: Timestamp) {
        self.given_up.insert(start.micros());
        crate::relabel::set_skipped_blocks(self.given_up.len());
    }
}

/// A plan that met a transient error: logged (a few times per pass) and counted; the block stays pending and the
/// next pass plans it again (N3R-F01). After [`TRANSIENTS`] in a row the block is skipped until the process restarts,
/// so that a lasting cause classed as transient (a damaged page of an input, a refused registration) lets the pass
/// end (N3R-F19).
fn transient(
    o: &Options,
    status: &Mutex<Status>,
    start: Timestamp,
    e: &str,
    logged: &mut u32,
    per_block: &mut PerBlock,
) {
    let n = per_block.transients.entry(start.micros()).or_insert(0);
    *n = n.saturating_add(1);
    let n = *n;
    if n >= TRANSIENTS {
        per_block.transients.remove(&start.micros());
        per_block.give_up(start);
        o.log.warn(
            "relabel",
            &format!(
                "block {} skipped until the service restarts: {n} transient errors in a row, the last: {e}",
                crate::format::utc(start)
            ),
        );
    } else if *logged < LOG_LIMIT {
        o.log.warn(
            "relabel",
            &format!(
                "block {} not planned now, tried again in the next pass: {e}",
                crate::format::utc(start)
            ),
        );
        *logged += 1;
    }
    set_status(status, |s| {
        s.totals.transient += 1;
        s.last_error = Some(e.to_owned());
    });
}

#[cfg(test)]
#[path = "relabel_worker_tests.rs"]
mod tests;
