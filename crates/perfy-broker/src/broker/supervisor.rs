//! Supervision of the Ryzen Master helper (M4b; security-architecture.md §4 and §5, ipc.md §9, gate items SG3b-04
//! and SG3b-07). One thread per helper source runs this loop:
//!
//! 1. Gates, each re-checked every [`Timings::recheck`] while it holds: built without feature `rmsdk`
//!    (`BuiltWithoutFeature`, never retried); disabled after a side effect (`Disabled{UnexpectedSideEffect}`,
//!    until an administrator deletes `RmsdkDisabled`; an unreadable state counts as disabled); the source turned
//!    off in `config.toml` (`Disabled{DisabledByConfig}`, item 499, [`Run::switch_gate`]: `[vendors] rmsdk` or
//!    `pawnio`, read only from a file that only SYSTEM and Administrators may change, with a bounded wait
//!    ([`Machine::switch`]); no helper starts before a read succeeded in the broker process (`Unavailable{Transient}`,
//!    review R499-1), and a later refused or rejected read keeps the switch read last; each new error is an error
//!    event; read again once the services settled, right before the spawn (R499-2), and every [`Timings::recheck`]
//!    while a helper runs, whose stop is then an idle stop's, step 8; a wait between runs, a backoff, a crash loop's
//!    wait or a hold, ends first, with no helper running); no SDK folder
//!    configured (`NotPresent`) or a settings key that is not admin-only (`UnsafeDirectoryAcl`); the driver
//!    pre-flight (`DriverNotRunning`: the pinned driver service must exist, be RUNNING and have the pinned image;
//!    Perfy never starts it).
//! 2. A service snapshot, then the helper ([`Launch`]). At the first helper start of the broker process the
//!    services settle first, under the rule of step 5 (DEC-103: at boot devices still enumerate), and must also
//!    stay unchanged for [`Timings::first_quiet`] (DEC-259, item 446: programs that start with Windows install
//!    drivers for some seconds); the last settle snapshot is the reference. Later starts (restarts after a failure)
//!    snapshot right before the spawn.
//!    The Ryzen Master helper gets the fields its CPU reported to this broker process (`--reported <bits>`, item
//!    304, [`Run::reported`]). The helper runs in a job (kill on close, one process, 256 MiB, die on
//!    unhandled exception, CPU cap), the helper mitigation set and the restricted child-process policy at
//!    creation, a System32-only `PATH`, the install folder as working folder, two anonymous pipes and nothing else
//!    inherited.
//! 3. The helper's records are read on a thread of their own (a reader thread that cannot start ends the run at
//!    once, as a failure, BC-2917) and checked: the source, the sequence (one more each time), the order
//!    (`Starting`, then `Running`, then samples). A malformed or out-of-order record kills the helper. When the helper reports `Running` the supervisor snapshots again and compares
//!    ([`super::effects`]): any disabling side effect kills the helper, persists `RmsdkDisabled`, writes an
//!    event-log error and publishes `Disabled{UnexpectedSideEffect}`; a foreign service or key that
//!    disappeared is named in the passed-check event and never held against the helper (BC-2512). Samples are
//!    published only after that check passed. Every
//!    other end of the start or resume window (a failed `Init` reported as `Unavailable`, a crash, a hang, a bad
//!    record, a failed resume, a stop) kills the helper, then takes the same comparison with the same result
//!    (SG3B-F01).
//! 4. Liveness: no record within [`Timings::init_timeout`] before `Running`, or within [`Timings::heartbeat`]
//!    after it (the helper samples once per second; the PawnIO helper sends its state in force again after
//!    [`super::pawnio_helper::LIVENESS`] without a record, R476-A1), kills the helper. Silence is judged by when
//!    the record reader read each record (N1r2b-L01): a record that arrived by the deadline while the supervisor was held
//!    (a snapshot, an event-log write) is processed, not taken for a hang. A step of the loop longer than twice
//!    [`Timings::listener_check`] (a sleep of the PC, which `Instant` counts, or a supervisor held that long) moves the
//!    deadline forward by the whole step ([`after_step`]; item 292 security review F2, integration follow-up review
//!    SR-03 and its review SR-03-R1).
//! 5. After a system resume ([`Supervisor::resume`]) the services settle first (DEC-91, SG3B-F03): a snapshot
//!    every [`Timings::settle_interval`] until two consecutive ones show no difference at all (foreign changes
//!    included), at most [`Timings::settle_cap`]; the changes seen meanwhile (devices re-enumerating after the wake)
//!    are logged, not side effects, and samples are not forwarded (they still take from the flood limit of step 7,
//!    last snapshot is the reference; then the helper is told to
//!    re-initialise and the comparison is repeated at its next `Running`. The data gap is the settle time plus the
//!    re-initialisation, about 2-3 s. A resume that no running helper takes (one during a backoff or a gate's
//!    wait), and one whose settle phase the run did not finish, make the next start settle first (item 292 security
//!    review F1), and so does a wait between runs that ends later than due by more than the heartbeat (a sleep of the
//!    PC, which `Instant` counts), before the `Resume` event comes (integration follow-up review SR-02). A later
//!    snapshot of a settle phase completed later than due by more than the heartbeat (a sleep before or during it,
//!    review SR-02-R1 and its review SR-R2-02) starts the phase again, as a `Resume` event does, at most
//!    [`SETTLE_RESTARTS`] times per phase between two `Resume` events; then a state event says so and the phase ends on
//!    two equal snapshots or at its cap (review SR-R2-01: snapshots all slower than the heartbeat restarted it for
//!    ever). Each restart starts the cap again, so without a `Resume` a phase lasts at most about four caps plus its
//!    snapshots. A phase's first snapshot has no due time: the phase's start and its next due time are read after it,
//!    so a sleep during it leaves the phase as a restart would. Not detected (residuals, BC-2906; each can cost a false
//!    stop, never a missed side effect): a sleep during the helper's `Init`, whose `Resume` comes before the first
//!    `Running` and is dropped, and a sleep in a phase whose restarts were used up without a `Resume` event.
//! 6. A helper that ended is restarted with exponential backoff ([`Timings::backoff`]); after
//!    [`Timings::crash_loop_after`] failures in a row the status is `Unavailable{CrashLoop}` (still retried, every
//!    [`Timings::crash_loop_retry`], #150; a system resume shortens that wait to [`Timings::backoff_max`]). A run
//!    that stayed up for [`Timings::stable_run`] resets the count. A failure the helper explains with a
//!    configuration reason (an allow-list, signature or ACL refusal, a missing file, `Init` returning false) is retried after [`Timings::config_retry`] instead and is not a crash.
//!    The helper explains its end only with its last status and an exit code of its own, `OK` or `FAILED`
//!    ([`ends_itself`], item 292 review L2): any other exit code is a crash reported with that code, whatever status
//!    came before, and with the configuration reason it followed, if any, as is a helper silent past its deadline
//!    ([`unexplained_detail`], follow-up review I-1).
//!    A run that ends on records refused for the same field as the run before it (the rmsdk helper's end of a run
//!    of records out of range, item 301) holds the source `Unavailable{NotSupported}` with the refused record's
//!    detail, the field and its value: no helper starts until a system resume (the start then settles first), the
//!    next broker start (integration security review M1, AGENTS.md section 15; [`Run::hold_not_supported`]) or, a day
//!    after the hold began, the daily start of item 306 ([`HOLD_RETRY`], settled first as after a resume), whose run
//!    holds the source again when it ends on the same field.
//!    The end of a run is a state event when its text differs from the last state event ([`Note`]):
//!    the helper's statuses are written only when their state or reason changes, so a crash after its own
//!    `Unavailable{Transient}` statuses would otherwise leave no event (item 292 follow-up review L-1).
//! 7. Flood limit (B1): a helper's samples and board samples reach the hub through a token bucket of
//!    [`SampleBucket::RATE`] a second with a burst of [`SampleBucket::BURST`] (the helpers send at most about 4
//!    a second); the excess is dropped and counted, and the first drop of a run writes one error event. So a
//!    helper that floods well-formed records cannot overflow the hub's subscriber queues
//!    ([`super::hub::SUBSCRIBER_QUEUE`], shared by both sources) and drop the collector's connection. Status
//!    records take a second bucket ([`StatusBucket`], T5-F01); a status beyond it ends the run as malformed
//!    instead of being dropped, so the current status is never a stale one. A run that drops more than
//!    [`MAX_DROPPED`] samples beyond a decaying allowance ([`DropAllowance`]: 4 a second, N1r2b-L02) ends as
//!    malformed too (T5-F02), and the record reader hands its records over a
//!    queue of [`RECORD_QUEUE`] events, so a flooding helper costs the broker bounded memory and ends. Both
//!    buckets are charged at each record's arrival time, stamped by the record reader (N1r2b-L01), so records
//!    that queued while the supervisor was held are not taken for a burst.
//! 8. Idle without a listener (RS-3, DEC-185): the supervisor looks at the hub's subscribers
//!    ([`super::hub::Hub::audience`]) every [`Timings::listener_check`]. When none was attached, and none came, for
//!    [`Timings::idle_after`], a running helper is stopped as at a broker stop (`Stop`, then the job is closed; the
//!    comparison of step 3 when it is still in its start window), and no helper is started: the status is
//!    `Unavailable{Transient}` with a detail that starts with [`IDLE_PREFIX`]. The broker's start counts as a
//!    subscriber seen then, so the first start is today's (DEC-103), and a broker without a collector idles one
//!    period after it started. Each subscriber that arrives resets the period, so a helper started for one runs at
//!    least `idle_after` (no start and stop storm from a client that connects and leaves). When one arrives the
//!    gates are checked and the helper starts as after a failure (a snapshot, then the comparison at `Running`); a
//!    resume while idle makes that start settle first (step 5). The gates' statuses (disabled, not configured,
//!    driver not running) and a backoff wait are kept: they run no vendor code, and the failure count survives an
//!    idle period. No byte from a client is read for this: only the count of authenticated connections.
//!
//! The machine facts (settings, pre-flight, snapshots, the disabled state, the event log, the clock of the waits
//! between runs) come through [`Machine`], so tests run the real loop and real helper processes against a scripted
//! machine.
//!
//! The same loop supervises the PawnIO helper (M9.6): [`Machine::source`] names the helper's source, whose records
//! alone are accepted (Ryzen Master samples from `rmsdk`, board samples from `pawnio`), and whose name, vendor and
//! settings values appear in the events.

use super::effects::{Snapshot, compare, side_effects};
use super::hub::{Audience, Hub};
use super::notice::Budget;
use super::settings::{DisabledStore, disabled_text};
use perfy_model::config::VendorMode;
use perfy_model::rmsdk::{Dropped, Evidence, Learner, Reported, Verdict};
use perfy_model::status::ReasonCode;
use perfy_win::helper::{CommandWriter, Helper, Job, JobLimits, RecordReader};
use perfy_wire::broker::{
    Body, CODE_MARK_NOT_WRITTEN, Command, DETAIL_LEN, RECORD_LEN, Record, Source, State, Status,
};
use std::sync::Arc;
use std::sync::mpsc::{Receiver, RecvTimeoutError, SyncSender, TryRecvError, sync_channel};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

/// The supervisor's timings.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Timings {
    /// Longest time from the helper's start (or a resume) to its `Running` status.
    pub init_timeout: Duration,
    /// Longest silence after `Running` (design review A5: 3 s; the helper samples every second).
    pub heartbeat: Duration,
    /// How long a helper may take to exit after `Stop`.
    pub stop_wait: Duration,
    /// How often a holding gate (disabled, not configured, driver not running) is checked again.
    pub recheck: Duration,
    /// The wait after a failure with a configuration reason.
    pub config_retry: Duration,
    /// The first restart delay; it doubles per failure up to `backoff_max`.
    pub backoff_base: Duration,
    pub backoff_max: Duration,
    /// Failures in a row that make the status `CrashLoop`.
    pub crash_loop_after: u32,
    /// The wait before each restart while the status is `CrashLoop` (#150: a helper that fails at every start, for
    /// example while a vendor library returns an error at every read, is not restarted every minute for hours).
    pub crash_loop_retry: Duration,
    /// A run at least this long resets the failure count.
    pub stable_run: Duration,
    /// After a resume and before the first start: the time between two service snapshots of the settle phase
    /// (DEC-91, DEC-103).
    pub settle_interval: Duration,
    /// After a resume and before the first start: the longest settle phase; the last snapshot is then the
    /// reference whatever it shows.
    pub settle_cap: Duration,
    /// Before the first helper start of the broker process (DEC-103, DEC-259): how long the services must stay
    /// unchanged before the settle phase ends. At boot, programs that start with Windows install drivers and
    /// services for some seconds after the broker starts (item 446: a vendor utility's transient kernel driver
    /// installed 90 ms after a reference taken from two equal snapshots 1 s apart). Zero: two consecutive equal
    /// snapshots end the phase, the rule after a resume.
    pub first_quiet: Duration,
    /// RS-3: how long the hub may have no subscriber before the helper is stopped (and not started).
    pub idle_after: Duration,
    /// RS-3: how often the hub's subscribers are looked at.
    pub listener_check: Duration,
    /// Item 304 (follow-up review L2): the records of readings, and their span, that make a
    /// field of the Ryzen Master record reported ([`Learner`]).
    pub evidence: Evidence,
}

