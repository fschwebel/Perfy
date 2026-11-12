//! The pipe client (ipc.md §4): opens with identification-level SQOS, authenticates the server before
//! writing any byte (owner SID, and the server PID: a known PID, or in production the PID of the running service
//! from `QueryServiceStatusEx`), then sends `Hello`.
//!
//! Requests are answered in order on one connection; subscription pushes that arrive while a reply is
//! awaited are queued for [`Client::next_push`].

use crate::conn::{ConnError, FrameConn, Incoming};
use perfy_win::pipe::Pipe;
use perfy_wire::codec::DecodeError;
use perfy_wire::frame::{MAX_REQUEST_PAYLOAD, MAX_RESPONSE_PAYLOAD};
use perfy_wire::ui::{
    BuildId, ClientKind, ClientMessage, ErrorCode, ErrorReply, Hello, HelloAck, PROTO_VERSION,
    Push, Reply, Request, ServerMessage,
};
use std::collections::VecDeque;
use std::fmt;
use std::time::{Duration, Instant};

/// Who the server must be.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ExpectedOwner {
    /// The current process's user (console-host pipes, ipc.md §5).
    CurrentUser,
    /// A fixed SID: `NT SERVICE\Perfy` for the UI and agent pipes, SYSTEM for the broker pipe.
    Sid(String),
}

/// Which process must serve the pipe.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ServerPid {
    /// Any process (console-host pipes have no service to compare with).
    Any,
    /// This process id (tests pass the console host's child PID).
    Is(u32),
    /// The process of the running service of this name (`QueryServiceStatusEx`), read after the pipe was
    /// opened; a stopped or missing service fails the check.
    Service(String),
}

/// The name of the collector service.
pub const SERVICE_PERFY: &str = "Perfy";
/// The name of the broker service.
pub const SERVICE_BROKER: &str = "PerfyBroker";

/// The server checks of §4: owner SID and server PID.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServerCheck {
    pub owner: ExpectedOwner,
    pub pid: ServerPid,
}

impl ServerCheck {
    /// The check of a console-host pipe: owned by the current user, any PID.
    pub fn console_host() -> ServerCheck {
        ServerCheck {
            owner: ExpectedOwner::CurrentUser,
            pid: ServerPid::Any,
        }
    }

    /// The check of the installed service's UI and agent pipes (`Perfy.Ui.v1`, `Perfy.Agent.v1`): owned by
    /// `NT SERVICE\Perfy` and served by the process of the running service `Perfy`.
    pub fn collector_service() -> ServerCheck {
        ServerCheck {
            owner: ExpectedOwner::Sid(crate::sddl::PERFY_SERVICE.to_owned()),
            pid: ServerPid::Service(SERVICE_PERFY.to_owned()),
        }
    }

    /// The check of the broker pipe (`Perfy.Broker.v1`): owned by SYSTEM and served by the process of the
    /// running service `PerfyBroker`.
    pub fn broker_service() -> ServerCheck {
        ServerCheck {
            owner: ExpectedOwner::Sid(crate::sddl::SYSTEM.to_owned()),
            pid: ServerPid::Service(SERVICE_BROKER.to_owned()),
        }
    }
}

/// Finds the process id of a running service by name: `Ok(None)` when it is stopped or missing.
pub type ServiceLookup<'a> = dyn Fn(&str) -> Result<Option<u32>, String> + 'a;

/// The SCM's answer (`perfy_win::scm::service_process_id`).
pub fn scm_lookup(name: &str) -> Result<Option<u32>, String> {
    perfy_win::scm::service_process_id(name).map_err(|e| e.to_string())
}

/// A client failure.
#[derive(Debug, Clone, PartialEq)]
pub enum ClientError {
    Os(perfy_win::Error),
    /// The server failed authentication; nothing was sent.
    NotAuthenticated(String),
    Conn(ConnError),
    /// No answer before the deadline.
    Timeout,
    /// The server closed the connection.
    Closed,
    /// A server message did not decode.
    Decode(DecodeError),
    /// The server answered with `Error`.
    Server(ErrorReply),
    /// A well-formed answer that does not fit the request.
    Unexpected(String),
}

