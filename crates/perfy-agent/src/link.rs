//! The agent's connection to the collector (ipc.md §4, §7).
//!
//! - Open with identification-level SQOS, then authenticate the server before writing a byte, as the UI does: the
//!   installed service's pipe must be owned by `NT SERVICE\Perfy` and served by the PID of the running service
//!   `Perfy` (`QueryServiceStatusEx`); a console host's pipe by the current user. A squatter gets nothing.
//! - A missing, busy or unauthenticated pipe only delays the connection: retries after 1 s, doubling to 30 s.
//! - Opening denied (`ERROR_ACCESS_DENIED`) is not taken as proof that this account is not a reader (SG3A-F01):
//!   the pipe namespace is global, so while the collector is down another account can create the name with a
//!   DACL that leaves the reader out. The start check runs again ([`run`]'s `recheck`, which re-reads
//!   `ReaderSid`): if it now fails, the agent ends ([`Ending::Denied`], `exit::REFUSED`, not restarted); if it
//!   passes, the denial is a squatter or a configuration being changed, and the agent retries after [`DENIED`] (60 s
//!   doubling to 10 min; a console-host target uses [`RETRY`]).
//! - Handshake: the UI `Hello` layout with the agent kind and the agent protocol
//!   version (`perfy_wire::agent::PROTO_VERSION`), answered by `HelloAck` (then
//!   `Configure`) or `Error` (retried later: a version mismatch is a partial installation, a refusal a
//!   duplicate). A `Shutdown` in place of the `HelloAck` is obeyed as in a session: `Stop` is retried, any other
//!   reason ends the agent.
//! - The sources start at the first `HelloAck` and run until the agent ends (#88, DEC-184): an agent that the
//!   collector sends away before accepting it (recording stopped, maintenance, a duplicate) builds no source, so
//!   it loads no vendor library.
//! - Then the sources' messages, a `Heartbeat` after 5 s without one, and the collector's `Configure` and
//!   `Shutdown`: `Stop` means reconnect later; `Maintenance` and `Duplicate` end the agent.
//! - Each source runs on a thread of its own ([`crate::contain`], AGENTS.md §15): a source that panics or hangs
//!   leaves the others and this connection working. A message that cannot be encoded (a source's bug) is logged
//!   and dropped; only a failed write ends the connection.

use crate::args::Target;
use crate::contain::{HANG_LIMIT, Runner, Spec};
use crate::stop::Stop;
use perfy_ipc::client::{ServerCheck, authenticate};
use perfy_ipc::conn::{Awaited, FrameConn, Incoming};
use perfy_model::log::Logger;
use perfy_win::pipe::{Pipe, StopEvent, WakeEvent};
use perfy_wire::agent::{
    AgentMessage, CollectorMessage, Configure, HEARTBEAT_INTERVAL_S, MAX_AGENT_PAYLOAD,
    MAX_COLLECTOR_PAYLOAD, PROTO_VERSION, ShutdownReason,
};
use perfy_wire::ui::{ClientKind, Hello};
use std::sync::Arc;
use std::sync::atomic::AtomicU64;
use std::time::{Duration, Instant};

/// Waits between connection attempts: `first`, doubling to `max`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Backoff {
    pub first: Duration,
    pub max: Duration,
}

impl Backoff {
    /// The wait after `previous` (none: the first one).
    pub fn next(self, previous: Option<Duration>) -> Duration {
        previous.map_or(self.first, |p| (p * 2).min(self.max))
    }
}

/// After a missing, busy or unauthenticated pipe, or a lost connection.
pub const RETRY: Backoff = Backoff {
    first: Duration::from_secs(1),
    max: Duration::from_secs(30),
};
/// After an access-denied open by an account that still passes the start check (SG3A-F01).
pub const DENIED: Backoff = Backoff {
    first: Duration::from_secs(60),
    max: Duration::from_secs(600),
};

/// The wait policy after a denied open for `target`: a console host (development and tests, no installed
/// configuration) uses the short one.
pub fn denied_backoff(target: &Target) -> Backoff {
    match target {
        Target::Service => DENIED,
        Target::Console(_) => RETRY,
    }
}
/// How long a write may take before the connection is given up.
const WRITE_TIMEOUT: Duration = Duration::from_secs(2);
/// The longest wait of a connected session without a wake-up event (its creation failed): the polled read of before
/// item 255.
const POLL: Duration = Duration::from_millis(100);
/// The longest wait between two looks for a hung source while the agent is not connected ([`wait_between`]): the
/// heartbeat, which bounds the connected session's waits too, so that each step of a call's awake count stays under
/// [`crate::contain::AWAKE_STEP_MAX`] (item 549).
const LOOK_EVERY: Duration = Duration::from_secs(HEARTBEAT_INTERVAL_S);

/// Something the agent reports (foreground app, input idle, GPU values, ...). Each source is built and used on a
/// thread of its own ([`crate::contain::Runner`]), so a vendor session never changes threads.
pub trait Source {
    /// Appends the messages due at `now`.
    fn poll(&mut self, now: Instant, out: &mut Vec<AgentMessage>);
    /// A new connection: everything must be sent again (the collector forgot the previous one).
    fn connected(&mut self) {}
    /// The collector's settings.
    fn configure(&mut self, _settings: &Configure) {}
    /// When the source next has something to do, after a call at `now` (item 255): its runner sleeps until then, or
    /// until a command (a connection, the settings) or its stop wakes it ([`crate::contain`]). `None`: nothing until
    /// a command. The default keeps a source that does not say so polled every [`crate::contain::POLL`].
    fn next_due(&self, now: Instant) -> Option<Instant> {
        now.checked_add(crate::contain::POLL)
    }
}

