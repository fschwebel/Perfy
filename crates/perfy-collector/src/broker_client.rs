//! The collector's broker client and the `rmsdk` provider (M4b; ipc.md §4 and §8, gate item SG3b-02).
//!
//! A thread keeps one connection to the broker pipe: it opens it with identification-level SQOS, authenticates
//! the server before writing a byte (`perfy_ipc::client::authenticate`: owner SYSTEM and the PID of the running
//! service `PerfyBroker` in production; the current user for a console-host broker), sends the fixed-size `Hello`
//! and reads fixed records. Every record is checked ([`Stream`]): `HelloAck` first, then consecutive sequence
//! numbers, statuses and samples from the `rmsdk` source, statuses and board samples from the `pawnio` source
//! (protocol 2, M9.3), sample QPC times that never go back per source and are at most
//! [`crate::agent_hub::MAX_QPC_AHEAD`] ahead of the collector's clock (SG5-F09, as for the agents); the
//! decoder itself refuses anything outside the layout and every non-finite value; a finite value outside its
//! physical range is passed on, and the assembler stores it flagged IMPLAUSIBLE (DEC-125, T5-F08), so no code
//! here may rely on a range (for an index or a cast); the one exception is the Intel throttle mask, written only as
//! an exact integer from 0 to 2^24 - 1 (else SOURCE_ERROR, N3B-F09). A failed check, a closed pipe or a
//! squatter drops the connection; the thread retries with backoff (1 s doubling to 30 s). While recording is
//! stopped from Settings (#88, [`RecordingSwitch`]) the thread drops its connection and makes none, so the broker
//! sees no subscriber and idles its helpers (RS-3); it connects again at once when recording restarts.
//!
//! A second provider, [`PawnioProvider`] (source `pawnio`, M9.7), reads the same connection's PawnIO statuses and board
//! samples: it describes a series for each input the board has reported a value for (so absent fans and inputs never
//! become series; an unnamed Super I/O input and a fan header only once they read a value other than 0,
//! [`described_after_nonzero`]), writes each sample of a group once, at the first tick that finds it, and nothing at
//! the next ticks while the sample is within its carry of one period and 0.8 s ([`board_carry`]; item 309, ING-12,
//! DEC-223), STALE after it, and SOURCE_ERROR for a contended cycle, except that the first contended cycle after a
//! measurement is one more tick without a sample (LUI-04). A sample without values (a Super I/O image the helper
//! refused) is SOURCE_ERROR for its inputs and no measurement; while the latest samples of the four Super I/O groups
//! are such, the source is Degraded ([`SUPERIO_REFUSED`]; re-review of item 309, N1). The Intel groups
//! (cpu-support.md §4.3) map to the package series `cpu.temp.package`, `cpu.temp.limit`, `cpu.throttle`,
//! `cpu.pl1.limit`, `cpu.pl2.limit` and `cpu.pl1.time`, and per core rank to `cpu.temp.core` and `cpu.voltage.core` on the collector's core entity of that rank
//! ([`CoreEntities`]); a rank the collector's layout does not hold is not a series.
//!
//! The provider (source `rmsdk`, the package entity, fast lane) reads what the thread holds: while there is no
//! connection it reports `Absent{BrokerNotRunning}` (the source is Unavailable and the provider keeps being
//! called); while the broker reports the helper not running it reports `Absent` with the broker's reason
//! (`DriverNotRunning`, `UnexpectedSideEffect`, `CrashLoop`, ...; [`absent_reason`]: a safety stop whose mark
//! the broker could not write is `StopNotRecorded`, DEC-173); while it runs it writes the latest sample's
//! values as the store keeps them (`rmsdk_stored`: the assembler then takes the DEC-125 flag on the stored value, which
//! the repair of the stored records relies on, DEC-217), once per sample: the next ticks write nothing while the
//! sample is within [`MAX_AGE`] (one second and 0.8 s), and STALE after it (item 309, ING-12, DEC-223). A
//! `Contended` status (the helper found the PCI mutex held at two attempts in a row and retries every 250 ms; a
//! skip that the next attempt recovers sends no status, item 495) carries the latest
//! sample the same way while it is within [`MAX_AGE`] (no sample at those ticks; it was written again flagged
//! ESTIMATED); then the source is `Absent{Contended}` (BC-351).

use crate::settings_control::RecordingSwitch;
use perfy_collect::provider::{Cadence, FrameWriter, Provider, ProviderError, TickCtx, Unstarted};
use perfy_ipc::client::{ServerCheck, authenticate};
use perfy_model::frame::SampleFlags;
use perfy_model::identity::{EntityKey, SeriesDesc};
use perfy_model::status::ReasonCode;
use perfy_model::time::{QpcInstant, qpc_micros_between};
use perfy_win::pipe::{Pipe, ReadOutcome, ReadWait, StopEvent, WakeEvent};
use perfy_wire::broker::{
    BoardGroup, BoardSample, Body, CODE_MARK_NOT_WRITTEN, Hello, PIPE_NAME, PROTO_VERSION,
    RECORD_LEN, Record, RmField, RmSample, SERVICE_NAME, Source, State, Status,
};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread::JoinHandle;
use std::time::Duration;

/// The source name of the series.
pub const SOURCE: &str = "rmsdk";
/// How long the latest sample is carried: the helper's period (one sample a second) and [`CARRY_SLACK`] (item 309,
/// ING-12, DEC-223). A sample is written once, at the first tick that finds it; within this the next ticks write
/// nothing, after it the series are STALE. It was 2.5 s, and the sample was written again at every tick.
pub const MAX_AGE: Duration = Duration::from_millis(1800);
/// The longest wait between two connection attempts.
const MAX_BACKOFF: Duration = Duration::from_secs(30);

/// The series of the provider: (metric, field), in `describe()` order.
pub const SERIES: [(&str, RmField); 10] = [
    ("cpu.tctl", RmField::Temperature),
    ("cpu.ppt", RmField::PptValue),
    ("cpu.ppt.limit", RmField::PptLimit),
    ("cpu.tdc", RmField::TdcValue),
    ("cpu.tdc.limit", RmField::TdcLimit),
    ("cpu.edc", RmField::EdcValue),
    ("cpu.edc.limit", RmField::EdcLimit),
    ("cpu.htc.limit", RmField::HtcLimit),
    ("cpu.voltage.core", RmField::PeakCoreVoltage),
    ("cpu.voltage.soc", RmField::SocVoltage),
];

/// Which broker to talk to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Target {
    /// The installed service `PerfyBroker` on `Perfy.Broker.v1`.
    Service,
    /// A console-host broker on this pipe name (owned by the current user).
    Console(String),
}

impl Target {
    fn name(&self) -> &str {
        match self {
            Target::Service => PIPE_NAME,
            Target::Console(n) => n,
        }
    }

    fn check(&self) -> ServerCheck {
        match self {
            Target::Service => ServerCheck::broker_service(),
            Target::Console(_) => ServerCheck::console_host(),
        }
    }
}

/// What a checked record means for the provider.
#[derive(Debug, Clone, PartialEq)]
pub enum Event {
    Acked,
    Status(Status),
    Sample(u64, RmSample),
    /// A status of the PawnIO source (protocol 2).
    PawnioStatus(Status),
    /// A PawnIO board sample with the QPC time the helper read it.
    Board(u64, Box<BoardSample>),
}

/// The checks of one connection's record stream.
#[derive(Debug, Default)]
pub struct Stream {
    next_seq: u64,
    acked: bool,
    last_sample_qpc: Option<u64>,
    last_board_qpc: Option<u64>,
}

