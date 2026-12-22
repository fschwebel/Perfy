//! The collector runtime (docs/design/sensors.md section 14): lanes call the providers on their ticks, a
//! supervisor thread assembles frames, hands them to the host's [`FrameSink`] and watches for hung calls.
//!
//! - Fast lane: one thread ticking at whole UTC seconds; a fast provider with a longer period is called on the
//!   ticks of its own grid. Slow lanes: one thread per slow provider, at its period.
//! - Every provider call (`sample()`, `on_event()`, `description_changed()`, `describe()`) runs inside
//!   `catch_unwind` (AGENTS.md §15): a panic reports the provider `Unavailable{Panicked}` (its series get
//!   SOURCE_ERROR samples) and the lane calls it again after a backoff (1 s, 2 s, 4 s ... on the monotonic
//!   clock), first with `RuntimeEvent::Resume` (deltas restart) and a new `describe()`. After
//!   `max_provider_restarts` restarts without a quiet `panic_forget_us` since the last restart, it is not given up
//!   (BC-682): it is called again once per `panic_forget_us` while it keeps panicking, and a quiet run of
//!   `panic_forget_us` gives it its restarts back. The provider object is kept (never rebuilt), so a retry leaks
//!   nothing.
//! - The sink runs on the supervisor thread inside `catch_unwind` too: a sink that panics is counted as a sink
//!   error and the sampling goes on. After `max_sink_panics` panics in a row without a frame delivered, the sink is
//!   given up (frames are dropped and counted, [`RuntimeStats::sink_given_up`]), so that the host can exit or stay
//!   up degraded (R28-F05); it is offered one frame again once per `panic_forget_us` (BC-682), and a frame it
//!   takes ends the give-up.
//! - Watchdog: a `sample()` call longer than the hard limit (2 s on the fast lane; on slow lanes twice the period,
//!   from 2 s to 60 s), or an `on_event()`, `describe()` or restart call longer than the event limit (10 s at
//!   least: device re-enumeration can be slow), marks the provider `Unavailable{Hung}`; its thread is abandoned.
//!   When the hung call returns, the thread reports it and exits, and the provider is restarted on a lane of its
//!   own after the restart backoff (R28-F03), then once per `panic_forget_us` after `max_provider_restarts`
//!   restarts; meanwhile the fast lane is restarted without it after a backoff (1 s, 2 s, 4 s on the monotonic
//!   clock), then once per `panic_forget_us` after 3 restarts (BC-682). The host
//!   should exit when [`RuntimeHandle::too_many_abandoned`] (more than 4 abandoned threads) so that the service
//!   manager restarts it.
//! - Lifecycle events from [`RuntimeEvents`] (or [`RuntimeHandle::broadcast`]) wake the lanes and reach every
//!   live provider before its next tick; a detected wall-clock step is forwarded as `RuntimeEvent::TimeStep`
//!   and reported once to the sink as [`LifecycleRecord::TimeStep`], by the first lane that sees it: another
//!   lane's report whose wall-clock and QPC readings moved together since the step reported last (within 0.5 s,
//!   in the hour after it) is the same step, and a new step, of any size, moves them apart (item 464).
//! - Suspend: the supervisor closes the pending frames, hands them to the sink, records
//!   [`LifecycleRecord::Suspended`] and asks the sink to flush; [`RuntimeEvents::send_and_wait`] returns once
//!   that is done (the acknowledgement Windows waits for). The lanes take no tick until Resume.
//! - Resume: [`LifecycleRecord::Resumed`] (the gap), providers get `Resume` before their next tick (they restart
//!   their deltas with RESET), the lanes re-align to the next tick without counting the ticks missed in sleep,
//!   and calls in progress across the sleep restart their hang count. A Resume that never comes is assumed
//!   (and sent to the lanes) after the suspend timeout: 60 s of awake time after the Suspend, measured by the
//!   supervisor in steps of at most 1 s so that the sleep itself does not count even if the monotonic clock
//!   runs through it. A lost notification therefore cannot stop the sampling.
//! - Hold (#88 "stop recording", [`RuntimeEvent::Hold`]): the supervisor hands the pending frames to the sink,
//!   reports [`HoldRecord::Held`] through [`FrameSink::hold`] and asks the sink to flush, as for a Suspend; from
//!   then on no provider is called (no `sample()`, `on_event()`, `description_changed()` or `describe()`), no
//!   frame reaches the sink (frames closed meanwhile are dropped and counted in [`RuntimeStats::held_frames`]),
//!   and there is no timeout. Release ([`RuntimeEvent::Release`]): [`HoldRecord::Released`], and the providers
//!   get `Resume` before their next tick, as after a sleep (their deltas restart: no spike from a counter delta
//!   over the held time); a device or configuration change seen while held is delivered after that `Resume`.
//!   A Suspend and Resume while held keep the lanes stopped; a Release while suspended takes effect at the
//!   Resume (or the assumed one). The watchdog keeps running while held, so a call that hangs across the Hold
//!   is abandoned as usual, and its restarts wait for the Release (the state machine: the private `Gate`
//!   type). A runtime started with [`RuntimeOptions::held`] polls no provider before its first Release.
//! - Device or configuration change: after delivering `DeviceChange` or `ConfigChanged`, and for a provider whose
//!   `description_changed()` says so (checked before each tick), a lane calls `describe()` again; the supervisor keeps the ids of series whose description did not change, registers
//!   new ones through [`FrameSink::register_series`] before any frame holds them, and stops writing removed
//!   ones.
//! - Stop: the lanes finish their current call and exit, pending frames are flushed to the sink and the sink
//!   is handed back (the host then shuts its writer down). A lane still in a call after the stop timeout
//!   (2 s) is abandoned and counted, so that a stuck slow provider does not hold the stop for up to 60 s.
//! - Queue (BC-2944): the lanes' messages to the supervisor wait in a queue of at most `lane_queue` (4 096)
//!   messages. The supervisor takes none while it is in the sink (a store whose disk stalls holds it there), so
//!   a lane that finds the queue full waits for room, outside any provider call (no hang is judged): the
//!   sampling stops at that bound instead of growing the process without limit. When the sink takes frames
//!   again the queued reports become frames, the lanes go on with their next tick, and the ticks missed are
//!   counted in [`RuntimeStats::skipped_ticks`]. Between two visits to the sink the supervisor takes one
//!   message and at most a queue's worth after it, so what it holds outside the queue is bounded too, whatever
//!   the pace of the lanes: at most twice the queue and one report per lane are in flight while the sink takes
//!   nothing.
//! - Waits (item 255): no thread of the runtime wakes up on a fixed time-out. A lane sleeps until its next tick
//!   ([`crate::schedule::SystemTicker`]); the supervisor sleeps until a lane message, a wake-up (a lifecycle
//!   event queued, the stop requested) or the first deadline of its own work (a frame to close, a call to
//!   judge, a lane to restart), at most `idle_wait` (2 s). With a clock moved from outside (tests, a replay at
//!   full speed) the supervisor looks every `poll` (20 ms), since no deadline of such a clock can be slept until.

use crate::assembler::{
    Assembler, AssemblerStats, Budgets, GRACE_US, OFF_TICK_US, Outcome, ProviderStatus, Report,
};
use crate::provider::{FrameWriter, Lane, Provider, ProviderError, RuntimeEvent, TickCtx};
use crate::register::{Registration, SinkError};
use crate::schedule::{Schedule, Ticker};
use perfy_model::frame::{GroupFrame, GroupId};
use perfy_model::identity::{SeriesDesc, SeriesId};
use perfy_model::process::ProcessSection;
use perfy_model::status::ReasonCode;
use perfy_model::time::{Clock, QpcInstant, TickGrid, Timestamp, qpc_micros_between};
use std::any::Any;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, SyncSender};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

/// Receives the assembled frames (implemented by the host, for example with a `perfy_store` `WriterHandle`).
/// Every call comes from the supervisor thread, in order, so a host that forwards them to its writer thread
/// keeps a single write owner.
pub trait FrameSink: Send {
    fn frame(&mut self, frame: GroupFrame) -> Result<(), SinkError>;
    /// The process rows of the frame delivered next (same group and tick), handed over just before it. The
    /// default drops them.
    fn processes(&mut self, _section: ProcessSection) -> Result<(), SinkError> {
        Ok(())
    }
    /// One log line (status changes, budget overruns, hangs); rate-limited by the runtime.
    fn log(&mut self, _line: &str) {}
    /// Commits everything received so far and returns once it is durable (before a suspend). The default has
    /// nothing to commit.
    fn flush(&mut self) -> Result<(), SinkError> {
        Ok(())
    }
    /// A lifecycle record for the store's event table (gap labels); the default ignores it.
    fn lifecycle(&mut self, _record: &LifecycleRecord) {}
    /// A hold record (#88 "stop recording"): `Held` once the pending frames are in the sink (and just before
    /// the flush that follows), `Released` before the first frame after the hold. The default ignores it.
    fn hold(&mut self, _record: &HoldRecord) {}
    /// Registers a series described after start (a device or configuration change) in `group`, which is
    /// already registered, and returns its id (the same id for the same series key). Called before any frame
    /// holding the series. The default refuses: such series are then not recorded.
    fn register_series(
        &mut self,
        _desc: &SeriesDesc,
        _group: GroupId,
    ) -> Result<SeriesId, SinkError> {
        Err(SinkError(
            "this host does not register series after start".into(),
        ))
    }
}

/// Lifecycle facts the runtime reports to its sink.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LifecycleRecord {
    /// The machine is about to sleep (UTC when the Suspend was handled); no tick runs until it resumes.
    Suspended { at: Timestamp },
    /// The machine resumed (UTC when the Resume was handled); the ticks since `suspended_at` (if a Suspend was
    /// seen) are a gap. `assumed`: no Resume arrived within the suspend timeout.
    Resumed {
        at: Timestamp,
        suspended_at: Option<Timestamp>,
        assumed: bool,
    },
    /// The wall clock stepped by `delta_us` (detected as |ΔUTC − ΔQPC| > 1 s); `at` is the UTC time after it.
    TimeStep { at: Timestamp, delta_us: i64 },
}

/// The user's hold of the runtime (#88 "stop recording"), reported through [`FrameSink::hold`]. Kept apart from
/// [`LifecycleRecord`], whose variants the hosts match exhaustively.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HoldRecord {
    /// Recording stopped (UTC when the Hold was handled, or the start of a runtime started held): no frame
    /// follows until `Released`.
    Held { at: Timestamp },
    /// Recording started again (UTC when the Release was handled); the ticks since `held_at` are a gap. The
    /// first frame may come later than the next tick when the system is suspended at that time (it then comes
    /// after the Resume).
    Released { at: Timestamp, held_at: Timestamp },
}

/// What [`start_with`] is given besides the providers and limits.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct RuntimeOptions {
    /// Start held, as after a [`RuntimeEvent::Hold`] (a host whose settings say recording is stopped): no
    /// provider is polled before the first [`RuntimeEvent::Release`]. [`HoldRecord::Held`] is reported at start.
    pub held: bool,
}

/// Limits of the runtime.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RuntimeConfig {
    /// Values produced later than this after their tick are flagged LATE.
    pub grace_us: i64,
    /// Values read (call started) later than this after their tick are flagged LATE (design review A4).
    pub off_tick_us: i64,
    /// Soft budgets: calls over them are counted and logged.
    pub budgets: Budgets,
    /// A fast-lane call longer than this is a hang.
    pub fast_hard_limit_us: i64,
    /// A slow-lane call longer than this is a hang (the design sets a 30 s budget; this POC allows twice it).
    /// A slow lane with a short period gets at most twice its period, but never less than the fast limit
    /// ([`RuntimeConfig::hard_limit_us`]).
    pub slow_hard_limit_us: i64,
    pub max_fast_lane_restarts: u32,
    /// Delay before the first restart of the fast lane after a hang (monotonic clock); it doubles with each
    /// restart, up to `restart_backoff_max_us`.
    pub restart_backoff_us: i64,
    pub restart_backoff_max_us: i64,
    /// Above this many abandoned threads still in their call, [`RuntimeHandle::too_many_abandoned`] says to exit.
    pub max_abandoned_threads: u32,
    /// The hard limit of `on_event()`, `describe()` and restart calls (device re-enumeration), when longer than
    /// the lane's limit.
    pub event_hard_limit_us: i64,
    /// Restarts of a provider that panicked (each after [`RuntimeConfig::restart_backoff`]); once they are used up,
    /// the provider is Unavailable and tried once more every [`RuntimeConfig::panic_forget_us`] (BC-682). 0: every
    /// panic waits `panic_forget_us`.
    pub max_provider_restarts: u32,
    /// A panic more than this long after the previous one starts the restart count again.
    pub panic_forget_us: i64,
    /// Frame sink panics in a row (no frame delivered in between) after which the sink is given up.
    pub max_sink_panics: u32,
    /// How often the supervisor looks at its work while it stops, and while the ticker's clock does not run by
    /// itself ([`Ticker::real_time`]: tests, a replay at full speed). Otherwise it sleeps until a lane message, a
    /// lifecycle event or its next deadline (item 255).
    pub poll: Duration,
    /// The longest sleep of the supervisor. Everything it does by itself has a deadline it sleeps until and
    /// everything else wakes it; this bound keeps a wake-up missed by mistake from stopping it for longer, at
    /// one wake-up per `idle_wait` of a runtime with nothing to do.
    pub idle_wait: Duration,
    /// The most lane messages (reports, descriptions, notices) that wait for the supervisor (BC-2944). A lane
    /// that finds the queue full waits for room, outside any provider call: while the sink takes no frame (a
    /// store whose disk stalls) the sampling stops at this bound instead of letting the process grow, and the
    /// ticks missed meanwhile are counted as skipped once the sink takes frames again. At 12 reports per second
    /// this is more than 5 minutes of reports, some tens of MB at most.
    pub lane_queue: usize,
    /// A burst of `DeviceChange` events reaches the lanes as one event, this long after its last one (S-F08:
    /// Windows notifies once per device interface, and each `DeviceChange` makes the providers enumerate their
    /// devices again and read the ones that arrived). 0: every `DeviceChange` is queued at once.
    pub device_settle_us: i64,
    /// A burst that keeps going is handed over this long after its first `DeviceChange` at the latest.
    pub device_settle_max_us: i64,
    /// How long `stop()` waits for the lanes to finish their current call before abandoning them.
    pub stop_timeout: Duration,
    /// After a Suspend, a Resume is assumed when none arrived within this much awake time.
    pub suspend_timeout_us: i64,
}

impl RuntimeConfig {
    /// Delay before restart number `restarts` (0 for the first): base × 2^restarts, capped.
    pub fn restart_backoff(&self, restarts: u32) -> i64 {
        let factor = 1i64.checked_shl(restarts.min(62)).unwrap_or(i64::MAX);
        self.restart_backoff_us
            .saturating_mul(factor)
            .min(self.restart_backoff_max_us)
    }
}

impl Default for RuntimeConfig {
    fn default() -> RuntimeConfig {
        RuntimeConfig {
            grace_us: GRACE_US,
            off_tick_us: OFF_TICK_US,
            budgets: Budgets::default(),
            fast_hard_limit_us: 2_000_000,
            slow_hard_limit_us: 60_000_000,
            max_fast_lane_restarts: 3,
            restart_backoff_us: 1_000_000,
            restart_backoff_max_us: 30_000_000,
            max_abandoned_threads: 4,
            event_hard_limit_us: 10_000_000,
            max_provider_restarts: 5,
            panic_forget_us: 600_000_000,
            max_sink_panics: 10,
            poll: Duration::from_millis(20),
            idle_wait: Duration::from_secs(2),
            lane_queue: 4096,
            device_settle_us: 2_000_000,
            device_settle_max_us: 10_000_000,
            stop_timeout: Duration::from_secs(2),
            suspend_timeout_us: 60_000_000,
        }
    }
}

impl RuntimeConfig {
    /// Hard limit of a lane: the fast limit on the fast lane; on a slow lane twice its period, within the fast
    /// and slow limits (a 1 s provider on its own lane is a hang after 2 s, a 30 s one after 60 s).
    pub fn hard_limit_us(&self, lane: Lane, period_us: i64) -> i64 {
        match lane {
            Lane::Fast => self.fast_hard_limit_us,
            Lane::Slow => self
                .slow_hard_limit_us
                .min(period_us.saturating_mul(2).max(self.fast_hard_limit_us)),
        }
    }
}