/// The agent's sources; each is built on its own thread.
pub type Sources = Vec<Spec>;

/// Why the agent stops.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ending {
    /// The stop flag was set (end of session, close request).
    Stopped,
    /// Opening the pipe was denied and the start check run again failed: this account is not (or no longer) a
    /// reader.
    Denied,
    /// The collector said so (maintenance, or another agent of this session).
    Told(ShutdownReason),
    /// The connection thread panicked (a bug): the worker exits with a failure and the supervisor restarts it.
    Failed,
}

/// Why a connection attempt failed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConnectError {
    Denied,
    Retry(String),
    /// The collector answered the `Hello` with a `Shutdown`.
    Shutdown(ShutdownReason),
}

/// The server check of a target.
pub fn check_for(target: &Target) -> ServerCheck {
    match target {
        Target::Service => ServerCheck::collector_service(),
        Target::Console(_) => ServerCheck::console_host(),
    }
}

/// An authenticated connection after an accepted `Hello`.
pub struct Link {
    conn: FrameConn,
    last_sent: Instant,
    /// Turns of the connected session's loop so far (item 255, a test seam): a collector message, a source's
    /// messages, the stop, the heartbeat or a look for a hung source, never a timer.
    turns: Arc<AtomicU64>,
}

/// Why a message was not sent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SendError {
    /// The message is not valid (a source's bug): it is dropped, the connection stays.
    Encode(String),
    /// The write failed: the connection is given up.
    Write(String),
}

fn hello() -> AgentMessage {
    AgentMessage::Hello {
        req_id: 1,
        hello: Hello {
            proto_version: PROTO_VERSION,
            build_id: perfy_ipc::client::build_id(),
            client_kind: ClientKind::Agent,
        },
    }
}

/// Opens the pipe of `target`, authenticates its server, and completes the handshake.
pub fn connect(target: &Target, check: &ServerCheck) -> Result<Link, ConnectError> {
    let pipe = Pipe::open_client(target.pipe(), Duration::from_secs(1)).map_err(|e| {
        if e.is_access_denied() {
            ConnectError::Denied
        } else {
            ConnectError::Retry(format!("the agent pipe is not available: {e}"))
        }
    })?;
    authenticate(&pipe, check).map_err(|e| ConnectError::Retry(e.to_string()))?;
    let mut link = Link {
        conn: FrameConn::new(pipe, MAX_COLLECTOR_PAYLOAD),
        last_sent: Instant::now(),
        turns: Arc::default(),
    };
    link.send(&hello())
        .map_err(|e| ConnectError::Retry(format!("the Hello was not sent: {e:?}")))?;
    match link.receive(Instant::now() + Duration::from_secs(2)) {
        Ok(Some(CollectorMessage::HelloAck { req_id: 1, .. })) => Ok(link),
        Ok(Some(CollectorMessage::Shutdown(reason))) => Err(ConnectError::Shutdown(reason)),
        Ok(Some(CollectorMessage::Error(e))) => Err(ConnectError::Retry(format!(
            "the collector refused the agent: {:?} {}",
            e.code,
            perfy_model::sanitize::text(&e.detail, perfy_model::sanitize::MAX_DETAIL)
        ))),
        Ok(Some(other)) => Err(ConnectError::Retry(format!(
            "unexpected answer to Hello: {other:?}"
        ))),
        Ok(None) => Err(ConnectError::Retry("no answer to Hello".to_owned())),
        Err(e) => Err(ConnectError::Retry(e)),
    }
}

impl Link {
    pub fn send(&mut self, m: &AgentMessage) -> Result<(), SendError> {
        let payload = m
            .to_payload()
            .map_err(|e| SendError::Encode(e.to_string()))?;
        self.conn
            .write_payload(&payload, MAX_AGENT_PAYLOAD, WRITE_TIMEOUT)
            .map_err(|e| SendError::Write(e.to_string()))?;
        self.last_sent = Instant::now();
        Ok(())
    }

    /// The next collector message before `deadline`; `Ok(None)` when none arrived.
    pub fn receive(&mut self, deadline: Instant) -> Result<Option<CollectorMessage>, String> {
        match self.conn.read_frame(deadline).map_err(|e| e.to_string())? {
            Incoming::Frame(p) => CollectorMessage::from_payload(&p)
                .map(Some)
                .map_err(|e| format!("malformed collector message: {e}")),
            Incoming::TimedOut => Ok(None),
            Incoming::Closed => Err("the collector closed the connection".to_owned()),
        }
    }

    /// The next collector message before `deadline` (`None`: no deadline), unless the stop or `wake` ends the wait
    /// first (item 255); `Ok(None)` when no message arrived. A message received in part is kept for the next call.
    fn receive_or_wake(
        &mut self,
        deadline: Option<Instant>,
        stop: &StopEvent,
        wake: Option<&WakeEvent>,
    ) -> Result<Option<CollectorMessage>, String> {
        match self
            .conn
            .read_frame_or_wake(deadline, stop, wake)
            .map_err(|e| e.to_string())?
        {
            Awaited::Frame(p) => CollectorMessage::from_payload(&p)
                .map(Some)
                .map_err(|e| format!("malformed collector message: {e}")),
            Awaited::TimedOut | Awaited::Stopped | Awaited::Woken => Ok(None),
            Awaited::Closed => Err("the collector closed the connection".to_owned()),
        }
    }
}

