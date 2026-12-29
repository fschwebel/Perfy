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
//!   gives back whenever it sleeps, pauses, waits for a commit or for the full-disk check, or idles; while an Advice
//!   evaluation or an Explain (item 572) runs or waits it takes none, and a step ends at its next pacing point when one
//!   asks. So they never read at the same time and their memory peaks do not add up.
//! - Progress ([`Progress`], RELABEL-PROGRESS, DEC-170): the stored label seconds done and left over the whole
//!   store, from each listing, the blocks settled since and the ticks the current plan has replayed, and why it does
//!   not progress ([`Status::pause`]); every change is published to the self-cost series `self.relabel.*`.
//! - AGENTS.md §15: a block that cannot be planned (a row that does not decode or is longer than its size cap, item
//!   518; a panic of the classifier, caught per block) is logged and recorded as kept for the version, and the pass
//!   goes on; a block whose commit is refused for a reason that may last (a refused rewrite, a constraint, a damaged
//!   page) is failed the same way after [`REFUSALS`] refusals; a block whose commit fails for a full disk or a writer
//!   that does not answer stays pending for the next pass, and no block is planned while the writer reports a full
//!   disk. A block whose plans meet [`TRANSIENTS`] transient errors in a row is skipped until the process restarts, so
//!   the pass can end, and so at once is a block that cannot be recorded as kept (the store refuses the record, or
//!   its ticks row is longer than its size cap); the Advice Inputs line of the process counts the skipped blocks.
//!   Nothing here stops the online classifier, the writer, the samplers or the pipes.

use crate::read_turns::ReadTurns;
use crate::relabel::{
    Host, OpenRows, PlanError, PlanStats, Planned, plan_block, sealed, sealed_end,
};
use perfy_analyze::ClassifierConfig;
use perfy_analyze::label::State;
use perfy_analyze::pipeline::TickLabel;
use perfy_analyze::score::{ResourceId, ResourceKind};
use perfy_analyze::workload::Workload;
use perfy_collect::providers::self_cost::{RelabelNote, RelabelPause};
use perfy_model::identity::{EntityKey, SeriesDesc, SeriesId};
use perfy_model::inventory::Snapshot;
use perfy_model::log::Logger;
use perfy_model::time::Timestamp;
use perfy_store::kept_blocks::DecodedBlocks;
use perfy_store::relabel::{Applied, ChunkRead, PendingBlock, Rewrite};
use perfy_store::writer_thread::{FrameSender, QUEUE_FULL, RelabelRefusal};
use std::collections::{HashMap, HashSet};
use std::path::{Component, Path, PathBuf, Prefix};
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU64, Ordering};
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
/// How long a series registration may take, the wait for room in the writer's queue included.
const REGISTER_TIMEOUT: Duration = Duration::from_secs(30);
/// How long the full-disk check may wait for the writer's counters, the wait for room in its queue included.
const STATUS_TIMEOUT: Duration = Duration::from_secs(10);
/// How long a plan waits for the writer to commit the rows the online classifier ended ([`Host::open_rows`]), the
/// wait for room in its queue included: as long as a registration.
const FLUSH_TIMEOUT: Duration = REGISTER_TIMEOUT;
/// How often a request to the writer (the flush, the full-disk check, a registration) is asked again while its queue
/// is full ([`ask_within`]).
const QUEUE_RETRY: Duration = Duration::from_millis(100);
/// A rewrite the store refuses this many times for a reason that may last records its block as failed (N3R-F05).
pub const REFUSALS: u32 = 3;
/// A block whose plans meet this many transient errors in a row is skipped until the process restarts (N3R-F19).
pub const TRANSIENTS: u32 = 3;
/// The most wall time one step counts as busy time [P]. A step is the planning work between two pacing points
/// (about [`Budget::step_ms`]); one longer than this spans a sleep of the PC, since `Instant` counts the time slept
/// (QPC; LE-01, BC-2680). Counted whole, a night's sleep would become busy time in `self.relabel.busy` and a rest
/// of 19 nights at [`BUDGET`].
pub const STEP_COUNTED_MAX: Duration = Duration::from_secs(10);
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
/// so a step of the system clock neither extends nor shortens the pause. The latest second of each kind (a game, a
/// VR app, a LIMITED second) is kept apart, so the pause says which one holds it (RELABEL-PROGRESS, DEC-170).
#[derive(Debug)]
pub struct LiveLoad {
    origin: Instant,
    /// Nanoseconds from `origin` to the latest loaded note of each kind (game, VR, LIMITED), plus one (0: none
    /// yet).
    game: AtomicU64,
    vr: AtomicU64,
    limited: AtomicU64,
    /// The model of the disk that holds the store ([`store_disk_model`]; `None`: unknown, any disk counts).
    store_disk: Option<String>,
    /// The rows the online classifier holds open (item 626's second review, BC-3850; [`OpenRows`]): the earliest start
    /// of an open episode and the start of the open session, in µs ([`NONE_OPEN`]: none). Two atomics: the analytics
    /// thread never waits for the relabel.
    open: [AtomicI64; 2],
    /// The analysed group's last stored tick when the process started, in µs ([`stored_floor`]; `i64::MIN`: none): an
    /// open row that starts at or before it is not on the stored timeline and does not count ([`LiveLoad::open_rows`]).
    floor: i64,
}