impl fmt::Display for ClientError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ClientError::Os(e) => write!(f, "{e}"),
            ClientError::NotAuthenticated(why) => {
                write!(
                    f,
                    "the pipe server is not authentic ({why}); nothing was sent"
                )
            }
            ClientError::Conn(e) => write!(f, "{e}"),
            ClientError::Timeout => f.write_str("the server did not answer in time"),
            ClientError::Closed => f.write_str("the server closed the connection"),
            ClientError::Decode(e) => write!(f, "malformed server message: {e}"),
            ClientError::Server(e) => {
                write!(
                    f,
                    "{}: {}",
                    refusal_text(e.code),
                    perfy_model::sanitize::text(&e.detail, perfy_model::sanitize::MAX_DETAIL)
                )
            }
            ClientError::Unexpected(what) => write!(f, "unexpected answer: {what}"),
        }
    }
}

/// H3-04 (BC-1057): what a refusal of the service means, in words a user can act on; the page shows it with the
/// service's detail after it ("the service did not accept this request: compare windows lie between 2000 and
/// 2200 UTC"). Never the protocol's code name.
pub fn refusal_text(code: ErrorCode) -> &'static str {
    match code {
        ErrorCode::ProtocolMismatch => "this program and the service are different versions",
        ErrorCode::ClientKindNotAllowed => {
            "this program may not use this connection of the service"
        }
        ErrorCode::HelloRequired => "the request came before the connection was set up",
        ErrorCode::Malformed => "the service could not read the request",
        ErrorCode::TooLarge => "too much data for one view; choose a shorter range",
        ErrorCode::BadRequest => "the service did not accept this request",
        ErrorCode::UnknownSeries => {
            "the service does not know this series (the sensors may have changed)"
        }
        ErrorCode::QuotaExceeded => "too many requests from this account; try again later",
        ErrorCode::Timeout => "the service took too long to answer; try again later",
        ErrorCode::Cancelled => "the request was cancelled",
        ErrorCode::Unavailable => "the service cannot answer now",
        ErrorCode::Internal => "the service could not answer",
        ErrorCode::NotAllowed => "only the account set up to use Perfy may change this",
    }
}

impl std::error::Error for ClientError {}

impl From<ConnError> for ClientError {
    fn from(e: ConnError) -> Self {
        ClientError::Conn(e)
    }
}

/// Checks the server end of an open pipe; returns the server's PID. Writes nothing.
pub fn authenticate(pipe: &Pipe, check: &ServerCheck) -> Result<u32, ClientError> {
    authenticate_with(pipe, check, &scm_lookup)
}

/// [`authenticate`] with the service PID found by `lookup` (tests pass a fake SCM).
pub fn authenticate_with(
    pipe: &Pipe,
    check: &ServerCheck,
    lookup: &ServiceLookup<'_>,
) -> Result<u32, ClientError> {
    let owner = pipe
        .owner_sid()
        .map_err(|e| ClientError::NotAuthenticated(format!("owner unreadable: {e}")))?;
    let expected = match &check.owner {
        ExpectedOwner::CurrentUser => {
            perfy_win::token::process_user_sid().map_err(ClientError::Os)?
        }
        ExpectedOwner::Sid(sid) => sid.clone(),
    };
    if owner != expected {
        return Err(ClientError::NotAuthenticated(format!(
            "owner {owner}, expected {expected}"
        )));
    }
    let pid = pipe
        .server_process_id()
        .map_err(|e| ClientError::NotAuthenticated(format!("server PID unreadable: {e}")))?;
    let expected = match &check.pid {
        ServerPid::Any => return Ok(pid),
        ServerPid::Is(expected) => *expected,
        ServerPid::Service(name) => match lookup(name) {
            Ok(Some(expected)) => expected,
            Ok(None) => {
                return Err(ClientError::NotAuthenticated(format!(
                    "the service {name} is not running"
                )));
            }
            Err(e) => {
                return Err(ClientError::NotAuthenticated(format!(
                    "the process of service {name} is unknown: {e}"
                )));
            }
        },
    };
    if pid != expected {
        return Err(ClientError::NotAuthenticated(format!(
            "server PID {pid}, expected {expected}"
        )));
    }
    Ok(pid)
}