/// Counters of a running runtime.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct RuntimeStats {
    pub assembler: AssemblerStats,
    /// Lane ticks skipped because the lane woke up late.
    pub skipped_ticks: u64,
    /// Frames the sink refused.
    pub sink_errors: u64,
    /// Sink calls that panicked (contained; the frame of such a call is lost and counted in `sink_errors`).
    pub sink_panics: u64,
    /// The sink panicked `max_sink_panics` times in a row and has taken no frame since (R28-F05): it is offered
    /// one frame per `panic_forget_us` (BC-682).
    pub sink_given_up: bool,
    pub abandoned_threads: u32,
    pub fast_lane_restarts: u32,
    /// Abandoned threads whose hung call returned (they exited; R28-F03).
    pub recovered_threads: u32,
    /// Lanes still in a call when the stop timeout ran out (also counted in `abandoned_threads`).
    pub abandoned_at_stop: u32,
    pub suspends: u32,
    pub resumes: u32,
    /// New provider descriptions applied after a device or configuration change.
    pub redescribed: u32,
    /// Resumes assumed after the suspend timeout (included in `resumes`).
    pub assumed_resumes: u32,
    /// Wall-clock steps reported to the sink.
    pub time_steps: u32,
    /// Lane entries the supervisor keeps: the lanes started, a revived provider's lane taking the entry of a
    /// finished one (SOAK-REVIEW-FIX L2).
    pub lanes: u32,
    /// Holds handled (including a start held) and Releases handled (#88).
    pub holds: u32,
    pub releases: u32,
    /// Held now: a Hold (or a start held) not yet followed by a Release. The host reports its sources as
    /// stopped meanwhile (the provider statuses keep their last value).
    pub held: bool,
    /// Frames closed while held (reports of a tick that was in progress at the Hold) and dropped.
    pub held_frames: u64,
    /// Times the supervisor thread woke up: for a lane message, a lifecycle event, the stop, or a deadline of
    /// its own (item 255: with nothing to do it sleeps, where it woke every 20 ms before).
    pub supervisor_wakeups: u64,
}

impl RuntimeStats {
    /// Abandoned threads still in their call.
    pub fn stuck_threads(&self) -> u32 {
        self.abandoned_threads
            .saturating_sub(self.recovered_threads)
    }
}

/// What [`RuntimeHandle::stop`] returns.
pub struct Stopped<S> {
    pub sink: S,
    pub stats: RuntimeStats,
    pub statuses: Vec<ProviderStatus>,
}

type Slot = Arc<Mutex<Box<dyn Provider>>>;

enum Msg {
    Report(Report),
    /// A lane detected a wall-clock step, at its wake with these wall-clock and QPC readings.
    TimeStep {
        at: Timestamp,
        qpc: QpcInstant,
        delta_us: i64,
    },
    Skipped(u64),
    /// What `describe()` returned after a device or configuration change; sent before the lane's next report
    /// of this provider, so the supervisor maps the new local indexes first.
    Described {
        provider: usize,
        descs: Vec<SeriesDesc>,
    },
    /// The hung call of an abandoned lane returned; the lane thread exits.
    Returned {
        provider: usize,
    },
    /// Nothing to handle: a lifecycle event was queued or the stop was requested, and the supervisor, which
    /// sleeps until a lane message or its own next deadline, reads them now.
    Wake,
}

fn lock<T: ?Sized>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|p| p.into_inner())
}

/// Every lifecycle event since start, read by each lane and the supervisor at their own cursor.
struct EventLog {
    events: Mutex<Vec<RuntimeEvent>>,
    /// Events handled by the supervisor, and whether it has exited.
    handled: Mutex<(usize, bool)>,
    cv: Condvar,
    /// The last hold command queued is a Hold (set under the `events` lock): a lane in the middle of a tick
    /// calls no further provider before it reads the Hold from the log.
    hold_queued: AtomicBool,
    /// The supervisor's queue, for [`EventLog::wake_supervisor`].
    waker: SyncSender<Msg>,
    /// The device changes sent and not yet handed to the lanes ([`DeviceBurst`]).
    device: Mutex<Option<DeviceBurst>>,
    /// Dates the device changes.
    clock: Arc<dyn Clock>,
    /// `RuntimeConfig::device_settle_us` and `device_settle_max_us`.
    device_settle_us: (i64, i64),
}

/// A burst of device changes: the monotonic times of its first and of its last notification. Windows sends one
/// notification per device interface, several for one device and many for a dock or a driver update; the
/// providers answer each `DeviceChange` with a new enumeration of their devices and a first read of the ones
/// that arrived. The burst is handed to the lanes as one `DeviceChange`, `device_settle_us` after its last
/// notification and at most `device_settle_max_us` after its first (S-F08 of the audit of 2026-11-15: a newly
/// arrived disk was read at once, and once per notification).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct DeviceBurst {
    first: QpcInstant,
    last: QpcInstant,
}

impl DeviceBurst {
    /// Microseconds from `now` until the burst is handed over (zero or less: now).
    fn left_us(self, now: QpcInstant, frequency: u64, (settle_us, max_us): (i64, i64)) -> i64 {
        let quiet = settle_us.saturating_sub(qpc_micros_between(self.last, now, frequency));
        let whole = max_us.saturating_sub(qpc_micros_between(self.first, now, frequency));
        quiet.min(whole)
    }
}

impl EventLog {
    fn new(waker: SyncSender<Msg>, clock: Arc<dyn Clock>, config: &RuntimeConfig) -> EventLog {
        EventLog {
            events: Mutex::default(),
            handled: Mutex::default(),
            cv: Condvar::new(),
            hold_queued: AtomicBool::new(false),
            waker,
            device: Mutex::new(None),
            clock,
            device_settle_us: (config.device_settle_us, config.device_settle_max_us),
        }
    }

    /// Notes a device change for the burst in progress; false when device changes are not coalesced (a settle
    /// time of zero), and the caller queues the event as any other.
    fn note_device_change(&self) -> bool {
        if self.device_settle_us.0 <= 0 {
            return false;
        }
        let now = self.clock.now_qpc();
        let mut burst = lock(&self.device);
        *burst = Some(DeviceBurst {
            first: burst.map_or(now, |b| b.first),
            last: now,
        });
        true
    }

    /// Microseconds from `now` until the burst in progress is handed over, if there is one.
    fn device_change_left_us(&self, now: QpcInstant) -> Option<i64> {
        let burst = (*lock(&self.device))?;
        Some(burst.left_us(now, self.clock.qpc_frequency(), self.device_settle_us))
    }

    /// Ends the burst in progress when its time has come; true then: the caller queues one `DeviceChange`.
    fn take_device_change(&self, now: QpcInstant) -> bool {
        let mut burst = lock(&self.device);
        let due = burst.is_some_and(|b| {
            b.left_us(now, self.clock.qpc_frequency(), self.device_settle_us) <= 0
        });
        if due {
            *burst = None;
        }
        due
    }

    /// Ends the supervisor's sleep (item 255: it waits for a lane message or its next deadline, and no longer
    /// reads the log and the stop flag every 20 ms). Called after an event is queued and after the stop flag is
    /// raised; a supervisor that is not asleep finds the message in its queue and looks once more.
    fn wake_supervisor(&self) {
        // Never waits (the caller may be a power or service-control callback). A full queue needs no wake-up:
        // the supervisor is not asleep with messages to take, and it reads the log and the stop flag after
        // them. The receiver is gone only once the supervisor has ended.
        let _ = self.waker.try_send(Msg::Wake);
    }

    fn since(&self, cursor: &mut usize) -> Vec<RuntimeEvent> {
        let all = lock(&self.events);
        let new = all.get(*cursor..).unwrap_or_default().to_vec();
        *cursor = all.len();
        new
    }

    fn mark_handled(&self, upto: usize, closed: bool) {
        let mut h = lock(&self.handled);
        h.0 = h.0.max(upto);
        h.1 |= closed;
        self.cv.notify_all();
    }
}

/// Sends lifecycle events to a running runtime; cloneable and usable from any thread (power and device
/// notification callbacks, the SCM handler, stdin test commands).
#[derive(Clone)]
pub struct RuntimeEvents {
    log: Arc<EventLog>,
    ticker: Arc<dyn Ticker>,
}

impl RuntimeEvents {
    /// Queues `event` and wakes the lanes; it reaches every live provider before its lane's next tick. A
    /// `DeviceChange` is queued once per burst of them, after the settle time ([`DeviceBurst`]).
    pub fn send(&self, event: RuntimeEvent) {
        self.push(event);
    }

    /// Queues `event` and waits until the supervisor has handled it (for `Suspend` and `Hold`: the pending
    /// frames are in the sink and the sink has flushed). Returns false on timeout or when the runtime has
    /// stopped. For a `DeviceChange` that is coalesced it waits for the events queued before it only.
    pub fn send_and_wait(&self, event: RuntimeEvent, timeout: Duration) -> bool {
        let n = self.push(event);
        let guard = lock(&self.log.handled);
        let (guard, _) = self
            .log
            .cv
            .wait_timeout_while(guard, timeout, |h| h.0 < n && !h.1)
            .unwrap_or_else(|p| p.into_inner());
        guard.0 >= n
    }

    fn push(&self, event: RuntimeEvent) -> usize {
        if event == RuntimeEvent::DeviceChange && self.log.note_device_change() {
            // The supervisor queues it when the burst has settled; it sleeps until then.
            self.log.wake_supervisor();
            return lock(&self.log.events).len();
        }
        let n = {
            let mut all = lock(&self.log.events);
            all.push(event);
            match event {
                RuntimeEvent::Hold => self.log.hold_queued.store(true, Ordering::SeqCst),
                RuntimeEvent::Release => self.log.hold_queued.store(false, Ordering::SeqCst),
                _ => {}
            }
            all.len()
        };
        self.ticker.wake();
        self.log.wake_supervisor();
        n
    }
}

fn panic_message(payload: &(dyn Any + Send)) -> String {
    payload
        .downcast_ref::<&str>()
        .map(|s| (*s).to_owned())
        .or_else(|| payload.downcast_ref::<String>().cloned())
        .unwrap_or_else(|| String::from("non-text panic"))
}

#[derive(Debug, Default)]
struct Beat {
    /// The provider being called, when the call started and which call it is.
    calling: Option<(usize, QpcInstant, &'static str)>,
    last_tick: Option<Timestamp>,
}

#[derive(Debug, Default)]
struct LaneCtl {
    beat: Mutex<Beat>,
    abandoned: AtomicBool,
}

/// Whether a lane may tick: the system's sleep and the user's hold (#88), two independent switches.
///
/// | State | Ticks | Event: next state (what the providers get) |
/// |---|---|---|
/// | running | yes | Suspend: suspended (`Suspend`); Hold: held (nothing) |
/// | suspended | no | Resume: running (`Resume`); Hold: held and suspended (nothing) |
/// | held | no | Release: running (`Resume`, then a deferred device or configuration change); Suspend: held and suspended (nothing) |
/// | held and suspended | no | Resume: held (nothing); Release: suspended (nothing: the `Resume` comes with the system's) |
///
/// A Resume while not held always realigns the lane and reaches the providers (also the supervisor's assumed
/// one); a Hold while held and a Release while not held change nothing. While held, no provider is called:
/// `DeviceChange` and `ConfigChanged` wait for the Release (once each), `TimeStep` is dropped (the Release
/// restarts the step detection), Suspend and Resume are not delivered. The supervisor keeps the same state
/// (from the same log) and gives it, with its position in the log, to every lane it starts.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
struct Gate {
    suspended: bool,
    held: bool,
}

impl Gate {
    fn running(self) -> bool {
        !self.suspended && !self.held
    }
}

/// How a new lane starts: where it reads the event log from, the state the events before it left, and the
/// last tick of the run it replaces (a lane restarted by the watchdog continues after it).
#[derive(Debug, Clone, Copy)]
struct LaneEntry {
    cursor: usize,
    gate: Gate,
    resume: Option<Timestamp>,
}

#[derive(Clone)]
struct LaneEnv {
    clock: Arc<dyn Clock>,
    ticker: Arc<dyn Ticker>,
    stop: Arc<AtomicBool>,
    events: Arc<EventLog>,
    /// The supervisor's queue, of at most `config.lane_queue` messages: a send waits while it is full.
    tx: SyncSender<Msg>,
    config: RuntimeConfig,
}

struct Member {
    index: usize,
    slot: Slot,
    grid: TickGrid,
    active: bool,
    restarts: Restarts,
}

/// The panic restarts of one provider (AGENTS.md §15).
#[derive(Debug, Default)]
struct Restarts {
    /// Panics counted towards `max_provider_restarts`.
    panics: u32,
    last_panic: Option<QpcInstant>,
    /// The wait after `last_panic` before the provider was called again (BC-682: only a quiet run of
    /// `panic_forget_us` after that restart resets `panics`, not the slow retry's own wait).
    last_wait_us: i64,
    /// Waiting for a restart: the backoff after `last_panic`, and the reason and detail reported on each tick
    /// meanwhile.
    waiting: Option<(i64, ReasonCode, String)>,
}

impl Member {
    /// Records a panic in `call` at `now`: the provider is called again after the backoff, or once the restarts
    /// are used up after `panic_forget_us` (BC-682: never given up for good); returns what its ticks report
    /// meanwhile.
    fn panicked(
        &mut self,
        call: &str,
        payload: &(dyn Any + Send),
        now: QpcInstant,
        frequency: u64,
        config: &RuntimeConfig,
    ) -> Outcome {
        let r = &mut self.restarts;
        let quiet_us = config.panic_forget_us.saturating_add(r.last_wait_us);
        if r.last_panic
            .is_some_and(|t| qpc_micros_between(t, now, frequency) > quiet_us)
        {
            r.panics = 0;
        }
        r.last_panic = Some(now);
        let message = format!("panicked in {call}: {}", panic_message(payload));
        let (delay_us, detail) = if r.panics >= config.max_provider_restarts {
            let delay_us = config.panic_forget_us;
            let used = match r.panics {
                0 => String::new(),
                n => format!("{n} restarts used up, "),
            };
            (
                delay_us,
                format!("{message}; {used}tried again in {} s", delay_us / 1_000_000),
            )
        } else {
            let delay_us = config.restart_backoff(r.panics);
            r.panics = r.panics.saturating_add(1);
            (
                delay_us,
                format!(
                    "{message}; restart {} of {} in {} ms",
                    r.panics,
                    config.max_provider_restarts,
                    delay_us / 1_000
                ),
            )
        };
        r.last_wait_us = delay_us;
        r.waiting = Some((delay_us, ReasonCode::Panicked, detail.clone()));
        Outcome::Absent {
            reason: ReasonCode::Panicked,
            detail,
        }
    }

    /// While the restart backoff runs at `now`: the outcome its ticks report.
    fn waiting(&self, now: QpcInstant, frequency: u64) -> Option<Outcome> {
        let (delay_us, reason, detail) = self.restarts.waiting.as_ref()?;
        let since = self.restarts.last_panic?;
        (qpc_micros_between(since, now, frequency) < *delay_us).then(|| Outcome::Absent {
            reason: *reason,
            detail: detail.clone(),
        })
    }