/// When the connected session must turn if nothing wakes it before (item 255): the heartbeat, the next look for a hung
/// source, and without a wake-up event [`POLL`] from `now`.
fn next_turn(now: Instant, last_sent: Instant, sources: &[Runner], woken: bool) -> Option<Instant> {
    let heartbeat = last_sent.checked_add(Duration::from_secs(HEARTBEAT_INTERVAL_S));
    let hangs = sources
        .iter()
        .filter_map(|s| s.hang_check_at(now, HANG_LIMIT));
    let poll = (!woken).then(|| now.checked_add(POLL)).flatten();
    heartbeat.into_iter().chain(hangs).chain(poll).min()
}

/// Sends `m`; a message that cannot be encoded is logged (once per text) and dropped.
fn send_or_drop(
    link: &mut Link,
    m: &AgentMessage,
    log: &Logger,
    last_dropped: &mut String,
) -> Result<(), String> {
    match link.send(m) {
        Ok(()) => Ok(()),
        Err(SendError::Write(e)) => Err(e),
        Err(SendError::Encode(e)) => {
            if *last_dropped != e {
                log.warn("link", &format!("a message was not sent: {e}"));
                last_dropped.clone_from(&e);
            }
            Ok(())
        }
    }
}

/// Serves one connection (`generation`) until it ends: `Ok(ending)` ends the agent, `Err(why)` asks for a
/// reconnection.
///
/// Item 255 (BC-2975): between two turns the thread waits for a collector message, the stop or `wake`, which the
/// source runners raise after they hand over messages ([`start_sources`]); it drains the runners after every
/// wake-up and before every wait. Its deadlines are the heartbeat and the next look for a hung source
/// ([`Runner::hang_check_at`]). Without `wake` it reads with the [`POLL`] deadline of before.
fn session(
    link: &mut Link,
    stop: &Stop,
    sources: &mut [Runner],
    generation: u64,
    log: &Logger,
    wake: Option<&WakeEvent>,
) -> Result<Ending, String> {
    for s in sources.iter() {
        s.connected(generation);
    }
    let mut pending = Vec::new();
    let mut last_dropped = String::new();
    loop {
        link.turns
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        if stop.is_set() {
            return Ok(Ending::Stopped);
        }
        let deadline = next_turn(Instant::now(), link.last_sent, sources, wake.is_some());
        match link.receive_or_wake(deadline, stop.event(), wake)? {
            None => {}
            Some(CollectorMessage::Configure(c)) => {
                for s in sources.iter() {
                    s.configure(&c);
                }
            }
            Some(CollectorMessage::Shutdown(ShutdownReason::Stop)) => {
                return Err("the collector stops".to_owned());
            }
            Some(CollectorMessage::Shutdown(reason)) => return Ok(Ending::Told(reason)),
            Some(CollectorMessage::Error(e)) => {
                return Err(format!(
                    "the collector ended the connection: {:?} {}",
                    e.code,
                    perfy_model::sanitize::text(&e.detail, perfy_model::sanitize::MAX_DETAIL)
                ));
            }
            Some(CollectorMessage::HelloAck { .. }) => {
                return Err("a second HelloAck".to_owned());
            }
        }
        let now = Instant::now();
        for s in sources.iter_mut() {
            if let Some((line, status)) = s.hang(now, HANG_LIMIT, Some(generation)) {
                log.warn("link", &line);
                pending.extend(status);
            }
            s.drain(generation, &mut pending);
        }
        for m in pending.drain(..) {
            send_or_drop(link, &m, log, &mut last_dropped)?;
        }
        if link.last_sent.elapsed() >= Duration::from_secs(HEARTBEAT_INTERVAL_S) {
            send_or_drop(link, &AgentMessage::Heartbeat, log, &mut last_dropped)?;
        }
    }
}

/// Starts a thread for each source; a source whose thread cannot start is logged and left out. Each raises `wake`
/// after it hands over messages (item 255).
pub fn start_sources(
    specs: Sources,
    log: &Arc<Logger>,
    wake: Option<&Arc<WakeEvent>>,
) -> Vec<Runner> {
    specs
        .into_iter()
        .filter_map(|spec| {
            let name = spec.name;
            Runner::start_waking(spec, log, wake.cloned())
                .map_err(|e| log.error("link", &format!("source {name}: no thread: {e}")))
                .ok()
        })
        .collect()
}