/// The latest sample time a record may carry when the collector's clock reads `now_qpc` (QPC ticks at
/// `frequency` per second): [`crate::agent_hub::MAX_QPC_AHEAD`] later (clock reads on two processes).
pub fn latest_sample_qpc(now_qpc: u64, frequency: u64) -> u64 {
    now_qpc.saturating_add(
        crate::agent_hub::MAX_QPC_AHEAD
            .as_secs()
            .saturating_mul(frequency),
    )
}

impl Stream {
    /// Checks one record (already decoded, so within the layout, with finite values that may lie outside their
    /// physical range, DEC-125); a sample time later than
    /// `not_after` ([`latest_sample_qpc`]) is refused, so a sample cannot stay "fresh" ahead of time (SG5-F09).
    pub fn accept(&mut self, r: Record, not_after: u64) -> Result<Event, String> {
        if r.seq != self.next_seq {
            return Err(format!("record {} where {} was due", r.seq, self.next_seq));
        }
        self.next_seq = self.next_seq.wrapping_add(1);
        match (self.acked, r.source, r.body) {
            (false, Source::Broker, Body::HelloAck { proto_version })
                if proto_version == PROTO_VERSION =>
            {
                self.acked = true;
                Ok(Event::Acked)
            }
            (false, ..) => Err(format!(
                "the first record is not the HelloAck of protocol {PROTO_VERSION}"
            )),
            (true, Source::Rmsdk, Body::Status(s)) => Ok(Event::Status(s)),
            (true, Source::Rmsdk, Body::Sample(s)) => {
                if self.last_sample_qpc.is_some_and(|q| r.qpc < q) {
                    return Err("a sample older than the previous one".to_owned());
                }
                if r.qpc > not_after {
                    return Err("a sample time ahead of the collector's clock".to_owned());
                }
                self.last_sample_qpc = Some(r.qpc);
                Ok(Event::Sample(r.qpc, s))
            }
            (true, Source::Pawnio, Body::Status(s)) => Ok(Event::PawnioStatus(s)),
            (true, Source::Pawnio, Body::Board(b)) => {
                if self.last_board_qpc.is_some_and(|q| r.qpc < q) {
                    return Err("a board sample older than the previous one".to_owned());
                }
                if r.qpc > not_after {
                    return Err("a board sample time ahead of the collector's clock".to_owned());
                }
                self.last_board_qpc = Some(r.qpc);
                Ok(Event::Board(r.qpc, b))
            }
            (true, source, body) => Err(format!("unexpected record {body:?} from {source:?}")),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
enum Link {
    Down(String),
    Up,
}

#[derive(Debug)]
struct Shared {
    link: Link,
    status: Option<Status>,
    sample: Option<(u64, RmSample)>,
    /// The PawnIO source's status and the latest board sample of each group.
    pawnio_status: Option<Status>,
    boards: Vec<(u64, BoardSample)>,
    /// The latest sample of each group that is not contended, and the contended cycles since (LUI-04).
    measured: Vec<Measured>,
    /// Turns of the connected read loop so far (item 255, a test seam): a record, the stop, a change of the
    /// recording switch or the HelloAck deadline, never a timer.
    turns: u64,
    /// Connections and PawnIO helper runs begun so far (security review of item 309, N3): each `HelloAck` and each
    /// `Starting` status of the PawnIO source (every helper run sends one first, the supervisor checks the order)
    /// counts one, whether or not a tick saw the state between them. The `pawnio` provider starts its fan checks
    /// again when it changes; an `Unavailable` status of a run that goes on (a failed cycle) does not count.
    pawnio_runs: u64,
}

/// A group's latest measured (not contended) sample, its QPC time and the contended cycles that followed it.
#[derive(Debug, Clone)]
struct Measured {
    qpc: u64,
    sample: BoardSample,
    contended_after: u32,
}

impl Shared {
    fn new() -> Shared {
        Shared {
            link: Link::Down("not connected yet".to_owned()),
            status: None,
            sample: None,
            pawnio_status: None,
            boards: Vec::new(),
            measured: Vec::new(),
            turns: 0,
            pawnio_runs: 0,
        }
    }

    /// Takes one record of the connection, in its order.
    fn take(&mut self, event: Event) {
        match event {
            Event::Acked => {
                self.link = Link::Up;
                self.pawnio_runs = self.pawnio_runs.wrapping_add(1);
            }
            Event::Status(st) => {
                // A skipped sample (the PCI mutex was held) keeps the latest one: the helper runs and retries 250 ms
                // later (BC-351).
                if st.state != State::Running && !is_contended(&st) {
                    self.sample = None;
                }
                self.status = Some(st);
            }
            Event::Sample(qpc, sample) => self.sample = Some((qpc, sample)),
            Event::PawnioStatus(st) => {
                if st.state != State::Running {
                    self.boards.clear();
                    self.measured.clear();
                }
                if st.state == State::Starting {
                    self.pawnio_runs = self.pawnio_runs.wrapping_add(1);
                }
                self.pawnio_status = Some(st);
            }
            Event::Board(qpc, board) => self.board(qpc, *board),
        }
    }

    /// Takes a board sample read at `qpc`: the latest sample of its group, and the latest measured one with the
    /// contended cycles since (LUI-04). A sample without values (a Super I/O image the helper refused, or a Super I/O
    /// it holds after its refusals) is not a measurement: it ends the group's measurement, so a contended cycle after
    /// it has nothing to carry and is SOURCE_ERROR (re-review of item 309, N1).
    fn board(&mut self, qpc: u64, board: BoardSample) {
        if board.contended {
            if let Some(m) = self
                .measured
                .iter_mut()
                .find(|m| m.sample.group == board.group)
            {
                m.contended_after = m.contended_after.saturating_add(1);
            }
        } else if board.values.iter().all(Option::is_none) {
            self.measured.retain(|m| m.sample.group != board.group);
        } else {
            self.measured.retain(|m| m.sample.group != board.group);
            self.measured.push(Measured {
                qpc,
                sample: board.clone(),
                contended_after: 0,
            });
        }
        self.boards.retain(|(_, b)| b.group != board.group);
        self.boards.push((qpc, board));
    }

    /// Forgets what the connection carried (it ended).
    fn clear(&mut self, why: String) {
        self.link = Link::Down(why);
        self.status = None;
        self.sample = None;
        self.pawnio_status = None;
        self.boards.clear();
        self.measured.clear();
    }
}

fn lock(m: &Mutex<Shared>) -> MutexGuard<'_, Shared> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Opens the broker pipe, authenticates the server (nothing is written before) and sends the `Hello`.
pub fn connect(target: &Target) -> Result<Pipe, String> {
    connect_with(target.name(), &target.check())
}

/// [`connect`] on a pipe name with a server check (tests pass the production check on a test name).
pub fn connect_with(name: &str, check: &ServerCheck) -> Result<Pipe, String> {
    let mut pipe = Pipe::open_client(name, Duration::from_secs(1))
        .map_err(|e| format!("the hardware sensors service's pipe is not available: {e}"))?;
    authenticate(&pipe, check).map_err(|e| e.to_string())?;
    let hello = Hello::new(perfy_ipc::BUILD_ID)
        .encode()
        .map_err(|e| e.to_string())?;
    pipe.write_all(&hello, Duration::from_secs(2))
        .map_err(|e| format!("the Hello was not sent: {e}"))?;
    Ok(pipe)
}

/// How long the broker may take to answer the Hello; a broker that accepts and never answers (a hung broker)
/// is left and connected again (AGENTS.md §15).
pub const HELLO_ACK_WAIT: Duration = Duration::from_secs(5);

/// The events the connected read waits on besides the pipe (item 255): the client's stop, raised by its drop after
/// the stop flag, and a wake-up raised by the recording switch after each change.
#[derive(Debug)]
struct Events {
    stop: StopEvent,
    wake: WakeEvent,
}

impl Events {
    fn new() -> perfy_win::Result<Events> {
        Ok(Events {
            stop: StopEvent::new()?,
            wake: WakeEvent::new()?,
        })
    }
}

/// How long a connected read waits at most without [`Events`] (their creation failed): the polled read of before
/// item 255.
const READ_POLL: Duration = Duration::from_millis(200);

/// Reads and applies records until the connection ends; returns why, and whether the broker acknowledged the
/// Hello.
fn pump(
    pipe: &mut Pipe,
    shared: &Mutex<Shared>,
    stop: &AtomicBool,
    recording: &RecordingSwitch,
    events: Option<&Events>,
) -> (String, bool) {
    let mut stream = Stream::default();
    let why = pump_stream(pipe, shared, stop, recording, events, &mut stream);
    (why, stream.acked)
}

/// One read of the connected pipe: with [`Events`], until data, `timeout` (`None`: none), the stop or a change of the
/// recording switch; without them, at most [`READ_POLL`].
fn read_once<'p>(
    pipe: &'p mut Pipe,
    events: Option<&Events>,
    timeout: Option<Duration>,
) -> perfy_win::Result<ReadWait<'p>> {
    match events {
        Some(e) => pipe.read_or_wake(timeout, &e.stop, Some(&e.wake)),
        None => pipe.read(READ_POLL).map(ReadWait::Read),
    }
}

/// Item 255 (BC-2975): between two records the thread waits for the next one, the stop or a change of the recording
/// switch, and wakes for nothing else; its only deadline is the HelloAck wait. It reads the stop flag and the switch
/// after every wake-up and before every wait (both are set before their event is raised).
fn pump_stream(
    pipe: &mut Pipe,
    shared: &Mutex<Shared>,
    stop: &AtomicBool,
    recording: &RecordingSwitch,
    events: Option<&Events>,
    stream: &mut Stream,
) -> String {
    let mut buf: Vec<u8> = Vec::with_capacity(4 * RECORD_LEN);
    let connected = std::time::Instant::now();
    while !stop.load(Ordering::Acquire) {
        {
            let mut s = lock(shared);
            s.turns = s.turns.wrapping_add(1);
        }
        if recording.stopped() {
            // #88: the subscription ends, so the broker idles its helpers after 60 s (RS-3).
            return RECORDING_STOPPED.to_owned();
        }
        if !stream.acked && connected.elapsed() > HELLO_ACK_WAIT {
            return format!(
                "the hardware sensors service sent no HelloAck within {} s",
                HELLO_ACK_WAIT.as_secs()
            );
        }
        // Until just past the HelloAck wait, so that the check above then ends the connection.
        let timeout = (!stream.acked).then(|| {
            HELLO_ACK_WAIT
                .saturating_sub(connected.elapsed())
                .saturating_add(Duration::from_millis(1))
        });
        match read_once(pipe, events, timeout) {
            Ok(ReadWait::Read(ReadOutcome::Data(d))) => buf.extend_from_slice(d),
            Ok(ReadWait::Read(ReadOutcome::TimedOut) | ReadWait::Stopped | ReadWait::Woken) => {
                continue;
            }
            Ok(ReadWait::Read(ReadOutcome::Closed)) => {
                return "the hardware sensors service closed the connection".to_owned();
            }
            Err(e) => return format!("the hardware sensors service's pipe failed: {e}"),
        }
        while buf.len() >= RECORD_LEN {
            let not_after = latest_sample_qpc(
                perfy_win::clock::qpc_now(),
                perfy_win::clock::qpc_frequency(),
            );
            let event = Record::decode(&buf[..RECORD_LEN])
                .map_err(|e| format!("malformed record from the hardware sensors service: {e}"))
                .and_then(|r| stream.accept(r, not_after));
            buf.drain(..RECORD_LEN);
            let mut s = lock(shared);
            match event {
                Ok(event) => s.take(event),
                Err(why) => return why,
            }
        }
    }
    "stopping".to_owned()
}

/// The `rmsdk` provider and its connection thread.
pub struct BrokerClient {
    shared: Arc<Mutex<Shared>>,
    stop: Arc<AtomicBool>,
    /// The connected read's stop and wake-up events (item 255); `None` when they could not be created: the read then
    /// polls every [`READ_POLL`] as before.
    events: Option<Arc<Events>>,
    thread: Option<JoinHandle<()>>,
    /// The QPC time of the sample whose values were written last (item 309, ING-12).
    written: Option<u64>,
}

/// Starts a thread named `name` running the closure ([`spawn_thread`]; tests give one that fails, because a thread
/// spawn cannot be made to fail for real, BC-2917).
type Spawn = fn(String, Box<dyn FnOnce() + Send>) -> std::io::Result<JoinHandle<()>>;

fn spawn_thread(name: String, f: Box<dyn FnOnce() + Send>) -> std::io::Result<JoinHandle<()>> {
    std::thread::Builder::new().name(name).spawn(f)
}

impl BrokerClient {
    /// [`BrokerClient::start_with`] while recording is on (tests).
    #[cfg(test)]
    fn start(target: Target, spawn: Spawn) -> Result<BrokerClient, ProviderError> {
        BrokerClient::start_with(target, spawn, RecordingSwitch::default())
    }