    /// Whether the provider may be called (live and not waiting for its restart).
    fn callable(&self) -> bool {
        self.active && self.restarts.waiting.is_none()
    }
}

/// Calls `f` on the provider of `m` inside `catch_unwind`, with the call visible to the watchdog.
fn guarded_call<R>(
    ctl: &LaneCtl,
    clock: &dyn Clock,
    m: &Member,
    call: &'static str,
    f: impl FnOnce(&mut dyn Provider) -> R,
) -> Result<R, Box<dyn Any + Send>> {
    lock(&ctl.beat).calling = Some((m.index, clock.now_qpc(), call));
    let result = {
        let mut provider = lock(&m.slot);
        catch_unwind(AssertUnwindSafe(|| f(&mut **provider)))
    };
    lock(&ctl.beat).calling = None;
    result
}

/// Applies the new events of the log to the lane's `gate` ([`Gate`]) and returns those its providers get, in
/// order: a `Resume` that brings the lane back to running realigns `schedule` at `utc`. While held, the device
/// and configuration changes wait in `deferred` (once each) and nothing is returned.
fn gate_events(
    log: Vec<RuntimeEvent>,
    gate: &mut Gate,
    deferred: &mut Vec<RuntimeEvent>,
    schedule: &mut Schedule,
    utc: Timestamp,
) -> Vec<RuntimeEvent> {
    let mut events = Vec::new();
    let defer = |deferred: &mut Vec<RuntimeEvent>, event: RuntimeEvent| {
        if matches!(
            event,
            RuntimeEvent::DeviceChange | RuntimeEvent::ConfigChanged
        ) && !deferred.contains(&event)
        {
            deferred.push(event);
        }
    };
    for event in log {
        match event {
            RuntimeEvent::Hold => gate.held = true,
            RuntimeEvent::Release if gate.held => {
                gate.held = false;
                if !gate.suspended {
                    schedule.realign(utc);
                    events.push(RuntimeEvent::Resume);
                    events.append(deferred);
                }
            }
            RuntimeEvent::Release => {}
            RuntimeEvent::Suspend => {
                gate.suspended = true;
                if !gate.held {
                    events.push(event);
                }
            }
            RuntimeEvent::Resume => {
                gate.suspended = false;
                if !gate.held {
                    schedule.realign(utc);
                    events.push(event);
                    events.append(deferred);
                }
            }
            _ if gate.held => defer(deferred, event),
            _ => events.push(event),
        }
    }
    if gate.held {
        // A batch that ends held (`[ConfigChanged, Hold]`, `[Release, Hold]`) calls no provider either.
        for event in events.drain(..) {
            defer(deferred, event);
        }
    }
    events
}

fn run_lane(
    grid: TickGrid,
    mut members: Vec<Member>,
    env: LaneEnv,
    ctl: Arc<LaneCtl>,
    entry: LaneEntry,
) {
    let frequency = env.clock.qpc_frequency();
    let mut schedule = Schedule::new(grid, frequency).resume_after(entry.resume);
    let mut out = FrameWriter::new();
    let mut cursor = entry.cursor;
    // After a Suspend, no tick runs until a Resume (sent by the host, or by the supervisor after its timeout);
    // after a Hold, none until a Release ([`Gate`]).
    let mut gate = entry.gate;
    // Device and configuration changes seen while held, delivered after the Release.
    let mut deferred: Vec<RuntimeEvent> = Vec::new();
    let halted = || env.stop.load(Ordering::SeqCst) || ctl.abandoned.load(Ordering::SeqCst);
    let send = |provider: usize,
                tick: Timestamp,
                (start_us, late_us): (i64, i64),
                duration_us,
                outcome,
                processes| {
        env.tx
            .send(Msg::Report(Report {
                provider,
                tick,
                start_us,
                late_us,
                duration_us,
                outcome,
                processes,
            }))
            .is_ok()
    };
    loop {
        if halted() || members.iter().all(|m| !m.active) {
            return;
        }
        let Some(target) = schedule.target(env.clock.now_utc()) else {
            return;
        };
        if !env.ticker.wait_until(target, &env.stop) || halted() {
            return;
        }
        let (utc, qpc) = (env.clock.now_utc(), env.clock.now_qpc());
        let mut events = gate_events(
            env.events.since(&mut cursor),
            &mut gate,
            &mut deferred,
            &mut schedule,
            utc,
        );
        let wake = if gate.running() {
            Some(schedule.on_wake(utc, qpc))
        } else {
            schedule.skip_until(utc);
            None
        };
        if gate.held {
            // No provider call at all while held (not even `description_changed()`).
            continue;
        }
        if let Some(delta_us) = wake.and_then(|w| w.step_us) {
            events.push(RuntimeEvent::TimeStep { delta_us });
            let step = Msg::TimeStep {
                at: utc,
                qpc,
                delta_us,
            };
            if env.tx.send(step).is_err() {
                return;
            }
        }
        // A panic outside sample() is reported on the provider's next tick, while it waits for its restart (an
        // off-grid report would open a frame off the grid).
        let config = env.config;
        for event in &events {
            for m in members.iter_mut().filter(|m| m.callable()) {
                let result = guarded_call(&ctl, &*env.clock, m, "on_event", |p| p.on_event(event));
                if ctl.abandoned.load(Ordering::SeqCst) {
                    // The watchdog gave this call up: report that it returned, then exit.
                    let _ = env.tx.send(Msg::Returned { provider: m.index });
                    return;
                }
                if let Err(payload) = result {
                    let now = env.clock.now_qpc();
                    m.panicked("on_event", &*payload, now, frequency, &config);
                }
            }
        }
        let redescribe = events
            .iter()
            .any(|e| matches!(e, RuntimeEvent::DeviceChange | RuntimeEvent::ConfigChanged));
        for m in members.iter_mut().filter(|m| m.callable()) {
            let result = guarded_call(&ctl, &*env.clock, m, "describe", |p| {
                (redescribe || p.description_changed()).then(|| p.describe())
            });
            if ctl.abandoned.load(Ordering::SeqCst) {
                // The watchdog gave this call up: report that it returned, then exit.
                let _ = env.tx.send(Msg::Returned { provider: m.index });
                return;
            }
            let msg = match result {
                Ok(None) => continue,
                Ok(Some(descs)) => Msg::Described {
                    provider: m.index,
                    descs,
                },
                Err(payload) => {
                    let now = env.clock.now_qpc();
                    m.panicked("describe", &*payload, now, frequency, &config);
                    continue;
                }
            };
            if env.tx.send(msg).is_err() {
                return;
            }
        }
        let Some(wake) = wake else {
            continue;
        };
        let Some(tick) = wake.tick else {
            continue;
        };
        if wake.skipped > 0 && env.tx.send(Msg::Skipped(wake.skipped)).is_err() {
            return;
        }
        lock(&ctl.beat).last_tick = Some(tick);
        let ctx = TickCtx {
            tick,
            qpc,
            qpc_frequency: frequency,
        };
        for m in members
            .iter_mut()
            .filter(|m| m.active && m.grid.is_on_grid(tick))
        {
            if halted() {
                return;
            }
            if env.events.hold_queued.load(Ordering::SeqCst) {
                // A Hold is queued: the rest of this tick is not sampled (the lane reads it on its next wake).
                break;
            }
            let woke_us = utc.micros_since(tick);
            if m.restarts.waiting.is_some() {
                let now = env.clock.now_qpc();
                if let Some(outcome) = m.waiting(now, frequency) {
                    if !send(m.index, tick, (woke_us, woke_us), 0, outcome, None) {
                        return;
                    }
                    continue;
                }
                // The backoff is over: the provider restarts its deltas and describes itself again.
                m.restarts.waiting = None;
                let restarted = guarded_call(&ctl, &*env.clock, m, "restart", |p| {
                    p.on_event(&RuntimeEvent::Resume);
                    p.describe()
                });
                if ctl.abandoned.load(Ordering::SeqCst) {
                    // The watchdog gave this call up: report that it returned, then exit.
                    let _ = env.tx.send(Msg::Returned { provider: m.index });
                    return;
                }
                let msg = match restarted {
                    Ok(descs) => Msg::Described {
                        provider: m.index,
                        descs,
                    },
                    Err(payload) => {
                        let now = env.clock.now_qpc();
                        let outcome = m.panicked("restart", &*payload, now, frequency, &config);
                        if !send(m.index, tick, (woke_us, woke_us), 0, outcome, None) {
                            return;
                        }
                        continue;
                    }
                };
                if env.tx.send(msg).is_err() {
                    return;
                }
            }
            out.clear();
            let start = env.clock.now_qpc();
            let result = guarded_call(&ctl, &*env.clock, m, "sample", |p| p.sample(&ctx, &mut out));
            let end = env.clock.now_qpc();
            if ctl.abandoned.load(Ordering::SeqCst) {
                // The watchdog gave this call up: report that it returned, then exit.
                let _ = env.tx.send(Msg::Returned { provider: m.index });
                return;
            }
            let outcome = match result {
                Ok(Ok(())) => match out.take_degraded() {
                    Some((reason, detail)) => Outcome::Degraded {
                        entries: out.entries().to_vec(),
                        reason,
                        detail,
                    },
                    None => Outcome::Values(out.entries().to_vec()),
                },
                Ok(Err(ProviderError::Transient(detail))) => Outcome::Transient(detail),
                Ok(Err(ProviderError::Absent { reason, detail })) => {
                    Outcome::Absent { reason, detail }
                }
                Ok(Err(ProviderError::Unavailable { reason, detail })) => {
                    m.active = false;
                    Outcome::Unavailable { reason, detail }
                }
                Err(payload) => m.panicked("sample", &*payload, end, frequency, &config),
            };
            let start_us = woke_us.saturating_add(qpc_micros_between(qpc, start, frequency));
            let late_us = woke_us.saturating_add(qpc_micros_between(qpc, end, frequency));
            let duration_us = qpc_micros_between(start, end, frequency);
            let processes = out
                .take_processes()
                .filter(|_| matches!(outcome, Outcome::Values(_)));
            if !send(
                m.index,
                tick,
                (start_us, late_us),
                duration_us,
                outcome,
                processes,
            ) {
                return;
            }
        }
    }
}

struct LaneRun {
    kind: Lane,
    grid: TickGrid,
    members: Vec<usize>,
    ctl: Arc<LaneCtl>,
    handle: Option<JoinHandle<()>>,
}

/// Everything needed to start (or restart) a lane.
struct LaneFactory {
    slots: Vec<Option<Slot>>,
    grids: Vec<TickGrid>,
    env: LaneEnv,
}

impl LaneFactory {
    fn spawn(
        &self,
        kind: Lane,
        grid: TickGrid,
        members: &[usize],
        entry: LaneEntry,
        name: String,
    ) -> std::io::Result<LaneRun> {
        spawn_lane(kind, grid, members, self, entry, name, None)
    }
}

fn spawn_lane(
    kind: Lane,
    grid: TickGrid,
    members: &[usize],
    factory: &LaneFactory,
    entry: LaneEntry,
    name: String,
    wait: Option<(i64, String)>,
) -> std::io::Result<LaneRun> {
    let (slots, grids, env) = (&factory.slots, &factory.grids, &factory.env);
    // A provider restarted after a hang first waits (its ticks report Unavailable{Hung} with `wait`'s detail).
    let restarts = || match &wait {
        None => Restarts::default(),
        Some((delay_us, detail)) => Restarts {
            panics: 0,
            last_panic: Some(env.clock.now_qpc()),
            last_wait_us: *delay_us,
            waiting: Some((*delay_us, ReasonCode::Hung, detail.clone())),
        },
    };
    let ctl = Arc::new(LaneCtl::default());
    let lane_members: Vec<Member> = members
        .iter()
        .filter_map(|&index| {
            Some(Member {
                index,
                slot: Arc::clone(slots.get(index)?.as_ref()?),
                grid: *grids.get(index)?,
                active: true,
                restarts: restarts(),
            })
        })
        .collect();
    let handle = {
        let (env, ctl) = (env.clone(), Arc::clone(&ctl));
        // The events from `entry.cursor` on are delivered by this lane.
        std::thread::Builder::new()
            .name(name)
            .spawn(move || run_lane(grid, lane_members, env, ctl, entry))?
    };
    Ok(LaneRun {
        kind,
        grid,
        members: members.to_vec(),
        ctl,
        handle: Some(handle),
    })
}

/// Joins the lanes whose thread has ended; whether no lane thread is left.
fn join_finished_lanes(lanes: &mut [LaneRun]) -> bool {
    for lane in lanes.iter_mut() {
        if lane.handle.as_ref().is_some_and(JoinHandle::is_finished)
            && let Some(handle) = lane.handle.take()
        {
            let _ = handle.join();
        }
    }
    lanes.iter().all(|l| l.handle.is_none())
}

/// The stop path of a start that failed (BC-2917): raises the stop flag, wakes the lanes and joins them, so that
/// no lane thread is left sampling. A lane still in a provider call after `timeout` is abandoned, as at
/// [`RuntimeHandle::stop`] (it ends when the call returns). Returns one line per abandoned lane, naming the
/// provider it was stuck in (`sources`: the providers' statuses, in registration order), for the host's log.
fn stop_started_lanes(
    lanes: &mut [LaneRun],
    stop: &AtomicBool,
    ticker: &dyn Ticker,
    timeout: Duration,
    sources: &[ProviderStatus],
) -> Vec<String> {
    stop.store(true, Ordering::SeqCst);
    let since = Instant::now();
    loop {
        ticker.wake();
        if join_finished_lanes(lanes) {
            return Vec::new();
        }
        if since.elapsed() >= timeout {
            break;
        }
        std::thread::sleep(Duration::from_millis(1));
    }
    let mut abandoned = Vec::new();
    for lane in lanes.iter_mut() {
        if lane.handle.take().is_none() {
            continue;
        }
        lane.ctl.abandoned.store(true, Ordering::SeqCst);
        let calling = lock(&lane.ctl.beat).calling.map(|(p, _, _)| p);
        let source = calling
            .and_then(|p| sources.get(p).map(|s| s.source.clone()))
            .unwrap_or_else(|| String::from("?"));
        abandoned.push(format!(
            "start failed: a lane abandoned after {} ms in a call to {source}",
            timeout.as_millis()
        ));
    }
    abandoned
}

/// A step of [`start_with`] that can fail: the thread spawns. Tests make one fail through
/// [`start_inner`]'s `fail` (a spawn failure cannot be provoked for real).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum StartStep {
    /// The `n`th lane (from 0), in start order: the fast lane, then one per slow provider.
    Lane(usize),
    /// The supervisor thread, after every lane.
    Supervisor,
}

/// A fast lane waiting for its restart backoff.
struct PendingRestart {
    /// Index in `Supervisor::lanes` (the abandoned run it replaces).
    lane: usize,
    due: QpcInstant,
    /// The last tick of the abandoned run: the new run continues after it.
    resume: Option<Timestamp>,
}

struct Shared {
    statuses: Mutex<Vec<ProviderStatus>>,
    stats: Mutex<RuntimeStats>,
}

struct Supervisor<S> {
    asm: Assembler,
    rx: Receiver<Msg>,
    factory: LaneFactory,
    lanes: Vec<LaneRun>,
    restarts: Vec<PendingRestart>,
    sink: S,
    shared: Arc<Shared>,
    config: RuntimeConfig,
    stats: RuntimeStats,
    sink_error_logged: bool,
    /// Sink panics since the last frame it took.
    sink_panic_run: u32,
    /// While the sink is given up: when it was last offered a frame (BC-682: once per `panic_forget_us`).
    sink_offered_at: Option<QpcInstant>,
    frames: Vec<GroupFrame>,
    /// When the supervisor first saw the stop request.
    stopping_since: Option<Instant>,
    /// Position in the event log.
    cursor: usize,
    /// The Suspend not yet followed by a Resume.
    suspended: Option<Suspension>,
    /// The next Resume handled is the one the supervisor sent after the suspend timeout.
    assumed_resume: bool,
    /// Since when the runtime is held (#88): a Hold, or the start of a runtime started held, not yet followed by
    /// a Release.
    held: Option<Timestamp>,
    /// The current description of every provider.
    descs: Vec<Vec<SeriesDesc>>,
    /// The wall-clock and QPC readings of the lane wake that reported the last wall-clock step to the sink.
    last_step: Option<(Timestamp, QpcInstant)>,
    /// Restarts after a hang, per provider (R28-F03).
    hangs: Vec<u32>,
}

/// Longest time between two lanes' reports of one wall-clock step (item 464): each lane reports it at its first
/// wake after the step, and the slowest lane wakes every 10 minutes (an ATA drive's SMART read).
const SAME_STEP_WITHIN_US: i64 = 3_600_000_000;

/// Largest difference between the wall-clock and QPC times elapsed since the last reported step for a report of the
/// same step (item 464): half the lanes' 1 s detection threshold, far above the drift of the two clocks within
/// [`SAME_STEP_WITHIN_US`] (tens of milliseconds) and below the smallest step a lane reports.
const SAME_STEP_SKEW_US: i64 = 500_000;

/// Longest monotonic step counted as awake time while suspended (the supervisor looks every
/// [`AWAKE_CHECK_US`] meanwhile).
const AWAKE_STEP_CAP_US: i64 = 1_000_000;

/// How often the supervisor counts awake time while it waits for a Resume: well below [`AWAKE_STEP_CAP_US`],
/// so that awake time is counted in full.
const AWAKE_CHECK_US: i64 = 250_000;

/// The shortest sleep of the supervisor: a deadline that stayed due by mistake cannot spin the thread.
const MIN_WAIT_US: i64 = 1_000;

/// Microseconds from `now` until the watchdog has to look at a lane again. With a call in progress (`calling`:
/// its start and its limit): just after the call reaches its limit. Without one: one `lane_limit_us` from now,
/// because a call that starts after this look is no hang before then; the look made then finds its start, and
/// the sleep after it ends when the call's own limit does.
fn watch_left_us(
    calling: Option<(QpcInstant, i64)>,
    lane_limit_us: i64,
    now: QpcInstant,
    frequency: u64,
) -> i64 {
    match calling {
        None => lane_limit_us,
        Some((since, limit_us)) => limit_us
            .saturating_sub(qpc_micros_between(since, now, frequency))
            .saturating_add(1),
    }
}

/// The hang limit of `call` on `lane` (the module documentation, "Watchdog").
fn call_limit_us(config: &RuntimeConfig, lane: &LaneRun, call: &str) -> i64 {
    let lane_limit_us = config.hard_limit_us(lane.kind, lane.grid.period_micros());
    if call == "sample" {
        lane_limit_us
    } else {
        lane_limit_us.max(config.event_hard_limit_us)
    }
}

struct Suspension {
    at: Timestamp,
    /// Awake time since the Suspend, counted in steps of at most [`AWAKE_STEP_CAP_US`].
    awake_us: i64,
    last_qpc: QpcInstant,
}

