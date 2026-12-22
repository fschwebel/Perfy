//! Failure isolation of the agent's sources (AGENTS.md §15): each source runs on a thread of its own, so a source
//! that panics or hangs (a vendor library, a shell property store, a HID read) leaves the others and the
//! connection to the collector working.
//!
//! - A [`Runner`] builds its source on its thread ([`Spec::make`]; a vendor session never changes threads), polls
//!   it while the agent is connected, and hands the messages to the connection thread tagged with the connection's
//!   generation (messages produced for an earlier connection are dropped).
//! - Item 255 (P-F03, BC-2975): between polls the thread sleeps until the source's next due time
//!   ([`Source::next_due`]), never sooner than [`POLL`] after the last poll and never longer than [`MAX_WAIT`]
//!   (the clock is read again: a relative wait does not count the time the PC slept), or until a command wakes it:
//!   a connection, its end, the settings (a changed interval takes effect at once), or the end of the connection
//!   thread, which drops the runner and so its channel (the stop; a stop before the wait is seen by it). A source
//!   is polled after each command, at its due time and after it is built; a wake-up before the due time polls
//!   nothing. The source decides what it reads at each poll, as before.
//! - Every call into the source runs inside `catch_unwind`. A panic drops the source, reports it through
//!   [`Spec::status`] (`Unavailable{Panicked}`), and builds it again after a backoff of 1 s doubling to 60 s,
//!   then replays the last `Configure` and `connected()`; after [`MAX_RESTARTS`] restarts without a quiet
//!   [`FORGET`] (a run that long since its last build), the source is built again only once per [`FORGET`], so a
//!   transient cause recovers and a persistent one costs one attempt every 10 minutes (R28b-F01). A rebuild that
//!   returns `Err` is tried again after [`FORGET`] too, and its error replaces the panic report (T5-F03). A
//!   drop that panics after a panic leaks what its `Drop::drop` body had not released yet (the unwind still drops
//!   the source's fields); after [`MAX_LEAKS`] of them the source is not built again until the agent restarts, and
//!   its status says so (T5-F04). A field drop that panics during that unwind aborts the agent process: Rust
//!   aborts on a panic while panicking, which `catch_unwind` cannot catch (N1r2b-I02; residual AR13 in
//!   threat-model.md; `perfy-agent --supervise` restarts the worker).
//! - The connection thread asks each runner for a hang ([`Runner::hang`]): a call longer than the limit is
//!   logged and reported as `Unavailable{Hung}` once; the thread is left in its call, and when the call returns,
//!   the source is connected again (everything is sent again). Item 255: the runner's thread raises the
//!   connection thread's wake-up event after each batch it hands over ([`Runner::start_waking`]), and the
//!   connection thread's next look for a hang is a deadline of its wait ([`Runner::hang_check_at`]).
//! - Item 549 (BC-2680): a call's length is its awake time, counted look by look: each look adds the step since the
//!   previous look at that call, at most [`AWAKE_STEP_MAX`]. `Instant` counts a sleep of the PC, and a call frozen
//!   across a sleep was reported hung at every wake, before the call returned and before the agent's own resume
//!   notification; a sleep now counts at most one step. The connection thread looks at least every heartbeat, while
//!   connected and in its waits between two connections (`link::wait_between`), so a step while awake stays under
//!   the cap and a hang is reported 30 to 35 s after it began, also across a disconnection.
//! - A new connection learns the state of a source that is down (R28b-F02): a source waiting for its rebuild
//!   after a panic sends its last `Unavailable{Panicked}` status again, and a source still in a hung call is
//!   reported `Unavailable{Hung}` again, so the collector never shows such a source as merely silent.

use perfy_model::log::Logger;
use perfy_model::status::{ReasonCode, SourceStatus};
use perfy_wire::agent::{AgentMessage, Configure, HEARTBEAT_INTERVAL_S};
use std::any::Any;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use crate::link::Source;
use perfy_win::pipe::WakeEvent;