/// [`LiveLoad`]'s mark of a table without an open row.
const NONE_OPEN: i64 = i64::MAX;

/// The analysed group's last stored tick as the process starts, read from its writer before the writer thread starts
/// ([`LiveLoad::with_floor`]): the later of its last tick in the open block and the last microsecond before its
/// sealed-until mark. The writer refuses every tick at or before it (`Writer::accept`), so the online classifier's rows
/// that start there began on ticks that are not stored: the wall clock was behind the stored records when the process
/// started (a reset CMOS clock before Windows Time corrects it, a date set back; item 626's fourth review, BC-3861).
/// A mark that cannot be read gives the latest time, so that no open row counts: the relabel then reads only the
/// stored rows, as it did before the open rows were noted (BC-3850).
pub fn stored_floor(writer: &perfy_store::writer::Writer) -> Timestamp {
    let open = writer
        .block()
        .tick_range(crate::analytics::ANALYSED_GROUP)
        .map_or(i64::MIN, |(_, last)| last.micros());
    let sealed = match perfy_store::seal::sealed_until(
        writer.connection(),
        crate::analytics::ANALYSED_GROUP,
    ) {
        Ok(mark) => mark.map_or(i64::MIN, |s| s.micros().saturating_sub(1)),
        Err(_) => i64::MAX,
    };
    Timestamp::from_micros(open.max(sealed))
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
            game: AtomicU64::new(0),
            vr: AtomicU64::new(0),
            limited: AtomicU64::new(0),
            store_disk,
            open: [AtomicI64::new(NONE_OPEN), AtomicI64::new(NONE_OPEN)],
            floor: i64::MIN,
        }
    }

    /// With the analysed group's last stored tick when the process started ([`stored_floor`]): an open row noted with
    /// a start at or before it does not count ([`LiveLoad::open_rows`]).
    #[must_use]
    pub fn with_floor(self, floor: Timestamp) -> LiveLoad {
        LiveLoad {
            floor: floor.micros(),
            ..self
        }
    }

    /// Notes the rows the online classifier holds open (the analytics thread, after each message, once the rows it
    /// ended have been handed to the writer's queue: a plan that reads this note and then has the writer commit reads
    /// each live row, as stored or as open; [`crate::relabel::Host::open_rows`]).
    pub fn note_open(&self, open: OpenRows) {
        for (slot, start) in self.open.iter().zip([open.episode, open.session]) {
            slot.store(
                start.map_or(NONE_OPEN, Timestamp::micros),
                Ordering::Release,
            );
        }
    }

    /// Notes the starts of the rows the online classifier holds open (the analytics thread, as [`LiveLoad::note_open`]):
    /// the earliest of `episodes` that starts after the floor ([`LiveLoad::with_floor`]), and `session` when it does.
    /// The floor is applied before the earliest is taken: an episode held open from before the stored data does not
    /// hide one opened after it on ticks the writer stored (item 626's fifth review, 626-robustness-1, BC-3861).
    pub fn note_open_starts(
        &self,
        episodes: impl IntoIterator<Item = Timestamp>,
        session: Option<Timestamp>,
    ) {
        let after = |s: &Timestamp| s.micros() > self.floor;
        self.note_open(OpenRows {
            episode: episodes.into_iter().filter(after).min(),
            session: session.filter(after),
        });
    }

    /// The rows the online classifier held open at its latest note ([`LiveLoad::note_open`]; none before the first),
    /// those that start after the floor ([`LiveLoad::with_floor`]) only: a row that starts at or before the stored data
    /// the process started with is in no stored second, and counted across every gap after its start it hid the
    /// stops and engine restarts of the stored runs (item 626's fourth review, BC-3861).
    pub fn open_rows(&self) -> OpenRows {
        let [episode, session] = self.open.each_ref().map(|slot| {
            Some(slot.load(Ordering::Acquire))
                .filter(|s| *s != NONE_OPEN && *s > self.floor)
                .map(Timestamp::from_micros)
        });
        OpenRows { episode, session }
    }

    /// Why `label` pauses the relabel: [`RelabelPause::Game`], [`RelabelPause::Vr`] or [`RelabelPause::Limited`]
    /// (`None`: it does not); `bound` maps its resources to their entities (the engine's binding).
    pub fn load(
        &self,
        label: &TickLabel,
        bound: &[(ResourceId, EntityKey)],
    ) -> Option<RelabelPause> {
        match label.workload {
            Some(Workload::Game) => return Some(RelabelPause::Game),
            Some(Workload::Vr) => return Some(RelabelPause::Vr),
            _ => {}
        }
        if label.state != State::Limited {
            return None;
        }
        let competes = match label.dominant {
            Some(r) if matches!(r.kind, ResourceKind::Mem | ResourceKind::Commit) => true,
            Some(r) if r.kind == ResourceKind::Disk => {
                self.store_disk.as_deref().is_none_or(|store| {
                    bound
                        .iter()
                        .find(|(id, _)| *id == r)
                        .and_then(|(_, e)| perfy_analyze::mapper::disk_model(e))
                        // BC-2952: the inventory's model keeps the whitespace runs the key collapses.
                        .is_none_or(|model| perfy_analyze::mapper::same_disk_model(store, &model))
                })
            }
            _ => false,
        };
        competes.then_some(RelabelPause::Limited)
    }

    /// The note of a kind of load.
    fn slot(&self, kind: RelabelPause) -> Option<&AtomicU64> {
        match kind {
            RelabelPause::Game => Some(&self.game),
            RelabelPause::Vr => Some(&self.vr),
            RelabelPause::Limited => Some(&self.limited),
            _ => None,
        }
    }

    /// Notes a live label (the analytics thread, every second).
    pub fn note(&self, label: &TickLabel, bound: &[(ResourceId, EntityKey)]) {
        self.note_at(label, bound, Instant::now());
    }

    /// [`LiveLoad::note`] at `at`.
    pub fn note_at(&self, label: &TickLabel, bound: &[(ResourceId, EntityKey)], at: Instant) {
        if let Some(slot) = self.load(label, bound).and_then(|k| self.slot(k)) {
            let ns = u64::try_from(at.saturating_duration_since(self.origin).as_nanos())
                .unwrap_or(u64::MAX);
            slot.fetch_max(ns.saturating_add(1), Ordering::Relaxed);
        }
    }

    /// Why the relabel pauses: the kind of the loaded seconds noted within [`LOAD_WINDOW`], a game before a VR app
    /// before a LIMITED second (`None`: none).
    pub fn pause(&self) -> Option<RelabelPause> {
        self.pause_at(Instant::now())
    }

    /// [`LiveLoad::pause`] at `now`.
    pub fn pause_at(&self, now: Instant) -> Option<RelabelPause> {
        [RelabelPause::Game, RelabelPause::Vr, RelabelPause::Limited]
            .into_iter()
            .find(|k| {
                self.slot(*k).is_some_and(|slot| {
                    let last = slot.load(Ordering::Relaxed);
                    last > 0
                        && self
                            .origin
                            .checked_add(Duration::from_nanos(last.saturating_sub(1)))
                            .is_some_and(|noted| {
                                now.saturating_duration_since(noted) <= LOAD_WINDOW
                            })
                })
            })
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
pub type PauseCheck<'a> = dyn Fn() -> Option<RelabelPause> + 'a;

/// The words of a pause, for the log and the console host's status line.
pub fn pause_text(pause: RelabelPause) -> &'static str {
    match pause {
        RelabelPause::None => "it runs",
        RelabelPause::Game => "a game ran in the last minute",
        RelabelPause::Vr => "a VR app ran in the last minute",
        RelabelPause::Limited => {
            "memory, commit or the store's disk was saturated in the last minute"
        }
        RelabelPause::Battery => "the PC runs on battery",
        RelabelPause::DiskFull => "the store's disk is full",
        RelabelPause::Waiting => "the blocks left wait for newer data to be sealed or for a retry",
    }
}