impl<S: FrameSink> Supervisor<S> {
    fn run(mut self) -> S {
        if let Some(at) = self.held {
            // Started held: the sink learns it before anything else.
            self.hold_record(&HoldRecord::Held { at });
            self.publish();
        }
        loop {
            match self.rx.recv_timeout(self.next_wait()) {
                Ok(msg) => self.handle(msg),
                Err(mpsc::RecvTimeoutError::Timeout) => {}
                // Cannot happen (the supervisor holds a sender itself); without this wait it would spin.
                Err(mpsc::RecvTimeoutError::Disconnected) => std::thread::sleep(self.config.poll),
            }
            self.stats.supervisor_wakeups = self.stats.supervisor_wakeups.saturating_add(1);
            self.drain();
            // QPC first: if the clock moves between the reads, frames close before a hang is judged.
            let clock = Arc::clone(&self.factory.env.clock);
            let (now_qpc, now_utc) = (clock.now_qpc(), clock.now_utc());
            self.lifecycle(now_qpc);
            let due = self.asm.on_time(now_utc);
            self.frames.extend(due);
            if self.suspended.is_none() {
                self.watchdog(now_qpc, now_utc);
            }
            self.deliver();
            if self.factory.env.stop.load(Ordering::SeqCst) && self.stopped_lanes() {
                // The lanes have ended: what waits now is all there is.
                self.drain();
                let rest = self.asm.flush();
                self.frames.extend(rest);
                self.deliver();
                self.factory.env.events.mark_handled(0, true);
                return self.sink;
            }
        }
    }

    /// How long the supervisor sleeps when no lane message and no wake-up comes: until the first time at which
    /// it has work of its own, between [`MIN_WAIT_US`] and `config.idle_wait`. That work is: closing a frame
    /// whose group did not report in full (one period after its tick), judging a provider call as hung,
    /// restarting a lane after its backoff, and counting awake time while a Resume is awaited. While stopping
    /// (the lanes end without a message) and with a clock that does not run by itself ([`Ticker::real_time`]:
    /// tests, a replay at full speed) it looks every `config.poll`, as it always did before item 255.
    fn next_wait(&self) -> Duration {
        let env = &self.factory.env;
        if env.stop.load(Ordering::SeqCst) || !env.ticker.real_time() {
            return self.config.poll;
        }
        let frequency = env.clock.qpc_frequency();
        let (now_qpc, now_utc) = (env.clock.now_qpc(), env.clock.now_utc());
        let idle_us = i64::try_from(self.config.idle_wait.as_micros())
            .unwrap_or(i64::MAX)
            .max(MIN_WAIT_US);
        let mut left_us = idle_us;
        if let Some(deadline) = self.asm.next_deadline() {
            left_us = left_us.min(deadline.micros_since(now_utc));
        }
        if let Some(left) = env.events.device_change_left_us(now_qpc) {
            left_us = left_us.min(left);
        }
        if self.suspended.is_some() {
            // No hang is judged and no lane restarted while suspended (`run`).
            if !self.assumed_resume {
                left_us = left_us.min(AWAKE_CHECK_US);
            }
        } else {
            for restart in &self.restarts {
                left_us = left_us.min(qpc_micros_between(now_qpc, restart.due, frequency));
            }
            for lane in self.lanes.iter().filter(|l| l.handle.is_some()) {
                let calling = lock(&lane.ctl.beat)
                    .calling
                    .map(|(_, since, call)| (since, call_limit_us(&self.config, lane, call)));
                let lane_limit_us = call_limit_us(&self.config, lane, "sample");
                left_us = left_us.min(watch_left_us(calling, lane_limit_us, now_qpc, frequency));
            }
        }
        Duration::from_micros(left_us.clamp(MIN_WAIT_US, idle_us).unsigned_abs())
    }

    /// Handles the lane messages that wait now, at most a queue's worth of them (BC-2944). Everything that was
    /// queued when the call began is taken, since the queue holds no more than that. Without the bound, lanes
    /// that send while the supervisor takes messages keep it taking them: it then held any number of reports
    /// outside the queue before it reached the sink, and the queue's bound did not bound what a sink that takes
    /// nothing leaves in flight. With it, the supervisor holds at most one message and a queue's worth between
    /// two visits to the sink.
    fn drain(&mut self) {
        for _ in 0..self.config.lane_queue.max(1) {
            match self.rx.try_recv() {
                Ok(msg) => self.handle(msg),
                Err(_) => break,
            }
        }
    }

    fn handle(&mut self, msg: Msg) {
        match msg {
            Msg::Wake => {}
            Msg::Report(report) => {
                let frames = self.asm.on_report(report);
                self.frames.extend(frames);
            }
            Msg::Skipped(n) => self.stats.skipped_ticks += n,
            Msg::Described { provider, descs } => self.described(provider, descs),
            Msg::TimeStep { at, qpc, delta_us } => self.time_step(at, qpc, delta_us),
            Msg::Returned { provider } => self.returned(provider),
        }
    }

    /// The hung call of `provider` returned: its old thread exits, and the provider is restarted on a lane of
    /// its own after the restart backoff, then once per `panic_forget_us` after `max_provider_restarts`
    /// restarts (R28-F03, BC-682). Each new hang abandons a thread, which `too_many_abandoned` bounds.
    fn returned(&mut self, provider: usize) {
        self.stats.recovered_threads += 1;
        if self.factory.env.stop.load(Ordering::SeqCst)
            || self.asm.is_live(provider)
            || self
                .asm
                .statuses()
                .get(provider)
                .and_then(|s| s.status.reason())
                != Some(ReasonCode::Hung)
        {
            return;
        }
        let source = self
            .asm
            .statuses()
            .get(provider)
            .map_or_else(|| String::from("?"), |s| s.source.clone());
        let Some(hangs) = self.hangs.get(provider).copied() else {
            return;
        };
        let (delay_us, detail) = if hangs >= self.config.max_provider_restarts {
            let delay_us = self.config.panic_forget_us;
            (
                delay_us,
                format!(
                    "its hung call returned; {hangs} restarts used up, tried again in {} s",
                    delay_us / 1_000_000
                ),
            )
        } else {
            let delay_us = self.config.restart_backoff(hangs);
            let hangs = hangs.saturating_add(1);
            if let Some(h) = self.hangs.get_mut(provider) {
                *h = hangs;
            }
            (
                delay_us,
                format!(
                    "its hung call returned; restart {hangs} of {} in {} ms",
                    self.config.max_provider_restarts,
                    delay_us / 1_000
                ),
            )
        };
        let (Some(kind), Some(grid)) = (
            self.asm.statuses().get(provider).map(|s| s.lane),
            self.factory.grids.get(provider).copied(),
        ) else {
            return;
        };
        // Its old lane (abandoned, or restarted without it) no longer lists it.
        for lane in &mut self.lanes {
            lane.members.retain(|m| *m != provider);
        }
        self.asm.revive(provider);
        match spawn_lane(
            kind,
            grid,
            &[provider],
            &self.factory,
            self.lane_entry(None),
            format!("perfy-revived-{source}"),
            Some((delay_us, detail)),
        ) {
            Ok(run) => {
                // SOAK-REVIEW-FIX L2 (BC-943): the new run takes the entry of a finished lane (abandoned or
                // joined, no member left, no restart pending on it) instead of growing the list on every
                // revival; entries are never removed, so every stored lane index stays valid.
                let restarts = &self.restarts;
                let free = self.lanes.iter().enumerate().position(|(i, l)| {
                    l.handle.is_none()
                        && l.members.is_empty()
                        && !restarts.iter().any(|r| r.lane == i)
                });
                match free.and_then(|i| self.lanes.get_mut(i)) {
                    Some(slot) => *slot = run,
                    None => self.lanes.push(run),
                }
                self.log(&format!(
                    "{source}: its hung call returned; restart in {} ms",
                    delay_us / 1_000
                ));
            }
            Err(e) => {
                let now = self.factory.env.clock.now_utc();
                let detail = format!("no lane after the hang: {e}");
                self.fail_members(&[provider], &detail, now);
            }
        }
    }

    /// Maps a provider's new description: series kept by key keep their id, new ones are registered through
    /// the sink, removed ones are no longer written.
    fn described(&mut self, provider: usize, descs: Vec<SeriesDesc>) {
        let Some(old) = self.descs.get(provider).cloned() else {
            return;
        };
        if old == descs || !self.asm.is_live(provider) {
            return;
        }
        let Some(group) = self.asm.group_of(provider) else {
            return;
        };
        let old_series = self.asm.series_of(provider).to_vec();
        let source = lock(&self.shared.statuses)
            .get(provider)
            .map_or_else(|| String::from("?"), |s| s.source.clone());
        let mut series = Vec::with_capacity(descs.len());
        let (mut added, mut refused) = (0usize, Vec::new());
        for desc in &descs {
            let kept = old
                .iter()
                .position(|d| d == desc)
                .and_then(|i| old_series.get(i).copied().flatten());
            if let Some(id) = kept {
                series.push(Some(id));
                continue;
            }
            let id =
                match self.sink_call("register_series", |sink| sink.register_series(desc, group)) {
                    Ok(id) => id,
                    Err(e) => {
                        refused.push(format!("{}: {e}", desc.key.metric.as_str()));
                        series.push(None);
                        continue;
                    }
                };
            let taken =
                self.asm.owner_of(id).is_some_and(|o| o != provider) || series.contains(&Some(id));
            if taken {
                refused.push(format!(
                    "{}: series {} is already written by another provider",
                    desc.key.metric.as_str(),
                    id.0
                ));
                series.push(None);
            } else {
                added += 1;
                series.push(Some(id));
            }
        }
        let removed = old_series
            .iter()
            .flatten()
            .filter(|id| !series.contains(&Some(**id)))
            .count();
        self.log(&format!(
            "{source}: new description: {} series, {added} added, {removed} no longer written",
            series.iter().flatten().count()
        ));
        for r in refused {
            self.log(&format!("{source}: series not recorded: {r}"));
        }
        self.asm.remap(provider, series, &descs);
        self.descs[provider] = descs;
        self.stats.redescribed += 1;
    }

    /// Reports a wall-clock step once, whichever lanes detect it (item 464). Every lane that wakes after a step
    /// detects it at its own wake: the fast lane, the slow lanes, and a revived provider's lane of its own, which the
    /// rule "the fast lane's report only" let through as a second fast lane. A report whose wall-clock and QPC
    /// readings moved together since the step reported last is that step seen again; a new step moves them apart by
    /// its size, so a second step of the same size within the hour is reported too (comparing the sizes would drop
    /// it).
    fn time_step(&mut self, at: Timestamp, qpc: QpcInstant, delta_us: i64) {
        let frequency = self.factory.env.clock.qpc_frequency();
        let seen = self.last_step.is_some_and(|(last_at, last_qpc)| {
            let elapsed_us = qpc_micros_between(last_qpc, qpc, frequency);
            let skew_us = at.micros_since(last_at).saturating_sub(elapsed_us);
            elapsed_us.unsigned_abs() <= SAME_STEP_WITHIN_US.unsigned_abs()
                && skew_us.unsigned_abs() <= SAME_STEP_SKEW_US.unsigned_abs()
        });
        if seen {
            return;
        }
        self.last_step = Some((at, qpc));
        self.stats.time_steps += 1;
        self.lifecycle_record(&LifecycleRecord::TimeStep { at, delta_us });
    }

    /// Handles the new lifecycle events, then assumes a Resume after the suspend timeout.
    fn lifecycle(&mut self, now_qpc: QpcInstant) {
        let log = Arc::clone(&self.factory.env.events);
        let frequency = self.factory.env.clock.qpc_frequency();
        if let Some(s) = &mut self.suspended
            && !self.assumed_resume
        {
            let step = qpc_micros_between(s.last_qpc, now_qpc, frequency);
            s.awake_us = s.awake_us.saturating_add(step.clamp(0, AWAKE_STEP_CAP_US));
            s.last_qpc = now_qpc;
            if s.awake_us > self.config.suspend_timeout_us {
                // Sent like the host's Resume, so that the lanes resume too.
                self.assumed_resume = true;
                lock(&log.events).push(RuntimeEvent::Resume);
                self.factory.env.ticker.wake();
            }
        }
        // A burst of device changes that has settled becomes one event for the lanes.
        if log.take_device_change(now_qpc) {
            lock(&log.events).push(RuntimeEvent::DeviceChange);
            self.factory.env.ticker.wake();
        }
        let mut end = self.cursor;
        let events = log.since(&mut end);
        for event in &events {
            // `self.cursor` stays on the event being handled, so that a lane started meanwhile (a hung
            // provider's call returning while the pending reports are drained) reads it with the state before it.
            match event {
                RuntimeEvent::Suspend => self.suspend(),
                RuntimeEvent::Resume => {
                    let assumed = std::mem::take(&mut self.assumed_resume);
                    self.resume(assumed);
                }
                RuntimeEvent::Hold => self.hold(),
                RuntimeEvent::Release => self.release(),
                _ => {}
            }
            self.cursor = self.cursor.saturating_add(1);
        }
        self.cursor = end;
        if !events.is_empty() {
            log.mark_handled(self.cursor, false);
        }
    }

    /// The state of the lanes after the events before `self.cursor` ([`Gate`]).
    fn gate(&self) -> Gate {
        Gate {
            suspended: self.suspended.is_some(),
            held: self.held.is_some(),
        }
    }

    /// The entry of a lane started now, continuing after `resume`.
    fn lane_entry(&self, resume: Option<Timestamp>) -> LaneEntry {
        LaneEntry {
            cursor: self.cursor,
            gate: self.gate(),
            resume,
        }
    }

    /// Hands the frames of the ticks reported so far to the sink, then holds (#88): no frame reaches the sink
    /// until the Release. A Hold while held changes nothing.
    fn hold(&mut self) {
        if self.held.is_some() {
            return;
        }
        let at = self.factory.env.clock.now_utc();
        self.drain();
        let pending = self.asm.flush();
        self.frames.extend(pending);
        self.deliver();
        self.hold_record(&HoldRecord::Held { at });
        if let Err(e) = self.sink_call("flush", FrameSink::flush) {
            self.stats.sink_errors += 1;
            self.log(&format!("hold: the frame sink did not flush: {e}"));
        }
        self.held = Some(at);
        self.stats.holds += 1;
        self.publish();
    }

    /// Ends the hold: the lanes tick again once the system is not suspended either. A Release while not held
    /// changes nothing.
    fn release(&mut self) {
        let Some(held_at) = self.held else {
            return;
        };
        // No drain here: a lane may already have read the Release and reported its first tick, whose frame is
        // delivered after this (the run loop delivers after handling the events).
        let at = self.factory.env.clock.now_utc();
        self.hold_record(&HoldRecord::Released { at, held_at });
        self.held = None;
        self.stats.releases += 1;
        self.publish();
    }

    fn suspend(&mut self) {
        let clock = Arc::clone(&self.factory.env.clock);
        let at = clock.now_utc();
        // What the lanes reported so far goes out now; their later reports for these ticks are dropped.
        self.drain();
        let pending = self.asm.flush();
        self.frames.extend(pending);
        self.deliver();
        self.lifecycle_record(&LifecycleRecord::Suspended { at });
        if let Err(e) = self.sink_call("flush", FrameSink::flush) {
            self.stats.sink_errors += 1;
            self.log(&format!("suspend: the frame sink did not flush: {e}"));
        }
        self.suspended = Some(Suspension {
            at,
            awake_us: 0,
            last_qpc: clock.now_qpc(),
        });
        self.stats.suspends += 1;
    }

    fn resume(&mut self, assumed: bool) {
        let clock = Arc::clone(&self.factory.env.clock);
        let (at, now_qpc) = (clock.now_utc(), clock.now_qpc());
        let suspended_at = self.suspended.take().map(|s| s.at);
        self.lifecycle_record(&LifecycleRecord::Resumed {
            at,
            suspended_at,
            assumed,
        });
        // The monotonic clock may count the sleep: a call in progress across it is not a hang.
        for lane in &self.lanes {
            let mut beat = lock(&lane.ctl.beat);
            if let Some((provider, _, call)) = beat.calling {
                beat.calling = Some((provider, now_qpc, call));
            }
        }
        self.stats.resumes += 1;
        if assumed {
            self.stats.assumed_resumes += 1;
            self.log("no resume notification within the suspend timeout; resumed");
        }
    }

    /// Whether every lane has finished, abandoning those still in a call after the stop timeout.
    fn stopped_lanes(&mut self) -> bool {
        self.restarts.clear();
        let since = *self.stopping_since.get_or_insert_with(Instant::now);
        if self.lanes_finished() {
            return true;
        }
        if since.elapsed() < self.config.stop_timeout {
            return false;
        }
        for i in 0..self.lanes.len() {
            let lane = &mut self.lanes[i];
            if lane.handle.take().is_none() {
                continue;
            }
            lane.ctl.abandoned.store(true, Ordering::SeqCst);
            let calling = lock(&lane.ctl.beat).calling.map(|(p, _, _)| p);
            self.stats.abandoned_threads += 1;
            self.stats.abandoned_at_stop += 1;
            let source = calling
                .and_then(|p| self.asm.statuses().get(p).map(|s| s.source.clone()))
                .unwrap_or_else(|| String::from("?"));
            self.log(&format!(
                "stop: a lane abandoned after {} ms in a call to {source}",
                self.config.stop_timeout.as_millis()
            ));
        }
        true
    }

