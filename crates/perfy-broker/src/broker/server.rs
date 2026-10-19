//! The broker pipe server (ipc.md §3 and §8, gate item SG3b-01).
//!
//! - Descriptor: owner and full control the broker's account, client rights (`FILE_GENERIC_READ |
//!   FILE_WRITE_DATA`) for the collector's service SID only, protected DACL (`perfy_wire::broker::pipe_sddl`);
//!   remote clients rejected; the first instance with `FILE_FLAG_FIRST_PIPE_INSTANCE` (a name already taken
//!   stops the broker: "pipe in use").
//! - Listening-instance rule: the next instance exists before a connected one is handed to its thread; if it
//!   cannot be created a squatter holds the name or its instances, and [`Server::fatal`] says so (the host exits
//!   and the SCM restarts the service).
//! - A connection: the broker reads exactly one fixed-size `Hello` within [`HELLO_TIMEOUT`] (more bytes, fewer
//!   bytes or nothing close the connection), then takes the client's identity from a checked
//!   `ImpersonateNamedPipeClient` + `OpenThreadToken` + `RevertToSelf` (identification level) and requires its
//!   token user to be the configured client SID; then the `Hello` itself (protocol version and build id equal to
//!   the broker's). Anything else closes the connection without a byte sent. After `HelloAck` the connection
//!   only sends: the current statuses, then every status and sample the supervisors publish; any byte from the
//!   client closes it. At most [`MAX_CONNECTIONS`] connections at once. An admitted connection is an
//!   Information event ([`super::notice::id::CLIENT`], SG3B-F05).

use super::hub::{Hub, Item};
use super::notice::{Notices, id};
use perfy_win::pipe::{Pipe, ReadOutcome, ServerOptions};
use perfy_win::sddl::SecurityDescriptor;
use perfy_wire::broker::{Body, HELLO_LEN, Hello, PROTO_VERSION, Record, Source};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

/// The collector sends its `Hello` within this time (ipc.md §2.3).
pub const HELLO_TIMEOUT: Duration = Duration::from_secs(2);
/// Connections served at once (one collector; a second one while it reconnects).
pub const MAX_CONNECTIONS: usize = 2;
/// The longest a record write may take before the connection is dropped.
pub const WRITE_TIMEOUT: Duration = Duration::from_secs(2);
/// Pipe buffer sizes (advisory): room for a few seconds of records.
const BUFFER: u32 = 8 * 1024;

/// The server's settings.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServerConfig {
    /// Pipe name without `\\.\pipe\`.
    pub name: String,
    /// The pipe's descriptor.
    pub sddl: String,
    /// The only token user accepted (the collector's service SID in production).
    pub client_sid: String,
    /// The build id the client's `Hello` must carry.
    pub build_id: String,
}

fn options(first_instance: bool) -> ServerOptions {
    ServerOptions {
        first_instance,
        max_instances: u32::try_from(MAX_CONNECTIONS + 2).unwrap_or(4),
        out_buffer: BUFFER,
        in_buffer: BUFFER,
    }
}

/// Opens the name as a client (identification level, nothing written) to learn who holds it.
fn holder(name: &str) -> String {
    match Pipe::open_client(name, Duration::from_millis(500)) {
        Ok(p) => format!(
            "PID {}, owner {}",
            p.server_process_id()
                .map_or_else(|_| "unknown".to_owned(), |pid| pid.to_string()),
            p.owner_sid().unwrap_or_else(|_| "unknown".to_owned())
        ),
        Err(_) => "holder unknown".to_owned(),
    }
}

/// A running broker pipe server.
pub struct Server {
    stop: Arc<AtomicBool>,
    accept: Option<JoinHandle<()>>,
    fatal: Arc<Mutex<Option<String>>>,
    workers: Arc<Mutex<Vec<JoinHandle<()>>>>,
}

impl Server {
    /// Creates the first instance (failing if the name is taken) and starts accepting; no events (tests).
    #[cfg(test)]
    pub fn start(config: ServerConfig, hub: Arc<Hub>) -> Result<Server, String> {
        Server::start_with(config, hub, Notices::none())
    }