    /// Starts the connection thread for `target` with `spawn` ([`providers`] gives [`spawn_thread`]);
    /// `Unavailable{Transient}` when the thread could not be created. While `recording` is stopped (#88) the
    /// thread holds no connection.
    fn start_with(
        target: Target,
        spawn: Spawn,
        recording: RecordingSwitch,
    ) -> Result<BrokerClient, ProviderError> {
        let shared = Arc::new(Mutex::new(Shared::new()));
        let stop = Arc::new(AtomicBool::new(false));
        let events = Events::new().ok().map(Arc::new);
        let thread = {
            let (shared, stop) = (Arc::clone(&shared), Arc::clone(&stop));
            let events = events.clone();
            spawn(
                "perfy-broker-client".to_owned(),
                Box::new(move || run(&target, &shared, &stop, &recording, events.as_ref())),
            )
            .map_err(|e| ProviderError::Unavailable {
                reason: ReasonCode::Transient,
                detail: format!("the connection thread to the hardware sensors service could not be started: {e}"),
            })?
        };
        Ok(BrokerClient {
            shared,
            stop,
            events,
            thread: Some(thread),
            written: None,
        })
    }
}

/// The `rmsdk` and `pawnio` providers over one connection to `target` ([`BrokerClient::pawnio`]). BC-2917: when
/// the connection thread cannot be started, both sources keep a status with the reason (an `Unstarted` provider
/// each) and the reason is added to `skipped`, which the host logs; before, the error was dropped and the sources
/// read as a broker that is not running.
/// The connection follows `recording`: none while recording is stopped from Settings (#88; the broker then idles
/// its helpers, RS-3), connected again at once when it restarts.
pub fn providers(
    target: Target,
    recording: &RecordingSwitch,
    skipped: &mut Vec<String>,
) -> Vec<Box<dyn Provider>> {
    providers_with(target, spawn_thread, recording, skipped)
}

fn providers_with(
    target: Target,
    spawn: Spawn,
    recording: &RecordingSwitch,
    skipped: &mut Vec<String>,
) -> Vec<Box<dyn Provider>> {
    match BrokerClient::start_with(target, spawn, recording.clone()) {
        Ok(client) => {
            let pawnio = client.pawnio();
            vec![Box::new(client), Box::new(pawnio)]
        }
        Err(e) => {
            skipped.push(format!(
                "providers {SOURCE} and {PAWNIO_SOURCE} not started: {e}"
            ));
            unstarted(&e)
        }
    }
}

/// The first wait before connecting again.
const FIRST_BACKOFF: Duration = Duration::from_secs(1);

/// The wait before the next connection and the backoff after it, from the current backoff and whether the last
/// connection was acknowledged: only an acknowledged connection starts the backoff again (R28-F07), so a broker
/// that accepts and never answers is retried at 1 s doubling to 30 s, not every second.
pub fn backoff_after(current: Duration, acked: bool) -> (Duration, Duration) {
    let wait = if acked { FIRST_BACKOFF } else { current };
    (wait, wait.saturating_mul(2).min(MAX_BACKOFF))
}

fn run(
    target: &Target,
    shared: &Mutex<Shared>,
    stop: &AtomicBool,
    recording: &RecordingSwitch,
    events: Option<&Arc<Events>>,
) {
    // Item 255: a change of the switch wakes a connected read; set before the first look at the switch.
    if let Some(events) = events {
        let events = Arc::clone(events);
        recording.on_change(Box::new(move || {
            let _ = events.wake.wake();
        }));
    }
    let events = events.map(|e| &**e);
    run_loop(shared, stop, recording, || match connect(target) {
        Ok(mut pipe) => pump(&mut pipe, shared, stop, recording, events),
        Err(why) => (why, false),
    });
}

/// Why the link is down while recording is stopped (#88).
const RECORDING_STOPPED: &str = "recording is stopped in Settings";

/// Runs connection attempts until `stop`, with the backoff between them. A panic in an attempt (a defect in
/// the record handling, BC-524) is contained: the link is marked down with the reason and the next attempt
/// follows the backoff, as after a failed check, so the providers never read a frozen `Up` link. While
/// `recording` is stopped (#88) no attempt is made (the connection in progress ends at once, woken by the switch);
/// once it restarts, the next attempt follows at once.
///
/// Item 255 (P-F03): between two attempts and while recording is stopped the thread waits parked, where it woke
/// every 100 ms to read `stop` and the switch (ten times a second for good on a PC without the broker). A change
/// of the switch unparks it (its hook, set here before the first look at the switch), and whoever sets `stop`
/// from another thread unparks it as well ([`BrokerClient`]'s drop); a park that ends for another reason is taken
/// up again.
fn run_loop(
    shared: &Mutex<Shared>,
    stop: &AtomicBool,
    recording: &RecordingSwitch,
    mut attempt: impl FnMut() -> (String, bool),
) {
    let me = std::thread::current();
    recording.on_change(Box::new(move || me.unpark()));
    let mut backoff = FIRST_BACKOFF;
    let mut paused = false;
    while !stop.load(Ordering::Acquire) {
        if recording.stopped() {
            if !paused {
                lock(shared).clear(RECORDING_STOPPED.to_owned());
                paused = true;
            }
            backoff = FIRST_BACKOFF;
            // Until the switch changes or the client stops; the time-out is a guard only.
            std::thread::park_timeout(PAUSED_RECHECK);
            continue;
        }
        paused = false;
        // The attempt's state (pipe, stream, buffer) is dropped by the unwind; `shared` is only written under
        // its lock, recovered from poisoning by `lock`, and cleared below.
        let (why, acked) = std::panic::catch_unwind(std::panic::AssertUnwindSafe(&mut attempt))
            .unwrap_or_else(|_| {
                (
                    "the connection to the hardware sensors service failed (internal error)"
                        .to_owned(),
                    false,
                )
            });
        lock(shared).clear(why);
        let (wait, next) = backoff_after(backoff, acked);
        backoff = next;
        let until = std::time::Instant::now().checked_add(wait);
        while !stop.load(Ordering::Acquire) && !recording.stopped() {
            let left = until.map_or(Duration::ZERO, |u| {
                u.saturating_duration_since(std::time::Instant::now())
            });
            if left.is_zero() {
                break;
            }
            std::thread::park_timeout(left);
        }
    }
}

/// How long the connection thread stays parked at most while recording is stopped: a guard, the switch's hook ends
/// the wait when it changes.
const PAUSED_RECHECK: Duration = Duration::from_secs(60);

impl Drop for BrokerClient {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        // A connected read waits on the stop event (item 255); a failed raise leaves it to its next record.
        if let Some(events) = &self.events {
            let _ = events.stop.set();
        }
        if let Some(t) = self.thread.take() {
            // The thread may wait parked between two attempts (item 255).
            t.thread().unpark();
            let _ = t.join();
        }
    }
}

