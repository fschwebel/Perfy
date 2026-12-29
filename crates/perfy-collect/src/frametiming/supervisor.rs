//! The PresentMon supervisor (M8, sensors.md section 8): runs at most one child, for the current target only,
//! reads its output into the second being collected, enforces the limits, and stops it with its job.
//!
//! - Target: set by the collector's analytics ([`FrameTiming::set_target`]) from the class 5 snapshot, as a
//!   (PID, CreateTime) key with the agent's session; a change of key stops the child and starts one for the new
//!   key; `None` stops it. Rows are kept only when their process ID is the target's (others are counted as
//!   foreign and dropped): PresentMon's process names are never used.
//! - Target check (SG4-F02, [`super::check`]): PresentMon filters by PID only, so the key and the session rule
//!   are checked on a fresh process snapshot immediately before each start, and again each time the provider
//!   takes rows (also when none are pending while a child runs, so an exited target stops its child within a
//!   tick): the rows read before that snapshot are handed over only when the key is still there, the rows
//!   read after it wait for the next handover. That snapshot is the process provider's of the same tick when it
//!   sighted the target since the previous handover ([`super::check::watch`]), else the check's own. A key
//!   that fails is gone for good: its child is stopped, its unconfirmed rows are dropped
//!   ([`Totals::unconfirmed`]), and naming it again starts nothing ([`FrameTiming::gone`]).
//! - Output: one reader thread per child parses the standard output ([`super::csv::Stream`]) into the current
//!   [`Second`]; another drains the standard error, keeping nothing but its byte count. Neither ever blocks the
//!   collector: the provider only takes what the readers collected. After a read that did not fill its buffer the
//!   output reader waits [`READ_PAUSE`] before the next one, so that a child writing each frame on its own is read
//!   in batches (about 20 reads per second instead of one per frame; docs/dev/overhead.md §5).
//! - Limits: the job (one process, memory and CPU caps, kill on close, [`super::child`]); at most
//!   [`super::reduce::MAX_ROWS_PER_SECOND`] rows per second; output above [`Limits::max_bytes_per_second`] for
//!   [`Limits::flood_seconds`] seconds in a row kills the child (`Transient`, "output flood").
//! - Failures: a child that exits, floods or cannot start is restarted with a backoff doubling from
//!   [`Limits::backoff_min`] to [`Limits::backoff_max`]; after [`Limits::crash_loop`] failures in a row the
//!   status is `CrashLoop` and the next start waits [`Limits::crash_loop_retry`] unless the target changes
//!   (#150). A refused executable (hash, signer, folder) is retried only at the maximum backoff, and a new target
//!   does not shorten that hold (SG4-F17).
//! - Stop: the job is terminated (the child cannot outlive it), the readers end with the pipes, and the ETW
//!   session is stopped by its name ([`perfy_win::etw::stop_session`]); the next start also reclaims it
//!   (`--stop_existing_session`).
//! - Log (BC-295): every stop of a child is a [`Note`] naming the child, its target, how long it ran and why it
//!   stopped: the target changed or is no longer named (with the reason the host gave,
//!   [`FrameTiming::set_target_because`]), the check found the target gone, the child ended, its output flooded,
//!   or the capture stops. An end or a flood is a [`Note::Problem`]. The start note of a child for the target the
//!   previous child had repeats why that one stopped. Starts and stops are bounded by the target's debounce
//!   (2 s to start, 5 s to stop) and by the backoff of failures.
//! - Start (SG4-F05): [`FrameTiming::start`] stops the launcher's session by name once, before any child runs,
//!   so a session left by a crash of the collector does not stay until a target appears (or until a reboot,
//!   when none does); the result is a [`Note`] the host logs ([`FrameTiming::take_notes`]).
//! - Test hook (item 600, BC-87): the target check runs in [`FrameTiming::take`], on the caller's thread, and
//!   drops only the rows read before it; a test of that drop needs rows pending when it calls `take`.
//!   [`FrameTiming::start_with_rows_hook`] gives a [`RowsHook`] that the output reader calls, with the shared
//!   state locked, after each read that brought rows of the target while the pending second holds rows (rows
//!   past the second's bound are counted as overflow, not kept, and still signal), so the test waits for rows
//!   instead of sleeping a fixed time. The hook only observes: what the supervisor does is the same with or
//!   without it. Without it ([`FrameTiming::start`], the collector's), it costs one branch per read: no thread,
//!   no allocation, no `unsafe`.

use super::check::{CheckError, TargetCheck};
use super::child::{Child, LaunchError, Launcher};
use super::csv::{Counters, Row, Stream};
use super::reduce::Second;
use perfy_model::status::ReasonCode;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