impl Timings {
    pub const PRODUCTION: Timings = Timings {
        init_timeout: Duration::from_secs(30),
        heartbeat: Duration::from_secs(3),
        stop_wait: Duration::from_secs(5),
        recheck: Duration::from_secs(60),
        config_retry: Duration::from_secs(600),
        backoff_base: Duration::from_secs(1),
        backoff_max: Duration::from_secs(60),
        crash_loop_after: 5,
        crash_loop_retry: Duration::from_secs(600),
        stable_run: Duration::from_secs(60),
        settle_interval: Duration::from_secs(1),
        settle_cap: Duration::from_secs(30),
        first_quiet: Duration::from_secs(10),
        idle_after: Duration::from_secs(60),
        listener_check: Duration::from_secs(1),
        evidence: Evidence::PRODUCTION,
    };

    /// The delay before restart number `failures` (1, 2, ...).
    pub fn backoff(&self, failures: u32) -> Duration {
        let factor = 1u32
            .checked_shl(failures.saturating_sub(1).min(16))
            .unwrap_or(u32::MAX);
        self.backoff_base
            .checked_mul(factor)
            .unwrap_or(self.backoff_max)
            .min(self.backoff_max)
    }
}

/// The machine facts the supervisor consults.
pub trait Machine: Send {
    /// The SDK folder: `Ok(None)` when it is not configured; an error when the setting cannot be trusted.
    fn sdk_dir(&mut self) -> Result<Option<String>, String>;
    /// The driver pre-flight: `Err(why)` is `DriverNotRunning`.
    fn preflight(&mut self) -> Result<(), String>;
    /// The source's switch in the service's configuration file (item 499: `[vendors] rmsdk` or `pawnio`,
    /// [`super::settings::vendor_switch`]): `Auto` when there is no file; an error when the file is refused or
    /// rejected, or when its read does not end within a bounded wait (review R499-1: another process can hold the
    /// file; the supervisor's thread is never held by it). Required, with no default, so that no machine leaves an
    /// administrator's `off` unread.
    fn switch(&mut self) -> Result<VendorMode, String>;
    /// A snapshot of the services ([`Snapshot::take`] in production).
    fn snapshot(&mut self) -> Snapshot;
    /// Where the disabled state is kept.
    fn store(&mut self) -> &mut dyn DisabledStore;
    /// Writes an event-log error (and the log line).
    fn error_event(&mut self, text: &str);
    /// Writes an Information state event ([`super::notice::id::STATE`]; and the log line).
    fn info_event(&mut self, text: &str);
    /// Writes the Information event of the PawnIO helper's Super I/O chip IDs ([`super::notice::id::CHIP_IDS`],
    /// HRS-5; and the log line). Another id than the state events, which the staged checks read as the newest state;
    /// required, with no default, so that no machine can write it as a state event (R429-F06).
    fn chip_ids_event(&mut self, text: &str);
    /// Writes the Information event of a bus the PawnIO helper holds after its failed cycles
    /// ([`super::notice::id::BUS_HELD`], item 473; and the log line). Its own id, for the reason of
    /// [`Machine::chip_ids_event`], and required with no default for the same one.
    fn bus_held_event(&mut self, text: &str);
    /// The helper's source (`rmsdk` unless the machine says otherwise).
    fn source(&self) -> Source {
        Source::Rmsdk
    }
    /// The clock of the supervisor's waits between runs (`Run::idle_resumable`, `Run::wait_for_listener`) and of its
    /// settle phases (`Run::settle_before_start`, a run's phase after a resume): `Instant::now()`, which counts a
    /// sleep of the PC; tests move it forward to stand for one (integration follow-up review SR-02, review SR-02-R1).
    fn now(&self) -> Instant {
        Instant::now()
    }
}

/// The vendor code, the folder setting and the disabled-state setting of a helper source, for events and
/// statuses.
fn names(source: Source) -> (&'static str, &'static str, &'static str) {
    match source {
        Source::Pawnio => ("PawnIO", "PawnioDir", "PawnioDisabled"),
        Source::Rmsdk | Source::Broker => ("the Ryzen Master SDK", "RmsdkDir", "RmsdkDisabled"),
    }
}

/// How the helper process is created.
#[derive(Debug, Clone)]
pub struct Launch {
    /// The executable (absolute; also `lpApplicationName`).
    pub exe: String,
    /// The arguments; the SDK folder is appended.
    pub args: Vec<String>,
    /// The working folder (the install folder).
    pub cwd: String,
    /// The whole environment of the helper.
    pub env: Vec<(String, String)>,
    /// The mitigation policy words at creation.
    pub policy: [u64; 2],
    /// The job's CPU-rate cap.
    pub cpu_percent: u32,
    /// The descriptor of the two anonymous pipes.
    pub pipe_sddl: String,
    /// The executable tried when `exe` does not start (item 217, security review L3: the helpers' copy refused,
    /// for example by an application-control path rule, falls back to `perfy-broker.exe`).
    pub fallback_exe: Option<String>,
}

impl Launch {
    /// The production helper: this executable with `--helper rmsdk --sdk-dir <dir>`, its folder as working
    /// folder, `SystemRoot` and a System32-only `PATH` (the Windows folder from the OS, BC-74), the enabled
    /// helper mitigation set (no dynamic-code prohibition and no Win32k disable: `Device.dll` needs both, M0b.5),
    /// a 25 % CPU cap, and pipes for this process's user only (SYSTEM in production).
    pub fn production() -> Result<Launch, String> {
        let exe = std::env::current_exe().map_err(|e| e.to_string())?;
        let exe = exe.to_str().ok_or("the executable path is not Unicode")?;
        let exe = exe.strip_prefix("\\\\?\\").unwrap_or(exe).to_owned();
        let cwd = exe
            .rsplit_once('\\')
            .map(|(d, _)| d.to_owned())
            .ok_or("the executable has no folder")?;
        let root = perfy_win::oscheck::system_root().map_err(|e| e.to_string())?;
        let me = perfy_win::token::process_user_sid().map_err(|e| e.to_string())?;
        Ok(Launch {
            exe,
            args: ["--helper", "rmsdk", "--sdk-dir"]
                .map(str::to_owned)
                .to_vec(),
            cwd,
            env: vec![
                ("SystemRoot".to_owned(), root.clone()),
                ("PATH".to_owned(), format!("{root}\\System32;{root}")),
            ],
            policy: perfy_win::helper::mitigation_policy(perfy_win::helper::Optional::default()),
            cpu_percent: 25,
            pipe_sddl: format!("O:{me}D:P(A;;FA;;;{me})"),
            fallback_exe: None,
        })
    }

    /// The same launch with `image` as the executable when given (the helpers' copy, item 217), this executable
    /// becoming the fallback; the working folder, and with it the PawnIO modules folder, stays the install folder.
    #[must_use]
    pub fn with_image(mut self, image: Option<String>) -> Launch {
        if let Some(exe) = image {
            self.fallback_exe = Some(std::mem::replace(&mut self.exe, exe));
        }
        self
    }

    /// The PawnIO helper (M9.6): this executable with `--helper pawnio --modules-dir <install folder>\pawnio
    /// --pawnio-dir <dir>`, as [`Launch::production`] otherwise, with the dynamic-code prohibition and the Win32k
    /// disable added (PawnIOLib imports `ntdll` and `kernel32` only; measured by
    /// `hw_the_pawnio_helper_loads_pawniolib_under_its_mitigations_and_refuses_an_unsafe_modules_folder`).
    pub fn pawnio() -> Result<Launch, String> {
        let mut l = Launch::production()?;
        l.args = vec![
            "--helper".to_owned(),
            "pawnio".to_owned(),
            "--modules-dir".to_owned(),
            format!("{}\\pawnio", l.cwd),
            "--pawnio-dir".to_owned(),
        ];
        l.policy = perfy_win::helper::mitigation_policy(perfy_win::helper::Optional {
            prohibit_dynamic_code: true,
            win32k_disable: true,
        });
        Ok(l)
    }

    /// Starts the helper with the SDK folder appended to the arguments, then `extra` ([`Run::helper_args`]).
    fn spawn(
        &self,
        sdk_dir: &str,
        extra: &[String],
    ) -> Result<(Helper, Job, RecordReader, CommandWriter), String> {
        let job = Job::new(JobLimits::helper(self.cpu_percent)).map_err(|e| e.to_string())?;
        let mut args: Vec<&str> = self.args.iter().map(String::as_str).collect();
        args.push(sdk_dir);
        args.extend(extra.iter().map(String::as_str));
        let env: Vec<(&str, &str)> = self
            .env
            .iter()
            .map(|(k, v)| (k.as_str(), v.as_str()))
            .collect();
        let start = |exe: &str| {
            perfy_win::helper::spawn_piped(
                exe,
                &args,
                &self.cwd,
                &env,
                &job,
                self.policy,
                &self.pipe_sddl,
            )
            .map_err(|e| e.to_string())
        };
        let (helper, channel) = match (start(&self.exe), &self.fallback_exe) {
            (Ok(started), _) => started,
            (Err(e), None) => return Err(e),
            (Err(e), Some(fallback)) => start(fallback)
                .map_err(|f| format!("from {}: {e}; from {fallback}: {f}", self.exe))?,
        };
        Ok((helper, job, channel.records, channel.commands))
    }
}

/// A request to the supervisor.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Control {
    /// The system resumed from sleep.
    Resume,
    Stop,
}

/// What a helper's record reader reports.
#[derive(Debug)]
enum Msg {
    Record(Record),
    Malformed(String),
    End,
}

enum Event {
    Control(Control),
    /// A message of the helper of this generation, and when its record reader read it (N1r2b-L01): the flood
    /// limits and the heartbeat judge the helper by its records' arrival, not by when a stalled supervisor
    /// processes them.
    Helper(u64, Instant, Msg),
}

impl Event {
    /// Whether this event may be processed after `deadline` passed: a control, a stale helper's message, or a
    /// message of the helper of `generation` that arrived by then (it was not silent).
    fn arrived_by(&self, generation: u64, deadline: Instant) -> bool {
        match self {
            Event::Control(_) => true,
            Event::Helper(g, at, _) => *g != generation || *at <= deadline,
        }
    }
}

/// The end of a run on records refused for a field (integration security review M1): the field's code
/// ([`super::rmsdk_helper::refusal_code`]) and the detail of the record that ended the run (the field and its value).
#[derive(Debug, Clone, PartialEq, Eq)]
struct Refused {
    code: u32,
    detail: String,
}

/// The refused field that ended a run, from the helper's last status before its own exit, `last`, with its `code`,
/// and the status before it, `before`: an end of a run of records refused for a value outside its range or a limit
/// above its ceiling ([`super::rmsdk_helper::out_of_range_end`]) whose code names a field
/// ([`super::rmsdk_helper::refused_field`]); the detail is that of the record that ended the run when `before` is a
/// refusal's ([`super::rmsdk_helper::NOT_READINGS`]), else the end's. `None` for any other end, a run of records of
/// zeros among them: a state that a new `Init` may clear (item 292 follow-up review L-3).
fn refused_end(
    last: Option<&(ReasonCode, String)>,
    code: u32,
    before: Option<&str>,
) -> Option<Refused> {
    let (reason, detail) = last?;
    if *reason != ReasonCode::Transient || *detail != super::rmsdk_helper::out_of_range_end() {
        return None;
    }
    super::rmsdk_helper::refused_field(code)?;
    let detail = before
        .filter(|d| d.starts_with(super::rmsdk_helper::NOT_READINGS))
        .unwrap_or(detail);
    Some(Refused {
        code,
        detail: detail.to_owned(),
    })
}

/// Whether the run that ended `now` ended on records refused for the same field as the run before it, `previous`
/// (integration security review M1): two runs in a row, each after its own `Init`.
fn refused_again(previous: Option<&Refused>, now: Option<&Refused>) -> bool {
    matches!((previous, now), (Some(p), Some(n)) if p.code == n.code)
}

/// How one helper run ended.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Outcome {
    Stopped,
    /// Stopped because no subscriber listened (RS-3); not a failure.
    Idle,
    Disabled,
    /// Stopped because `config.toml` turned the source off (item 499); not a failure.
    TurnedOff,
    Failed {
        /// The reason the helper reported last, if any.
        reason: Option<ReasonCode>,
        detail: String,
        /// Killed, crashed or misbehaved (as opposed to an orderly exit after an explained failure).
        crash: bool,
        ran_for: Duration,
        /// The helper's own end of a run of records refused for a field ([`refused_end`], integration security
        /// review M1).
        refused: Option<Refused>,
    },
}

/// What the switch of `config.toml` lets a source do (item 499, [`Run::switch_gate`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SwitchGate {
    /// `auto`: the source may start and run.
    On,
    /// `off`: no helper starts, a running one is stopped.
    Off,
    /// No read of the file succeeded in this broker process yet: no helper starts (review R499-1).
    NotRead,
}