impl Provider for BrokerClient {
    fn source(&self) -> &str {
        SOURCE
    }

    fn describe(&self) -> Vec<SeriesDesc> {
        SERIES
            .iter()
            .filter_map(|(metric, _)| {
                perfy_model::metrics::desc(metric, EntityKey::cpu_package(0), SOURCE).ok()
            })
            .collect()
    }

    fn cadence(&self) -> Cadence {
        Cadence::FAST_1S
    }

    fn sample(&mut self, ctx: &TickCtx, out: &mut FrameWriter) -> Result<(), ProviderError> {
        let s = lock(&self.shared);
        if let Link::Down(why) = &s.link {
            return Err(ProviderError::Absent {
                reason: ReasonCode::BrokerNotRunning,
                detail: why.clone(),
            });
        }
        let fresh = s.sample.as_ref().filter(|(qpc, _)| {
            let age = qpc_micros_between(QpcInstant(*qpc), ctx.qpc, ctx.qpc_frequency);
            age <= i64::try_from(MAX_AGE.as_micros()).unwrap_or(i64::MAX)
        });
        match &s.status {
            Some(st) if st.state == State::Running => {}
            // The helper skipped a sample on a held PCI mutex and retries 250 ms later: the latest sample is
            // carried while it is within MAX_AGE (BC-351), as at any tick: written once, then nothing (DEC-223).
            Some(st) if is_contended(st) && fresh.is_some() => {}
            Some(st) => {
                return Err(ProviderError::Absent {
                    reason: absent_reason(st),
                    detail: perfy_model::sanitize::text(
                        &st.detail,
                        perfy_model::sanitize::MAX_DETAIL,
                    ),
                });
            }
            None => {
                return Err(ProviderError::Absent {
                    reason: ReasonCode::Transient,
                    detail: "no status from the hardware sensors service yet".to_owned(),
                });
            }
        }
        let Some((qpc, sample)) = fresh else {
            for i in 0..SERIES.len() {
                out.invalid(i, SampleFlags::STALE);
            }
            return Ok(());
        };
        // Item 309 (ING-12): a sample is written once; within its carry the next ticks write nothing.
        if self.written == Some(*qpc) {
            return Ok(());
        }
        for (i, (metric, field)) in SERIES.iter().enumerate() {
            if let Some(v) = sample.get(*field).map(|v| rmsdk_stored(metric, v)) {
                out.put(i, v);
            }
        }
        self.written = Some(*qpc);
        Ok(())
    }
}

/// The value the store keeps of `value`, read for `metric` (integration follow-up review SR-05): rounded to the
/// resolution of its series as the store's writer rounds it, which is how the broker's record judgement takes it
/// (`perfy_model::rmsdk::Field::as_stored`, integration security review I1). The assembler takes the DEC-125 flag on
/// what the provider writes, so a value read within half a step outside its range, which the store keeps on the range's
/// edge, is not flagged: an `rmsdk` sample flagged IMPLAUSIBLE with a value inside its range is then one the store's
/// repair flagged, the rule that makes the repair reversible from the data (DEC-217). Before, the value as read was
/// written, and such a value was stored inside its range with the collector's flag.
fn rmsdk_stored(metric: &str, value: f32) -> f64 {
    let value = f64::from(value);
    perfy_model::rmsdk::Field::from_metric(metric).map_or(value, |field| field.as_stored(value))
}

/// Whether the rmsdk helper reports a sample skipped because another tool held `Global\Access_PCI` for the
/// whole wait (CR-R11-F01): the helper runs and retries 250 ms later.
fn is_contended(st: &Status) -> bool {
    st.state == State::Unavailable && st.reason == Some(ReasonCode::Contended)
}

