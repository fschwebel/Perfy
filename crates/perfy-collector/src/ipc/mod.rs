//! The UI pipe server (ipc.md §3, §5, §6): the console host's `--pipe <name>` serves the UI message set on
//! `\\.\pipe\<name>` (a `perfy-dev-<pid>-<random>` or `perfy-test-<uuid>` name, owner and full control the
//! current user, client rights for SYSTEM); the installed service serves `\\.\pipe\Perfy.Ui.v1` (owner and full
//! control `NT SERVICE\Perfy`, client rights for SYSTEM, Administrators and each reader; [`PipeSpec`]).
//!
//! - [`perfy_ipc::server::Listener`] keeps a listening instance at all times and stops on a squatter;
//!   [`IpcServer::fatal`] reports it and the host exits.
//! - Each connection runs [`session::serve`]: `Hello` within 2 s with an exact version and build, the caller
//!   identified by its token (never by message fields), at most 4 connections per caller SID, disconnect
//!   after 10 minutes without a request (a live subscription counts as activity), requests answered in order,
//!   above normal priority within the connection's request budget and at normal beyond it ([`budget`], T3-F02).
//! - Store reads run on the [`pool::QueryPool`] with a timeout; `Subscribe` reads the [`ring::LiveRing`]
//!   that the runtime's sink feeds. A connection's `QuerySeries` requests keep the decoded sealed blocks of each
//!   series' last read of sealed blocks for the next one ([`kept_reads`], item 506: at most 16 MiB, one connection
//!   at a time, dropped 60 s after the last `QuerySeries` that read sealed blocks, when a request leaves them empty
//!   and when the connection ends).
//! - Protocol 3: `Processes` reads the latest process rows the runtime's sink left in the ring; `Timeline`,
//!   `Explain` ([`timeline_wire`], at most one `Explain` per caller SID at a time), `Health` and
//!   `QuerySeriesMeans` read the store on the query pool.
//! - Protocol 4: `Sessions` ([`sessions_wire`]) reads the workload sessions and events of up to 31 days on the
//!   query pool, as one of the caller's costly store reads.
//! - Protocol 5: `AdviceStatus` returns the last Advice evaluation's part times from memory ([`advice_bg`]).
//! - Protocol 6: `QuerySeriesCoverage` reads as `QuerySeriesMeans` and adds each series' sampling period and each
//!   column's sample count (POWER-COVERAGE).
//! - `Annotate` and `Mark` (v2, the only writes) go to the writer thread as events with the caller's SID,
//!   without waiting on its queue; at most [`NOTES_PER_MINUTE`] per caller SID per minute and [`NOTES_PER_DAY`] per
//!   caller SID per UTC day ([`Notes`], SG3a decision D3).
//! - Protocol 7 (#87, #88, [`settings_wire`]): `Settings` reads the host's history and recording settings;
//!   `SetRetention` and `SetRecording` change them, only for a configured reader SID (`NotAllowed` otherwise, also
//!   for SYSTEM and Administrators) and at most [`CHANGES_PER_MINUTE`] per minute and [`CHANGES_PER_DAY`] per UTC day
//!   per caller SID, counted apart from the notes ([`crate::settings_control`]).
//! - Protocol 8 (item 219): `HistorySpan` reads the oldest data per retention tier on the query pool. Protocol 9 (item
//!   479, DEC-251, [`records_wire`]): `QueryRecords` reads, for each group of series, the highest 1-minute mean of
//!   their sum since their component last changed, on the query pool as one of the caller's costly store reads.
//!   Protocol 10 (item 531, [`timeline_wire::timeline_not_read`]): `TimelineNotRead` is `Timeline` with the spans of
//!   the range whose stored labels were not read, from the same reads, one of the caller's costly store reads.
//!   Protocol 11 (item 585, [`handlers::query_series_not_read`], [`handlers::query_coverage_not_read`]):
//!   `QuerySeriesNotRead` and `QuerySeriesCoverageNotRead` are `QuerySeries` (through the connection's kept blocks) and
//!   `QuerySeriesCoverage` with, per series, the spans of the range whose stored data were not read, from the same
//!   reads, each one of the caller's costly store reads.
//! - Agents (M4a.1, ipc.md §7): the installed service also serves `\\.\pipe\Perfy.Agent.v1` (same descriptor and
//!   readers, agent client kind only; the UI pipe refuses that kind); a console-host pipe serves both message sets
//!   (ipc.md §1), the agent set when the host has an [`AgentHub`]. Agent connections run
//!   [`agent_session::serve`] and report to the hub.
//! - Stop (BC-67): [`IpcServer::begin_stop`] sets the stop flag (sessions leave their push loop and cap their
//!   writes at [`STOP_WRITE`]); the host then stops the runtime and flushes the store, and only then
//!   [`IpcServer::stop_within`] waits a bounded time for the connections and the query pool. A client that
//!   reads slowly therefore cannot delay the final flush or the service stop.