/// Keeps a connection to the collector of `target` until the agent must end; connection problems are logged once
/// per change of their text. `specs` are the agent's sources, started at the first accepted `Hello`
/// ([`start_sources`]) and kept across reconnections. `recheck` is the start check
/// ([`crate::checks::this_process`]), run again after a denied open; `denied` is the wait policy while it passes.
pub fn run(
    target: &Target,
    check: &ServerCheck,
    stop: &Stop,
    specs: Sources,
    log: &Arc<Logger>,
    recheck: &dyn Fn() -> Result<(), String>,
    denied: Backoff,
) -> Ending {
    let mut specs = Some(specs);
    let mut started: Option<Vec<Runner>> = None;
    let mut generation = 0u64;
    let mut retry_wait: Option<Duration> = None;
    let mut denied_wait: Option<Duration> = None;
    let mut last_problem = String::new();
    // Item 255: raised by the source runners after they hand over messages; `None` (creation failed): the session
    // reads with the POLL deadline of before.
    let wake = WakeEvent::new().ok().map(Arc::new);
    loop {
        if stop.is_set() {
            return Ending::Stopped;
        }
        let (problem, wait) = match connect(target, check) {
            Ok(mut link) => {
                log.info("link", "connected to the collector");
                last_problem.clear();
                denied_wait = None;
                retry_wait = None;
                generation = generation.wrapping_add(1);
                let sources = started.get_or_insert_with(|| {
                    start_sources(specs.take().unwrap_or_default(), log, wake.as_ref())
                });
                let ended = session(&mut link, stop, sources, generation, log, wake.as_deref());
                for s in sources.iter() {
                    s.disconnected();
                }
                match ended {
                    Ok(ending) => return ending,
                    Err(why) => {
                        let w = RETRY.next(retry_wait);
                        retry_wait = Some(w);
                        (why, w)
                    }
                }
            }
            Err(ConnectError::Denied) => {
                if let Err(why) = recheck() {
                    log.error(
                        "link",
                        &format!(
                            "opening the agent pipe was denied and the start check fails: {why}"
                        ),
                    );
                    return Ending::Denied;
                }
                retry_wait = None;
                let w = denied.next(denied_wait);
                denied_wait = Some(w);
                (
                    "opening the agent pipe was denied although this account is a reader: another account \
                     may hold the pipe name, or the configuration is being changed"
                        .to_owned(),
                    w,
                )
            }
            Err(ConnectError::Shutdown(ShutdownReason::Stop)) => {
                denied_wait = None;
                let w = RETRY.next(retry_wait);
                retry_wait = Some(w);
                ("the collector stops".to_owned(), w)
            }
            Err(ConnectError::Shutdown(reason)) => {
                log.info(
                    "link",
                    &format!("the collector answered the Hello with Shutdown {reason:?}"),
                );
                return Ending::Told(reason);
            }
            Err(ConnectError::Retry(why)) => {
                denied_wait = None;
                let w = RETRY.next(retry_wait);
                retry_wait = Some(w);
                (why, w)
            }
        };
        if problem != last_problem {
            log.warn("link", &format!("{problem}; retrying"));
            last_problem = problem;
        }
        if wait_between(stop, wait, started.as_deref_mut(), log) {
            return Ending::Stopped;
        }
    }
}

/// Waits `wait` before the next connection attempt, looking at the sources for a hung call at its start and at least
/// every [`LOOK_EVERY`] (item 549, BC-2680). The watchdog counts a call's awake time look by look, each step at most
/// [`crate::contain::AWAKE_STEP_MAX`]; with looks by the connected session alone, the time between two connections
/// counted one step, so a call that hung then was reported up to about 24 s after the reconnection, the collector
/// seeing the source as merely silent meanwhile. A hang found here is logged, and the next connection is told at its first look
/// (R28b-F02). A connection attempt between two waits takes at most about 3 s (the pipe's 1 s open, the Hello's 2 s
/// answer). Returns whether the agent stops.
fn wait_between(stop: &Stop, wait: Duration, sources: Option<&mut [Runner]>, log: &Logger) -> bool {
    wait_looking(stop, wait, LOOK_EVERY, HANG_LIMIT, sources, log)
}