/// The shortest time between two timed polls of a source (the polling period before item 255), and the period of a
/// source that does not say when it is due ([`Source::next_due`]).
pub const POLL: Duration = Duration::from_millis(100);
/// The longest sleep of a source thread before it reads the clock again (as the collector's lanes, item 255): a
/// relative wait does not count the time the PC slept, so a source due after a resume is polled within this.
pub const MAX_WAIT: Duration = Duration::from_secs(5);
/// The first and the longest wait before a source that panicked is built again.
pub const BACKOFF_FIRST: Duration = Duration::from_secs(1);
pub const BACKOFF_MAX: Duration = Duration::from_secs(60);
/// Restarts after panics before the source is retried only once per [`FORGET`].
pub const MAX_RESTARTS: u32 = 5;
/// A source that ran this long since its last build without a panic starts the restart count again; it is also
/// the wait before each attempt once the restarts are used up (R28b-F01).
pub const FORGET: Duration = Duration::from_secs(600);
/// Panics whose drop of the source panicked too (leaking what that drop had not released) before the source is not
/// built again
/// (T5-F04): the at most 6 builds per worker lifetime of the rule before R28b-F01. Panics with clean drops keep
/// their slow retries.
pub const MAX_LEAKS: u32 = 6;
/// A call into a source longer than this, in awake time, is a hang.
pub const HANG_LIMIT: Duration = Duration::from_secs(30);
/// The longest step between two looks at a call that counts toward [`HANG_LIMIT`] (item 549, BC-2680): one second
/// over the heartbeat, which bounds the connection thread's waits, connected or between two connections. A longer
/// step is a sleep of the PC, which `Instant` counts, or a connection thread held up that long; only this much of it
/// counts.
pub const AWAKE_STEP_MAX: Duration = Duration::from_secs(HEARTBEAT_INTERVAL_S + 1);

/// Builds a source on its runner's thread; `Err` says why it cannot run here (logged once, not retried). An `Err`
/// from a rebuild after a panic is retried after [`FORGET`] and reported (T5-F03).
pub type Make = Box<dyn FnMut() -> Result<Box<dyn Source>, String> + Send>;

/// One source of the agent.
pub struct Spec {
    /// Short name for the log.
    pub name: &'static str,
    pub make: Make,
    /// The status message of this source (`GpuStatus`, `CoolerStatus`), if it has one: a panic or a hang is
    /// reported through it.
    pub status: Option<fn(SourceStatus) -> AgentMessage>,
}

enum Command {
    Connected(u64),
    Disconnected,
    Configure(Configure),
}