/// Opens `name` and authenticates its server; nothing is written. Returns the framed connection and the
/// server PID.
pub fn open_authenticated(
    name: &str,
    check: &ServerCheck,
    timeout: Duration,
) -> Result<(FrameConn, u32), ClientError> {
    open_authenticated_with(name, check, timeout, &scm_lookup)
}

/// [`open_authenticated`] with the service PID found by `lookup`.
pub fn open_authenticated_with(
    name: &str,
    check: &ServerCheck,
    timeout: Duration,
    lookup: &ServiceLookup<'_>,
) -> Result<(FrameConn, u32), ClientError> {
    let pipe = Pipe::open_client(name, timeout).map_err(ClientError::Os)?;
    let pid = authenticate_with(&pipe, check, lookup)?;
    Ok((FrameConn::new(pipe, MAX_RESPONSE_PAYLOAD), pid))
}

/// The build id of this build ([`crate::BUILD_ID`]).
// DEC-136: `BUILD_ID` is a constant checked at compile time (`perfy_model::build`: digits and dots, then 7 to 40
// hexadecimal digits, at most 64 characters), so `new` cannot refuse it; the test below checks it.
#[allow(clippy::expect_used)]
pub fn build_id() -> BuildId {
    BuildId::new(crate::BUILD_ID).expect("the workspace version is a valid build id")
}

/// The `Hello` of this build.
pub fn hello(kind: ClientKind) -> Hello {
    Hello {
        proto_version: PROTO_VERSION,
        build_id: build_id(),
        client_kind: kind,
    }
}

/// An authenticated connection after an accepted `Hello`.
pub struct Client {
    conn: FrameConn,
    next_req: u64,
    pushes: VecDeque<(u64, Push)>,
    /// Requests whose wait timed out, newest last, at most [`MAX_ABANDONED`]: their late reply or error is
    /// skipped by a later request, so the connection stays usable after a time-out.
    abandoned: VecDeque<u64>,
    server_pid: u32,
    ack: HelloAck,
}

/// Timed-out requests whose late answer is skipped; an answer to an older one is `Unexpected` again.
pub const MAX_ABANDONED: usize = 16;

impl Client {
    /// Opens, authenticates and sends this build's `Hello` as `kind`.
    pub fn connect(
        name: &str,
        check: &ServerCheck,
        kind: ClientKind,
        timeout: Duration,
    ) -> Result<Client, ClientError> {
        Client::connect_with(name, check, hello(kind), timeout)
    }

    /// Like [`Client::connect`] with an explicit `Hello` (tests send mismatching ones).
    pub fn connect_with(
        name: &str,
        check: &ServerCheck,
        hello: Hello,
        timeout: Duration,
    ) -> Result<Client, ClientError> {
        let (conn, server_pid) = open_authenticated(name, check, timeout)?;
        let mut client = Client {
            conn,
            next_req: 1,
            pushes: VecDeque::new(),
            abandoned: VecDeque::new(),
            server_pid,
            ack: HelloAck {
                proto_version: 0,
                build_id: hello.build_id.clone(),
            },
        };
        match client.request(Request::Hello(hello), timeout)? {
            Reply::HelloAck(ack) => {
                client.ack = ack;
                Ok(client)
            }
            other => Err(ClientError::Unexpected(format!("{other:?} to Hello"))),
        }
    }

    pub fn server_pid(&self) -> u32 {
        self.server_pid
    }

    pub fn hello_ack(&self) -> &HelloAck {
        &self.ack
    }

    /// Sends `request` and waits for its reply; an `Error` for it (or for the connection) is returned as
    /// [`ClientError::Server`]. After a [`ClientError::Timeout`] the connection can be used again: the late
    /// reply or error of the timed-out request is skipped by the next request or [`Client::next_push`] (matched
    /// by its `req_id`).
    pub fn request(&mut self, request: Request, timeout: Duration) -> Result<Reply, ClientError> {
        let req_id = self.next_req;
        let answer = self.request_once(request, timeout);
        if matches!(answer, Err(ClientError::Timeout)) {
            if self.abandoned.len() >= MAX_ABANDONED {
                self.abandoned.pop_front();
            }
            self.abandoned.push_back(req_id);
        }
        answer
    }