    fn lanes_finished(&mut self) -> bool {
        join_finished_lanes(&mut self.lanes)
    }

    fn watchdog(&mut self, now_qpc: QpcInstant, now_utc: Timestamp) {
        let frequency = self.factory.env.clock.qpc_frequency();
        self.restart_due(now_qpc, now_utc);
        for i in 0..self.lanes.len() {
            let lane = &mut self.lanes[i];
            if lane.handle.is_none() {
                continue;
            }
            let calling = lock(&lane.ctl.beat).calling;
            let Some((hung, since, call)) = calling else {
                continue;
            };
            let limit_us = call_limit_us(&self.config, lane, call);
            if qpc_micros_between(since, now_qpc, frequency) <= limit_us {
                continue;
            }
            lane.ctl.abandoned.store(true, Ordering::SeqCst);
            lane.handle = None;
            self.stats.abandoned_threads += 1;
            let detail = format!("{call}() did not return within {} ms", limit_us / 1_000);
            let frames = self
                .asm
                .mark_unavailable(hung, ReasonCode::Hung, detail, now_utc);
            self.frames.extend(frames);
            let lane = &self.lanes[i];
            let remaining: Vec<usize> = lane
                .members
                .iter()
                .copied()
                .filter(|m| self.asm.is_live(*m))
                .collect();
            if remaining.is_empty() {
                continue;
            }
            let restart = lane.kind == Lane::Fast
                && self.stats.stuck_threads() <= self.config.max_abandoned_threads;
            if restart {
                // The remaining providers wait for the backoff (their series turn STALE meanwhile), so that
                // a provider hanging again right away does not use up the restarts at once; once the restarts
                // are used up, once per `panic_forget_us` (BC-682; each hang abandons a thread, which
                // `max_abandoned_threads` bounds).
                let delay_us = if self.stats.fast_lane_restarts < self.config.max_fast_lane_restarts
                {
                    self.config.restart_backoff(self.stats.fast_lane_restarts)
                } else {
                    self.config.panic_forget_us
                };
                self.stats.fast_lane_restarts += 1;
                let ticks = i128::from(delay_us.max(0)) * i128::from(frequency) / 1_000_000;
                let due = i128::from(now_qpc.0).saturating_add(ticks);
                self.restarts.push(PendingRestart {
                    lane: i,
                    due: QpcInstant(u64::try_from(due).unwrap_or(u64::MAX)),
                    resume: lock(&lane.ctl.beat).last_tick,
                });
                self.log(&format!(
                    "fast lane abandoned; restart {} in {} ms without the hung provider",
                    self.stats.fast_lane_restarts,
                    delay_us / 1_000
                ));
            } else {
                let detail = String::from("the lane stopped after repeated hangs");
                self.fail_members(&remaining, &detail, now_utc);
            }
        }
    }

    /// Starts the lanes whose restart backoff has elapsed.
    fn restart_due(&mut self, now_qpc: QpcInstant, now_utc: Timestamp) {
        let (due, waiting): (Vec<PendingRestart>, Vec<PendingRestart>) =
            std::mem::take(&mut self.restarts)
                .into_iter()
                .partition(|r| now_qpc >= r.due);
        self.restarts = waiting;
        for r in due {
            let Some(lane) = self.lanes.get(r.lane) else {
                continue;
            };
            let remaining: Vec<usize> = lane
                .members
                .iter()
                .copied()
                .filter(|m| self.asm.is_live(*m))
                .collect();
            if remaining.is_empty() {
                continue;
            }
            match self.factory.spawn(
                lane.kind,
                lane.grid,
                &remaining,
                self.lane_entry(r.resume),
                "perfy-fast-lane".to_owned(),
            ) {
                Ok(run) => {
                    self.lanes[r.lane] = run;
                    self.log("fast lane restarted without the hung provider");
                }
                Err(e) => {
                    let detail = format!("the lane could not be restarted: {e}");
                    self.fail_members(&remaining, &detail, now_utc);
                }
            }
        }
    }

    fn fail_members(&mut self, members: &[usize], detail: &str, now_utc: Timestamp) {
        for &m in members {
            let frames = self
                .asm
                .mark_unavailable(m, ReasonCode::Hung, detail.to_owned(), now_utc);
            self.frames.extend(frames);
        }
    }

    /// Runs one sink call inside `catch_unwind` (AGENTS.md §15): a sink that panics returns an error and the
    /// supervisor, hence the sampling, goes on.
    fn sink_call<R>(
        &mut self,
        what: &str,
        f: impl FnOnce(&mut S) -> Result<R, SinkError>,
    ) -> Result<R, SinkError> {
        let sink = &mut self.sink;
        match catch_unwind(AssertUnwindSafe(|| f(sink))) {
            Ok(result) => result,
            Err(payload) => {
                self.stats.sink_panics += 1;
                self.sink_panic_run = self.sink_panic_run.saturating_add(1);
                Err(SinkError(format!(
                    "the frame sink panicked in {what}: {}",
                    panic_message(&*payload)
                )))
            }
        }
    }

    /// One log line through the sink; a sink that panics while logging is only counted.
    fn log(&mut self, line: &str) {
        let _ = self.sink_call("log", |sink| {
            sink.log(line);
            Ok(())
        });
    }

    fn lifecycle_record(&mut self, record: &LifecycleRecord) {
        if let Err(e) = self.sink_call("lifecycle", |sink| {
            sink.lifecycle(record);
            Ok(())
        }) {
            self.stats.sink_errors += 1;
            self.log(&e.to_string());
        }
    }

    fn hold_record(&mut self, record: &HoldRecord) {
        if let Err(e) = self.sink_call("hold", |sink| {
            sink.hold(record);
            Ok(())
        }) {
            self.stats.sink_errors += 1;
            self.log(&e.to_string());
        }
    }

    /// Publishes the statuses and counters for the handle.
    fn publish(&mut self) {
        self.stats.assembler = self.asm.stats();
        self.stats.lanes = u32::try_from(self.lanes.len()).unwrap_or(u32::MAX);
        self.stats.held = self.held.is_some();
        *lock(&self.shared.statuses) = self.asm.statuses();
        *lock(&self.shared.stats) = self.stats;
    }

    fn deliver(&mut self) {
        for frame in std::mem::take(&mut self.frames) {
            let section = self.asm.take_processes(frame.group, frame.tick);
            if self.held.is_some() {
                // #88: nothing is recorded while held.
                self.stats.held_frames += 1;
                continue;
            }
            if self.stats.sink_given_up {
                // BC-682: a given-up sink is offered one frame per `panic_forget_us`.
                let clock = &self.factory.env.clock;
                let now = clock.now_qpc();
                let due = self.sink_offered_at.is_none_or(|t| {
                    qpc_micros_between(t, now, clock.qpc_frequency()) >= self.config.panic_forget_us
                });
                if !due {
                    self.stats.sink_errors += 1;
                    continue;
                }
                self.sink_offered_at = Some(now);
            }
            let processed = match section {
                None => Ok(()),
                Some(s) => self.sink_call("processes", |sink| sink.processes(s)),
            };
            let delivered =
                processed.and_then(|()| self.sink_call("frame", |sink| sink.frame(frame)));
            if delivered.is_ok() {
                self.sink_panic_run = 0;
                if self.stats.sink_given_up {
                    self.stats.sink_given_up = false;
                    self.sink_offered_at = None;
                    self.log("the frame sink takes frames again");
                }
            } else if !self.stats.sink_given_up
                && self.sink_panic_run >= self.config.max_sink_panics
            {
                self.stats.sink_given_up = true;
                self.sink_offered_at = Some(self.factory.env.clock.now_qpc());
                self.log(&format!(
                    "the frame sink panicked {} times in a row: one frame is offered to it every {} s",
                    self.sink_panic_run,
                    self.config.panic_forget_us / 1_000_000
                ));
            }
            if let Err(e) = delivered {
                self.stats.sink_errors += 1;
                if !self.sink_error_logged {
                    self.sink_error_logged = true;
                    self.log(&format!("the frame sink refused a frame: {e}"));
                }
            }
        }
        for note in self.asm.take_notes() {
            self.log(&note);
        }
        self.publish();
    }
}

/// Controls a running runtime.
pub struct RuntimeHandle<S> {
    stop: Arc<AtomicBool>,
    ticker: Arc<dyn Ticker>,
    events: RuntimeEvents,
    shared: Arc<Shared>,
    max_abandoned: u32,
    /// `None` once `stop()` took it.
    supervisor: Option<JoinHandle<Option<S>>>,
    /// Kept until `stop()` (for example OS notification registrations that send events).
    guards: Vec<Box<dyn Send>>,
}

impl<S> RuntimeHandle<S> {
    /// Keeps `guard` alive until the runtime stops; it is dropped first in `stop()`, before the lanes stop
    /// (used for the registrations of notification sources that feed [`RuntimeEvents`]).
    pub fn keep_alive(&mut self, guard: Box<dyn Send>) {
        self.guards.push(guard);
    }

    /// Status of every provider, in registration order.
    pub fn statuses(&self) -> Vec<ProviderStatus> {
        lock(&self.shared.statuses).clone()
    }

    pub fn stats(&self) -> RuntimeStats {
        *lock(&self.shared.stats)
    }

    /// Delivers `event` to every live provider before its lane's next tick.
    pub fn broadcast(&self, event: RuntimeEvent) {
        self.events.send(event);
    }

    /// A handle for sending lifecycle events from other threads.
    pub fn events(&self) -> RuntimeEvents {
        self.events.clone()
    }

    /// The frame sink was given up after repeated panics (R28-F05): nothing is stored, the host should exit and
    /// be restarted.
    pub fn sink_given_up(&self) -> bool {
        self.stats().sink_given_up
    }

    /// Recording is stopped (#88): the runtime started held or handled a Hold, and no Release since. The host
    /// reports every source as stopped meanwhile (`Disabled{RecordingStopped}` once perfy-model has the code);
    /// [`RuntimeHandle::statuses`] keeps the last status of each provider.
    pub fn is_held(&self) -> bool {
        self.stats().held
    }

    /// More abandoned threads are still in their call than allowed: the host should exit and be restarted.
    pub fn too_many_abandoned(&self) -> bool {
        self.stats().stuck_threads() > self.max_abandoned
    }

    /// Whether the supervisor thread still runs (it ends only at `stop()`, or after a bug of its own): without
    /// it no frame is assembled, so the host should exit and be restarted.
    pub fn is_running(&self) -> bool {
        self.supervisor.as_ref().is_some_and(|s| !s.is_finished())
    }

    /// Stops the lanes, flushes the pending frames to the sink and returns it.
    pub fn stop(mut self) -> Result<Stopped<S>, String> {
        drop(std::mem::take(&mut self.guards));
        self.stop.store(true, Ordering::SeqCst);
        self.ticker.wake();
        self.events.log.wake_supervisor();
        let sink = self
            .supervisor
            .take()
            .ok_or_else(|| String::from("the runtime supervisor was already joined"))?
            .join()
            .map_err(|p| format!("the runtime supervisor panicked: {}", panic_message(&*p)))?
            .ok_or_else(|| String::from("the runtime supervisor did not start"))?;
        let stats = *lock(&self.shared.stats);
        let statuses = lock(&self.shared.statuses).clone();
        Ok(Stopped {
            sink,
            stats,
            statuses,
        })
    }
}

impl<S> Drop for RuntimeHandle<S> {
    /// A handle dropped without `stop()` (a host whose later start step failed) still stops the lanes and the
    /// supervisor, and waits for them as `stop()` does (BC-2917): nothing goes on sampling unseen. While the
    /// thread panics it only raises the stop flag and wakes the lanes: the wait ends in the sink's final delivery,
    /// which a stalled store can block for good, and a process that cannot unwind never exits for the service
    /// manager to restart it.
    fn drop(&mut self) {
        let Some(supervisor) = self.supervisor.take() else {
            return;
        };
        drop(std::mem::take(&mut self.guards));
        self.stop.store(true, Ordering::SeqCst);
        self.ticker.wake();
        self.events.log.wake_supervisor();
        if !std::thread::panicking() {
            let _ = supervisor.join();
        }
    }
}

/// Starts the lanes and the supervisor for the schedulable providers of `registration`, not held.
pub fn start<S: FrameSink + 'static>(
    registration: Registration,
    clock: Arc<dyn Clock>,
    ticker: Arc<dyn Ticker>,
    sink: S,
    config: RuntimeConfig,
) -> std::io::Result<RuntimeHandle<S>> {
    start_with(
        registration,
        clock,
        ticker,
        sink,
        config,
        RuntimeOptions::default(),
    )
}

/// Starts the lanes and the supervisor for the schedulable providers of `registration`, held when
/// `options.held` says so.
pub fn start_with<S: FrameSink + 'static>(
    registration: Registration,
    clock: Arc<dyn Clock>,
    ticker: Arc<dyn Ticker>,
    sink: S,
    config: RuntimeConfig,
    options: RuntimeOptions,
) -> std::io::Result<RuntimeHandle<S>> {
    start_inner(
        registration,
        clock,
        ticker,
        sink,
        config,
        options,
        &mut |_| Ok(()),
    )
}