    /// [`Server::start`] writing an event for each admitted connection to `notices`.
    pub fn start_with(
        config: ServerConfig,
        hub: Arc<Hub>,
        notices: Notices,
    ) -> Result<Server, String> {
        let mut sd = SecurityDescriptor::from_sddl(&config.sddl)
            .map_err(|e| format!("broker pipe descriptor: {e}"))?;
        let first = match Pipe::create_server(&config.name, Some(&mut sd), &options(true)) {
            Ok(p) => p,
            Err(e) if e.is_access_denied() => {
                return Err(format!(
                    "pipe in use: \\\\.\\pipe\\{} already exists ({}); is another broker running?",
                    config.name,
                    holder(&config.name)
                ));
            }
            Err(e) => return Err(format!("cannot create the broker pipe: {e}")),
        };
        let stop = Arc::new(AtomicBool::new(false));
        let fatal = Arc::new(Mutex::new(None));
        let workers = Arc::new(Mutex::new(Vec::new()));
        let accept = {
            let (stop, fatal, workers) =
                (Arc::clone(&stop), Arc::clone(&fatal), Arc::clone(&workers));
            std::thread::Builder::new()
                .name("perfy-broker-accept".to_owned())
                .spawn(move || {
                    if let Err(why) =
                        accept_loop(&config, sd, first, &hub, &stop, &workers, &notices)
                    {
                        *fatal.lock().unwrap_or_else(PoisonError::into_inner) = Some(why);
                    }
                })
                .map_err(|e| e.to_string())?
        };
        Ok(Server {
            stop,
            accept: Some(accept),
            fatal,
            workers,
        })
    }

