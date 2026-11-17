//! A pipe server (ipc.md §3): one accept thread and one thread per connection, with the listening-instance
//! rule and the squatter exit.
//!
//! - The first instance is created with `FILE_FLAG_FIRST_PIPE_INSTANCE` in [`Listener::start`]; if the name
//!   is taken, start fails with [`StartError::InUse`] naming the holder's PID and owner when they can be read.
//! - Listening-instance rule: when an instance connects, the next instance is created before the connected
//!   one is handed to its thread, so the name never lacks an instance of ours. If that creation fails, a
//!   squatter holds the name or its instances: the server records the holder's PID and owner, stops
//!   accepting, and [`Listener::fatal`] returns the message (the host exits; the SCM restarts a service).
//! - Bounded connection count: a connection above `max_connections` is closed at once.
//! - The accept thread waits for a client or the stop request ([`perfy_win::pipe::Pipe::connect_until`], item
//!   255) and wakes up for nothing else.
//! - Bounded stop: [`Listener::stop_within`] waits at most a given time for the connection threads; a thread
//!   still writing to a peer that reads slowly is left to end on its own (BC-67), so a client cannot hold the
//!   caller's stop path. Dropping a listener waits at most [`DROP_WAIT`].
//! - Priority: the accept and connection threads run above normal priority (`raise`), so that under a
//!   stress test that keeps every logical CPU busy at normal priority the pipe still accepts, reads `Hello` and
//!   answers (STRESS-Q and LOAD-TIMEOUT, BC-641). They wait on I/O most of the time.

use crate::conn::FrameConn;
use perfy_win::pipe::{Pipe, ServerOptions, StopEvent};
use perfy_win::sddl::SecurityDescriptor;
use perfy_wire::frame::MAX_REQUEST_PAYLOAD;
use std::fmt;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

/// Connections a console host or service pipe accepts at once (all callers together).
pub const DEFAULT_MAX_CONNECTIONS: usize = 16;
/// Pipe buffer sizes in bytes (advisory to the OS).
pub const BUFFER_BYTES: u32 = 64 * 1024;
/// How long dropping a listener that was not stopped waits for its connection threads.
pub const DROP_WAIT: Duration = Duration::from_secs(2);

/// `nMaxInstances` for a connection limit: the connections, the listening instance and one spare.
pub fn max_instances(max_connections: usize) -> u32 {
    u32::try_from(max_connections.saturating_add(2))
        .unwrap_or(254)
        .min(254)
}

/// Settings of a listener.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ListenerConfig {
    /// Pipe name without `\\.\pipe\`.
    pub name: String,
    /// Security descriptor ([`crate::sddl`]).
    pub sddl: String,
    pub max_connections: usize,
    pub out_buffer: u32,
    pub in_buffer: u32,
}

impl ListenerConfig {
    pub fn new(name: &str, sddl: String) -> ListenerConfig {
        ListenerConfig {
            name: name.to_owned(),
            sddl,
            max_connections: DEFAULT_MAX_CONNECTIONS,
            out_buffer: BUFFER_BYTES,
            in_buffer: BUFFER_BYTES,
        }
    }

    fn options(&self, first_instance: bool) -> ServerOptions {
        ServerOptions {
            first_instance,
            max_instances: max_instances(self.max_connections),
            out_buffer: self.out_buffer,
            in_buffer: self.in_buffer,
        }
    }
}

/// The process that holds a pipe name, as far as a client open can tell.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Holder {
    pub pid: Option<u32>,
    pub owner: Option<String>,
}

impl fmt::Display for Holder {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.pid {
            Some(pid) => write!(f, "PID {pid}")?,
            None => f.write_str("PID unknown")?,
        }
        match &self.owner {
            Some(owner) => write!(f, ", owner {owner}"),
            None => f.write_str(", owner unknown"),
        }
    }
}

