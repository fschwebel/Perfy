//! In-process tests of the agent message set on a console pipe (ipc.md §7, SG2-08): handshake and settings,
//! identity from the pipe client, one agent per session, the byte budget, malformed messages, silence, the stop
//! notice, `NoAgentInSession` in `Status`, and the refusal of the agent kind by a host without an agent hub.

use super::*;
use crate::agent_hub::{AgentHub, DEFAULT_CONFIGURE};
use perfy_ipc::client::{Client, ServerCheck, open_authenticated};
use perfy_ipc::conn::{FrameConn, Incoming};
use perfy_ipc::name::test_name;
use perfy_model::identity::EntityKey;
use perfy_testkit::TestDir;
use perfy_wire::agent::{
    AgentMessage, CollectorMessage, GameMode, MAX_AGENT_PAYLOAD, PROTO_VERSION, ShutdownReason,
};
use perfy_wire::frame::MAX_REQUEST_PAYLOAD;
use perfy_wire::ui::{ClientKind, ErrorCode, Hello, Reply, Request};

const WAIT: Duration = Duration::from_secs(5);

/// A hub whose console session is this process's session (the tests' agents run here).
fn hub() -> Arc<AgentHub> {
    let mine = perfy_win::session::current_session().expect("session");
    Arc::new(AgentHub::with(
        DEFAULT_CONFIGURE,
        Box::new(move || Some(mine)),
        Box::new(|| Some(Ok(Vec::<EntityKey>::new()))),
        Box::new(|| {
            (
                perfy_win::clock::qpc_now(),
                perfy_win::clock::qpc_frequency(),
            )
        }),
    ))
}

struct Server {
    server: IpcServer,
    name: String,
    hub: Arc<AgentHub>,
    _dir: TestDir,
}

fn start(agent_limits: AgentLimits) -> Server {
    let dir = TestDir::new("agent-pipe");
    let name = test_name();
    let hub = hub();
    let server = IpcServer::start_full(
        &PipeSpec::Console(name.clone()),
        dir.path().join("perfy.db"),
        LiveRing::default(),
        Limits::default(),
        crate::logging::null(),
        Some(Arc::clone(&hub)),
        agent_limits,
    )
    .expect("server");
    Server {
        server,
        name,
        hub,
        _dir: dir,
    }
}

fn open(name: &str) -> FrameConn {
    open_authenticated(name, &ServerCheck::console_host(), WAIT)
        .expect("authentic server")
        .0
}

fn send(conn: &mut FrameConn, m: &AgentMessage) {
    conn.write_payload(&m.to_payload().unwrap(), MAX_REQUEST_PAYLOAD, WAIT)
        .unwrap();
}

fn hello(conn: &mut FrameConn) {
    send(
        conn,
        &AgentMessage::Hello {
            req_id: 1,
            hello: Hello {
                proto_version: PROTO_VERSION,
                build_id: perfy_ipc::client::build_id(),
                client_kind: ClientKind::Agent,
            },
        },
    );
}

fn receive(conn: &mut FrameConn) -> Option<CollectorMessage> {
    match conn.read_frame(Instant::now() + WAIT).unwrap() {
        Incoming::Frame(p) => Some(CollectorMessage::from_payload(&p).unwrap()),
        Incoming::TimedOut => panic!("no message in time"),
        Incoming::Closed => None,
    }
}

fn error_code(m: Option<CollectorMessage>) -> ErrorCode {
    match m {
        Some(CollectorMessage::Error(e)) => e.code,
        other => panic!("not an error: {other:?}"),
    }
}

/// A connected agent: `HelloAck` with the same request id, then `Configure`.
fn agent(name: &str) -> FrameConn {
    let mut conn = open(name);
    hello(&mut conn);
    assert!(matches!(
        receive(&mut conn),
        Some(CollectorMessage::HelloAck { req_id: 1, .. })
    ));
    assert_eq!(
        receive(&mut conn),
        Some(CollectorMessage::Configure(DEFAULT_CONFIGURE))
    );
    conn
}