/// The relabel thread's read turn ([`ReadTurns`]): taken before every read phase, given back while the thread
/// sleeps, pauses, waits for a commit or idles. Without turns (no pipe server in the process) it is always free.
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

    /// Whether an Advice evaluation or an Explain waits for the turn: the step ends at the next pacing point.
    fn wanted(&self) -> bool {
        self.turns.as_ref().is_some_and(|t| t.evaluation_waits())
    }

    /// Leaves the plan's kept blocks with the turns before the turn is given back ([`ReadTurns::park`]): an
    /// evaluation that takes the turn frees them (item 563). Without turns they stay in `kept`.
    fn park(&mut self, kept: &mut Option<DecodedBlocks>) {
        if let Some(t) = &self.turns {
            t.park(kept.take());
        }
    }

    /// Takes back what [`Turn::park`] left: `None` when an evaluation freed it.
    fn unpark(&mut self, kept: &mut Option<DecodedBlocks>) {
        if let Some(t) = &self.turns {
            *kept = t.unpark();
        }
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

    /// Sleeps `d`, or until a stop ([`park_until`]); false once stopped. The time waited counts as slept.
    fn sleep(&mut self, d: Duration) -> bool {
        let start = Instant::now();
        let ok = park_until(self.stop, start.checked_add(d));
        self.slept += start.elapsed().min(d);
        ok
    }

    /// Gives the read turn back, sleeps `d`, waits while a pause condition holds, then takes the turn again (after
    /// an Advice evaluation that asked for it); false once stopped. None of it is busy time. The plan's kept blocks
    /// (`kept`) are left with the turns meanwhile: an evaluation that takes the turn frees them, setting `None`
    /// (item 563).
    fn rest(&mut self, d: Duration, kept: &mut Option<DecodedBlocks>) -> bool {
        self.turn.park(kept);
        self.turn.release();
        let mut ok = self.sleep(d);
        while ok && (self.pause)().is_some() {
            ok = self.sleep(PAUSE_POLL);
        }
        ok = ok && self.turn.take(self.stop);
        self.turn.unpark(kept);
        self.step_started = Instant::now();
        ok && !self.stop.load(Ordering::Relaxed)
    }

    /// Waits while a pause condition holds (the read turn given back meanwhile); false once stopped. The wait is
    /// not busy time.
    pub fn wait_while_paused(&mut self) -> bool {
        self.rest(Duration::ZERO, &mut None)
    }

    /// Ends the step if it ran its time, or at once when an Advice evaluation waits for the read turn: sleeps for
    /// the budget, then waits while paused. False once stopped.
    pub fn pace(&mut self) -> bool {
        self.pace_keeping(&mut None)
    }

    /// [`Pacer::pace`] with the plan's kept blocks, which an evaluation that takes the turn while the step rests
    /// frees (`None` afterwards; item 563).
    pub fn pace_keeping(&mut self, kept: &mut Option<DecodedBlocks>) -> bool {
        if self.stop.load(Ordering::Relaxed) {
            return false;
        }
        if !self.turn.wanted()
            && self.step_started.elapsed() < Duration::from_millis(u64::from(self.budget.step_ms))
        {
            return true;
        }
        self.end_step_keeping(kept)
    }

    /// Gives the read turn back while `wait` waits for the writer thread (the writer's work is no read phase of the
    /// relabel; read_turns.rs), then takes it again, after an Advice evaluation or an Explain that asked meanwhile;
    /// `None` once stopped. The wait is not busy time. Called only between read views (no view open, no kept
    /// blocks).
    fn without_turn<T>(&mut self, wait: impl FnOnce(&AtomicBool) -> T) -> Option<T> {
        self.turn.release();
        let out = wait(self.stop);
        let taken = self.turn.take(self.stop);
        self.step_started = Instant::now();
        (taken && !self.stop.load(Ordering::Relaxed)).then_some(out)
    }

    /// Ends the current step whatever its length: sleeps for the budget, then waits while paused.
    pub fn end_step(&mut self) -> bool {
        self.end_step_keeping(&mut None)
    }

    fn end_step_keeping(&mut self, kept: &mut Option<DecodedBlocks>) -> bool {
        let (worked, rest) = step_cost(self.step_started.elapsed(), self.budget);
        self.busy += worked;
        // `self.relabel.busy` (N3R-F09): the own-cost card and doctor name the relabel when it runs.
        perfy_collect::providers::self_cost::note_relabel_busy(worked);
        self.rest(rest, kept)
    }
}