pub mod advice_bg;
pub mod advice_schedule;
pub mod advice_wire;
mod agent_session;
pub mod budget;
pub mod handlers;
pub mod kept_reads;
pub mod last_names;
pub mod pool;
pub mod records_wire;
pub mod ring;
mod session;
pub mod sessions_wire;
pub mod settings_wire;
pub mod timeline_wire;
pub mod wakers;

use crate::agent_hub::AgentHub;
use perfy_collect::assembler::ProviderStatus;
use perfy_ipc::server::{Connection, Handler, Listener, ListenerConfig};
use perfy_model::log::Logger;
use perfy_model::sanitize::Redaction;
use perfy_store::shared_open::SharedOpenBlock;
use perfy_wire::ui::ServiceState;
use ring::LiveRing;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

/// Annotations and marks per caller SID in any 60 s (ipc.md §6.2).
pub const NOTES_PER_MINUTE: usize = 10;
const NOTE_WINDOW: Duration = Duration::from_secs(60);

/// Annotations and marks per caller SID per UTC day (SG3a decision D3: annotations and marks are kept forever, so
/// the daily cap bounds what one account can store, about 1000 rows of at most 700 B a day).
pub const NOTES_PER_DAY: u32 = 1000;

/// Which limit refused a note.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NoteLimit {
    /// The per-minute limit ([`NOTES_PER_MINUTE`] for notes) in the last 60 s.
    Minute,
    /// The daily limit ([`NOTES_PER_DAY`] for notes) in the current UTC day.
    Day,
}

/// The accepted notes of one SID: their times in the last minute and the count of the current UTC day.
#[derive(Default)]
struct NoteCount {
    minute: std::collections::VecDeque<Instant>,
    day: i64,
    today: u32,
}

/// Settings changes (`SetRetention`, `SetRecording`) per caller SID in any 60 s (ipc.md §6.2, #87, #88).
pub const CHANGES_PER_MINUTE: usize = 10;
/// Settings changes per caller SID per UTC day.
pub const CHANGES_PER_DAY: u32 = 100;

/// The per-SID limits of `Annotate` and `Mark` (the default), or of the settings changes ([`Notes::changes`],
/// counted apart). In memory: a collector restart starts the day's count again (restarts are not in a client's
/// control; the minute limit still holds).
pub struct Notes {
    counts: HashMap<String, NoteCount>,
    per_minute: usize,
    per_day: u32,
}

impl Default for Notes {
    fn default() -> Self {
        Notes {
            counts: HashMap::new(),
            per_minute: NOTES_PER_MINUTE,
            per_day: NOTES_PER_DAY,
        }
    }
}

impl Notes {
    /// The limits of the settings changes: [`CHANGES_PER_MINUTE`] and [`CHANGES_PER_DAY`].
    pub fn changes() -> Notes {
        Notes {
            per_minute: CHANGES_PER_MINUTE,
            per_day: CHANGES_PER_DAY,
            ..Notes::default()
        }
    }

    /// Records a request of `sid` at `now`, in UTC day `day` (days since 1970-01-01), if it is within both limits.
    pub fn admit(&mut self, sid: &str, now: Instant, day: i64) -> Result<(), NoteLimit> {
        self.counts.retain(|_, c| {
            c.day == day
                || c.minute
                    .back()
                    .is_some_and(|t| now.saturating_duration_since(*t) < NOTE_WINDOW)
        });
        let c = self.counts.entry(sid.to_owned()).or_default();
        while c
            .minute
            .front()
            .is_some_and(|t| now.saturating_duration_since(*t) >= NOTE_WINDOW)
        {
            c.minute.pop_front();
        }
        if c.day != day {
            c.day = day;
            c.today = 0;
        }
        if c.minute.len() >= self.per_minute {
            return Err(NoteLimit::Minute);
        }
        if c.today >= self.per_day {
            return Err(NoteLimit::Day);
        }
        c.minute.push_back(now);
        c.today = c.today.saturating_add(1);
        Ok(())
    }
}

/// Where annotations and marks are stored: the writer thread's queue and the clock that dates a mark.
#[derive(Clone)]
pub struct StoreLink {
    pub sender: perfy_store::writer_thread::FrameSender,
    pub clock: Arc<dyn perfy_model::time::Clock>,
    /// The writer's catalogue revision: the `Catalog` reply is kept while it does not advance (item 258).
    pub catalogue: perfy_store::catalogue::Revision,
}

/// The longest write once the server is stopping.
pub const STOP_WRITE: Duration = Duration::from_millis(200);
/// How long [`IpcServer::stop`] waits for the connections and the query pool.
pub const STOP_WAIT: Duration = Duration::from_secs(2);

