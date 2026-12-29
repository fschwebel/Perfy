//! The agent process against a fake collector on a console pipe (architecture.md §6, ipc.md §7, SG2-41, SG2-55):
//! handshake and heartbeat, the collector's shutdown reasons, the supervisor's restart after a kill, one supervisor
//! per session, the end of the session, a denied pipe (SG3A-F01) and the mitigation set.
//!
//! The fake collector is an in-process `perfy_ipc` listener that speaks the real `perfy_wire::agent` messages; the
//! collector's own side is tested in `perfy-collector` (`ipc::agent_tests`). Pipes and mutexes are
//! `perfy-test-<uuid>` names, never the installed service's.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use perfy_ipc::conn::Incoming;
use perfy_ipc::name::test_name;
use perfy_ipc::server::{Connection, Handler, Listener, ListenerConfig};
use perfy_win::window::{SessionMessage, send_to_process};
use perfy_wire::agent::{
    AgentMessage, CollectorMessage, Configure, MAX_COLLECTOR_PAYLOAD, PROTO_VERSION, ShutdownReason,
};
use perfy_wire::ui::{ClientKind, HelloAck};
use std::io::{BufRead, BufReader};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// The longest wait for one step of a test, below nextest's limit of 120 s. A hang guard, not a speed the product
/// promises: most steps wait for a process to start and connect, which a loaded PC delays by several seconds
/// (item 605, BC-87).
const WAIT: Duration = Duration::from_secs(60);
/// A killed worker is back, connected, within this time of the kill (SG2-55). The test that measures it has a longer
/// nextest limit (`.config/nextest.toml`).
const BACK_WITHIN: Duration = Duration::from_secs(120);
/// The supervisor window class of a console host's agent (`supervisor::window_class`, item 207).
fn supervisor_class(pipe: &str) -> String {
    format!("Perfy.Agent.Supervisor.{pipe}")
}
const WORKER_CLASS: &str = "Perfy.Agent";

/// What the fake collector saw.
#[derive(Debug, Clone, PartialEq)]
enum Seen {
    /// A Hello of the agent kind and protocol, with the client's PID.
    Hello(u32),
    Message(AgentMessage),
    Closed,
}

/// Each client process with its parent process, read when its Hello arrived.
type Parents = Mutex<Vec<(u32, Option<u32>)>>;

struct Fake {
    _listener: Listener,
    name: String,
    seen: Receiver<Seen>,
    /// The next connection's collector is told this after its Configure.
    tell: Arc<Mutex<Option<ShutdownReason>>>,
    /// Each client's parent process, read when its Hello arrives.
    parents: Arc<Parents>,
}

fn serve(
    mut c: Connection,
    seen: &Sender<Seen>,
    tell: &Mutex<Option<ShutdownReason>>,
    parents: &Parents,
) {
    let deadline = Instant::now() + WAIT;
    let Ok(Incoming::Frame(first)) = c.conn.read_frame(deadline) else {
        return;
    };
    let Ok(AgentMessage::Hello { req_id, hello }) = AgentMessage::from_payload(&first) else {
        return;
    };
    assert_eq!(hello.client_kind, ClientKind::Agent);
    assert_eq!(hello.proto_version, PROTO_VERSION);
    let pid = c.conn.pipe().client_process_id().unwrap_or(0);
    // BC-3064: the parent is read while the worker waits for its HelloAck. After the reply below it may be told a
    // shutdown and exit before the test reads the process snapshot.
    parents.lock().unwrap().push((pid, parent_of(pid)));
    let _ = seen.send(Seen::Hello(pid));
    let write = |c: &mut Connection, m: CollectorMessage| {
        c.conn
            .write_payload(&m.to_payload().unwrap(), MAX_COLLECTOR_PAYLOAD, WAIT)
    };
    let ack = CollectorMessage::HelloAck {
        req_id,
        ack: HelloAck {
            proto_version: PROTO_VERSION,
            build_id: perfy_ipc::client::build_id(),
        },
    };
    let configure = CollectorMessage::Configure(Configure {
        gpu: false,
        gpu_interval_ms: 1000,
    });
    if write(&mut c, ack).is_err() || write(&mut c, configure).is_err() {
        return;
    }
    if let Some(reason) = tell.lock().unwrap().take() {
        let _ = write(&mut c, CollectorMessage::Shutdown(reason));
    }
    while !c.stopping() {
        match c
            .conn
            .read_frame(Instant::now() + Duration::from_millis(100))
        {
            Ok(Incoming::Frame(p)) => {
                let _ = seen.send(Seen::Message(AgentMessage::from_payload(&p).unwrap()));
            }
            Ok(Incoming::TimedOut) => {}
            _ => break,
        }
    }
    let _ = seen.send(Seen::Closed);
}

