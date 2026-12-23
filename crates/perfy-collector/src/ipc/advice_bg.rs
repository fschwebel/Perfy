//! The Advice evaluation off the request path (ADVICE-BG, ipc.md §6.3, advisor.md §12).
//!
//! - [`Worker`]: a control thread evaluates the advice on a below-normal thread of its own (not the query pool),
//!   each evaluation interrupted past [`Schedule::deadline`] of awake time (item 502: a sleep of the PC counts at
//!   most 1 s, in the age of its result and in its times as well, `AwakeCount`) or at the stop. Item 254 (P-F01):
//!   the kept result is
//!   evaluated on request and when its inputs changed ([`Trigger`], [`InventoryWatch`]), and every
//!   [`Schedule::every`] while a client keeps asking, never while none does ([`super::advice_schedule::Kept`]
//!   holds the rules); before it, an evaluation ran 15 s after the start and every 10 minutes without condition.
//!   The worker keeps the last result, which the `Advice` request without a time answers ([`Worker::kept`]);
//!   before the first result, and for the first request after a pause that finds the result out of date, the
//!   request is refused with [`perfy_wire::ui::ADVICE_PREPARING`] (a busy-type refusal) and starts the
//!   evaluation. Every [`Schedule::facts_every`] the control thread has the facts a user fixes in Windows read
//!   again ([`FactsWatch`]), as each evaluation did while it ran every 10 minutes: the store keeps recording their
//!   changes at that pace, and a change marks the result out of date. Item 502: the host's resume wakes the control
//!   thread ([`Trigger::resumed`]), whose timed wait does not count the sleep, so what fell due during the sleep
//!   runs at the resume.
//!   An `Advice` with a time is evaluated by the worker too ([`Worker::timed`], ADVICE-PARTS:
//!   on the query pool it did not fit the query time-out on a large store): refused as being prepared until its
//!   result is ready, the client asking again. Without a worker both run on the query pool ([`evaluate_timed`]).
//!   N3L-F03: an `Advice` as of now (within [`LIVE_WITHIN`], the Refresh button) has a slot of its own, shared by
//!   every reader: a request while its evaluation waits or runs joins it, a request within [`Schedule::live_gap`]
//!   after it ended gets its result, so readers that ask with other times neither restart it nor replace it, and
//!   such evaluations start at least the gap apart. A request for another time does not take that slot.
//! - Every evaluation is timed per part ([`crate::advice_timing`]), logged in one line of the service log and kept
//!   as the last evaluation ([`Evaluations`]), which the protocol 5 `AdviceStatus` request returns from memory.

use super::advice_schedule::{Asked, Change, Due, Kept};
use super::handlers::Refusal;
use crate::advice_timing::Timings;
use perfy_model::inventory::Snapshot;
use perfy_model::log::Logger;
use perfy_model::time::Timestamp;
use perfy_store::interrupt::Interrupt;
use perfy_store::shared_open::SharedOpenBlock;
use perfy_wire::advice::{
    AdviceReply, AdviceStatusReply, EvaluationLine, EvaluationOutcome, Line, MAX_PARTS, PartTime,
};
use perfy_wire::ui::{ADVICE_PREPARING, ErrorCode};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError, Weak, mpsc};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

fn us(d: std::time::Duration) -> u64 {
    u64::try_from(d.as_micros()).unwrap_or(u64::MAX)
}

/// The wire line of one evaluation.
pub fn evaluation_line(
    started: Timestamp,
    timings: &Timings,
    outcome: EvaluationOutcome,
    error: Option<&str>,
) -> EvaluationLine {
    EvaluationLine {
        started,
        total_us: us(timings.total),
        outcome,
        parts: timings
            .parts
            .iter()
            .take(MAX_PARTS)
            .map(|(name, d)| PartTime {
                name: Line::cut(name),
                us: us(*d),
            })
            .collect(),
        error: error.map(Line::cut),
    }
}

/// The outcome's word in the log line.
fn outcome_word(o: EvaluationOutcome) -> &'static str {
    match o {
        EvaluationOutcome::Done => "done",
        EvaluationOutcome::Failed => "failed",
        EvaluationOutcome::DeadlinePassed => "past its deadline",
        EvaluationOutcome::Stopped => "stopped",
    }
}

/// The service log's line of one evaluation: "evaluation done in 4.21 s: catalogue ... 0.01 s, ...".
pub fn log_text(what: &str, outcome: EvaluationOutcome, timings: &Timings) -> String {
    format!("{what} {} in {}", outcome_word(outcome), timings.line())
}

/// The last evaluation and the count since the start, shared by the connections.
///
/// ADVICE-PARTS (BC-1112): the evaluations of the kept result (the worker's) and those for a given time are
/// recorded apart, and the running ones are counted: an evaluation for a given time that ends while the worker's
/// runs no longer clears "running" nor replaces the worker's last evaluation in `AdviceStatus`.
#[derive(Default)]
pub struct Evaluations {
    inner: Mutex<Inner>,
}

#[derive(Default)]
struct Inner {
    evaluations: u32,
    /// The last evaluation of the kept result.
    last: Option<EvaluationLine>,
    /// The last evaluation for a given time (not in `AdviceStatus`; the service log has each one).
    last_timed: Option<EvaluationLine>,
    computed_at: Option<Timestamp>,
    running: u32,
}

impl Evaluations {
    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Records a finished evaluation of the kept result (and, when it kept one, the result's `at`).
    pub fn finished(&self, line: EvaluationLine, computed_at: Option<Timestamp>) {
        let mut i = self.lock();
        i.evaluations = i.evaluations.saturating_add(1);
        i.last = Some(line);
        if computed_at.is_some() {
            i.computed_at = computed_at;
        }
        i.running = i.running.saturating_sub(1);
    }

    /// Records a finished evaluation for a given time.
    pub fn finished_timed(&self, line: EvaluationLine) {
        let mut i = self.lock();
        i.evaluations = i.evaluations.saturating_add(1);
        i.last_timed = Some(line);
        i.running = i.running.saturating_sub(1);
    }

    /// Marks an evaluation as running (until its `finished` or `finished_timed`).
    pub fn started(&self) {
        let mut i = self.lock();
        i.running = i.running.saturating_add(1);
    }

    /// The last evaluation for a given time.
    #[cfg(test)]
    pub fn last_timed(&self) -> Option<EvaluationLine> {
        self.lock().last_timed.clone()
    }

    /// The `AdviceStatus` reply.
    pub fn status(&self) -> AdviceStatusReply {
        let i = self.lock();
        AdviceStatusReply {
            computed_at: i.computed_at,
            running: i.running > 0,
            evaluations: i.evaluations,
            last: i.last.clone(),
        }
    }
}

/// The "being prepared" refusal (busy-type: the client asks again).
fn preparing() -> Refusal {
    (ErrorCode::Unavailable, ADVICE_PREPARING.to_owned())
}

/// The outcome of a failed evaluation: past its deadline when its job was interrupted.
fn failure() -> EvaluationOutcome {
    if perfy_store::interrupt::interrupted() {
        EvaluationOutcome::DeadlinePassed
    } else {
        EvaluationOutcome::Failed
    }
}

/// Evaluates the `Advice` reply as of `at` on the calling (pool) thread, timed per part; logs one line and records
/// it in `record`: as an evaluation for a given time when `for_time` (an `Advice` request with a time while the
/// worker did not start), else as the kept result's (without a time).
pub fn evaluate_timed(
    (db, shared): (&Path, &Arc<SharedOpenBlock>),
    at: Timestamp,
    started: Timestamp,
    for_time: bool,
    log: &Logger,
    record: &Evaluations,
    refresh: Option<&dyn crate::advice_cmd::Refresh>,
) -> Result<AdviceReply, Refusal> {
    record.started();
    let (result, timings) =
        crate::advice_timing::record(|| super::advice_wire::advice(db, shared, at, refresh, None));
    let (outcome, error) = match &result {
        Ok(_) => (EvaluationOutcome::Done, None),
        Err((_, e)) => (failure(), Some(e.as_str())),
    };
    let text = log_text("advice evaluation", outcome, &timings);
    match outcome {
        EvaluationOutcome::Done => log.info("advice", &text),
        _ => log.warn("advice", &format!("{text} ({})", error.unwrap_or_default())),
    }
    // A result for a given time is not the kept result: `computed_at` and the last evaluation stay the worker's.
    let line = evaluation_line(started, &timings, outcome, error);
    if for_time {
        record.finished_timed(line);
    } else {
        record.finished(line, None);
    }
    result
}

/// When the background worker evaluates the advice ([`super::Limits::advice`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Schedule {
    /// The fallback: while a client keeps asking and nothing changed, the kept result is evaluated again this long
    /// after it was computed (item 254; 10 minutes before it, with or without a client).
    pub every: Duration,
    /// An evaluation still running after this much awake time is interrupted (item 502: a sleep of the PC counts at
    /// most 1 s, `awake_after`); the previous result stays.
    pub deadline: Duration,
    /// An inventory or settings change is evaluated this long after it arrives (later changes join it).
    pub settle: Duration,
    /// Evaluations brought forward (a change, a first request) start at least this long after the previous one
    /// ended.
    pub min_gap: Duration,
    /// N3L-F03: an `Advice` as of now asked within this time after the last such evaluation ended gets its result;
    /// evaluations as of now start at least this long apart.
    pub live_gap: Duration,
    /// A client counts as present for this long after its last `Advice` request without a time: the window asks
    /// every 2 minutes while it is drawn, so two missed requests end its presence.
    pub attention: Duration,
    /// A change of the stored telemetry (a session or an episode ended, the daily job) is evaluated at least this
    /// long after the previous evaluation ended, which is the period before item 254: a machine whose episodes end
    /// every minute is evaluated as often as before, never more. A result younger than this also answers the
    /// first request after a pause when only the telemetry changed.
    pub telemetry_gap: Duration,
    /// A failed evaluation is tried again this long after it ended, doubled at each further failure, at most
    /// [`Schedule::every`].
    pub retry: Duration,
    /// The facts a user fixes in Windows are read again this long after their previous reading ended
    /// ([`FactsWatch`]): the pace at which the evaluations read and stored them before item 254.
    pub facts_every: Duration,
}

impl Default for Schedule {
    fn default() -> Self {
        Schedule {
            every: Duration::from_secs(3600),
            deadline: Duration::from_secs(60),
            settle: Duration::from_secs(5),
            min_gap: Duration::from_secs(60),
            live_gap: Duration::from_secs(10),
            attention: Duration::from_secs(300),
            telemetry_gap: Duration::from_secs(600),
            retry: Duration::from_secs(60),
            facts_every: Duration::from_secs(600),
        }
    }
}

/// What one evaluation reads: the store and the time it is evaluated as of.
pub struct Job {
    pub db: PathBuf,
    pub shared: Arc<SharedOpenBlock>,
    pub at: Timestamp,
    /// The service's clock when the job was made, which a request with a time leaves as it is: the memo of sealed
    /// process blocks drops the blocks older than any evaluation reads by the earlier of it and `at` (item 503).
    pub now: Timestamp,
    /// Reads the volatile inventory facts again (LC-06); `None`: the stored snapshot is used (a replay, a test, or an
    /// evaluation as of another time than now).
    pub refresh: Option<Arc<dyn crate::advice_cmd::Refresh>>,
}

/// An evaluation as of a time this close to the moment it runs reads the machine as it is now (LC-06): the Refresh
/// button asks for the advice as of the UI clock's now.
pub const LIVE_WITHIN: Duration = Duration::from_secs(300);

/// `refresh` when `at` is within [`LIVE_WITHIN`] of `now`, else `None`: the advice as of another time is not
/// about the machine's present state.
pub fn live_refresh(
    refresh: Option<&Arc<dyn crate::advice_cmd::Refresh>>,
    at: Timestamp,
    now: Timestamp,
) -> Option<Arc<dyn crate::advice_cmd::Refresh>> {
    refresh.filter(|_| is_live(at, now)).cloned()
}

/// Whether `at` is within [`LIVE_WITHIN`] of `now`.
pub fn is_live(at: Timestamp, now: Timestamp) -> bool {
    let apart = at.micros().saturating_sub(now.micros()).unsigned_abs();
    apart <= u64::try_from(LIVE_WITHIN.as_micros()).unwrap_or(u64::MAX)
}