/// Opens the name as a client (identification-level SQOS, nothing written) to learn the PID and owner of
/// the pipe. Both belong to the pipe, not to the instance that answers: Windows reports the PID of the
/// process that created the name and the descriptor it set, even for an instance another process added
/// (measured: M3a.6). So a holder that only added instances to this server's own name shows this process's
/// PID, which is reported as unknown. Every instance may be busy, so both may stay unknown.
pub fn probe_holder(name: &str) -> Holder {
    match Pipe::open_client(name, Duration::from_millis(500)) {
        Ok(p) => Holder {
            pid: p
                .server_process_id()
                .ok()
                .filter(|&pid| pid != std::process::id()),
            owner: p.owner_sid().ok(),
        },
        Err(_) => Holder::default(),
    }
}

/// Why a listener did not start.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StartError {
    /// The name exists: another process created it first.
    InUse { name: String, holder: Holder },
    /// The descriptor or the first instance could not be created.
    Os(perfy_win::Error),
}

impl fmt::Display for StartError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            StartError::InUse { name, holder } => write!(
                f,
                "pipe in use: \\\\.\\pipe\\{name} already exists ({holder}); is another collector running?"
            ),
            StartError::Os(e) => write!(f, "cannot create the pipe: {e}"),
        }
    }
}

impl std::error::Error for StartError {}

/// A connected client, handed to the connection handler on its own thread.
pub struct Connection {
    pub conn: FrameConn,
    stop: Arc<AtomicBool>,
    stop_event: Arc<StopEvent>,
}

impl Connection {
    /// True once the listener is stopping; handlers look at it before every wait and return.
    pub fn stopping(&self) -> bool {
        self.stop.load(Ordering::Relaxed)
    }

    /// The listener's stop event, raised after the flag of [`Connection::stopping`] is set: a handler that waits for
    /// a frame waits for it as well ([`FrameConn::read_frame_or_wake`], item 255), so the stop ends the wait at once.
    /// A shared handle, so that the handler can wait on it while it reads through `conn`.
    pub fn stop_event(&self) -> Arc<StopEvent> {
        Arc::clone(&self.stop_event)
    }
}

/// Handles one connection until it ends; the pipe is closed when it returns.
pub type Handler = Arc<dyn Fn(Connection) + Send + Sync>;

/// A running pipe server.
pub struct Listener {
    stop: Arc<AtomicBool>,
    /// Raised with `stop`: the accept thread waits on it beside the next client (item 255), where it looked at
    /// `stop` every 50 ms.
    stop_event: Arc<StopEvent>,
    accept: Option<JoinHandle<()>>,
    workers: Arc<Mutex<Vec<JoinHandle<()>>>>,
    active: Arc<AtomicUsize>,
    fatal: Arc<Mutex<Option<String>>>,
}