fn fake_with(sddl: impl Fn(&str) -> String) -> Fake {
    fake_named(&test_name(), sddl).unwrap()
}

fn fake_named(
    name: &str,
    sddl: impl Fn(&str) -> String,
) -> Result<Fake, perfy_ipc::server::StartError> {
    let me = perfy_win::token::process_user_sid().unwrap();
    let (tx, rx) = mpsc::channel();
    let tell = Arc::new(Mutex::new(None));
    let parents = Arc::new(Mutex::new(Vec::new()));
    let handler: Handler = {
        let (tx, tell, parents) = (Mutex::new(tx), Arc::clone(&tell), Arc::clone(&parents));
        Arc::new(move |c: Connection| {
            let tx = tx.lock().unwrap().clone();
            serve(c, &tx, &tell, &parents);
        })
    };
    let listener = Listener::start(ListenerConfig::new(name, sddl(&me)), handler)?;
    Ok(Fake {
        _listener: listener,
        name: name.to_owned(),
        seen: rx,
        tell,
        parents,
    })
}

fn fake() -> Fake {
    fake_with(|me| perfy_ipc::sddl::console_host(me).unwrap())
}

impl Fake {
    /// The next event, waiting at most `wait`.
    fn next(&self, wait: Duration) -> Option<Seen> {
        self.seen.recv_timeout(wait).ok()
    }

    /// The parent process of client `pid`, as read when its Hello arrived.
    fn parent_at_hello(&self, pid: u32) -> Option<u32> {
        self.parents
            .lock()
            .unwrap()
            .iter()
            .find(|(p, _)| *p == pid)
            .and_then(|(_, parent)| *parent)
    }

    /// Waits for an event matching `f`, skipping others.
    fn until(&self, what: &str, f: impl Fn(&Seen) -> bool) -> Seen {
        self.until_within(what, Instant::now(), WAIT, f)
    }

    /// [`Fake::until`], waiting until `wait` after `since`.
    fn until_within(
        &self,
        what: &str,
        since: Instant,
        wait: Duration,
        f: impl Fn(&Seen) -> bool,
    ) -> Seen {
        loop {
            match self.next(wait.saturating_sub(since.elapsed())) {
                Some(s) if f(&s) => return s,
                Some(_) => {}
                None => panic!("no {what} within {wait:?}"),
            }
        }
    }
}

/// A started agent process, ended when the test ends (also when it fails), so no process outlives its test.
struct Guard(Child);

impl std::ops::Deref for Guard {
    type Target = Child;
    fn deref(&self) -> &Child {
        &self.0
    }
}

impl std::ops::DerefMut for Guard {
    fn deref_mut(&mut self) -> &mut Child {
        &mut self.0
    }
}

impl Drop for Guard {
    fn drop(&mut self) {
        if matches!(self.0.try_wait(), Ok(None)) {
            let _ = self.0.kill();
        }
        let _ = self.0.wait();
    }
}

fn agent(args: &[&str]) -> Command {
    let mut c = Command::new(env!("CARGO_BIN_EXE_perfy-agent"));
    c.args(args).stdin(Stdio::null());
    c
}