/// When a status is written as a state event (SG3B-F05), always within a budget.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Note {
    /// A status the helper sent during a run: when its state or reason differs from the last state event's (a count
    /// in a `Contended` detail changes every second), within the budget of the helper's statuses
    /// (`Run::relay_budget`, item 292 follow-up review I-4: records of zeros among readings make it change every
    /// second, which would use up the supervisor's budget in about 30 s).
    Relay,
    /// When its state or reason differs from the last state event's: the supervisor's own statuses (the gates, the
    /// idle stop, a safety stop).
    Change,
    /// When its text differs from the last state event's: the end of a run, whose cause the helper's statuses before
    /// it do not give when only their detail differs (item 292 follow-up review L-1: a crash during a run of records
    /// of zeros, both `Unavailable{Transient}`). An end that repeats the last event is not written again (the
    /// helper's own failure before its exit, the same crash again before any other event).
    NewText,
    /// Always: the evidence of a verified start and the end of a settle phase.
    Always,
    /// Always, within the budget of the helper's statuses (`Run::relay_budget`): a line the helper's own status asks
    /// for, the un-learning of a field (item 304 follow-up review N2: from the supervisor's budget, a helper that
    /// sends such statuses could empty it and leave out the evidence of a start, the ends of runs and the holds).
    HelperLine,
}

/// Most changes a settle phase keeps for its log line.
const SETTLE_CHANGES_KEPT: usize = 20;

/// Most times one settle phase starts again for a late snapshot ([`Run::settle_step`], review SR-R2-01); a `Resume`
/// event gives the phase this many again. One sleep of the PC needs one, and its `Resume` event follows. Beyond them
/// a late snapshot is compared as any other, so the phase ends on its rule ([`Settle`]) or at its cap: with snapshots
/// that are all slower than the heartbeat (a loaded or failing service manager), the restarts would otherwise go on
/// for ever, the source would stay `Starting`, and a run's phase would never take its events (its `Stop` included).
/// Each restart starts the cap again, so without a `Resume` a phase lasts at most about this many caps plus one, and
/// its snapshots. A run that ends during its phase leaves the resume to the next start, whose phase has as many again:
/// one `Resume` can lead to twice this many restarts and two state events.
const SETTLE_RESTARTS: u32 = 3;

/// What a settle phase followed, in its log line.
const AFTER_RESUME: &str = "a resume";
const AFTER_BROKER_START: &str = "the broker started";
const AFTER_IDLE_RESUME: &str = "a resume while idle";
/// The daily start of a hold (item 306, [`HOLD_RETRY`]); short enough for [`settling_detail`] (follow-up review
/// L5: "a day held not supported" made it 65 characters, over the wire's 64).
const AFTER_HOLD: &str = "a day held";

/// The status detail while the services settle before a start, after `after` (one of the `AFTER_*` texts): within
/// the wire's [`DETAIL_LEN`] for each of them.
fn settling_detail(after: &str) -> String {
    format!("waiting for the services to settle after {after}")
}

/// Item 306 (DEC-222): how long the source holds `NotSupported` ([`Run::hold_not_supported`]) before the supervisor
/// starts the helper again to see whether the field is still refused: one `Init` a day, besides a resume and a broker
/// start, after the settle phase of a start after a resume (DEC-91, TM-20), on the supervisor's clock
/// ([`Machine::now`], which counts a sleep of the PC). A run that ends on the same field holds the source again.
pub const HOLD_RETRY: Duration = Duration::from_secs(24 * 60 * 60);

/// What the hold's status detail puts after the refused record's detail: the daily start ([`HOLD_RETRY`]; item 306).
/// The staged steps know the hold's state by it (`$script:PerfyHoldSuffix`, `scripts/admin/PerfyAdmin.psm1`).
pub const HOLD_SUFFIX: &str = "; retried in 24 h";

/// The hold's status detail (item 306): the refused record's detail without the helper's `GetCPUParameters: `
/// ([`super::rmsdk_helper::CALL`]), then [`HOLD_SUFFIX`], within the wire's [`DETAIL_LEN`] printable ASCII
/// characters (the record's detail is cut first, so the daily start always shows): "not readings (SoC voltage
/// 2.3 V); retried in 24 h".
fn hold_detail(record: &str) -> String {
    let record = record
        .strip_prefix(super::rmsdk_helper::CALL)
        .unwrap_or(record);
    let room = DETAIL_LEN.saturating_sub(HOLD_SUFFIX.len());
    let mut detail: String = record
        .chars()
        .map(|c| if (' '..='~').contains(&c) { c } else { '?' })
        .take(room)
        .collect();
    detail.push_str(HOLD_SUFFIX);
    detail
}

/// The start of the idle status's detail (RS-3); the number of seconds of [`Timings::idle_after`] follows.
pub const IDLE_PREFIX: &str = "idle: no collector for ";

/// The idle status's detail: "idle: no collector for 60 s".
fn idle_detail(idle_after: Duration) -> String {
    format!("{IDLE_PREFIX}{} s", idle_after.as_secs())
}

/// RS-3: whether a helper may run, from the hub's subscribers over time. A subscriber attached, or one that came
/// since the last look, is a subscriber seen now; the helper may run until [`Timings::idle_after`] after the last
/// one seen. The supervisor's start counts as one seen then.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Listening {
    seen: Instant,
    /// The hub's subscription count at the last look.
    subscriptions: u64,
}

impl Listening {
    fn new(now: Instant, audience: Audience) -> Listening {
        Listening {
            seen: now,
            subscriptions: audience.subscriptions,
        }
    }

    /// Takes the hub's `audience` looked at `now`; returns whether a subscriber was seen within `idle_after`.
    fn observe(&mut self, now: Instant, audience: Audience, idle_after: Duration) -> bool {
        if audience.attached > 0 || audience.subscriptions != self.subscriptions {
            self.seen = self.seen.max(now);
        }
        self.subscriptions = audience.subscriptions;
        now.saturating_duration_since(self.seen) < idle_after
    }
}

/// The settle phase after a resume (DEC-91, SG3B-F03) and before the first helper start of the broker process
/// (DEC-103): the services are snapshotted every [`Timings::settle_interval`] until two consecutive snapshots are
/// equal ([`compare`] finds no difference at all, foreign changes included) and the services have been unchanged
/// for the
/// phase's quiet period (zero after a resume, [`Timings::first_quiet`] at the first start, DEC-259), or until
/// [`Timings::settle_cap`] has passed; the last snapshot is the reference of the window. The differences seen
/// meanwhile (Plug and Play enumeration at boot or re-enumeration after the wake, drivers starting, programs that
/// start with Windows installing their own drivers) are logged, not treated as side effects: the SDK has not been
/// initialised (or re-initialised) yet.
#[derive(Debug)]
struct Settle {
    started: Instant,
    /// How long the services must stay unchanged ([`Timings::first_quiet`] or zero).
    quiet: Duration,
    /// When the services last changed: the snapshot that first showed the current state (the phase's start while
    /// they have not changed).
    since: Instant,
    last: Snapshot,
    snapshots: u32,
    changes: Vec<String>,
    /// Changes beyond [`SETTLE_CHANGES_KEPT`], counted only.
    more: usize,
    /// The times the phase started again for a late snapshot since its start or the last `Resume` event, at most
    /// [`SETTLE_RESTARTS`].
    restarts: u32,
}

/// How a settle phase ended.
#[derive(Debug)]
struct Settled {
    /// The reference snapshot of the resume window (the last one taken).
    reference: Snapshot,
    /// From the first snapshot to the reference.
    took: Duration,
    snapshots: u32,
    /// The cap was reached before the phase's end condition held.
    capped: bool,
    /// [`Settle::quiet`].
    quiet: Duration,
    changes: Vec<String>,
    more: usize,
    /// [`Settle::restarts`].
    restarts: u32,
}

/// One step of a settle phase.
#[derive(Debug)]
enum SettleStep {
    Wait(Settle),
    Done(Settled),
}

impl Settle {
    fn new(now: Instant, first: Snapshot, quiet: Duration) -> Settle {
        Settle {
            started: now,
            quiet,
            since: now,
            last: first,
            snapshots: 1,
            changes: Vec::new(),
            more: 0,
            restarts: 0,
        }
    }

    /// Takes the snapshot `next`, taken at `now`.
    fn observe(mut self, now: Instant, next: Snapshot, cap: Duration) -> SettleStep {
        self.snapshots = self.snapshots.saturating_add(1);
        // Equal means no difference at all: a foreign change (BC-2512) also keeps the phase settling.
        let found = compare(&self.last, &next);
        let stable = found.is_empty();
        let changes = found.into_changes();
        for c in changes {
            if self.changes.contains(&c) {
                continue;
            }
            if self.changes.len() < SETTLE_CHANGES_KEPT {
                self.changes.push(c);
            } else {
                self.more = self.more.saturating_add(1);
            }
        }
        if !stable {
            self.since = now;
        }
        let quiet = stable && now.saturating_duration_since(self.since) >= self.quiet;
        let took = now.saturating_duration_since(self.started);
        if quiet || took >= cap {
            return SettleStep::Done(Settled {
                reference: next,
                took,
                snapshots: self.snapshots,
                capped: !quiet,
                quiet: self.quiet,
                changes: self.changes,
                more: self.more,
                restarts: self.restarts,
            });
        }
        self.last = next;
        SettleStep::Wait(self)
    }
}

impl Settled {
    /// The log line of the settle phase (an Information state event) of the source `name`; `after`: what it
    /// followed ([`AFTER_RESUME`], [`AFTER_BROKER_START`], [`AFTER_IDLE_RESUME`] or [`AFTER_HOLD`]).
    fn text(&self, name: &str, after: &str) -> String {
        let quiet = self.quiet.as_secs_f64();
        let how = match (self.capped, self.quiet.is_zero()) {
            (true, true) => {
                "the cap was reached before two consecutive snapshots were equal".to_owned()
            }
            (true, false) => {
                format!("the cap was reached before the services were unchanged for {quiet:.1} s")
            }
            (false, true) => "two consecutive snapshots were equal".to_owned(),
            (false, false) => format!("the services were unchanged for {quiet:.1} s"),
        };
        let restarts = match self.restarts {
            0 => String::new(),
            1 => "; started again once after a late snapshot".to_owned(),
            n => format!("; started again {n} times after late snapshots"),
        };
        let mut text = format!(
            "{name}: the services settled {:.1} s after {after} ({} snapshots; {how}{restarts})",
            self.took.as_secs_f64(),
            self.snapshots
        );
        if !self.changes.is_empty() {
            text.push_str("; changes while settling (not side effects): ");
            text.push_str(&self.changes.join("; "));
            if self.more > 0 {
                text.push_str(&format!("; {} more", self.more));
            }
        }
        text
    }
}

/// Whether a helper's exit `code` is one the helper gives itself after its last status (item 292 review L2): `OK`
/// (stopped, or the broker's end closed) or `FAILED` (a failure it reported), from [`super::rmsdk_helper::exit`],
/// which the PawnIO helper shares. Only then does that status explain the end. Any other code is a crash, whatever
/// the helper reported before: an exception (the job's die-on-unhandled-exception limit ends the process with the
/// exception code, such as 0xc0000005), a panic of the main thread (101), a fail-fast (0xc0000409: a CRT or Rust
/// `abort`), the CRT's `_exit(3)` after an `abort` without fault reporting, an exit called by vendor code, a kill,
/// or `u32::MAX` when the exit could not be read. `USAGE` and `BUILT_WITHOUT_FEATURE` are left out: the helper gives
/// them before it loads any vendor code, for arguments the broker builds and for a build the supervisor's own gate
/// stops first, so after a status they mean a broker defect, which is reported with its code (the status itself was
/// published and logged); and 3 is also the code of that CRT `abort`.
fn ends_itself(code: u32) -> bool {
    use super::rmsdk_helper::exit;
    code == u32::from(exit::OK) || code == u32::from(exit::FAILED)
}

/// How a run ended that the helper's last status does not explain (item 292 review L2).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Unexplained {
    /// An exit with a code that is not one of the helper's own after a status ([`ends_itself`]).
    Exit(u32),
    /// Nothing sent in time, "before" or "after" `Running`; the helper was killed.
    Silent(&'static str),
}

/// The detail of a run that ended `how`, after the configuration reason the helper reported last if any (item 292
/// follow-up review I-1: an `Init` that returned false on an unsupported CPU, then a fault or a hang as the vendor DLL
/// unloads), so that the status, `Transient` or `Hung` and then `CrashLoop`, still says why the source cannot run
/// (AGENTS.md §15). The helper exits right after a configuration reason, so its silence then is an exit that did not
/// come. Each detail fits the wire's 64 characters.
fn unexplained_detail(last: Option<ReasonCode>, how: Unexplained) -> String {
    match (last.filter(|reason| is_configuration(*reason)), how) {
        (Some(reason), Unexplained::Exit(code)) => {
            format!("{reason:?}, then exited with code {code:#x}")
        }
        (Some(reason), Unexplained::Silent(_)) => {
            format!("{reason:?}, then did not exit and was stopped")
        }
        (None, Unexplained::Exit(code)) => format!("the helper exited with code {code:#x}"),
        (None, Unexplained::Silent(phase)) => {
            format!("the helper sent nothing in time ({phase} Running) and was stopped")
        }
    }
}