/// Raises the calling pipe thread above normal priority. A failure leaves it at normal priority, where it
/// still works, only later under full load; the server has no log of its own, so it is not reported.
fn raise() {
    let _ = perfy_win::sched::above_normal_priority();
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Decrements the active count when a connection thread ends, whatever the way.
struct ActiveGuard(Arc<AtomicUsize>);

impl Drop for ActiveGuard {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

impl Listener {
    /// Creates the first instance (failing if the name is taken) and starts the accept thread.
    pub fn start(config: ListenerConfig, handler: Handler) -> Result<Listener, StartError> {
        let mut sd = SecurityDescriptor::from_sddl(&config.sddl).map_err(StartError::Os)?;
        let first = match Pipe::create_server(&config.name, Some(&mut sd), &config.options(true)) {
            Ok(p) => p,
            Err(e) if e.is_access_denied() => {
                return Err(StartError::InUse {
                    holder: probe_holder(&config.name),
                    name: config.name,
                });
            }
            Err(e) => return Err(StartError::Os(e)),
        };
        let stop = Arc::new(AtomicBool::new(false));
        let stop_event = Arc::new(StopEvent::new().map_err(StartError::Os)?);
        let workers = Arc::new(Mutex::new(Vec::new()));
        let active = Arc::new(AtomicUsize::new(0));
        let fatal = Arc::new(Mutex::new(None));
        let accept = {
            let (stop, workers, active) =
                (Arc::clone(&stop), Arc::clone(&workers), Arc::clone(&active));
            let stop_event = Arc::clone(&stop_event);
            let name = config.name.clone();
            spawn_accept(&name, Arc::clone(&fatal), move || {
                accept_loop(
                    &config,
                    sd,
                    first,
                    &handler,
                    &stop,
                    &stop_event,
                    &workers,
                    &active,
                )
            })
            .map_err(|e| {
                StartError::Os(perfy_win::Error::win32(
                    "CreateThread",
                    e.raw_os_error()
                        .and_then(|c| u32::try_from(c).ok())
                        .unwrap_or(0),
                ))
            })?
        };
        Ok(Listener {
            stop,
            stop_event,
            accept: Some(accept),
            workers,
            active,
            fatal,
        })
    }

    /// Set when the server stopped accepting on its own (a squatter, or an accept failure).
    pub fn fatal(&self) -> Option<String> {
        lock(&self.fatal).clone()
    }

    /// Connections being handled.
    pub fn active(&self) -> usize {
        self.active.load(Ordering::SeqCst)
    }

    /// Stops accepting, asks the connection threads to end, and waits for all of them.
    pub fn stop(mut self) {
        self.shutdown(None);
    }

    /// Asks the accept and connection threads to end, without waiting: handlers see
    /// [`Connection::stopping`] from now on.
    pub fn request_stop(&self) {
        self.raise_stop();
    }

    /// Sets the stop flag and raises the stop event; whether the event was raised (besides a client, it is the
    /// only thing that wakes the accept thread).
    fn raise_stop(&self) -> bool {
        self.stop.store(true, Ordering::SeqCst);
        self.stop_event.set().is_ok()
    }

    /// Stops accepting, asks the connection threads to end, and waits at most `wait` for them. Returns the
    /// connections still running when the wait ended; their threads end on their own (a write in progress
    /// ends at its timeout) and are not joined.
    pub fn stop_within(mut self, wait: Duration) -> usize {
        self.shutdown(Instant::now().checked_add(wait))
    }

    fn shutdown(&mut self, deadline: Option<Instant>) -> usize {
        let raised = self.raise_stop();
        if let Some(accept) = self.accept.take() {
            // The accept thread waits on the stop event, so this join is short. An event that could not be
            // raised (its handle is owned and live, so this is not expected) would leave the thread in its wait
            // for a client: it is then not waited for, holds the listening instance only, and ends with the
            // process.
            if raised || accept.is_finished() {
                let _ = accept.join();
            }
        }
        let workers = std::mem::take(&mut *lock(&self.workers));
        if let Some(deadline) = deadline {
            while workers.iter().any(|w| !w.is_finished()) && Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(10));
            }
        }
        let mut left = 0;
        for w in workers {
            if deadline.is_none() || w.is_finished() {
                let _ = w.join();
            } else {
                left += 1;
            }
        }
        left
    }
}

impl Drop for Listener {
    fn drop(&mut self) {
        self.shutdown(Instant::now().checked_add(DROP_WAIT));
    }
}

/// Runs the accept loop `body` on its own thread. Any end other than a requested stop is recorded in `fatal`,
/// which the host reads to exit (and the service manager restarts it): an error, and also a panic (C7, BC-524),
/// which before ended the thread with `fatal` unset, so that the pipe stopped accepting without anyone noticing.
fn spawn_accept(
    name: &str,
    fatal: Arc<Mutex<Option<String>>>,
    body: impl FnOnce() -> Result<(), String> + Send + 'static,
) -> std::io::Result<JoinHandle<()>> {
    let name = name.to_owned();
    std::thread::Builder::new()
        .name("perfy-pipe-accept".to_owned())
        .spawn(move || {
            raise();
            // The loop's state (the listening instance, the handler) is dropped with the unwind and never used
            // again; the worker list's lock recovers from poisoning.
            let outcome = match std::panic::catch_unwind(std::panic::AssertUnwindSafe(body)) {
                Ok(outcome) => outcome,
                Err(payload) => Err(format!(
                    "pipe {name}: the accept thread panicked ({}); stopping",
                    panic_text(payload.as_ref())
                )),
            };
            if let Err(message) = outcome {
                *lock(&fatal) = Some(message);
            }
        })
}