fn wait_exit(child: &mut Child, wait: Duration) -> Option<i32> {
    let end = Instant::now() + wait;
    while Instant::now() < end {
        if let Some(status) = child.try_wait().unwrap() {
            return status.code();
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    None
}

/// Ends a process by PID with System32 `taskkill /F` (a worker is not this test's child); true on success.
fn taskkill(pid: u32) -> bool {
    let system = std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".to_owned());
    Command::new(format!(r"{system}\System32\taskkill.exe"))
        .args(["/F", "/PID", &pid.to_string()])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|s| s.success())
}

fn kill(pid: u32) {
    assert!(taskkill(pid), "taskkill {pid}");
}

/// A worker started by a supervisor (not this test's child), ended when the test ends if still running.
struct PidGuard(u32);

impl Drop for PidGuard {
    fn drop(&mut self) {
        if perfy_win::session::session_of(self.0).is_ok() {
            taskkill(self.0);
        }
    }
}

/// Reads the supervisor's standard error on a thread and forwards the worker PIDs it logs.
fn worker_pids(child: &mut Child) -> Receiver<u32> {
    let stderr = child.stderr.take().unwrap();
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        for line in BufReader::new(stderr).lines() {
            let Ok(line) = line else { break };
            if let Some(pid) = line
                .split("worker started: PID ")
                .nth(1)
                .and_then(|r| r.split_whitespace().next())
                .and_then(|p| p.parse().ok())
            {
                let _ = tx.send(pid);
            }
        }
    });
    rx
}

#[test]
fn os_the_worker_says_hello_reports_the_session_and_closes_on_request() {
    let f = fake();
    let mut worker = agent(&["--worker", "--pipe", &f.name])
        .spawn()
        .map(Guard)
        .unwrap();
    assert_eq!(
        f.until("hello", |s| matches!(s, Seen::Hello(_))),
        Seen::Hello(worker.id())
    );
    // The session sources report at once (SG3a-04: an image name, never a path).
    let mut kinds = std::collections::BTreeSet::new();
    let end = Instant::now() + WAIT;
    // Item 223: the displays only where Windows lists them for this session (an interactive desktop). Item 406: the
    // refresh report always (no rate without a foreground window on a display). Item 466: the foreground display
    // with it.
    let expected = 8 + usize::from(perfy_win::display::connected().is_ok_and(|d| !d.is_empty()));
    while kinds.len() < expected {
        let left = end.saturating_duration_since(Instant::now());
        match f.next(left).expect("the session reports") {
            Seen::Message(AgentMessage::InputIdle { .. }) => kinds.insert("idle"),
            Seen::Message(AgentMessage::Foreground(fg)) => {
                assert!(
                    fg.as_ref()
                        .is_none_or(|f| !f.image.as_str().contains(['\\', '/', ':'])),
                    "{fg:?}"
                );
                // M8.18: the PID and CreateTime are an instance of this machine's process snapshot. BC-3064: the
                // foreground program may have ended since the message; a process that still has the PID must have
                // the same CreateTime.
                if let Some(f) = &fg {
                    let with_pid: Vec<i64> = perfy_win::nt::processes()
                        .expect("snapshot")
                        .into_iter()
                        .filter(|p| p.info.pid == u64::from(f.pid))
                        .map(|p| p.info.create_time)
                        .collect();
                    assert!(
                        with_pid.is_empty() || with_pid.contains(&f.create_time),
                        "{fg:?} against {with_pid:?}"
                    );
                }
                kinds.insert("foreground")
            }
            Seen::Message(AgentMessage::GameMode(_)) => kinds.insert("game mode"),
            Seen::Message(AgentMessage::BitLocker(_)) => kinds.insert("bitlocker"),
            // Item 222: the .wslconfig state, from its own source.
            Seen::Message(AgentMessage::WslConfig(_)) => kinds.insert("wsl"),
            // Item 223: the connected displays.
            Seen::Message(AgentMessage::Displays(_)) => kinds.insert("displays"),
            // Item 395: the Xbox Game Bar state, from its own source.
            Seen::Message(AgentMessage::GameBar(_)) => kinds.insert("game bar"),
            // Item 406: the refresh rate of the foreground window's display, from its own source; a rate is a
            // finite positive number (the codec already refuses NaN and the infinities).
            Seen::Message(AgentMessage::ForegroundRefresh(hz)) => {
                assert!(hz.is_none_or(|v| v > 0.0), "{hz:?}");
                kinds.insert("refresh")
            }
            // Item 466: the display that shows the foreground window, an index of the inventory's display list.
            Seen::Message(AgentMessage::ForegroundDisplay(index)) => {
                assert!(
                    index.is_none_or(|i| usize::from(i) < perfy_wire::agent::MAX_DISPLAYS),
                    "{index:?}"
                );
                kinds.insert("foreground display")
            }
            _ => false,
        };
    }
    send_to_process(worker.id(), WORKER_CLASS, SessionMessage::Close).unwrap();
    assert_eq!(
        wait_exit(&mut worker, WAIT),
        Some(0),
        "WM_CLOSE ends the worker"
    );
    f.until("closed", |s| *s == Seen::Closed);
}