/// The busy time a step of `wall` counts (at most [`STEP_COUNTED_MAX`]) and the rest after it that keeps the
/// busy time within `budget`.
pub fn step_cost(wall: Duration, budget: Budget) -> (Duration, Duration) {
    let worked = wall.min(STEP_COUNTED_MAX);
    let ms = budget.ms_per_s.clamp(1, 1000);
    let rest = worked.saturating_mul(1000 - ms) / ms;
    (worked, rest)
}

/// The writer thread as the worker uses it: [`FrameSender`] in the host; tests wrap it to refuse rewrites.
pub trait Committer: Send + Sync {
    /// Applies a rewrite in one transaction and waits for its commit.
    fn relabel(&self, rewrite: Rewrite) -> Result<Applied, RelabelRefusal>;
    /// Whether the writer reports a full disk (`WriterStatus::disk_full_since`); false when it does not answer within
    /// [`STATUS_TIMEOUT`] in all, the wait for room in its queue included, and at once when `stop` is set
    /// ([`ask_within`]).
    fn disk_full(&self, stop: &AtomicBool) -> bool;
    /// Registers a series in the label group, at most [`REGISTER_TIMEOUT`] in all, the wait for room in the writer's
    /// queue included, and less once `stop` is set ([`ask_within`]).
    fn register(&self, desc: &SeriesDesc, stop: &AtomicBool) -> Result<SeriesId, String>;
    /// Commits everything queued before the call and waits for the commit ([`Host::open_rows`]), at most
    /// [`FLUSH_TIMEOUT`] in all, and less once `stop` is set ([`ask_within`]).
    fn flush(&self, stop: &AtomicBool) -> Result<(), String>;
}

/// Asks the writer through `try_ask` (a `try_` request, queued without waiting for room in the queue, BC-2203; its
/// argument is the longest wait for the answer): while the queue is full, asks again every [`QUEUE_RETRY`]. Gives up at
/// `timeout` in all (the queue still full, or the answer not given in the time left), and at once when `stop` is set
/// during a wait for room. A request queued but not answered in time stays queued and is applied when the writer reads
/// it.
fn ask_within<T>(
    try_ask: impl Fn(Duration) -> Result<T, String>,
    stop: &AtomicBool,
    timeout: Duration,
) -> Result<T, String> {
    let start = Instant::now();
    loop {
        let left = timeout.saturating_sub(start.elapsed());
        match try_ask(left) {
            Err(e) if e == QUEUE_FULL => {
                if left.is_zero() {
                    return Err(format!("{e} for {} s", timeout.as_secs()));
                }
                if !wait(stop, left.min(QUEUE_RETRY)) {
                    return Err("the relabel stops".to_owned());
                }
            }
            other => return other,
        }
    }
}

impl Committer for FrameSender {
    fn relabel(&self, rewrite: Rewrite) -> Result<Applied, RelabelRefusal> {
        FrameSender::relabel(self, rewrite, COMMIT_TIMEOUT)
    }

    fn disk_full(&self, stop: &AtomicBool) -> bool {
        ask_within(|left| self.try_status(left), stop, STATUS_TIMEOUT)
            .is_ok_and(|s| s.disk_full_since.is_some())
    }

    fn register(&self, desc: &SeriesDesc, stop: &AtomicBool) -> Result<SeriesId, String> {
        ask_within(
            |left| self.try_register_series(desc, perfy_collect::groups::LABEL_GROUP.id, left),
            stop,
            REGISTER_TIMEOUT,
        )
    }

