//! The Advice evaluation off the request path (ADVICE-BG, ipc.md §6.3, advisor.md §12).
//!
//! - [`Worker`]: a control thread evaluates the advice on a below-normal thread of its own (not the query pool) at
//!   start (after [`Schedule::first`]), every [`Schedule::every`] and after an inventory or settings change
//!   ([`Trigger`], [`InventoryWatch`]), each evaluation interrupted past [`Schedule::deadline`] or at the stop. It
//!   keeps the last result, which the `Advice` request without a time answers at once; before the first result
//!   the request is refused with [`perfy_wire::ui::ADVICE_PREPARING`] (a busy-type refusal) and brings the first
//!   evaluation forward. An `Advice` with a time is evaluated by the worker too ([`Worker::timed`], ADVICE-PARTS:
//!   on the query pool it did not fit the query time-out on a large store): refused as being prepared until its
//!   result is ready, the client asking again. Without a worker both run on the query pool ([`evaluate_timed`]).
//!   N3L-F03: an `Advice` as of now (within [`LIVE_WITHIN`], the Refresh button) has a slot of its own, shared by
//!   every reader: a request while its evaluation waits or runs joins it, a request within [`Schedule::live_gap`]
//!   after it ended gets its result, so readers that ask with other times neither restart it nor replace it, and
//!   such evaluations start at least the gap apart. A request for another time does not take that slot.
//! - Every evaluation is timed per part ([`crate::advice_timing`]), logged in one line of the service log and kept
//!   as the last evaluation ([`Evaluations`]), which the protocol 5 `AdviceStatus` request returns from memory.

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
        crate::advice_timing::record(|| super::advice_wire::advice(db, shared, at, refresh));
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
    /// The first evaluation, after the start (the window's first `Advice` brings it forward).
    pub first: Duration,
    /// The next evaluation after one ends.
    pub every: Duration,
    /// An evaluation still running after this is interrupted; the previous result stays.
    pub deadline: Duration,
    /// An inventory or settings change is evaluated this long after it arrives (later changes join it).
    pub settle: Duration,
    /// Evaluations brought forward (a change, a first request) start at least this long after the previous one
    /// ended.
    pub min_gap: Duration,
    /// N3L-F03: an `Advice` as of now asked within this time after the last such evaluation ended gets its result;
    /// evaluations as of now start at least this long apart.
    pub live_gap: Duration,
}

impl Default for Schedule {
    fn default() -> Self {
        Schedule {
            first: Duration::from_secs(15),
            every: Duration::from_secs(600),
            deadline: Duration::from_secs(60),
            settle: Duration::from_secs(5),
            min_gap: Duration::from_secs(60),
            live_gap: Duration::from_secs(10),
        }
    }
}