/// `Shutdown{Stop}` (the collector stops or restarts): the worker reconnects after its 1 s backoff; the end of
/// the session (Restart Manager's close) then ends it with code 0.
#[test]
fn os_a_collector_stop_makes_the_worker_reconnect() {
    let f = fake();
    *f.tell.lock().unwrap() = Some(ShutdownReason::Stop);
    let mut worker = agent(&["--worker", "--pipe", &f.name])
        .spawn()
        .map(Guard)
        .unwrap();
    let me = Seen::Hello(worker.id());
    assert_eq!(f.until("hello", |s| matches!(s, Seen::Hello(_))), me);
    assert_eq!(f.until("reconnection", |s| matches!(s, Seen::Hello(_))), me);
    let end = SessionMessage::EndSession { close_app: true };
    assert_eq!(send_to_process(worker.id(), WORKER_CLASS, end).unwrap(), 1);
    assert_eq!(wait_exit(&mut worker, WAIT), Some(0));
}

#[test]
fn os_a_maintenance_notice_ends_the_worker() {
    let f = fake();
    *f.tell.lock().unwrap() = Some(ShutdownReason::Maintenance);
    let mut worker = agent(&["--worker", "--pipe", &f.name])
        .spawn()
        .map(Guard)
        .unwrap();
    assert_eq!(wait_exit(&mut worker, WAIT), Some(0));
}

/// SG2-55 (console host form): a killed worker is back, connected again, within 2 minutes of the kill. It takes the
/// 1 s backoff (`supervisor::next_backoff`, tested there), a process start and a connection.
#[test]
fn os_the_supervisor_restarts_a_killed_worker() {
    let f = fake();
    let mut sup = agent(&["--supervise", "--pipe", &f.name])
        .stderr(Stdio::piped())
        .spawn()
        .map(Guard)
        .unwrap();
    let pids = worker_pids(&mut sup);
    let first = pids.recv_timeout(WAIT).expect("a worker");
    let _first = PidGuard(first);
    assert_eq!(
        f.until("hello", |s| matches!(s, Seen::Hello(_))),
        Seen::Hello(first)
    );
    let killed = Instant::now();
    kill(first);
    let second = pids
        .recv_timeout(BACK_WITHIN.saturating_sub(killed.elapsed()))
        .expect("a new worker");
    let _second = PidGuard(second);
    assert_ne!(first, second);
    f.until_within(
        "hello of the new worker",
        killed,
        BACK_WITHIN,
        |s| matches!(s, Seen::Hello(p) if *p == second),
    );
    // One supervisor per session (here: per pipe name).
    let mut again = agent(&["--supervise", "--pipe", &f.name])
        .spawn()
        .map(Guard)
        .unwrap();
    assert_eq!(wait_exit(&mut again, WAIT), Some(4));
    // The end of the session ends the supervisor and its worker with code 0.
    let end = SessionMessage::EndSession { close_app: false };
    assert_eq!(send_to_process(second, WORKER_CLASS, end).unwrap(), 1);
    assert_eq!(
        send_to_process(sup.id(), &supervisor_class(&f.name), end).unwrap(),
        1
    );
    assert_eq!(wait_exit(&mut sup, WAIT), Some(0));
}