/// The text of a panic payload (`panic!` with a literal or a formatted message), or a placeholder.
fn panic_text(payload: &(dyn std::any::Any + Send)) -> &str {
    payload
        .downcast_ref::<&str>()
        .copied()
        .or_else(|| payload.downcast_ref::<String>().map(String::as_str))
        .unwrap_or("no message")
}

#[allow(clippy::too_many_arguments)]
fn accept_loop(
    config: &ListenerConfig,
    mut sd: SecurityDescriptor,
    first: Pipe,
    handler: &Handler,
    stop: &Arc<AtomicBool>,
    stop_event: &Arc<StopEvent>,
    workers: &Mutex<Vec<JoinHandle<()>>>,
    active: &Arc<AtomicUsize>,
) -> Result<(), String> {
    let mut listening = first;
    loop {
        // Waits for a client or the stop request, and wakes up for nothing else (item 255).
        match listening.connect_until(stop_event) {
            // A client that connected while the stop was raised is not handed to a handler.
            Ok(true) if stop.load(Ordering::SeqCst) => return Ok(()),
            Ok(true) => {}
            Ok(false) => return Ok(()),
            Err(e) if perfy_win::pipe::is_disconnect(&e) => {
                // A client connected and left before the connect completed: reuse the instance.
                let _ = listening.disconnect();
                continue;
            }
            Err(e) => return Err(format!("pipe {}: accept failed: {e}", config.name)),
        }
        // The listening-instance rule: the next instance exists before the connected one is handed off.
        let next = match Pipe::create_server(&config.name, Some(&mut sd), &config.options(false)) {
            Ok(p) => p,
            Err(e) => {
                let holder = probe_holder(&config.name);
                return Err(format!(
                    "pipe {}: cannot create a new instance ({e}); another process holds the name or its \
                     instances ({holder}); stopping",
                    config.name
                ));
            }
        };
        let connected = std::mem::replace(&mut listening, next);
        let mut list = lock(workers);
        list.retain(|w| !w.is_finished());
        if active.load(Ordering::SeqCst) >= config.max_connections {
            drop(connected);
            continue;
        }
        active.fetch_add(1, Ordering::SeqCst);
        let guard = ActiveGuard(Arc::clone(active));
        let connection = Connection {
            conn: FrameConn::new(connected, MAX_REQUEST_PAYLOAD),
            stop: Arc::clone(stop),
            stop_event: Arc::clone(stop_event),
        };
        let handler = Arc::clone(handler);
        let spawned = std::thread::Builder::new()
            .name("perfy-pipe-conn".to_owned())
            .spawn(move || {
                let _guard = guard;
                raise();
                handler(connection);
            });
        if let Ok(handle) = spawned {
            list.push(handle);
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use crate::name::test_name;
    use crate::sddl::console_host;
    use perfy_win::pipe::ReadOutcome;
    use perfy_win::token::process_user_sid;

    fn config(name: &str) -> ListenerConfig {
        ListenerConfig::new(name, console_host(&process_user_sid().unwrap()).unwrap())
    }

    /// A handler that echoes one byte and returns.
    fn echo() -> Handler {
        Arc::new(|mut c: Connection| {
            let deadline = std::time::Instant::now() + Duration::from_secs(5);
            if let Ok(crate::conn::Incoming::Frame(p)) = c.conn.read_frame(deadline) {
                let _ = c
                    .conn
                    .write_payload(&p, MAX_REQUEST_PAYLOAD, Duration::from_secs(5));
            }
        })
    }

    fn round_trip(name: &str) {
        let pipe = Pipe::open_client(name, Duration::from_secs(5)).unwrap();
        let mut c = FrameConn::new(pipe, MAX_REQUEST_PAYLOAD);
        c.write_payload(b"ping", MAX_REQUEST_PAYLOAD, Duration::from_secs(5))
            .unwrap();
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        assert_eq!(
            c.read_frame(deadline).unwrap(),
            crate::conn::Incoming::Frame(b"ping".to_vec())
        );
    }

    /// Item 255 (BC-2975): the accept thread waits for a client or the stop request and wakes up for nothing else,
    /// where it looked at the stop flag every 50 ms. A stop ends it while no client ever connects, also when the
    /// stop is requested before the thread reaches its wait, and a listener that served a client stops as well.
    /// A lost stop would leave `stop` waiting for the accept thread for ever: each stop runs on a thread of its
    /// own and must end within 20 s.
    #[test]
    fn os_a_stop_ends_an_accept_thread_that_waits_for_a_client() {
        let stops_within = |listener: Listener, settle: Duration| {
            std::thread::sleep(settle);
            let (done, ended) = std::sync::mpsc::channel();
            std::thread::spawn(move || {
                listener.stop();
                let _ = done.send(());
            });
            ended.recv_timeout(Duration::from_secs(20)).is_ok()
        };
        let waiting = Listener::start(config(&test_name()), echo()).unwrap();
        let at_once = Listener::start(config(&test_name()), echo()).unwrap();
        at_once.request_stop();
        let name = test_name();
        let served = Listener::start(config(&name), echo()).unwrap();
        round_trip(&name);
        assert_eq!(
            (
                stops_within(waiting, Duration::from_millis(200)),
                stops_within(at_once, Duration::ZERO),
                stops_within(served, Duration::from_millis(200)),
            ),
            (true, true, true)
        );
    }

    /// Item 255: a connection thread that waits for a frame or a wake-up, without a deadline, ends at once when the
    /// listener stops (its stop event); a wake-up raised meanwhile ends the wait as well.
    #[test]
    fn os_a_stop_ends_a_connection_that_waits_for_a_frame_or_a_wake_up() {
        use crate::conn::Awaited;
        use perfy_win::pipe::WakeEvent;
        let name = test_name();
        let wake = Arc::new(WakeEvent::new().unwrap());
        let (tx, rx) = std::sync::mpsc::channel();
        let handler: Handler = {
            let wake = Arc::clone(&wake);
            Arc::new(move |mut c: Connection| {
                let mut ends = Vec::new();
                for _ in 0..2 {
                    let end = c
                        .conn
                        .read_frame_or_wake(None, &c.stop_event(), Some(&wake));
                    ends.push(end.ok());
                }
                let _ = tx.send(ends);
            })
        };
        let listener = Listener::start(config(&name), handler).unwrap();
        let _client = Pipe::open_client(&name, Duration::from_secs(5)).unwrap();
        wake.wake().unwrap();
        assert!(rx.recv_timeout(Duration::from_millis(300)).is_err());
        listener.request_stop();
        assert_eq!(
            rx.recv_timeout(Duration::from_secs(20)).unwrap(),
            [Some(Awaited::Woken), Some(Awaited::Stopped)]
        );
        listener.stop();
    }

    /// BC-67: a connection thread that does not return (here it ignores the stop flag for 5 s, as a session
    /// blocked writing to a slow reader would) does not hold `stop_within` beyond its wait.
    #[test]
    fn os_a_stuck_connection_does_not_hold_a_bounded_stop() {
        let name = test_name();
        let (entered, started) = std::sync::mpsc::channel();
        let handler: Handler = Arc::new(move |_c: Connection| {
            let _ = entered.send(());
            std::thread::sleep(Duration::from_secs(5));
        });
        let listener = Listener::start(config(&name), handler).unwrap();
        let _client = Pipe::open_client(&name, Duration::from_secs(5)).unwrap();
        started.recv_timeout(Duration::from_secs(5)).unwrap();
        let t = Instant::now();
        assert_eq!(listener.stop_within(Duration::from_millis(300)), 1);
        let took = t.elapsed();
        assert!(
            took >= Duration::from_millis(300) && took < Duration::from_secs(2),
            "{took:?}"
        );
    }

    #[test]
    fn os_back_to_back_clients_always_find_an_instance() {
        let name = test_name();
        let listener = Listener::start(config(&name), echo()).unwrap();
        for _ in 0..50 {
            round_trip(&name);
        }
        assert_eq!(listener.fatal(), None);
        listener.stop();
    }

    #[test]
    fn os_a_taken_name_is_reported_with_its_holder() {
        let name = test_name();
        let _held = Listener::start(config(&name), echo()).unwrap();
        let e = Listener::start(config(&name), echo()).err().unwrap();
        let StartError::InUse { holder, .. } = &e else {
            panic!("{e}");
        };
        assert_eq!(
            holder.pid, None,
            "the holder is this process, reported as unknown"
        );
        assert_eq!(holder.owner, Some(process_user_sid().unwrap()));
        assert!(e.to_string().starts_with("pipe in use"), "{e}");
    }

    /// Mid-run squatter: once other handles take every instance slot, the next creation fails and the
    /// listener stops with a message naming the holder.
    #[test]
    fn os_a_failed_instance_creation_stops_the_listener_with_the_holder() {
        let name = test_name();
        let mut cfg = config(&name);
        cfg.max_connections = 2;
        let listener = Listener::start(cfg.clone(), echo()).unwrap();
        let mut sd = SecurityDescriptor::from_sddl(&cfg.sddl).unwrap();
        let mut squatted = Vec::new();
        while let Ok(p) = Pipe::create_server(&name, Some(&mut sd), &cfg.options(false)) {
            squatted.push(p);
        }
        assert_eq!(
            squatted.len(),
            3,
            "4 instances in all, one is the listener's"
        );
        // The squatter serves its instances: each client is accepted, read until it leaves, and dropped.
        let quit = Arc::new(AtomicBool::new(false));
        let squatter: Vec<_> = squatted
            .into_iter()
            .map(|mut p| {
                let quit = Arc::clone(&quit);
                std::thread::spawn(move || {
                    while p.connect(&|| quit.load(Ordering::SeqCst)).unwrap_or(false) {
                        while matches!(p.read(Duration::from_millis(50)), Ok(ReadOutcome::TimedOut))
                            && !quit.load(Ordering::SeqCst)
                        {}
                        let _ = p.disconnect();
                    }
                })
            })
            .collect();
        // Clients land on any instance; connect and leave until the listener's instance is taken.
        let start = std::time::Instant::now();
        while listener.fatal().is_none() && start.elapsed() < Duration::from_secs(10) {
            let _ = Pipe::open_client(&name, Duration::from_millis(200));
            std::thread::sleep(Duration::from_millis(20));
        }
        let fatal = listener.fatal().expect("the listener stopped");
        assert!(fatal.contains("cannot create a new instance"), "{fatal}");
        // The squatter added instances to the listener's own name: the pipe's PID is the listener's own,
        // so the holder's PID is unknown; its owner is the pipe's.
        assert!(fatal.contains("PID unknown, owner S-1-"), "{fatal}");
        quit.store(true, Ordering::SeqCst);
        for t in squatter {
            t.join().unwrap();
        }
        listener.stop();
    }

    /// STRESS-Q and LOAD-TIMEOUT (BC-641): connections are served above normal priority, ahead of a stress
    /// test's normal-priority threads.
    #[test]
    fn os_connections_are_served_above_normal_priority() {
        let name = test_name();
        let (seen, levels) = std::sync::mpsc::channel();
        let handler: Handler = Arc::new(move |_c: Connection| {
            let _ = seen.send(perfy_win::sched::current_thread_priority().ok());
        });
        let listener = Listener::start(config(&name), handler).unwrap();
        let _client = Pipe::open_client(&name, Duration::from_secs(5)).unwrap();
        assert_eq!(
            levels.recv_timeout(Duration::from_secs(30)).unwrap(),
            Some(perfy_win::sched::ThreadPriority::AboveNormal)
        );
        listener.stop();
    }

    /// C7 (BC-524): a panic in the accept thread is reported through `fatal` (the host then exits and is
    /// restarted) instead of leaving a pipe that no longer accepts, and the listener still stops cleanly.
    #[test]
    fn a_panic_in_the_accept_thread_is_reported_as_fatal() {
        let fatal = Arc::new(Mutex::new(None));
        let accept = spawn_accept("perfy-test-accept-panic", Arc::clone(&fatal), || {
            panic!("injected")
        })
        .unwrap();
        while !accept.is_finished() {
            std::thread::sleep(Duration::from_millis(10));
        }
        let listener = Listener {
            stop: Arc::new(AtomicBool::new(false)),
            stop_event: Arc::new(StopEvent::new().unwrap()),
            accept: Some(accept),
            workers: Arc::new(Mutex::new(Vec::new())),
            active: Arc::new(AtomicUsize::new(0)),
            fatal,
        };
        assert_eq!(
            listener.fatal().as_deref(),
            Some("pipe perfy-test-accept-panic: the accept thread panicked (injected); stopping")
        );
        listener.stop();
    }

    /// C7: a handler that panics ends only its own connection; the listener keeps accepting and serving.
    #[test]
    fn os_a_panicking_connection_handler_leaves_the_listener_serving() {
        let name = test_name();
        let calls = Arc::new(AtomicUsize::new(0));
        let echo = echo();
        let handler: Handler = {
            let calls = Arc::clone(&calls);
            Arc::new(move |c: Connection| {
                if calls.fetch_add(1, Ordering::SeqCst) == 0 {
                    panic!("injected handler failure");
                }
                echo(c);
            })
        };
        let listener = Listener::start(config(&name), handler).unwrap();
        let mut first = Pipe::open_client(&name, Duration::from_secs(5)).unwrap();
        assert_eq!(
            first.read(Duration::from_secs(30)).unwrap(),
            ReadOutcome::Closed
        );
        round_trip(&name);
        assert_eq!(listener.fatal(), None);
        listener.stop();
    }

    #[test]
    fn os_connections_above_the_limit_are_closed() {
        let name = test_name();
        let mut cfg = config(&name);
        cfg.max_connections = 1;
        let hold = Arc::new(AtomicBool::new(true));
        let h = Arc::clone(&hold);
        let handler: Handler = Arc::new(move |_c: Connection| {
            while h.load(Ordering::SeqCst) {
                std::thread::sleep(Duration::from_millis(10));
            }
        });
        let listener = Listener::start(cfg, handler).unwrap();
        let _first = Pipe::open_client(&name, Duration::from_secs(5)).unwrap();
        // FLAKY-LOAD (BC-2503): wait for the first connection to count (a hang guard of 30 s, not a time the
        // listener must keep); before, the wait gave up after 5 s on a loaded machine and the second connection was
        // then served.
        let start = std::time::Instant::now();
        while listener.active() < 1 {
            assert!(start.elapsed() < Duration::from_secs(30), "not counted");
            std::thread::sleep(Duration::from_millis(10));
        }
        let mut second = Pipe::open_client(&name, Duration::from_secs(5)).unwrap();
        assert_eq!(
            second.read(Duration::from_secs(30)).unwrap(),
            ReadOutcome::Closed
        );
        assert_eq!(listener.active(), 1);
        hold.store(false, Ordering::SeqCst);
        listener.stop();
    }
}