/// The process frames are captured for, keyed like the class 5 snapshot.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Target {
    pub pid: u32,
    /// Process creation time (FILETIME, 100 ns).
    pub create_time: i64,
    /// The Windows session the target was named in (the agent's, never 0): checked again before each start.
    pub session: u32,
}

/// Limits and timings of the supervisor.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Limits {
    pub max_bytes_per_second: u64,
    pub flood_seconds: u32,
    pub backoff_min: Duration,
    pub backoff_max: Duration,
    pub crash_loop: u32,
    /// The wait before the next start while the status is `CrashLoop` (#150); a new target starts at once.
    pub crash_loop_retry: Duration,
    /// How often the supervisor checks the child, the target and the output rate.
    pub poll: Duration,
    /// How long a stop waits for the child to end after its job was terminated.
    pub stop_wait: Duration,
}

impl Default for Limits {
    fn default() -> Self {
        Limits {
            // About 3 400 rows of 300 bytes in UTF-16: above the 2 000 rows a second keeps.
            max_bytes_per_second: 2 << 20,
            flood_seconds: 3,
            backoff_min: Duration::from_secs(1),
            backoff_max: Duration::from_secs(60),
            crash_loop: 5,
            crash_loop_retry: Duration::from_secs(600),
            poll: Duration::from_millis(100),
            stop_wait: Duration::from_secs(2),
        }
    }
}

/// Totals since the supervisor started.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Totals {
    pub parsed: Counters,
    /// Rows of another process ID (dropped).
    pub foreign: u64,
    /// Rows beyond the per-second limit (ignored).
    pub overflow: u64,
    pub stderr_bytes: u64,
    /// Children started.
    pub starts: u64,
    /// Children that exited by themselves, flooded, or failed to start.
    pub failures: u64,
    pub floods: u64,
    /// CPU cycles of every child (`QueryProcessCycleTime`, time-stamp-counter units). The job's CPU times are
    /// charged in whole 15.625 ms clock ticks, too coarse for a child that uses a few ms per second (BC-87).
    pub cpu_cycles: u64,
    /// Peak committed memory of any child, bytes.
    pub peak_memory: u64,
    /// Targets found gone by the check (their (PID, CreateTime) left the snapshot, SG4-F02).
    pub targets_gone: u64,
    /// Rows dropped because the check could not confirm their target (gone, or no snapshot).
    pub unconfirmed: u64,
    /// Item 461 (review 447, D2-02): rows of a capture that reached the hand-over after their capture stopped (a
    /// game switch, a PresentMon exit), or that were still waiting when the next capture started: dropped and
    /// counted (they were dropped without a count).
    pub after_stop: u64,
    /// Session stops after a child that failed (SG4-F07); each one is also a [`Note::Problem`].
    pub session_stop_failures: u64,
}

/// A line for the host's log (the supervisor has no logger of its own).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Note {
    Info(String),
    Problem(String),
}

/// What the provider takes once per second.
#[derive(Clone, Debug, PartialEq)]
pub struct Report {
    /// The frames collected since the previous report (of the running target).
    pub rows: Vec<Row>,
    /// The target the rows belong to (the running child's).
    pub target: Option<Target>,
    /// Whether a child is running now.
    pub running: bool,
    /// The running child's process ID.
    pub child_pid: Option<u32>,
    /// Why no child runs although a target is set.
    pub problem: Option<(ReasonCode, String)>,
    pub totals: Totals,
}

/// The state shared by the supervisor thread, the readers and the provider.
#[derive(Debug, Default)]
struct Inner {
    desired: Option<Target>,
    stop: bool,
    /// The target and process ID of the running child.
    running: Option<Target>,
    child_pid: Option<u32>,
    second: Second,
    problem: Option<(ReasonCode, String)>,
    totals: Totals,
    /// CPU cycles of the running child so far (added to the totals when it ends).
    live_cycles: u64,
    /// The last target the check found gone: naming it again starts nothing.
    gone: Option<Target>,
    /// The target of the rows in `second` (the last child's, also after it ended).
    rows_of: Option<Target>,
    /// QPC time of the previous handover (or of the child's start): a shared sighting older than this is not
    /// used for the next one.
    confirm_since: u64,
    /// Lines for the host's log, taken by [`FrameTiming::take_notes`].
    notes: Vec<Note>,
    /// Why `desired` last changed: the host's reason ([`FrameTiming::set_target_because`]) or the check's
    /// ([`Inner::mark_gone`]). The stop note of the child that change stops names it (BC-295).
    why: Option<String>,
}

/// Gone targets are noted for the log the first time, then every this many (R2-F01); the host logs the count.
pub const GONE_NOTE_EVERY: u64 = 10;