/// Protocol limits (ipc.md §6.2). Tests shorten them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    /// `Hello` must arrive within this time of the connection.
    pub hello_timeout: Duration,
    /// A connection without a request and without a subscription for this long is closed.
    pub idle_timeout: Duration,
    /// Connections per caller SID.
    pub per_caller: usize,
    /// Connections of one Windows session per pipe, counted from their start, before the `Hello` that identifies the
    /// caller (R476-B5): the [`Limits::connections`] of a pipe are shared by every caller, and one account kept them
    /// all with silent connections, each held until its `Hello` time-out.
    pub per_session: usize,
    /// A reply or push not read by the client within this time (plus 1 s per MiB) closes the connection.
    pub write_timeout: Duration,
    /// A store request not answered within this time gets `Error{Timeout}`.
    pub query_timeout: Duration,
    /// Costly store reads (`QuerySeries`, `QuerySeriesMeans`, `QuerySeriesCoverage`, `Timeline`, `Compare`, `Advice`,
    /// `Explain`, `Sessions`, `HistorySpan`, `QueryRecords`, `TimelineNotRead`, `QuerySeriesNotRead`,
    /// `QuerySeriesCoverageNotRead`) of one caller SID running on the query pool at a time, counted until each job
    /// ends, also after its request timed out (CR-R10-F02); one more gets `Unavailable`.
    pub jobs_per_caller: usize,
    /// Subscriptions per connection.
    pub subscriptions: usize,
    /// Connections in all.
    pub connections: usize,
    /// Pipe buffer size in bytes.
    pub buffer: u32,
    /// When the background worker evaluates the advice (ADVICE-BG).
    pub advice: advice_bg::Schedule,
    /// Bytes of decoded sealed blocks one connection keeps for its next `QuerySeries` ([`kept_reads`], item 506).
    pub kept_bytes: usize,
    /// A connection drops its decoded blocks this long after its last `QuerySeries` that read sealed blocks through
    /// them.
    pub kept_idle: Duration,
    /// Connections that keep decoded blocks at a time; the requests of the others read as before.
    pub kept_connections: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Limits {
            hello_timeout: Duration::from_secs(2),
            idle_timeout: Duration::from_secs(600),
            per_caller: 4,
            // Two accounts of one session (the user and an administrator's elevated CLI under Administrator
            // protection) with their 4 each; a pipe's 16 serve two sessions in full.
            per_session: 8,
            write_timeout: Duration::from_secs(5),
            query_timeout: Duration::from_secs(5),
            jobs_per_caller: 2,
            subscriptions: 8,
            connections: perfy_ipc::server::DEFAULT_MAX_CONNECTIONS,
            buffer: perfy_ipc::server::BUFFER_BYTES,
            advice: advice_bg::Schedule::default(),
            kept_bytes: kept_reads::KEPT_BYTES,
            kept_idle: kept_reads::KEPT_IDLE,
            kept_connections: kept_reads::KEPT_CONNECTIONS,
        }
    }
}

/// What the host publishes for `Status` and `Diagnostics`.
#[derive(Debug, Clone)]
pub struct HostView {
    pub state: ServiceState,
    pub providers: Vec<ProviderStatus>,
    /// The configuration file was rejected (at start or by the last reload).
    pub config_error: bool,
    /// When the writer thread last committed a stage row (read from its status every few seconds).
    pub last_stage_commit: Option<perfy_model::time::Timestamp>,
    /// The online classifier's counters (`Health`, SG4-F07); `None` without the classifier.
    pub analytics: Option<perfy_wire::health::AnalyticsCounters>,
    /// The frame-timing capture's counters; `None` without the capture.
    pub frame_timing: Option<perfy_wire::health::FrameTimingCounters>,
    /// The store is in its disk-full state.
    pub disk_full: bool,
    /// The writer thread reported an error.
    pub store_error: bool,
}

/// Which message sets a listener serves.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PipeRole {
    /// The service's UI pipe: UI and CLI clients.
    Ui,
    /// The service's agent pipe: the agent only.
    Agent,
    /// A console-host pipe: every client kind (the agent kind when the host has an agent hub).
    Console,
}

/// Limits of an agent connection (ipc.md §7.3). Tests shorten them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AgentLimits {
    /// A connection without any message for this long is closed (three heartbeat intervals).
    pub silence_timeout: Duration,
    /// Bytes per second an agent may send (frame prefixes included), with a burst of one second's worth.
    pub bytes_per_s: u32,
    /// A message the agent does not read within this time closes the connection.
    pub write_timeout: Duration,
}

impl Default for AgentLimits {
    fn default() -> Self {
        AgentLimits {
            silence_timeout: Duration::from_secs(3 * perfy_wire::agent::HEARTBEAT_INTERVAL_S),
            bytes_per_s: 64 * 1024,
            write_timeout: Duration::from_secs(2),
        }
    }
}