    /// Whether `id` is a timed-out request (forgotten once its answer is skipped).
    fn skip_abandoned(&mut self, id: u64) -> bool {
        match self.abandoned.iter().position(|a| *a == id) {
            Some(i) => {
                self.abandoned.remove(i);
                true
            }
            None => false,
        }
    }

    fn request_once(&mut self, request: Request, timeout: Duration) -> Result<Reply, ClientError> {
        let req_id = self.next_req;
        self.next_req = self.next_req.wrapping_add(1);
        let payload = ClientMessage { req_id, request }
            .to_payload()
            .map_err(|e| ClientError::Unexpected(format!("request not encodable: {e}")))?;
        self.conn
            .write_payload(&payload, MAX_REQUEST_PAYLOAD, timeout)?;
        let deadline = Instant::now() + timeout;
        loop {
            match self.receive(deadline)? {
                ServerMessage::Reply { req_id: id, reply } if id == req_id => return Ok(reply),
                ServerMessage::Reply { req_id: id, .. } if self.skip_abandoned(id) => {}
                ServerMessage::Error(e) if e.req_id.is_some_and(|id| self.skip_abandoned(id)) => {}
                ServerMessage::Reply { req_id: id, .. } => {
                    return Err(ClientError::Unexpected(format!(
                        "reply to request {id} while waiting for {req_id}"
                    )));
                }
                ServerMessage::Error(e) if e.req_id.is_none_or(|id| id == req_id) => {
                    return Err(ClientError::Server(e));
                }
                ServerMessage::Error(e) => {
                    return Err(ClientError::Unexpected(format!(
                        "error for another request: {e:?}"
                    )));
                }
                ServerMessage::Push { sub_id, push } => self.pushes.push_back((sub_id, push)),
            }
        }
    }

    /// The next subscription push, waiting up to `timeout`; `None` if none arrived. The late answer of a
    /// timed-out request is skipped here too (R2-F06), as in [`Client::request`].
    pub fn next_push(&mut self, timeout: Duration) -> Result<Option<(u64, Push)>, ClientError> {
        if let Some(p) = self.pushes.pop_front() {
            return Ok(Some(p));
        }
        let deadline = Instant::now() + timeout;
        loop {
            match self.receive(deadline) {
                Ok(ServerMessage::Push { sub_id, push }) => return Ok(Some((sub_id, push))),
                Ok(ServerMessage::Reply { req_id, .. }) if self.skip_abandoned(req_id) => {}
                Ok(ServerMessage::Error(e))
                    if e.req_id.is_some_and(|id| self.skip_abandoned(id)) => {}
                Ok(ServerMessage::Error(e)) => return Err(ClientError::Server(e)),
                Ok(other) => {
                    return Err(ClientError::Unexpected(format!(
                        "{other:?} without a request"
                    )));
                }
                Err(ClientError::Timeout) => return Ok(None),
                Err(e) => return Err(e),
            }
        }
    }