/// The reason a provider reports for a broker status that is not `Running` (both sources): the broker's reason,
/// `Transient` without one. OFF-EDGE (#120, DEC-173): the broker's safety stop whose mark it could not write,
/// `Disabled{UnexpectedSideEffect}` with [`CODE_MARK_NOT_WRITTEN`], is `StopNotRecorded`, so the window says the
/// stop is not recorded instead of showing the command that deletes the mark. Any other code of the stop, 0 or one
/// this build does not name, is the recorded stop (`UnexpectedSideEffect`); the code is never used as a number.
/// A `StopNotRecorded` the broker sends itself (or republishes from a helper) is `Transient`
/// ([`ReasonCode::received`], L-1): only this mapping makes it. So are `BrokerNotRunning`, `NoAgentInSession` and
/// `PartRestarting` (item 648): the collector derives them from its own link, its own query of the service manager,
/// its own count of the agents and its own parts, never from a status. `DisabledByConfig` counts only with
/// `Disabled`, the state the broker publishes it with (item 499, review R499-6); on `Unavailable` it is a helper's,
/// and `Transient`.
pub fn absent_reason(st: &Status) -> ReasonCode {
    match (st.state, st.reason) {
        (State::Disabled, Some(ReasonCode::UnexpectedSideEffect))
            if st.code == CODE_MARK_NOT_WRITTEN =>
        {
            ReasonCode::StopNotRecorded
        }
        // Item 499 (review R499-6): the broker publishes its switch only as `Disabled`; the reason on an `Unavailable`
        // status comes from a helper's relayed status, and the window would tell an administrator to edit a file
        // that holds `auto`.
        (State::Unavailable, Some(ReasonCode::DisabledByConfig)) => ReasonCode::Transient,
        (_, Some(reason)) => reason.received(),
        (_, None) => ReasonCode::Transient,
    }
}

/// The source name of the PawnIO series.
pub const PAWNIO_SOURCE: &str = "pawnio";
/// The chip name of the Super I/O inputs (`chip/nct6687d-r.<input>`) for every layout of
/// `perfy_model::board::nct6687` the helper reads: it chooses the MSI 800-series, generic or common layout by the
/// board (`nct6687::profile_for`, item 309, ING-04), and each layout reads its inputs under their numbers in the MSI
/// table, so a series keeps its entity whatever the layout.
pub const SUPERIO_CHIP: &str = "nct6687d-r";
/// The detail of the `pawnio` source's Degraded status while the helper refuses the Super I/O images
/// ([`superio_refused`]; re-review of item 309, N1).
pub const SUPERIO_REFUSED: &str = "Super I/O image refused; board sensors not read";
/// The groups of a Super I/O cycle: the helper sends the four at each cycle, a refused one included.
const SUPERIO_GROUPS: [BoardGroup; 4] = [
    BoardGroup::SuperIoTemperature,
    BoardGroup::SuperIoVoltage,
    BoardGroup::SuperIoFanSpeed,
    BoardGroup::SuperIoFanDuty,
];

/// Whether the latest sample of each Super I/O group carries no value, is not contended and is within its carry
/// ([`board_carry`]): the helper refused the image of its latest Super I/O cycle (all 0xFF, SG5-F05, or its ATX rails
/// at 0 V, ING-05), or holds the Super I/O after `SUPERIO_REFUSAL_LIMIT` refusals in a row and sends its groups
/// without values each period (re-review of item 309, N1). The `pawnio` source is then Degraded with
/// [`SUPERIO_REFUSED`]: its Super I/O inputs are SOURCE_ERROR, its CPU and DIMM groups keep their values, and the next
/// Super I/O sample with values ends it. A contended cycle is not a refusal, and a group the helper stopped sending is
/// STALE.
fn superio_refused(boards: &[(u64, BoardSample)], ctx: &TickCtx) -> bool {
    SUPERIO_GROUPS.iter().all(|&group| {
        boards
            .iter()
            .find(|(_, b)| b.group == group)
            .is_some_and(|(qpc, b)| {
                let carry = i64::try_from(board_carry(group).as_micros()).unwrap_or(i64::MAX);
                !b.contended
                    && b.values.iter().all(Option::is_none)
                    && qpc_micros_between(QpcInstant(*qpc), ctx.qpc, ctx.qpc_frequency) <= carry
            })
    })
}

/// The period of the helper's cycle of `group` (sensors.md §10): Super I/O 2 s, DIMMs 5 s, CPU and IntelMSR 1 s.
pub fn board_period(group: BoardGroup) -> Duration {
    match group {
        BoardGroup::CpuTemperature
        | BoardGroup::IntelPackage
        | BoardGroup::IntelCoreTemperature
        | BoardGroup::IntelCoreVoltage => Duration::from_secs(1),
        BoardGroup::DimmTemperature => Duration::from_secs(5),
        BoardGroup::SuperIoTemperature
        | BoardGroup::SuperIoVoltage
        | BoardGroup::SuperIoFanSpeed
        | BoardGroup::SuperIoFanDuty => Duration::from_secs(2),
    }
}

/// How much later than one period the next sample of a source may come before the source counts as stopped (item
/// 309, ING-12, DEC-223). The helpers stamp a sample when they send it; a cycle whose 100 ms mutex wait timed out is
/// tried again 250 ms after that wait (BC-350) and may wait up to 100 ms more, so with the reads and the delivery
/// its sample comes up to about 0.5 s after the period (Ryzen Master: about 1.27 s after the sample before, BC-351;
/// up to 1.45 s); 0.8 s leaves at least 0.3 s of margin. It was 0.5 s, which left none for a retried PawnIO cycle
/// (security review of item 309, L5).
pub const CARRY_SLACK: Duration = Duration::from_millis(800);

/// How long a group's latest sample is carried (item 309, ING-12, DEC-223): one period of the group's cycle plus
/// [`CARRY_SLACK`]. Within it, a tick that finds the sample's entry already written writes nothing for the series
/// (the series has no sample at that tick); past it the helper has stopped sending the group and its series are
/// STALE. Before, the latest sample was written again at every tick for two and a half periods, so each Super I/O
/// reading was stored twice and each DIMM reading five times as new readings, and a group whose helper stopped
/// kept its last values for 4 s (Super I/O) or 12 s (DIMMs).
pub fn board_carry(group: BoardGroup) -> Duration {
    board_period(group).saturating_add(CARRY_SLACK)
}

/// The collector's core entities by core rank (cores ranked by their lowest logical processor, cpu-support.md §5.1
/// rule 3, the rank the PawnIO helper's Intel per-core groups use): the `cpu/pkgP/ccdC/coreK` of each rank.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CoreEntities(pub Vec<EntityKey>);

impl CoreEntities {
    /// The core entity of rank `rank`, when the layout holds one.
    pub fn get(&self, rank: usize) -> Option<EntityKey> {
        self.0.get(rank).cloned()
    }

    /// This machine's core entities, as the `cpu` provider names them
    /// (`perfy_collect::providers::cpu::core_entities` of the processor topology, N3B-F12); none when the topology
    /// cannot be read or gives no layout: the Intel per-core groups then give no series and every other input still
    /// maps.
    pub fn of_this_machine() -> CoreEntities {
        perfy_win::cpu::topology()
            .ok()
            .and_then(|t| perfy_collect::providers::cpu::core_entities(&t).ok())
            .map(CoreEntities)
            .unwrap_or_default()
    }
}

/// The Intel package fields of [`BoardGroup::IntelPackage`], by input.
pub const INTEL_PACKAGE_SERIES: [&str; 6] = [
    "cpu.temp.package",
    "cpu.temp.limit",
    "cpu.throttle",
    "cpu.pl1.limit",
    "cpu.pl2.limit",
    "cpu.pl1.time",
];