/// State shared by the connections.
pub struct Context {
    pub db_path: PathBuf,
    /// Applied to every free text sent to clients: the data directory and user-profile paths.
    pub redaction: Redaction,
    pub log: Arc<Logger>,
    pub ring: LiveRing,
    pub limits: Limits,
    /// The agents' registry; `None`: agent connections are refused.
    pub agents: Option<Arc<AgentHub>>,
    pub agent_limits: AgentLimits,
    /// The store readers' shared copy of the open block (V5.11): one copy for every pipe request, brought up
    /// to date with the stage rows committed since the previous request.
    pub open_block: Arc<SharedOpenBlock>,
    /// The connections that keep decoded sealed blocks for their next `QuerySeries` (item 506, [`kept_reads`]).
    pub kept: Arc<kept_reads::Holders>,
    started: Instant,
    host: Mutex<HostView>,
    pool: pool::QueryPool,
    /// Per caller SID: its connections and its request budget (R2-F01: the budget outlives a connection, so a
    /// reconnect does not refill it).
    callers: Mutex<HashMap<String, Caller>>,
    /// Per pipe and Windows session of the client (`None`: not read): its connections, counted from their start,
    /// before the caller is known ([`Limits::per_session`], R476-B5).
    sessions: Mutex<HashMap<(PipeRole, Option<u32>), usize>>,
    /// Set once the writer thread runs (the pipe starts before it).
    store: Mutex<Option<StoreLink>>,
    notes: Mutex<Notes>,
    /// Settings changes per caller SID (ipc.md §6.2), counted apart from the notes.
    changes: Mutex<Notes>,
    /// The configured readers, the only SIDs that may change the settings (`crate::settings_control::may_change`): the
    /// service's reader SIDs, or the console host's own user.
    pub readers: Vec<String>,
    /// The host's history and recording settings (#87, #88), set once its runtime runs; until then the settings
    /// requests are answered `Unavailable`.
    pub settings: std::sync::OnceLock<Arc<crate::settings_control::Control>>,
    /// Caller SIDs with an `Explain` in flight (ipc.md §6.2: one at a time per caller).
    explains: Mutex<std::collections::HashSet<String>>,
    /// Costly pool jobs running per caller SID ([`Limits::jobs_per_caller`]).
    jobs: Mutex<HashMap<String, usize>>,
    /// The `Diagnostics` reply's stored-sample totals, read at most every
    /// [`handlers::STORED_TOTALS_MAX_AGE`] (N3-CPU).
    pub stored_totals: Arc<handlers::StoredTotals>,
    /// The last-known device names of the `Inventory` reply, kept per latest snapshot (LE-11).
    pub last_names: Arc<last_names::LastNames>,
    /// The `Inventory` reply kept until the store holds another snapshot (item 258).
    pub kept_inventory: Arc<handlers::KeptInventory>,
    /// The `Catalog` reply kept while the writer's catalogue revision does not advance (item 258).
    pub kept_catalog: Arc<handlers::KeptCatalog>,
    /// The last Advice evaluation, for `AdviceStatus` (ADVICE-BG).
    pub advice: Arc<advice_bg::Evaluations>,
    /// The background Advice worker; `None` when its thread did not start (`Advice` is then evaluated on the
    /// query pool, as before ADVICE-BG).
    pub worker: std::sync::OnceLock<advice_bg::Worker>,
    /// Reads the volatile inventory facts again for each evaluation of the advice as of now (LC-06); set by the
    /// host with the writer thread, absent in replays and tests.
    pub refresh: std::sync::OnceLock<Arc<dyn crate::advice_cmd::Refresh>>,
    /// The read turns the Advice worker's evaluations and the `Explain` requests share with the relabel (RELABEL, item
    /// 572, `crate::read_turns`).
    pub turns: Arc<crate::read_turns::ReadTurns>,
    /// Loop turns of the connection threads after their `Hello` (item 255, a test seam): a turn is a request, a
    /// wake-up, the stop or a deadline, never a timer.
    pub session_turns: std::sync::atomic::AtomicU64,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The connections of one caller SID and the request budget they share (T3-F02, R2-F01). An entry without a
/// connection is kept until its bucket would be full again, so closing and reconnecting refills nothing.
struct Caller {
    connections: usize,
    budget: budget::Budget,
}

/// One connection slot of a caller SID; released on drop.
pub struct CallerSlot {
    ctx: Arc<Context>,
    sid: String,
}

impl CallerSlot {
    /// Takes one request's token from the caller's budget, shared by all its connections (R2-F01).
    pub fn take(&self, now: Instant) -> budget::Priority {
        let mut callers = lock(&self.ctx.callers);
        callers
            .get_mut(&self.sid)
            .map_or(budget::Priority::Normal, |c| c.budget.take(now))
    }