/// A close request to the supervisor alone (Restart Manager may reach it first) closes its worker too.
#[test]
fn os_closing_the_supervisor_closes_its_worker() {
    let f = fake();
    let mut sup = agent(&["--supervise", "--pipe", &f.name])
        .stderr(Stdio::piped())
        .spawn()
        .map(Guard)
        .unwrap();
    let pids = worker_pids(&mut sup);
    let worker = pids.recv_timeout(WAIT).expect("a worker");
    let _worker = PidGuard(worker);
    f.until("hello", |s| matches!(s, Seen::Hello(_)));
    assert_eq!(
        send_to_process(sup.id(), &supervisor_class(&f.name), SessionMessage::Close).unwrap(),
        1
    );
    assert_eq!(wait_exit(&mut sup, WAIT), Some(0));
    f.until("worker gone", |s| *s == Seen::Closed);
    // FLAKY-LOAD (BC-2504): the worker closes its pipe before its process ends, and on a loaded machine the end
    // comes later; wait for it (the process snapshot, as below), within the hang guard.
    let end = Instant::now() + WAIT;
    while running(worker) && Instant::now() < end {
        std::thread::sleep(Duration::from_millis(50));
    }
    assert!(!running(worker), "the worker process ended");
}

/// AGENT-UPGRADE (item 207, R13-F01): a supervisor started with `--replace` while another holds the session's
/// mutex asks it to close; the first closes its worker and exits 0, and the second takes the mutex and starts a
/// worker of its own, which connects. Without `--replace` the second exits ALREADY_RUNNING
/// (`os_the_supervisor_restarts_a_killed_worker`). Review L3: while the first has run less than 30 s (an agent
/// starting at sign-in) a `--replace` start leaves it and exits ALREADY_RUNNING at once; so this test waits 31 s.
#[test]
fn os_a_replacing_supervisor_takes_the_place_of_the_running_one() {
    let f = fake();
    let started = Instant::now();
    let mut first = agent(&["--supervise", "--pipe", &f.name])
        .stderr(Stdio::piped())
        .spawn()
        .map(Guard)
        .unwrap();
    let first_pids = worker_pids(&mut first);
    let first_worker = first_pids.recv_timeout(WAIT).expect("a worker");
    let _first_worker = PidGuard(first_worker);
    f.until(
        "hello",
        |s| matches!(s, Seen::Hello(p) if *p == first_worker),
    );
    // Young: left to connect.
    let mut early = agent(&["--supervise", "--replace", "--pipe", &f.name])
        .stderr(Stdio::piped())
        .spawn()
        .map(Guard)
        .unwrap();
    let early_lines = stderr_lines(&mut early);
    assert_eq!(wait_exit(&mut early, WAIT), Some(4));
    next_line(&early_lines, "the reason", |l| {
        l.contains("is starting in this session; it is left to connect")
    });
    assert_eq!(first.try_wait().unwrap(), None, "the young agent runs on");
    let old = Duration::from_secs(31);
    std::thread::sleep(old.saturating_sub(started.elapsed()));
    let mut second = agent(&["--supervise", "--replace", "--pipe", &f.name])
        .stderr(Stdio::piped())
        .spawn()
        .map(Guard)
        .unwrap();
    let second_pids = worker_pids(&mut second);
    assert_eq!(
        wait_exit(&mut first, WAIT),
        Some(0),
        "the running supervisor closed"
    );
    let second_worker = second_pids
        .recv_timeout(WAIT)
        .expect("a worker of the replacing supervisor");
    let _second_worker = PidGuard(second_worker);
    f.until(
        "the new worker's hello",
        |s| matches!(s, Seen::Hello(p) if *p == second_worker),
    );
    assert!(!running(first_worker), "the old worker ended");
    assert_eq!(second.try_wait().unwrap(), None, "the replacement runs");
    // It holds the mutex now: a plain start exits ALREADY_RUNNING.
    let mut third = agent(&["--supervise", "--pipe", &f.name])
        .spawn()
        .map(Guard)
        .unwrap();
    assert_eq!(wait_exit(&mut third, WAIT), Some(4));
    assert_eq!(
        send_to_process(
            second.id(),
            &supervisor_class(&f.name),
            SessionMessage::Close
        )
        .unwrap(),
        1
    );
    assert_eq!(wait_exit(&mut second, WAIT), Some(0));
}