/// The call in progress and when it started (read by the connection thread).
type Beat = Arc<Mutex<Option<(&'static str, Instant)>>>;

/// The awake time of the call in progress, counted at the connection thread's looks (item 549).
#[derive(Clone, Copy)]
struct Watch {
    /// The start of the call counted (its beat).
    since: Instant,
    /// The last look at it.
    last: Instant,
    /// Its awake time up to that look.
    awake: Duration,
}

/// A source on its own thread.
pub struct Runner {
    name: &'static str,
    commands: Sender<Command>,
    messages: Receiver<(u64, Vec<AgentMessage>)>,
    beat: Beat,
    status: Option<fn(SourceStatus) -> AgentMessage>,
    /// The call reported hung, until it returns.
    hung: Option<&'static str>,
    /// The detail of that report, and the connection it was last sent to.
    hung_detail: String,
    hung_for: Option<u64>,
    /// The awake time of the call in progress at the last look; `None` without a call then.
    watch: Option<Watch>,
}

/// The most bytes of a panic message or a build error in a status detail ([`status_detail`]): the rest of the
/// detail (the restart count and the wait) then fits too.
const CAUSE_MAX: usize = 128;

/// A status detail within the wire's `MAX_DETAIL` bytes (BC-3049): a longer one cannot be encoded, and the link
/// drops the whole status message (`link::send_or_drop`), so the collector kept the status before the panic.
fn status_detail(detail: &str) -> String {
    perfy_model::sanitize::text(detail, perfy_wire::model::MAX_DETAIL)
}

fn panic_message(payload: &(dyn Any + Send)) -> String {
    payload
        .downcast_ref::<&str>()
        .map(|s| (*s).to_owned())
        .or_else(|| payload.downcast_ref::<String>().cloned())
        .unwrap_or_else(|| String::from("non-text panic"))
}

impl Runner {
    /// Starts the thread of `spec` without a wake-up (tests).
    #[cfg(test)]
    pub fn start(spec: Spec, log: &Arc<Logger>) -> std::io::Result<Runner> {
        Runner::start_waking(spec, log, None)
    }

    /// [`Runner::start`] whose thread raises `wake` after each batch of messages it hands over (item 255): the
    /// connection thread waits for it beside the pipe, where it looked at the channel every 100 ms.
    pub fn start_waking(
        spec: Spec,
        log: &Arc<Logger>,
        wake: Option<Arc<WakeEvent>>,
    ) -> std::io::Result<Runner> {
        let (commands, command_rx) = mpsc::channel();
        let (message_tx, messages) = mpsc::channel();
        let beat: Beat = Arc::default();
        let status = spec.status;
        let name = spec.name;
        {
            let (beat, log) = (Arc::clone(&beat), Arc::clone(log));
            std::thread::Builder::new()
                .name(format!("perfy-agent-{name}"))
                .spawn(move || {
                    let mut thread = SourceThread {
                        spec,
                        source: None,
                        log,
                        beat,
                        out: message_tx,
                        wake,
                        generation: None,
                        configure: None,
                        panics: 0,
                        up_since: None,
                        build_at: Some(Instant::now()),
                        failure: None,
                        leaks: 0,
                        due: None,
                    };
                    thread.run(&command_rx);
                })?;
        }
        Ok(Runner {
            name,
            commands,
            messages,
            beat,
            status,
            hung: None,
            hung_detail: String::new(),
            hung_for: None,
            watch: None,
        })
    }

    /// A new connection (`generation`): the source sends everything again.
    pub fn connected(&self, generation: u64) {
        let _ = self.commands.send(Command::Connected(generation));
    }

    /// The connection ended: the source is not polled until the next one.
    pub fn disconnected(&self) {
        let _ = self.commands.send(Command::Disconnected);
    }

    pub fn configure(&self, settings: &Configure) {
        let _ = self.commands.send(Command::Configure(*settings));
    }

    /// Appends the messages produced for `generation`; those of earlier connections are dropped.
    pub fn drain(&self, generation: u64, out: &mut Vec<AgentMessage>) {
        while let Ok((g, batch)) = self.messages.try_recv() {
            if g == generation {
                out.extend(batch);
            }
        }
    }

    /// When the connection thread must next call [`Runner::hang`] if nothing wakes it before (item 255): just after
    /// the call in progress passes `limit` in awake time if no sleep comes first, and at most [`AWAKE_STEP_MAX`]
    /// after the last look at it (item 549: a later look counts only that much of its step), or [`POLL`] after
    /// `now` while a call reported hung has not returned (its return wakes nothing), as often as before item 255.
    /// `None`: no call in progress. A call that starts after this look is seen at the connection thread's next
    /// turn, its heartbeat at the latest.
    pub fn hang_check_at(&self, now: Instant, limit: Duration) -> Option<Instant> {
        let calling = *self.beat.lock().unwrap_or_else(PoisonError::into_inner);
        match (calling, self.hung) {
            (_, Some(_)) => now.checked_add(POLL),
            (Some((_, since)), None) => {
                let (last, awake) = self.watched(since);
                let rest = limit
                    .saturating_sub(awake)
                    .saturating_add(Duration::from_millis(1));
                last.checked_add(rest.min(AWAKE_STEP_MAX))
            }
            (None, None) => None,
        }
    }

    /// The last look at the call that started at `since` and its awake time then; for a call not looked at yet,
    /// its start and no time.
    fn watched(&self, since: Instant) -> (Instant, Duration) {
        match self.watch {
            Some(w) if w.since == since => (w.last, w.awake),
            _ => (since, Duration::ZERO),
        }
    }

    /// A look at `now` at the call that started at `since`: adds the step since the last look at it, at most
    /// [`AWAKE_STEP_MAX`], and returns the call's awake time (item 549).
    fn look(&mut self, since: Instant, now: Instant) -> Duration {
        let (last, awake) = self.watched(since);
        let awake = awake.saturating_add(now.saturating_duration_since(last).min(AWAKE_STEP_MAX));
        self.watch = Some(Watch {
            since,
            last: last.max(now),
            awake,
        });
        awake
    }

    /// Checks for a call that has lasted longer than `limit` in awake time at `now` (a look, item 549): returns the
    /// log line and the status message to send, once per hang and connection (a new `generation` is told again,
    /// R28b-F02). When a hung call returns, the source is connected again (`generation`).
    pub fn hang(
        &mut self,
        now: Instant,
        limit: Duration,
        generation: Option<u64>,
    ) -> Option<(String, Option<AgentMessage>)> {
        let calling = *self.beat.lock().unwrap_or_else(PoisonError::into_inner);
        let awake = match calling {
            Some((_, since)) => self.look(since, now),
            None => {
                self.watch = None;
                Duration::ZERO
            }
        };
        match (calling, self.hung) {
            (Some((call, _)), None) if awake > limit => {
                self.hung = Some(call);
                self.hung_for = generation;
                let detail = format!("{call}() did not return within {} ms", limit.as_millis());
                let line = format!("source {}: {detail}", self.name);
                self.hung_detail.clone_from(&detail);
                let status = self.status.map(|s| {
                    s(SourceStatus::Unavailable {
                        reason: ReasonCode::Hung,
                        detail,
                    })
                });
                Some((line, status))
            }
            (Some(_), Some(call)) if generation.is_some() && generation != self.hung_for => {
                self.hung_for = generation;
                let line = format!(
                    "source {}: {call}() is still in its call; reported to the new connection",
                    self.name
                );
                let status = self.status.map(|s| {
                    s(SourceStatus::Unavailable {
                        reason: ReasonCode::Hung,
                        detail: self.hung_detail.clone(),
                    })
                });
                Some((line, status))
            }
            (None, Some(call)) => {
                self.hung = None;
                self.hung_for = None;
                if let Some(g) = generation {
                    self.connected(g);
                }
                Some((
                    format!("source {}: the hung {call}() returned", self.name),
                    None,
                ))
            }
            _ => None,
        }
    }
}

/// The state of one runner's thread.
struct SourceThread {
    spec: Spec,
    source: Option<Box<dyn Source>>,
    log: Arc<Logger>,
    beat: Beat,
    out: Sender<(u64, Vec<AgentMessage>)>,
    /// Raised after each batch handed over through `out` (item 255).
    wake: Option<Arc<WakeEvent>>,
    /// The current connection, while connected.
    generation: Option<u64>,
    configure: Option<Configure>,
    panics: u32,
    /// When the source was last built, while it runs (cleared by a panic): a run of [`FORGET`] resets `panics`.
    up_since: Option<Instant>,
    /// When to build the source (again); `None`: it cannot run here, or it is being built.
    build_at: Option<Instant>,
    /// The last panic report while the source is down, sent again to a new connection (R28b-F02).
    failure: Option<SourceStatus>,
    /// Drops after a panic that panicked too, leaking what the `drop` body had not released (T5-F04).
    leaks: u32,
    /// When the running source is next polled without a command ([`Source::next_due`], at least [`POLL`] after the
    /// last poll); `None`: not until a command.
    due: Option<Instant>,
}

impl SourceThread {
    fn run(&mut self, commands: &Receiver<Command>) {
        loop {
            let now = Instant::now();
            let received = match self.wake_at() {
                Some(at) => commands.recv_timeout(at.saturating_duration_since(now).min(MAX_WAIT)),
                None => commands.recv().map_err(|_| RecvTimeoutError::Disconnected),
            };
            let commanded = match received {
                Ok(command) => {
                    self.command(command);
                    // Everything queued before the next poll.
                    while let Ok(command) = commands.try_recv() {
                        self.command(command);
                    }
                    true
                }
                Err(RecvTimeoutError::Timeout) => false,
                // The connection thread has ended (the runner was dropped): the stop.
                Err(RecvTimeoutError::Disconnected) => return,
            };
            if !self.turn(commanded, Instant::now()) {
                return;
            }
        }
    }

    /// When the thread must wake without a command: the rebuild of a source that is down, or the due time
    /// of a running, connected one; `None`: only a command (or the stop) wakes it.
    fn wake_at(&self) -> Option<Instant> {
        let build = self.build_at.filter(|_| self.source.is_none());
        let poll = self
            .due
            .filter(|_| self.source.is_some() && self.generation.is_some());
        build.into_iter().chain(poll).min()
    }

    /// One wake-up at `now`: builds the source when its time came, then polls it while connected, after a command
    /// (`commanded`), a build or at its due time. A wake-up before the due time (spurious, or the clock read again
    /// after [`MAX_WAIT`]) polls nothing. Returns false when the connection thread is gone.
    fn turn(&mut self, commanded: bool, now: Instant) -> bool {
        let mut built = false;
        if self.source.is_none() && self.build_at.is_some_and(|at| now >= at) {
            self.build();
            built = self.source.is_some();
        }
        let due = self.due.is_none_or(|at| now >= at);
        let Some(generation) = self.generation else {
            return true;
        };
        if !(commanded || built || due) {
            return true;
        }
        let mut batch = Vec::new();
        let mut next = None;
        self.call("poll", |s| {
            s.poll(now, &mut batch);
            next = s.next_due(now);
        });
        // Never sooner than POLL after this poll: a source that says "now" again is not polled in a loop.
        self.due = next.map(|at| at.max(now.checked_add(POLL).unwrap_or(now)));
        batch.is_empty() || self.hand_over(generation, batch)
    }

    /// Hands a batch to the connection thread, then wakes it (item 255: the batch is in the channel before the
    /// wake-up, and the connection thread drains the channel after every wake-up). False when that thread is gone.
    fn hand_over(&self, generation: u64, batch: Vec<AgentMessage>) -> bool {
        if self.out.send((generation, batch)).is_err() {
            return false;
        }
        if let Some(wake) = &self.wake {
            // A failed raise leaves the batch to the connection thread's next turn (its heartbeat at the latest).
            let _ = wake.wake();
        }
        true
    }

    fn command(&mut self, command: Command) {
        match command {
            Command::Connected(g) => {
                self.generation = Some(g);
                if self.source.is_none() {
                    // R28b-F02: a source down after a panic tells the new connection so.
                    if let (Some(status), Some(failure)) = (self.spec.status, self.failure.clone())
                    {
                        let _ = self.hand_over(g, vec![status(failure)]);
                    }
                }
                self.call("connected", |s| s.connected());
            }
            Command::Disconnected => self.generation = None,
            Command::Configure(c) => {
                self.configure = Some(c);
                self.call("configure", |s| s.configure(&c));
            }
        }
    }

    /// Builds the source, then gives it the last settings and a connection.
    fn build(&mut self) {
        self.build_at = None;
        let make = &mut self.spec.make;
        *self.beat.lock().unwrap_or_else(PoisonError::into_inner) = Some(("build", Instant::now()));
        let built = catch_unwind(AssertUnwindSafe(make));
        *self.beat.lock().unwrap_or_else(PoisonError::into_inner) = None;
        match built {
            Ok(Ok(source)) => {
                self.source = Some(source);
                self.up_since = Some(Instant::now());
                self.failure = None;
            }
            Ok(Err(why)) => {
                self.log.warn(
                    "source",
                    &format!("source {} not started: {why}", self.spec.name),
                );
                if self.failure.is_some() {
                    // T5-F03: a rebuild after a panic. The source ran here before, so the error may be
                    // transient: tried again after FORGET, and the replayed status says what happened.
                    self.build_at = Instant::now().checked_add(FORGET);
                    let failure = SourceStatus::Unavailable {
                        reason: ReasonCode::Panicked,
                        detail: status_detail(&format!(
                            "rebuilt after a panic, not started: {}; tried again in {} s",
                            perfy_model::sanitize::text(&why, CAUSE_MAX),
                            FORGET.as_secs()
                        )),
                    };
                    if let (Some(status), Some(g)) = (self.spec.status, self.generation) {
                        // Item 447: through hand_over, which also wakes the connection thread (it waited for its
                        // next heartbeat, up to 5 s).
                        let _ = self.hand_over(g, vec![status(failure.clone())]);
                    }
                    self.failure = Some(failure);
                }
                return;
            }
            Err(payload) => {
                self.panicked("build", &*payload);
                return;
            }
        }
        if let Some(c) = self.configure {
            self.call("configure", |s| s.configure(&c));
        }
        self.call("connected", |s| s.connected());
    }

    /// Calls `f` on the source inside `catch_unwind`, with the call visible to the connection thread.
    fn call(&mut self, call: &'static str, f: impl FnOnce(&mut dyn Source)) {
        let Some(source) = self.source.as_mut() else {
            return;
        };
        *self.beat.lock().unwrap_or_else(PoisonError::into_inner) = Some((call, Instant::now()));
        let result = catch_unwind(AssertUnwindSafe(|| f(&mut **source)));
        *self.beat.lock().unwrap_or_else(PoisonError::into_inner) = None;
        if let Err(payload) = result {
            self.panicked(call, &*payload);
        }
    }

    /// Drops the source after a panic in `call`, reports it and plans its restart.
    fn panicked(&mut self, call: &str, payload: &(dyn Any + Send)) {
        self.panicked_at(call, payload, Instant::now());
    }

    /// [`SourceThread::panicked`] at `now`.
    fn panicked_at(&mut self, call: &str, payload: &(dyn Any + Send), now: Instant) {
        // Dropping a source in an unknown state may panic too: what its `drop` body had not released leaks (the
        // unwind still drops its fields), T5-F04. A field drop that panics during that unwind aborts the process
        // (N1r2b-I02, AR13).
        if let Some(source) = self.source.take()
            && catch_unwind(AssertUnwindSafe(move || drop(source))).is_err()
        {
            self.leaks = self.leaks.saturating_add(1);
        }
        if self
            .up_since
            .take()
            .is_some_and(|t| now.saturating_duration_since(t) > FORGET)
        {
            self.panics = 0;
        }
        let message = format!(
            "panicked in {call}: {}",
            perfy_model::sanitize::text(&panic_message(payload), CAUSE_MAX)
        );
        let detail = if self.leaks >= MAX_LEAKS {
            // T5-F04: every rebuild would leak again (vendor sessions, handles, threads): the one give-up.
            self.build_at = None;
            format!(
                "{message}; its drop panicked {} times (resources leaked): not built again until the agent \
                 restarts",
                self.leaks
            )
        } else if self.panics >= MAX_RESTARTS {
            // R28b-F01: not given up for good; one attempt per FORGET while it keeps panicking.
            self.build_at = now.checked_add(FORGET);
            format!(
                "{message}; {} restarts used up, tried again in {} s",
                self.panics,
                FORGET.as_secs()
            )
        } else {
            let wait = backoff(self.panics);
            self.panics = self.panics.saturating_add(1);
            self.build_at = now.checked_add(wait);
            format!(
                "{message}; restart {} of {MAX_RESTARTS} in {} s",
                self.panics,
                wait.as_secs()
            )
        };
        self.log
            .error("source", &format!("source {}: {detail}", self.spec.name));
        let failure = SourceStatus::Unavailable {
            reason: ReasonCode::Panicked,
            detail: status_detail(&detail),
        };
        if let (Some(status), Some(g)) = (self.spec.status, self.generation) {
            // Item 447: through hand_over, which also wakes the connection thread.
            let _ = self.hand_over(g, vec![status(failure.clone())]);
        }
        self.failure = Some(failure);
    }
}

/// The wait before restart number `n` (0 for the first): [`BACKOFF_FIRST`] doubling, up to [`BACKOFF_MAX`].
pub fn backoff(n: u32) -> Duration {
    let factor = 1u32.checked_shl(n.min(31)).unwrap_or(u32::MAX);
    BACKOFF_FIRST.saturating_mul(factor).min(BACKOFF_MAX)
}

#[cfg(test)]
#[path = "contain_tests.rs"]
mod tests;