    /// Takes a token for a subscription's pushes, leaving the caller's requests [`budget::PUSH_RESERVE`] tokens
    /// (R476b2).
    pub fn take_for_pushes(&self, now: Instant) -> budget::Priority {
        let mut callers = lock(&self.ctx.callers);
        callers
            .get_mut(&self.sid)
            .map_or(budget::Priority::Normal, |c| c.budget.take_for_pushes(now))
    }
}

impl Drop for CallerSlot {
    fn drop(&mut self) {
        let mut callers = lock(&self.ctx.callers);
        if let Some(c) = callers.get_mut(&self.sid) {
            c.connections = c.connections.saturating_sub(1);
        }
    }
}

/// One connection of a Windows session on one pipe, taken when the connection starts; released on drop.
pub struct SessionSlot {
    ctx: Arc<Context>,
    key: (PipeRole, Option<u32>),
}

impl Drop for SessionSlot {
    fn drop(&mut self) {
        let mut sessions = lock(&self.ctx.sessions);
        if let Some(n) = sessions.get_mut(&self.key) {
            *n = n.saturating_sub(1);
            if *n == 0 {
                sessions.remove(&self.key);
            }
        }
    }
}

/// The `Explain` in flight of one caller SID; released on drop (when the query pool's job ends, also after the
/// request timed out).
pub struct ExplainSlot {
    ctx: Arc<Context>,
    sid: String,
}

impl Drop for ExplainSlot {
    fn drop(&mut self) {
        lock(&self.ctx.explains).remove(&self.sid);
    }
}

/// One costly pool job of a caller SID; released on drop (when the pool's job ends, also after the request timed
/// out, or when the pool refused the job).
pub struct JobSlot {
    ctx: Arc<Context>,
    sid: String,
}

impl Drop for JobSlot {
    fn drop(&mut self) {
        let mut jobs = lock(&self.ctx.jobs);
        if let Some(n) = jobs.get_mut(&self.sid) {
            *n = n.saturating_sub(1);
            if *n == 0 {
                jobs.remove(&self.sid);
            }
        }
    }
}

impl Context {
    /// Takes the `Explain` slot of `sid`, or `None` while one of its `Explain` requests runs.
    pub fn begin_explain(self: &Arc<Self>, sid: &str) -> Option<ExplainSlot> {
        lock(&self.explains)
            .insert(sid.to_owned())
            .then(|| ExplainSlot {
                ctx: Arc::clone(self),
                sid: sid.to_owned(),
            })
    }

    /// Takes a costly-job slot of `sid`, or `None` while [`Limits::jobs_per_caller`] of its jobs run (CR-R10-F02:
    /// a timed-out job keeps its pool thread until it ends, so a caller that re-sends a slow request on each of its
    /// connections could otherwise hold every thread).
    pub fn begin_job(self: &Arc<Self>, sid: &str) -> Option<JobSlot> {
        let mut jobs = lock(&self.jobs);
        let n = jobs.get(sid).copied().unwrap_or(0);
        if n >= self.limits.jobs_per_caller {
            return None;
        }
        jobs.insert(sid.to_owned(), n + 1);
        Some(JobSlot {
            ctx: Arc::clone(self),
            sid: sid.to_owned(),
        })
    }

    /// Takes a connection slot of the Windows session `session` on the pipe of `role` when a connection starts, or
    /// `None` when that session holds [`Limits::per_session`] connections of the pipe already (R476-B5).
    pub fn acquire_session(
        self: &Arc<Self>,
        role: PipeRole,
        session: Option<u32>,
    ) -> Option<SessionSlot> {
        let mut sessions = lock(&self.sessions);
        let n = sessions.entry((role, session)).or_insert(0);
        if *n >= self.limits.per_session {
            return None;
        }
        *n += 1;
        Some(SessionSlot {
            ctx: Arc::clone(self),
            key: (role, session),
        })
    }

    /// Takes a connection slot of `sid`, or `None` when the caller has [`Limits::per_caller`] already.
    pub fn acquire(self: &Arc<Self>, sid: &str) -> Option<CallerSlot> {
        let now = Instant::now();
        let mut callers = lock(&self.callers);
        // Entries without a connection whose bucket is full again carry no state: dropped, so the table holds
        // only the SIDs connected now or within the last BURST / RATE seconds.
        callers.retain(|_, c| c.connections > 0 || !c.budget.full_at(now));
        let c = callers.entry(sid.to_owned()).or_insert_with(|| Caller {
            connections: 0,
            budget: budget::Budget::new(now),
        });
        if c.connections >= self.limits.per_caller {
            return None;
        }
        c.connections += 1;
        Some(CallerSlot {
            ctx: Arc::clone(self),
            sid: sid.to_owned(),
        })
    }

    pub fn host(&self) -> HostView {
        lock(&self.host).clone()
    }

    pub fn uptime(&self) -> Duration {
        self.started.elapsed()
    }

    pub fn store(&self) -> Option<StoreLink> {
        lock(&self.store).clone()
    }

    /// "Now" for `Advice`: the store's clock (a replay's clock in a replaying console host), else UTC now.
    pub fn now(&self) -> perfy_model::time::Timestamp {
        self.store()
            .map_or_else(crate::format::utc_now, |s| s.clock.now_utc())
    }

    /// Whether `sid` may store one more annotation or mark now (the day is the UTC day of [`Context::now`]).
    pub fn admit_note(&self, sid: &str) -> Result<(), NoteLimit> {
        let day = self.now().micros().div_euclid(86_400_000_000);
        lock(&self.notes).admit(sid, Instant::now(), day)
    }

    /// Whether `sid` may make one more settings change now ([`CHANGES_PER_MINUTE`], [`CHANGES_PER_DAY`]).
    pub fn admit_change(&self, sid: &str) -> Result<(), NoteLimit> {
        let day = self.now().micros().div_euclid(86_400_000_000);
        lock(&self.changes).admit(sid, Instant::now(), day)
    }
}

/// Test settings of a server: the message sets of a role and the readers.
#[derive(Default)]
struct Overrides {
    role: Option<PipeRole>,
    readers: Option<Vec<String>>,
}

/// The pipe a host serves.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PipeSpec {
    /// A console-host name (`perfy-dev-*`, `perfy-test-*`; `Perfy.` names refused): owner the current user.
    Console(String),
    /// The installed service's UI pipe `Perfy.Ui.v1` (ipc.md §6.1): served only by `NT SERVICE\Perfy`, with a
    /// client entry for each reader (user account SIDs).
    Service { readers: Vec<String> },
}