    fn flush(&self, stop: &AtomicBool) -> Result<(), String> {
        ask_within(|left| self.try_flush(left).map(|_| ()), stop, FLUSH_TIMEOUT)
    }
}

/// The planner's host on the worker thread: the pacer, registration through the writer thread, and the progress
/// in the block.
struct WorkerHost<'a, 'b> {
    pacer: &'a mut Pacer<'b>,
    sender: &'a dyn Committer,
    status: &'a Mutex<Status>,
    /// The block's tick count (the listing's).
    ticks: u64,
    /// Where the online classifier notes the rows it holds open.
    live: &'a LiveLoad,
}

impl Host for WorkerHost<'_, '_> {
    fn pace(&mut self) -> bool {
        self.pacer.pace()
    }

    fn pace_keeping(&mut self, kept: &mut Option<DecodedBlocks>) -> bool {
        self.pacer.pace_keeping(kept)
    }

    /// Inside a replay step, with the read turn held (views are open): at most [`REGISTER_TIMEOUT`], the wait for room
    /// in the writer's queue included.
    fn register(&mut self, desc: &SeriesDesc) -> Result<SeriesId, String> {
        self.sender.register(desc, self.pacer.stop)
    }

    fn progress(&mut self, ticks: u64) {
        let ticks = ticks.min(self.ticks);
        set_status(self.status, |s| {
            if let Some(p) = &mut s.progress {
                p.in_block = ticks.min(p.pending);
            }
        });
    }

    /// The note first, then the commit: a row that the note no longer shows open was handed to the writer's queue
    /// before the note ([`LiveLoad::note_open`]), so before this flush, which commits it. The read turn is given back
    /// for the flush (no view is open yet) and taken again before the plan's first view: a writer slow to commit, or
    /// a full queue, never holds an Explain or an Advice evaluation behind the relabel.
    fn open_rows(&mut self) -> Result<Option<OpenRows>, String> {
        let open = self.live.open_rows();
        let sender = self.sender;
        match self.pacer.without_turn(|stop| sender.flush(stop)) {
            None => Ok(None),
            Some(flushed) => flushed.map(|()| Some(open)),
        }
    }
}

/// What the worker is doing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Phase {
    /// Nothing older to relabel, nothing it can plan now (blocks waiting for a seal or a retry), or not looked
    /// yet.
    #[default]
    Idle,
    Working,
    /// Waiting for a pause condition to end.
    Paused(RelabelPause),
}

/// The whole-store progress of the relabel (RELABEL-PROGRESS, DEC-170), in ticks of the label group (one per
/// second): from its last listing of the store, and the blocks done since. Stored counts are summed with saturation
/// (N3R-F11).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Progress {
    /// Ticks of every sealed label block at the listing (at least `pending + skipped`).
    pub total: u64,
    /// Ticks of the listed blocks still to do: the blocks waiting for a seal included, the skipped ones not.
    pub pending: u64,
    /// Ticks of the listed blocks skipped until the process restarts (neither done nor left).
    pub skipped: u64,
    /// Ticks of the current block that its plan has replayed (at most `pending`).
    pub in_block: u64,
}

impl Progress {
    /// The ticks still to do (`self.relabel.pending`).
    pub fn left(&self) -> u64 {
        self.pending.saturating_sub(self.in_block)
    }

    /// The ticks the relabel need not do (`self.relabel.done`).
    pub fn done(&self) -> u64 {
        self.total
            .saturating_sub(self.left())
            .saturating_sub(self.skipped)
    }

    /// A block left the list: done (rewritten, kept, gone), or skipped until the process restarts; the next one
    /// starts from its beginning.
    fn settle(&mut self, ticks: u64, settled: Settled) {
        self.in_block = 0;
        match settled {
            Settled::Pending => {}
            Settled::Done => self.pending = self.pending.saturating_sub(ticks),
            Settled::Skipped => {
                self.pending = self.pending.saturating_sub(ticks);
                self.skipped = self.skipped.saturating_add(ticks);
            }
        }
    }
}

/// What became of a block for the progress.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Settled {
    /// It stays pending (not ready, a transient error, a refusal to try again, a commit that failed).
    Pending,
    /// Rewritten, recorded as kept, merged or deleted meanwhile, or nothing to do.
    Done,
    /// Skipped until the process restarts.
    Skipped,
}

/// Totals of the current or last pass.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Totals {
    /// Blocks rewritten.
    pub blocks: u64,
    pub relabelled: u64,
    /// Of `relabelled`, the seconds the new rules leave without a label (LV-03, LV-SR-10).
    pub unlabelled: u64,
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
    /// Blocks rewritten from a replay that stepped past inventory snapshots its read left out (item 517, BC-3329):
    /// refused rows, or more rows in its range than one read returns. The first [`LOG_LIMIT`] of a pass are logged.
    pub facts_left_out: u64,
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
    /// The whole-store progress (`None` before the first listing of the store).
    pub progress: Option<Progress>,
}