/// Item 207: a mutex holder that does not close (here this test process, which has no supervisor window) is not
/// replaced: the `--replace` start waits `REPLACE_WAIT` (10 s), says why and exits ALREADY_RUNNING.
#[test]
fn os_a_supervisor_that_does_not_close_is_not_replaced() {
    let name = test_name();
    let held = perfy_win::session::SingleInstance::acquire(&format!(r"Local\{name}"))
        .unwrap()
        .expect("a new mutex");
    let replace_wait = Duration::from_secs(10);
    let started = Instant::now();
    let mut sup = agent(&["--supervise", "--replace", "--pipe", &name])
        .stderr(Stdio::piped())
        .spawn()
        .map(Guard)
        .unwrap();
    let lines = stderr_lines(&mut sup);
    assert_eq!(wait_exit(&mut sup, replace_wait + WAIT), Some(4));
    assert!(started.elapsed() >= replace_wait, "{:?}", started.elapsed());
    next_line(&lines, "the reason", |l| {
        l.contains("was not replaced within 10 s")
            && l.contains("no supervisor window of this user in this session")
    });
    drop(held);
}

/// Whether process `pid` runs, from the process snapshot.
fn running(pid: u32) -> bool {
    perfy_win::nt::processes()
        .map(|all| all.iter().any(|p| p.info.pid == u64::from(pid)))
        .unwrap_or(true)
}

/// The parent of process `pid` (the supervisor of a worker), from the process snapshot.
fn parent_of(pid: u32) -> Option<u32> {
    perfy_win::nt::processes()
        .ok()?
        .into_iter()
        .find(|p| p.info.pid == u64::from(pid))
        .and_then(|p| u32::try_from(p.info.parent_pid).ok())
}

/// BC-185 (SG3a decision D2, the 0.1.113 to 0.1.123 upgrade): an installer's Restart Manager session closes the
/// supervisor and its worker (exit 0), then starts the supervisor again with its own arguments, which starts a new
/// worker, so the agent runs again after an MSI upgrade without a sign-in. The processes are registered by id and
/// creation time, so no other agent (the installed one included) is touched. The restarted worker is told the
/// maintenance notice and ends, which ends its supervisor; a guard ends both if the test fails first.
#[test]
fn os_restart_manager_starts_the_supervisor_again_after_closing_it() {
    let f = fake();
    let mut sup = agent(&["--supervise", "--pipe", &f.name])
        .stderr(Stdio::piped())
        .spawn()
        .map(Guard)
        .unwrap();
    let pids = worker_pids(&mut sup);
    let first = pids.recv_timeout(WAIT).expect("a worker");
    let _first = PidGuard(first);
    assert_eq!(
        f.until("hello", |s| matches!(s, Seen::Hello(_))),
        Seen::Hello(first)
    );
    let rm = perfy_win::rstmgr::Session::start().unwrap();
    rm.register_processes(&[sup.id(), first]).unwrap();
    rm.shutdown().unwrap();
    assert_eq!(wait_exit(&mut sup, WAIT), Some(0), "a clean close");
    *f.tell.lock().unwrap() = Some(ShutdownReason::Maintenance);
    rm.restart().unwrap();
    let Seen::Hello(second) = f.until(
        "a worker of the restarted supervisor",
        |s| matches!(s, Seen::Hello(p) if *p != first),
    ) else {
        unreachable!()
    };
    let restarted = f.parent_at_hello(second).map(PidGuard);
    let _second = PidGuard(second);
    assert!(
        restarted.as_ref().is_some_and(|r| r.0 != sup.id()),
        "a new supervisor started the worker"
    );
    // The maintenance notice ends the worker with code 0, which ends the restarted supervisor. The snapshot, not
    // the session query: Restart Manager may hold a handle that keeps the ended process object queryable.
    let end = Instant::now() + WAIT;
    while restarted.as_ref().is_some_and(|r| running(r.0)) && Instant::now() < end {
        std::thread::sleep(Duration::from_millis(50));
    }
    assert!(
        restarted.as_ref().is_some_and(|r| !running(r.0)),
        "the restarted supervisor ended after its worker's maintenance notice"
    );
}