/// The helper's deadline after a step of `step` between two looks of a run's loop at the clock (item 292 security
/// review F2, integration follow-up review SR-03). The loop looks at least every `normal` ([`Timings::listener_check`]),
/// so a step longer than twice that spans a sleep of the PC, which `Instant` counts and during which the helper could
/// not send either, or a supervisor held that long (a snapshot, an event-log write). The deadline moves by the whole
/// step, so that the helper keeps at least its heartbeat of awake time after the thaw. The step also holds the awake
/// part of the wait before the freeze (up to one look interval), so a supervisor held, not frozen, gives the helper up
/// to one look interval more before a hang is judged. A deadline armed after work that can hold the supervisor (the
/// comparison at `Running`, the end of a settle phase) starts the next step where it was armed, so that work is not
/// added to it again (review SR-R2-03: the helper had its heartbeat plus that work of silence before a hang was judged).
/// Before SR-03 it moved only after a step longer than the
/// heartbeat (3 s): a freeze of 2 to 3 s that began up to a second after the helper's last record left the deadline in
/// the past at the thaw, and the first look killed the helper as `Hung`. Moving it by the step's excess over a normal
/// one (SR-03) left the helper 2 s, not 3 s, of awake time after a freeze that began just after its last record (review
/// SR-03-R1): a first read after a wake slower than that, while a driver re-initialises, ended the run as `Hung`.
fn after_step(deadline: Instant, step: Duration, normal: Duration) -> Instant {
    if step <= normal.saturating_mul(2) {
        return deadline;
    }
    deadline.checked_add(step).unwrap_or(deadline)
}

/// Configuration reasons: retried after [`Timings::config_retry`], not counted as crashes.
fn is_configuration(reason: ReasonCode) -> bool {
    matches!(
        reason,
        ReasonCode::HashNotAllowListed
            | ReasonCode::VersionNotAllowListed
            | ReasonCode::SignatureInvalid
            | ReasonCode::UnsafeDirectoryAcl
            | ReasonCode::VendorRuntimeMissing
            | ReasonCode::NotPresent
            | ReasonCode::NotSupported
    )
}

/// Events queued between the record reader (and the control calls) and the supervisor thread (T5-F02): a full
/// queue blocks the reader, so the helper's pipe applies backpressure and a stalled supervisor (a snapshot, an
/// event-log write) never makes the broker grow. A control call waits while it is full; the supervisor drains it
/// in every state.
pub const RECORD_QUEUE: usize = 256;

/// Samples a run may drop at once before it ends as malformed (T5-F02): ten bursts. A well-behaved helper sends at
/// most a sixth of [`SampleBucket::RATE`] and never drops one.
pub const MAX_DROPPED: u64 = 10 * SampleBucket::BURST;

/// The drops a run may still take (N1r2b-L02): each dropped sample takes one; the allowance refills a sixth of
/// [`SampleBucket::RATE`] a second up to [`MAX_DROPPED`]. A flood that keeps the sample bucket empty and sends more
/// than that much excess ends the run; drops spread over a long run (stalls, a burst now and then) never add up.
pub type DropAllowance = Bucket<{ SampleBucket::RATE / 6 }, MAX_DROPPED>;

/// The event queue of a supervisor ([`RECORD_QUEUE`]).
fn events() -> (SyncSender<Event>, Receiver<Event>) {
    sync_channel(RECORD_QUEUE)
}

/// Starts a record reader thread named `name` running the closure ([`spawn_reader`]; tests give one that fails,
/// because a thread spawn cannot be made to fail for real, BC-2917).
type ReaderSpawn = fn(String, Box<dyn FnOnce() + Send>) -> std::io::Result<JoinHandle<()>>;

fn spawn_reader(name: String, f: Box<dyn FnOnce() + Send>) -> std::io::Result<JoinHandle<()>> {
    std::thread::Builder::new().name(name).spawn(f)
}

/// A running supervisor thread.
pub struct Supervisor {
    events: SyncSender<Event>,
    thread: Option<JoinHandle<()>>,
}

impl Supervisor {
    /// Starts the supervision of the Ryzen Master helper. `with_feature`: whether this build has the shim.
    pub fn start(
        machine: Box<dyn Machine>,
        launch: Launch,
        hub: Arc<Hub>,
        timings: Timings,
        with_feature: bool,
    ) -> Result<Supervisor, String> {
        Supervisor::start_inner(machine, launch, hub, timings, with_feature, spawn_reader)
    }

    /// [`Supervisor::start`] with each helper's record reader started by `spawn_reader`.
    fn start_inner(
        machine: Box<dyn Machine>,
        launch: Launch,
        hub: Arc<Hub>,
        timings: Timings,
        with_feature: bool,
        spawn_reader: ReaderSpawn,
    ) -> Result<Supervisor, String> {
        let (tx, rx) = events();
        let events = tx.clone();
        let source = machine.source();
        let hub_audience = hub.audience();
        let thread = std::thread::Builder::new()
            .name(format!("perfy-{}-supervisor", source.name()))
            .spawn(move || {
                let mut run = Run {
                    source,
                    machine,
                    launch,
                    hub,
                    timings,
                    events: rx,
                    sender: tx,
                    spawn_reader,
                    generation: 0,
                    noted: None,
                    noted_text: String::new(),
                    budget: Budget::new(),
                    relay_budget: Budget::new(),
                    chip_budget: Budget::new(),
                    chip_line: String::new(),
                    held_budget: Budget::new(),
                    held_line: String::new(),
                    settle: Some(AFTER_BROKER_START),
                    listening: Listening::new(Instant::now(), hub_audience),
                    refused: None,
                    learner: Learner::new(timings.evidence, Reported::NONE, Reported::NONE),
                    origin: Instant::now(),
                    published: false,
                    switch: None,
                    switch_error: String::new(),
                };
                run.main(with_feature);
            })
            .map_err(|e| e.to_string())?;
        Ok(Supervisor {
            events,
            thread: Some(thread),
        })
    }

    /// Tells the supervisor that the system resumed: the helper re-initialises the SDK.
    pub fn resume(&self) {
        let _ = self.events.send(Event::Control(Control::Resume));
    }

    /// Stops the helper (`Stop`, then the job is closed) and the supervisor thread.
    pub fn stop(mut self) {
        self.shutdown();
    }