impl PipeSpec {
    /// The name of the service's agent pipe, if this spec has one.
    pub fn agent_name(&self) -> Option<&'static str> {
        match self {
            PipeSpec::Console(_) => None,
            PipeSpec::Service { .. } => Some(perfy_ipc::name::AGENT_PIPE),
        }
    }

    /// The pipe name (without `\\.\pipe\`).
    pub fn name(&self) -> &str {
        match self {
            PipeSpec::Console(name) => name,
            PipeSpec::Service { .. } => perfy_ipc::name::UI_PIPE,
        }
    }

    /// The checked name and the SDDL of the pipe for a server whose token user is `user`. The service pipe is
    /// refused to any other account than `NT SERVICE\Perfy`: the owner must be the server's own SID.
    pub fn resolve(&self, user: &str) -> Result<(String, String), String> {
        match self {
            PipeSpec::Console(name) => {
                perfy_ipc::name::check_console_name(name).map_err(|e| e.to_string())?;
                let sddl = perfy_ipc::sddl::console_host(user).map_err(|e| e.to_string())?;
                Ok((name.clone(), sddl))
            }
            PipeSpec::Service { readers } => {
                let service = perfy_ipc::sddl::PERFY_SERVICE;
                if user != service {
                    return Err(format!(
                        "the pipe {} is served only by NT SERVICE\\Perfy ({service}), not by {user}",
                        perfy_ipc::name::UI_PIPE
                    ));
                }
                let readers: Vec<&str> = readers.iter().map(String::as_str).collect();
                let sddl =
                    perfy_ipc::sddl::ui_pipe(service, &readers).map_err(|e| e.to_string())?;
                Ok((perfy_ipc::name::UI_PIPE.to_owned(), sddl))
            }
        }
    }
}

/// The running pipe server.
pub struct IpcServer {
    listener: Listener,
    /// The service's agent pipe.
    agent_listener: Option<Listener>,
    ctx: Arc<Context>,
}

impl IpcServer {
    /// Creates the console-host pipe `name` (failing if the name is taken: "pipe in use") and starts serving.
    #[cfg(test)]
    pub fn start(
        name: &str,
        db_path: PathBuf,
        ring: LiveRing,
        limits: Limits,
        log: Arc<Logger>,
    ) -> Result<IpcServer, String> {
        IpcServer::start_spec(
            &PipeSpec::Console(name.to_owned()),
            db_path,
            ring,
            limits,
            log,
            None,
        )
    }

    /// Creates the pipe of `spec` (failing if the name is taken: "pipe in use") and starts serving; with an
    /// agent hub, the service's agent pipe too, and the agent message set on a console pipe.
    pub fn start_spec(
        spec: &PipeSpec,
        db_path: PathBuf,
        ring: LiveRing,
        limits: Limits,
        log: Arc<Logger>,
        agents: Option<Arc<AgentHub>>,
    ) -> Result<IpcServer, String> {
        IpcServer::start_full(
            spec,
            db_path,
            ring,
            limits,
            log,
            agents,
            AgentLimits::default(),
        )
    }

    /// [`IpcServer::start_spec`] with explicit agent limits (tests).
    pub fn start_full(
        spec: &PipeSpec,
        db_path: PathBuf,
        ring: LiveRing,
        limits: Limits,
        log: Arc<Logger>,
        agents: Option<Arc<AgentHub>>,
        agent_limits: AgentLimits,
    ) -> Result<IpcServer, String> {
        IpcServer::start_inner(
            spec,
            db_path,
            ring,
            limits,
            log,
            agents,
            agent_limits,
            Overrides::default(),
        )
    }

    /// A console pipe serving the message sets of `role` (tests of the service's UI and agent roles, which
    /// only `NT SERVICE\Perfy` may serve under their production names).
    #[cfg(test)]
    pub fn start_role(
        name: &str,
        role: PipeRole,
        db_path: PathBuf,
        agents: Option<Arc<AgentHub>>,
    ) -> Result<IpcServer, String> {
        IpcServer::start_inner(
            &PipeSpec::Console(name.to_owned()),
            db_path,
            LiveRing::default(),
            Limits::default(),
            crate::logging::null(),
            agents,
            AgentLimits::default(),
            Overrides {
                role: Some(role),
                readers: None,
            },
        )
    }