/// The evaluation the worker runs on a [`Job`] (the store's, or a test's).
pub type Evaluate = Arc<dyn Fn(&Job) -> Result<AdviceReply, Refusal> + Send + Sync>;

/// The store's evaluation: [`super::advice_wire::advice`], with a memo of sealed process blocks that the worker's
/// evaluations share and that lives as long as the worker (item 503, [`crate::advice_memo`]; at most
/// [`crate::advice_memo::MEMO_BYTES_MAX`]).
pub fn store_evaluate() -> Evaluate {
    memo_evaluate(Arc::new(crate::advice_memo::StressMemo::default()))
}

/// The store's evaluation with `memo`, which every evaluation of the returned closure shares; the memo drops its
/// blocks by the job's clock ([`Job::now`]).
pub fn memo_evaluate(memo: Arc<crate::advice_memo::StressMemo>) -> Evaluate {
    Arc::new(move |job: &Job| {
        super::advice_wire::advice(
            &job.db,
            &job.shared,
            job.at,
            job.refresh.as_deref(),
            Some((&memo, job.now)),
        )
    })
}

/// `evaluate` in its read turn (RELABEL, [`crate::read_turns`]): it first waits for the relabel's running step to
/// end (at most [`crate::read_turns::ADVICE_WAIT`]; a wait of 10 ms or more is the part "relabel step" of the
/// evaluation's timing line, or "relabel step (blocks freed)" when the relabel plan's kept blocks were freed for the
/// evaluation, item 563; a shorter wait during which they were freed is the part "relabel blocks freed"), or for a
/// running `Explain` to end (item 572, at most the same bound; the part "Explain", or "Explain (not ended, read
/// anyway)"), and no relabel step or Explain starts until it ends, so none of them reads the store at the same time.
pub fn taking_turns(evaluate: Evaluate, turns: Arc<crate::read_turns::ReadTurns>) -> Evaluate {
    Arc::new(move |job: &Job| {
        let turn = turns.advice(crate::read_turns::ADVICE_WAIT);
        if turn.late {
            crate::advice_timing::mark("relabel step (not ended, read anyway)");
        } else if turn.late_explain {
            crate::advice_timing::mark("Explain (not ended, read anyway)");
        } else if turn.after_explain && turn.waited >= Duration::from_millis(10) {
            crate::advice_timing::mark("Explain");
        } else if turn.waited >= Duration::from_millis(10) {
            // Item 563: the relabel plan's kept blocks, freed before the evaluation reads (part of `waited`), are
            // usually freed as the step ends, after a wait of a slice's read.
            crate::advice_timing::mark(if turn.freed > 0 {
                "relabel step (blocks freed)"
            } else {
                "relabel step"
            });
        } else if turn.freed > 0 {
            crate::advice_timing::mark("relabel blocks freed");
        }
        let out = evaluate(job);
        drop(turn);
        out
    })
}

/// How often the worker's control thread looks at a running evaluation (deadline, stop) and repeats its interrupt.
const SLICE: Duration = Duration::from_millis(50);

/// The longest step between two looks at a running evaluation that counts toward its deadline (item 502, BC-2680).
/// The control thread looks every [`SLICE`]; a longer step is a sleep of the PC, which `Instant` counts, or a
/// thread held up that long, and only its first second counts.
const AWAKE_STEP_MAX: Duration = Duration::from_secs(1);

/// The awake time of a running evaluation at a look at `now`: `awake`, counted up to the previous look at `last`,
/// plus the step since that look, at most [`AWAKE_STEP_MAX`] (item 502). Before, the deadline was a time on
/// `Instant`, so an evaluation running when the PC slept was ended as past its deadline at the first look after the
/// resume, and the next one waited the retry's back-off.
fn awake_after(awake: Duration, last: Instant, now: Instant) -> Duration {
    awake.saturating_add(now.saturating_duration_since(last).min(AWAKE_STEP_MAX))
}

/// The steps longer than [`AWAKE_STEP_MAX`] that one evaluation keeps for its times; a further one is joined to the
/// last kept one. A sleep of the PC is one such step.
const SKIPS_MAX: usize = 8;

/// The awake time of one running evaluation, counted at each look of the control thread (item 502, BC-2680): a step
/// counts at most [`AWAKE_STEP_MAX`] ([`awake_after`]). The rest of a longer step (a sleep of the PC, which the clock
/// counts, or a control thread held up that long) is left out: of the deadline, of the evaluation's times
/// ([`Timings::leave_out`]), and of the age of its result ([`AwakeCount::end`]).
struct AwakeCount {
    start: Instant,
    last: Instant,
    awake: Duration,
    /// The steps longer than [`AWAKE_STEP_MAX`]: the looks before and after each one, and the time it left out; at
    /// most [`SKIPS_MAX`].
    skipped: Vec<(Instant, Instant, Duration)>,
}

impl AwakeCount {
    fn new(start: Instant) -> AwakeCount {
        AwakeCount {
            start,
            last: start,
            awake: Duration::ZERO,
            skipped: Vec::new(),
        }
    }

    /// A look at `now`; returns the awake time since the start.
    fn look(&mut self, now: Instant) -> Duration {
        let step = now.saturating_duration_since(self.last);
        if let Some(left) = step.checked_sub(AWAKE_STEP_MAX).filter(|l| !l.is_zero()) {
            if self.skipped.len() < SKIPS_MAX {
                self.skipped.push((self.last, now, left));
            } else if let Some(joined) = self.skipped.last_mut() {
                joined.1 = now;
                joined.2 = joined.2.saturating_add(left);
            }
        }
        self.awake = awake_after(self.awake, self.last, now);
        self.last = now;
        self.awake
    }

    /// The evaluation's end in awake time: its start plus the awake time up to the last look. It is the end on the
    /// clock unless a step was left out; after a sleep during the evaluation it is earlier by the sleep, all but the
    /// second counted, so that the result's age counts from about its time and not from the resume.
    fn end(&self) -> Instant {
        self.start.checked_add(self.awake).unwrap_or(self.last)
    }

    /// Leaves the steps left out of `timings`, recorded on the same clock; returns the time left out of them.
    fn leave_out_of(&self, timings: &mut Timings) -> Duration {
        self.skipped
            .iter()
            .fold(Duration::ZERO, |sum, &(from, to, left)| {
                sum.saturating_add(timings.leave_out(from, to, left))
            })
    }
}

/// The worker's monotonic clock: `Instant::now` in the service. A test moves it forward to stand for a sleep of the
/// PC, which `Instant` counts while the worker's timed waits do not (BC-3292). The evaluation's times are recorded on
/// it too ([`crate::advice_timing::record_on`]).
type Now = crate::advice_timing::Clock;

/// TIMED-SLOT (N2-review-2026-10-14-late L1): the times other than now that wait, run or hold their answer at
/// once, each in a slot of its own, so that readers of different times wait beside each other instead of replacing
/// each other's slot. The memory is that of this many bounded `AdviceReply`.
pub const TIMED_SLOTS: usize = 4;

/// Reads the facts a user fixes in Windows again and hands them to the store when they differ from the stored
/// snapshot (the evaluation's [`crate::advice_cmd::Refresh`], without an evaluation); returns whether they differ.
/// It may block for the reading's wait ([`crate::advice_refresh::READ_WAIT`]).
pub type FactsWatch = Arc<dyn Fn() -> bool + Send + Sync>;

#[derive(Default)]
struct WorkerState {
    /// When the kept result is evaluated next, and what a request for it is answered (item 254).
    kept: Kept,
    /// The next reading of the facts a user fixes ([`FactsWatch`]); `None` without a watch.
    facts_due: Option<Instant>,
    stop: bool,
    running: bool,
    /// The running evaluation's interrupt.
    interrupt: Option<Arc<Interrupt>>,
    /// The host reported a resume of the PC that the control thread has not logged yet ([`Trigger::resumed`]).
    resumed: bool,
    /// The last kept result.
    result: Option<Arc<AdviceReply>>,
    /// The last evaluation failed and no result is kept: its error, for the `Advice` request's refusal.
    failed: Option<String>,
    /// The advice as of the times asked for ([`Worker::timed`]), in the order they were asked: at most
    /// [`TIMED_SLOTS`], each one evaluation that waits, runs, or holds its answer for [`Schedule::live_gap`].
    timed: Vec<Timed>,
    /// N3L-F03: the advice as of now (an `Advice` time within [`LIVE_WITHIN`]): one slot shared by every reader,
    /// apart from `timed` so that a request for another time does not replace a Refresh.
    live: Option<Timed>,
    /// The last evaluation was one for a given time: a due evaluation of the kept result runs before the next one
    /// (TIMED-SLOT: waiting times no longer hold it back).
    after_timed: bool,
}

/// The advice as of a given time, asked by an `Advice` request with a time (ADVICE-PARTS).
struct Timed {
    at: Timestamp,
    state: TimedState,
    /// When its evaluation ended ([`Schedule::live_gap`]).
    ended: Option<Instant>,
    /// A reader got its answer: the slot may be given to another time.
    answered: bool,
}

impl Timed {
    fn pending(at: Timestamp) -> Timed {
        Timed {
            at,
            state: TimedState::Pending,
            ended: None,
            answered: false,
        }
    }

    /// Waits, runs, or ended less than `gap` before `now`.
    fn current(&self, gap: Duration, now: Instant) -> bool {
        self.ended
            .is_none_or(|e| now.saturating_duration_since(e) < gap)
    }
}

enum TimedState {
    Pending,
    Running,
    Done(Arc<AdviceReply>),
    Failed(Refusal),
}

struct WorkerShared {
    state: Mutex<WorkerState>,
    wake: Condvar,
    schedule: Schedule,
    clock: Now,
}

impl WorkerShared {
    fn lock(&self) -> MutexGuard<'_, WorkerState> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The worker's clock ([`Now`]).
    fn now(&self) -> Instant {
        (self.clock)()
    }

    /// An input of the kept result changed: it is out of date from now on, and evaluated again when a client asks
    /// or is present ([`Kept::changed`]).
    fn changed(&self, reason: &'static str, change: Change) {
        let mut s = self.lock();
        let now = self.now();
        if s.kept.changed(now, reason, change, &self.schedule) {
            self.wake.notify_all();
        }
    }

    /// The PC resumed: wakes the control thread, so that it looks at the clock again ([`Trigger::resumed`]).
    fn resumed(&self) {
        // Under the lock: the control thread reads the clock and starts its wait while it holds the lock, so the
        // wake-up cannot fall between the two and be lost.
        let mut s = self.lock();
        s.resumed = true;
        self.wake.notify_all();
    }
}

/// The control thread's debug line when the host's resume woke it ([`Trigger::resumed`]).
pub const RESUMED_TEXT: &str =
    "woken at a resume of the PC: it runs what fell due during the sleep";

/// Tells the worker that an input of the advice changed; does nothing once the server is gone. Item 254: the
/// change marks the kept result out of date; it is evaluated while a client is present, else at the next request.
#[derive(Clone)]
pub struct Trigger(Weak<WorkerShared>);

impl Trigger {
    /// A change of the configuration (an inventory snapshot with other facts, `config.toml`, a relabel pass):
    /// evaluated [`Schedule::settle`] from now, at most one per [`Schedule::min_gap`].
    pub fn changed(&self, reason: &'static str) {
        if let Some(w) = self.0.upgrade() {
            w.changed(reason, Change::Configuration);
        }
    }

    /// A change of the stored telemetry (a session or an episode ended, the daily job ran): evaluated at most
    /// once per [`Schedule::telemetry_gap`].
    pub fn telemetry(&self, reason: &'static str) {
        if let Some(w) = self.0.upgrade() {
            w.changed(reason, Change::Telemetry);
        }
    }

    /// The PC resumed from a sleep (item 502, review R501-7): the host calls it where it wakes the sampling lanes
    /// (the service's power event, the console host's notification). The worker's timed wait does not count the
    /// sleep while `Instant` does (BC-3292), so the facts reading, a fallback or a retry whose time passed during
    /// the sleep waited the rest of that wait, up to [`Schedule::facts_every`]. Woken, the worker runs at once what
    /// is due: the facts reading, and the evaluation only while a client is present ([`Kept::poll`]). The control
    /// thread logs the wake-up at the debug level ([`RESUMED_TEXT`]), after the evaluation it runs, if any.
    pub fn resumed(&self) {
        if let Some(w) = self.0.upgrade() {
            w.resumed();
        }
    }
}