impl Status {
    /// Why the relabel does not progress (`self.relabel.pause`).
    pub fn pause(&self) -> RelabelPause {
        match self.phase {
            Phase::Paused(p) => p,
            Phase::Working => RelabelPause::None,
            Phase::Idle if self.progress.is_some_and(|p| p.left() > 0) => RelabelPause::Waiting,
            Phase::Idle => RelabelPause::None,
        }
    }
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
    /// The read turns shared with the Advice worker and the `Explain` requests (`IpcServer::read_turns`): the relabel
    /// does not read while an Advice evaluation or an Explain runs. `None` without a pipe server.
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
                .spawn(move || {
                    // N125-SR-02: the progress series stop when the thread ends, however it ends.
                    let _clear = ClearNote;
                    run(&options, &stop, &status);
                })?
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
        self.stop.store(true, Ordering::Release);
        // Item 255 (P-F03): the thread waits parked between two looks at the store and between two steps; the
        // unpark ends that wait at once, where the wait woke every 100 ms to read the flag.
        if let Some(t) = &self.thread {
            t.thread().unpark();
        }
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

/// Changes the worker's state and publishes its progress to the self-cost series (RELABEL-PROGRESS, DEC-170), once
/// the store was listed.
fn set_status(status: &Mutex<Status>, f: impl FnOnce(&mut Status)) {
    if let Ok(mut s) = status.lock() {
        f(&mut s);
        if let Some(note) = published(&s) {
            perfy_collect::providers::self_cost::note_relabel(note);
        }
    }
}

/// Withdraws the published progress when dropped: the relabel thread holds one, so a thread that ends (a stop, or a
/// panic outside the per-block catch) is not shown as running with a count that never falls (N125-SR-02).
struct ClearNote;

impl Drop for ClearNote {
    fn drop(&mut self) {
        perfy_collect::providers::self_cost::clear_relabel();
    }
}

/// What the self-cost series show of `status` (`None` before the first listing of the store).
fn published(status: &Status) -> Option<RelabelNote> {
    status.progress.map(|p| RelabelNote {
        done: p.done(),
        pending: p.left(),
        in_block: p.in_block.min(p.pending),
        pause: status.pause(),
    })
}

/// Waits until `deadline` (`None`: without end) or until `stop` is set, parked; false once stopped. Item 255
/// (P-F03): whoever sets `stop` unparks the thread ([`Worker::stop_within`]), so the wait ends at once and the
/// thread does not wake meanwhile; before, it woke every 100 ms to read the flag, ten times a second for as long
/// as nothing was to relabel. A stop set before the wait is seen before the first park, an unpark that comes
/// between the look at the flag and the park ends that park at once (the token of `std::thread::park`), and a
/// park that ends early for another reason is taken up again.
fn park_until(stop: &AtomicBool, deadline: Option<Instant>) -> bool {
    loop {
        if stop.load(Ordering::Acquire) {
            return false;
        }
        match deadline.map(|d| d.saturating_duration_since(Instant::now())) {
            Some(left) if left.is_zero() => return true,
            Some(left) => std::thread::park_timeout(left),
            None => std::thread::park(),
        }
    }
}

/// Sleeps up to `d` ([`park_until`]); false once stopped.
fn wait(stop: &AtomicBool, d: Duration) -> bool {
    park_until(stop, Instant::now().checked_add(d))
}

/// What a listing of the store found.
struct Listing {
    /// The pending blocks, newest first.
    blocks: Vec<PendingBlock>,
    /// The end of the sealed data.
    sealed_to: Option<Timestamp>,
    /// The ticks of every sealed label block.
    total: u64,
}

/// Lists the store in one view.
fn pending(db: &Path, version: u32) -> Result<Listing, String> {
    let view = sealed(db)?;
    let Some(labels) = view.label_series().map_err(|e| e.to_string())? else {
        return Ok(Listing {
            blocks: Vec::new(),
            sealed_to: None,
            total: 0,
        });
    };
    let blocks = view
        .pending_relabel(&labels, version)
        .map_err(|e| e.to_string())?;
    let total = view.label_seconds(&labels).map_err(|e| e.to_string())?;
    Ok(Listing {
        blocks,
        sealed_to: sealed_end(&view, &labels)?,
        total,
    })
}

/// The progress at a listing: the listed blocks are pending unless skipped until the process restarts.
fn listed_progress(listing: &Listing, given_up: &HashSet<i64>) -> Progress {
    let (mut pending, mut skipped) = (0u64, 0u64);
    for b in &listing.blocks {
        if given_up.contains(&b.start.micros()) {
            skipped = skipped.saturating_add(b.tick_count);
        } else {
            pending = pending.saturating_add(b.tick_count);
        }
    }
    Progress {
        total: listing.total.max(pending.saturating_add(skipped)),
        pending,
        skipped,
        in_block: 0,
    }
}

/// The block a plan is about to read: its group and ticks row (`None`: gone meanwhile).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PlannedBlock {
    pub group: perfy_model::frame::GroupId,
    pub start: Timestamp,
    pub ticks_blob: Vec<u8>,
    /// The `label.version` series and its chunk in the block (N3R-F04); a chunk longer than its size cap is known by
    /// its row and length (item 518).
    pub labels_read: (SeriesId, ChunkRead),
    /// The repairs of damaged keys the store had had, read before the rows (item 635).
    pub repairs: Option<i64>,
}