    fn shutdown(&mut self) {
        let _ = self.events.send(Event::Control(Control::Stop));
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

impl Drop for Supervisor {
    fn drop(&mut self) {
        self.shutdown();
    }
}

struct Run {
    source: Source,
    machine: Box<dyn Machine>,
    launch: Launch,
    hub: Arc<Hub>,
    timings: Timings,
    events: Receiver<Event>,
    sender: SyncSender<Event>,
    /// Starts each helper's record reader ([`spawn_reader`]).
    spawn_reader: ReaderSpawn,
    generation: u64,
    /// The state and reason of the last state event (written, or left out by the budget).
    noted: Option<(State, Option<ReasonCode>)>,
    /// The text of that event ([`Note::NewText`]).
    noted_text: String,
    /// The budget of the supervisor's own events: the evidence of a verified start, the end of each run, the gates,
    /// the flood errors.
    budget: Budget,
    /// The budget of the helper's statuses during a run ([`Note::Relay`], item 292 follow-up review I-4), so that a
    /// status that changes every second cannot use up the other.
    relay_budget: Budget,
    /// The budget of the chip IDs events ([`Run::chip_ids`]), apart from the state events' budgets.
    chip_budget: Budget,
    /// The last chip IDs line written as an event (empty: none yet), kept across helper runs.
    chip_line: String,
    /// The budget of the held-bus events ([`Run::bus_held`], item 473), apart from the others.
    held_budget: Budget,
    /// The last held-bus line written as an event since the helper last started or was told to `Resume` (empty: none
    /// yet). A start or `Resume` ends the helper's holds, so a hold after it is a new fact (review of items 472 and
    /// 473, R-1).
    held_line: String,
    /// The next helper start settles first, after what (DEC-103: no start was attempted by this process yet; RS-3:
    /// a resume while idle).
    settle: Option<&'static str>,
    /// RS-3: the subscribers seen.
    listening: Listening,
    /// The end of the last run when it was on records refused for a field (integration security review M1): a second
    /// such end in a row on the same field holds the source `NotSupported` ([`Run::hold_not_supported`]).
    refused: Option<Refused>,
    /// Item 304 (DEC-220): the fields the Ryzen Master samples of this broker process reported ([`Learner`]: enough
    /// records of readings, follow-up review L2) and those its helper un-learned (follow-up review L3), passed to each
    /// helper start (`--reported <bits> --unlearned <bits>`, [`Run::helper_args`]) so that a helper started again
    /// refuses a reading of 0 in them from its first record: a restart after a run of skipped records may meet the SDK
    /// still failing, as the restarts of #152 did on 2026-11-06. A hold forgets its field only
    /// ([`Run::hold_not_supported`], follow-up review L1), so that the start ending the hold learns that field again
    /// while the others keep refusing their zeros. Empty for the PawnIO source.
    learner: Learner,
    /// The origin of the learner's clock (`Instant`, which counts a sleep of the PC).
    origin: Instant,
    /// Whether the current or last run published a sample (item 306 follow-up review I2).
    published: bool,
    /// Item 499: the source's switch in `config.toml` as last read from an accepted file (a missing file is `auto`);
    /// `None` until one is: no helper starts before a read of the file succeeded in this broker process (review R499-1:
    /// a file held open by another process must not start a source an administrator turned off). A refused or
    /// rejected read later keeps it ([`Run::switch_gate`]).
    switch: Option<VendorMode>,
    /// The error of the last refused or rejected read of that file, written as an event (empty: none since the
    /// last accepted read).
    switch_error: String,
}

/// A running helper: the job (dropping it kills the helper), the process and the command pipe.
struct Child {
    helper: Helper,
    job: Option<Job>,
    commands: CommandWriter,
}

impl Child {
    /// Kills the helper and waits for its end (TerminateProcess only starts it): the after snapshot of
    /// [`Run::run_helper`] follows. Returns at once for a helper that already exited.
    fn kill(&mut self) {
        let _ = self.helper.kill(1);
        self.job = None;
        let _ = self.helper.wait(30_000);
    }
}

impl Run {
    /// Publishes the source's status and, for every state but `Starting`, writes a state event when the state or
    /// the reason changed (SG3B-F05: the staged upgrade reads them as evidence).
    fn publish(&mut self, state: State, reason: Option<ReasonCode>, code: u32, detail: &str) {
        self.publish_as(state, reason, code, detail, Note::Change);
    }

    /// [`Self::publish`], the state event written by `rule`.
    fn publish_as(
        &mut self,
        state: State,
        reason: Option<ReasonCode>,
        code: u32,
        detail: &str,
        rule: Note,
    ) {
        self.hub
            .status(self.source, Status::new(state, reason, code, detail));
        if state != State::Starting {
            let why = reason.map(|r| format!(" ({r:?})")).unwrap_or_default();
            let name = self.source.name();
            let text = if detail.is_empty() {
                format!("{name}: {state:?}{why}")
            } else {
                format!("{name}: {state:?}{why}: {detail}")
            };
            self.note(state, reason, rule, &text);
        }
    }

    /// Publishes a status the helper sent during a run ([`Note::Relay`]).
    fn relay(&mut self, state: State, reason: Option<ReasonCode>, code: u32, detail: &str) {
        self.publish_as(state, reason, code, detail, Note::Relay);
    }

    /// Writes a state event within its budget, when `rule` says so.
    fn note(&mut self, state: State, reason: Option<ReasonCode>, rule: Note, text: &str) {
        let repeated = match rule {
            Note::Relay | Note::Change => self.noted == Some((state, reason)),
            Note::NewText => self.noted_text == text,
            Note::Always | Note::HelperLine => false,
        };
        if repeated {
            return;
        }
        self.noted = Some((state, reason));
        text.clone_into(&mut self.noted_text);
        let now = Instant::now();
        let taken = if matches!(rule, Note::Relay | Note::HelperLine) {
            self.relay_budget.take(now)
        } else {
            self.budget.take(now)
        };
        match taken {
            Some(0) => self.machine.info_event(text),
            Some(n) => self
                .machine
                .info_event(&format!("{text} ({n} earlier state events left out)")),
            None => {}
        }
    }

    /// Waits `d` for a stop; other events are dropped (stale helper messages). No helper runs meanwhile, so a resume
    /// makes the next start settle first (DEC-91; item 292 security review F1: a resume during a backoff or a gate's
    /// wait was dropped, and the next start initialised the SDK while devices re-enumerate). Returns `true` when a
    /// stop arrived.
    fn idle(&mut self, d: Duration) -> bool {
        self.idle_resumable(d, None)
    }

    /// As [`Self::idle`]; with `after_resume`, a system resume also shortens what is left of the wait to at most
    /// that (#150 review L1: a crash loop's 10-minute wait, so that a driver repaired by a restart or an update is
    /// tried again soon after the wake, not at once: the services settle first, BC-2906). A wait that ends a heartbeat
    /// late spanned a sleep of the PC ([`Self::woke`]).
    fn idle_resumable(&mut self, d: Duration, after_resume: Option<Duration>) -> bool {
        let mut deadline = self.machine.now() + d;
        loop {
            let now = self.machine.now();
            let left = deadline.saturating_duration_since(now);
            if left.is_zero() {
                self.woke(deadline, now, AFTER_RESUME);
                return false;
            }
            match self.events.recv_timeout(left) {
                Ok(Event::Control(Control::Stop)) => return true,
                Ok(Event::Control(Control::Resume)) => {
                    self.settle.get_or_insert(AFTER_RESUME);
                    if let Some(shorter) = after_resume {
                        deadline = deadline.min(self.machine.now() + shorter);
                    }
                }
                Ok(_) => {}
                Err(RecvTimeoutError::Timeout) => {
                    let now = self.machine.now();
                    self.woke(deadline, now, AFTER_RESUME);
                    return false;
                }
                Err(RecvTimeoutError::Disconnected) => return true,
            }
        }
    }

    /// Integration follow-up review SR-02 (BC-2906): a wait due to end at `due` that ended at `now`, later by more than
    /// the heartbeat, spanned a sleep of the PC (`Instant` counts it), so the next start settles first (`after`), as
    /// after a resume. The `Resume` event may come only after such a wait: the start would then have taken its
    /// snapshot right before the spawn, while devices re-enumerate after the wake, and the event, reaching the start
    /// window before the first `Running`, would be dropped. Nothing holds the supervisor inside these waits, so such a
    /// late end is a sleep (or a thread kept off the processors as long, which costs a settle phase only).
    fn woke(&mut self, due: Instant, now: Instant, after: &'static str) {
        if self.late(due, now) {
            self.settle.get_or_insert(after);
        }
    }

    /// Whether a step due at `due` and taken at `now` (both on [`Machine::now`]) came later by more than the heartbeat:
    /// it spanned a sleep of the PC, which `Instant` counts. In a settle phase a snapshot completed that late starts
    /// the phase again ([`Self::settle_step`]).
    fn late(&self, due: Instant, now: Instant) -> bool {
        now.saturating_duration_since(due) > self.timings.heartbeat
    }

    /// Item 499: what the switch of `config.toml`, read now ([`Machine::switch`]), lets the source do. A refused or
    /// rejected read keeps the switch read last ([`Run::switch`]); before any read succeeded it holds the source. Each
    /// new error text is an error event, within the state events' budget.
    fn switch_gate(&mut self) -> SwitchGate {
        match self.machine.switch() {
            Ok(mode) => {
                self.switch = Some(mode);
                self.switch_error.clear();
            }
            Err(e) if e != self.switch_error => {
                let name = self.source.name();
                let text = match self.switch {
                    Some(mode) => format!(
                        "{name}: config.toml is ignored and the switch stays \"{}\": {e}",
                        mode.as_str()
                    ),
                    None => format!(
                        "{name}: config.toml is not read, so no helper starts until it is: {e}"
                    ),
                };
                self.budgeted_error(&text);
                self.switch_error = e;
            }
            Err(_) => {}
        }
        match self.switch {
            Some(VendorMode::Auto) => SwitchGate::On,
            Some(VendorMode::Off) => SwitchGate::Off,
            None => SwitchGate::NotRead,
        }
    }

    /// Publishes the status of a source the switch holds ([`Run::switch_gate`]): `Disabled{DisabledByConfig}` when it
    /// is `off` (review R499-4: with the error of the last read when the file is ignored now, so that an edit that
    /// was rejected shows), `Unavailable{Transient}` while no read succeeded. The detail holds the error without the
    /// file's path ([`DETAIL_LEN`] bytes); the error event has it in full.
    fn publish_switch(&mut self, gate: SwitchGate) {
        let name = self.source.name();
        let error = self
            .switch_error
            .split_once("config.toml: ")
            .map_or(self.switch_error.as_str(), |(_, why)| why);
        let (state, reason, detail) = match gate {
            SwitchGate::Off if error.is_empty() => (
                State::Disabled,
                ReasonCode::DisabledByConfig,
                format!("[vendors] {name} = \"off\" in config.toml"),
            ),
            SwitchGate::Off => (
                State::Disabled,
                ReasonCode::DisabledByConfig,
                format!("{name} = \"off\" kept; config.toml: {error}"),
            ),
            SwitchGate::NotRead | SwitchGate::On => (
                State::Unavailable,
                ReasonCode::Transient,
                format!("config.toml not read yet: {error}"),
            ),
        };
        self.publish(state, Some(reason), 0, &detail);
    }

    /// RS-3: whether a subscriber was seen within [`Timings::idle_after`] (the hub looked at now).
    fn wanted(&mut self) -> bool {
        self.listening
            .observe(Instant::now(), self.hub.audience(), self.timings.idle_after)
    }

    /// RS-3: no subscriber listened for [`Timings::idle_after`] and no helper runs. Publishes the idle status, then
    /// waits until a subscriber is seen (the hub looked at every [`Timings::listener_check`]). A resume meanwhile
    /// makes the next start settle first (DEC-91: the devices may still re-enumerate when a collector connects
    /// soon after the wake), and so does a look a heartbeat later than due ([`Self::woke`]: a sleep of the PC, whose
    /// `Resume` event may come after the collector). Returns `true` on a stop.
    fn wait_for_listener(&mut self) -> bool {
        // A subscriber that came while the helper was being stopped: no idle status, the gates and the start.
        if self.wanted() {
            return false;
        }
        self.publish(
            State::Unavailable,
            Some(ReasonCode::Transient),
            0,
            &idle_detail(self.timings.idle_after),
        );
        let mut due = self.machine.now() + self.timings.listener_check;
        loop {
            match self.events.recv_timeout(self.timings.listener_check) {
                Ok(Event::Control(Control::Stop)) | Err(RecvTimeoutError::Disconnected) => {
                    return true;
                }
                Ok(Event::Control(Control::Resume)) => {
                    self.settle.get_or_insert(AFTER_IDLE_RESUME);
                }
                // A stale helper's message: no helper runs.
                Ok(Event::Helper(..)) | Err(RecvTimeoutError::Timeout) => {}
            }
            let now = self.machine.now();
            self.woke(due, now, AFTER_IDLE_RESUME);
            due = now + self.timings.listener_check;
            if self.wanted() {
                return false;
            }
        }
    }

    fn main(&mut self, with_feature: bool) {
        if !with_feature {
            self.publish(
                State::Unavailable,
                Some(ReasonCode::BuiltWithoutFeature),
                0,
                "perfy-broker was built without feature rmsdk",
            );
            while !self.idle(self.timings.recheck) {}
            return;
        }
        let mut failures = 0u32;
        loop {
            match self.machine.store().disabled() {
                Ok(None) => {}
                Ok(Some(why)) => {
                    self.publish(
                        State::Disabled,
                        Some(ReasonCode::UnexpectedSideEffect),
                        0,
                        &stop_detail(&why),
                    );
                    if self.idle(self.timings.recheck) {
                        return;
                    }
                    continue;
                }
                Err(e) => {
                    // The window labels a stop's detail "What changed" (item 497): this one says that it is not
                    // known.
                    self.publish(
                        State::Disabled,
                        Some(ReasonCode::UnexpectedSideEffect),
                        0,
                        &format!("not known: the stored stop cannot be read: {e}"),
                    );
                    if self.idle(self.timings.recheck) {
                        return;
                    }
                    continue;
                }
            }
            // Item 499: an administrator's `off` holds the source after a recorded safety stop, which stays in view
            // (a side effect of a run the switch ended is one), and before the folder, the pre-flight and a start.
            let gate = self.switch_gate();
            if gate != SwitchGate::On {
                self.publish_switch(gate);
                if self.idle(self.timings.recheck) {
                    return;
                }
                continue;
            }
            let dir = match self.machine.sdk_dir() {
                Ok(Some(dir)) => dir,
                gate => {
                    let (reason, detail) = match gate {
                        Ok(_) => (
                            ReasonCode::NotPresent,
                            format!("{} is not configured", names(self.source).1),
                        ),
                        Err(e) => (ReasonCode::UnsafeDirectoryAcl, e),
                    };
                    self.publish(State::Unavailable, Some(reason), 0, &detail);
                    if self.idle(self.timings.recheck) {
                        return;
                    }
                    continue;
                }
            };
            if let Err(why) = self.machine.preflight() {
                self.publish(
                    State::Unavailable,
                    Some(ReasonCode::DriverNotRunning),
                    0,
                    &why,
                );
                if self.idle(self.timings.recheck) {
                    return;
                }
                continue;
            }
            if !self.wanted() {
                if self.wait_for_listener() {
                    return;
                }
                // The gates again, then the start.
                continue;
            }
            let outcome = self.run_helper(&dir);
            // Integration security review M1 (AGENTS.md section 15): a run that ended on records refused for the same
            // field as the run before it, each after its own `Init`, shows hardware this build's judgement does not
            // take, not a state a new `Init` clears: the source holds `NotSupported` instead of a restart and an
            // `Init` every `UNFILLED_LIMIT` for as long as the broker runs.
            let refused = match &outcome {
                Outcome::Failed {
                    refused,
                    crash: false,
                    ..
                } => refused.clone(),
                _ => None,
            };
            // Item 306 follow-up review I2: a run that published readings ends what the runs before it refused, so
            // that a later refusal needs two runs in a row again (a hold's daily run that read for days would
            // otherwise hold the source again at its first end on the same field).
            if self.published {
                self.refused = None;
            }
            let again = refused_again(self.refused.as_ref(), refused.as_ref());
            self.refused = refused;
            if again {
                let detail = self
                    .refused
                    .as_ref()
                    .map(|r| r.detail.clone())
                    .unwrap_or_default();
                if self.hold_not_supported(&detail) {
                    return;
                }
                continue;
            }
            let (wait, status) = match outcome {
                Outcome::Stopped => return,
                // The gates again: a safety stop, or the switch turned off (item 499).
                Outcome::Disabled | Outcome::TurnedOff => continue,
                // Straight to the wait: the gates are checked when a subscriber comes.
                Outcome::Idle => {
                    if self.wait_for_listener() {
                        return;
                    }
                    continue;
                }
                Outcome::Failed {
                    reason: Some(reason),
                    detail,
                    crash: false,
                    ..
                } if reason == ReasonCode::BuiltWithoutFeature || is_configuration(reason) => {
                    if reason == ReasonCode::BuiltWithoutFeature {
                        self.publish(State::Unavailable, Some(reason), 0, &detail);
                        while !self.idle(self.timings.recheck) {}
                        return;
                    }
                    failures = 0;
                    (self.timings.config_retry, (reason, detail))
                }
                Outcome::Failed {
                    reason,
                    detail,
                    ran_for,
                    ..
                } => {
                    if ran_for >= self.timings.stable_run {
                        failures = 0;
                    }
                    failures = failures.saturating_add(1);
                    let crash_loop = failures >= self.timings.crash_loop_after;
                    let wait = if crash_loop {
                        self.timings.crash_loop_retry
                    } else {
                        self.timings.backoff(failures)
                    };
                    let reason = if crash_loop {
                        ReasonCode::CrashLoop
                    } else {
                        reason.unwrap_or(ReasonCode::Transient)
                    };
                    (wait, (reason, detail))
                }
            };
            // Item 292 follow-up review L-1: the end of a run is written when its text differs from the last state
            // event, so that a crash after the helper's own `Transient` statuses keeps its exit code in the log.
            self.publish_as(
                State::Unavailable,
                Some(status.0),
                failures,
                &status.1,
                Note::NewText,
            );
            let after_resume =
                (status.0 == ReasonCode::CrashLoop).then_some(self.timings.backoff_max);
            if self.idle_resumable(wait, after_resume) {
                return;
            }
        }
    }

    /// Integration security review M1 (AGENTS.md section 15): two runs in a row ended on records refused for the same
    /// field. The source is `Unavailable{NotSupported}` with the detail of the record that ended the last run (the
    /// field and its value) and the daily start ([`hold_detail`]), and no helper starts until a system resume (the
    /// start then settles first, DEC-91; a run that ends on the same field again holds the source again), the next
    /// broker start or, item 306 (DEC-222), [`HOLD_RETRY`] after the hold began on the supervisor's clock: that start
    /// settles first as after a resume ([`AFTER_HOLD`]). Before, only the first two ended the hold, so a PC that
    /// neither slept nor restarted the broker kept the source held after its cause was gone. The clock is read every
    /// [`Timings::recheck`]. Returns `true` on a stop.
    fn hold_not_supported(&mut self, detail: &str) -> bool {
        // Item 304 follow-up review L1: the start that ends the hold learns the held field again; the others stay
        // reported (`Run::learner`).
        if let Some(field) = self
            .refused
            .as_ref()
            .and_then(|r| super::rmsdk_helper::refused_field(r.code))
        {
            self.learner.forget(field);
        }
        self.publish(
            State::Unavailable,
            Some(ReasonCode::NotSupported),
            0,
            &hold_detail(detail),
        );
        let due = self.machine.now().checked_add(HOLD_RETRY);
        loop {
            match self.events.recv_timeout(self.timings.recheck) {
                Ok(Event::Control(Control::Stop)) | Err(RecvTimeoutError::Disconnected) => {
                    return true;
                }
                Ok(Event::Control(Control::Resume)) => {
                    self.settle.get_or_insert(AFTER_RESUME);
                    return false;
                }
                // A stale helper's message: no helper runs.
                Ok(Event::Helper(..)) | Err(RecvTimeoutError::Timeout) => {}
            }
            if due.is_some_and(|due| self.machine.now() >= due) {
                // Item 306: the daily start.
                self.settle.get_or_insert(AFTER_HOLD);
                return false;
            }
        }
    }

    /// The arguments after the SDK folder: for the Ryzen Master helper, the fields its CPU reported to this broker
    /// process and those it un-learned (item 304, `--reported <bits> --unlearned <bits>`, [`Run::learner`]); none for
    /// the PawnIO helper.
    fn helper_args(&self) -> Vec<String> {
        match self.source {
            Source::Rmsdk => vec![
                super::rmsdk_helper::REPORTED_FLAG.to_owned(),
                self.learner.reported().bits().to_string(),
                super::rmsdk_helper::UNLEARNED_FLAG.to_owned(),
                self.learner.unlearned().bits().to_string(),
            ],
            Source::Pawnio | Source::Broker => Vec::new(),
        }
    }

    /// Item 304: the fields a published Ryzen Master sample reports (a record of readings the helper judged, its
    /// dropped fields left out).
    fn learn(&mut self, sample: &perfy_wire::broker::RmSample) {
        if self.source != Source::Rmsdk {
            return;
        }
        let values: perfy_model::rmsdk::Values = sample.values.map(|v| v.map(f64::from));
        let at = Instant::now().saturating_duration_since(self.origin);
        self.learner
            .observe(&values, &Verdict::Keep(Dropped::NONE), at);
    }

    /// Item 304 follow-up review L3: a `Running` status of the Ryzen Master helper that says it un-learned a field
    /// (its code names a field that can be reported, its detail is [`super::rmsdk_helper::unlearned_detail`])
    /// un-learns the field for this broker process, and is published as a `Running` status is, its state event
    /// "rmsdk: Running: Tctl of 0 dropped again: ..." (follow-up review N1: written as "rmsdk: Tctl of 0 ...", the
    /// newest state event of a healthy broker did not start with "rmsdk: Running", which the staged checks require).
    /// Follow-up review N2: written once per field, when the field is not un-learned already, from the budget of the
    /// helper's statuses ([`Note::HelperLine`]). Returns whether the status was one (a repeat included).
    fn unlearned(&mut self, status: &Status) -> bool {
        let Some(field) = super::rmsdk_helper::refused_field(status.code)
            .filter(|f| Reported::can_hold(*f))
            .filter(|f| status.detail == super::rmsdk_helper::unlearned_detail(*f))
            .filter(|_| self.source == Source::Rmsdk)
        else {
            return false;
        };
        // A field un-learned already, or one past the cap of the day (re-review N3): taken, no line.
        let at = Instant::now().saturating_duration_since(self.origin);
        if self.learner.unlearn(field, at) {
            self.publish_as(State::Running, None, 0, &status.detail, Note::HelperLine);
        }
        true
    }

    /// HRS-5: a `Running` status of the PawnIO helper whose detail is exactly the chip IDs line
    /// ([`super::pawnio_helper::ChipIds::detail`]), or a `Starting` one before the start's `Running` (the line of a
    /// start that ends with nothing to read, R476-A1), is not a state: it is written as the event
    /// `pawnio: Super I/O chip IDs ...` of its own id, within its own budget, and published to no client. Only a line
    /// that differs from the last one this broker run wrote is written (R429-F01: a re-detection after a refused
    /// image or an abandoned mutex reads the same words and adds no fact). The budget (30 an hour) is silent when
    /// it is used up: a line that is not written leaves no count, since the text of the event is the exact line the
    /// report reads (R429-F02). Returns whether the status was one.
    fn chip_ids(&mut self, status: &Status) -> bool {
        if self.source != Source::Pawnio
            || status.reason.is_some()
            || status.code != 0
            || !super::pawnio_helper::ChipIds::is_detail(&status.detail)
        {
            return false;
        }
        if status.detail != self.chip_line {
            status.detail.clone_into(&mut self.chip_line);
            if self.chip_budget.take(Instant::now()).is_some() {
                let text = format!("{}: {}", self.source.name(), status.detail);
                self.machine.chip_ids_event(&text);
            }
        }
        true
    }

    /// Item 473 (R452-F3): a `Running` status of the PawnIO helper whose detail is exactly a held-bus line
    /// ([`super::pawnio_helper::held_bus`]: the bus and the error of its last failed cycle) is not a state: the source
    /// stays as it is (Running while the other buses read) and nothing is published. It is written as the event
    /// `pawnio: the <bus> is held after ...` ([`super::pawnio_helper::held_event`]) of its own id, within its own
    /// budget (30 an hour, silent when used up, as the chip IDs'), when the line differs from the last one written
    /// since the helper last started or was told to `Resume` ([`Run::held_line`]): those end its holds, so the same
    /// bus held again with the same error after one is written again (review of items 472 and 473, R-1), while a
    /// repeat within one helper run is not. Before, the helper's `Running` at a hold was relayed without its detail
    /// and nothing named the bus. Returns whether the status was one.
    fn bus_held(&mut self, status: &Status) -> bool {
        if self.source != Source::Pawnio || status.reason.is_some() || status.code != 0 {
            return false;
        }
        let Some((bus, error)) = super::pawnio_helper::held_bus(&status.detail) else {
            return false;
        };
        if status.detail != self.held_line {
            status.detail.clone_into(&mut self.held_line);
            if self.held_budget.take(Instant::now()).is_some() {
                let text = format!(
                    "{}: {}",
                    self.source.name(),
                    super::pawnio_helper::held_event(bus, error)
                );
                self.machine.bus_held_event(&text);
            }
        }
        true
    }

    /// Starts the record reader of the helper of `generation`; an error when its thread could not be created.
    fn read_records(&self, mut reader: RecordReader, generation: u64) -> std::io::Result<()> {
        let tx = self.sender.clone();
        (self.spawn_reader)(
            format!("perfy-{}-records", self.source.name()),
            Box::new(move || {
                let mut buf = [0u8; RECORD_LEN];
                loop {
                    let msg = match reader.read_exact(&mut buf) {
                        Ok(true) => match Record::decode(&buf) {
                            Ok(r) => Msg::Record(r),
                            Err(e) => Msg::Malformed(format!("malformed record: {e}")),
                        },
                        Ok(false) => Msg::End,
                        Err(e) => Msg::Malformed(format!("the record pipe failed: {e}")),
                    };
                    let last = !matches!(msg, Msg::Record(_));
                    if tx
                        .send(Event::Helper(generation, Instant::now(), msg))
                        .is_err()
                        || last
                    {
                        return;
                    }
                }
            }),
        )
        .map(drop)
    }

    /// One helper run. Whatever ends it, the helper is dead before the run returns, and an exit from the start
    /// or resume window (`before` still held: no `Running` was verified since the last snapshot) compares the
    /// services with that snapshot first; a difference takes the disable path whatever the exit reason
    /// (SG3B-F01, BC-31: the check runs after every run of the vendor code, not only after a successful one).
    fn run_helper(&mut self, sdk_dir: &str) -> Outcome {
        let reference = match self.settle.take() {
            Some(after) => match self.settle_before_start(after) {
                // Review R499-2: the switch again once the services settled (10 to 30 s at the first start), right
                // before the spawn; a start it holds back settles again when it comes.
                Some(_) if self.switch_gate() != SwitchGate::On => {
                    self.settle.get_or_insert(after);
                    return Outcome::TurnedOff;
                }
                Some(reference) => reference,
                None => return Outcome::Stopped,
            },
            None => self.machine.snapshot(),
        };
        let mut before = Some(reference);
        self.published = false;
        self.publish(State::Starting, None, 0, "starting the helper");
        let started = Instant::now();
        // Re-review N3: the un-learnings of a day ago end before the start is given its fields.
        self.learner
            .expire(Instant::now().saturating_duration_since(self.origin));
        let extra = self.helper_args();
        let (helper, job, records, commands) = match self.launch.spawn(sdk_dir, &extra) {
            Ok(parts) => parts,
            // CreateProcessW is the last fallible step of the spawn: no helper process existed, so no vendor
            // code ran and there is nothing to compare.
            Err(e) => {
                return Outcome::Failed {
                    reason: None,
                    detail: format!("the helper did not start: {e}"),
                    crash: true,
                    ran_for: started.elapsed(),
                    refused: None,
                };
            }
        };
        self.generation = self.generation.wrapping_add(1);
        let generation = self.generation;
        // R-1 (review of items 472 and 473): a new helper holds no bus yet.
        self.held_line.clear();
        let reading = self.read_records(records, generation);
        let mut child = Child {
            helper,
            job: Some(job),
            commands,
        };
        let outcome = match reading {
            Ok(()) => self.supervise(&mut child, &mut before, generation, started),
            // BC-2917: a helper whose records nobody reads is not supervised (its pipe fills and it would be
            // killed as hung only at the init timeout): the run fails at once, the helper is killed below and, as
            // its vendor code may have run, its window is compared like any other.
            Err(e) => Outcome::Failed {
                reason: None,
                detail: format!("the helper's record reader did not start: {e}"),
                crash: true,
                ran_for: started.elapsed(),
                refused: None,
            },
        };
        // The helper is dead before the after snapshot: no vendor code runs past the comparison.
        child.kill();
        let Some(before) = before else {
            return outcome;
        };
        let effects = side_effects(&before, &self.machine.snapshot());
        if effects.is_empty() {
            return outcome;
        }
        // An idle stop (RS-3) is not the broker's stop: a side effect disables the source as after a failure.
        let stopping = outcome == Outcome::Stopped;
        let disabled = self.disable(&effects, stopping);
        if stopping { Outcome::Stopped } else { disabled }
    }

    /// The first snapshot of a settle phase (at its start or after a `Resume` event): the phase, and when its next
    /// snapshot is due. The phase's start and that due time are read from the clock after the snapshot (review
    /// SR-R2-01): read before it, a snapshot slower than the interval and the heartbeat together made the next one
    /// late, and the phase started again at every step. This snapshot has no due time to be late against, and needs
    /// none: after a sleep during it the phase is as a restart in [`Self::settle_step`] leaves it (this snapshot first,
    /// the cap counted from after it); only the restart count does not show it. `quiet`: [`Settle::quiet`].
    fn settle_begin(&mut self, quiet: Duration) -> (Settle, Instant) {
        let first = self.machine.snapshot();
        let now = self.machine.now();
        (
            Settle::new(now, first, quiet),
            now + self.timings.settle_interval,
        )
    }

    /// One step of a settle phase whose next snapshot was due at `due` (on [`Machine::now`]): the step, and when the
    /// snapshot after it is due (from the clock read after this one). A snapshot completed later than due by more than
    /// the heartbeat ([`Self::late`]) may hold the devices of a wake, whether the PC slept before the snapshot or
    /// during it: it starts the phase again, as a `Resume` event does, and becomes the phase's first snapshot (review
    /// SR-02-R1, BC-2906: the phase's cap is measured with `Instant`, which counts the sleep, so the first snapshot
    /// after a sleep longer than the cap ended the phase and became the reference of the start window while devices
    /// re-enumerate; review SR-R2-02: a sleep that began during a snapshot was not seen). A supervisor held that long
    /// in a run's phase (an event-log write) and a snapshot slower than the heartbeat start it again too, which costs
    /// a longer settle phase only. The restarts are bounded ([`SETTLE_RESTARTS`], review SR-R2-01): the last one
    /// writes a state event, and later late snapshots are compared as any other. The reference is always the last
    /// snapshot before the SDK initialises, so a change the SDK makes stays outside it (TM-20); the bound costs at
    /// most a reference taken while devices still change, a false stop, never a missed side effect.
    fn settle_step(&mut self, settle: Settle, due: Instant) -> (SettleStep, Instant) {
        let snapshot = self.machine.snapshot();
        let now = self.machine.now();
        let next = now + self.timings.settle_interval;
        if !self.late(due, now) || settle.restarts >= SETTLE_RESTARTS {
            return (settle.observe(now, snapshot, self.timings.settle_cap), next);
        }
        let restarts = settle.restarts.saturating_add(1);
        if restarts == SETTLE_RESTARTS {
            let text = format!(
                "{}: the settle phase started again {SETTLE_RESTARTS} times after late snapshots; a late snapshot \
                 no longer starts it again until the next resume",
                self.source.name()
            );
            self.note(State::Starting, None, Note::Always, &text);
        }
        let restarted = Settle {
            restarts,
            ..Settle::new(now, snapshot, settle.quiet)
        };
        (SettleStep::Wait(restarted), next)
    }

    /// The settle phase before the first helper start of the broker process (DEC-103; `after`:
    /// [`AFTER_BROKER_START`]) and before the first start after a resume while idle (RS-3, DEC-91;
    /// [`AFTER_IDLE_RESUME`]): at boot or after a wake devices still enumerate and drivers start, so the reference
    /// snapshot of the start window is taken under the resume rule ([`Settle`]); the first start also waits until
    /// the services have been unchanged for [`Timings::first_quiet`] (DEC-259, item 446: at boot, programs that start
    /// with Windows install drivers for some seconds). No helper runs meanwhile, so no sample exists; the status is
    /// `Starting`. A resume while settling starts the phase again (as in [`Run::supervise`]), and so does a snapshot
    /// completed a heartbeat later than due ([`Self::settle_step`]: a sleep of the PC during the phase), a bounded
    /// number of times. Returns the reference, or `None` on a stop.
    fn settle_before_start(&mut self, after: &'static str) -> Option<Snapshot> {
        self.publish(State::Starting, None, 0, &settling_detail(after));
        let quiet = if after == AFTER_BROKER_START {
            self.timings.first_quiet
        } else {
            Duration::ZERO
        };
        let (mut settle, mut next) = self.settle_begin(quiet);
        loop {
            match self
                .events
                .recv_timeout(next.saturating_duration_since(self.machine.now()))
            {
                Ok(Event::Control(Control::Stop)) | Err(RecvTimeoutError::Disconnected) => {
                    return None;
                }
                Ok(Event::Control(Control::Resume)) => {
                    (settle, next) = self.settle_begin(quiet);
                    continue;
                }
                // No helper of this process exists yet.
                Ok(Event::Helper(..)) => continue,
                Err(RecvTimeoutError::Timeout) => {}
            }
            if self.machine.now() < next {
                continue;
            }
            match self.settle_step(settle, next) {
                (SettleStep::Wait(s), due) => {
                    settle = s;
                    next = due;
                }
                (SettleStep::Done(settled), _) => {
                    self.note(
                        State::Starting,
                        None,
                        Note::Always,
                        &settled.text(self.source.name(), after),
                    );
                    return Some(settled.reference);
                }
            }
        }
    }

    /// Reads the helper's records until the run ends ([`Run::supervise_run`]). A run that ends while the services
    /// settle after a resume, before the helper was told to initialise the SDK again, leaves that resume to the next
    /// start, which settles first (DEC-91; item 292 security review F1: it took its snapshot right before the spawn
    /// and initialised the SDK while devices re-enumerate).
    fn supervise(
        &mut self,
        child: &mut Child,
        before: &mut Option<Snapshot>,
        generation: u64,
        started: Instant,
    ) -> Outcome {
        let mut settling = None;
        let outcome = self.supervise_run(child, before, generation, started, &mut settling);
        if settling.is_some() {
            self.settle.get_or_insert(AFTER_RESUME);
        }
        outcome
    }

    /// [`Run::supervise`] with `settling`, the settle phase after a resume and the time of its next snapshot, while
    /// the `Resume` command waits for it. Takes `before` when a `Running` passed its side-effect check; leaves it in
    /// place on every other exit, for [`Run::run_helper`] to compare.
    fn supervise_run(
        &mut self,
        child: &mut Child,
        before: &mut Option<Snapshot>,
        generation: u64,
        started: Instant,
        settling: &mut Option<(Settle, Instant)>,
    ) -> Outcome {
        let failed = |detail: String, reason: Option<ReasonCode>| Outcome::Failed {
            reason,
            detail,
            crash: true,
            ran_for: started.elapsed(),
            refused: None,
        };
        let mut deadline = Instant::now() + self.timings.init_timeout;
        // `verified`: Running was reported and the side-effect check passed (samples are published).
        // `resuming`: a Resume was sent and the helper has not reported its Starting yet (samples it read
        // before it saw the command are still valid).
        let mut verified = false;
        let mut resuming = false;
        let mut running_since: Option<Instant> = None;
        let mut last: Option<(ReasonCode, String)> = None;
        // Integration security review M1: the code of the last status, and the detail of the status before it.
        let mut last_code = 0u32;
        let mut before_last: Option<String> = None;
        let mut next_seq = 0u64;
        let mut bucket = SampleBucket::new(Instant::now());
        let mut drops = DropAllowance::new(Instant::now());
        let mut statuses = StatusBucket::new(Instant::now());
        // RS-3: when the hub's subscribers are looked at next.
        let mut next_look = Instant::now();
        // Item 499: when `config.toml` is read next (the gates read it right before the start).
        let mut next_switch = Instant::now() + self.timings.recheck;
        // The previous look at the clock (item 292 security review F2).
        let mut last_look = Instant::now();
        loop {
            let now = Instant::now();
            // Item 292 security review F2 (BC-2680): a long step between two looks at the clock spans a sleep of the
            // PC, or a supervisor held that long, and moves the deadline ([`after_step`]). Before, the first look
            // after a wake found the deadline passed and killed the helper as `Hung`, and the restart initialised the
            // SDK without settling.
            let step = now.saturating_duration_since(last_look);
            last_look = now;
            deadline = after_step(deadline, step, self.timings.listener_check);
            if now >= next_look {
                next_look = now + self.timings.listener_check;
                if !self.wanted() {
                    // As at the broker's stop; `before` is left in place for the comparison of a start window.
                    self.stop_child(child);
                    return Outcome::Idle;
                }
            }
            if now >= next_switch {
                next_switch = now + self.timings.recheck;
                if self.switch_gate() != SwitchGate::On {
                    // As an idle stop; the gate publishes the status.
                    self.stop_child(child);
                    return Outcome::TurnedOff;
                }
            }
            let overdue = if now >= deadline {
                // N1r2b-L01: a record that arrived by the deadline while the supervisor was held (a snapshot, an
                // event-log write) shows the helper was not silent; it is processed first.
                match self.events.try_recv() {
                    Ok(e) if e.arrived_by(generation, deadline) => Some(e),
                    Ok(_) | Err(TryRecvError::Empty) => {
                        child.kill();
                        let phase = if verified { "after" } else { "before" };
                        // Follow-up review I-1: after a configuration reason, the detail keeps it.
                        return failed(
                            unexplained_detail(
                                last.as_ref().map(|(reason, _)| *reason),
                                Unexplained::Silent(phase),
                            ),
                            Some(ReasonCode::Hung),
                        );
                    }
                    Err(TryRecvError::Disconnected) => {
                        child.kill();
                        return Outcome::Stopped;
                    }
                }
            } else {
                None
            };
            let event = if let Some(e) = overdue {
                e
            } else {
                // The settle phase runs on the machine's clock ([`Machine::now`]; `next` is on it too).
                if let Some((settle, next)) = settling.take() {
                    if self.machine.now() < next {
                        *settling = Some((settle, next));
                    } else {
                        // A step taken after its due time sets the next one from the clock after its snapshot, so the
                        // next iteration waits for events until then (review SR-R2-01).
                        match self.settle_step(settle, next) {
                            (SettleStep::Wait(settle), due) => {
                                *settling = Some((settle, due));
                            }
                            (SettleStep::Done(settled), _) => {
                                self.note(
                                    State::Starting,
                                    None,
                                    Note::Always,
                                    &settled.text(self.source.name(), AFTER_RESUME),
                                );
                                *before = Some(settled.reference);
                                resuming = true;
                                self.publish(
                                    State::Starting,
                                    None,
                                    0,
                                    "re-initialising after a resume",
                                );
                                if child.commands.write_all(&Command::Resume.encode()).is_err() {
                                    child.kill();
                                    return failed(
                                        "the helper's command pipe closed".to_owned(),
                                        None,
                                    );
                                }
                                // R-1: the helper's `Resume` ends its holds.
                                self.held_line.clear();
                                // Review SR-R2-03: the next step counts from here, so the snapshot and the event
                                // writes before this deadline are not added to it again ([`after_step`]).
                                let armed = Instant::now();
                                last_look = armed;
                                deadline = armed + self.timings.init_timeout;
                            }
                        }
                        continue;
                    }
                }
                let wake = match settling.as_ref() {
                    Some((_, next)) => {
                        let left = next.saturating_duration_since(self.machine.now());
                        now.checked_add(left).unwrap_or(now).min(deadline)
                    }
                    None => deadline,
                }
                .min(next_look)
                .min(next_switch);
                match self
                    .events
                    .recv_timeout(wake.saturating_duration_since(now))
                {
                    Ok(e) => e,
                    Err(RecvTimeoutError::Timeout) => continue,
                    Err(RecvTimeoutError::Disconnected) => {
                        child.kill();
                        return Outcome::Stopped;
                    }
                }
            };
            let ran_for = || running_since.map_or(Duration::ZERO, |t| t.elapsed());
            match event {
                Event::Control(Control::Stop) => {
                    self.stop_child(child);
                    return Outcome::Stopped;
                }
                Event::Control(Control::Resume) => {
                    if !verified || resuming {
                        // Not initialised yet, or already re-initialising: that initialisation follows the
                        // resume.
                        continue;
                    }
                    // DEC-91: settle first (a resume while settling starts the phase again); the helper keeps
                    // running on its previous initialisation and its samples are not forwarded meanwhile.
                    *settling = Some(self.settle_begin(Duration::ZERO));
                    self.publish(
                        State::Starting,
                        None,
                        0,
                        "waiting for the services to settle after a resume",
                    );
                }
                Event::Helper(g, _, _) if g != generation => {}
                Event::Helper(_, _, Msg::Malformed(why)) => {
                    child.kill();
                    return failed(why, None);
                }
                Event::Helper(_, _, Msg::End) => {
                    let code = match child.helper.wait(5_000) {
                        Ok(Some(code)) => code,
                        _ => {
                            child.kill();
                            u32::MAX
                        }
                    };
                    // Item 292 review L2: the last status explains the end only with an exit code of the helper's
                    // own; any other code is a crash with that code, so that a configuration reason reported before a
                    // crash neither resets the failure count nor hides the code. The crash's detail keeps that
                    // reason (follow-up review I-1).
                    let refused = if ends_itself(code) {
                        refused_end(last.as_ref(), last_code, before_last.as_deref())
                    } else {
                        None
                    };
                    let (crash, (reason, detail)) = match last {
                        Some(status) if ends_itself(code) => (false, status),
                        last => (
                            true,
                            (
                                ReasonCode::Transient,
                                unexplained_detail(
                                    last.map(|(reason, _)| reason),
                                    Unexplained::Exit(code),
                                ),
                            ),
                        ),
                    };
                    return Outcome::Failed {
                        reason: Some(reason),
                        detail,
                        crash,
                        ran_for: ran_for(),
                        refused,
                    };
                }
                Event::Helper(_, at, Msg::Record(record)) => {
                    if record.source != self.source || record.seq != next_seq {
                        child.kill();
                        return failed(
                            format!(
                                "record {} of source {:?} out of sequence (expected {next_seq})",
                                record.seq, record.source
                            ),
                            None,
                        );
                    }
                    next_seq = next_seq.wrapping_add(1);
                    if matches!(record.body, Body::Status(_)) && !statuses.take(at) {
                        // T5-F01: a dropped status would leave a stale current status, so the run ends; the
                        // status published next says why.
                        child.kill();
                        let why = self.status_flood();
                        return failed(why, None);
                    }
                    match record.body {
                        Body::Status(s) => match s.state {
                            // Item 304 follow-up review L3: the helper un-learned a field (sent while it samples, so
                            // after its verified start, whether or not a resume is under way).
                            State::Running if verified && self.unlearned(&s) => {
                                if !resuming {
                                    deadline = Instant::now() + self.timings.heartbeat;
                                }
                            }
                            // HRS-5: the PawnIO helper's chip IDs line, sent after its start's `Running`.
                            State::Running if verified && self.chip_ids(&s) => {
                                if !resuming {
                                    deadline = Instant::now() + self.timings.heartbeat;
                                }
                            }
                            // Item 473: the PawnIO helper's line that names a held bus, sent while it samples.
                            State::Running if verified && self.bus_held(&s) => {
                                if !resuming {
                                    deadline = Instant::now() + self.timings.heartbeat;
                                }
                            }
                            State::Running if resuming => {
                                // The helper recovered from a read error before it saw the Resume.
                                deadline = Instant::now() + self.timings.init_timeout;
                            }
                            State::Running if settling.is_some() => {
                                // The helper recovered from a read error while the services settle.
                                deadline = Instant::now() + self.timings.heartbeat;
                            }
                            State::Running => {
                                if let Some(b) = before.take() {
                                    let after = self.machine.snapshot();
                                    let effects = compare(&b, &after);
                                    if !effects.disabling.is_empty() {
                                        child.kill();
                                        return self.disable(&effects.disabling, false);
                                    }
                                    // The evidence of a verified start (SG3B-F05): the helper's module count
                                    // and privileges, after the side-effect check passed. Foreign changes
                                    // (BC-2512) are named in the same line, never held against the helper.
                                    self.note(
                                        State::Running,
                                        None,
                                        Note::Always,
                                        &format!(
                                            "{}: Running after a passed side-effect check ({}){}",
                                            self.source.name(),
                                            s.detail,
                                            foreign_text(&effects.foreign)
                                        ),
                                    );
                                }
                                verified = true;
                                running_since.get_or_insert_with(Instant::now);
                                last = None;
                                before_last = None;
                                // Review SR-R2-03: the next step counts from here, so the comparison and its event
                                // before this deadline are not added to it again ([`after_step`]).
                                let armed = Instant::now();
                                last_look = armed;
                                deadline = armed + self.timings.heartbeat;
                                self.relay(State::Running, None, 0, "");
                            }
                            State::Starting if resuming => {
                                resuming = false;
                                verified = false;
                            }
                            // R476-A1: the PawnIO helper's chip IDs line, sent as a `Starting` status before a start
                            // that ends with nothing to read (`Unavailable{NotSupported}`), so that the hardware report
                            // still names the chip of a board Perfy does not read.
                            State::Starting if !verified && self.chip_ids(&s) => {}
                            State::Starting => {
                                if verified {
                                    child.kill();
                                    return failed(
                                        "the helper re-initialised without a resume".to_owned(),
                                        None,
                                    );
                                }
                                // The helper's progress, such as the PawnIO helper's devices line (M9.17):
                                // published for the clients and the console host (the staged PawnIO batch
                                // reads it); a Starting status writes no event.
                                if !s.detail.is_empty() {
                                    self.publish(State::Starting, None, 0, &s.detail);
                                }
                            }
                            State::Unavailable | State::Disabled => {
                                let reason = s.reason.unwrap_or(ReasonCode::Transient);
                                before_last =
                                    last.replace((reason, s.detail.clone())).map(|(_, d)| d);
                                last_code = s.code;
                                if verified {
                                    deadline = Instant::now() + self.timings.heartbeat;
                                }
                                self.relay(State::Unavailable, Some(reason), s.code, &s.detail);
                            }
                        },
                        Body::Sample(_) | Body::Board(_) if verified => {
                            deadline = Instant::now() + self.timings.heartbeat;
                            match self.admit(&mut bucket, &mut drops, at) {
                                Ok(false) => {}
                                // While the services settle after a resume the SDK is not re-initialised yet:
                                // the sample is discarded, after it took from the flood limit (N1r2b-I01).
                                Ok(true) if settling.is_some() => {}
                                Ok(true) => match record.body {
                                    Body::Sample(sample) => {
                                        self.published = true;
                                        self.learn(&sample);
                                        self.hub.sample(record.qpc, sample);
                                    }
                                    // The decoder accepts board samples from the pawnio source only, and the
                                    // source check above admits only this helper's.
                                    Body::Board(board) => {
                                        self.published = true;
                                        self.hub.board(record.qpc, board);
                                    }
                                    Body::Status(_) | Body::HelloAck { .. } => {}
                                },
                                Err(why) => {
                                    child.kill();
                                    return failed(why, None);
                                }
                            }
                        }
                        Body::Sample(_) | Body::Board(_) | Body::HelloAck { .. } => {
                            child.kill();
                            return failed(
                                "the helper sent a record its state does not allow".to_owned(),
                                None,
                            );
                        }
                    }
                }
            }
        }
    }

    /// The orderly stop of a helper (a broker stop, or an idle stop, RS-3): `Stop`, then up to
    /// [`Timings::stop_wait`] for its exit; killed if it is still there.
    fn stop_child(&self, child: &mut Child) {
        let _ = child.commands.write_all(&Command::Stop.encode());
        let ms = u32::try_from(self.timings.stop_wait.as_millis()).unwrap_or(u32::MAX);
        if !matches!(child.helper.wait(ms), Ok(Some(_))) {
            child.kill();
        }
    }

    /// The end of a run by a status flood (T5-F01): its error event, and the status detail it returns.
    fn status_flood(&mut self) -> String {
        let why = format!(
            "the helper sent statuses faster than {} a second and was stopped",
            StatusBucket::RATE
        );
        let text = format!("{}: {why}", self.source.name());
        self.budgeted_error(&text);
        why
    }

    /// Writes an error event within the state events' budget (N1r2b-L03): the flood events come once per run, and
    /// a helper can make runs end that way about once a minute, so unbudgeted they could rotate the evidence
    /// events (SG3B-F05) out of the Application log. A side effect or a refused persist is never budgeted.
    fn budgeted_error(&mut self, text: &str) {
        match self.budget.take(Instant::now()) {
            Some(0) => self.machine.error_event(text),
            Some(n) => self
                .machine
                .error_event(&format!("{text} ({n} earlier state events left out)")),
            None => {}
        }
    }

    /// Whether the next sample of this run, read at `at`, may go to the hub (B1); the first one refused writes an
    /// error event. `Err` (T5-F02, N1r2b-L02): a refused one found the [`DropAllowance`] empty, the run ends as
    /// malformed with that reason.
    fn admit(
        &mut self,
        bucket: &mut SampleBucket,
        drops: &mut DropAllowance,
        at: Instant,
    ) -> Result<bool, String> {
        if bucket.take(at) {
            return Ok(true);
        }
        if bucket.dropped() == 1 {
            let text = format!(
                "{}: the helper sent samples faster than {} a second; the excess of this run is dropped",
                self.source.name(),
                SampleBucket::RATE
            );
            self.budgeted_error(&text);
        }
        if !drops.take(at) {
            // At most the 64 characters of a status detail.
            return Err(format!(
                "stopped: {} samples over {} a second dropped in this run",
                bucket.dropped(),
                SampleBucket::RATE
            ));
        }
        Ok(false)
    }

    /// The side-effect path (security-architecture.md §4 step 8): persist, report, publish. The helper is
    /// already dead. `stopping`: the broker is stopping (its stop request was consumed), so a state that cannot be
    /// persisted is not held by waiting for another stop.
    ///
    /// OFF-EDGE (#120, BC-2862): a mark that cannot be written is held in memory, published with the code
    /// [`CODE_MARK_NOT_WRITTEN`] (the window then shows no command: the delete would find nothing; DEC-173; the
    /// detail holds the changes, as for a written stop, item 497), and written again at every recheck; once it is written the stop is the
    /// recorded one, published with code 0, which the administrator's delete ends. The held stop lasts until the
    /// broker process ends: at a stop request the mark is written once more (ADM-SR-01), with the recorded event if
    /// it holds and an error event that names the end of the hold if not.
    fn disable(&mut self, effects: &[String], stopping: bool) -> Outcome {
        let text = disabled_text(effects);
        let name = self.source.name();
        let (_, _, value) = names(self.source);
        if let Err(e) = self.machine.store().disable(&text) {
            self.machine.error_event(&format!(
                "{name}: the disabled state could not be persisted ({e}); it holds until the broker restarts, \
                 and the broker writes HKLM\\SOFTWARE\\Perfy {value} again at every recheck. {text}"
            ));
            // Keep it for this process at least: the in-memory fallback of the store's caller. The code tells the
            // collector, and through it the window, that the mark is not written (DEC-173); the error event above
            // says it in words, and the console host's line marks it (`host::status_line`). Item 497: the detail
            // holds the changes, as for a written stop.
            self.publish(
                State::Disabled,
                Some(ReasonCode::UnexpectedSideEffect),
                CODE_MARK_NOT_WRITTEN,
                &stop_detail(&text),
            );
            if stopping {
                return Outcome::Stopped;
            }
            loop {
                if self.idle(self.timings.recheck) {
                    // ADM-SR-01: the hold ends with this process, so the mark is tried once more before it ends.
                    if self.machine.store().disable(&text).is_ok() {
                        self.recorded_event(&text);
                    } else {
                        self.machine.error_event(&format!(
                            "{name}: the disabled state could not be persisted at the broker's stop either; the \
                             held stop ends with this broker process. {text}"
                        ));
                    }
                    return Outcome::Stopped;
                }
                if self.machine.store().disable(&text).is_ok() {
                    break;
                }
            }
        }
        self.recorded_event(&text);
        self.publish(
            State::Disabled,
            Some(ReasonCode::UnexpectedSideEffect),
            0,
            &stop_detail(&text),
        );
        Outcome::Disabled
    }

    /// The error event of a stop whose mark is written: the source stays off until an administrator deletes it.
    /// The check compares the services and drivers around the helper's start and cannot tell who made a change
    /// (item 496, W-03: on 2026-11-28 another program's driver service did), so the event does not say the vendor
    /// component made it.
    fn recorded_event(&mut self, text: &str) {
        let name = self.source.name();
        let (vendor, _, value) = names(self.source);
        self.machine.error_event(&format!(
            "{name}: Windows' services or drivers changed while the {vendor} helper started (the change may come \
             from another program); the helper was stopped and the source disabled until an administrator deletes \
             HKLM\\SOFTWARE\\Perfy {value}. {text}"
        ));
    }
}

/// The status detail of a safety stop (item 497, W-02): the changes only, without the head "UnexpectedSideEffect:
/// <n> side effect(s): " of the stored text ([`disabled_text`], also in a value an earlier broker wrote), and, when
/// they do not fit the wire's [`DETAIL_LEN`], cut with "..." at the end, so that the window shows a cut name as cut.
/// The stored text and the stop's error event keep the whole list; the state event after a restart has this cut
/// detail.
fn stop_detail(text: &str) -> String {
    const CUT: &str = "...";
    let changes = text
        .strip_prefix("UnexpectedSideEffect: ")
        .and_then(|rest| rest.split_once(" side effect(s): "))
        .filter(|(n, _)| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
        .map_or(text, |(_, changes)| changes);
    if changes.chars().count() <= DETAIL_LEN {
        return changes.to_owned();
    }
    let mut cut: String = changes
        .chars()
        .take(DETAIL_LEN.saturating_sub(CUT.len()))
        .collect();
    cut.push_str(CUT);
    cut
}

/// The foreign changes of a passed side-effect check, for its event line (BC-2512): empty when there are
/// none, at most three named and the rest counted, so service churn cannot grow the line without bound.
fn foreign_text(foreign: &[String]) -> String {
    const NAMED: usize = 3;
    if foreign.is_empty() {
        return String::new();
    }
    let named: Vec<&str> = foreign.iter().take(NAMED).map(String::as_str).collect();
    let mut text = format!("; foreign changes ignored: {}", named.join("; "));
    if foreign.len() > NAMED {
        text.push_str(&format!("; {} more", foreign.len() - NAMED));
    }
    text
}

/// The sample flood limit of one helper run (B1): samples a second on average, six times the busiest helper
/// (PawnIO: about 4 a second with its retries), with a burst of as many.
pub type SampleBucket = Bucket<24, 24>;

/// The status flood limit of one helper run (T5-F01): status records a second on average, with a burst of as
/// many. A helper sends a status on a change only (start, a failed read, its recovery, a contended period once a
/// second): at most about 3 a second, 4 at its start (PawnIO: load, detecting, devices, Running; N3F-F01, kept so
/// by `pawnio_helper::tests::the_start_fits_the_supervisors_status_burst`, BC-2650). A PawnIO `Resume`'s three wait
/// until the bucket is full again (`pawnio_helper::RESUME_QUIET`, derived from this type; N4-BRK-03).
pub type StatusBucket = Bucket<4, 4>;

/// A flood limit of one helper run: a token bucket that refills `R` tokens a second up to `B`; each record
/// published takes one. The bucket holds time credit in microseconds, so frequent calls lose no refill to
/// rounding. The bursts of both buckets of both sources stay below the subscriber queue they share
/// (`the_flood_limits_fit_the_subscriber_queue`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Bucket<const R: u64, const B: u64> {
    credit_us: u64,
    at: Instant,
    dropped: u64,
}

impl<const R: u64, const B: u64> Bucket<R, B> {
    /// Records a second on average.
    pub const RATE: u64 = R;
    /// Records at once.
    pub const BURST: u64 = B;
    /// The credit one record takes.
    const COST_US: u64 = 1_000_000 / R;
    const FULL_US: u64 = Self::COST_US * Self::BURST;

    /// A full bucket at `now`.
    pub fn new(now: Instant) -> Self {
        Bucket {
            credit_us: Self::FULL_US,
            at: now,
            dropped: 0,
        }
    }

    /// Takes a token at `now`; `false` (counted as dropped) when the bucket is empty.
    pub fn take(&mut self, now: Instant) -> bool {
        let us =
            u64::try_from(now.saturating_duration_since(self.at).as_micros()).unwrap_or(u64::MAX);
        self.credit_us = self.credit_us.saturating_add(us).min(Self::FULL_US);
        self.at = self.at.max(now);
        if self.credit_us >= Self::COST_US {
            self.credit_us = self.credit_us.saturating_sub(Self::COST_US);
            true
        } else {
            self.dropped = self.dropped.saturating_add(1);
            false
        }
    }

    /// Records refused in this run.
    pub fn dropped(&self) -> u64 {
        self.dropped
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::indexing_slicing)]
#[path = "supervisor_tests.rs"]
mod tests;

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::indexing_slicing)]
#[path = "supervisor_pawnio_tests.rs"]
mod pawnio_tests;