/// The metric and entity of input `input` of `group`; `None` for an index the group cannot carry, and for an
/// Intel core rank that `cores` does not hold.
pub fn board_series(
    group: BoardGroup,
    input: usize,
    cores: &CoreEntities,
) -> Option<(&'static str, EntityKey)> {
    let chip = |what: &str| EntityKey::chip(&format!("{SUPERIO_CHIP}.{what}{input}")).ok();
    match group {
        _ if input >= group.capacity() => None,
        BoardGroup::SuperIoTemperature => Some(("board.temp", chip("temp")?)),
        BoardGroup::SuperIoVoltage => Some(("board.voltage", chip("vin")?)),
        BoardGroup::SuperIoFanSpeed => Some(("board.fan.speed", chip("fan")?)),
        BoardGroup::SuperIoFanDuty => Some(("board.fan.duty", chip("fan")?)),
        BoardGroup::CpuTemperature if input == 0 => Some(("cpu.tctl", EntityKey::cpu_package(0))),
        BoardGroup::CpuTemperature => Some((
            "cpu.temp.ccd",
            EntityKey::cpu_ccd(0, u16::try_from(input - 1).ok()?),
        )),
        BoardGroup::DimmTemperature => Some((
            "mem.dimm.temp",
            EntityKey::chip(&format!("spd5118-{:02x}", 0x50 + input)).ok()?,
        )),
        BoardGroup::IntelPackage => Some((
            INTEL_PACKAGE_SERIES.get(input).copied()?,
            EntityKey::cpu_package(0),
        )),
        BoardGroup::IntelCoreTemperature => Some(("cpu.temp.core", cores.get(input)?)),
        BoardGroup::IntelCoreVoltage => Some(("cpu.voltage.core", cores.get(input)?)),
    }
}

/// Whether input `input` of `group` becomes a series only once it reads a value other than 0 (item 309, ING-01 and
/// ING-03, BC-08): a Super I/O temperature or voltage input without a name in the profile the helper reads
/// (`perfy_model::board::nct6687::MSI`; a gap of the table, a number no longer read, has none), whose register pair
/// reads 0x00 0x00 (0 °C, 0 V) when nothing is
/// connected to it, and every fan header's speed (an empty header reads 0 rpm). Measured on the development board
/// from 2026-11-08 to 2026-11-16: the 13 unnamed inputs temp4 to temp15 and vin13 and the three empty headers read 0
/// every second, and were stored as readings. Once described, the series keeps every value, 0 included (a fan that
/// stops). A named input is connected by the board's design, so its first value describes it; a duty is the
/// controller's output, a reading also on an empty header.
fn described_after_nonzero(group: BoardGroup, input: usize) -> bool {
    use perfy_model::board::nct6687::MSI;
    match group {
        BoardGroup::SuperIoTemperature => MSI
            .temperatures
            .get(input)
            .copied()
            .flatten()
            .is_none_or(|t| t.label.is_none()),
        BoardGroup::SuperIoVoltage => MSI
            .voltages
            .get(input)
            .copied()
            .flatten()
            .is_none_or(|v| v.label.is_none()),
        BoardGroup::SuperIoFanSpeed => true,
        BoardGroup::SuperIoFanDuty
        | BoardGroup::CpuTemperature
        | BoardGroup::DimmTemperature
        | BoardGroup::IntelPackage
        | BoardGroup::IntelCoreTemperature
        | BoardGroup::IntelCoreVoltage => false,
    }
}

/// The `pawnio` provider: the PawnIO values of the broker connection held by a [`BrokerClient`].
pub struct PawnioProvider {
    shared: Arc<Mutex<Shared>>,
    /// The inputs that have reported a value, in the order they first did (the series order).
    seen: Vec<(BoardGroup, usize)>,
    changed: bool,
    /// The core entities by rank, for the Intel per-core groups.
    cores: CoreEntities,
    /// Per series (the index of `seen`): the QPC time of the group sample whose entry the series had written last
    /// (item 309, ING-12): a later tick that finds the same sample writes nothing.
    written: Vec<Option<u64>>,
    /// The step check of each fan header's speed readings, by input (item 309, ING-02).
    fans: [FanSteps; perfy_model::board::nct6687::MAX_INPUTS],
    /// [`Shared::pawnio_runs`] when the fan checks last started from nothing.
    fan_runs: u64,
}

/// A fan speed reading more than this fraction above the last reading written is a step that waits for the next
/// reading (item 309, ING-02, DEC-223). The embedded controller of the development board miscounts the tach pulses of
/// its PUMP_SYS1 header: 1 929 to 2 511 single-cycle jumps a day (2026-11-08 to 2026-11-16), at about 4/3 and
/// 1.82 times the speed the Kraken reported for the same pump at the same second (at least 1.29 times), and at
/// about 5/6 and 6/7 of it. The real speed steps of the pump on its curve were at most +13 % (1 380 to 1 560 rpm).
pub const FAN_STEP_UP: f64 = 0.25;
/// A fan speed reading more than this fraction below the last reading written is a step that waits for the next
/// reading ([`FAN_STEP_UP`]): below the miscounts at 5/6 and 6/7 of the speed (-17 % and -14 %), which a 25 % bound
/// let through (about 450 to 610 a day), and above the real decreases of the pump (at most -11.5 %, 1 560 to
/// 1 380 rpm). Checked on the stored readings of 2026-11-12 and 2026-11-16 (sensors.md §10).
pub const FAN_STEP_DOWN: f64 = 0.13;
/// A step is written when the next reading is within this fraction of it ([`FanSteps`]).
pub const FAN_CONFIRM: f64 = 0.10;
/// The pending cycle in a row at which a header is SOURCE_ERROR, once ([`FanSteps`]; DEC-223). The third pending
/// cycle is the first at which the last confirmed reading is 6 s old, past the 5 s (2.5 periods of 2 s) for which the
/// window shows a series' last value as current: up to the second, the carried reading is still a current one; from
/// the third, the header has given no reading the check could confirm for longer than the window waits, and says so.
/// On the development board (2026-11-12 and 2026-11-16), runs of pending cycles on PUMP_SYS1 had a length of 1 (2,899
/// and 2,743 a day), 2 (2 and 3) and 3 (4 and 1, each after a pair of miscounts that confirmed each other kept the
/// true speed waiting), never more; the four system fans had 2 runs of 1 in the two days.
pub const FAN_PENDING_LIMIT: u32 = 3;

/// The step check of one fan header's speed readings (item 309, ING-02, BC-2909, DEC-223): a reading more than
/// [`FAN_STEP_UP`] above or [`FAN_STEP_DOWN`] below the last reading written is written only when the next reading
/// confirms it (within [`FAN_CONFIRM`] of it). A step that is not confirmed is pending: nothing is written for its
/// cycle (no SOURCE_ERROR, no STALE), the group's sample keeps the last confirmed reading carried, and the next cycle
/// is compared again; at every [`FAN_PENDING_LIMIT`]th pending cycle in a row the header is SOURCE_ERROR (the
/// third, the sixth, ...), so a header that never settles keeps showing a fault and writes something every 6 s
/// (security review of item 309, L2: it wrote nothing after its first fault). The check starts again from nothing
/// when the group goes STALE (the helper stopped sending it) and at a new connection or a new run of the helper
/// ([`Shared::pawnio_runs`]), so an old reading never holds a header's next readings pending; an `Unavailable` status
/// of a run that goes on (a failed cycle of any bus, a DIMM's SMBus included) keeps it (review N3: a tach glitch just
/// after such a status was written). A confirmed step costs one cycle (one 2 s cycle of a real change,
/// measured on the development board: 13 to 22 a day on the pump, 2 in two days on the four system fans). Two
/// miscounts in a row confirm each other and are written, as is a 6/7 miscount after a low reading (48 to 147 a day on
/// the pump together); a comparison with the cooler's own report of the pump would refuse them, and is not made (fans
/// are outside DEC-127's comparison). The first reading, and every reading of a header with nothing written yet, is
/// written. A fan that stops reads 0 rpm twice and is written at the second.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
struct FanSteps {
    /// The last reading written.
    written: Option<f64>,
    /// A step waiting for the next reading.
    pending: Option<f64>,
    /// Pending cycles in a row since the last reading written.
    run: u32,
}