/// [`start_with`], with `fail` asked before each thread spawn: an error from it is the spawn's error. A failure
/// at any step stops and joins what the start had already started (BC-2917), then returns the error.
fn start_inner<S: FrameSink + 'static>(
    registration: Registration,
    clock: Arc<dyn Clock>,
    ticker: Arc<dyn Ticker>,
    mut sink: S,
    config: RuntimeConfig,
    options: RuntimeOptions,
    fail: &mut dyn FnMut(StartStep) -> std::io::Result<()>,
) -> std::io::Result<RuntimeHandle<S>> {
    let provider_count = registration.providers.len();
    let asm = Assembler::new(
        &registration,
        config.grace_us,
        config.off_tick_us,
        config.budgets,
    );
    // Bounded (BC-2944): the supervisor does not take messages while it is in the sink, and the lanes go on.
    let (tx, rx) = mpsc::sync_channel(config.lane_queue.max(1));
    let stop = Arc::new(AtomicBool::new(false));
    let descs = registration
        .providers
        .iter()
        .map(|p| p.descs.clone())
        .collect();
    let log = Arc::new(EventLog::new(tx.clone(), Arc::clone(&clock), &config));
    let env = LaneEnv {
        clock,
        ticker: Arc::clone(&ticker),
        stop: Arc::clone(&stop),
        events: Arc::clone(&log),
        tx,
        config,
    };
    let second = TickGrid::new(1_000_000).unwrap_or_else(|| unreachable!());
    let mut slots = Vec::new();
    let mut grids = Vec::new();
    let mut fast = Vec::new();
    let mut slow = Vec::new();
    for (index, p) in registration.providers.into_iter().enumerate() {
        let schedulable = p.schedulable();
        let grid = p.group.map_or(second, |g| g.sample_group().grid);
        grids.push(grid);
        if schedulable {
            match p.cadence.lane {
                Lane::Fast => fast.push(index),
                Lane::Slow => slow.push((index, p.source.clone())),
            }
            slots.push(Some(Arc::new(Mutex::new(p.provider))));
        } else {
            slots.push(None);
        }
    }
    let held = options.held.then(|| env.clock.now_utc());
    log.hold_queued.store(held.is_some(), Ordering::SeqCst);
    let entry = LaneEntry {
        cursor: 0,
        gate: Gate {
            suspended: false,
            held: held.is_some(),
        },
        resume: None,
    };
    let factory = LaneFactory { slots, grids, env };
    let mut lanes: Vec<LaneRun> = Vec::new();
    let mut planned = Vec::new();
    if !fast.is_empty() {
        planned.push((Lane::Fast, second, fast, "perfy-fast-lane".to_owned()));
    }
    for (index, source) in slow {
        let grid = factory.grids[index];
        planned.push((
            Lane::Slow,
            grid,
            vec![index],
            format!("perfy-slow-{source}"),
        ));
    }
    for (kind, grid, members, name) in planned {
        let started = fail(StartStep::Lane(lanes.len()))
            .and_then(|()| factory.spawn(kind, grid, &members, entry, name));
        match started {
            Ok(lane) => lanes.push(lane),
            Err(e) => {
                // The lanes already started must not go on sampling (BC-2917).
                let sources = asm.statuses();
                let abandoned =
                    stop_started_lanes(&mut lanes, &stop, &*ticker, config.stop_timeout, &sources);
                for line in &abandoned {
                    // The sink is not asked to do more than log, and a panic of it does not hide the error.
                    let _ = catch_unwind(AssertUnwindSafe(|| sink.log(line)));
                }
                return Err(e);
            }
        }
    }
    let stats = RuntimeStats {
        held: held.is_some(),
        holds: u32::from(held.is_some()),
        ..RuntimeStats::default()
    };
    let shared = Arc::new(Shared {
        statuses: Mutex::new(asm.statuses()),
        stats: Mutex::new(stats),
    });
    let supervisor = Supervisor {
        asm,
        rx,
        factory,
        lanes,
        restarts: Vec::new(),
        sink,
        shared: Arc::clone(&shared),
        config,
        stats,
        sink_error_logged: false,
        sink_panic_run: 0,
        frames: Vec::new(),
        stopping_since: None,
        cursor: 0,
        suspended: None,
        assumed_resume: false,
        held,
        descs,
        last_step: None,
        hangs: vec![0; provider_count],
        sink_offered_at: None,
    };
    // The supervisor owns the lanes: it stays here until its thread takes it, so that a failed spawn (which drops
    // the thread's closure) still leaves the lanes to stop.
    let waiting = Arc::new(Mutex::new(Some(supervisor)));
    let thread_waiting = Arc::clone(&waiting);
    let handle = fail(StartStep::Supervisor).and_then(|()| {
        std::thread::Builder::new()
            .name("perfy-assembler".to_owned())
            .spawn(move || {
                // Only this closure takes it, once, so it is there; `None` (never) would end the thread.
                let supervisor = lock(&thread_waiting).take();
                supervisor.map(Supervisor::run)
            })
    });
    let supervisor = match handle {
        Ok(h) => h,
        Err(e) => {
            // The lanes hold no frames yet: stop and join them before reporting the error (BC-2917).
            if let Some(mut supervisor) = lock(&waiting).take() {
                let sources = supervisor.asm.statuses();
                let abandoned = stop_started_lanes(
                    &mut supervisor.lanes,
                    &stop,
                    &*ticker,
                    config.stop_timeout,
                    &sources,
                );
                for line in &abandoned {
                    supervisor.log(line);
                }
            }
            return Err(e);
        }
    };
    Ok(RuntimeHandle {
        stop,
        events: RuntimeEvents {
            log,
            ticker: Arc::clone(&ticker),
        },
        ticker,
        shared,
        max_abandoned: config.max_abandoned_threads,
        supervisor: Some(supervisor),
        guards: Vec::new(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `src/runtime/tests/../../runtime_fault_tests.rs`: a child of this module, so it uses the harness below.
    #[path = "../../runtime_fault_tests.rs"]
    mod faults;
    /// The user's hold (#88 "stop recording") and its interplay with the system's sleep.
    #[path = "../../runtime_hold_tests.rs"]
    mod hold;
    /// The waits of the supervisor and the lanes on a clock that runs by itself (item 255).
    #[path = "../../runtime_wait_tests.rs"]
    mod waits;
    use crate::provider::Cadence;
    use crate::register::tests::{MemRegistrar, desc};
    use crate::register::{SeriesRegistrar, register};
    use crate::schedule::ManualTicker;
    use perfy_model::frame::{GroupId, Sample, SampleFlags};
    use perfy_model::identity::{SeriesDesc, SeriesId};
    use perfy_model::status::SourceStatus;
    use perfy_model::time::ManualClock;
    use std::sync::atomic::AtomicUsize;
    use std::sync::mpsc::Sender;

    const S: i64 = 1_000_000;
    const T0: i64 = 1_790_157_600 * S;
    const WAIT: Duration = Duration::from_secs(20);

    fn at(us: i64) -> Timestamp {
        Timestamp::from_micros(T0 + us)
    }

    type Step = Box<dyn FnMut(&TickCtx, &mut FrameWriter) -> Result<(), ProviderError> + Send>;

    struct Script {
        source: &'static str,
        cadence: Cadence,
        series: usize,
        step: Step,
        events: Arc<Mutex<Vec<RuntimeEvent>>>,
    }

    impl Provider for Script {
        fn source(&self) -> &str {
            self.source
        }
        fn describe(&self) -> Vec<SeriesDesc> {
            (0..self.series)
                .map(|i| desc(&format!("m.{}{i}", self.source), "fake"))
                .collect()
        }
        fn cadence(&self) -> Cadence {
            self.cadence
        }
        fn sample(&mut self, ctx: &TickCtx, out: &mut FrameWriter) -> Result<(), ProviderError> {
            (self.step)(ctx, out)
        }
        fn on_event(&mut self, event: &RuntimeEvent) {
            lock(&self.events).push(*event);
        }
    }

    fn script(source: &'static str, series: usize, step: Step) -> Script {
        Script {
            source,
            cadence: Cadence::FAST_1S,
            series,
            step,
            events: Arc::default(),
        }
    }

    /// Writes the tick's second (relative to T0) into every series.
    fn ticking(source: &'static str, series: usize) -> Script {
        script(
            source,
            series,
            Box::new(move |ctx, out| {
                for i in 0..series {
                    out.put(i, (ctx.tick.micros() - T0) as f64 / S as f64);
                }
                Ok(())
            }),
        )
    }

    struct ChannelSink {
        frames: Sender<GroupFrame>,
        logs: Arc<Mutex<Vec<String>>>,
        /// Frames (by tick, in seconds after T0), flushes, lifecycle records and registrations, in call order.
        trace: Vec<String>,
        /// The catalogue of the start-up registration, continued after start.
        registrar: MemRegistrar,
        refuse_registration: bool,
    }

    fn secs(t: Timestamp) -> String {
        let us = t.micros() - T0;
        format!("{}.{}", us / S, us % S / 100_000)
    }

    impl FrameSink for ChannelSink {
        fn frame(&mut self, frame: GroupFrame) -> Result<(), SinkError> {
            self.trace.push(format!("frame {}", secs(frame.tick)));
            self.frames
                .send(frame)
                .map_err(|_| SinkError("closed".into()))
        }
        fn processes(&mut self, section: ProcessSection) -> Result<(), SinkError> {
            self.trace.push(format!(
                "processes {} group {} rows {}",
                secs(section.tick),
                section.group.0,
                section.data.rows.len()
            ));
            Ok(())
        }
        fn log(&mut self, line: &str) {
            lock(&self.logs).push(line.to_owned());
        }
        fn flush(&mut self) -> Result<(), SinkError> {
            self.trace.push("flush".into());
            Ok(())
        }
        fn register_series(
            &mut self,
            desc: &SeriesDesc,
            group: GroupId,
        ) -> Result<SeriesId, SinkError> {
            if self.refuse_registration {
                return Err(SinkError("read-only".into()));
            }
            self.trace
                .push(format!("register {}", desc.key.metric.as_str()));
            SeriesRegistrar::register_series(&mut self.registrar, desc, group)
        }
        fn lifecycle(&mut self, record: &LifecycleRecord) {
            self.trace.push(match *record {
                LifecycleRecord::Suspended { at } => format!("suspended {}", secs(at)),
                LifecycleRecord::Resumed {
                    at,
                    suspended_at,
                    assumed,
                } => format!(
                    "resumed {} since {} assumed {assumed}",
                    secs(at),
                    suspended_at.map_or_else(|| "-".to_owned(), secs)
                ),
                LifecycleRecord::TimeStep { at, delta_us } => {
                    format!("step {} by {delta_us}", secs(at))
                }
            });
        }
        fn hold(&mut self, record: &HoldRecord) {
            self.trace.push(match *record {
                HoldRecord::Held { at } => format!("held {}", secs(at)),
                HoldRecord::Released { at, held_at } => {
                    format!("released {} since {}", secs(at), secs(held_at))
                }
            });
        }
    }

    struct Harness {
        ticker: Arc<ManualTicker>,
        frames: Receiver<GroupFrame>,
        handle: RuntimeHandle<ChannelSink>,
        logs: Arc<Mutex<Vec<String>>>,
    }

    impl Harness {
        /// Starts at T0 + 0.4 s.
        fn start(providers: Vec<Script>) -> Harness {
            let clock = Arc::new(ManualClock::new(at(400_000)));
            let ticker = Arc::new(ManualTicker::new(Arc::clone(&clock)));
            Harness::start_with(providers, ticker)
        }

        fn start_with(providers: Vec<Script>, ticker: Arc<ManualTicker>) -> Harness {
            Harness::start_config(providers, ticker, RuntimeConfig::default())
        }

        fn start_config(
            providers: Vec<Script>,
            ticker: Arc<ManualTicker>,
            config: RuntimeConfig,
        ) -> Harness {
            let boxed = providers
                .into_iter()
                .map(|p| Box::new(p) as Box<dyn Provider>)
                .collect();
            Harness::start_boxed(boxed, ticker, config, false)
        }

        fn start_boxed(
            providers: Vec<Box<dyn Provider>>,
            ticker: Arc<ManualTicker>,
            config: RuntimeConfig,
            refuse_registration: bool,
        ) -> Harness {
            Harness::start_options(
                providers,
                ticker,
                config,
                refuse_registration,
                RuntimeOptions::default(),
            )
        }

        /// Starts with `config`, except that a `DeviceChange` is queued at once (a settle time of zero): the
        /// tests of what the lanes do with the event send one and expect it at the next tick.
        /// [`Harness::start_exact`] keeps the configuration's settle time.
        fn start_options(
            providers: Vec<Box<dyn Provider>>,
            ticker: Arc<ManualTicker>,
            config: RuntimeConfig,
            refuse_registration: bool,
            options: RuntimeOptions,
        ) -> Harness {
            let config = RuntimeConfig {
                device_settle_us: 0,
                ..config
            };
            Harness::start_exact(providers, ticker, config, refuse_registration, options)
        }

        fn start_exact(
            providers: Vec<Box<dyn Provider>>,
            ticker: Arc<ManualTicker>,
            config: RuntimeConfig,
            refuse_registration: bool,
            options: RuntimeOptions,
        ) -> Harness {
            let mut registrar = MemRegistrar::default();
            let registration = register(providers, &mut registrar).expect("register");
            let (tx, frames) = mpsc::channel();
            let logs = Arc::new(Mutex::new(Vec::new()));
            let sink = ChannelSink {
                frames: tx,
                logs: Arc::clone(&logs),
                trace: Vec::new(),
                registrar,
                refuse_registration,
            };
            let clock = Arc::clone(ticker.clock()) as Arc<dyn Clock>;
            let handle = start_with(
                registration,
                clock,
                Arc::clone(&ticker) as Arc<dyn Ticker>,
                sink,
                config,
                options,
            )
            .expect("start");
            Harness {
                ticker,
                frames,
                handle,
                logs,
            }
        }

        /// Waits (real time) until `count` log lines contain `needle`: the supervisor acted at the current
        /// clock time, which the test does not move meanwhile.
        fn wait_for_log(&self, needle: &str, count: usize) {
            let start = Instant::now();
            while lock(&self.logs)
                .iter()
                .filter(|l| l.contains(needle))
                .count()
                < count
            {
                assert!(start.elapsed() < WAIT, "no log {needle:?}");
                std::thread::sleep(Duration::from_millis(2));
            }
        }

        /// Waits until `lanes` lanes are idle, then advances the clock.
        fn advance(&self, lanes: usize, us: i64) {
            assert!(self.ticker.wait_for_idle(lanes, WAIT), "lanes not idle");
            self.ticker.advance_micros(us);
        }

        fn frame(&self) -> GroupFrame {
            self.frames.recv_timeout(WAIT).expect("a frame")
        }

        fn stop(self) -> Stopped<ChannelSink> {
            self.handle.stop().expect("stop")
        }
    }

    fn ids(frame: &GroupFrame) -> Vec<u32> {
        frame.samples.iter().map(|(id, _)| id.0).collect()
    }

    #[test]
    fn frames_are_aligned_to_whole_seconds_with_series_ordered_by_id() {
        let seen = Arc::new(Mutex::new(Vec::new()));
        let log = Arc::clone(&seen);
        let a = script(
            "a",
            2,
            Box::new(move |ctx, out| {
                lock(&log).push(ctx.tick);
                out.put(1, 2.0);
                out.put(0, 1.0);
                Ok(())
            }),
        );
        let h = Harness::start(vec![a, ticking("b", 1)]);
        h.advance(1, 600_000);
        let f = h.frame();
        assert_eq!((f.group, f.tick), (GroupId(1), at(S)));
        assert_eq!(ids(&f), [1, 2, 3]);
        assert_eq!(
            f.samples[0].1,
            Sample {
                value: Some(1.0),
                flags: SampleFlags::NONE
            }
        );
        h.advance(1, S);
        assert_eq!(h.frame().tick, at(2 * S));
        assert_eq!(*lock(&seen), [at(S), at(2 * S)]);
        let stopped = h.stop();
        assert!(stopped.statuses.iter().all(|s| s.status.is_ok()));
        assert_eq!(stopped.stats.assembler.frames, 2);
    }

    /// A provider that reads nonsense: `gpu.temp` and `cpu.busy` (catalogued, so their ranges apply) get the
    /// absurd values of `VALUES` in turn.
    struct Garbage {
        n: usize,
    }

    const GARBAGE: [f64; 5] = [6553.5, f64::NAN, -1e300, f64::INFINITY, 40.0];

    impl Provider for Garbage {
        fn source(&self) -> &str {
            "garbage"
        }
        fn describe(&self) -> Vec<SeriesDesc> {
            let gpu =
                perfy_model::identity::EntityKey::gpu(r"PCI\VEN_1002&DEV_7550\4&1").expect("gpu");
            vec![
                perfy_model::metrics::desc("gpu.temp", gpu, "d3dkmt").expect("catalogued"),
                perfy_model::metrics::desc(
                    "cpu.busy",
                    perfy_model::identity::EntityKey::cpu_package(0),
                    "pdh-cpu",
                )
                .expect("catalogued"),
            ]
        }
        fn cadence(&self) -> Cadence {
            Cadence::FAST_1S
        }
        fn sample(&mut self, _: &TickCtx, out: &mut FrameWriter) -> Result<(), ProviderError> {
            let v = GARBAGE[self.n % GARBAGE.len()];
            self.n += 1;
            out.put(0, v);
            out.put(1, v);
            Ok(())
        }
    }

    /// DEC-125 (BC-551), fault battery "garbage values": a provider reading absurd values keeps its series, each
    /// value kept and flagged IMPLAUSIBLE (no value for NaN and infinities), stays Ok, and every other source
    /// samples as before.
    #[test]
    fn a_provider_reading_absurd_values_keeps_its_series_flagged_and_others_are_unaffected() {
        let clock = Arc::new(ManualClock::new(at(400_000)));
        let ticker = Arc::new(ManualTicker::new(Arc::clone(&clock)));
        let h = Harness::start_boxed(
            vec![Box::new(Garbage { n: 0 }), Box::new(ticking("b", 1))],
            ticker,
            RuntimeConfig::default(),
            false,
        );
        let implausible = SampleFlags::IMPLAUSIBLE;
        let mut got = Vec::new();
        for k in 0..GARBAGE.len() {
            h.advance(1, if k == 0 { 600_000 } else { S });
            let f = h.frame();
            got.push(f.samples.iter().map(|(_, s)| *s).collect::<Vec<_>>());
        }
        let s = |value: Option<f64>, flags: SampleFlags| Sample { value, flags };
        let b = |k: i64| s(Some(k as f64), SampleFlags::NONE);
        assert_eq!(
            got,
            [
                vec![
                    s(Some(6553.5), implausible),
                    s(Some(6553.5), implausible),
                    b(1)
                ],
                vec![s(None, implausible), s(None, implausible), b(2)],
                vec![
                    s(Some(-1e300), implausible),
                    s(Some(-1e300), implausible),
                    b(3)
                ],
                vec![s(None, implausible), s(None, implausible), b(4)],
                vec![
                    s(Some(40.0), SampleFlags::NONE),
                    s(Some(40.0), implausible),
                    b(5)
                ],
            ]
        );
        let stopped = h.stop();
        assert!(stopped.statuses.iter().all(|s| s.status.is_ok()));
    }

    /// Process rows written by a provider reach the sink just before the frame of their tick; a provider
    /// without rows changes nothing.
    #[test]
    fn process_rows_reach_the_sink_before_the_frame_of_their_tick() {
        let rows = script(
            "p",
            1,
            Box::new(move |ctx, out| {
                out.put(0, 1.0);
                let second = (ctx.tick.micros() - T0) / S;
                let row = perfy_model::process::ProcessRow {
                    pid: 4,
                    create_time: 1,
                    parent_pid: 0,
                    image: Arc::from("System"),
                    cpu_time: Some(second),
                    working_set: 1,
                    private_bytes: 1,
                    io_read_bytes: None,
                    io_write_bytes: None,
                    threads: 1,
                    max_thread_busy: None,
                    busiest_thread_id: None,
                    saturated_threads: 0,
                    gpu: None,
                    session: None,
                    in_run: false,
                    run_render: false,
                };
                out.put_processes(perfy_model::process::ProcessTick {
                    rows: vec![row; usize::try_from(second).unwrap_or(0)],
                    other: perfy_model::process::OtherBucket::default(),
                    foreground: None,
                });
                Ok(())
            }),
        );
        let h = Harness::start(vec![rows, ticking("b", 1)]);
        h.advance(1, 600_000);
        h.frame();
        h.advance(1, S);
        h.frame();
        let stopped = h.stop();
        assert_eq!(
            stopped.sink.trace,
            [
                "processes 1.0 group 1 rows 1",
                "frame 1.0",
                "processes 2.0 group 1 rows 1",
                "frame 2.0"
            ],
            "the repeated instance of tick 2 is dropped by the bound"
        );
        assert_eq!(stopped.stats.assembler.process_sections, 2);
        assert_eq!(stopped.stats.assembler.truncated_process_rows, 1);
    }

    fn slow(source: &'static str) -> Script {
        Script {
            cadence: Cadence {
                period_us: 30 * S,
                lane: Lane::Slow,
            },
            ..ticking(source, 1)
        }
    }

    /// Drains frames until the one of `tick` (frames of other groups may come first).
    fn frame_at(h: &Harness, tick: i64) {
        while h.frame().tick != at(tick) {}
    }

    fn steps(stopped: &Stopped<ChannelSink>) -> Vec<String> {
        stopped
            .sink
            .trace
            .iter()
            .filter(|t| t.starts_with("step"))
            .cloned()
            .collect()
    }

    /// A forward wall-clock step reaches the sink once, before the frame of the next tick, although the slow
    /// lane detects it too.
    #[test]
    fn a_clock_step_is_reported_to_the_sink_once() {
        let h = Harness::start(vec![ticking("a", 1), slow("s")]);
        h.advance(2, 600_000);
        frame_at(&h, S);
        // Both lanes observe the clock at 30 s, so both detect the step.
        h.advance(2, 29 * S);
        frame_at(&h, 30 * S);
        h.ticker.clock().step_utc_micros(60 * S);
        h.advance(2, 0);
        frame_at(&h, 90 * S);
        h.advance(2, 30 * S);
        frame_at(&h, 120 * S);
        let stopped = h.stop();
        assert_eq!(steps(&stopped), ["step 90.0 by 60000000"]);
        assert_eq!(stopped.stats.time_steps, 1);
        let trace = &stopped.sink.trace;
        // The fast lane sends the step before its report, so the fast group's frame of 90 s follows it (the
        // slow group's frame may come before).
        let at_step = trace.iter().position(|t| t.starts_with("step"));
        let last_frame = trace.iter().rposition(|t| t == "frame 90.0");
        assert!(at_step < last_frame, "{trace:?}");
    }

    /// Without a fast lane, the first slow lane that sees a step reports it and the others do not.
    #[test]
    fn without_a_fast_lane_a_step_seen_by_several_slow_lanes_is_reported_once() {
        let h = Harness::start(vec![slow("s"), slow("t")]);
        h.advance(2, 29_600_000);
        frame_at(&h, 30 * S);
        h.ticker.clock().step_utc_micros(3600 * S);
        h.advance(2, 0);
        frame_at(&h, 3630 * S);
        h.ticker.clock().step_utc_micros(7200 * S);
        h.advance(2, 0);
        frame_at(&h, 10_830 * S);
        let stopped = h.stop();
        assert_eq!(
            steps(&stopped),
            ["step 3630.0 by 3600000000", "step 10830.0 by 7200000000"],
            "one record per step"
        );
    }

    #[test]
    fn missed_ticks_are_skipped_not_replayed() {
        let h = Harness::start(vec![ticking("a", 1)]);
        h.advance(1, 600_000);
        assert_eq!(h.frame().tick, at(S));
        h.advance(1, 3_250_000);
        let f = h.frame();
        assert_eq!(f.tick, at(4 * S));
        assert_eq!(f.samples[0].1.value, Some(4.0));
        h.advance(1, 750_000);
        assert_eq!(h.frame().tick, at(5 * S));
        assert_eq!(h.stop().stats.skipped_ticks, 2);
    }

    #[test]
    fn values_produced_after_the_grace_are_late() {
        let clock = Arc::new(ManualClock::new(at(400_000)));
        let ticker = Arc::new(ManualTicker::new(Arc::clone(&clock)));
        let slow_ticker = Arc::clone(&ticker);
        let a = script(
            "a",
            1,
            Box::new(move |_, out| {
                slow_ticker.advance_micros(350_000);
                out.put(0, 1.0);
                Ok(())
            }),
        );
        let h = Harness::start_with(vec![a], ticker);
        h.advance(1, 600_000);
        let f = h.frame();
        assert_eq!(f.samples[0].1.flags, SampleFlags::LATE);
        let stopped = h.stop();
        assert_eq!(stopped.statuses[0].late_calls, 1);
        assert_eq!(stopped.statuses[0].last_duration_us, 350_000);
        assert_eq!(stopped.statuses[0].over_budget, 1);
    }

    #[test]
    fn a_read_that_starts_more_than_250_ms_after_the_tick_is_late() {
        let clock = Arc::new(ManualClock::new(at(400_000)));
        let ticker = Arc::new(ManualTicker::new(Arc::clone(&clock)));
        let slow_ticker = Arc::clone(&ticker);
        // a takes 260 ms; b, called after it on the same lane, starts reading 260 ms after the tick and ends
        // within the 300 ms grace.
        let a = script(
            "a",
            1,
            Box::new(move |_, out| {
                slow_ticker.advance_micros(260_000);
                out.put(0, 1.0);
                Ok(())
            }),
        );
        let h = Harness::start_with(vec![a, ticking("b", 1)], ticker);
        h.advance(1, 600_000);
        let f = h.frame();
        let flags: Vec<SampleFlags> = f.samples.iter().map(|s| s.1.flags).collect();
        assert_eq!(flags, [SampleFlags::NONE, SampleFlags::LATE]);
        assert_eq!(h.stop().statuses[1].late_calls, 1);
    }

    /// With restarts disabled, a panicking provider is called again only after `panic_forget_us` (BC-682; the
    /// fault battery covers restarts); meanwhile its series carry SOURCE_ERROR.
    #[test]
    fn a_panicking_provider_is_contained_and_called_again_only_after_the_quiet_window() {
        let calls = Arc::new(AtomicUsize::new(0));
        let counter = Arc::clone(&calls);
        let p = script(
            "p",
            1,
            Box::new(move |_, _| {
                counter.fetch_add(1, Ordering::SeqCst);
                panic!("provider bug");
            }),
        );
        let clock = Arc::new(ManualClock::new(at(400_000)));
        let ticker = Arc::new(ManualTicker::new(clock));
        let config = RuntimeConfig {
            max_provider_restarts: 0,
            ..RuntimeConfig::default()
        };
        let h = Harness::start_config(vec![ticking("a", 1), p], ticker, config);
        h.advance(1, 600_000);
        assert_eq!(ids(&h.frame()), [1, 2]);
        h.advance(1, S);
        assert_eq!(ids(&h.frame()), [1, 2]);
        let stopped = h.stop();
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        assert_eq!(
            stopped.statuses[1].status,
            SourceStatus::Unavailable {
                reason: ReasonCode::Panicked,
                detail: "panicked in sample: provider bug; tried again in 600 s".into()
            }
        );
        assert!(stopped.statuses[0].status.is_ok());
    }

    #[test]
    fn transient_errors_give_source_error_samples_and_unavailable_providers_stop_being_called() {
        let mut first = true;
        let t = script(
            "t",
            1,
            Box::new(move |_, out| {
                if std::mem::take(&mut first) {
                    return Err(ProviderError::Transient("busy".into()));
                }
                out.put(0, 5.0);
                Ok(())
            }),
        );
        let calls = Arc::new(AtomicUsize::new(0));
        let counter = Arc::clone(&calls);
        let u = script(
            "u",
            1,
            Box::new(move |_, _| {
                counter.fetch_add(1, Ordering::SeqCst);
                Err(ProviderError::Unavailable {
                    reason: ReasonCode::NotPresent,
                    detail: "no device".into(),
                })
            }),
        );
        let h = Harness::start(vec![t, u]);
        h.advance(1, 600_000);
        assert_eq!(
            h.frame().samples,
            [(
                SeriesId(1),
                Sample {
                    value: None,
                    flags: SampleFlags::SOURCE_ERROR
                }
            )]
        );
        h.advance(1, S);
        assert_eq!(h.frame().samples[0].1.value, Some(5.0));
        let stopped = h.stop();
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        assert!(stopped.statuses[0].status.is_ok());
        assert_eq!(stopped.statuses[0].transient_errors, 1);
        assert_eq!(
            stopped.statuses[1].status.reason(),
            Some(ReasonCode::NotPresent)
        );
    }

    /// A provider whose first call blocks until released; `entered` signals the call.
    fn hanging(source: &'static str) -> (Script, Receiver<()>, Sender<()>) {
        let (entered_tx, entered) = mpsc::channel::<()>();
        let (release, release_rx) = mpsc::channel::<()>();
        let hung = script(
            source,
            1,
            Box::new(move |_, _| {
                let _ = entered_tx.send(());
                let _ = release_rx.recv();
                Ok(())
            }),
        );
        (hung, entered, release)
    }

    /// No lane becomes idle within a short real-time wait (the supervisor polls every 20 ms).
    fn no_lane_idle(h: &Harness) -> bool {
        !h.ticker.wait_for_idle(1, Duration::from_millis(300))
    }

    /// Waits (real time) until the supervisor has taken provider `index`'s report of `tick`: its published status
    /// names that tick or a later one (the supervisor publishes the statuses after each look).
    fn wait_reported(h: &Harness, index: usize, tick: Timestamp) {
        let start = Instant::now();
        while h.handle.statuses().get(index).and_then(|s| s.last_tick) < Some(tick) {
            assert!(start.elapsed() < WAIT, "no report of {tick:?} from {index}");
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    #[test]
    fn a_hung_provider_is_abandoned_and_the_fast_lane_restarts_without_it_after_a_backoff() {
        let (hung, entered, release) = hanging("h");
        let h = Harness::start(vec![ticking("a", 1), hung]);
        h.advance(1, 600_000);
        entered.recv_timeout(WAIT).expect("the hung call started");
        h.ticker.advance_micros(2_100_000);
        h.wait_for_log("fast lane abandoned", 1);
        let f = h.frame();
        assert_eq!((f.tick, ids(&f)), (at(S), vec![1]));
        // Abandoned at 3.1 s; the first restart waits 1 s.
        h.ticker.advance_micros(500_000);
        assert!(no_lane_idle(&h), "restarted before the backoff");
        h.ticker.advance_micros(500_000);
        // The restarted lane resumes on the next whole second.
        h.advance(1, 900_000);
        let f = h.frame();
        assert_eq!((f.tick, ids(&f)), (at(5 * S), vec![1]));
        release.send(()).expect("release");
        let stopped = h.stop();
        assert_eq!(stopped.stats.abandoned_threads, 1);
        assert_eq!(stopped.stats.fast_lane_restarts, 1);
        assert_eq!(stopped.statuses[1].status.reason(), Some(ReasonCode::Hung));
        assert!(stopped.statuses[0].status.is_ok());
        let logs = lock(&stopped.sink.logs);
        assert!(logs.iter().any(|l| l.contains("restarted")), "{logs:?}");
    }

    #[test]
    fn the_restart_backoff_doubles_with_each_restart_up_to_the_cap() {
        let c = RuntimeConfig::default();
        let delays: Vec<i64> = (0..7).map(|n| c.restart_backoff(n)).collect();
        assert_eq!(
            delays,
            [1, 2, 4, 8, 16, 30, 30].map(|s| s * S),
            "1 s, 2 s, 4 s ... capped at 30 s"
        );
        assert_eq!(c.restart_backoff(u32::MAX), 30 * S);
    }

    #[test]
    fn a_second_hang_waits_twice_as_long_before_the_next_restart() {
        let (h1, entered1, release1) = hanging("h");
        let (h2, entered2, release2) = hanging("i");
        let h = Harness::start(vec![ticking("a", 1), h1, h2]);
        h.advance(1, 600_000);
        entered1.recv_timeout(WAIT).expect("h hangs at 1 s");
        h.ticker.advance_micros(2_100_000);
        h.wait_for_log("fast lane abandoned", 1);
        assert_eq!(h.frame().tick, at(S));
        h.ticker.advance_micros(1_000_000);
        // Restart 1 at 4.1 s; the next tick, 5 s, hangs in i.
        h.advance(1, 900_000);
        entered2.recv_timeout(WAIT).expect("i hangs at 5 s");
        // BC-3462: a's report of 5 s is sent before i's call, and the supervisor takes it at a look of its own. A
        // look that reads the clock moved below before it takes the report judges i hung first: i has then left the
        // group when the frame closes, and gets no STALE sample.
        wait_reported(&h, 0, at(5 * S));
        h.ticker.advance_micros(2_100_000);
        h.wait_for_log("fast lane abandoned", 2);
        let f = h.frame();
        // The frame closes at its deadline, before the hang is detected: i, never heard, is STALE.
        assert_eq!((f.tick, ids(&f)), (at(5 * S), vec![1, 3]));
        assert_eq!(f.samples[1].1.flags, SampleFlags::STALE);
        // Abandoned at 7.1 s: restart 2 waits 2 s.
        h.ticker.advance_micros(1_000_000);
        assert!(no_lane_idle(&h), "restarted after 1 s");
        h.ticker.advance_micros(1_000_000);
        h.advance(1, 900_000);
        let f = h.frame();
        assert_eq!((f.tick, ids(&f)), (at(10 * S), vec![1]));
        release1.send(()).expect("release");
        release2.send(()).expect("release");
        let stopped = h.stop();
        assert_eq!(stopped.stats.abandoned_threads, 2);
        assert_eq!(stopped.stats.fast_lane_restarts, 2);
    }

    #[test]
    fn stop_abandons_a_lane_stuck_in_a_call_after_the_stop_timeout() {
        let (mut stuck, entered, release) = hanging("s");
        stuck.cadence = Cadence {
            period_us: 30 * S,
            lane: Lane::Slow,
        };
        let clock = Arc::new(ManualClock::new(at(400_000)));
        let ticker = Arc::new(ManualTicker::new(clock));
        let config = RuntimeConfig {
            stop_timeout: Duration::from_millis(100),
            ..RuntimeConfig::default()
        };
        let h = Harness::start_config(vec![ticking("a", 1), stuck], ticker, config);
        h.advance(2, 29_600_000);
        entered.recv_timeout(WAIT).expect("the slow call started");
        let started = Instant::now();
        let stopped = h.stop();
        assert!(
            started.elapsed() < Duration::from_secs(10),
            "{:?}",
            started.elapsed()
        );
        assert_eq!(
            (
                stopped.stats.abandoned_at_stop,
                stopped.stats.abandoned_threads
            ),
            (1, 1)
        );
        let logs = lock(&stopped.sink.logs);
        assert!(
            logs.iter()
                .any(|l| l.contains("abandoned after 100 ms in a call to s")),
            "{logs:?}"
        );
        drop(logs);
        release.send(()).expect("release");
    }

    #[test]
    fn a_suspend_flushes_the_pending_frames_and_the_sink_and_no_tick_runs_until_resume() {
        // b runs on a lane of its own in a's group: its blocked call keeps the 1 s frame pending.
        let (mut b, entered, release) = hanging("b");
        b.cadence = Cadence {
            period_us: S,
            lane: Lane::Slow,
        };
        let a = ticking("a", 1);
        let a_events = Arc::clone(&a.events);
        let h = Harness::start(vec![a, b]);
        h.advance(2, 600_000);
        entered.recv_timeout(WAIT).expect("b is in its call");
        // BC-3462: that b is in its call says nothing of the fast lane. A lane that reads the Suspend before it
        // samples skips tick 1, and a report of 1 s that the supervisor takes after the Suspend's flush is not in
        // it. Once the fast lane waits for 2 s, a's report is in the queue, which the Suspend takes before it flushes.
        assert!(h.ticker.wait_for_idle(1, WAIT), "a reported 1 s");
        let events = h.handle.events();
        assert!(
            events.send_and_wait(RuntimeEvent::Suspend, WAIT),
            "acknowledged"
        );
        let f = h.frame();
        assert_eq!((f.tick, ids(&f)), (at(S), vec![1]));
        drop(release);
        // One hour of sleep; the lanes wake up before the Resume notification arrives.
        h.advance(2, 3_600 * S);
        assert!(h.ticker.wait_for_idle(2, WAIT), "the lanes saw the Suspend");
        assert!(events.send_and_wait(RuntimeEvent::Resume, WAIT));
        h.advance(2, S);
        let f = h.frame();
        // b writes no value once released.
        assert_eq!((f.tick, ids(&f)), (at(3_602 * S), vec![1]));
        assert!(h.frames.try_recv().is_err(), "no frame during the sleep");
        let stopped = h.stop();
        assert_eq!(
            stopped.sink.trace,
            [
                "frame 1.0",
                "suspended 1.0",
                "flush",
                "resumed 3601.0 since 1.0 assumed false",
                "frame 3602.0"
            ]
        );
        assert_eq!(
            *lock(&a_events),
            [RuntimeEvent::Suspend, RuntimeEvent::Resume]
        );
        let s = stopped.stats;
        assert_eq!(
            (
                s.suspends,
                s.resumes,
                s.skipped_ticks,
                s.assembler.dropped_reports
            ),
            (1, 1, 0, 1),
            "the ticks of the sleep are not skipped ticks; b's report for 1 s came too late"
        );
    }

    #[test]
    fn a_resume_is_assumed_after_the_suspend_timeout() {
        let a = ticking("a", 1);
        let a_events = Arc::clone(&a.events);
        let clock = Arc::new(ManualClock::new(at(400_000)));
        let ticker = Arc::new(ManualTicker::new(clock));
        let config = RuntimeConfig {
            suspend_timeout_us: 5 * S,
            ..RuntimeConfig::default()
        };
        let h = Harness::start_config(vec![a], ticker, config);
        h.advance(1, 600_000);
        assert_eq!(h.frame().tick, at(S));
        let events = h.handle.events();
        assert!(events.send_and_wait(RuntimeEvent::Suspend, WAIT));
        // A one-hour sleep counts as at most 1 s of awake time. Half-second offsets keep the lane's wake-ups
        // off the ticks, so that it resumes at the same tick whether it sees the Resume early or late.
        h.advance(1, 3_600 * S + 500_000);
        assert!(events.send_and_wait(RuntimeEvent::ConfigChanged, WAIT));
        for _ in 0..4 {
            h.advance(1, S);
            // A handled event: the supervisor has counted this second.
            assert!(events.send_and_wait(RuntimeEvent::ConfigChanged, WAIT));
        }
        // 5 s of awake time at 3605.5 s; 6 s at 3606.5 s: the Resume is sent, the lane runs 3607 s.
        h.advance(1, S);
        assert!(events.send_and_wait(RuntimeEvent::ConfigChanged, WAIT));
        h.advance(1, 500_000);
        assert_eq!(h.frame().tick, at(3_607 * S));
        let stopped = h.stop();
        let lifecycle: Vec<RuntimeEvent> = lock(&a_events)
            .iter()
            .copied()
            .filter(|e| *e != RuntimeEvent::ConfigChanged)
            .collect();
        assert_eq!(lifecycle, [RuntimeEvent::Suspend, RuntimeEvent::Resume]);
        assert_eq!(
            (stopped.stats.resumes, stopped.stats.assumed_resumes),
            (1, 1)
        );
        assert!(
            stopped
                .sink
                .trace
                .iter()
                .any(|t| t.ends_with("since 1.0 assumed true")),
            "{:?}",
            stopped.sink.trace
        );
    }

    #[test]
    fn a_call_in_progress_across_the_sleep_is_not_a_hang() {
        let (hung, entered, release) = hanging("h");
        let h = Harness::start(vec![hung]);
        h.advance(1, 600_000);
        entered.recv_timeout(WAIT).expect("in the call");
        let events = h.handle.events();
        assert!(events.send_and_wait(RuntimeEvent::Suspend, WAIT));
        h.ticker.advance_micros(3_600 * S);
        // Two handled events: the supervisor ran its watchdog in between.
        assert!(events.send_and_wait(RuntimeEvent::ConfigChanged, WAIT));
        assert!(events.send_and_wait(RuntimeEvent::Resume, WAIT));
        assert!(events.send_and_wait(RuntimeEvent::ConfigChanged, WAIT));
        drop(release);
        let stopped = h.stop();
        assert_eq!(stopped.stats.abandoned_threads, 0);
        assert!(stopped.statuses[0].status.is_ok());
    }

    /// A provider whose series list changes with the devices: `describe()` reads `metrics`.
    struct Changing {
        metrics: Arc<Mutex<Vec<&'static str>>>,
        panic_on_describe: Arc<AtomicBool>,
        /// Reported once by `description_changed` when set.
        changed: Arc<AtomicBool>,
    }

    impl Provider for Changing {
        fn source(&self) -> &str {
            "c"
        }
        fn describe(&self) -> Vec<SeriesDesc> {
            assert!(
                !self.panic_on_describe.load(Ordering::SeqCst),
                "describe failed"
            );
            lock(&self.metrics)
                .iter()
                .map(|m| desc(m, "fake"))
                .collect()
        }
        fn cadence(&self) -> Cadence {
            Cadence::FAST_1S
        }
        fn sample(&mut self, _: &TickCtx, out: &mut FrameWriter) -> Result<(), ProviderError> {
            for i in 0..lock(&self.metrics).len() {
                out.put(i, (i + 1) as f64);
            }
            Ok(())
        }
        fn description_changed(&mut self) -> bool {
            self.changed.swap(false, Ordering::SeqCst)
        }
    }

    /// Starts `c` (series ids from 1) and `b` (one series, `m.b0`).
    fn changing(
        metrics: &[&'static str],
        refuse: bool,
    ) -> (Harness, Arc<Mutex<Vec<&'static str>>>) {
        let (h, shared, _) = changing_flagged(metrics, refuse);
        (h, shared)
    }

    /// [`changing`] with the flag `c` reports through `description_changed`.
    fn changing_flagged(
        metrics: &[&'static str],
        refuse: bool,
    ) -> (Harness, Arc<Mutex<Vec<&'static str>>>, Arc<AtomicBool>) {
        let shared = Arc::new(Mutex::new(metrics.to_vec()));
        let changed = Arc::new(AtomicBool::new(false));
        let c = Changing {
            metrics: Arc::clone(&shared),
            panic_on_describe: Arc::default(),
            changed: Arc::clone(&changed),
        };
        let clock = Arc::new(ManualClock::new(at(400_000)));
        let ticker = Arc::new(ManualTicker::new(clock));
        let providers: Vec<Box<dyn Provider>> = vec![Box::new(c), Box::new(ticking("b", 1))];
        let h = Harness::start_boxed(providers, ticker, RuntimeConfig::default(), refuse);
        (h, shared, changed)
    }

    fn values(frame: &GroupFrame) -> Vec<(u32, Option<f64>)> {
        frame
            .samples
            .iter()
            .map(|(id, s)| (id.0, s.value))
            .collect()
    }

    #[test]
    fn a_device_change_registers_new_series_and_stops_writing_removed_ones() {
        let (h, metrics) = changing(&["m.c0"], false);
        h.advance(1, 600_000);
        assert_eq!(ids(&h.frame()), [1, 2]);
        lock(&metrics).push("m.c1");
        h.handle.broadcast(RuntimeEvent::DeviceChange);
        h.advance(1, S);
        assert_eq!(
            values(&h.frame()),
            [(1, Some(1.0)), (2, Some(2.0)), (3, Some(2.0))],
            "the new series is registered before its first frame"
        );
        lock(&metrics).remove(0);
        h.handle.broadcast(RuntimeEvent::ConfigChanged);
        h.advance(1, S);
        assert_eq!(
            values(&h.frame()),
            [(2, Some(3.0)), (3, Some(1.0))],
            "m.c1 keeps id 3 at its new local index; m.c0 is no longer written"
        );
        let stopped = h.stop();
        let registered: Vec<&String> = stopped
            .sink
            .trace
            .iter()
            .filter(|t| t.starts_with("register"))
            .collect();
        assert_eq!(registered, ["register m.c1"]);
        assert_eq!(stopped.stats.redescribed, 2);
        assert_eq!(stopped.statuses[0].series, 1);
    }

    /// A provider that reports its own description change (an agent's new declaration, M4a) is described again
    /// before its next tick, without any lifecycle event; other providers are not.
    #[test]
    fn a_provider_reported_change_registers_its_new_series() {
        let (h, metrics, changed) = changing_flagged(&["m.c0"], false);
        h.advance(1, 600_000);
        assert_eq!(ids(&h.frame()), [1, 2]);
        lock(&metrics).push("m.c1");
        h.advance(1, S);
        assert_eq!(ids(&h.frame()), [1, 2], "not reported: not described again");
        changed.store(true, Ordering::SeqCst);
        h.advance(1, S);
        // Series 2 is `b`, which writes the tick's second.
        assert_eq!(
            values(&h.frame()),
            [(1, Some(1.0)), (2, Some(3.0)), (3, Some(2.0))]
        );
        assert!(!changed.load(Ordering::SeqCst), "the report was taken");
        assert_eq!(h.stop().stats.redescribed, 1);
    }

    #[test]
    fn an_unchanged_description_changes_nothing() {
        let (h, _) = changing(&["m.c0"], false);
        h.handle.broadcast(RuntimeEvent::DeviceChange);
        h.advance(1, 600_000);
        assert_eq!(ids(&h.frame()), [1, 2]);
        assert_eq!(h.stop().stats.redescribed, 0);
    }

    #[test]
    fn new_series_the_host_cannot_register_or_already_written_elsewhere_are_left_out() {
        let (h, metrics) = changing(&["m.c0"], true);
        h.advance(1, 600_000);
        h.frame();
        lock(&metrics).push("m.c1");
        h.handle.broadcast(RuntimeEvent::DeviceChange);
        h.advance(1, S);
        assert_eq!(ids(&h.frame()), [1, 2]);
        let stopped = h.stop();
        let logs = lock(&stopped.sink.logs);
        assert!(
            logs.iter()
                .any(|l| l.contains("c: series not recorded: m.c1: read-only")),
            "{logs:?}"
        );
        drop(logs);

        let (h, metrics) = changing(&["m.c0"], false);
        h.advance(1, 600_000);
        h.frame();
        // b already writes m.b0 (id 2).
        lock(&metrics).push("m.b0");
        h.handle.broadcast(RuntimeEvent::DeviceChange);
        h.advance(1, S);
        assert_eq!(values(&h.frame()), [(1, Some(1.0)), (2, Some(2.0))]);
        let stopped = h.stop();
        assert_eq!(stopped.statuses[0].series, 1, "c does not write m.b0");
        assert!(
            lock(&stopped.sink.logs)
                .iter()
                .any(|l| l.contains("already written by another provider"))
        );
    }

    #[test]
    fn a_describe_that_panics_after_a_device_change_makes_the_provider_wait_for_the_quiet_window() {
        let shared = Arc::new(Mutex::new(vec!["m.c0"]));
        let panic_on_describe = Arc::new(AtomicBool::new(false));
        let c = Changing {
            metrics: Arc::clone(&shared),
            panic_on_describe: Arc::clone(&panic_on_describe),
            changed: Arc::default(),
        };
        let clock = Arc::new(ManualClock::new(at(400_000)));
        let ticker = Arc::new(ManualTicker::new(clock));
        let config = RuntimeConfig {
            max_provider_restarts: 0,
            ..RuntimeConfig::default()
        };
        let h = Harness::start_boxed(vec![Box::new(c)], ticker, config, false);
        h.advance(1, 600_000);
        h.frame();
        panic_on_describe.store(true, Ordering::SeqCst);
        h.handle.broadcast(RuntimeEvent::DeviceChange);
        // The lane's only provider waits for its retry (BC-682) and reports so on its tick.
        h.advance(1, S);
        h.wait_for_log("panicked in describe", 1);
        let stopped = h.stop();
        assert_eq!(
            stopped.statuses[0].status,
            SourceStatus::Unavailable {
                reason: ReasonCode::Panicked,
                detail: "panicked in describe: describe failed; tried again in 600 s".into()
            }
        );
    }

    #[test]
    fn guards_are_dropped_when_the_runtime_stops() {
        let mut h = Harness::start(vec![ticking("a", 1)]);
        let guard = Arc::new(());
        h.handle.keep_alive(Box::new(Arc::clone(&guard)));
        assert_eq!(Arc::strong_count(&guard), 2);
        h.stop();
        assert_eq!(Arc::strong_count(&guard), 1);
    }

    #[test]
    fn send_and_wait_returns_false_once_the_runtime_has_stopped() {
        let h = Harness::start(vec![ticking("a", 1)]);
        let events = h.handle.events();
        h.stop();
        assert!(!events.send_and_wait(RuntimeEvent::Suspend, WAIT));
    }

    #[test]
    fn a_slow_provider_runs_on_its_own_lane_at_its_period_in_its_own_group() {
        let mut slow = ticking("s", 1);
        slow.cadence = Cadence {
            period_us: 30 * S,
            lane: Lane::Slow,
        };
        let h = Harness::start(vec![ticking("a", 1), slow]);
        h.advance(2, 29_600_000);
        let mut frames = [h.frame(), h.frame()];
        frames.sort_by_key(|f| f.group);
        assert_eq!(
            frames.map(|f| (f.group, f.tick, ids(&f))),
            [
                (GroupId(1), at(30 * S), vec![1]),
                (GroupId(2), at(30 * S), vec![2]),
            ]
        );
        h.advance(2, S);
        assert_eq!(h.frame().group, GroupId(1), "the slow lane waits for 60 s");
        h.stop();
    }

    fn one_second_slow(source: &'static str, step: Step) -> Script {
        let mut p = script(source, 1, step);
        p.cadence = Cadence {
            period_us: S,
            lane: Lane::Slow,
        };
        p
    }

    /// A 1 s provider on a slow lane (EMI, whose reads stall for up to 200 ms under load) runs on its own
    /// thread, joins the fast providers in group 1, and is flagged LATE only when it ends after the grace.
    #[test]
    fn a_one_second_slow_lane_provider_has_its_own_thread_and_shares_group_1() {
        let clock = Arc::new(ManualClock::new(at(400_000)));
        let ticker = Arc::new(ManualTicker::new(Arc::clone(&clock)));
        let in_call = Arc::clone(&ticker);
        let threads = Arc::new(Mutex::new(Vec::new()));
        let names = Arc::clone(&threads);
        let mut first = true;
        let p = one_second_slow(
            "p",
            Box::new(move |_, out| {
                lock(&names).push(std::thread::current().name().map(str::to_owned));
                if std::mem::take(&mut first) {
                    in_call.advance_micros(350_000);
                }
                out.put(0, 7.0);
                Ok(())
            }),
        );
        let h = Harness::start_with(vec![ticking("a", 1), p], ticker);
        h.advance(2, 600_000);
        let f = h.frame();
        assert_eq!((f.group, f.tick, ids(&f)), (GroupId(1), at(S), vec![1, 2]));
        assert_eq!(
            f.samples[1].1,
            Sample {
                value: Some(7.0),
                flags: SampleFlags::LATE
            }
        );
        h.advance(2, 650_000);
        let f = h.frame();
        assert_eq!((f.tick, ids(&f)), (at(2 * S), vec![1, 2]));
        assert_eq!(f.samples[1].1.flags, SampleFlags::NONE);
        let stopped = h.stop();
        assert_eq!(stopped.statuses[1].group, Some(GroupId(1)));
        assert_eq!(stopped.statuses[1].late_calls, 1);
        assert_eq!(
            stopped.statuses[1].over_budget, 0,
            "the soft budget is the 1 s period"
        );
        assert_eq!(
            *lock(&threads),
            [
                Some("perfy-slow-p".to_owned()),
                Some("perfy-slow-p".to_owned())
            ]
        );
    }

    /// Regression: a 1 s slow-lane provider used the 60 s slow-lane hard limit, so a hung EMI read would have
    /// gone unnoticed for a minute. Its limit is twice its period (2 s), and the fast lane is not restarted.
    #[test]
    fn a_hung_one_second_slow_lane_provider_is_abandoned_after_two_seconds() {
        let (entered_tx, entered) = mpsc::channel::<()>();
        let (release, release_rx) = mpsc::channel::<()>();
        let hung = one_second_slow(
            "h",
            Box::new(move |_, _| {
                let _ = entered_tx.send(());
                let _ = release_rx.recv();
                Ok(())
            }),
        );
        let h = Harness::start(vec![ticking("a", 1), hung]);
        h.advance(2, 600_000);
        entered.recv_timeout(WAIT).expect("the hung call started");
        h.advance(1, 2_100_000);
        let f = h.frame();
        assert_eq!((f.tick, ids(&f)), (at(S), vec![1]));
        assert_eq!(h.frame().tick, at(3 * S));
        release.send(()).expect("release");
        let stopped = h.stop();
        assert_eq!(stopped.statuses[1].status.reason(), Some(ReasonCode::Hung));
        assert_eq!(stopped.stats.abandoned_threads, 1);
        assert_eq!(stopped.stats.fast_lane_restarts, 0);
        assert!(stopped.statuses[0].status.is_ok());
    }

    #[test]
    fn hard_limits_follow_the_lane_and_period() {
        let c = RuntimeConfig::default();
        assert_eq!(c.hard_limit_us(Lane::Fast, S), 2 * S);
        assert_eq!(c.hard_limit_us(Lane::Slow, S), 2 * S);
        assert_eq!(c.hard_limit_us(Lane::Slow, 10 * S), 20 * S);
        assert_eq!(c.hard_limit_us(Lane::Slow, 30 * S), 60 * S);
        assert_eq!(c.hard_limit_us(Lane::Slow, 3_600 * S), 60 * S);
    }

    #[test]
    fn broadcast_events_reach_the_providers_before_the_next_tick() {
        let a = ticking("a", 1);
        let events = Arc::clone(&a.events);
        let h = Harness::start(vec![a]);
        h.handle.broadcast(RuntimeEvent::DeviceChange);
        h.advance(1, 600_000);
        h.frame();
        assert_eq!(*lock(&events), [RuntimeEvent::DeviceChange]);
        h.stop();
    }
}