impl Inner {
    /// Item 461: drops the rows a previous capture left (never handed over) and counts them, with that capture's rows
    /// over the per-second limit (both were dropped without a count when the next capture started).
    fn discard_pending(&mut self) {
        let left = self.second.take();
        let n = u64::try_from(left.len()).unwrap_or(u64::MAX);
        self.totals.after_stop = self.totals.after_stop.saturating_add(n);
        let overflow = std::mem::take(&mut self.second.overflow);
        self.totals.overflow = self.totals.overflow.saturating_add(overflow);
    }

    /// Records that `target` failed the check: it is never started again, and it stops being the desired one.
    /// The first gone target, then every [`GONE_NOTE_EVERY`]th, is a [`Note::Info`] (PID and session only).
    fn mark_gone(&mut self, target: Target) {
        self.totals.targets_gone = self.totals.targets_gone.saturating_add(1);
        let n = self.totals.targets_gone;
        if n == 1 || n.is_multiple_of(GONE_NOTE_EVERY) {
            self.notes.push(Note::Info(format!(
                "frame target PID {} of session {} is gone (its PID and CreateTime are not in the process \
                 snapshot, or it moved to another session): it is not started again ({n} gone target(s) so far)",
                target.pid, target.session
            )));
        }
        self.gone = Some(target);
        if self.desired == Some(target) {
            self.desired = None;
            self.why = Some("the target check found it gone".to_owned());
        }
    }
}

struct Shared {
    inner: Mutex<Inner>,
    wake: Condvar,
    /// Output bytes of the running child since the last rate check.
    window_bytes: AtomicU64,
    /// The target check, shared by the supervisor (before a start) and the provider's thread (before rows are
    /// handed over). Never taken while `inner` is held.
    check: Mutex<Box<dyn TargetCheck>>,
    /// Called by the output reader after it added rows of the target (tests only; `None` in the collector).
    rows_hook: Option<RowsHook>,
}

/// A function the output reader calls, with the shared state locked, after each read that brought rows of the
/// target while the pending second holds rows ([`FrameTiming::start_with_rows_hook`]). It must return at once
/// and must not call the [`FrameTiming`] it observes (its lock is held): sending on a channel is the intended
/// use.
pub type RowsHook = Box<dyn Fn() + Send + Sync>;

fn lock(s: &Shared) -> MutexGuard<'_, Inner> {
    s.inner.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The running frame-timing capture.
pub struct FrameTiming {
    shared: Arc<Shared>,
    thread: Option<JoinHandle<()>>,
}

impl std::fmt::Debug for FrameTiming {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FrameTiming").finish_non_exhaustive()
    }
}

fn check(s: &Shared, target: &Target) -> Result<(), CheckError> {
    s.check
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .check(target)
}

fn confirm(s: &Shared, target: &Target, since: u64) -> Result<u64, CheckError> {
    s.check
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .confirm(target, since)
}

impl FrameTiming {
    /// Starts the supervisor thread; no child runs until a target is set. `check` confirms a target's
    /// (PID, CreateTime) and session before each start and before its rows are handed over
    /// ([`super::check::SnapshotCheck`] in production).
    pub fn start(
        launcher: Box<dyn Launcher>,
        check: Box<dyn TargetCheck>,
        limits: Limits,
    ) -> std::io::Result<FrameTiming> {
        Self::start_hooked(launcher, check, limits, None)
    }

    /// [`FrameTiming::start`] with a [`RowsHook`], for tests that wait until rows are pending before they call
    /// [`FrameTiming::take`] (the module's "Test hook"). The supervisor behaves as [`FrameTiming::start`]'s.
    pub fn start_with_rows_hook(
        launcher: Box<dyn Launcher>,
        check: Box<dyn TargetCheck>,
        limits: Limits,
        hook: RowsHook,
    ) -> std::io::Result<FrameTiming> {
        Self::start_hooked(launcher, check, limits, Some(hook))
    }