    fn receive(&mut self, deadline: Instant) -> Result<ServerMessage, ClientError> {
        match self.conn.read_frame(deadline)? {
            Incoming::Frame(payload) => {
                ServerMessage::from_payload(&payload).map_err(ClientError::Decode)
            }
            Incoming::TimedOut => Err(ClientError::Timeout),
            Incoming::Closed => Err(ClientError::Closed),
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use crate::name::test_name;
    use crate::sddl::{SYSTEM, console_host};
    use crate::server::{Connection, Handler, Listener, ListenerConfig};
    use perfy_win::token::process_user_sid;
    use std::sync::{Arc, Mutex};

    /// A server that records the bytes it receives and answers nothing.
    fn recording() -> (Handler, Arc<Mutex<Vec<usize>>>) {
        let seen = Arc::new(Mutex::new(Vec::new()));
        let s = Arc::clone(&seen);
        let handler: Handler = Arc::new(move |mut c: Connection| {
            let deadline = Instant::now() + Duration::from_secs(3);
            let got = match c.conn.read_frame(deadline) {
                Ok(Incoming::Frame(p)) => p.len() + 4,
                _ => 0,
            };
            s.lock().unwrap().push(got);
        });
        (handler, seen)
    }

    /// No connection delivered a byte. A client that leaves before the server's connect call completes is
    /// never handed to a connection thread (`ERROR_NO_DATA`), so the list may be empty.
    fn assert_nothing_received(seen: &Mutex<Vec<usize>>) {
        let seen = seen.lock().unwrap();
        assert!(seen.len() <= 1 && seen.iter().all(|&n| n == 0), "{seen:?}");
    }

    fn listener(name: &str, handler: Handler) -> Listener {
        let sddl = console_host(&process_user_sid().unwrap()).unwrap();
        Listener::start(ListenerConfig::new(name, sddl), handler).unwrap()
    }

    /// H3-04 (BC-1057): a refusal reads as a sentence and the service's detail, never as the protocol's code name
    /// ("server error BadRequest: ...").
    #[test]
    fn a_refusal_is_worded_without_the_code_name() {
        for code in ErrorCode::ALL {
            let text = ClientError::Server(ErrorReply {
                req_id: Some(1),
                code: *code,
                detail: "compare windows lie between 2000 and 2200 UTC".to_owned(),
            })
            .to_string();
            assert!(
                !text.contains("server error")
                    && !text.contains(&format!("{code:?}"))
                    && text.ends_with(": compare windows lie between 2000 and 2200 UTC"),
                "{text}"
            );
        }
    }

    /// ipc.md §4: a server whose owner is not the expected one is refused before any byte is written.
    #[test]
    fn the_build_id_is_valid() {
        assert_eq!(build_id().as_str(), crate::BUILD_ID);
    }

    #[test]
    fn os_a_server_with_another_owner_gets_nothing() {
        let name = test_name();
        let (handler, seen) = recording();
        let server = listener(&name, handler);
        let check = ServerCheck {
            owner: ExpectedOwner::Sid(SYSTEM.to_owned()),
            pid: ServerPid::Any,
        };
        let e = Client::connect(&name, &check, ClientKind::Cli, Duration::from_secs(3))
            .err()
            .unwrap();
        assert!(
            matches!(e, ClientError::NotAuthenticated(ref w) if w.contains("expected S-1-5-18")),
            "{e}"
        );
        server.stop();
        assert_nothing_received(&seen);
    }

    #[test]
    fn os_a_server_with_another_pid_gets_nothing() {
        let name = test_name();
        let (handler, seen) = recording();
        let server = listener(&name, handler);
        let check = ServerCheck {
            owner: ExpectedOwner::CurrentUser,
            pid: ServerPid::Is(std::process::id().wrapping_add(1)),
        };
        let e = Client::connect(&name, &check, ClientKind::Cli, Duration::from_secs(3))
            .err()
            .unwrap();
        assert!(
            matches!(e, ClientError::NotAuthenticated(ref w) if w.contains("server PID")),
            "{e}"
        );
        server.stop();
        assert_nothing_received(&seen);
    }

    /// A late answer to a request whose wait timed out is skipped by a later request, so a client keeps its
    /// pipe after a time-out: the server answers request 2 (a reply) and request 3 (an error) 300 ms late each,
    /// after the client gave up at 100 ms, then request 4 at once.
    #[test]
    fn os_a_late_reply_to_a_timed_out_request_is_skipped() {
        let name = test_name();
        let handler: Handler = Arc::new(move |mut c: Connection| {
            let deadline = || Instant::now() + Duration::from_secs(5);
            let send = |c: &mut Connection, m: ServerMessage| {
                let payload = m.to_payload().unwrap();
                c.conn
                    .write_payload(
                        &payload,
                        perfy_wire::frame::MAX_RESPONSE_PAYLOAD,
                        Duration::from_secs(5),
                    )
                    .unwrap();
            };
            for want in 1..=4u64 {
                let Ok(Incoming::Frame(p)) = c.conn.read_frame(deadline()) else {
                    return;
                };
                let m = ClientMessage::from_payload(&p).unwrap();
                assert_eq!(m.req_id, want);
                let answer = match want {
                    1 => ServerMessage::Reply {
                        req_id: 1,
                        reply: Reply::HelloAck(HelloAck {
                            proto_version: perfy_wire::ui::PROTO_VERSION,
                            build_id: build_id(),
                        }),
                    },
                    2 => ServerMessage::Reply {
                        req_id: 2,
                        reply: Reply::Ack,
                    },
                    3 => ServerMessage::Error(perfy_wire::ui::ErrorReply {
                        req_id: Some(3),
                        code: perfy_wire::ui::ErrorCode::Timeout,
                        detail: "the query timed out".to_owned(),
                    }),
                    _ => ServerMessage::Reply {
                        req_id: 4,
                        reply: Reply::Ack,
                    },
                };
                if want == 2 || want == 3 {
                    std::thread::sleep(Duration::from_millis(300));
                }
                send(&mut c, answer);
            }
            std::thread::sleep(Duration::from_secs(1));
        });
        let server = listener(&name, handler);
        let check = ServerCheck {
            owner: ExpectedOwner::CurrentUser,
            pid: ServerPid::Is(std::process::id()),
        };
        let mut client =
            Client::connect(&name, &check, ClientKind::Cli, Duration::from_secs(5)).unwrap();
        let late = Duration::from_millis(100);
        let answers = [
            client.request(Request::Status, late),
            client.request(Request::Status, late),
            client.request(Request::Status, Duration::from_secs(5)),
        ];
        server.stop();
        assert_eq!(
            answers,
            [
                Err(ClientError::Timeout),
                Err(ClientError::Timeout),
                Ok(Reply::Ack)
            ]
        );
    }

    /// R2-F06 (BC-791): the late answers of timed-out requests are skipped by `next_push` too, so a client that
    /// gave up on requests 2 (a reply) and 3 (an error) and then waits for pushes gets the push, not
    /// `Unexpected`.
    #[test]
    fn os_a_late_answer_is_skipped_while_waiting_for_a_push() {
        let name = test_name();
        let handler: Handler = Arc::new(move |mut c: Connection| {
            let deadline = || Instant::now() + Duration::from_secs(5);
            let send = |c: &mut Connection, m: ServerMessage| {
                let payload = m.to_payload().unwrap();
                c.conn
                    .write_payload(
                        &payload,
                        perfy_wire::frame::MAX_RESPONSE_PAYLOAD,
                        Duration::from_secs(5),
                    )
                    .unwrap();
            };
            for want in 1..=3u64 {
                let Ok(Incoming::Frame(p)) = c.conn.read_frame(deadline()) else {
                    return;
                };
                let m = ClientMessage::from_payload(&p).unwrap();
                assert_eq!(m.req_id, want);
                let answer = match want {
                    1 => ServerMessage::Reply {
                        req_id: 1,
                        reply: Reply::HelloAck(HelloAck {
                            proto_version: perfy_wire::ui::PROTO_VERSION,
                            build_id: build_id(),
                        }),
                    },
                    2 => ServerMessage::Reply {
                        req_id: 2,
                        reply: Reply::Ack,
                    },
                    _ => ServerMessage::Error(perfy_wire::ui::ErrorReply {
                        req_id: Some(3),
                        code: perfy_wire::ui::ErrorCode::Timeout,
                        detail: "the query timed out".to_owned(),
                    }),
                };
                if want > 1 {
                    std::thread::sleep(Duration::from_millis(300));
                }
                send(&mut c, answer);
            }
            send(
                &mut c,
                ServerMessage::Push {
                    sub_id: 7,
                    push: Push::Lagged { dropped: 1 },
                },
            );
            std::thread::sleep(Duration::from_secs(1));
        });
        let server = listener(&name, handler);
        let check = ServerCheck {
            owner: ExpectedOwner::CurrentUser,
            pid: ServerPid::Is(std::process::id()),
        };
        let mut client =
            Client::connect(&name, &check, ClientKind::Cli, Duration::from_secs(5)).unwrap();
        let late = Duration::from_millis(100);
        let timed_out = [
            client.request(Request::Status, late),
            client.request(Request::Status, late),
        ];
        let push = client.next_push(Duration::from_secs(5));
        server.stop();
        assert_eq!(
            (timed_out, push),
            (
                [Err(ClientError::Timeout), Err(ClientError::Timeout)],
                Ok(Some((7, Push::Lagged { dropped: 1 })))
            )
        );
    }

    #[test]
    fn os_an_authentic_server_receives_the_hello() {
        let name = test_name();
        let (handler, seen) = recording();
        let server = listener(&name, handler);
        let check = ServerCheck {
            owner: ExpectedOwner::CurrentUser,
            pid: ServerPid::Is(std::process::id()),
        };
        let e = Client::connect(&name, &check, ClientKind::Cli, Duration::from_secs(3))
            .err()
            .unwrap();
        assert_eq!(
            e,
            ClientError::Closed,
            "the recording server answers nothing"
        );
        server.stop();
        let expected = ClientMessage {
            req_id: 1,
            request: Request::Hello(hello(ClientKind::Cli)),
        }
        .to_payload()
        .unwrap()
        .len()
            + 4;
        assert_eq!(*seen.lock().unwrap(), vec![expected]);
    }

    /// ipc.md §4 rule 3 with a fake SCM: the server PID must be the running service's; a service whose
    /// process is another one, a stopped service and an unreadable status all fail before any byte is written.
    #[test]
    fn os_the_service_pid_check_uses_the_running_service_process() {
        let name = test_name();
        let (handler, seen) = recording();
        let server = listener(&name, handler);
        let check = ServerCheck {
            owner: ExpectedOwner::CurrentUser,
            pid: ServerPid::Service("PerfyFake".to_owned()),
        };
        let me = std::process::id();
        let wait = Duration::from_secs(3);
        let (_conn, pid) = open_authenticated_with(&name, &check, wait, &|n: &str| {
            assert_eq!(n, "PerfyFake");
            Ok(Some(me))
        })
        .unwrap();
        assert_eq!(pid, me);
        let cases: [(&ServiceLookup<'_>, &str); 3] = [
            (&|_: &str| Ok(Some(me.wrapping_add(4))), "server PID"),
            (&|_: &str| Ok(None), "the service PerfyFake is not running"),
            (
                &|_: &str| Err("access denied".to_owned()),
                "the process of service PerfyFake is unknown: access denied",
            ),
        ];
        for (lookup, why) in cases {
            let e = open_authenticated_with(&name, &check, wait, lookup)
                .err()
                .unwrap();
            assert!(
                matches!(e, ClientError::NotAuthenticated(ref w) if w.contains(why)),
                "{e}"
            );
        }
        server.stop();
        assert!(
            seen.lock().unwrap().iter().all(|&n| n == 0),
            "nothing was written"
        );
    }

    /// The production checks name the service SIDs and services of ipc.md §4; with the real SCM and no Perfy
    /// service installed, a squatter owning the name is refused.
    #[test]
    fn os_production_checks_expect_the_service_sids_and_processes() {
        let ui = ServerCheck::collector_service();
        assert_eq!(
            ui.owner,
            ExpectedOwner::Sid(crate::sddl::PERFY_SERVICE.to_owned())
        );
        assert_eq!(ui.pid, ServerPid::Service("Perfy".to_owned()));
        let broker = ServerCheck::broker_service();
        assert_eq!(broker.owner, ExpectedOwner::Sid(SYSTEM.to_owned()));
        assert_eq!(broker.pid, ServerPid::Service("PerfyBroker".to_owned()));
        if scm_lookup(SERVICE_PERFY).unwrap().is_none() {
            let name = test_name();
            let (handler, seen) = recording();
            let server = listener(&name, handler);
            let squatted = ServerCheck {
                owner: ExpectedOwner::CurrentUser,
                ..ServerCheck::collector_service()
            };
            let e = open_authenticated(&name, &squatted, Duration::from_secs(3))
                .err()
                .unwrap();
            assert!(
                matches!(e, ClientError::NotAuthenticated(ref w) if w.contains("is not running")),
                "{e}"
            );
            server.stop();
            assert_nothing_received(&seen);
        }
    }
}