/// Calls the trigger when an inventory snapshot holds other facts than the previous one (the first only records).
pub struct InventoryWatch {
    last: Mutex<Option<Snapshot>>,
    trigger: Trigger,
}

impl InventoryWatch {
    pub fn new(trigger: Trigger) -> InventoryWatch {
        InventoryWatch {
            last: Mutex::new(None),
            trigger,
        }
    }

    pub fn seen(&self, snapshot: &Snapshot) {
        let mut last = self.last.lock().unwrap_or_else(PoisonError::into_inner);
        if last.as_ref().is_some_and(|old| !old.same_facts(snapshot)) {
            self.trigger.changed("inventory change");
        }
        *last = Some(snapshot.clone());
    }
}

/// The background Advice worker (ADVICE-BG): a control thread that waits for the next evaluation and runs it on a
/// below-normal-priority thread of its own (not the query pool), interrupted at [`Schedule::deadline`] or when the
/// server stops. One evaluation at a time, so its memory is that of one evaluation, whose reads are bounded
/// (advisor.md, BOUND), plus the last result, a bounded `AdviceReply`, and the memo of sealed process blocks that the
/// store's evaluation keeps across evaluations ([`store_evaluate`], item 503: at most
/// [`crate::advice_memo::MEMO_BYTES_MAX`]).
pub struct Worker {
    shared: Arc<WorkerShared>,
    thread: Mutex<Option<JoinHandle<()>>>,
}

impl Worker {
    /// Starts the worker; `jobs` gives the next job (`None`: the server is gone, the worker ends). Nothing is
    /// evaluated until a client asks (item 254). With `facts`, the facts a user fixes are read again every
    /// [`Schedule::facts_every`] from the start on.
    pub fn start(
        schedule: Schedule,
        log: Arc<Logger>,
        record: Arc<Evaluations>,
        jobs: impl Fn() -> Option<Job> + Send + 'static,
        evaluate: Evaluate,
        facts: Option<FactsWatch>,
    ) -> std::io::Result<Worker> {
        Worker::start_on(
            Arc::new(Instant::now),
            schedule,
            log,
            record,
            jobs,
            evaluate,
            facts,
        )
    }

    /// [`Worker::start`] on the clock `clock` ([`Now`]).
    fn start_on(
        clock: Now,
        schedule: Schedule,
        log: Arc<Logger>,
        record: Arc<Evaluations>,
        jobs: impl Fn() -> Option<Job> + Send + 'static,
        evaluate: Evaluate,
        facts: Option<FactsWatch>,
    ) -> std::io::Result<Worker> {
        let shared = Arc::new(WorkerShared {
            state: Mutex::new(WorkerState {
                facts_due: facts
                    .as_ref()
                    .and_then(|_| clock().checked_add(schedule.facts_every)),
                ..WorkerState::default()
            }),
            wake: Condvar::new(),
            schedule,
            clock,
        });
        let control = Arc::clone(&shared);
        let thread = std::thread::Builder::new()
            .name("perfy-advice-control".to_owned())
            .spawn(move || {
                control_loop(&control, &log, &record, &jobs, &evaluate, facts.as_ref());
            })?;
        Ok(Worker {
            shared,
            thread: Mutex::new(Some(thread)),
        })
    }

    pub fn trigger(&self) -> Trigger {
        Trigger(Arc::downgrade(&self.shared))
    }

    /// The last kept result, as it is (no request: the schedule does not see it).
    #[cfg(test)]
    pub fn result(&self) -> Option<Arc<AdviceReply>> {
        self.shared.lock().result.clone()
    }

    /// An `Advice` request without a time (item 254): the kept result, which a request keeps current while its
    /// client is present ([`Kept::request`]: a result out of date starts one evaluation). Refused as being
    /// prepared before the first result, and for the first request after a pause that finds the result out of
    /// date, until the evaluation it started ended; with the error when the evaluations so far failed and none
    /// runs.
    pub fn kept(&self) -> Result<Arc<AdviceReply>, Refusal> {
        let now = self.shared.now();
        let mut s = self.shared.lock();
        if s.stop {
            return Err((ErrorCode::Unavailable, "the service is stopping".to_owned()));
        }
        let (asked, moved) = s.kept.request(now, &self.shared.schedule);
        if moved {
            self.shared.wake.notify_all();
        }
        match (asked, &s.result) {
            (Asked::Kept, Some(result)) => Ok(Arc::clone(result)),
            (_, None) => match &s.failed {
                Some(e) if !s.running => Err((
                    ErrorCode::Internal,
                    format!(
                        "the advice could not be prepared ({e}); the service tries again in about {} min",
                        s.kept.retry_minutes(now, &self.shared.schedule)
                    ),
                )),
                _ => Err(preparing()),
            },
            (Asked::Preparing, Some(_)) => Err(preparing()),
        }
    }

    /// An `Advice` request for the time `at` (ADVICE-PARTS): the result once the worker has evaluated it, else the
    /// "being prepared" refusal, the client asking again (`perfy report --at` waits for it). TIMED-SLOT: each time
    /// asked has a slot of its own, at most [`TIMED_SLOTS`], evaluated one at a time in the order asked, with the
    /// same deadline, a due evaluation of the kept result between two of them. A request for a time that waits or
    /// runs joins it; one within [`Schedule::live_gap`] after its evaluation ended gets its result, or its refusal
    /// (a failed time is not evaluated again at every retry); a later one starts a new evaluation. A new time takes
    /// a free slot, or the slot of the oldest answered one; when every slot waits, runs or holds an answer not yet
    /// read, the request is refused as being prepared without a slot, and the client's next request tries again.
    /// So no request replaces another reader's time. N3L-F03: a time within [`LIVE_WITHIN`] of `now` (the
    /// request's arrival) is the advice as of now and uses the shared live slot instead ([`Worker::live`]).
    pub fn timed(&self, at: Timestamp, now: Timestamp) -> Result<Arc<AdviceReply>, Refusal> {
        let mut s = self.shared.lock();
        if s.stop {
            return Err((ErrorCode::Unavailable, "the service is stopping".to_owned()));
        }
        if is_live(at, now) {
            return self.live(&mut s, at);
        }
        let gap = self.shared.schedule.live_gap;
        // `now` is the service's UTC clock; the slots' ends are on the worker's monotonic one.
        let instant = self.shared.now();
        // An answer older than the gap is gone, read or not: its time is evaluated again when asked.
        s.timed.retain(|t| t.current(gap, instant));
        if let Some(t) = s.timed.iter_mut().find(|t| t.at == at) {
            return match &t.state {
                TimedState::Pending | TimedState::Running => Err(preparing()),
                TimedState::Done(r) => {
                    t.answered = true;
                    Ok(Arc::clone(r))
                }
                TimedState::Failed(e) => {
                    t.answered = true;
                    Err(e.clone())
                }
            };
        }
        if s.timed.len() >= TIMED_SLOTS {
            match s.timed.iter().position(|t| t.ended.is_some() && t.answered) {
                Some(i) => {
                    s.timed.remove(i);
                }
                None => return Err(preparing()),
            }
        }
        s.timed.push(Timed::pending(at));
        self.shared.wake.notify_all();
        Err(preparing())
    }

    /// N3L-F03: the advice as of now, whatever time within [`LIVE_WITHIN`] the reader asked for. A request while the
    /// live evaluation waits or runs joins it; one within [`Schedule::live_gap`] after it ended gets its result (or
    /// its refusal); a later one starts a new evaluation as of its time. One evaluation thus serves every reader
    /// asking within the gap, a reader cannot restart or replace another reader's, and two start at least the gap
    /// apart.
    fn live(&self, s: &mut WorkerState, at: Timestamp) -> Result<Arc<AdviceReply>, Refusal> {
        let now = self.shared.now();
        // Item 254: the reader of a Refresh is a client that is present.
        s.kept.refresh_asked(now);
        if let Some(l) = &s.live {
            let recent = l
                .ended
                .is_some_and(|e| now.saturating_duration_since(e) < self.shared.schedule.live_gap);
            match &l.state {
                TimedState::Pending | TimedState::Running => return Err(preparing()),
                TimedState::Done(r) if recent => return Ok(Arc::clone(r)),
                TimedState::Failed(e) if recent => return Err(e.clone()),
                TimedState::Done(_) | TimedState::Failed(_) => {}
            }
        }
        s.live = Some(Timed::pending(at));
        self.shared.wake.notify_all();
        Err(preparing())
    }

    /// Asks the worker to stop: no new evaluation, the running one is interrupted.
    pub fn request_stop(&self) {
        let mut s = self.shared.lock();
        s.stop = true;
        if let Some(i) = &s.interrupt {
            i.interrupt();
        }
        self.shared.wake.notify_all();
    }

    /// [`Worker::request_stop`], then waits up to `wait` for the worker; returns 1 when it still runs.
    pub fn stop_within(&self, wait: Duration) -> usize {
        self.request_stop();
        let deadline = Instant::now() + wait;
        let mut slot = self.thread.lock().unwrap_or_else(PoisonError::into_inner);
        let Some(handle) = slot.take() else {
            return 0;
        };
        while !handle.is_finished() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(10));
        }
        if handle.is_finished() {
            let _ = handle.join();
            0
        } else {
            1
        }
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        self.request_stop();
    }
}

/// What the worker runs next.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Run {
    /// The kept result, as of the job's time: why it runs, and the changes it will hold ([`Kept::start`]).
    Kept(&'static str, u64),
    /// The advice as of a given time ([`Worker::timed`]), and the changes it will hold ([`Kept::token`]) if it
    /// becomes the kept result (a time that is the service's now when its evaluation starts).
    Timed(Timestamp, u64),
    /// The advice as of now, of the shared live slot ([`Worker::live`]), and the changes it will hold
    /// ([`Kept::token`]) if it becomes the kept result.
    Live(Timestamp, u64),
    /// The reading of the facts a user fixes ([`FactsWatch`]); no evaluation.
    Facts,
}

/// Waits for the next evaluation (the advice as of now first, then the oldest waiting time: a client waits for
/// them); `None` once stopped. The live slot cannot hold the others back: after its evaluation it answers from
/// the result for [`Schedule::live_gap`], so a waiting request for a given time runs next. TIMED-SLOT: nor can the
/// times hold the kept result back: once it is due, it runs right after an evaluation for a given time. Item 254:
/// the kept result is due by [`Kept::poll`], and with nothing due and no reading of the facts to come the wait has
/// no time-out: the thread sleeps until a request or a change. Item 502: a timed wait does not count a sleep of the
/// PC while the clock does, so the host's resume ends it ([`Trigger::resumed`]) and what fell due meanwhile runs.
fn next(shared: &WorkerShared, log: &Logger) -> Option<Run> {
    let mut s = shared.lock();
    loop {
        if s.stop {
            return None;
        }
        if std::mem::take(&mut s.resumed) {
            drop(s);
            log.debug("advice", RESUMED_TEXT);
            s = shared.lock();
            continue;
        }
        if let Some(t) = s.live.as_mut()
            && matches!(t.state, TimedState::Pending)
        {
            t.state = TimedState::Running;
            let at = t.at;
            s.running = true;
            s.after_timed = false;
            let token = s.kept.token();
            return Some(Run::Live(at, token));
        }
        let now = shared.now();
        let due = s.kept.poll(now, &shared.schedule);
        let kept_due = matches!(due, Due::Run(_));
        if !(kept_due && s.after_timed)
            && let Some(t) = s
                .timed
                .iter_mut()
                .find(|t| matches!(t.state, TimedState::Pending))
        {
            t.state = TimedState::Running;
            let at = t.at;
            s.running = true;
            s.after_timed = true;
            let token = s.kept.token();
            return Some(Run::Timed(at, token));
        }
        let until = match due {
            Due::Run(reason) => {
                let token = s.kept.start();
                s.running = true;
                s.after_timed = false;
                return Some(Run::Kept(reason, token));
            }
            Due::At(at) => Some(at),
            Due::Idle => None,
        };
        if s.facts_due.is_some_and(|at| now >= at) {
            // The next reading is set when this one ended (`control_loop`).
            s.facts_due = None;
            return Some(Run::Facts);
        }
        let until = match (until, s.facts_due) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        };
        s = match until {
            Some(at) => {
                shared
                    .wake
                    .wait_timeout(s, at.saturating_duration_since(now))
                    .unwrap_or_else(PoisonError::into_inner)
                    .0
            }
            None => shared.wake.wait(s).unwrap_or_else(PoisonError::into_inner),
        };
    }
}