    /// Set when the server stopped accepting on its own (a squatter, or an accept failure).
    pub fn fatal(&self) -> Option<String> {
        self.fatal
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// Stops accepting and ends every connection.
    pub fn stop(mut self) {
        self.shutdown();
    }

    fn shutdown(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(a) = self.accept.take() {
            let _ = a.join();
        }
        let workers =
            std::mem::take(&mut *self.workers.lock().unwrap_or_else(PoisonError::into_inner));
        for w in workers {
            let _ = w.join();
        }
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.shutdown();
    }
}

/// Decrements the connection count when a connection thread ends.
struct Active(Arc<AtomicUsize>);

impl Drop for Active {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

fn accept_loop(
    config: &ServerConfig,
    mut sd: SecurityDescriptor,
    first: Pipe,
    hub: &Arc<Hub>,
    stop: &Arc<AtomicBool>,
    workers: &Mutex<Vec<JoinHandle<()>>>,
    notices: &Notices,
) -> Result<(), String> {
    let active = Arc::new(AtomicUsize::new(0));
    let mut listening = first;
    let should_stop = || stop.load(Ordering::Relaxed);
    loop {
        match listening.connect(&should_stop) {
            Ok(true) => {}
            Ok(false) => return Ok(()),
            Err(e) if perfy_win::pipe::is_disconnect(&e) => {
                let _ = listening.disconnect();
                continue;
            }
            Err(e) => return Err(format!("broker pipe: accept failed: {e}")),
        }
        // The listening-instance rule: the next instance exists before the connected one is handed off.
        let next = Pipe::create_server(&config.name, Some(&mut sd), &options(false)).map_err(|e| {
            format!(
                "broker pipe: cannot create a new instance ({e}); another process holds the name or its \
                 instances ({}); stopping",
                holder(&config.name)
            )
        })?;
        let connected = std::mem::replace(&mut listening, next);
        let mut list = workers.lock().unwrap_or_else(PoisonError::into_inner);
        list.retain(|w| !w.is_finished());
        if active.load(Ordering::SeqCst) >= MAX_CONNECTIONS {
            drop(connected);
            continue;
        }
        active.fetch_add(1, Ordering::SeqCst);
        let guard = Active(Arc::clone(&active));
        let (config, hub, stop) = (config.clone(), Arc::clone(hub), Arc::clone(stop));
        let notices = notices.clone();
        if let Ok(h) = std::thread::Builder::new()
            .name("perfy-broker-conn".to_owned())
            .spawn(move || {
                let _guard = guard;
                serve(connected, &config, &hub, &stop, &notices);
            })
        {
            list.push(h);
        }
    }
}

/// Reads exactly one `Hello`'s bytes within [`HELLO_TIMEOUT`]; `None` for fewer, more or none.
fn read_hello(pipe: &mut Pipe) -> Option<Vec<u8>> {
    let deadline = Instant::now() + HELLO_TIMEOUT;
    let mut buf = Vec::with_capacity(HELLO_LEN);
    while buf.len() < HELLO_LEN {
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return None;
        }
        match pipe.read(left).ok()? {
            ReadOutcome::Data(d) => {
                if buf.len() + d.len() > HELLO_LEN {
                    return None;
                }
                buf.extend_from_slice(d);
            }
            ReadOutcome::TimedOut | ReadOutcome::Closed => return None,
        }
    }
    Some(buf)
}

/// The checks of a new connection (module documentation): `true` when the client may receive records.
pub fn admit(pipe: &mut Pipe, config: &ServerConfig) -> bool {
    let Some(bytes) = read_hello(pipe) else {
        return false;
    };
    // Identity first, from the token (identification level), never from the message.
    let user = match pipe.client_token().and_then(|t| t.user_sid()) {
        Ok(u) => u,
        Err(_) => return false,
    };
    if user != config.client_sid {
        return false;
    }
    match Hello::decode(&bytes) {
        Ok(h) => h.proto_version == PROTO_VERSION && h.build_id == config.build_id,
        Err(_) => false,
    }
}

/// Sends one record; `false` when the connection is gone or too slow.
fn send(pipe: &mut Pipe, seq: &mut u64, source: Source, qpc: u64, body: Body) -> bool {
    let record = Record {
        source,
        seq: *seq,
        qpc,
        body,
    };
    *seq = seq.wrapping_add(1);
    match record.encode() {
        Ok(bytes) => pipe.write_all(&bytes, WRITE_TIMEOUT).is_ok(),
        Err(_) => false,
    }
}

fn serve(mut pipe: Pipe, config: &ServerConfig, hub: &Hub, stop: &AtomicBool, notices: &Notices) {
    if !admit(&mut pipe, config) {
        return;
    }
    let mut seq = 0u64;
    let ack = Body::HelloAck {
        proto_version: PROTO_VERSION,
    };
    if !send(
        &mut pipe,
        &mut seq,
        Source::Broker,
        perfy_win::clock::qpc_now(),
        ack,
    ) {
        return;
    }
    notices.info(
        id::CLIENT,
        &format!(
            "broker: client admitted (protocol {PROTO_VERSION}, build {})",
            config.build_id
        ),
    );
    let (now, rx) = hub.subscribe();
    let forward = |pipe: &mut Pipe, seq: &mut u64, item: Item| match item {
        Item::Status(source, s) => send(
            pipe,
            seq,
            source,
            perfy_win::clock::qpc_now(),
            Body::Status(s),
        ),
        Item::Sample(qpc, s) => send(pipe, seq, Source::Rmsdk, qpc, Body::Sample(s)),
        Item::Board(qpc, b) => send(pipe, seq, Source::Pawnio, qpc, Body::Board(b)),
    };
    for item in now {
        if !forward(&mut pipe, &mut seq, item) {
            return;
        }
    }
    while !stop.load(Ordering::Relaxed) {
        // The client sends nothing after its Hello: data or a close ends the connection.
        match pipe.read(Duration::from_millis(1)) {
            Ok(ReadOutcome::TimedOut) => {}
            _ => return,
        }
        match rx.recv_timeout(Duration::from_millis(200)) {
            Ok(item) => {
                if !forward(&mut pipe, &mut seq, item) {
                    return;
                }
            }
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
            // Dropped by the hub (too slow).
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => return,
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::indexing_slicing)]
#[path = "server_tests.rs"]
mod tests;