fn wait_for(what: &str, f: impl Fn() -> bool) {
    let start = Instant::now();
    while !f() {
        assert!(start.elapsed() < WAIT, "{what}");
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn no_agent(name: &str) -> bool {
    let mut ui =
        Client::connect(name, &ServerCheck::console_host(), ClientKind::Cli, WAIT).unwrap();
    match ui.request(Request::Status, WAIT).unwrap() {
        Reply::Status(s) => s.no_agent_in_session,
        other => panic!("{other:?}"),
    }
}

#[test]
fn os_an_agent_is_identified_by_its_pipe_client_and_counted_in_status() {
    let s = start(AgentLimits::default());
    assert!(no_agent(&s.name));
    let mut conn = agent(&s.name);
    wait_for("registered", || s.hub.connected() == 1);
    let me = s.hub.active_identity().unwrap();
    assert_eq!(me.pid, std::process::id());
    assert_eq!(me.sid, perfy_win::token::process_user_sid().unwrap());
    assert!(!no_agent(&s.name));
    send(&mut conn, &AgentMessage::GameMode(GameMode::On));
    wait_for("game mode applied", || {
        s.hub.session_values().and_then(|v| v.game_mode) == Some(GameMode::On)
    });
    // Settings changes reach the agent.
    let off = perfy_wire::agent::Configure {
        gpu: false,
        ..DEFAULT_CONFIGURE
    };
    s.hub.set_configure(off);
    assert_eq!(receive(&mut conn), Some(CollectorMessage::Configure(off)));
    drop(conn);
    wait_for("unregistered", || s.hub.connected() == 0);
    assert!(no_agent(&s.name));
    s.server.stop();
}

#[test]
fn os_a_second_agent_of_the_session_is_refused() {
    let s = start(AgentLimits::default());
    let _first = agent(&s.name);
    let mut second = open(&s.name);
    hello(&mut second);
    assert_eq!(error_code(receive(&mut second)), ErrorCode::QuotaExceeded);
    assert_eq!(receive(&mut second), None);
    s.server.stop();
}

#[test]
fn os_a_wrong_protocol_version_is_refused() {
    let s = start(AgentLimits::default());
    let mut conn = open(&s.name);
    send(
        &mut conn,
        &AgentMessage::Hello {
            req_id: 1,
            hello: Hello {
                proto_version: PROTO_VERSION + 1,
                build_id: perfy_ipc::client::build_id(),
                client_kind: ClientKind::Agent,
            },
        },
    );
    assert_eq!(error_code(receive(&mut conn)), ErrorCode::ProtocolMismatch);
    s.server.stop();
}

/// M8.18, X3D-PLACEMENT, items 395, 406 and 466: an agent of an earlier protocol (1: the foreground as an image name
/// only; 2: no `GameListed`; 4: no `GameBar`; 5: no `ForegroundRefresh`; 6: no `ForegroundDisplay`) is refused with a
/// reply that names both versions, and is not registered.
#[test]
fn os_an_earlier_protocol_agent_is_refused_with_a_clear_status() {
    assert_eq!(PROTO_VERSION, 7);
    let s = start(AgentLimits::default());
    let mut conn = open(&s.name);
    send(
        &mut conn,
        &AgentMessage::Hello {
            req_id: 1,
            hello: Hello {
                proto_version: 6,
                build_id: perfy_ipc::client::build_id(),
                client_kind: ClientKind::Agent,
            },
        },
    );
    match receive(&mut conn) {
        Some(CollectorMessage::Error(e)) => {
            assert_eq!(e.code, ErrorCode::ProtocolMismatch);
            assert!(
                e.detail.starts_with("agent protocol 6 (build ")
                    && e.detail.contains("this collector speaks agent protocol 7"),
                "{}",
                e.detail
            );
        }
        other => panic!("not an error: {other:?}"),
    }
    assert_eq!(s.hub.connected(), 0, "not registered");
    s.server.stop();
}

#[test]
fn os_an_agent_above_its_byte_budget_is_disconnected() {
    let s = start(AgentLimits {
        bytes_per_s: 64,
        ..AgentLimits::default()
    });
    let mut conn = agent(&s.name);
    for _ in 0..40 {
        if conn
            .write_payload(
                &AgentMessage::Heartbeat.to_payload().unwrap(),
                MAX_AGENT_PAYLOAD,
                WAIT,
            )
            .is_err()
        {
            break;
        }
    }
    assert_eq!(error_code(receive(&mut conn)), ErrorCode::QuotaExceeded);
    wait_for("unregistered", || s.hub.connected() == 0);
    s.server.stop();
}

#[test]
fn os_a_malformed_message_or_a_second_hello_closes_the_connection() {
    let s = start(AgentLimits::default());
    let mut conn = agent(&s.name);
    conn.write_payload(&[0x7E], MAX_REQUEST_PAYLOAD, WAIT)
        .unwrap();
    assert_eq!(error_code(receive(&mut conn)), ErrorCode::Malformed);
    wait_for("unregistered", || s.hub.connected() == 0);
    let mut conn = agent(&s.name);
    hello(&mut conn);
    assert_eq!(error_code(receive(&mut conn)), ErrorCode::BadRequest);
    s.server.stop();
}

#[test]
fn os_a_silent_agent_is_disconnected() {
    let s = start(AgentLimits {
        silence_timeout: Duration::from_millis(300),
        ..AgentLimits::default()
    });
    let mut conn = agent(&s.name);
    assert_eq!(error_code(receive(&mut conn)), ErrorCode::Timeout);
    s.server.stop();
}

/// #88 (DEC-184, plan review §3.1): while recording is stopped an agent's `Hello` is answered with
/// `Shutdown{RecordingStopped}` in place of the `HelloAck`, and the agent is not registered.
#[test]
fn os_an_agent_is_sent_away_while_recording_is_stopped() {
    let s = start(AgentLimits::default());
    s.hub.set_recording_stopped(true);
    let mut conn = open(&s.name);
    hello(&mut conn);
    assert_eq!(
        (receive(&mut conn), receive(&mut conn), s.hub.connected()),
        (
            Some(CollectorMessage::Shutdown(ShutdownReason::RecordingStopped)),
            None,
            0
        )
    );
    s.server.stop();
}

/// #88: a connected agent is sent `Shutdown{RecordingStopped}` when recording stops, and leaves the hub.
#[test]
fn os_a_connected_agent_is_sent_away_when_recording_stops() {
    let s = start(AgentLimits::default());
    let mut conn = agent(&s.name);
    wait_for("registered", || s.hub.connected() == 1);
    s.hub.set_recording_stopped(true);
    assert_eq!(
        receive(&mut conn),
        Some(CollectorMessage::Shutdown(ShutdownReason::RecordingStopped))
    );
    wait_for("unregistered", || s.hub.connected() == 0);
    s.server.stop();
}

#[test]
fn os_the_stop_tells_the_agent_to_reconnect_later() {
    let s = start(AgentLimits::default());
    let mut conn = agent(&s.name);
    let stopper = std::thread::spawn(move || s.server.stop());
    assert_eq!(
        receive(&mut conn),
        Some(CollectorMessage::Shutdown(ShutdownReason::Stop))
    );
    stopper.join().unwrap();
}

/// The service's UI pipe refuses the agent kind and its agent pipe every other kind (ipc.md §7.1).
#[test]
fn os_the_ui_and_agent_roles_accept_only_their_kinds() {
    let dir = TestDir::new("agent-roles");
    let ui_name = test_name();
    let ui = IpcServer::start_role(
        &ui_name,
        PipeRole::Ui,
        dir.path().join("perfy.db"),
        Some(hub()),
    )
    .unwrap();
    let mut conn = open(&ui_name);
    hello(&mut conn);
    assert_eq!(
        error_code(receive(&mut conn)),
        ErrorCode::ClientKindNotAllowed
    );
    ui.stop();
    let agent_name = test_name();
    let agents = IpcServer::start_role(
        &agent_name,
        PipeRole::Agent,
        dir.path().join("perfy.db"),
        Some(hub()),
    )
    .unwrap();
    let refused = Client::connect(
        &agent_name,
        &ServerCheck::console_host(),
        ClientKind::Ui,
        WAIT,
    )
    .err()
    .expect("refused");
    assert!(
        matches!(&refused, perfy_ipc::client::ClientError::Server(e) if e.code == ErrorCode::ClientKindNotAllowed),
        "{refused}"
    );
    let _agent = agent(&agent_name);
    agents.stop();
}

#[test]
fn os_a_host_without_agent_hub_refuses_the_agent_kind() {
    let dir = TestDir::new("agent-none");
    let name = test_name();
    let server = IpcServer::start(
        &name,
        dir.path().join("perfy.db"),
        LiveRing::default(),
        Limits::default(),
        crate::logging::null(),
    )
    .unwrap();
    let mut conn = open(&name);
    hello(&mut conn);
    assert_eq!(
        error_code(receive(&mut conn)),
        ErrorCode::ClientKindNotAllowed
    );
    server.stop();
}

/// SG2-08, ipc.md §7.1: the service's agent pipe has exactly the UI pipe's descriptor (owner `NT SERVICE\Perfy`,
/// client rights for SYSTEM, Administrators and each reader), so a non-reader is denied on it as on the UI pipe
/// (the restricted-token tests of `perfy-ipc` `tests/dacl.rs` and `tests/ipc_security.rs`).
#[test]
fn the_service_agent_pipe_has_the_ui_pipe_descriptor() {
    let readers = vec!["S-1-5-21-1-2-3-1001".to_owned()];
    let spec = PipeSpec::Service {
        readers: readers.clone(),
    };
    assert_eq!(spec.agent_name(), Some(perfy_ipc::name::AGENT_PIPE));
    let (ui, sddl) = spec.resolve(perfy_ipc::sddl::PERFY_SERVICE).unwrap();
    assert_eq!(ui, perfy_ipc::name::UI_PIPE);
    assert_eq!(
        sddl,
        perfy_ipc::sddl::ui_pipe(perfy_ipc::sddl::PERFY_SERVICE, &["S-1-5-21-1-2-3-1001"]).unwrap()
    );
    assert_eq!(
        PipeSpec::Console("perfy-dev-1-0123abcd".to_owned()).agent_name(),
        None
    );
}

/// Item 255 (BC-2975): a connected agent's session makes no loop turn while nothing happens (before: about 30 over
/// 1.5 s, a read with a 50 ms deadline), and a settings change wakes it at once.
#[test]
fn os_an_idle_agent_session_does_not_wake_and_a_settings_change_wakes_it() {
    let s = start(AgentLimits::default());
    let mut conn = agent(&s.name);
    wait_for("registered", || s.hub.connected() == 1);
    let turns = || {
        s.server
            .ctx
            .session_turns
            .load(std::sync::atomic::Ordering::SeqCst)
    };
    let before = super::tests::settled(turns);
    std::thread::sleep(Duration::from_millis(1500));
    assert_eq!(turns(), before, "no turn while idle");
    let off = perfy_wire::agent::Configure {
        gpu: false,
        ..DEFAULT_CONFIGURE
    };
    s.hub.set_configure(off);
    assert_eq!(receive(&mut conn), Some(CollectorMessage::Configure(off)));
    assert!(turns() > before);
    s.server.stop();
}