    fn start_hooked(
        launcher: Box<dyn Launcher>,
        check: Box<dyn TargetCheck>,
        limits: Limits,
        rows_hook: Option<RowsHook>,
    ) -> std::io::Result<FrameTiming> {
        // SG4-F06: the session the supervisor stops by name is Perfy's own, whatever the launcher.
        if !super::child::session_allowed(launcher.session()) {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "the launcher's ETW session name is not one of Perfy's own",
            ));
        }
        let session = launcher.session().to_owned();
        let note = match perfy_win::etw::stop_session(&session) {
            Ok(true) => Note::Problem(format!(
                "stopped the ETW session {session} left by an earlier run (the collector ended without stopping it)"
            )),
            Ok(false) => Note::Info(format!(
                "no ETW session {session} was left by an earlier run"
            )),
            Err(e) => Note::Problem(format!(
                "the ETW session {session} left by an earlier run could not be stopped: {e}"
            )),
        };
        let shared = Arc::new(Shared {
            inner: Mutex::new(Inner {
                notes: vec![note],
                ..Inner::default()
            }),
            wake: Condvar::new(),
            window_bytes: AtomicU64::new(0),
            check: Mutex::new(check),
            rows_hook,
        });
        let s = Arc::clone(&shared);
        let thread = std::thread::Builder::new()
            .name("presentmon".to_owned())
            .spawn(move || {
                let reported = Arc::clone(&s);
                let run = std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || {
                    Supervisor::new(s, launcher, limits).run();
                }));
                // AGENTS.md §15: a bug of the supervisor ends the capture (its child is killed with its job),
                // and the provider reports it instead of going silent.
                if let Err(payload) = run {
                    let message = payload
                        .downcast_ref::<&str>()
                        .map(|m| (*m).to_owned())
                        .or_else(|| payload.downcast_ref::<String>().cloned())
                        .unwrap_or_else(|| "non-text panic".to_owned());
                    let detail = format!(
                        "the frame-timing supervisor panicked: {message}; no capture until the collector restarts"
                    );
                    let mut g = lock(&reported);
                    g.problem = Some((ReasonCode::Panicked, detail.clone()));
                    g.running = None;
                    g.notes.push(Note::Problem(detail));
                }
            })?;
        Ok(FrameTiming {
            shared,
            thread: Some(thread),
        })
    }

    /// The process to capture, or `None` to stop capturing. A target the check found gone counts as `None`.
    pub fn set_target(&self, target: Option<Target>) {
        self.set_target_because(target, "");
    }

    /// [`FrameTiming::set_target`] with the reason of the change, which the stop note of the child it stops
    /// names (BC-295; empty: no reason).
    pub fn set_target_because(&self, target: Option<Target>, why: &str) {
        let mut g = lock(&self.shared);
        let target = target.filter(|t| g.gone != Some(*t));
        if g.desired != target {
            g.desired = target;
            g.why = (!why.is_empty()).then(|| why.to_owned());
            drop(g);
            self.shared.wake.notify_all();
        }
    }

    pub fn target(&self) -> Option<Target> {
        lock(&self.shared).desired
    }

    /// Adds a line for the host's log (the provider's capture summary).
    pub(crate) fn note(&self, note: Note) {
        lock(&self.shared).notes.push(note);
    }

    /// The lines for the host's log since the previous call (the start's session stop, SG4-F05; failed session
    /// stops, SG4-F07).
    pub fn take_notes(&self) -> Vec<Note> {
        std::mem::take(&mut lock(&self.shared).notes)
    }

    /// The totals so far, without taking the rows (the host's status line).
    pub fn totals(&self) -> Totals {
        lock(&self.shared).totals
    }

    /// The last target the check found gone (its (PID, CreateTime) left the process snapshot).
    pub fn gone(&self) -> Option<Target> {
        lock(&self.shared).gone
    }

    /// The frames since the previous call, and the status. The rows are handed over only when the running
    /// target passes the check on a snapshot taken after they were read (SG4-F02): those read before it now,
    /// those read after it at the next call. When the target fails, the rows read before this call are dropped
    /// and counted ([`Totals::unconfirmed`]), and a gone target stops its child.
    pub fn take(&self) -> Report {
        let now = perfy_win::clock::qpc_now();
        let (owner, since, pending, running) = {
            let g = lock(&self.shared);
            (g.rows_of, g.confirm_since, !g.second.is_empty(), g.running)
        };
        // The QPC time before which the rows are confirmed; `None`: the check failed. A running child's target
        // is checked also when no row is pending (a game that presents nothing, a loading screen), so a target
        // that exited stops its child at once, not only once rows arrive (the hold of a running target).
        let confirmed = match owner {
            Some(t) if pending || running == Some(t) => match confirm(&self.shared, &t, since) {
                Ok(until) if pending => Some(until),
                Ok(_) => Some(0),
                Err(e) => {
                    let mut g = lock(&self.shared);
                    if matches!(e, CheckError::Gone(_)) && g.gone != Some(t) {
                        g.mark_gone(t);
                        drop(g);
                        self.shared.wake.notify_all();
                    }
                    None
                }
            },
            // Nothing was pending when this call looked: rows a reader adds from now on were not checked, so
            // none is handed over (they wait for the next call's check).
            _ => Some(0),
        };
        let mut g = lock(&self.shared);
        g.confirm_since = g.confirm_since.max(now);
        let rows = match confirmed {
            // A child started for another target since the check: its rows were not checked; they wait.
            _ if g.rows_of != owner => Vec::new(),
            Some(until) => g.second.take_before(until),
            None => {
                let dropped = g.second.take_before(now);
                let n = u64::try_from(dropped.len()).unwrap_or(u64::MAX);
                g.totals.unconfirmed = g.totals.unconfirmed.saturating_add(n);
                Vec::new()
            }
        };
        // Item 461: rows confirmed for a capture that no longer runs have no target to be written with (the provider
        // dropped them without a count): they are dropped and counted here.
        let rows = if !rows.is_empty() && g.running != g.rows_of {
            let n = u64::try_from(rows.len()).unwrap_or(u64::MAX);
            g.totals.after_stop = g.totals.after_stop.saturating_add(n);
            Vec::new()
        } else {
            rows
        };
        let overflow = std::mem::take(&mut g.second.overflow);
        g.totals.overflow = g.totals.overflow.saturating_add(overflow);
        let mut totals = g.totals;
        totals.cpu_cycles = totals.cpu_cycles.saturating_add(g.live_cycles);
        Report {
            rows,
            target: g.running,
            running: g.running.is_some(),
            child_pid: g.child_pid,
            problem: g.problem.clone(),
            totals,
        }
    }

    /// Stops the child (if any) and the supervisor thread.
    pub fn stop(mut self) {
        self.shutdown();
    }

    fn shutdown(&mut self) {
        lock(&self.shared).stop = true;
        self.shared.wake.notify_all();
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

impl Drop for FrameTiming {
    fn drop(&mut self) {
        self.shutdown();
    }
}

#[cfg(test)]
impl FrameTiming {
    /// A capture without a target or a supervisor thread whose check passes every target (the provider's tests).
    pub(crate) fn idle_for_tests() -> FrameTiming {
        struct Pass;
        impl TargetCheck for Pass {
            fn check(&mut self, _: &Target) -> Result<(), CheckError> {
                Ok(())
            }
        }
        FrameTiming {
            shared: Arc::new(Shared {
                inner: Mutex::new(Inner::default()),
                wake: Condvar::new(),
                window_bytes: AtomicU64::new(0),
                check: Mutex::new(Box::new(Pass)),
                rows_hook: None,
            }),
            thread: None,
        }
    }
}

/// A running child and its reader threads.
struct Running {
    target: Target,
    child: Child,
    readers: Vec<JoinHandle<()>>,
    /// Set when the reader saw the end of the output.
    ended: Arc<AtomicBool>,
    started: Instant,
}

/// Starts a reader thread named `name` running the closure; `None` when the thread could not be created.
type ReaderSpawn = fn(&str, Box<dyn FnOnce() + Send>) -> Option<JoinHandle<()>>;

struct Supervisor {
    shared: Arc<Shared>,
    launcher: Box<dyn Launcher>,
    limits: Limits,
    /// [`spawn_reader`]; tests give one that fails (a thread spawn cannot be made to fail for real).
    spawn_reader: ReaderSpawn,
    running: Option<Running>,
    /// No start before this instant (backoff).
    hold_until: Option<Instant>,
    /// No start before this instant after a permanent refusal of the executable, whatever the target (SG4-F17:
    /// a new target clears the backoff, not this hold).
    refused_until: Option<Instant>,
    /// Consecutive failures for the current target.
    failures: u32,
    /// The target of the last child that stopped and why, for the next start's note.
    last_stop: Option<(Target, String)>,
    backoff: Duration,
    /// Seconds in a row above the output-rate limit.
    flood_run: u32,
    last_rate_check: Instant,
    /// The target the failure count belongs to.
    failing_target: Option<Target>,
}

impl Supervisor {
    fn new(shared: Arc<Shared>, launcher: Box<dyn Launcher>, limits: Limits) -> Supervisor {
        Supervisor {
            shared,
            launcher,
            limits,
            spawn_reader,
            running: None,
            hold_until: None,
            refused_until: None,
            failures: 0,
            last_stop: None,
            backoff: limits.backoff_min,
            flood_run: 0,
            last_rate_check: Instant::now(),
            failing_target: None,
        }
    }

    fn run(mut self) {
        loop {
            let desired = {
                let g = lock(&self.shared);
                if g.stop {
                    break;
                }
                g.desired
            };
            self.step(desired);
            let g = lock(&self.shared);
            if g.stop {
                break;
            }
            let _ = self
                .shared
                .wake
                .wait_timeout(g, self.limits.poll)
                .unwrap_or_else(PoisonError::into_inner);
        }
        self.stop_child(Stop::Info("the capture stops".to_owned()));
    }

    fn step(&mut self, desired: Option<Target>) {
        if desired != self.failing_target {
            // A new target starts with a clean slate.
            self.failing_target = desired;
            self.failures = 0;
            self.backoff = self.limits.backoff_min;
            self.hold_until = None;
            if !self.refused() {
                lock(&self.shared).problem = None;
            }
        }
        if let Some(r) = &self.running
            && Some(r.target) != desired
        {
            let change = match desired {
                Some(t) => format!("the target changed to PID {}", t.pid),
                None => "no target is named".to_owned(),
            };
            let why = lock(&self.shared).why.clone();
            self.stop_child(Stop::Info(match why {
                Some(why) => format!("{change}: {why}"),
                None => change,
            }));
        }
        if let Some(r) = &self.running {
            let exited = r.child.process.wait(0).ok().flatten();
            if exited.is_some() || r.ended.load(Ordering::Acquire) {
                let code =
                    exited.map_or("its output closed".to_owned(), |c| format!("exit code {c}"));
                self.stop_child(Stop::Problem(format!("PresentMon ended ({code})")));
                self.fail(
                    ReasonCode::Transient,
                    format!("PresentMon ended ({code})"),
                    false,
                );
                return;
            }
            self.check_rate();
            self.update_usage();
            return;
        }
        let Some(target) = desired else {
            return;
        };
        if self.hold_until.is_some_and(|t| Instant::now() < t) || self.refused() {
            return;
        }
        // SG4-F02: the key and the session rule on a fresh snapshot, immediately before the start.
        match check(&self.shared, &target) {
            Ok(()) => {}
            Err(CheckError::Gone(_)) => {
                lock(&self.shared).mark_gone(target);
                return;
            }
            Err(e @ CheckError::Unavailable(_)) => {
                self.fail(ReasonCode::Transient, e.to_string(), false);
                return;
            }
        }
        match self.launcher.launch(target.pid) {
            Ok(child) => self.adopt(target, child),
            Err(e) => {
                let permanent = !e.retryable();
                let reason = if matches!(e, LaunchError::Spawn(_)) {
                    ReasonCode::Transient
                } else {
                    e.reason()
                };
                self.fail(reason, e.to_string(), permanent);
            }
        }
    }

    /// Whether a permanent refusal of the executable still holds every start.
    fn refused(&self) -> bool {
        self.refused_until.is_some_and(|t| Instant::now() < t)
    }

    /// Records a failure and schedules the next start.
    fn fail(&mut self, reason: ReasonCode, detail: String, permanent: bool) {
        self.failures = self.failures.saturating_add(1);
        let mut g = lock(&self.shared);
        g.totals.failures = g.totals.failures.saturating_add(1);
        let wait = if permanent {
            self.limits.backoff_max
        } else {
            let w = self.backoff;
            self.backoff = (self.backoff * 2).min(self.limits.backoff_max);
            w
        };
        self.hold_until = Some(Instant::now() + wait);
        if permanent {
            self.refused_until = self.hold_until;
        }
        g.problem = if self.failures >= self.limits.crash_loop && !permanent {
            self.hold_until = Some(Instant::now() + self.limits.crash_loop_retry);
            Some((ReasonCode::CrashLoop, detail))
        } else {
            Some((reason, detail))
        };
    }

    fn adopt(&mut self, target: Target, mut child: Child) {
        let ended = Arc::new(AtomicBool::new(false));
        let spawn_reader = self.spawn_reader;
        let mut readers = Vec::new();
        let shared = Arc::clone(&self.shared);
        let done = Arc::clone(&ended);
        let pid = target.pid;
        if let Some(mut out) = child.stdout.take() {
            readers.push(spawn_reader(
                "presentmon-out",
                Box::new(move || {
                    read_rows(&shared, pid, READ_PAUSE, |buf| out.read(buf).unwrap_or(0));
                    done.store(true, Ordering::Release);
                }),
            ));
        }
        let shared = Arc::clone(&self.shared);
        if let Some(mut err) = child.stderr.take() {
            readers.push(spawn_reader(
                "presentmon-err",
                Box::new(move || drain(&shared, &mut err)),
            ));
        }
        if readers.iter().any(Option::is_none) {
            // BC-2917: a child whose output is not read (its pipe fills and it blocks, no row ever arrives) is
            // not adopted: the child is stopped with its job and the readers already started are joined, and
            // the start fails like any other.
            let detail = "a reader thread for the PresentMon child could not be started".to_owned();
            self.running = Some(Running {
                target,
                child,
                readers: readers.into_iter().flatten().collect(),
                ended,
                started: Instant::now(),
            });
            self.stop_child(Stop::Problem(detail.clone()));
            self.fail(ReasonCode::Transient, detail, false);
            return;
        }
        // SG4 C4: the job limits as the kernel holds them, for the log (the staged upgrade step records them).
        let limits = match child.job.limits() {
            Ok(l) => Note::Info(format!(
                "PresentMon child PID {} started for PID {} of session {}: job limits flags 0x{:X}, {} active \
                 process(es), {} B per process, CPU rate control 0x{:X}, rate {}",
                child.process.pid,
                target.pid,
                target.session,
                l.flags,
                l.active_processes,
                l.process_memory,
                l.cpu_control,
                l.cpu_rate
            )),
            Err(e) => Note::Problem(format!(
                "PresentMon child PID {} started; its job limits could not be read: {e}",
                child.process.pid
            )),
        };
        // BC-295: the start for the target the previous child had says why that one stopped.
        let limits = match self.last_stop.take() {
            Some((t, why)) if t == target => {
                let again = |text: String| format!("{text}; restarted for the same target: {why}");
                match limits {
                    Note::Info(text) => Note::Info(again(text)),
                    Note::Problem(text) => Note::Problem(again(text)),
                }
            }
            _ => limits,
        };
        {
            let mut g = lock(&self.shared);
            g.notes.push(limits);
            g.running = Some(target);
            g.rows_of = Some(target);
            g.child_pid = Some(child.process.pid);
            g.totals.starts = g.totals.starts.saturating_add(1);
            g.discard_pending();
            g.live_cycles = 0;
            g.confirm_since = perfy_win::clock::qpc_now();
        }
        super::check::watch(Some(target.pid));
        self.shared.window_bytes.store(0, Ordering::Relaxed);
        self.flood_run = 0;
        self.last_rate_check = Instant::now();
        self.running = Some(Running {
            target,
            child,
            readers: readers.into_iter().flatten().collect(),
            ended,
            started: Instant::now(),
        });
    }

    /// Once a second: output above the limit for `flood_seconds` seconds in a row kills the child.
    fn check_rate(&mut self) {
        if self.last_rate_check.elapsed() < Duration::from_secs(1) {
            return;
        }
        self.last_rate_check = Instant::now();
        let bytes = self.shared.window_bytes.swap(0, Ordering::Relaxed);
        if bytes > self.limits.max_bytes_per_second {
            self.flood_run = self.flood_run.saturating_add(1);
        } else {
            self.flood_run = 0;
        }
        if self.flood_run >= self.limits.flood_seconds {
            self.stop_child(Stop::Problem(format!(
                "PresentMon output flood (over {} B/s for {} s)",
                self.limits.max_bytes_per_second, self.limits.flood_seconds
            )));
            lock(&self.shared).totals.floods += 1;
            self.fail(
                ReasonCode::Transient,
                format!(
                    "PresentMon output flood (over {} B/s)",
                    self.limits.max_bytes_per_second
                ),
                false,
            );
        } else if let Some(r) = &self.running
            && r.started.elapsed() > Duration::from_secs(10)
            && self.failures > 0
        {
            // Ten seconds of normal running clear the failure count.
            self.failures = 0;
            self.backoff = self.limits.backoff_min;
            lock(&self.shared).problem = None;
        }
    }

    fn update_usage(&mut self) {
        let Some(r) = &self.running else {
            return;
        };
        // The job holds only the child (its active-process limit is 1), so the child's cycles are the job's.
        if let Ok(c) = r.child.process.cycle_time() {
            lock(&self.shared).live_cycles = c;
        }
        if let Ok(u) = r.child.job.usage() {
            let mut g = lock(&self.shared);
            // Read while the child runs: the job's peak is not kept once its process was terminated.
            g.totals.peak_memory = g
                .totals
                .peak_memory
                .max(u64::try_from(u.peak_process_memory).unwrap_or(u64::MAX));
        }
    }

    /// Terminates the running child's job, waits for it and its readers, and stops its ETW session; notes the
    /// stop and `why` (BC-295).
    fn stop_child(&mut self, why: Stop) {
        let Some(r) = self.running.take() else {
            return;
        };
        let child_pid = r.child.process.pid;
        let ran = r.started.elapsed().as_secs();
        let _ = r.child.job.terminate(1);
        let _ = r
            .child
            .process
            .wait(u32::try_from(self.limits.stop_wait.as_millis()).unwrap_or(u32::MAX));
        let usage = r.child.job.usage().ok();
        let cycles = r.child.process.cycle_time().ok();
        drop(r.child);
        for t in r.readers {
            let _ = t.join();
        }
        super::check::unwatch(r.target.pid);
        let session = self.launcher.session().to_owned();
        let stopped = perfy_win::etw::stop_session(&session);
        let mut g = lock(&self.shared);
        if let Err(e) = stopped {
            g.totals.session_stop_failures = g.totals.session_stop_failures.saturating_add(1);
            let failures = g.totals.session_stop_failures;
            g.notes.push(Note::Problem(format!(
                "the ETW session {session} could not be stopped after its child: {e} ({failures} failure(s) so far)"
            )));
        }
        let (why, problem) = match why {
            Stop::Info(text) => (text, false),
            Stop::Problem(text) => (text, true),
        };
        let line = format!(
            "PresentMon child PID {child_pid} for PID {} of session {} stopped after {ran} s: {why}",
            r.target.pid, r.target.session
        );
        g.notes.push(if problem {
            Note::Problem(line)
        } else {
            Note::Info(line)
        });
        self.last_stop = Some((r.target, format!("child PID {child_pid} stopped: {why}")));
        g.running = None;
        g.child_pid = None;
        // The last reading while it ran, if the final one failed: the total never goes back.
        let cycles = cycles.unwrap_or(g.live_cycles).max(g.live_cycles);
        g.totals.cpu_cycles = g.totals.cpu_cycles.saturating_add(cycles);
        g.live_cycles = 0;
        if let Some(u) = usage {
            g.totals.peak_memory = g
                .totals
                .peak_memory
                .max(u64::try_from(u.peak_process_memory).unwrap_or(u64::MAX));
        }
    }
}

/// Why a child is stopped, for its note: a [`Note::Problem`] when the child failed (BC-295).
enum Stop {
    Info(String),
    Problem(String),
}

fn spawn_reader(name: &str, f: Box<dyn FnOnce() + Send>) -> Option<JoinHandle<()>> {
    std::thread::Builder::new()
        .name(name.to_owned())
        .spawn(f)
        .ok()
}

/// Size of one read from a child's pipe: its standard-output pipe's buffer.
const READ_CHUNK: usize = perfy_win::helper::OUTPUT_PIPE_BUFFER as usize;

/// The output reader's wait after a read that did not fill its buffer: the rows of 50 ms (about 15 KiB at
/// 500 fps) gather in the pipe (64 KiB) and arrive in one read; a frame reaches its second at most 50 ms after
/// PresentMon wrote it. A full read is followed by the next at once, so a faster child is read as fast as it
/// writes.
pub const READ_PAUSE: Duration = Duration::from_millis(50);

/// Parses the child's output until it ends (`read` returns 0: the pipe closed or failed); rows of other processes
/// are counted and dropped.
fn read_rows(shared: &Shared, pid: u32, pause: Duration, mut read: impl FnMut(&mut [u8]) -> usize) {
    let mut stream = Stream::new();
    let mut buf = vec![0u8; READ_CHUNK];
    let mut reported = Counters::default();
    let mut rows = Vec::new();
    loop {
        let n = match read(&mut buf) {
            0 => break,
            n => n.min(buf.len()),
        };
        let at = perfy_win::clock::qpc_now();
        shared
            .window_bytes
            .fetch_add(u64::try_from(n).unwrap_or(u64::MAX), Ordering::Relaxed);
        let mut foreign = 0u64;
        stream.push(buf.get(..n).unwrap_or(&[]), |r| {
            if r.pid == pid {
                rows.push(r);
            } else {
                foreign += 1;
            }
        });
        let added = !rows.is_empty();
        let mut g = lock(shared);
        for r in rows.drain(..) {
            g.second.add(r, at);
        }
        g.totals.foreign = g.totals.foreign.saturating_add(foreign);
        let c = stream.counters;
        add_counters(&mut g.totals.parsed, &c, &reported);
        reported = c;
        // Under the lock: a `take` cannot hand the rows over between their addition and the signal.
        if let Some(hook) = &shared.rows_hook
            && added
            && !g.second.is_empty()
        {
            hook();
        }
        drop(g);
        if let Some(wait) = pause_after(n, buf.len(), pause) {
            std::thread::sleep(wait);
        }
    }
}

/// The wait before the next read after one of `n` bytes into a buffer of `capacity`: `pause` unless the read
/// filled the buffer (more is waiting) or there is no pause.
fn pause_after(n: usize, capacity: usize, pause: Duration) -> Option<Duration> {
    (n < capacity && !pause.is_zero()).then_some(pause)
}

fn add_counters(total: &mut Counters, now: &Counters, before: &Counters) {
    let d = |a: u64, b: u64| a.saturating_sub(b);
    total.rows = total.rows.saturating_add(d(now.rows, before.rows));
    total.columns = total.columns.saturating_add(d(now.columns, before.columns));
    total.values = total.values.saturating_add(d(now.values, before.values));
    total.overlong = total
        .overlong
        .saturating_add(d(now.overlong, before.overlong));
    total.headers_refused = total
        .headers_refused
        .saturating_add(d(now.headers_refused, before.headers_refused));
    total.bytes = total.bytes.saturating_add(d(now.bytes, before.bytes));
}

/// Reads and discards the child's standard error, counting its bytes (they count against the rate limit).
fn drain(shared: &Shared, err: &mut perfy_win::helper::PipeReader) {
    let mut buf = vec![0u8; READ_CHUNK];
    loop {
        let n = match err.read(&mut buf) {
            Ok(0) | Err(_) => break,
            Ok(n) => u64::try_from(n).unwrap_or(u64::MAX),
        };
        shared.window_bytes.fetch_add(n, Ordering::Relaxed);
        let mut g = lock(shared);
        g.totals.stderr_bytes = g.totals.stderr_bytes.saturating_add(n);
    }
}

#[cfg(test)]
#[path = "ingest_tests.rs"]
mod ingest_tests;

#[cfg(test)]
#[path = "adopt_tests.rs"]
mod adopt_tests;