fn control_loop(
    shared: &WorkerShared,
    log: &Logger,
    record: &Evaluations,
    jobs: &dyn Fn() -> Option<Job>,
    evaluate: &Evaluate,
    facts: Option<&FactsWatch>,
) {
    while let Some(run) = next(shared, log) {
        if run == Run::Facts {
            read_facts(shared, log, facts);
            continue;
        }
        let Some(job) = jobs() else {
            return;
        };
        let read_again = run_one(shared, log, record, job, run, evaluate);
        let mut s = shared.lock();
        s.running = false;
        s.interrupt = None;
        // An evaluation as of now read the facts a user fixes itself (LC-06): the watch's next reading counts from
        // its end.
        if read_again && facts.is_some() {
            s.facts_due = shared.now().checked_add(shared.schedule.facts_every);
        }
    }
}

/// One reading of the facts a user fixes, on the control thread ([`FactsWatch`]): a change marks the kept result
/// out of date, as an inventory snapshot with other facts does. A panic of the reading is logged and counts as no
/// change (AGENTS.md section 15); the next reading is [`Schedule::facts_every`] after this one ended.
fn read_facts(shared: &WorkerShared, log: &Logger, facts: Option<&FactsWatch>) {
    let changed = facts.is_some_and(|read| {
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| read())).unwrap_or_else(|_| {
            log.warn("advice", "the reading of the inventory facts panicked");
            false
        })
    });
    let now = shared.now();
    let mut s = shared.lock();
    s.facts_due = facts.and_then(|_| now.checked_add(shared.schedule.facts_every));
    if changed
        && s.kept.changed(
            now,
            "inventory facts changed",
            Change::Configuration,
            &shared.schedule,
        )
    {
        shared.wake.notify_all();
    }
}

/// The result of one evaluation thread: the reply or the refusal, its part times, and whether it panicked.
type Outcome = (Result<AdviceReply, Refusal>, Timings);

/// The refusal an `Advice` request for a given time gets when its evaluation did not keep a result.
fn timed_refusal(outcome: EvaluationOutcome, error: Refusal) -> Refusal {
    match outcome {
        EvaluationOutcome::Stopped => {
            (ErrorCode::Unavailable, "the service is stopping".to_owned())
        }
        EvaluationOutcome::DeadlinePassed => (
            ErrorCode::Internal,
            format!(
                "the advice as of that time could not be prepared ({})",
                error.1
            ),
        ),
        _ => error,
    }
}

/// How one evaluation ended ([`settle`]).
struct Ended {
    line: EvaluationLine,
    error: Option<String>,
    result: Result<AdviceReply, Refusal>,
    /// Its result becomes the kept result when it is newer (an evaluation as of now, LC-06).
    adopt: bool,
    /// Its end in awake time ([`AwakeCount::end`], item 502): the end on the clock, earlier by a sleep of the PC
    /// that fell during the evaluation.
    end: Instant,
}

/// Records how one evaluation ended: in `record` (the kept result's or a given time's), and in the worker's state
/// (the kept result, or the slot of its time, which nothing removes while its evaluation runs). Item 502: the kept
/// result and the advice as of now count their age from the end in awake time, so a result evaluated across a sleep
/// is as old as its time says, and the schedule's gaps and back-off count from that end as well; the answer for a
/// given time, which a sleep does not age, is held [`Schedule::live_gap`] from the end on the clock.
fn settle(shared: &WorkerShared, record: &Evaluations, run: Run, ended: Ended) {
    let Ended {
        line,
        error,
        result,
        adopt,
        end,
    } = ended;
    let outcome = line.outcome;
    match run {
        Run::Facts => {}
        Run::Kept(_, token) => {
            record.finished(line, result.as_ref().ok().map(|r| r.at));
            let mut s = shared.lock();
            let kept = result.is_ok();
            match result {
                Ok(reply) => {
                    s.result = Some(Arc::new(reply));
                    s.failed = None;
                }
                Err(_) if s.result.is_none() && outcome != EvaluationOutcome::Stopped => {
                    s.failed = error;
                }
                Err(_) => {}
            }
            // Item 254: the next evaluation is planned from this end (the retry, a change that arrived meanwhile
            // after its gap, else the fallback).
            s.kept.ended(end, token, kept, &shared.schedule);
        }
        Run::Timed(at, token) | Run::Live(at, token) => {
            record.finished_timed(line);
            let mut s = shared.lock();
            let mut adopted = None;
            let slot = match run {
                Run::Live(..) => s.live.as_mut(),
                _ => s.timed.iter_mut().find(|t| t.at == at),
            };
            if let Some(t) = slot
                && t.at == at
                && matches!(t.state, TimedState::Running)
            {
                t.ended = Some(match run {
                    Run::Live(..) => end,
                    _ => shared.now(),
                });
                t.state = match result {
                    Ok(reply) => {
                        let reply = Arc::new(reply);
                        if adopt {
                            adopted = Some(Arc::clone(&reply));
                        }
                        TimedState::Done(reply)
                    }
                    Err((code, e)) => {
                        TimedState::Failed(timed_refusal(outcome, (code, error.unwrap_or(e))))
                    }
                };
            }
            // LC-06: the advice as of now that a Refresh asked for is newer than the kept result: the next `Advice`
            // request without a time must not bring the older one back.
            if let Some(reply) = adopted
                && s.result.as_ref().is_none_or(|kept| kept.at <= reply.at)
            {
                s.result = Some(reply);
                s.failed = None;
                // Item 254: it counts as the kept result's evaluation, with the changes it started with.
                s.kept.adopted(end, token, &shared.schedule);
            }
        }
    }
}

/// Runs one evaluation on its own below-normal thread and waits for it, interrupting it past the deadline (in awake
/// time, [`AwakeCount`]) or on a stop (repeated every [`SLICE`]: SQLite drops an interrupt that arrives between
/// statements). `job.at` is when it starts; an evaluation for a given time is evaluated as of that time. Its times
/// are recorded on the worker's clock and leave out what the awake count left out (item 502). Returns whether the
/// evaluation had the facts a user fixes read again (its job's refresh).
fn run_one(
    shared: &WorkerShared,
    log: &Logger,
    record: &Evaluations,
    mut job: Job,
    run: Run,
    evaluate: &Evaluate,
) -> bool {
    if run == Run::Facts {
        // Not an evaluation (`control_loop` reads the facts itself).
        return false;
    }
    let interrupt = Interrupt::new();
    shared.lock().interrupt = Some(Arc::clone(&interrupt));
    record.started();
    let started = job.at;
    let adopt = matches!(run, Run::Timed(at, _) | Run::Live(at, _) if is_live(at, started));
    let reason = match run {
        Run::Kept(reason, _) => reason,
        Run::Timed(at, _) | Run::Live(at, _) => {
            job.refresh = live_refresh(job.refresh.as_ref(), at, started);
            job.at = at;
            if matches!(run, Run::Live(..)) {
                "as of now"
            } else {
                "for a given time"
            }
        }
        Run::Facts => "facts",
    };
    let read_again = job.refresh.is_some();
    let (tx, rx) = mpsc::channel::<Outcome>();
    let thread_interrupt = Arc::clone(&interrupt);
    let thread_evaluate = Arc::clone(evaluate);
    let thread_clock = Arc::clone(&shared.clock);
    let spawned = std::thread::Builder::new()
        .name("perfy-advice".to_owned())
        .spawn(move || {
            let low = perfy_win::sched::below_normal_priority();
            let out = perfy_store::interrupt::scope(&thread_interrupt, || {
                crate::advice_timing::record_on(&thread_clock, || {
                    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| thread_evaluate(&job)))
                        .unwrap_or_else(|_| {
                            Err((ErrorCode::Internal, "the evaluation panicked".to_owned()))
                        })
                })
            });
            let _ = tx.send(out);
            low
        });
    let handle = match spawned {
        Ok(h) => h,
        Err(e) => {
            let text = format!("advice evaluation ({reason}) not started: {e}");
            log.warn("advice", &text);
            let line = evaluation_line(
                started,
                &Timings::default(),
                EvaluationOutcome::Failed,
                Some(&text),
            );
            let refusal = (ErrorCode::Internal, text.clone());
            let ended = Ended {
                line,
                error: Some(text),
                result: Err(refusal),
                adopt: false,
                end: shared.now(),
            };
            settle(shared, record, run, ended);
            return false;
        }
    };
    // Item 502 (BC-2680): the deadline counts the awake time since the start, look by look.
    let mut count = AwakeCount::new(shared.now());
    let (mut past, mut stopped) = (false, false);
    let received = loop {
        match rx.recv_timeout(SLICE) {
            Ok(out) => break Some(out),
            Err(mpsc::RecvTimeoutError::Disconnected) => break None,
            Err(mpsc::RecvTimeoutError::Timeout) => {
                past |= count.look(shared.now()) >= shared.schedule.deadline;
                stopped |= shared.lock().stop;
                if past || stopped {
                    interrupt.interrupt();
                }
            }
        }
    };
    // The step up to the end counts as the others do.
    count.look(shared.now());
    // A stop interrupts the job directly (`Worker::request_stop`), possibly before a slice saw it.
    stopped |= interrupt.is_interrupted() && shared.lock().stop;
    let priority = handle.join().ok();
    if let Some(Err(e)) = priority {
        log.warn("advice", &format!("advice thread priority unchanged: {e}"));
    }
    let (result, mut timings) = received.unwrap_or_else(|| {
        (
            Err((
                ErrorCode::Internal,
                "the evaluation thread ended".to_owned(),
            )),
            Timings::default(),
        )
    });
    // Item 502 (BC-2680): a sleep of the PC during the evaluation is not part of its times.
    let left_out = count.leave_out_of(&mut timings);
    let outcome = match &result {
        Ok(_) => EvaluationOutcome::Done,
        Err(_) if stopped => EvaluationOutcome::Stopped,
        Err(_) if past => EvaluationOutcome::DeadlinePassed,
        Err(_) => EvaluationOutcome::Failed,
    };
    let error = match (&result, outcome) {
        (Ok(_), _) => None,
        (Err(_), EvaluationOutcome::DeadlinePassed) => Some(format!(
            "not finished within {} s",
            shared.schedule.deadline.as_secs()
        )),
        (Err((_, e)), _) => Some(e.clone()),
    };
    let mut text = log_text(&format!("advice evaluation ({reason})"), outcome, &timings);
    if !left_out.is_zero() {
        text.push_str(&left_out_note(left_out));
    }
    match &error {
        None => log.info("advice", &text),
        Some(e) => log.warn("advice", &format!("{text} ({e})")),
    }
    let line = evaluation_line(started, &timings, outcome, error.as_deref());
    let ended = Ended {
        line,
        error,
        result,
        adopt,
        end: count.end(),
    };
    settle(shared, record, run, ended);
    read_again
}