/// [`wait_between`] with the time between two looks and the hang limit given.
fn wait_looking(
    stop: &Stop,
    wait: Duration,
    every: Duration,
    limit: Duration,
    mut sources: Option<&mut [Runner]>,
    log: &Logger,
) -> bool {
    let start = Instant::now();
    loop {
        if let Some(sources) = sources.as_deref_mut() {
            let now = Instant::now();
            for s in sources.iter_mut() {
                if let Some((line, _)) = s.hang(now, limit, None) {
                    log.warn("link", &line);
                }
            }
        }
        let left = wait.saturating_sub(start.elapsed());
        // `Stop::sleep` counts whole milliseconds: less than one is the end of the wait.
        if left < Duration::from_millis(1) {
            return false;
        }
        if stop.sleep(left.min(every)) {
            return true;
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use perfy_ipc::server::{Connection, Handler, Listener, ListenerConfig};
    use perfy_wire::ui::HelloAck;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::mpsc;

    /// A fake collector that accepts the Hello and forwards every later message.
    fn fake(name: &str) -> (Listener, mpsc::Receiver<AgentMessage>) {
        try_fake(name).unwrap()
    }

    fn try_fake(
        name: &str,
    ) -> Result<(Listener, mpsc::Receiver<AgentMessage>), perfy_ipc::server::StartError> {
        let (tx, rx) = mpsc::channel();
        let tx = std::sync::Mutex::new(tx);
        let handler: Handler = Arc::new(move |mut c: Connection| {
            let tx = tx.lock().unwrap().clone();
            let deadline = Instant::now() + Duration::from_secs(5);
            let Ok(Incoming::Frame(first)) = c.conn.read_frame(deadline) else {
                return;
            };
            let Ok(AgentMessage::Hello { req_id, .. }) = AgentMessage::from_payload(&first) else {
                return;
            };
            let ack = CollectorMessage::HelloAck {
                req_id,
                ack: HelloAck {
                    proto_version: PROTO_VERSION,
                    build_id: perfy_ipc::client::build_id(),
                },
            };
            let _ = c.conn.write_payload(
                &ack.to_payload().unwrap(),
                MAX_COLLECTOR_PAYLOAD,
                Duration::from_secs(2),
            );
            while let Ok(Incoming::Frame(p)) =
                c.conn.read_frame(Instant::now() + Duration::from_secs(10))
            {
                let _ = tx.send(AgentMessage::from_payload(&p).unwrap());
            }
        });
        let me = perfy_win::token::process_user_sid().unwrap();
        let sddl = perfy_ipc::sddl::console_host(&me).unwrap();
        Ok((
            Listener::start(ListenerConfig::new(name, sddl), handler)?,
            rx,
        ))
    }

    /// Without anything to send, the link sends a heartbeat every 5 s.
    #[test]
    fn os_a_silent_link_sends_heartbeats() {
        let name = perfy_ipc::name::test_name();
        let (_server, rx) = fake(&name);
        let target = Target::Console(name);
        let mut link = connect(&target, &check_for(&target)).unwrap();
        let stop = Arc::new(Stop::new().unwrap());
        let stopper = {
            let stop = Arc::clone(&stop);
            std::thread::spawn(move || {
                let first = rx.recv_timeout(Duration::from_secs(7)).unwrap();
                stop.request();
                first
            })
        };
        // The heartbeat is due 5 s after the last message sent, the Hello: a time taken after it would be later
        // (item 255: the session now wakes at that deadline, not at the next 100 ms read).
        let hello_sent = link.last_sent;
        let log = crate::logging::logger(None);
        assert_eq!(
            session(
                &mut link,
                &stop,
                &mut [],
                1,
                &log,
                Some(&WakeEvent::new().unwrap())
            ),
            Ok(Ending::Stopped)
        );
        assert_eq!(stopper.join().unwrap(), AgentMessage::Heartbeat);
        assert!(hello_sent.elapsed() >= Duration::from_secs(HEARTBEAT_INTERVAL_S));
    }

    /// The production check refuses a pipe that the current user owns (a squatter's), before any byte.
    #[test]
    fn os_the_service_check_refuses_a_squatted_agent_pipe() {
        let name = perfy_ipc::name::test_name();
        let (_server, rx) = fake(&name);
        let e = connect(&Target::Console(name), &ServerCheck::collector_service())
            .err()
            .unwrap();
        assert!(
            matches!(e, ConnectError::Retry(ref w) if w.contains("not authentic")),
            "{e:?}"
        );
        assert!(
            rx.recv_timeout(Duration::from_millis(300)).is_err(),
            "nothing sent"
        );
    }

    /// A source that sends one heartbeat right after each connection (so a test sees the connection at once).
    struct Announce(bool);

    impl Source for Announce {
        fn poll(&mut self, _now: Instant, out: &mut Vec<AgentMessage>) {
            if !self.0 {
                self.0 = true;
                out.push(AgentMessage::Heartbeat);
            }
        }
        fn connected(&mut self) {
            self.0 = false;
        }
    }

    /// The spec of a source built by `make`.
    fn spec(name: &'static str, make: fn() -> Box<dyn Source>) -> Spec {
        Spec {
            name,
            make: Box::new(move || Ok(make())),
            status: None,
        }
    }

    /// The runner of a source built by `make`, raising `wake` after it hands over messages.
    fn runner(
        name: &'static str,
        make: fn() -> Box<dyn Source>,
        wake: &Arc<WakeEvent>,
    ) -> Vec<Runner> {
        start_sources(
            vec![spec(name, make)],
            &crate::logging::logger(None),
            Some(wake),
        )
    }

    /// A source whose `poll()` says it has started, then does not return until `release` is set (a vendor call that
    /// hangs).
    struct Stuck {
        entered: Arc<AtomicBool>,
        release: Arc<AtomicBool>,
    }

    impl Source for Stuck {
        fn poll(&mut self, _now: Instant, _out: &mut Vec<AgentMessage>) {
            self.entered.store(true, Ordering::Release);
            while !self.release.load(Ordering::Acquire) {
                std::thread::sleep(Duration::from_millis(5));
            }
        }
    }

    /// Item 549 (BC-2680): between two connections the agent looks at its sources for a hung call, so a call that
    /// hangs while the agent is not connected is found during the wait (logged, and told to the next connection at
    /// its first look) instead of being counted as one step at the reconnection. Here with a 200 ms limit and a look
    /// every 50 ms during a 600 ms wait. Before, the wait was a plain sleep and nothing was found.
    #[test]
    fn os_a_call_that_hangs_between_two_connections_is_found_during_the_wait() {
        let entered = Arc::new(AtomicBool::new(false));
        let release = Arc::new(AtomicBool::new(false));
        let (e, r) = (Arc::clone(&entered), Arc::clone(&release));
        let log = crate::logging::logger(None);
        let memory = perfy_model::log::Memory::default();
        log.add_target(
            Box::new(memory.clone()),
            perfy_model::log::Level::Info,
            false,
        );
        let mut sources = start_sources(
            vec![Spec {
                name: "stuck",
                make: Box::new(move || {
                    Ok(Box::new(Stuck {
                        entered: Arc::clone(&e),
                        release: Arc::clone(&r),
                    }) as Box<dyn Source>)
                }),
                status: None,
            }],
            &log,
            None,
        );
        // The connection that ends while the source is in its call.
        sources[0].connected(1);
        let end = Instant::now() + Duration::from_secs(10);
        while !entered.load(Ordering::Acquire) {
            assert!(Instant::now() < end, "the source never entered poll()");
            std::thread::sleep(Duration::from_millis(5));
        }
        sources[0].disconnected();
        let stop = Stop::new().unwrap();
        let stopped = wait_looking(
            &stop,
            Duration::from_millis(600),
            Duration::from_millis(50),
            Duration::from_millis(200),
            Some(&mut sources),
            &log,
        );
        let found = memory
            .lines()
            .iter()
            .any(|l| l.contains("source stuck: poll() did not return within 200 ms"));
        release.store(true, Ordering::Release);
        assert_eq!((stopped, found), (false, true), "{:?}", memory.lines());
    }

    /// Sends a message that cannot be encoded (volumes out of drive-letter order), then an input idle time,
    /// once per connection.
    struct Invalid(bool);

    impl Source for Invalid {
        fn poll(&mut self, _now: Instant, out: &mut Vec<AgentMessage>) {
            if !self.0 {
                self.0 = true;
                let volume = |letter| perfy_wire::agent::Volume {
                    letter,
                    protection: 1,
                };
                out.push(AgentMessage::BitLocker(vec![volume(b'D'), volume(b'C')]));
                out.push(AgentMessage::InputIdle { idle_ms: 7 });
            }
        }
        fn connected(&mut self) {
            self.0 = false;
        }
    }

    /// AGENTS.md §15: a message a source cannot encode is dropped, and the connection (every other source's
    /// messages) goes on.
    #[test]
    fn os_a_message_that_cannot_be_encoded_is_dropped_and_the_connection_stays() {
        let name = perfy_ipc::name::test_name();
        let (_server, rx) = fake(&name);
        let target = Target::Console(name);
        let mut link = connect(&target, &check_for(&target)).unwrap();
        let stop = Arc::new(Stop::new().unwrap());
        let wake = Arc::new(WakeEvent::new().unwrap());
        let mut sources = runner("invalid", || Box::new(Invalid(false)), &wake);
        let stopper = {
            let stop = Arc::clone(&stop);
            std::thread::spawn(move || {
                let first = rx.recv_timeout(Duration::from_secs(10)).unwrap();
                stop.request();
                first
            })
        };
        let log = crate::logging::logger(None);
        assert_eq!(
            session(&mut link, &stop, &mut sources, 1, &log, Some(&wake)),
            Ok(Ending::Stopped)
        );
        assert_eq!(
            stopper.join().unwrap(),
            AgentMessage::InputIdle { idle_ms: 7 }
        );
    }

    /// Sends an input idle time 300 ms and 600 ms after each connection (1, then 2), then nothing.
    struct Later {
        since: Option<Instant>,
        sent: u32,
    }

    impl Later {
        fn due(&self) -> Option<Instant> {
            let since = self.since?;
            (self.sent < 2).then(|| since + Duration::from_millis(300 * u64::from(self.sent + 1)))
        }
    }

    impl Source for Later {
        fn poll(&mut self, now: Instant, out: &mut Vec<AgentMessage>) {
            if self.due().is_some_and(|at| now >= at) {
                self.sent += 1;
                out.push(AgentMessage::InputIdle { idle_ms: self.sent });
            }
        }
        fn connected(&mut self) {
            self.since = Some(Instant::now());
            self.sent = 0;
        }
        fn next_due(&self, _now: Instant) -> Option<Instant> {
            self.due()
        }
    }

    /// Item 255 (BC-2975): a connected session waits for a collector message, a source's messages (the runner wakes
    /// it) or the stop. The messages a source hands over reach the collector in order; afterwards the session makes
    /// no turn over 1.5 s but its heartbeat's (before: a read with a 100 ms deadline, about 15 turns), and the stop
    /// ends it at once (its wait has no other deadline than the heartbeat).
    #[test]
    fn os_a_connected_session_wakes_for_a_source_message_and_not_on_a_timer() {
        let name = perfy_ipc::name::test_name();
        let (_server, rx) = fake(&name);
        let target = Target::Console(name);
        let link = connect(&target, &check_for(&target)).unwrap();
        let turns = Arc::clone(&link.turns);
        let stop = Arc::new(Stop::new().unwrap());
        let wake = Arc::new(WakeEvent::new().unwrap());
        let session_thread = {
            let (stop, wake) = (Arc::clone(&stop), Arc::clone(&wake));
            std::thread::spawn(move || {
                let mut link = link;
                let make = || -> Box<dyn Source> {
                    Box::new(Later {
                        since: None,
                        sent: 0,
                    })
                };
                let mut sources = runner("later", make, &wake);
                let log = crate::logging::logger(None);
                session(&mut link, &stop, &mut sources, 1, &log, Some(&wake))
            })
        };
        for idle_ms in 1..=2 {
            assert_eq!(
                rx.recv_timeout(Duration::from_secs(20)).unwrap(),
                AgentMessage::InputIdle { idle_ms }
            );
        }
        let start = Instant::now();
        let mut settled = turns.load(Ordering::SeqCst);
        loop {
            std::thread::sleep(Duration::from_millis(300));
            let now = turns.load(Ordering::SeqCst);
            if now == settled {
                break;
            }
            assert!(start.elapsed() < Duration::from_secs(20), "never settles");
            settled = now;
        }
        assert!(settled <= 8, "{settled} turns for two messages");
        std::thread::sleep(Duration::from_millis(1500));
        let idle = turns.load(Ordering::SeqCst) - settled;
        assert!(idle <= 1, "{idle} turns while idle");
        stop.request();
        let (done_tx, done) = mpsc::channel();
        std::thread::spawn(move || {
            let _ = done_tx.send(session_thread.join().unwrap());
        });
        assert_eq!(
            done.recv_timeout(Duration::from_secs(20)).unwrap(),
            Ok(Ending::Stopped)
        );
    }

    /// A pipe of the current user whose DACL leaves the user out: opening it is denied (a squatter's pipe).
    fn denying(name: &str) -> Listener {
        let me = perfy_win::token::process_user_sid().unwrap();
        let handler: Handler = Arc::new(|_c: Connection| {});
        Listener::start(
            ListenerConfig::new(name, format!("O:{me}D:P(A;;FA;;;S-1-5-18)")),
            handler,
        )
        .unwrap()
    }

    const SHORT: Backoff = Backoff {
        first: Duration::from_millis(100),
        max: Duration::from_millis(200),
    };

    /// SG3A-F01: a denied open by an account that still passes the start check is retried, and the agent
    /// connects once the name is served by the collector again.
    #[test]
    fn os_a_denied_open_by_a_reader_is_retried_until_the_pipe_is_served() {
        let name = perfy_ipc::name::test_name();
        let squatter = denying(&name);
        let stop = Arc::new(Stop::new().unwrap());
        let rechecks = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let agent = {
            let (target, stop, rechecks) = (
                Target::Console(name.clone()),
                Arc::clone(&stop),
                Arc::clone(&rechecks),
            );
            std::thread::spawn(move || {
                let recheck = move || {
                    rechecks.fetch_add(1, Ordering::SeqCst);
                    Ok(())
                };
                run(
                    &target,
                    &check_for(&target),
                    &stop,
                    vec![spec("announce", || Box::new(Announce(false)))],
                    &crate::logging::logger(None),
                    &recheck,
                    SHORT,
                )
            })
        };
        let end = Instant::now() + Duration::from_secs(20);
        while rechecks.load(Ordering::SeqCst) < 2 {
            assert!(!agent.is_finished(), "the agent ended on a denied open");
            assert!(Instant::now() < end, "no second denied open");
            std::thread::sleep(Duration::from_millis(20));
        }
        drop(squatter);
        let (_server, rx) = loop {
            // The name is free once the squatter's last handle is closed.
            match try_fake(&name) {
                Ok(f) => break f,
                Err(e) => {
                    assert!(Instant::now() < end, "the name stays taken: {e}");
                    std::thread::sleep(Duration::from_millis(50));
                }
            }
        };
        assert_eq!(
            rx.recv_timeout(Duration::from_secs(20)).unwrap(),
            AgentMessage::Heartbeat
        );
        stop.request();
        assert_eq!(agent.join().unwrap(), Ending::Stopped);
    }

    /// Item 255: a stop ends the wait between two connection attempts at once (here a wait of an hour after a denied
    /// open), not at its end.
    #[test]
    fn os_a_stop_ends_the_wait_between_connection_attempts() {
        let name = perfy_ipc::name::test_name();
        let _squatter = denying(&name);
        let stop = Arc::new(Stop::new().unwrap());
        let rechecks = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let (tx, rx) = mpsc::channel();
        {
            let (target, stop, rechecks) = (
                Target::Console(name),
                Arc::clone(&stop),
                Arc::clone(&rechecks),
            );
            std::thread::spawn(move || {
                let recheck = move || {
                    rechecks.fetch_add(1, Ordering::SeqCst);
                    Ok(())
                };
                let hour = Duration::from_secs(3600);
                let _ = tx.send(run(
                    &target,
                    &check_for(&target),
                    &stop,
                    Vec::new(),
                    &crate::logging::logger(None),
                    &recheck,
                    Backoff {
                        first: hour,
                        max: hour,
                    },
                ));
            });
        }
        let end = Instant::now() + Duration::from_secs(20);
        while rechecks.load(Ordering::SeqCst) < 1 {
            assert!(Instant::now() < end, "no denied open");
            std::thread::sleep(Duration::from_millis(20));
        }
        stop.request();
        assert_eq!(
            rx.recv_timeout(Duration::from_secs(20)),
            Ok(Ending::Stopped)
        );
    }

    /// A denied open after which the start check fails ends the agent (`exit::REFUSED`, never restarted).
    #[test]
    fn os_a_denied_open_ends_the_agent_when_the_start_check_fails_again() {
        let name = perfy_ipc::name::test_name();
        let _squatter = denying(&name);
        let target = Target::Console(name);
        let stop = Stop::new().unwrap();
        let ending = run(
            &target,
            &check_for(&target),
            &stop,
            Vec::new(),
            &crate::logging::logger(None),
            &|| Err("not a reader".to_owned()),
            SHORT,
        );
        assert_eq!(ending, Ending::Denied);
        assert_eq!(crate::worker::code(ending), crate::exit::REFUSED);
    }

    /// A fake collector that answers the n-th `Hello` with `answers[n]` (a `HelloAck` once they run out) after
    /// 300 ms, then forwards every later message; returns the number of `Hello`s seen.
    fn answering(
        name: &str,
        answers: Vec<CollectorMessage>,
    ) -> (
        Listener,
        mpsc::Receiver<AgentMessage>,
        Arc<std::sync::atomic::AtomicUsize>,
    ) {
        let (tx, rx) = mpsc::channel();
        let tx = std::sync::Mutex::new(tx);
        let hellos = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let seen = Arc::clone(&hellos);
        let handler: Handler = Arc::new(move |mut c: Connection| {
            let tx = tx.lock().unwrap().clone();
            let Ok(Incoming::Frame(first)) =
                c.conn.read_frame(Instant::now() + Duration::from_secs(5))
            else {
                return;
            };
            let Ok(AgentMessage::Hello { req_id, .. }) = AgentMessage::from_payload(&first) else {
                return;
            };
            let n = seen.fetch_add(1, Ordering::SeqCst);
            // Longer than a runner's first wait before it builds its source (`contain::POLL`), so that a source
            // started before the answer would be built by then.
            std::thread::sleep(Duration::from_millis(300));
            let answer = answers
                .get(n)
                .cloned()
                .unwrap_or(CollectorMessage::HelloAck {
                    req_id,
                    ack: HelloAck {
                        proto_version: PROTO_VERSION,
                        build_id: perfy_ipc::client::build_id(),
                    },
                });
            let _ = c.conn.write_payload(
                &answer.to_payload().unwrap(),
                MAX_COLLECTOR_PAYLOAD,
                Duration::from_secs(2),
            );
            while let Ok(Incoming::Frame(p)) =
                c.conn.read_frame(Instant::now() + Duration::from_secs(10))
            {
                let _ = tx.send(AgentMessage::from_payload(&p).unwrap());
            }
        });
        let me = perfy_win::token::process_user_sid().unwrap();
        let sddl = perfy_ipc::sddl::console_host(&me).unwrap();
        let listener = Listener::start(ListenerConfig::new(name, sddl), handler).unwrap();
        (listener, rx, hellos)
    }

    /// A source spec that counts its builds (a vendor source loads its library when it is built).
    fn counted(builds: &Arc<std::sync::atomic::AtomicUsize>) -> Spec {
        let builds = Arc::clone(builds);
        Spec {
            name: "counted",
            make: Box::new(move || {
                builds.fetch_add(1, Ordering::SeqCst);
                Ok(Box::new(Announce(false)) as Box<dyn Source>)
            }),
            status: None,
        }
    }

    /// #88 (DEC-184): a collector that answers the `Hello` with a `Shutdown` that ends the agent (recording
    /// stopped, maintenance, a duplicate) gets an agent that ends without building any source.
    #[test]
    fn os_a_shutdown_in_place_of_the_hello_ack_ends_the_agent_without_starting_a_source() {
        for reason in [
            ShutdownReason::RecordingStopped,
            ShutdownReason::Maintenance,
            ShutdownReason::Duplicate,
        ] {
            let name = perfy_ipc::name::test_name();
            let (_server, _rx, _) = answering(&name, vec![CollectorMessage::Shutdown(reason)]);
            let builds = Arc::new(std::sync::atomic::AtomicUsize::new(0));
            let target = Target::Console(name);
            let ending = run(
                &target,
                &check_for(&target),
                &Stop::new().unwrap(),
                vec![counted(&builds)],
                &crate::logging::logger(None),
                &|| Ok(()),
                SHORT,
            );
            assert_eq!(ending, Ending::Told(reason));
            // A source thread started by mistake would build its source within this wait.
            std::thread::sleep(Duration::from_millis(300));
            assert_eq!(builds.load(Ordering::SeqCst), 0, "{reason:?}");
        }
    }

    /// A `Shutdown{Stop}` in place of the `HelloAck` is retried, and the sources start once a later `Hello` is
    /// accepted (the normal path).
    #[test]
    fn os_a_stop_in_place_of_the_hello_ack_is_retried_and_the_sources_start_once_accepted() {
        let name = perfy_ipc::name::test_name();
        let (_server, rx, hellos) = answering(
            &name,
            vec![CollectorMessage::Shutdown(ShutdownReason::Stop)],
        );
        let builds = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let stop = Arc::new(Stop::new().unwrap());
        let agent = {
            let (target, stop, spec) = (Target::Console(name), Arc::clone(&stop), counted(&builds));
            std::thread::spawn(move || {
                run(
                    &target,
                    &check_for(&target),
                    &stop,
                    vec![spec],
                    &crate::logging::logger(None),
                    &|| Ok(()),
                    SHORT,
                )
            })
        };
        assert_eq!(
            rx.recv_timeout(Duration::from_secs(20)).unwrap(),
            AgentMessage::Heartbeat
        );
        stop.request();
        assert_eq!(agent.join().unwrap(), Ending::Stopped);
        assert_eq!(
            (hellos.load(Ordering::SeqCst), builds.load(Ordering::SeqCst)),
            (2, 1)
        );
    }

    /// Item 406 (ipc.md §2.3, agent protocol 6): a collector of an earlier protocol refuses this agent at the `Hello`
    /// with `ProtocolMismatch` (the case between an upgrade of the files and the service's restart). The agent builds
    /// no source while refused, keeps running and asks again, and its sources start once a collector of its protocol
    /// accepts it.
    #[test]
    fn os_a_refusal_by_an_earlier_protocol_collector_is_retried_without_starting_a_source() {
        let name = perfy_ipc::name::test_name();
        let refusal = CollectorMessage::Error(perfy_wire::ui::ErrorReply {
            req_id: Some(1),
            code: perfy_wire::ui::ErrorCode::ProtocolMismatch,
            detail: format!(
                "agent protocol {PROTO_VERSION} (build 0.1.0) refused: this collector speaks agent protocol {}, \
                 build 0.1.0",
                PROTO_VERSION - 1
            ),
        });
        let (_server, rx, hellos) = answering(&name, vec![refusal.clone(), refusal]);
        let builds = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let stop = Arc::new(Stop::new().unwrap());
        let agent = {
            let (target, stop, spec) = (Target::Console(name), Arc::clone(&stop), counted(&builds));
            std::thread::spawn(move || {
                run(
                    &target,
                    &check_for(&target),
                    &stop,
                    vec![spec],
                    &crate::logging::logger(None),
                    &|| Ok(()),
                    SHORT,
                )
            })
        };
        let end = Instant::now() + Duration::from_secs(20);
        while hellos.load(Ordering::SeqCst) < 2 {
            assert!(Instant::now() < end, "the refused agent did not ask again");
            std::thread::sleep(Duration::from_millis(20));
        }
        assert_eq!(builds.load(Ordering::SeqCst), 0, "no source while refused");
        assert_eq!(
            rx.recv_timeout(Duration::from_secs(20)).unwrap(),
            AgentMessage::Heartbeat
        );
        stop.request();
        assert_eq!(agent.join().unwrap(), Ending::Stopped);
        assert_eq!(
            (hellos.load(Ordering::SeqCst), builds.load(Ordering::SeqCst)),
            (3, 1)
        );
    }

    #[test]
    fn the_denied_wait_starts_at_a_minute_and_doubles_to_ten() {
        let s = Duration::from_secs;
        assert_eq!(DENIED.next(None), s(60));
        assert_eq!(DENIED.next(Some(s(60))), s(120));
        assert_eq!(DENIED.next(Some(s(480))), s(600));
        assert_eq!(DENIED.next(Some(s(600))), s(600));
        assert_eq!(denied_backoff(&Target::Service), DENIED);
        assert_eq!(RETRY.next(None), s(1));
        assert_eq!(RETRY.next(Some(s(16))), s(30));
    }
}