/// Forwards the supervisor's standard error lines (its own and its worker's, which inherits the handle).
fn stderr_lines(child: &mut Child) -> Receiver<String> {
    let stderr = child.stderr.take().unwrap();
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        for line in BufReader::new(stderr).lines() {
            let Ok(line) = line else { break };
            if tx.send(line).is_err() {
                break;
            }
        }
    });
    rx
}

fn next_line(lines: &Receiver<String>, what: &str, f: impl Fn(&str) -> bool) -> String {
    let end = Instant::now() + WAIT;
    loop {
        let left = end.saturating_duration_since(Instant::now());
        match lines.recv_timeout(left) {
            Ok(l) if f(&l) => return l,
            Ok(_) => {}
            Err(_) => panic!("no {what} within {WAIT:?}"),
        }
    }
}

/// SG3A-F01: a pipe whose DACL leaves this account out (another account's pipe under the collector's name,
/// while the collector is down) does not end the agent. The start check run again still passes (a console host
/// has no reader configuration; the installed agent re-reads `ReaderSid`), so the same worker retries and
/// connects once the collector serves the name; nothing reaches the squatter. The exit when the check fails
/// again is tested in `link::tests`.
#[test]
fn os_a_denied_pipe_is_retried_until_the_collector_serves_it() {
    let name = test_name();
    let squatter = fake_named(&name, |me| format!("O:{me}D:P(A;;FA;;;S-1-5-18)")).unwrap();
    let mut sup = agent(&["--supervise", "--pipe", &name])
        .stderr(Stdio::piped())
        .spawn()
        .map(Guard)
        .unwrap();
    let lines = stderr_lines(&mut sup);
    let pid_of = |l: &str| -> Option<u32> {
        l.split("worker started: PID ")
            .nth(1)
            .and_then(|r| r.split_whitespace().next())
            .and_then(|p| p.parse().ok())
    };
    let first = next_line(&lines, "worker start", |l| pid_of(l).is_some());
    let worker = PidGuard(pid_of(&first).unwrap());
    // Logged once per change of the problem's text, so once for the whole denial streak.
    next_line(&lines, "denied open", |l| {
        l.contains("denied although this account is a reader")
    });
    assert!(
        squatter.next(Duration::ZERO).is_none(),
        "nothing reached the squatter"
    );
    drop(squatter);
    let end = Instant::now() + WAIT;
    let f = loop {
        match fake_named(&name, |me| perfy_ipc::sddl::console_host(me).unwrap()) {
            Ok(f) => break f,
            Err(e) => {
                assert!(Instant::now() < end, "the name stays taken: {e}");
                std::thread::sleep(Duration::from_millis(50));
            }
        }
    };
    let hello = f.until("hello", |s| matches!(s, Seen::Hello(_)));
    assert_eq!(hello, Seen::Hello(worker.0), "the same worker connects");
    assert!(
        lines.try_iter().all(|l| pid_of(&l).is_none()),
        "no worker was restarted"
    );
    assert_eq!(sup.try_wait().unwrap(), None, "the supervisor still runs");
}

/// The agent's mitigation set (security-architecture.md §5) is on in the running worker.
#[test]
fn os_the_worker_runs_under_the_agent_mitigations() {
    let f = fake();
    let mut worker = agent(&["--worker", "--pipe", &f.name])
        .spawn()
        .map(Guard)
        .unwrap();
    f.until("hello", |s| matches!(s, Seen::Hello(_)));
    for &m in perfy_win::process::AGENT_MITIGATIONS {
        let flags = perfy_win::process::flags_of(&worker.0, m).unwrap();
        assert_eq!(flags & m.flags(), m.flags(), "{}", m.name());
    }
    worker.kill().unwrap();
    worker.wait().unwrap();
}