    /// A console pipe whose settings changes are allowed to `readers` only (tests of the reader rule, ipc.md §6.2).
    #[cfg(test)]
    pub fn start_readers(
        name: &str,
        db_path: PathBuf,
        readers: Vec<String>,
    ) -> Result<IpcServer, String> {
        IpcServer::start_inner(
            &PipeSpec::Console(name.to_owned()),
            db_path,
            LiveRing::default(),
            Limits::default(),
            crate::logging::null(),
            None,
            AgentLimits::default(),
            Overrides {
                role: None,
                readers: Some(readers),
            },
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn start_inner(
        spec: &PipeSpec,
        db_path: PathBuf,
        ring: LiveRing,
        limits: Limits,
        log: Arc<Logger>,
        agents: Option<Arc<AgentHub>>,
        agent_limits: AgentLimits,
        overrides: Overrides,
    ) -> Result<IpcServer, String> {
        let user = perfy_win::token::process_user_sid()
            .map_err(|e| format!("cannot read the current user: {e}"))?;
        let (name, sddl) = spec.resolve(&user)?;
        // ipc.md §6.2: the settings change only for a configured reader: the service's readers, or the console
        // host's own user (the owner of its pipe).
        let readers = overrides.readers.unwrap_or_else(|| match spec {
            PipeSpec::Console(_) => vec![user.clone()],
            PipeSpec::Service { readers } => readers.clone(),
        });
        let name = name.as_str();
        let pool = pool::QueryPool::start(pool::THREADS, pool::QUEUE, Arc::clone(&log))
            .map_err(|e| format!("cannot start the query pool: {e}"))?;
        let redaction = Redaction::from_env(db_path.parent());
        let stored_totals = Arc::new(handlers::StoredTotals::new(Arc::clone(&log)));
        let ctx = Arc::new(Context {
            db_path,
            redaction,
            log,
            ring,
            limits,
            agents,
            agent_limits,
            open_block: Arc::new(SharedOpenBlock::new()),
            kept: Arc::default(),
            started: Instant::now(),
            host: Mutex::new(HostView {
                state: ServiceState::Starting,
                providers: Vec::new(),
                config_error: false,
                last_stage_commit: None,
                analytics: None,
                frame_timing: None,
                disk_full: false,
                store_error: false,
            }),
            pool,
            callers: Mutex::new(HashMap::new()),
            sessions: Mutex::new(HashMap::new()),
            store: Mutex::new(None),
            notes: Mutex::new(Notes::default()),
            changes: Mutex::new(Notes::changes()),
            readers,
            settings: std::sync::OnceLock::new(),
            explains: Mutex::new(std::collections::HashSet::new()),
            jobs: Mutex::new(HashMap::new()),
            stored_totals,
            last_names: Arc::default(),
            kept_inventory: Arc::default(),
            kept_catalog: Arc::default(),
            advice: Arc::default(),
            worker: std::sync::OnceLock::new(),
            refresh: std::sync::OnceLock::new(),
            turns: Arc::default(),
            session_turns: std::sync::atomic::AtomicU64::new(0),
        });
        // ADVICE-BG: the worker holds the context weakly, so dropping the server ends it.
        let weak = Arc::downgrade(&ctx);
        let jobs = move || {
            let ctx = weak.upgrade()?;
            let now = ctx.now();
            Some(advice_bg::Job {
                db: ctx.db_path.clone(),
                shared: Arc::clone(&ctx.open_block),
                at: now,
                now,
                refresh: ctx.refresh.get().cloned(),
            })
        };
        // Item 254: the evaluations no longer run every 10 minutes, so the worker has the facts a user fixes in
        // Windows read again at that pace on its own (`FactsWatch`): the store keeps recording their changes as
        // before, and a change marks the kept result out of date. Nothing is read before the host set the refresh
        // (native sources only), nor while recording is stopped (the refresh's rule).
        let weak = Arc::downgrade(&ctx);
        let facts: advice_bg::FactsWatch = Arc::new(move || {
            let Some(ctx) = weak.upgrade() else {
                return false;
            };
            let Some(refresh) = ctx.refresh.get() else {
                return false;
            };
            let stored = perfy_store::view::StoreView::open(&ctx.db_path)
                .and_then(|view| view.latest_inventory());
            match stored {
                Ok(Some(stored)) => match refresh.refresh(&stored) {
                    crate::advice_cmd::Refreshed::Fresh(fresh) => !fresh.same_facts(&stored),
                    crate::advice_cmd::Refreshed::Stored(_) => false,
                },
                Ok(None) => false,
                Err(e) => {
                    ctx.log.warn(
                        "advice",
                        &format!("the inventory facts were not read again: {e}"),
                    );
                    false
                }
            }
        });
        match advice_bg::Worker::start(
            limits.advice,
            Arc::clone(&ctx.log),
            Arc::clone(&ctx.advice),
            jobs,
            advice_bg::taking_turns(advice_bg::store_evaluate(), Arc::clone(&ctx.turns)),
            Some(facts),
        ) {
            Ok(worker) => {
                let _ = ctx.worker.set(worker);
            }
            Err(e) => ctx.log.warn(
                "advice",
                &format!("advice worker not started, Advice runs on the query pool: {e}"),
            ),
        }
        let listen = |name: &str, role: PipeRole| {
            let config = ListenerConfig {
                max_connections: limits.connections,
                out_buffer: limits.buffer,
                in_buffer: limits.buffer,
                ..ListenerConfig::new(name, sddl.clone())
            };
            let handler_ctx = Arc::clone(&ctx);
            let handler: Handler =
                Arc::new(move |c: Connection| session::serve(c, &handler_ctx, role));
            Listener::start(config, handler).map_err(|e| e.to_string())
        };
        let (role, agent_name) = match spec {
            PipeSpec::Console(_) => (PipeRole::Console, None),
            PipeSpec::Service { .. } => (PipeRole::Ui, spec.agent_name()),
        };
        let listener = listen(name, overrides.role.unwrap_or(role))?;
        let agent_listener = match (agent_name, &ctx.agents) {
            (Some(agent), Some(_)) => Some(listen(agent, PipeRole::Agent)?),
            _ => None,
        };
        Ok(IpcServer {
            listener,
            agent_listener,
            ctx,
        })
    }

    /// Connects `Annotate` and `Mark` to the writer thread (until then they are answered `Unavailable`).
    pub fn set_store(&self, link: StoreLink) {
        self.ctx.stored_totals.set_clock(Arc::clone(&link.clock));
        *lock(&self.ctx.store) = Some(link);
    }

    /// Connects `Settings`, `SetRetention` and `SetRecording` to the host's settings (until then they are answered
    /// `Unavailable`).
    pub fn set_settings(&self, control: Arc<crate::settings_control::Control>) {
        let _ = self.ctx.settings.set(control);
    }

    /// Lets every evaluation of the advice as of now read the volatile inventory facts again (LC-06).
    pub fn set_refresh(&self, refresh: Arc<dyn crate::advice_cmd::Refresh>) {
        let _ = self.ctx.refresh.set(refresh);
    }

    /// Publishes the host's state, provider statuses, configuration state and last stage commit.
    pub fn set_host(&self, view: HostView) {
        *lock(&self.ctx.host) = view;
    }

    /// Connections being handled.
    pub fn connections(&self) -> usize {
        self.listener.active() + self.agent_listener.as_ref().map_or(0, Listener::active)
    }

    /// Set when the server stopped on its own (a squatter took the name or its instances).
    pub fn fatal(&self) -> Option<String> {
        self.listener
            .fatal()
            .or_else(|| self.agent_listener.as_ref().and_then(Listener::fatal))
    }

    /// Starts the stop without waiting: `Status` reports `Stopping`, no connection is accepted any more and
    /// every session ends at its next check (its writes are capped at [`STOP_WRITE`]).
    pub fn begin_stop(&self) {
        let host = self.ctx.host();
        self.set_host(HostView {
            state: ServiceState::Stopping,
            ..host
        });
        self.listener.request_stop();
        if let Some(agents) = &self.agent_listener {
            agents.request_stop();
        }
        if let Some(worker) = self.ctx.worker.get() {
            worker.request_stop();
        }
        // N4-F01R-02: no totals scan starts from now on; the one in progress is interrupted.
        let _ = self.ctx.stored_totals.stop_within(Duration::ZERO);
    }

    /// Asks the Advice worker for an evaluation after an inventory or settings change (ADVICE-BG).
    pub fn advice_trigger(&self) -> Option<advice_bg::Trigger> {
        self.ctx.worker.get().map(advice_bg::Worker::trigger)
    }

    /// The read turns of the Advice worker's evaluations and the `Explain` requests, for the relabel (RELABEL, item
    /// 572): none of them reads the store while another does.
    pub fn read_turns(&self) -> Arc<crate::read_turns::ReadTurns> {
        Arc::clone(&self.ctx.turns)
    }

    /// Stops accepting, ends the connections, then the query pool, the Advice worker and the `Diagnostics` totals
    /// scan, waiting at most `wait` in all. Returns the connection, query and worker threads still running when the
    /// wait ended (left to end on their own), with the Advice refresh's inventory reading that still runs (N3L-F01,
    /// at most one) and the totals scan (N4-F01R-02, at most one).
    pub fn stop_within(self, wait: Duration) -> usize {
        let deadline = Instant::now() + wait;
        self.begin_stop();
        let mut connections = self.listener.stop_within(wait);
        if let Some(agents) = self.agent_listener {
            connections += agents.stop_within(deadline.saturating_duration_since(Instant::now()));
        }
        let queries = self
            .ctx
            .pool
            .stop_within(deadline.saturating_duration_since(Instant::now()));
        let advice = self.ctx.worker.get().map_or(0, |w| {
            w.stop_within(deadline.saturating_duration_since(Instant::now()))
        });
        let reading = self.ctx.refresh.get().map_or(0, |r| r.running());
        let totals = self
            .ctx
            .stored_totals
            .stop_within(deadline.saturating_duration_since(Instant::now()));
        connections + queries + advice + reading + totals
    }

    /// [`IpcServer::stop_within`] [`STOP_WAIT`].
    pub fn stop(self) {
        let _ = self.stop_within(STOP_WAIT);
    }
}

#[cfg(test)]
mod agent_tests;
#[cfg(test)]
mod tests;