/// Reads the block a plan is about to read. A ticks row longer than its size cap (refused unread, item 518) is a
/// [`PlanError::Block`]: a lasting cause, and the block cannot be recorded as kept, since its kept record must find
/// that row unchanged ([`keep`]).
fn planned_block(db: &Path, start: Timestamp) -> Result<Option<PlannedBlock>, PlanError> {
    let view = sealed(db)?;
    let repairs = view.key_repairs().map_err(|e| e.to_string())?;
    let Some(labels) = view.label_series().map_err(|e| e.to_string())? else {
        return Ok(None);
    };
    let Some((ticks_blob, _)) = view
        .ticks_row(labels.group, start)
        .map_err(crate::relabel::row_error("ticks row"))?
    else {
        return Ok(None);
    };
    let version = view
        .chunk_read(labels.version, start)
        .map_err(|e| e.to_string())?;
    Ok(Some(PlannedBlock {
        group: labels.group,
        start,
        ticks_blob,
        labels_read: (labels.version, version),
        repairs,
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
    rewrite.repairs = block.repairs;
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
fn plan(
    o: &Options,
    pacer: &mut Pacer<'_>,
    block: PendingBlock,
    status: &Mutex<Status>,
) -> Outcome {
    let cfg = (o.config)();
    let planned = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        if !pacer.wait_while_paused() {
            return Ok(Planned::Stopped);
        }
        let planned = {
            let mut host = WorkerHost {
                pacer: &mut *pacer,
                sender: &*o.sender,
                status,
                ticks: block.tick_count,
                live: &o.live,
            };
            plan_block(&o.db, block.start, o.version, &cfg, &mut host)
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
        move || -> Option<RelabelPause> {
            let why = live
                .pause()
                .or_else(|| battery().then_some(RelabelPause::Battery));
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
        let listing = match pending(&o.db, o.version) {
            Ok(found) => found,
            Err(e) => {
                turn.release();
                if logged < LOG_LIMIT {
                    o.log
                        .warn("relabel", &format!("pending blocks not read: {e}"));
                    logged += 1;
                }
                set_status(status, |s| {
                    s.last_error = Some(e);
                    idle(s);
                });
                if !wait(stop, o.idle_wait) {
                    return;
                }
                continue;
            }
        };
        // Only the blocks still listed: a block merged into its day block by compaction is gone, and waiting for it
        // would keep the pass from ending (N3R-F10).
        let listed: HashSet<i64> = listing.blocks.iter().map(|b| b.start.micros()).collect();
        not_ready.retain(|start, _| listed.contains(start));
        per_block.retain(&listed);
        let progress = listed_progress(&listing, &per_block.given_up);
        let sealed_to = listing.sealed_to;
        let blocks: Vec<PendingBlock> = listing
            .blocks
            .into_iter()
            .filter(|b| {
                !per_block.given_up.contains(&b.start.micros())
                    && not_ready
                        .get(&b.start.micros())
                        .is_none_or(|at| *at != sealed_to)
            })
            .collect();
        // The progress of the listing, and Working when there is something to plan now (an idle worker with blocks
        // left would read as waiting).
        set_status(status, |s| {
            s.progress = Some(progress);
            if s.phase == Phase::Idle && !blocks.is_empty() {
                s.phase = Phase::Working;
            }
        });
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
            // No plan while the disk is full: its rewrite would be refused (N3R-F05). The pass waits. The check reads
            // nothing from the store, so it runs without the read turn (item 626's fourth review, BC-2203): it waits
            // for the writer, up to STATUS_TIMEOUT, and an Explain or an Advice evaluation asked meanwhile reads.
            turn.release();
            let full = o.sender.disk_full(stop);
            if !turn.take(stop) {
                return;
            }
            if full {
                set_status(status, |s| {
                    s.phase = Phase::Paused(RelabelPause::DiskFull);
                    s.last_error = Some(RelabelRefusal::DiskFull.to_string());
                });
                break;
            }
            // What became of the block, for the progress.
            let settle = |settled: Settled| {
                set_status(status, |s| {
                    if let Some(p) = &mut s.progress {
                        p.settle(block.tick_count, settled);
                    }
                });
            };
            // The block as it is before the plan reads it: a failed plan records this one, not a block that replaced
            // it meanwhile (N3R-F01).
            let planned = match planned_block(&o.db, block.start) {
                Ok(Some(p)) => p,
                Ok(None) => {
                    settle(Settled::Done);
                    progressed = true;
                    continue;
                }
                Err(PlanError::Transient(e)) => {
                    transient(o, status, block.start, &e, &mut logged, &mut per_block);
                    settle(per_block.settled(block.start, Settled::Pending));
                    continue;
                }
                // Item 518: its ticks row is longer than its size cap, a lasting cause, and without that row the
                // block cannot be recorded as kept: it is skipped until the process restarts at once.
                Err(PlanError::Block(e)) => {
                    per_block.transients.remove(&block.start.micros());
                    if failed(o, status, block.start, None, &e) {
                        per_block.give_up(block.start);
                    }
                    progressed = true;
                    settle(per_block.settled(block.start, Settled::Done));
                    continue;
                }
            };
            let outcome = {
                let mut pacer = Pacer::new(o.budget, stop, &pause_check, &mut turn);
                let outcome = plan(o, &mut pacer, block, status);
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
                            settle(Settled::Done);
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
                                if failed(o, status, block.start, Some(&planned), &why) {
                                    per_block.give_up(block.start);
                                }
                                progressed = true;
                                settle(per_block.settled(block.start, Settled::Done));
                            } else {
                                if logged < LOG_LIMIT {
                                    o.log.warn(
                                        "relabel",
                                        &format!(
                                            "block {} not written ({n} of {REFUSALS}): {e}",
                                            crate::format::utc(block.start)
                                        ),
                                    );
                                    logged += 1;
                                }
                                settle(Settled::Pending);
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
                            settle(Settled::Pending);
                            // A full disk or a writer that does not answer: the next pass tries again.
                            break;
                        }
                    }
                }
                Outcome::Planned(Planned::NotReady) => {
                    not_ready.insert(block.start.micros(), sealed_to);
                    set_status(status, |s| s.totals.not_ready += 1);
                    settle(Settled::Pending);
                }
                Outcome::Planned(Planned::Nothing) => {
                    not_ready.remove(&block.start.micros());
                    settle(Settled::Done);
                }
                Outcome::Planned(Planned::Changed) => {
                    // Compacted or deleted meanwhile: the next listing has its new form.
                    set_status(status, |s| s.totals.stale += 1);
                    progressed = true;
                    settle(Settled::Done);
                }
                Outcome::Planned(Planned::Stopped) => return,
                Outcome::Failed(e) => {
                    if failed(o, status, block.start, Some(&planned), &e) {
                        per_block.give_up(block.start);
                    }
                    progressed = true;
                    settle(per_block.settled(block.start, Settled::Done));
                }
                Outcome::Transient(e) => {
                    transient(o, status, block.start, &e, &mut logged, &mut per_block);
                    settle(per_block.settled(block.start, Settled::Pending));
                }
            }
            if stop.load(Ordering::Relaxed) {
                return;
            }
        }
        turn.release();
        if !progressed {
            // Nothing could be planned: the blocks left wait (a full disk keeps its own pause).
            set_status(status, idle);
            if !wait(stop, o.idle_wait) {
                return;
            }
        }
    }
}

/// The worker waits without a pause condition: [`Phase::Idle`] (a full disk stays [`Phase::Paused`]).
fn idle(s: &mut Status) {
    if s.phase == Phase::Working {
        s.phase = Phase::Idle;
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
            // Item 517 (BC-3329): the replay stepped past inventory snapshots its read of the facts left out; the first
            // blocks of the pass say how many and why (a refused row counts for each block whose replay stepped past
            // it, and for the later ones while it is the newest row before their ranges), the totals count all.
            let left_out = stats.facts_left_out.text();
            let mut earlier = 0u64;
            set_status(status, |s| {
                s.totals.blocks += 1;
                s.totals.relabelled += stats.relabelled;
                s.totals.unlabelled += stats.unlabelled;
                s.totals.kept += stats.kept;
                s.totals.replayed += stats.replayed;
                s.totals.rollups_kept += u64::from(first);
                if left_out.is_some() {
                    earlier = s.totals.facts_left_out;
                    s.totals.facts_left_out += 1;
                }
            });
            if let Some(text) = left_out
                && earlier < u64::from(LOG_LIMIT)
            {
                o.log.warn(
                    "relabel",
                    &format!("block {} relabelled: {text}", crate::format::utc(start)),
                );
            }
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
        Phase::Paused(why) => format!(" | relabel paused: {}", pause_text(why)),
    }
}

/// The line of a pass's totals (the log, and the console host's status while a pass runs).
pub fn totals_text(version: u32, totals: &Totals) -> String {
    format!(
        "relabel to classifier version {version}: {} block(s), {} s relabelled ({} s now without a label), {} s kept (no \
         stored measurements, or a process block that does not decode), \
         {} block(s) failed, {} transient error(s), {} rewrite(s) refused, {} day(s) kept their rollups, {} block(s) \
         replayed without all of their inventory snapshots, {} changed meanwhile, {} waiting for a seal; {} s replayed \
         in {:.1} s busy; commits {:.1} s, the longest {} ms",
        totals.blocks,
        totals.relabelled,
        totals.unlabelled,
        totals.kept,
        totals.failed,
        totals.transient,
        totals.refused,
        totals.rollups_kept,
        totals.facts_left_out,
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
/// the relabel goes on. True when the block cannot be recorded as kept, the caller then skipping it until the process
/// restarts: the store refused the record for a reason that may last, or there is no record to send (`block`
/// `None`: the block's ticks row, which the record must find unchanged, is longer than its size cap, item 518).
fn failed(
    o: &Options,
    status: &Mutex<Status>,
    start: Timestamp,
    block: Option<&PlannedBlock>,
    e: &str,
) -> bool {
    let at = crate::format::utc(start);
    o.log
        .warn("relabel", &format!("block {at} keeps its labels: {e}"));
    set_status(status, |s| {
        s.totals.failed += 1;
        s.last_error = Some(e.to_owned());
    });
    let Some(block) = block else {
        o.log.warn(
            "relabel",
            &format!(
                "block {at} not recorded as kept: the record needs its ticks row, refused unread"
            ),
        );
        return true;
    };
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

    /// What became of the block at `start` for the progress: skipped once given up, else `otherwise`.
    fn settled(&self, start: Timestamp, otherwise: Settled) -> Settled {
        if self.given_up.contains(&start.micros()) {
            Settled::Skipped
        } else {
            otherwise
        }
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