/// What one evaluation reads: the store and the time it is evaluated as of.
pub struct Job {
    pub db: PathBuf,
    pub shared: Arc<SharedOpenBlock>,
    pub at: Timestamp,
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

/// The store's evaluation: [`super::advice_wire::advice`].
pub fn store_evaluate() -> Evaluate {
    Arc::new(|job: &Job| {
        super::advice_wire::advice(&job.db, &job.shared, job.at, job.refresh.as_deref())
    })
}

/// `evaluate` in its read turn (RELABEL, [`crate::read_turns`]): it first waits for the relabel's running step to
/// end (at most [`crate::read_turns::ADVICE_WAIT`]; a wait of 10 ms or more is the part "relabel step" of the
/// evaluation's timing line), and no relabel step starts until it ends, so the two never read the store at the same
/// time.
pub fn taking_turns(evaluate: Evaluate, turns: Arc<crate::read_turns::ReadTurns>) -> Evaluate {
    Arc::new(move |job: &Job| {
        let turn = turns.advice(crate::read_turns::ADVICE_WAIT);
        if turn.late {
            crate::advice_timing::mark("relabel step (not ended, read anyway)");
        } else if turn.waited >= Duration::from_millis(10) {
            crate::advice_timing::mark("relabel step");
        }
        let out = evaluate(job);
        drop(turn);
        out
    })
}

/// How often the worker's control thread looks at a running evaluation (deadline, stop) and repeats its interrupt.
const SLICE: Duration = Duration::from_millis(50);

/// TIMED-SLOT (N2-review-2026-10-14-late L1): the times other than now that wait, run or hold their answer at
/// once, each in a slot of its own, so that readers of different times wait beside each other instead of replacing
/// each other's slot. The memory is that of this many bounded `AdviceReply`.
pub const TIMED_SLOTS: usize = 4;

#[derive(Default)]
struct WorkerState {
    /// The next evaluation and why it runs.
    due: Option<(Instant, &'static str)>,
    stop: bool,
    running: bool,
    /// The running evaluation's interrupt.
    interrupt: Option<Arc<Interrupt>>,
    /// When the last evaluation ended.
    last_end: Option<Instant>,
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

    /// Waits, runs, or ended less than `gap` ago.
    fn current(&self, gap: Duration) -> bool {
        self.ended.is_none_or(|e| e.elapsed() < gap)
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
}

impl WorkerShared {
    fn lock(&self) -> MutexGuard<'_, WorkerState> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Brings the next evaluation forward to `at` (not before the minimum gap after the last one).
    fn bring_forward(&self, at: Instant, reason: &'static str) {
        let mut s = self.lock();
        let at = match s.last_end {
            Some(end) => at.max(end + self.schedule.min_gap),
            None => at,
        };
        if s.due.is_none_or(|(d, _)| at < d) {
            s.due = Some((at, reason));
            self.wake.notify_all();
        }
    }
}

/// Asks the worker for an evaluation after an inventory or settings change; does nothing once the server is gone.
#[derive(Clone)]
pub struct Trigger(Weak<WorkerShared>);

impl Trigger {
    /// An evaluation [`Schedule::settle`] from now (at most one per [`Schedule::min_gap`]).
    pub fn changed(&self, reason: &'static str) {
        if let Some(w) = self.0.upgrade() {
            w.bring_forward(Instant::now() + w.schedule.settle, reason);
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
/// (advisor.md, BOUND), plus the last result, a bounded `AdviceReply`.
pub struct Worker {
    shared: Arc<WorkerShared>,
    thread: Mutex<Option<JoinHandle<()>>>,
}

impl Worker {
    /// Starts the worker; `jobs` gives the next job (`None`: the server is gone, the worker ends).
    pub fn start(
        schedule: Schedule,
        log: Arc<Logger>,
        record: Arc<Evaluations>,
        jobs: impl Fn() -> Option<Job> + Send + 'static,
        evaluate: Evaluate,
    ) -> std::io::Result<Worker> {
        let shared = Arc::new(WorkerShared {
            state: Mutex::new(WorkerState {
                due: Some((Instant::now() + schedule.first, "start")),
                ..WorkerState::default()
            }),
            wake: Condvar::new(),
            schedule,
        });
        let control = Arc::clone(&shared);
        let thread = std::thread::Builder::new()
            .name("perfy-advice-control".to_owned())
            .spawn(move || control_loop(&control, &log, &record, &jobs, &evaluate))?;
        Ok(Worker {
            shared,
            thread: Mutex::new(Some(thread)),
        })
    }

    pub fn trigger(&self) -> Trigger {
        Trigger(Arc::downgrade(&self.shared))
    }

    /// The last kept result.
    pub fn result(&self) -> Option<Arc<AdviceReply>> {
        self.shared.lock().result.clone()
    }

    /// An `Advice` request found no result: the refusal to answer with. Brings the first evaluation forward when
    /// none runs (at most one per [`Schedule::min_gap`]).
    pub fn no_result(&self) -> Refusal {
        let (running, failed) = {
            let s = self.shared.lock();
            (s.running, s.failed.clone())
        };
        if !running {
            self.shared.bring_forward(Instant::now(), "first request");
        }
        match failed {
            Some(e) if !running => (
                ErrorCode::Internal,
                format!(
                    "the advice could not be prepared ({e}); the service tries again within {} min",
                    self.shared.schedule.every.as_secs().div_ceil(60)
                ),
            ),
            _ => (ErrorCode::Unavailable, ADVICE_PREPARING.to_owned()),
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
        // An answer older than the gap is gone, read or not: its time is evaluated again when asked.
        s.timed.retain(|t| t.current(gap));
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
        if let Some(l) = &s.live {
            let recent = l
                .ended
                .is_some_and(|e| e.elapsed() < self.shared.schedule.live_gap);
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
    /// The kept result, as of the job's time, and why it runs.
    Kept(&'static str),
    /// The advice as of a given time ([`Worker::timed`]).
    Timed(Timestamp),
    /// The advice as of now, of the shared live slot ([`Worker::live`]).
    Live(Timestamp),
}

/// Waits for the next evaluation (the advice as of now first, then the oldest waiting time: a client waits for
/// them); `None` once stopped. The live slot cannot hold the others back: after its evaluation it answers from
/// the result for [`Schedule::live_gap`], so a waiting request for a given time runs next. TIMED-SLOT: nor can the
/// times hold the kept result back: once it is due, it runs right after an evaluation for a given time.
fn next(shared: &WorkerShared) -> Option<Run> {
    let mut s = shared.lock();
    loop {
        if s.stop {
            return None;
        }
        if let Some(t) = s.live.as_mut()
            && matches!(t.state, TimedState::Pending)
        {
            t.state = TimedState::Running;
            let at = t.at;
            s.running = true;
            s.after_timed = false;
            return Some(Run::Live(at));
        }
        let now = Instant::now();
        let kept_due = s.due.is_some_and(|(at, _)| now >= at);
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
            return Some(Run::Timed(at));
        }
        match s.due {
            Some((at, reason)) if now >= at => {
                s.due = None;
                s.running = true;
                s.after_timed = false;
                return Some(Run::Kept(reason));
            }
            Some((at, _)) => {
                s = shared
                    .wake
                    .wait_timeout(s, at.saturating_duration_since(now))
                    .unwrap_or_else(PoisonError::into_inner)
                    .0;
            }
            None => {
                s = shared.wake.wait(s).unwrap_or_else(PoisonError::into_inner);
            }
        }
    }
}

fn control_loop(
    shared: &WorkerShared,
    log: &Logger,
    record: &Evaluations,
    jobs: &dyn Fn() -> Option<Job>,
    evaluate: &Evaluate,
) {
    while let Some(run) = next(shared) {
        let Some(job) = jobs() else {
            return;
        };
        run_one(shared, log, record, job, run, evaluate);
        let mut s = shared.lock();
        s.running = false;
        s.interrupt = None;
        // An evaluation for a given time leaves the kept result's schedule as it is.
        let Run::Kept(_) = run else {
            continue;
        };
        let now = Instant::now();
        s.last_end = Some(now);
        // ADVICE-PARTS (BC-1112): a change that arrived during the evaluation was brought forward against the
        // previous end (or none); it waits the minimum gap after this one.
        let gap = now + shared.schedule.min_gap;
        if let Some((d, reason)) = s.due
            && d < gap
        {
            s.due = Some((gap, reason));
        }
        let periodic = now + shared.schedule.every;
        // A change that arrived during the evaluation keeps its earlier time.
        if s.due.is_none_or(|(d, _)| periodic < d) {
            s.due = Some((periodic, "every 10 minutes"));
        }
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

/// Records how one evaluation ended: in `record` (the kept result's or a given time's), and in the worker's state
/// (the kept result, or the slot of its time, which nothing removes while its evaluation runs).
fn settle(
    shared: &WorkerShared,
    record: &Evaluations,
    run: Run,
    line: EvaluationLine,
    error: Option<String>,
    result: Result<AdviceReply, Refusal>,
    adopt: bool,
) {
    let outcome = line.outcome;
    match run {
        Run::Kept(_) => {
            record.finished(line, result.as_ref().ok().map(|r| r.at));
            let mut s = shared.lock();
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
        }
        Run::Timed(at) | Run::Live(at) => {
            record.finished_timed(line);
            let mut s = shared.lock();
            let mut adopted = None;
            let slot = match run {
                Run::Live(_) => s.live.as_mut(),
                _ => s.timed.iter_mut().find(|t| t.at == at),
            };
            if let Some(t) = slot
                && t.at == at
                && matches!(t.state, TimedState::Running)
            {
                t.ended = Some(Instant::now());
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
            }
        }
    }
}

/// Runs one evaluation on its own below-normal thread and waits for it, interrupting it past the deadline or on a
/// stop (repeated every [`SLICE`]: SQLite drops an interrupt that arrives between statements). `job.at` is when it
/// starts; an evaluation for a given time is evaluated as of that time.
fn run_one(
    shared: &WorkerShared,
    log: &Logger,
    record: &Evaluations,
    mut job: Job,
    run: Run,
    evaluate: &Evaluate,
) {
    let interrupt = Interrupt::new();
    shared.lock().interrupt = Some(Arc::clone(&interrupt));
    record.started();
    let started = job.at;
    let adopt = matches!(run, Run::Timed(at) | Run::Live(at) if is_live(at, started));
    let reason = match run {
        Run::Kept(reason) => reason,
        Run::Timed(at) | Run::Live(at) => {
            job.refresh = live_refresh(job.refresh.as_ref(), at, started);
            job.at = at;
            if matches!(run, Run::Live(_)) {
                "as of now"
            } else {
                "for a given time"
            }
        }
    };
    let (tx, rx) = mpsc::channel::<Outcome>();
    let thread_interrupt = Arc::clone(&interrupt);
    let thread_evaluate = Arc::clone(evaluate);
    let spawned = std::thread::Builder::new()
        .name("perfy-advice".to_owned())
        .spawn(move || {
            let low = perfy_win::sched::below_normal_priority();
            let out = perfy_store::interrupt::scope(&thread_interrupt, || {
                crate::advice_timing::record(|| {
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
            settle(shared, record, run, line, Some(text), Err(refusal), false);
            return;
        }
    };
    let deadline = Instant::now() + shared.schedule.deadline;
    let (mut past, mut stopped) = (false, false);
    let received = loop {
        match rx.recv_timeout(SLICE) {
            Ok(out) => break Some(out),
            Err(mpsc::RecvTimeoutError::Disconnected) => break None,
            Err(mpsc::RecvTimeoutError::Timeout) => {
                past |= Instant::now() >= deadline;
                stopped |= shared.lock().stop;
                if past || stopped {
                    interrupt.interrupt();
                }
            }
        }
    };
    // A stop interrupts the job directly (`Worker::request_stop`), possibly before a slice saw it.
    stopped |= interrupt.is_interrupted() && shared.lock().stop;
    let priority = handle.join().ok();
    if let Some(Err(e)) = priority {
        log.warn("advice", &format!("advice thread priority unchanged: {e}"));
    }
    let (result, timings) = received.unwrap_or_else(|| {
        (
            Err((
                ErrorCode::Internal,
                "the evaluation thread ended".to_owned(),
            )),
            Timings::default(),
        )
    });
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
    let text = log_text(&format!("advice evaluation ({reason})"), outcome, &timings);
    match &error {
        None => log.info("advice", &text),
        Some(e) => log.warn("advice", &format!("{text} ({e})")),
    }
    let line = evaluation_line(started, &timings, outcome, error.as_deref());
    settle(shared, record, run, line, error, result, adopt);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn timings() -> Timings {
        Timings {
            parts: vec![
                ("memory (D4)", Duration::from_millis(2100)),
                ("cross scan", Duration::from_millis(1500)),
            ],
            total: Duration::from_millis(4210),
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

    fn schedule(first: Duration, deadline: Duration) -> Schedule {
        Schedule {
            first,
            every: Duration::from_secs(3600),
            deadline,
            settle: Duration::ZERO,
            min_gap: Duration::ZERO,
            live_gap: Duration::from_secs(60),
        }
    }

    fn jobs() -> Option<Job> {
        Some(Job {
            db: PathBuf::new(),
            shared: Arc::new(SharedOpenBlock::new()),
            at: Timestamp::from_secs(T0),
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

    /// Waits up to 10 s for `f` on the status.
    fn wait_for(record: &Evaluations, f: impl Fn(&AdviceStatusReply) -> bool) -> AdviceStatusReply {
        let start = Instant::now();
        loop {
            let s = record.status();
            if f(&s) || start.elapsed() > Duration::from_secs(10) {
                return s;
            }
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
        )
        .expect("worker");
        (w, record)
    }

    /// The deadline interrupts a running evaluation; with no result kept, the request's refusal names it.
    #[test]
    fn an_evaluation_past_its_deadline_is_interrupted_and_reported() {
        let (w, record) = start(
            schedule(Duration::ZERO, Duration::from_millis(200)),
            until_interrupted(),
        );
        let s = wait_for(&record, |s| s.evaluations > 0);
        let last = s.last.expect("an evaluation ended");
        assert_eq!(last.outcome, EvaluationOutcome::DeadlinePassed);
        assert!(
            last.total_us < 5_000_000,
            "ended after {} us",
            last.total_us
        );
        assert!(w.result().is_none());
        let (code, detail) = w.no_result();
        assert_eq!(code, ErrorCode::Internal, "{detail}");
        assert!(detail.contains("not finished within"), "{detail}");
    }

    /// A stop interrupts the running evaluation, and the worker ends within the stop's wait.
    #[test]
    fn a_stop_interrupts_the_running_evaluation() {
        let (w, record) = start(
            schedule(Duration::ZERO, Duration::from_secs(60)),
            until_interrupted(),
        );
        let running = wait_for(&record, |s| s.running);
        assert!(running.running, "the evaluation did not start");
        let started = Instant::now();
        assert_eq!(
            w.stop_within(Duration::from_secs(5)),
            0,
            "the worker still runs"
        );
        assert!(started.elapsed() < Duration::from_secs(5));
        let last = record.status().last.expect("an evaluation ended");
        assert_eq!(last.outcome, EvaluationOutcome::Stopped);
    }

    /// Before the first result a request is told the advice is being prepared and brings the evaluation forward;
    /// then the result is kept with its time.
    #[test]
    fn the_first_request_brings_the_first_evaluation_forward() {
        let runs = Arc::new(std::sync::atomic::AtomicU32::new(0));
        let (w, record) = start(
            schedule(Duration::from_secs(3600), Duration::from_secs(60)),
            counting(&runs),
        );
        assert_eq!(
            w.no_result(),
            (ErrorCode::Unavailable, ADVICE_PREPARING.to_owned())
        );
        let s = wait_for(&record, |s| s.computed_at.is_some());
        assert_eq!(s.computed_at, Some(Timestamp::from_secs(T0)));
        assert_eq!(w.result().map(|r| r.at), Some(Timestamp::from_secs(T0)));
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
            schedule(Duration::ZERO, Duration::from_secs(60)),
            crate::logging::null(),
            Arc::clone(&record),
            move || {
                Some(Job {
                    db: PathBuf::new(),
                    shared: Arc::new(SharedOpenBlock::new()),
                    at: Timestamp::from_secs(T0),
                    refresh: Some(Arc::clone(&refresh)),
                })
            },
            evaluate,
        )
        .expect("worker");
        wait_for(&record, |s| s.computed_at.is_some());
        let ask = |at: Timestamp| {
            let start = Instant::now();
            loop {
                match w.timed(at, Timestamp::from_secs(T0)) {
                    Ok(r) => return r,
                    Err(_) if start.elapsed() < Duration::from_secs(10) => {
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
        let evaluate: Evaluate = Arc::new(move |job: &Job| {
            let start = Instant::now();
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
                ..schedule(Duration::ZERO, Duration::from_secs(60))
            },
            evaluate,
        );
        let running = wait_for(&record, |s| s.running);
        assert!(running.running, "the evaluation did not start");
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

    /// Asks `w` for the advice as of `at` until the answer is not "being prepared" (at most 10 s).
    fn timed_answer(w: &Worker, at: Timestamp) -> Result<Arc<AdviceReply>, Refusal> {
        let start = Instant::now();
        loop {
            match w.timed(at, Timestamp::from_secs(T0)) {
                Err((ErrorCode::Unavailable, e))
                    if e == ADVICE_PREPARING && start.elapsed() < Duration::from_secs(10) =>
                {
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
        let (w, record) = start(
            schedule(Duration::from_secs(3600), Duration::from_secs(60)),
            counting(&runs),
        );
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
            schedule(Duration::from_secs(3600), Duration::from_millis(200)),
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
                ..schedule(Duration::from_secs(3600), Duration::from_secs(60))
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
    #[test]
    fn two_readers_alternating_two_times_are_both_answered_and_the_kept_result_is_refreshed() {
        let evaluations = Arc::default();
        let slow: Evaluate = Arc::new(|job: &Job| {
            std::thread::sleep(Duration::from_millis(30));
            Ok(reply(job.at))
        });
        let (w, _record) = start(
            schedule(Duration::from_millis(100), Duration::from_secs(60)),
            recording(slow, &evaluations),
        );
        let now = Timestamp::from_secs(T0);
        let readers = [
            [1, 2, 3].map(|d| T0 - d * 86_400),
            [1, 2, 3].map(|h| T0 - h * 3600),
        ]
        .map(|times| times.map(Timestamp::from_secs));
        let mut answered: [Vec<Timestamp>; 2] = Default::default();
        let start = Instant::now();
        while (answered.iter().any(|a| a.len() < 3) || w.result().is_none())
            && start.elapsed() < Duration::from_secs(10)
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
            std::thread::sleep(Duration::from_millis(2));
        }
        let kept = seen(&evaluations).iter().position(|t| *t == now);
        assert_eq!(
            (answered, w.result().map(|r| r.at)),
            (readers.map(|t| t.to_vec()), Some(now))
        );
        // Six evaluations of 30 ms for the readers; the kept one, due at 100 ms, ran before their last.
        assert!(kept.is_some_and(|k| k < 6), "{:?}", seen(&evaluations));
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
                while !release.load(std::sync::atomic::Ordering::SeqCst)
                    && start.elapsed() < Duration::from_secs(20)
                {
                    std::thread::sleep(Duration::from_millis(5));
                }
                Ok(reply(job.at))
            })
        };
        let (w, _record) = start(
            schedule(Duration::from_secs(3600), Duration::from_secs(60)),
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
        while seen(&evaluations).len() < TIMED_SLOTS && start.elapsed() < Duration::from_secs(10) {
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

    /// A snapshot with other facts asks for an evaluation; the first snapshot and an equal one do not.
    #[test]
    fn an_inventory_change_is_evaluated_again() {
        use perfy_model::inventory::Item;
        let runs = Arc::new(std::sync::atomic::AtomicU32::new(0));
        let (w, record) = start(
            schedule(Duration::from_secs(3600), Duration::from_secs(60)),
            counting(&runs),
        );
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
        assert_eq!(record.status().evaluations, 0, "no change, no evaluation");
        watch.seen(&snapshot(120, "32.0.0"));
        let s = wait_for(&record, |s| s.evaluations > 0);
        assert_eq!(
            (
                s.evaluations,
                runs.load(std::sync::atomic::Ordering::SeqCst)
            ),
            (1, 1)
        );
    }

    /// Asks `w` for the advice as of now with a new time at each call (each click of Refresh, each reader) until it
    /// is answered (at most 10 s).
    fn live_answer(w: &Worker, first: i64) -> Result<Arc<AdviceReply>, Refusal> {
        let start = Instant::now();
        let mut k = 0;
        loop {
            let answer = w.timed(
                Timestamp::from_secs(T0 + first + k),
                Timestamp::from_secs(T0),
            );
            k += 1;
            match answer {
                Err((ErrorCode::Unavailable, e))
                    if e == ADVICE_PREPARING && start.elapsed() < Duration::from_secs(10) =>
                {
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
        let (w, _record) = start(
            schedule(Duration::from_secs(3600), Duration::from_secs(60)),
            counting(&runs),
        );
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
        let (w, _record) = start(
            schedule(Duration::from_secs(3600), Duration::from_secs(60)),
            evaluate,
        );
        let (now, past) = (Timestamp::from_secs(T0), Timestamp::from_secs(T0 - 86_400));
        let (mut live, mut timed) = (None, None);
        let start = Instant::now();
        while (live.is_none() || timed.is_none()) && start.elapsed() < Duration::from_secs(10) {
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
                ..schedule(Duration::from_secs(3600), Duration::from_secs(60))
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