/// The log line's note of the time left out of an evaluation's times (item 502): "; 36000.00 s left out (the PC
/// slept, or the worker did not run)".
fn left_out_note(left_out: Duration) -> String {
    format!(
        "; {:.2} s left out (the PC slept, or the worker did not run)",
        left_out.as_secs_f64()
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The longest a test waits for an event it caused (BC-87): far above the expected time, and it is reached
    /// only when the event never comes. The evaluation thread runs below normal priority, and under 64 busy
    /// processes on 32 logical processors one evaluation took several seconds (three in 10 s), so a cap of 10 s
    /// ended tests that only needed more time. It stays well below the hang limit of the default nextest profile
    /// (120 s, `.config/nextest.toml`), and a wait that reaches it fails the test at once ([`assert_waiting`]) or is
    /// followed by the test's assertion, so a test whose event never comes fails with its own message, not as a
    /// nextest TIMEOUT without one, and two waits never add up to the hang limit.
    const WAIT: Duration = Duration::from_secs(60);

    /// Fails the test with `what` it waited for once `start` is [`WAIT`] ago.
    #[track_caller]
    fn assert_waiting(start: Instant, what: &str) {
        assert!(start.elapsed() < WAIT, "waited {WAIT:?} for {what}");
    }

    fn timings() -> Timings {
        Timings {
            parts: vec![
                ("memory (D4)", Duration::from_millis(2100)),
                ("cross scan", Duration::from_millis(1500)),
            ],
            total: Duration::from_millis(4210),
            ..Timings::default()
        }
    }

    #[test]
    fn the_log_line_names_the_outcome_the_total_and_each_part() {
        assert_eq!(
            log_text("advice evaluation", EvaluationOutcome::Done, &timings()),
            "advice evaluation done in 4.21 s: memory (D4) 2.10 s, cross scan 1.50 s"
        );
    }

    #[test]
    fn the_status_keeps_the_last_evaluation_and_the_last_result_time() {
        let e = Evaluations::default();
        let t = Timestamp::from_secs(1_791_115_200);
        e.started();
        assert!(e.status().running);
        e.finished(
            evaluation_line(t, &timings(), EvaluationOutcome::Done, None),
            Some(t),
        );
        e.finished(
            evaluation_line(t, &timings(), EvaluationOutcome::Failed, Some("read error")),
            None,
        );
        let s = e.status();
        let last = s.last.expect("last");
        assert_eq!(
            (
                s.computed_at,
                s.running,
                s.evaluations,
                last.outcome,
                last.parts.len()
            ),
            (Some(t), false, 2, EvaluationOutcome::Failed, 2)
        );
        assert_eq!(last.total_us, 4_210_000);
    }

    const T0: i64 = 1_791_115_200;

    fn reply(at: Timestamp) -> AdviceReply {
        AdviceReply {
            at,
            inventory_at: None,
            from: at,
            to: at,
            versions: Vec::new(),
            inputs: Vec::new(),
            day0: Vec::new(),
            workloads: Vec::new(),
            cross: Vec::new(),
            events: Vec::new(),
        }
    }

    /// A schedule without settle time or gaps; nothing runs until a test asks (item 254).
    fn schedule(deadline: Duration) -> Schedule {
        Schedule {
            deadline,
            settle: Duration::ZERO,
            min_gap: Duration::ZERO,
            telemetry_gap: Duration::ZERO,
            live_gap: Duration::from_secs(60),
            ..Schedule::default()
        }
    }

    fn jobs() -> Option<Job> {
        Some(Job {
            db: PathBuf::new(),
            shared: Arc::new(SharedOpenBlock::new()),
            at: Timestamp::from_secs(T0),
            now: Timestamp::from_secs(T0),
            refresh: None,
        })
    }

    /// An evaluation that runs until its job is interrupted (at most 20 s), as a slow store read does.
    fn until_interrupted() -> Evaluate {
        Arc::new(|_: &Job| {
            let start = Instant::now();
            while start.elapsed() < Duration::from_secs(20) {
                if perfy_store::interrupt::interrupted() {
                    return Err((ErrorCode::Internal, "interrupted".to_owned()));
                }
                std::thread::sleep(Duration::from_millis(5));
            }
            Err((ErrorCode::Internal, "never interrupted".to_owned()))
        })
    }

    /// An evaluation that answers at once and counts its runs.
    fn counting(runs: &Arc<std::sync::atomic::AtomicU32>) -> Evaluate {
        let runs = Arc::clone(runs);
        Arc::new(move |job: &Job| {
            runs.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Ok(reply(job.at))
        })
    }

    /// Waits for `f` on the status; fails the test with the last status after [`WAIT`].
    #[track_caller]
    fn wait_for(record: &Evaluations, f: impl Fn(&AdviceStatusReply) -> bool) -> AdviceStatusReply {
        let start = Instant::now();
        loop {
            let s = record.status();
            if f(&s) {
                return s;
            }
            assert_waiting(start, &format!("the status, last {s:?}"));
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    fn start(schedule: Schedule, evaluate: Evaluate) -> (Worker, Arc<Evaluations>) {
        let record = Arc::new(Evaluations::default());
        let w = Worker::start(
            schedule,
            crate::logging::null(),
            Arc::clone(&record),
            jobs,
            evaluate,
            None,
        )
        .expect("worker");
        (w, record)
    }

    /// The deadline interrupts a running evaluation; with no result kept, the request's refusal names it.
    #[test]
    fn an_evaluation_past_its_deadline_is_interrupted_and_reported() {
        let (w, record) = start(schedule(Duration::from_millis(200)), until_interrupted());
        assert_eq!(w.kept().map(|r| r.at), Err(preparing()));
        let s = wait_for(&record, |s| s.evaluations > 0);
        let last = s.last.expect("an evaluation ended");
        assert_eq!(last.outcome, EvaluationOutcome::DeadlinePassed);
        assert!(
            last.total_us < 15_000_000,
            "ended after {} us",
            last.total_us
        );
        assert!(w.result().is_none());
        let (code, detail) = w.kept().map(|r| r.at).expect_err("no result");
        assert_eq!(code, ErrorCode::Internal, "{detail}");
        assert!(detail.contains("not finished within"), "{detail}");
        // Item 254: the retry waits its back-off, one minute after the first failure.
        assert!(detail.ends_with("tries again in about 1 min"), "{detail}");
    }

    const MIN: Duration = Duration::from_secs(60);
    const HOUR: Duration = Duration::from_secs(3600);

    /// The worker's clock, which a test moves forward to stand for a sleep of the PC: `Instant` counts the sleep,
    /// while the worker's timed waits and its looks at a running evaluation end no sooner (BC-3292). It counts its
    /// readings, which tell a test when the worker looked at it.
    #[derive(Clone, Default)]
    struct SleepClock {
        slept: Arc<Mutex<Duration>>,
        reads: Arc<std::sync::atomic::AtomicU64>,
    }

    impl SleepClock {
        fn now(&self) -> Now {
            let clock = self.clone();
            Arc::new(move || {
                clock
                    .reads
                    .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                Instant::now() + *clock.slept.lock().unwrap_or_else(PoisonError::into_inner)
            })
        }

        /// The PC sleeps for `d`.
        fn sleep(&self, d: Duration) {
            *self.slept.lock().unwrap_or_else(PoisonError::into_inner) += d;
        }

        fn reads(&self) -> u64 {
            self.reads.load(std::sync::atomic::Ordering::SeqCst)
        }

        /// Waits until the clock was read `n` more times; fails after [`WAIT`] (in an evaluation, the worker turns
        /// the panic into a failed evaluation, and the panic's message is printed with the test's output).
        #[track_caller]
        fn wait_reads(&self, n: u64) {
            let until = self.reads() + n;
            let start = Instant::now();
            while self.reads() < until {
                assert_waiting(start, &format!("{n} readings of the clock"));
                std::thread::sleep(Duration::from_millis(5));
            }
        }

        /// In an evaluation: the PC sleeps for `d` between two looks of the control thread at the evaluation, after
        /// the control thread's reading at its start (a sleep before that reading would be part of no step, and a
        /// deadline read from the clock would pass the test), and resumes for three more looks.
        fn sleep_during_evaluation(&self, d: Duration) {
            self.wait_reads(1);
            self.sleep(d);
            self.wait_reads(3);
        }

        /// Waits until the clock was not read for 200 ms: the worker waits for its next event. Fails after
        /// [`WAIT`].
        #[track_caller]
        fn quiet(&self) {
            let start = Instant::now();
            let (mut reads, mut since) = (self.reads(), Instant::now());
            while since.elapsed() < Duration::from_millis(200) {
                assert_waiting(start, "a pause of 200 ms in the readings of the clock");
                std::thread::sleep(Duration::from_millis(10));
                if self.reads() != reads {
                    (reads, since) = (self.reads(), Instant::now());
                }
            }
        }
    }

    /// [`start`] on `clock`.
    fn start_on_clock(
        clock: &SleepClock,
        schedule: Schedule,
        evaluate: Evaluate,
        facts: Option<FactsWatch>,
    ) -> (Worker, Arc<Evaluations>) {
        let record = Arc::new(Evaluations::default());
        let w = Worker::start_on(
            clock.now(),
            schedule,
            crate::logging::null(),
            Arc::clone(&record),
            jobs,
            evaluate,
            facts,
        )
        .expect("worker");
        (w, record)
    }

    /// Item 502 (BC-2680): the deadline of a running evaluation counts awake time only. Looks every 50 ms, with a
    /// 10-hour sleep after 10 s of them: the sleep counts 1 s, so the 60 s deadline passes 49 s of looks after the
    /// resume, not at the first look after it.
    #[test]
    fn a_ten_hour_sleep_counts_one_second_toward_the_deadline() {
        let deadline = Schedule::default().deadline;
        let start = Instant::now();
        let resume = start + Duration::from_secs(10) + 10 * HOUR;
        let looks = (1..=200)
            .map(|k| start + SLICE * k)
            .chain((0..2000).map(|k| resume + SLICE * k));
        let (mut awake, mut last) = (Duration::ZERO, start);
        let mut passed = None;
        for now in looks {
            awake = awake_after(awake, last, now);
            last = now;
            if awake >= deadline {
                passed = Some(now.saturating_duration_since(resume));
                break;
            }
        }
        assert_eq!(passed, Some(Duration::from_secs(49)));
    }

    /// Item 502: an evaluation keeps at most [`SKIPS_MAX`] steps left out for its times, whatever the number of
    /// long steps; a further one is joined to the last kept one, so none of the time left out is lost. Twenty steps
    /// of 3 s leave out 2 s each.
    #[test]
    fn an_evaluation_keeps_at_most_eight_steps_left_out() {
        let start = Instant::now();
        let mut count = AwakeCount::new(start);
        for k in 1..=20 {
            count.look(start + 3 * k * Duration::from_secs(1));
        }
        let left = count
            .skipped
            .iter()
            .fold(Duration::ZERO, |sum, s| sum + s.2);
        assert_eq!(
            (count.skipped.len(), left),
            (SKIPS_MAX, Duration::from_secs(40))
        );
    }

    /// Item 502 (BC-2680): an evaluation running when the PC sleeps 10 hours ends normally after the resume. Before,
    /// its deadline was a time on `Instant`, which counts the sleep: the first look after the resume interrupted it
    /// as past its deadline, and before a first result the requests got an error until the retry a minute later.
    #[test]
    fn an_evaluation_running_across_a_sleep_ends_normally() {
        let clock = SleepClock::default();
        let evaluate: Evaluate = {
            let clock = clock.clone();
            Arc::new(move |job: &Job| {
                clock.sleep_during_evaluation(10 * HOUR);
                if perfy_store::interrupt::interrupted() {
                    Err((ErrorCode::Internal, "interrupted".to_owned()))
                } else {
                    Ok(reply(job.at))
                }
            })
        };
        let (w, record) = start_on_clock(&clock, schedule(Duration::from_secs(60)), evaluate, None);
        assert_eq!(w.kept().map(|r| r.at), Err(preparing()));
        let s = wait_for(&record, |s| s.evaluations > 0);
        assert_eq!(
            s.last.map(|l| (l.outcome, l.error)),
            Some((EvaluationOutcome::Done, None))
        );
    }

    /// Item 502 (BC-2680): the result of an evaluation across a sleep of 10 hours is as old as its time once the PC
    /// resumed. The first request after the resume finds it out of date and is told the advice is being prepared;
    /// the evaluation it starts runs at once, the minimum gap (here 1 minute) counting from the end in awake time.
    /// Before, the result counted as computed at the resume, and the requests got it as current for an hour.
    #[test]
    fn a_result_evaluated_across_a_sleep_is_evaluated_again_at_the_first_request() {
        let clock = SleepClock::default();
        let runs = Arc::new(std::sync::atomic::AtomicU32::new(0));
        let evaluate: Evaluate = {
            let (clock, runs) = (clock.clone(), Arc::clone(&runs));
            Arc::new(move |_: &Job| {
                let n = runs.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                if n == 0 {
                    clock.sleep_during_evaluation(10 * HOUR);
                }
                Ok(reply(Timestamp::from_secs(T0 + i64::from(n))))
            })
        };
        let (w, record) = start_on_clock(
            &clock,
            Schedule {
                min_gap: MIN,
                ..schedule(Duration::from_secs(60))
            },
            evaluate,
            None,
        );
        assert_eq!(w.kept().map(|r| r.at), Err(preparing()));
        wait_for(&record, |s| s.evaluations > 0);
        let first = w.kept().map(|r| r.at);
        let start = Instant::now();
        let answer = loop {
            match w.kept().map(|r| r.at) {
                Err(e) if e == preparing() && start.elapsed() < WAIT => {
                    std::thread::sleep(Duration::from_millis(5));
                }
                other => break other,
            }
        };
        assert_eq!(
            (first, answer),
            (Err(preparing()), Ok(Timestamp::from_secs(T0 + 1)))
        );
    }

    /// Item 502 (BC-2680): the times of an evaluation across a sleep of 10 hours leave the sleep out, all but the
    /// second its deadline counts, from the part that held it. Before, that part and the total counted the sleep:
    /// about 36 000 s in the log line, `AdviceStatus` and the window's Health page.
    #[test]
    fn the_times_of_an_evaluation_across_a_sleep_leave_the_sleep_out() {
        let clock = SleepClock::default();
        let evaluate: Evaluate = {
            let clock = clock.clone();
            Arc::new(move |job: &Job| {
                crate::advice_timing::mark("before the sleep");
                clock.sleep_during_evaluation(10 * HOUR);
                crate::advice_timing::mark("across the sleep");
                Ok(reply(job.at))
            })
        };
        let (w, record) = start_on_clock(&clock, schedule(Duration::from_secs(60)), evaluate, None);
        assert_eq!(w.kept().map(|r| r.at), Err(preparing()));
        let last = wait_for(&record, |s| s.evaluations > 0).last;
        let longest = last
            .as_ref()
            .and_then(|l| l.parts.iter().map(|p| p.us).chain([l.total_us]).max());
        assert!(longest.is_some_and(|us| us < 10_000_000), "{last:?}");
    }

    /// Item 502 (review R501-7): the facts reading, 10 minutes ahead, falls due while the PC sleeps 10 hours. The
    /// worker's timed wait does not count the sleep, so it read the facts up to 10 minutes after the resume; the
    /// host's resume wakes it, and it reads them at once. Nothing is evaluated: no client asked (item 254).
    #[test]
    fn a_resume_reads_the_facts_that_fell_due_during_the_sleep_at_once() {
        let clock = SleepClock::default();
        let readings = Arc::new(std::sync::atomic::AtomicU32::new(0));
        let facts: FactsWatch = {
            let readings = Arc::clone(&readings);
            Arc::new(move || {
                readings.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                false
            })
        };
        let runs = Arc::new(std::sync::atomic::AtomicU32::new(0));
        let (w, _record) = start_on_clock(
            &clock,
            schedule(Duration::from_secs(60)),
            counting(&runs),
            Some(facts),
        );
        clock.quiet();
        clock.sleep(10 * HOUR);
        w.trigger().resumed();
        let start = Instant::now();
        while readings.load(std::sync::atomic::Ordering::SeqCst) == 0 {
            assert_waiting(start, "a reading of the facts after the resume");
            std::thread::sleep(Duration::from_millis(5));
        }
        clock.quiet();
        assert_eq!(
            (
                readings.load(std::sync::atomic::Ordering::SeqCst),
                runs.load(std::sync::atomic::Ordering::SeqCst)
            ),
            (1, 0)
        );
    }

    /// The evaluations within 10 s of a resume: a client asks once and the first evaluation (one that fails when
    /// `fails`) ends; the PC then sleeps 3 minutes, past the fallback (2 minutes after a result) or the retry (1
    /// minute after a failure), and resumes while the client still counts as present (for 5 minutes after its
    /// request).
    fn evaluations_after_a_short_sleep(fails: bool) -> u32 {
        let clock = SleepClock::default();
        let runs = Arc::new(std::sync::atomic::AtomicU32::new(0));
        let evaluate: Evaluate = {
            let runs = Arc::clone(&runs);
            Arc::new(move |job: &Job| {
                if runs.fetch_add(1, std::sync::atomic::Ordering::SeqCst) == 0 && fails {
                    Err((ErrorCode::Internal, "store read failed".to_owned()))
                } else {
                    Ok(reply(job.at))
                }
            })
        };
        let (w, record) = start_on_clock(
            &clock,
            Schedule {
                every: 2 * MIN,
                ..schedule(Duration::from_secs(60))
            },
            evaluate,
            None,
        );
        assert_eq!(w.kept().map(|r| r.at), Err(preparing()));
        wait_for(&record, |s| s.evaluations > 0);
        clock.quiet();
        clock.sleep(3 * MIN);
        w.trigger().resumed();
        wait_for(&record, |s| s.evaluations > 1).evaluations
    }

    /// Item 502 (review R501-7): the fallback falls due while the PC sleeps less than a client's attention; the
    /// resume wakes the worker, which evaluates the result again at once, the client being still present. Before,
    /// the worker waited out the rest of its wait, which did not count the sleep.
    #[test]
    fn a_resume_runs_the_fallback_that_fell_due_during_a_short_sleep() {
        assert_eq!(evaluations_after_a_short_sleep(false), 2);
    }

    /// Item 502 (review R501-7): the same for the retry after a failed first evaluation.
    #[test]
    fn a_resume_runs_the_retry_that_fell_due_during_a_short_sleep() {
        assert_eq!(evaluations_after_a_short_sleep(true), 2);
    }

    /// A stop interrupts the running evaluation, and the worker ends within the stop's wait.
    #[test]
    fn a_stop_interrupts_the_running_evaluation() {
        let (w, record) = start(schedule(Duration::from_secs(60)), until_interrupted());
        assert_eq!(w.kept().map(|r| r.at), Err(preparing()));
        let running = wait_for(&record, |s| s.running);
        assert!(running.running, "the evaluation did not start");
        let started = Instant::now();
        assert_eq!(
            w.stop_within(Duration::from_secs(15)),
            0,
            "the worker still runs"
        );
        assert!(started.elapsed() < Duration::from_secs(15));
        let last = record.status().last.expect("an evaluation ended");
        assert_eq!(last.outcome, EvaluationOutcome::Stopped);
    }

    /// Before the first result a request is told the advice is being prepared and starts the evaluation; then the
    /// result is kept with its time and answers the requests without another evaluation.
    #[test]
    fn the_first_request_starts_the_first_evaluation() {
        let runs = Arc::new(std::sync::atomic::AtomicU32::new(0));
        let (w, record) = start(schedule(Duration::from_secs(60)), counting(&runs));
        assert_eq!(
            w.kept().map(|r| r.at),
            Err((ErrorCode::Unavailable, ADVICE_PREPARING.to_owned()))
        );
        let s = wait_for(&record, |s| s.computed_at.is_some());
        assert_eq!(s.computed_at, Some(Timestamp::from_secs(T0)));
        for _ in 0..20 {
            assert_eq!(w.kept().map(|r| r.at), Ok(Timestamp::from_secs(T0)));
        }
        std::thread::sleep(Duration::from_millis(100));
        assert_eq!(runs.load(std::sync::atomic::Ordering::SeqCst), 1);
    }

    /// Item 254 (P-F01): nothing is evaluated until a client asks, whatever changes meanwhile (before it, an
    /// evaluation ran 15 s after the start and every 10 minutes); the first request then evaluates once, with
    /// every change.
    #[test]
    fn nothing_is_evaluated_until_a_client_asks() {
        let runs = Arc::new(std::sync::atomic::AtomicU32::new(0));
        let (w, record) = start(schedule(Duration::from_secs(60)), counting(&runs));
        let trigger = w.trigger();
        for _ in 0..5 {
            trigger.changed("settings change");
            trigger.telemetry("episode ended");
        }
        std::thread::sleep(Duration::from_millis(300));
        assert_eq!(
            (
                record.status().evaluations,
                runs.load(std::sync::atomic::Ordering::SeqCst)
            ),
            (0, 0),
            "evaluated without a client"
        );
        assert_eq!(w.kept().map(|r| r.at), Err(preparing()));
        let s = wait_for(&record, |s| s.computed_at.is_some());
        std::thread::sleep(Duration::from_millis(100));
        assert_eq!(
            (
                s.evaluations,
                runs.load(std::sync::atomic::Ordering::SeqCst)
            ),
            (1, 1)
        );
    }

    /// Item 254: a failed evaluation keeps the last result, which still answers, and is tried again after the
    /// back-off (here 400 ms, then 800 ms) while the client asks; the result of the retry that works replaces it.
    #[test]
    fn a_failed_evaluation_keeps_the_result_and_is_retried_after_its_back_off() {
        let starts: Arc<Mutex<Vec<Instant>>> = Arc::default();
        let seen = Arc::clone(&starts);
        let evaluate: Evaluate = Arc::new(move |job: &Job| {
            let mut starts = seen.lock().unwrap_or_else(PoisonError::into_inner);
            starts.push(Instant::now());
            match starts.len() {
                1 => Ok(reply(job.at)),
                2 | 3 => Err((ErrorCode::Internal, "store read failed".to_owned())),
                n => Ok(reply(Timestamp::from_secs(
                    T0 + i64::try_from(n).unwrap_or(0),
                ))),
            }
        });
        let retry = Duration::from_millis(400);
        let (w, record) = start(
            Schedule {
                retry,
                ..schedule(Duration::from_secs(60))
            },
            evaluate,
        );
        assert_eq!(w.kept().map(|r| r.at), Err(preparing()));
        wait_for(&record, |s| s.computed_at.is_some());
        w.trigger().changed("settings change");
        let failed = wait_for(&record, |s| s.evaluations >= 2);
        assert_eq!(
            failed.last.map(|l| l.outcome),
            Some(EvaluationOutcome::Failed)
        );
        assert_eq!(
            w.kept().map(|r| r.at),
            Ok(Timestamp::from_secs(T0)),
            "the last result is kept"
        );
        let s = wait_for(&record, |s| s.evaluations >= 4);
        assert_eq!(s.evaluations, 4);
        assert_eq!(w.kept().map(|r| r.at), Ok(Timestamp::from_secs(T0 + 4)));
        let t = starts
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        let gaps: Vec<Duration> = t
            .windows(2)
            .filter_map(|p| match p {
                [a, b] => Some(b.saturating_duration_since(*a)),
                _ => None,
            })
            .collect();
        assert!(
            gaps.get(1).is_some_and(|g| *g >= retry)
                && gaps.get(2).is_some_and(|g| *g >= 2 * retry),
            "{gaps:?}"
        );
    }

    /// Item 254: the first request after a pause (here 1.2 s without a request, the time a client counts as
    /// present) that finds a configuration change is told the advice is being prepared, until the evaluation it
    /// started ended; the answer then holds the change.
    #[test]
    fn the_first_request_after_a_pause_waits_for_the_evaluation_of_a_change() {
        let runs = Arc::new(std::sync::atomic::AtomicU32::new(0));
        let count = Arc::clone(&runs);
        let evaluate: Evaluate = Arc::new(move |_: &Job| {
            let n = count.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Ok(reply(Timestamp::from_secs(T0 + i64::from(n))))
        });
        let attention = Duration::from_millis(1200);
        let (w, record) = start(
            Schedule {
                attention,
                ..schedule(Duration::from_secs(60))
            },
            evaluate,
        );
        assert_eq!(w.kept().map(|r| r.at), Err(preparing()));
        wait_for(&record, |s| s.computed_at.is_some());
        std::thread::sleep(attention + Duration::from_millis(100));
        w.trigger().changed("settings change");
        std::thread::sleep(Duration::from_millis(200));
        assert_eq!(record.status().evaluations, 1, "evaluated without a client");
        assert_eq!(
            w.kept().map(|r| r.at),
            Err(preparing()),
            "answered without the change"
        );
        let start = Instant::now();
        let answer = loop {
            match w.kept().map(|r| r.at) {
                Err(e) if e == preparing() && start.elapsed() < WAIT => {
                    std::thread::sleep(Duration::from_millis(5));
                }
                other => break other,
            }
        };
        assert_eq!(answer, Ok(Timestamp::from_secs(T0 + 1)));
        assert_eq!(runs.load(std::sync::atomic::Ordering::SeqCst), 2);
    }

    /// Item 254: the facts a user fixes are read again at their own pace, with or without a client, and never
    /// evaluate by themselves; a reading that finds a change marks the result out of date, so the next request
    /// waits for an evaluation. A reading that panics is contained and the next one runs (AGENTS.md section 15).
    #[test]
    fn the_facts_are_read_at_their_pace_and_a_change_is_evaluated_when_a_client_asks() {
        let runs = Arc::new(std::sync::atomic::AtomicU32::new(0));
        let readings = Arc::new(std::sync::atomic::AtomicU32::new(0));
        let facts: FactsWatch = {
            let readings = Arc::clone(&readings);
            Arc::new(move || {
                match readings.fetch_add(1, std::sync::atomic::Ordering::SeqCst) {
                    0 => std::panic::panic_any("injected fault: facts reading"),
                    // The ninth reading, 900 ms after the start at the earliest, finds other facts: the client
                    // of the first request is gone by then.
                    n => n == 8,
                }
            })
        };
        let record = Arc::new(Evaluations::default());
        let attention = Duration::from_millis(500);
        let w = Worker::start(
            Schedule {
                facts_every: Duration::from_millis(100),
                attention,
                ..schedule(Duration::from_secs(60))
            },
            crate::logging::null(),
            Arc::clone(&record),
            jobs,
            counting(&runs),
            Some(facts),
        )
        .expect("worker");
        assert_eq!(w.kept().map(|r| r.at), Err(preparing()));
        wait_for(&record, |s| s.computed_at.is_some());
        // The readings go on after the panic and without a client; the ninth one finds a change.
        let start = Instant::now();
        while readings.load(std::sync::atomic::Ordering::SeqCst) < 10 && start.elapsed() < WAIT {
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(
            readings.load(std::sync::atomic::Ordering::SeqCst) >= 10,
            "the readings stopped"
        );
        assert_eq!(
            runs.load(std::sync::atomic::Ordering::SeqCst),
            1,
            "a reading evaluated by itself"
        );
        assert_eq!(
            w.kept().map(|r| r.at),
            Err(preparing()),
            "the changed facts are evaluated first"
        );
        let s = wait_for(&record, |s| s.evaluations >= 2);
        assert_eq!(s.evaluations, 2);
    }

    /// LC-06: the advice as of now that a Refresh asks for reads the machine again and becomes the kept result, so
    /// the `Advice` request without a time does not bring the older result back; the advice as of another time
    /// neither reads the machine nor replaces the kept result.
    #[test]
    fn a_refresh_reads_the_machine_and_replaces_the_kept_result_a_past_time_does_not() {
        let seen: Arc<Mutex<Vec<(Timestamp, bool)>>> = Arc::default();
        let log = Arc::clone(&seen);
        let evaluate: Evaluate = Arc::new(move |job: &Job| {
            log.lock()
                .expect("log")
                .push((job.at, job.refresh.is_some()));
            Ok(reply(job.at))
        });
        let refresh: Arc<dyn crate::advice_cmd::Refresh> =
            Arc::new(|_: &perfy_model::inventory::Snapshot| {
                crate::advice_cmd::Refreshed::Stored("a test".to_owned())
            });
        let record = Arc::new(Evaluations::default());
        let w = Worker::start(
            schedule(Duration::from_secs(60)),
            crate::logging::null(),
            Arc::clone(&record),
            move || {
                Some(Job {
                    db: PathBuf::new(),
                    shared: Arc::new(SharedOpenBlock::new()),
                    at: Timestamp::from_secs(T0),
                    now: Timestamp::from_secs(T0),
                    refresh: Some(Arc::clone(&refresh)),
                })
            },
            evaluate,
            None,
        )
        .expect("worker");
        assert_eq!(w.kept().map(|r| r.at), Err(preparing()));
        wait_for(&record, |s| s.computed_at.is_some());
        let ask = |at: Timestamp| {
            let start = Instant::now();
            loop {
                match w.timed(at, Timestamp::from_secs(T0)) {
                    Ok(r) => return r,
                    Err(_) if start.elapsed() < WAIT => {
                        std::thread::sleep(Duration::from_millis(5));
                    }
                    Err(e) => panic!("{e:?}"),
                }
            }
        };
        let now_ish = Timestamp::from_secs(T0 + 30);
        assert_eq!(ask(now_ish).at, now_ish);
        assert_eq!(w.result().map(|r| r.at), Some(now_ish), "adopted");
        let past = Timestamp::from_secs(T0 - 3600);
        assert_eq!(ask(past).at, past);
        assert_eq!(w.result().map(|r| r.at), Some(now_ish), "not adopted");
        // Item 254: the adopted result counts as the kept result's evaluation: a request gets it at once.
        assert_eq!(w.kept().map(|r| r.at), Ok(now_ish));
        assert_eq!(
            seen.lock().expect("log").as_slice(),
            [
                (Timestamp::from_secs(T0), true),
                (now_ish, true),
                (past, false)
            ]
        );
    }

    /// ADVICE-PARTS (BC-1112): a change that arrives while an evaluation runs is evaluated at least the minimum gap
    /// after that evaluation ends, not at once.
    #[test]
    fn a_change_during_a_run_waits_the_minimum_gap_after_it() {
        let times: Arc<Mutex<Vec<(Instant, Instant)>>> = Arc::default();
        let seen = Arc::clone(&times);
        // The first run's start is signalled by the evaluation itself: its "running" status lasts 300 ms, which a
        // poll of the status can miss on a loaded machine (BC-98).
        let began = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let signal = Arc::clone(&began);
        let evaluate: Evaluate = Arc::new(move |job: &Job| {
            let start = Instant::now();
            signal.store(true, std::sync::atomic::Ordering::SeqCst);
            std::thread::sleep(Duration::from_millis(300));
            seen.lock()
                .unwrap_or_else(PoisonError::into_inner)
                .push((start, Instant::now()));
            Ok(reply(job.at))
        });
        let gap = Duration::from_millis(700);
        let (w, record) = start(
            Schedule {
                min_gap: gap,
                ..schedule(Duration::from_secs(60))
            },
            evaluate,
        );
        assert_eq!(w.kept().map(|r| r.at), Err(preparing()));
        let waiting = Instant::now();
        while !began.load(std::sync::atomic::Ordering::SeqCst) {
            assert!(waiting.elapsed() < WAIT, "the evaluation did not start");
            std::thread::sleep(Duration::from_millis(1));
        }
        w.trigger().changed("settings change");
        let s = wait_for(&record, |s| s.evaluations >= 2);
        assert_eq!(s.evaluations, 2, "the change was not evaluated");
        let t = times.lock().unwrap_or_else(PoisonError::into_inner).clone();
        let (Some((_, first_end)), Some((second_start, _))) = (t.first(), t.get(1)) else {
            panic!("two evaluations: {t:?}");
        };
        let waited = second_start.saturating_duration_since(*first_end);
        assert!(
            waited >= gap,
            "the second started {waited:?} after the first"
        );
    }

    /// ADVICE-PARTS (BC-1112): an evaluation for a given time, run while the worker's evaluation runs, neither ends
    /// the worker's "running" nor replaces its record: the status keeps the worker's last evaluation.
    #[test]
    fn an_evaluation_for_a_given_time_keeps_the_worker_record() {
        let record = Evaluations::default();
        let t = Timestamp::from_secs(T0);
        record.started();
        record.finished(
            evaluation_line(t, &timings(), EvaluationOutcome::Done, None),
            Some(t),
        );
        // The worker's next evaluation runs while a request with a time is evaluated on the pool (on a store
        // that does not exist, so it fails).
        record.started();
        let dir = perfy_testkit::TestDir::new("advice-bg-timed-record");
        let shared = Arc::new(SharedOpenBlock::new());
        let timed = evaluate_timed(
            (&dir.join("missing.db"), &shared),
            Timestamp::from_secs(T0 - 3600),
            t,
            true,
            &crate::logging::null(),
            &record,
            None,
        );
        assert!(timed.is_err(), "{timed:?}");
        let s = record.status();
        let last = s.last.expect("the worker's evaluation");
        assert_eq!(
            (s.running, s.computed_at, last.outcome, s.evaluations),
            (true, Some(t), EvaluationOutcome::Done, 2)
        );
        let timed = record.last_timed().expect("the timed evaluation's record");
        assert_eq!(timed.outcome, EvaluationOutcome::Failed);
    }

    /// Asks `w` for the advice as of `at` until the answer is not "being prepared"; fails after [`WAIT`].
    #[track_caller]
    fn timed_answer(w: &Worker, at: Timestamp) -> Result<Arc<AdviceReply>, Refusal> {
        let start = Instant::now();
        loop {
            match w.timed(at, Timestamp::from_secs(T0)) {
                Err((ErrorCode::Unavailable, e)) if e == ADVICE_PREPARING => {
                    assert_waiting(start, &format!("the advice as of {at:?}"));
                    std::thread::sleep(Duration::from_millis(5));
                }
                other => return other,
            }
        }
    }

    /// ADVICE-PARTS: a request for a given time is evaluated by the worker as of that time and answered once ready,
    /// again from the slot without a second evaluation; the kept result and its status stay untouched.
    #[test]
    fn a_request_for_a_given_time_is_evaluated_by_the_worker() {
        let runs = Arc::new(std::sync::atomic::AtomicU32::new(0));
        let (w, record) = start(schedule(Duration::from_secs(60)), counting(&runs));
        let at = Timestamp::from_secs(T0 - 86_400);
        assert_eq!(
            w.timed(at, Timestamp::from_secs(T0)).map(|r| r.at),
            Err((ErrorCode::Unavailable, ADVICE_PREPARING.to_owned()))
        );
        let first = timed_answer(&w, at).map(|r| r.at);
        let again = w.timed(at, Timestamp::from_secs(T0)).map(|r| r.at);
        assert_eq!((first, again), (Ok(at), Ok(at)));
        assert_eq!(runs.load(std::sync::atomic::Ordering::SeqCst), 1);
        assert!(w.result().is_none(), "not the kept result");
        let s = record.status();
        assert_eq!((s.computed_at, s.last.is_none()), (None, true));
        assert_eq!(
            record.last_timed().map(|l| l.outcome),
            Some(EvaluationOutcome::Done)
        );
    }

    /// `evaluate`, recording the time of each job in `seen`.
    fn recording(evaluate: Evaluate, seen: &Arc<Mutex<Vec<Timestamp>>>) -> Evaluate {
        let seen = Arc::clone(seen);
        Arc::new(move |job: &Job| {
            seen.lock()
                .unwrap_or_else(PoisonError::into_inner)
                .push(job.at);
            evaluate(job)
        })
    }

    fn seen(seen: &Arc<Mutex<Vec<Timestamp>>>) -> Vec<Timestamp> {
        seen.lock().unwrap_or_else(PoisonError::into_inner).clone()
    }

    /// ADVICE-PARTS: a request for a given time whose evaluation passes the deadline is refused with the reason.
    /// TIMED-SLOT (N2-review-2026-10-14-late I1): within the gap after it ended, every request for that time gets the
    /// same refusal without a new evaluation (each retry evaluated it again, up to the 60 s deadline each).
    #[test]
    fn a_request_for_a_given_time_past_the_deadline_is_refused_with_the_reason() {
        let evaluations = Arc::default();
        let (w, _record) = start(
            schedule(Duration::from_millis(200)),
            recording(until_interrupted(), &evaluations),
        );
        let at = Timestamp::from_secs(T0 - 86_400);
        let (code, detail) = timed_answer(&w, at).expect_err("past the deadline");
        assert_eq!(code, ErrorCode::Internal, "{detail}");
        assert!(detail.contains("not finished within"), "{detail}");
        for _ in 0..20 {
            assert_eq!(
                w.timed(at, Timestamp::from_secs(T0)).map(|r| r.at),
                Err((code, detail.clone())),
                "the same refusal"
            );
        }
        assert_eq!(seen(&evaluations), [at], "one evaluation");
    }

    /// TIMED-SLOT: a time asked again after the gap that followed its evaluation is evaluated again.
    #[test]
    fn a_time_is_evaluated_again_once_its_gap_ended() {
        let runs = Arc::new(std::sync::atomic::AtomicU32::new(0));
        let (w, _record) = start(
            Schedule {
                live_gap: Duration::from_millis(200),
                ..schedule(Duration::from_secs(60))
            },
            counting(&runs),
        );
        let at = Timestamp::from_secs(T0 - 86_400);
        assert_eq!(timed_answer(&w, at).map(|r| r.at), Ok(at));
        std::thread::sleep(Duration::from_millis(300));
        assert_eq!(
            w.timed(at, Timestamp::from_secs(T0)).map(|r| r.at),
            Err((ErrorCode::Unavailable, ADVICE_PREPARING.to_owned())),
            "evaluated again"
        );
        assert_eq!(timed_answer(&w, at).map(|r| r.at), Ok(at));
        assert_eq!(runs.load(std::sync::atomic::Ordering::SeqCst), 2);
    }

    /// TIMED-SLOT (N2-review-2026-10-14-late L1): two readers asking for other times by turns, each again until it
    /// is answered and then for its next time, are all answered, each for its own time, and the kept result that
    /// falls due meanwhile is evaluated between theirs. With one slot they replaced each other without end, and the
    /// waiting time always ran before the kept result.
    /// BC-87: the first evaluation holds until the test has asked for the kept result, so that it falls due while
    /// the first evaluation runs and the readers' other times wait, whatever the speed of the evaluation thread
    /// (a delay of 30 ms per evaluation and a request at 100 ms depended on it). The kept result then runs right
    /// after that evaluation (position 1), before the waiting times.
    #[test]
    fn two_readers_alternating_two_times_are_both_answered_and_the_kept_result_is_refreshed() {
        let evaluations = Arc::default();
        let began = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let gate = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let held_first: Evaluate = {
            let (began, gate) = (Arc::clone(&began), Arc::clone(&gate));
            Arc::new(move |job: &Job| {
                if !began.swap(true, std::sync::atomic::Ordering::SeqCst) {
                    let start = Instant::now();
                    while !gate.load(std::sync::atomic::Ordering::SeqCst) && start.elapsed() < WAIT
                    {
                        std::thread::sleep(Duration::from_millis(1));
                    }
                }
                Ok(reply(job.at))
            })
        };
        let (w, _record) = start(
            schedule(Duration::from_secs(60)),
            recording(held_first, &evaluations),
        );
        let now = Timestamp::from_secs(T0);
        let readers = [
            [1, 2, 3].map(|d| T0 - d * 86_400),
            [1, 2, 3].map(|h| T0 - h * 3600),
        ]
        .map(|times| times.map(Timestamp::from_secs));
        let mut answered: [Vec<Timestamp>; 2] = Default::default();
        let mut kept_asked = false;
        let start = Instant::now();
        while (answered.iter().any(|a| a.len() < 3) || w.result().is_none())
            && start.elapsed() < WAIT
        {
            for (times, got) in readers.iter().zip(answered.iter_mut()) {
                let Some(&at) = times.get(got.len()) else {
                    continue;
                };
                match w.timed(at, now) {
                    Ok(r) => got.push(r.at),
                    Err(e) => assert_eq!(e, preparing(), "{at:?}"),
                }
            }
            // Item 254: a client asks for the kept result while the first evaluation runs (both readers have
            // asked for their first time by then), then lets that evaluation end.
            if !kept_asked && began.load(std::sync::atomic::Ordering::SeqCst) {
                assert_eq!(w.kept().map(|r| r.at), Err(preparing()));
                kept_asked = true;
                gate.store(true, std::sync::atomic::Ordering::SeqCst);
            } else if kept_asked {
                let _ = w.kept();
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        let kept = seen(&evaluations).iter().position(|t| *t == now);
        assert_eq!(
            (answered, w.result().map(|r| r.at)),
            (readers.map(|t| t.to_vec()), Some(now))
        );
        assert_eq!(kept, Some(1), "{:?}", seen(&evaluations));
    }

    /// TIMED-SLOT: at most [`TIMED_SLOTS`] times wait or hold their answer; another time asked meanwhile is refused as
    /// being prepared without a slot, and takes the slot of an answered time once one is read.
    #[test]
    fn a_time_beyond_the_slots_waits_until_an_answer_is_read() {
        let evaluations = Arc::default();
        let release = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let held: Evaluate = {
            let release = Arc::clone(&release);
            Arc::new(move |job: &Job| {
                let start = Instant::now();
                while !release.load(std::sync::atomic::Ordering::SeqCst) && start.elapsed() < WAIT {
                    std::thread::sleep(Duration::from_millis(5));
                }
                Ok(reply(job.at))
            })
        };
        let (w, _record) = start(
            schedule(Duration::from_secs(60)),
            recording(held, &evaluations),
        );
        let now = Timestamp::from_secs(T0);
        let times: Vec<Timestamp> = (1..=TIMED_SLOTS as i64 + 1)
            .map(|d| Timestamp::from_secs(T0 - d * 86_400))
            .collect();
        for at in &times {
            assert_eq!(w.timed(*at, now).map(|r| r.at), Err(preparing()));
        }
        release.store(true, std::sync::atomic::Ordering::SeqCst);
        let (slotted, last) = times.split_at(TIMED_SLOTS);
        let start = Instant::now();
        while seen(&evaluations).len() < TIMED_SLOTS && start.elapsed() < WAIT {
            std::thread::sleep(Duration::from_millis(5));
        }
        // The time beyond the slots was not queued: the worker idles once the others ran.
        std::thread::sleep(Duration::from_millis(100));
        assert_eq!(seen(&evaluations), slotted);
        for at in slotted {
            assert_eq!(timed_answer(&w, *at).map(|r| r.at), Ok(*at));
        }
        assert_eq!(timed_answer(&w, last[0]).map(|r| r.at), Ok(last[0]));
        assert_eq!(seen(&evaluations), times);
    }

    /// While a client asks, a snapshot with other facts is evaluated again; the first snapshot and an equal one are
    /// not.
    #[test]
    fn an_inventory_change_is_evaluated_again() {
        use perfy_model::inventory::Item;
        let runs = Arc::new(std::sync::atomic::AtomicU32::new(0));
        let (w, record) = start(schedule(Duration::from_secs(60)), counting(&runs));
        assert_eq!(w.kept().map(|r| r.at), Err(preparing()));
        wait_for(&record, |s| s.computed_at.is_some());
        let watch = InventoryWatch::new(w.trigger());
        let snapshot = |secs: i64, gpu: &str| {
            Snapshot::new(
                Timestamp::from_secs(T0 + secs),
                vec![Item::new("gpu.0.driver", gpu).expect("item")],
            )
            .expect("snapshot")
        };
        watch.seen(&snapshot(0, "31.0.1"));
        watch.seen(&snapshot(60, "31.0.1"));
        std::thread::sleep(Duration::from_millis(200));
        assert_eq!(record.status().evaluations, 1, "no change, no evaluation");
        watch.seen(&snapshot(120, "32.0.0"));
        let s = wait_for(&record, |s| s.evaluations > 1);
        std::thread::sleep(Duration::from_millis(100));
        assert_eq!(
            (
                s.evaluations,
                runs.load(std::sync::atomic::Ordering::SeqCst)
            ),
            (2, 2)
        );
    }

    /// Asks `w` for the advice as of now with another time at each call (each click of Refresh, each reader) until it
    /// is answered; fails after [`WAIT`]. BC-87: the times stay within [`LIVE_WITHIN`] of now however many calls it
    /// takes (a time that grew by a second at each call left the window after 300 calls, 2.5 s of waiting for a slow
    /// evaluation, and every later call asked for another given time that was never answered).
    #[track_caller]
    fn live_answer(w: &Worker, first: i64) -> Result<Arc<AdviceReply>, Refusal> {
        let start = Instant::now();
        let mut k = 0;
        loop {
            let answer = w.timed(
                Timestamp::from_secs(T0 + first + k % 100),
                Timestamp::from_secs(T0),
            );
            k += 1;
            match answer {
                Err((ErrorCode::Unavailable, e)) if e == ADVICE_PREPARING => {
                    assert_waiting(start, "the advice as of now");
                    std::thread::sleep(Duration::from_millis(2));
                }
                other => return other,
            }
        }
    }

    /// N3L-F03: readers asking for the advice as of now, each time with another time, while it is prepared and
    /// after it within the gap, share one evaluation, as of the first reader's time.
    #[test]
    fn one_evaluation_serves_every_reader_asking_for_now_within_the_gap() {
        let runs = Arc::new(std::sync::atomic::AtomicU32::new(0));
        let (w, _record) = start(schedule(Duration::from_secs(60)), counting(&runs));
        let first = live_answer(&w, 0).map(|r| r.at);
        let later = live_answer(&w, 100).map(|r| r.at);
        assert_eq!(
            (first, later, runs.load(std::sync::atomic::Ordering::SeqCst)),
            (
                Ok(Timestamp::from_secs(T0)),
                Ok(Timestamp::from_secs(T0)),
                1
            )
        );
    }

    /// N3L-F03: a reader asking for another time while a Refresh waits or runs does not take its place: both are
    /// answered, each for its own time (with one shared slot they replaced each other without end).
    #[test]
    fn a_request_for_another_time_does_not_starve_a_refresh() {
        let evaluate: Evaluate = Arc::new(|job: &Job| {
            std::thread::sleep(Duration::from_millis(50));
            Ok(reply(job.at))
        });
        let (w, _record) = start(schedule(Duration::from_secs(60)), evaluate);
        let (now, past) = (Timestamp::from_secs(T0), Timestamp::from_secs(T0 - 86_400));
        let (mut live, mut timed) = (None, None);
        let start = Instant::now();
        while (live.is_none() || timed.is_none()) && start.elapsed() < WAIT {
            if live.is_none() {
                live = w.timed(now, now).ok().map(|r| r.at);
            }
            if timed.is_none() {
                timed = w.timed(past, now).ok().map(|r| r.at);
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        assert_eq!((live, timed), (Some(now), Some(past)));
    }

    /// N3L-F03: readers asking for the advice as of now without pause start a new evaluation only once the gap
    /// after the previous one has passed.
    #[test]
    fn evaluations_as_of_now_start_at_least_the_gap_apart() {
        let times: Arc<Mutex<Vec<(Instant, Instant)>>> = Arc::default();
        let seen = Arc::clone(&times);
        let evaluate: Evaluate = Arc::new(move |job: &Job| {
            let start = Instant::now();
            std::thread::sleep(Duration::from_millis(10));
            seen.lock()
                .unwrap_or_else(PoisonError::into_inner)
                .push((start, Instant::now()));
            Ok(reply(job.at))
        });
        let gap = Duration::from_millis(300);
        let (w, _record) = start(
            Schedule {
                live_gap: gap,
                ..schedule(Duration::from_secs(60))
            },
            evaluate,
        );
        // BC-2891: the readers ask for at least 1.5 s and until three evaluations ended (at most 60 s): a fixed
        // 1.5 s window held fewer than two evaluations when the worker was starved under load.
        let start = Instant::now();
        let evaluations = || times.lock().unwrap_or_else(PoisonError::into_inner).len();
        let mut k = 0;
        while (start.elapsed() < Duration::from_millis(1500) || evaluations() < 3)
            && start.elapsed() < Duration::from_secs(60)
        {
            let _ = w.timed(Timestamp::from_secs(T0 + k % 250), Timestamp::from_secs(T0));
            k += 1;
            std::thread::sleep(Duration::from_millis(1));
        }
        let t = times.lock().unwrap_or_else(PoisonError::into_inner).clone();
        let gaps: Vec<Duration> = t
            .windows(2)
            .filter_map(|p| match p {
                [(_, end), (next, _)] => Some(next.saturating_duration_since(*end)),
                _ => None,
            })
            .collect();
        assert!(
            t.len() >= 3 && gaps.iter().all(|g| *g >= gap),
            "{} evaluations, gaps {gaps:?}",
            t.len()
        );
    }
}