/// What the step check does with a fan speed reading ([`FanSteps::admit`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FanStep {
    /// Written.
    Write,
    /// Pending: nothing is written for its cycle.
    Wait,
    /// Every [`FAN_PENDING_LIMIT`]th pending cycle in a row: SOURCE_ERROR.
    Fault,
}

impl FanSteps {
    /// What happens to the header's next reading `rpm`.
    fn admit(&mut self, rpm: f64) -> FanStep {
        let steady = self
            .written
            .is_none_or(|w| rpm <= w * (1.0 + FAN_STEP_UP) && rpm >= w * (1.0 - FAN_STEP_DOWN));
        let confirms = self
            .pending
            .is_some_and(|p| (rpm - p).abs() <= FAN_CONFIRM * p);
        if steady || confirms {
            self.written = Some(rpm);
            self.pending = None;
            self.run = 0;
            return FanStep::Write;
        }
        self.pending = Some(rpm);
        self.run = self.run.saturating_add(1);
        if self.run.is_multiple_of(FAN_PENDING_LIMIT) {
            FanStep::Fault
        } else {
            FanStep::Wait
        }
    }
}

impl BrokerClient {
    /// The `pawnio` provider over this client's connection (M9.7), with this machine's core entities
    /// ([`CoreEntities::of_this_machine`]): the provider of the service and of the console host, whose Intel
    /// per-core groups map to the `cpu` provider's cores (N3B-F12).
    pub fn pawnio(&self) -> PawnioProvider {
        self.pawnio_with_cores(CoreEntities::of_this_machine())
    }

    /// The `pawnio` provider with the given core entities by rank (cpu-support.md §4.3; tests pass a layout).
    pub fn pawnio_with_cores(&self, cores: CoreEntities) -> PawnioProvider {
        PawnioProvider::new(Arc::clone(&self.shared), cores)
    }
}

impl PawnioProvider {
    fn new(shared: Arc<Mutex<Shared>>, cores: CoreEntities) -> PawnioProvider {
        PawnioProvider {
            shared,
            seen: Vec::new(),
            changed: false,
            cores,
            written: Vec::new(),
            fans: [FanSteps::default(); perfy_model::board::nct6687::MAX_INPUTS],
            fan_runs: 0,
        }
    }

    /// Adds the inputs of the latest samples that carry a value and are not series yet; an input of
    /// [`described_after_nonzero`] only once its value is not 0.
    fn note_inputs(&mut self, boards: &[(u64, BoardSample)]) {
        for (_, b) in boards {
            for (i, v) in b.values.iter().enumerate() {
                if v.is_some_and(|v| v != 0.0 || !described_after_nonzero(b.group, i))
                    && !self.seen.contains(&(b.group, i))
                    && board_series(b.group, i, &self.cores).is_some()
                {
                    self.seen.push((b.group, i));
                    self.written.push(None);
                    self.changed = true;
                }
            }
        }
    }
}

impl Provider for PawnioProvider {
    fn source(&self) -> &str {
        PAWNIO_SOURCE
    }

    fn describe(&self) -> Vec<SeriesDesc> {
        self.seen
            .iter()
            .filter_map(|&(g, i)| {
                let (metric, entity) = board_series(g, i, &self.cores)?;
                perfy_model::metrics::desc(metric, entity, PAWNIO_SOURCE).ok()
            })
            .collect()
    }

    fn cadence(&self) -> Cadence {
        Cadence::FAST_1S
    }

    fn description_changed(&mut self) -> bool {
        let boards = lock(&self.shared).boards.clone();
        self.note_inputs(&boards);
        std::mem::take(&mut self.changed)
    }

    fn sample(&mut self, ctx: &TickCtx, out: &mut FrameWriter) -> Result<(), ProviderError> {
        let s = lock(&self.shared);
        // Security review of item 309 (L2, N3): the fan checks start again with a new connection or a new run of
        // the helper, not after a status of a run that goes on (a failed cycle of another bus is Transient).
        if s.pawnio_runs != self.fan_runs {
            self.fans = [FanSteps::default(); perfy_model::board::nct6687::MAX_INPUTS];
            self.fan_runs = s.pawnio_runs;
        }
        if let Link::Down(why) = &s.link {
            return Err(ProviderError::Absent {
                reason: ReasonCode::BrokerNotRunning,
                detail: why.clone(),
            });
        }
        match &s.pawnio_status {
            Some(st) if st.state == State::Running => {}
            Some(st) => {
                return Err(ProviderError::Absent {
                    reason: absent_reason(st),
                    detail: perfy_model::sanitize::text(
                        &st.detail,
                        perfy_model::sanitize::MAX_DETAIL,
                    ),
                });
            }
            None => {
                return Err(ProviderError::Absent {
                    reason: ReasonCode::Transient,
                    detail: "no PawnIO status from the hardware sensors service yet".to_owned(),
                });
            }
        }
        // Re-review of item 309, N1: while the helper refuses the Super I/O images the source works in part.
        if superio_refused(&s.boards, ctx) {
            out.degraded(ReasonCode::Transient, SUPERIO_REFUSED.to_owned());
        }
        for (index, &(group, input)) in self.seen.iter().enumerate() {
            let latest = s.boards.iter().find(|(_, b)| b.group == group);
            let measured = s.measured.iter().find(|m| m.sample.group == group);
            let written = self.written.get(index).copied().flatten();
            let wrote = match board_entry(latest, measured, input, ctx, written) {
                BoardEntry::Reading { qpc, value } => {
                    // ING-02: a fan speed step waits for the next cycle to confirm it; nothing is written while it
                    // is pending (the last confirmed reading stays carried), SOURCE_ERROR at every third pending cycle.
                    let step = match (group, self.fans.get_mut(input)) {
                        (BoardGroup::SuperIoFanSpeed, Some(f)) => f.admit(value),
                        _ => FanStep::Write,
                    };
                    match step {
                        FanStep::Write => out.put(index, value),
                        FanStep::Wait => {}
                        FanStep::Fault => out.invalid(index, SampleFlags::SOURCE_ERROR),
                    }
                    qpc
                }
                BoardEntry::Failed { qpc } => {
                    out.invalid(index, SampleFlags::SOURCE_ERROR);
                    qpc
                }
                BoardEntry::Stale => {
                    out.invalid(index, SampleFlags::STALE);
                    // L2: the helper stopped sending the group: its fan checks start again.
                    if group == BoardGroup::SuperIoFanSpeed
                        && let Some(f) = self.fans.get_mut(input)
                    {
                        *f = FanSteps::default();
                    }
                    continue;
                }
                BoardEntry::Written => continue,
            };
            if let Some(w) = self.written.get_mut(index) {
                *w = Some(wrote);
            }
        }
        Ok(())
    }
}

/// What the pawnio provider writes for one series at a tick ([`board_entry`]).
#[derive(Debug, Clone, Copy, PartialEq)]
enum BoardEntry {
    /// The reading of the group sample read at `qpc`, written once.
    Reading { qpc: u64, value: f64 },
    /// SOURCE_ERROR for the group sample read at `qpc`, written once: the sample does not carry the input, or the
    /// cycle was skipped on a busy bus.
    Failed { qpc: u64 },
    /// STALE: no sample of the group within its carry ([`board_carry`]), the helper stopped sending it.
    Stale,
    /// Nothing: the entry of the group's current sample was written at an earlier tick, so the series has no sample
    /// at this tick (item 309, ING-12, DEC-223).
    Written,
}

/// What the pawnio provider writes for `input` of a group whose latest sample is `latest` and latest measured
/// sample is `measured`, when the series last had the entry of the sample read at `written` written (item 309,
/// ING-12, DEC-223: a reading is written once, at the first tick that finds it):
///
/// - STALE when the latest sample is older than the group's carry ([`board_carry`]: one period and 0.8 s), or
///   when there is none;
/// - nothing ([`BoardEntry::Written`]) when the latest sample's entry was written already: the series has no
///   sample at this tick, and the window keeps showing the reading;
/// - otherwise the value of the input, or SOURCE_ERROR for an input the sample does not carry or a throttle mask
///   that is not one ([`stored`]).
///
/// A contended cycle (another tool held the bus mutex for the whole wait) has no reading. When it is the only
/// contended cycle since a measurement that is within two periods and 0.8 s, it is carried as one more tick without
/// a sample after that measurement (LUI-04: about one second in five was contended on the reference machine with
/// HWiNFO and a board vendor's utility running, mostly single seconds), and the measurement is written there if no
/// tick had written it yet; otherwise it is SOURCE_ERROR. Before item 309 that carry wrote the measurement again,
/// flagged ESTIMATED, and the ordinary hold wrote it again without a flag.
fn board_entry(
    latest: Option<&(u64, BoardSample)>,
    measured: Option<&Measured>,
    input: usize,
    ctx: &TickCtx,
    written: Option<u64>,
) -> BoardEntry {
    let Some((qpc, board)) = latest else {
        return BoardEntry::Stale;
    };
    let within = |qpc: u64, limit: Duration| {
        let limit = i64::try_from(limit.as_micros()).unwrap_or(i64::MAX);
        qpc_micros_between(QpcInstant(qpc), ctx.qpc, ctx.qpc_frequency) <= limit
    };
    if !within(*qpc, board_carry(board.group)) {
        return BoardEntry::Stale;
    }
    if board.contended {
        let over_one_skip = board_period(board.group)
            .saturating_mul(2)
            .saturating_add(CARRY_SLACK);
        if let Some(m) = measured.filter(|m| m.contended_after == 1 && within(m.qpc, over_one_skip))
        {
            if written == Some(m.qpc) {
                return BoardEntry::Written;
            }
            if let Some(value) = m
                .sample
                .get(input)
                .and_then(|v| stored(board.group, input, v))
            {
                return BoardEntry::Reading { qpc: m.qpc, value };
            }
        }
        if written == Some(*qpc) {
            return BoardEntry::Written;
        }
        return BoardEntry::Failed { qpc: *qpc };
    }
    if written == Some(*qpc) {
        return BoardEntry::Written;
    }
    match board.get(input).and_then(|v| stored(board.group, input, v)) {
        Some(value) => BoardEntry::Reading { qpc: *qpc, value },
        None => BoardEntry::Failed { qpc: *qpc },
    }
}

/// The input of [`BoardGroup::IntelPackage`] that carries the throttle mask ([`INTEL_PACKAGE_SERIES`]).
const THROTTLE_INPUT: usize = 2;

/// A decoded value as its series stores it: the throttle mask only when it is one, an exact integer from 0 to
/// 2^24 - 1 (the wire contract of cpu-support.md §4.3, N3B-F09; `throttle::from_value`); every other input as
/// decoded (DEC-125: the assembler flags a value outside its plausible range).
fn stored(group: BoardGroup, input: usize, v: f32) -> Option<f64> {
    let v = f64::from(v);
    if group == BoardGroup::IntelPackage && input == THROTTLE_INPUT {
        return perfy_model::board::intel_msr::throttle::from_value(v).map(f64::from);
    }
    Some(v)
}

/// TM-59, SG5-01: the warning `PawnIoExposedToNonAdmins` when the PawnIO device opened for this (non-admin)
/// account; `None` otherwise. Absent and refused devices are the expected states.
pub fn pawnio_exposure_warning(e: perfy_win::exposure::Exposure) -> Option<String> {
    use perfy_win::exposure::Exposure;
    match e {
        Exposure::Exposed => Some(
            "PawnIoExposedToNonAdmins: the PawnIO device opens for this non-administrator account; reinstall \
             PawnIO without the expose-to-non-administrators option (gate item SG5-01)"
                .to_owned(),
        ),
        Exposure::NotExposed | Exposure::Absent => None,
        Exposure::Unknown(code) => Some(format!(
            "the PawnIO exposure check failed with Win32 error {code}"
        )),
    }
}

/// An `Unstarted` provider for each of the broker's sources, with the status `error` gives them.
fn unstarted(error: &ProviderError) -> Vec<Box<dyn Provider>> {
    vec![
        Box::new(Unstarted::new(SOURCE, error)),
        Box::new(Unstarted::new(PAWNIO_SOURCE, error)),
    ]
}

/// The broker's sources on a console host started without `--broker-pipe` (item 619, as #181 lists PresentMon
/// without `--frame-target`): both listed as `Unavailable{DisabledByConfig}` with
/// [`perfy_model::source_names::BROKER_NOT_CONNECTED`], so that the window does not read their absence as the
/// hardware sensors service not installed.
pub fn console_without_pipe() -> Vec<Box<dyn Provider>> {
    unstarted(&ProviderError::Unavailable {
        reason: ReasonCode::DisabledByConfig,
        detail: perfy_model::source_names::BROKER_NOT_CONNECTED.to_owned(),
    })
}

/// The providers of the service: `rmsdk` and `pawnio` over one connection, only when the broker service is
/// installed (the Broker feature); `Unavailable{BrokerNotRunning}` and no provider when the service manager says it
/// is not, so that the window reads the missing entries as not installed. A connection thread that cannot start is
/// reported as in [`providers`].
pub fn service_providers(
    recording: &RecordingSwitch,
    skipped: &mut Vec<String>,
) -> Result<Vec<Box<dyn Provider>>, ProviderError> {
    let installed = perfy_win::scm::query_service(SERVICE_NAME)
        .map(|config| config.is_some())
        .map_err(|e| e.to_string());
    service_providers_for(installed, recording, skipped)
}

/// [`service_providers`] for the service manager's answer `installed` (Windows' error as text when the query
/// failed). Item 619: a failed query lists both sources as `Unavailable{BrokerNotRunning}` with
/// [`perfy_model::source_names::BROKER_NOT_QUERIED`] and the error, and adds one line to `skipped`: left out, they
/// read as a service that is not installed, while it may be installed and running. The query runs once, when the
/// service starts.
fn service_providers_for(
    installed: Result<bool, String>,
    recording: &RecordingSwitch,
    skipped: &mut Vec<String>,
) -> Result<Vec<Box<dyn Provider>>, ProviderError> {
    match installed {
        Ok(true) => Ok(providers(Target::Service, recording, skipped)),
        Ok(false) => Err(ProviderError::Unavailable {
            reason: ReasonCode::BrokerNotRunning,
            detail: "the hardware sensors service is not installed".to_owned(),
        }),
        Err(e) => {
            let error = ProviderError::Unavailable {
                reason: ReasonCode::BrokerNotRunning,
                detail: format!("{}: {e}", perfy_model::source_names::BROKER_NOT_QUERIED),
            };
            skipped.push(format!(
                "providers {SOURCE} and {PAWNIO_SOURCE} not started: {error}"
            ));
            Ok(unstarted(&error))
        }
    }
}

#[cfg(test)]
#[path = "broker_client_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "broker_client_ingest_tests.rs"]
mod ingest_tests;
