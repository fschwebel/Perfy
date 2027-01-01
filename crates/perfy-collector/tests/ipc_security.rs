//! Protocol and security tests of the UI pipe against the console host as a child process (testing.md §7-§8,
//! ipc.md §2.3, §3, §6.2, §10; threat model TM-24 to TM-26, TM-31): version mismatch, Hello rules, oversize
//! and malformed frames, a silent client, the per-caller quota, squat-before-start, a squatter taking the
//! instances of a running host, 1000-connect churn against a looping squatter, and restricted-token clients.
//!
//! Non-elevated only: the "other account" is the test's own token with its user and INTERACTIVE SIDs set
//! deny-only (`CreateRestrictedToken` + `ImpersonateLoggedOnUser`, no privilege needed). Squatters running as
//! another real account or as a service holding SeImpersonatePrivilege need the elevated tier.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use common::{Host, WAIT, code, error_code, next_message, raw, send};
use perfy_ipc::client::{Client, ServerCheck, hello};
use perfy_ipc::name::test_name;
use perfy_ipc::sddl::console_host;
use perfy_ipc::server::{DEFAULT_MAX_CONNECTIONS, max_instances};
use perfy_win::pipe::{CLIENT_ACCESS, LOCAL_PREFIX, Pipe, ReadOutcome, ServerOptions};
use perfy_win::sddl::SecurityDescriptor;
use perfy_win::token::{INTERACTIVE, Token, process_user_sid};
use perfy_wire::ui::{BuildId, ClientKind, ErrorCode, Hello, PROTO_VERSION, Reply, Request};
use std::process::Stdio;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

const GENERIC_READ: u32 = 0x8000_0000;

fn connect_with(host: &Host, h: Hello) -> ErrorCode {
    let e = Client::connect_with(&host.name, &host.check(), h, WAIT)
        .err()
        .expect("refused");
    code(e)
}

/// ipc.md §2.3: `proto_version` and `build_id` must equal the server's exactly, and the client kind must be
/// allowed on the pipe; otherwise `Error` and a disconnect.
#[test]
fn os_a_version_or_kind_mismatch_is_refused() {
    let host = Host::start("ipc-mismatch");
    let ours = hello(ClientKind::Cli);
    assert_eq!(
        connect_with(
            &host,
            Hello {
                proto_version: PROTO_VERSION + 1,
                ..ours.clone()
            }
        ),
        ErrorCode::ProtocolMismatch
    );
    assert_eq!(
        connect_with(
            &host,
            Hello {
                build_id: BuildId::new("0.0.0-foreign").expect("build id"),
                ..ours.clone()
            }
        ),
        ErrorCode::ProtocolMismatch
    );
    // A console-host pipe also serves the agent message set (ipc.md §1, M4a.1): the agent kind is accepted
    // here; the service's UI pipe refuses it (`ipc::agent_tests`, in-process with the UI role).
    assert!(
        Client::connect_with(
            &host.name,
            &host.check(),
            Hello {
                // The agent pipe has its own protocol version (perfy_wire::agent), independent of the UI's.
                proto_version: perfy_wire::agent::PROTO_VERSION,
                client_kind: ClientKind::Agent,
                ..ours
            },
            WAIT
        )
        .is_ok()
    );
    host.client();
}

/// A request before `Hello`, and a second `Hello`, are refused and close the connection.
#[test]
fn os_hello_comes_first_and_once() {
    let host = Host::start("ipc-hello-first");
    let mut c = raw(&host);
    send(&mut c, 7, Request::Status);
    assert_eq!(error_code(next_message(&mut c)), ErrorCode::HelloRequired);
    assert!(next_message(&mut c).is_none(), "closed");
    let mut c = raw(&host);
    send(&mut c, 1, Request::Hello(hello(ClientKind::Ui)));
    assert!(matches!(
        next_message(&mut c),
        Some(perfy_wire::ui::ServerMessage::Reply {
            reply: Reply::HelloAck(_),
            ..
        })
    ));
    send(&mut c, 2, Request::Hello(hello(ClientKind::Ui)));
    assert_eq!(error_code(next_message(&mut c)), ErrorCode::HelloRequired);
    assert!(next_message(&mut c).is_none(), "closed");
}

/// ipc.md §2.1: a request frame above 64 KiB is refused at its prefix, before the payload is sent; a frame
/// that does not decode is refused too. Both close the connection.
#[test]
fn os_oversize_and_malformed_frames_are_refused() {
    let host = Host::start("ipc-oversize");
    for after_hello in [false, true] {
        let mut c = raw(&host);
        if after_hello {
            send(&mut c, 1, Request::Hello(hello(ClientKind::Cli)));
            next_message(&mut c).expect("ack");
        }
        let prefix = u32::try_from(64 * 1024 + 1).expect("u32").to_le_bytes();
        c.write_raw(&prefix, WAIT).expect("prefix written");
        assert_eq!(error_code(next_message(&mut c)), ErrorCode::TooLarge);
        assert!(next_message(&mut c).is_none(), "closed");
    }
    let mut c = raw(&host);
    send(&mut c, 1, Request::Hello(hello(ClientKind::Cli)));
    next_message(&mut c).expect("ack");
    c.write_raw(&[3, 0, 0, 0, 0x7F, 0, 0], WAIT)
        .expect("frame written");
    assert_eq!(error_code(next_message(&mut c)), ErrorCode::Malformed);
    assert!(next_message(&mut c).is_none(), "closed");
}

/// ipc.md §6.2: `Hello` within 2 s; a silent client is answered with `Error{Timeout}` and dropped.
#[test]
fn os_a_silent_client_is_dropped_after_2_s() {
    let host = Host::start("ipc-silent");
    let mut c = raw(&host);
    let start = Instant::now();
    assert_eq!(error_code(next_message(&mut c)), ErrorCode::Timeout);
    let waited = start.elapsed();
    assert!(
        waited >= Duration::from_millis(1900) && waited < Duration::from_secs(5),
        "{waited:?}"
    );
    assert!(next_message(&mut c).is_none(), "closed");
    host.client();
}

/// ipc.md §6.2: at most 4 connections per caller SID.
#[test]
fn os_a_fifth_connection_of_one_caller_is_refused() {
    let host = Host::start("ipc-quota");
    let held: Vec<Client> = (0..4).map(|_| host.client()).collect();
    let e = Client::connect(&host.name, &host.check(), ClientKind::Cli, WAIT)
        .err()
        .expect("refused");
    assert_eq!(code(e), ErrorCode::QuotaExceeded);
    drop(held);
}

fn console_sd() -> SecurityDescriptor {
    SecurityDescriptor::from_sddl(&console_host(&process_user_sid().expect("user")).expect("sddl"))
        .expect("descriptor")
}

fn instance_options(first_instance: bool) -> ServerOptions {
    ServerOptions {
        first_instance,
        max_instances: max_instances(DEFAULT_MAX_CONNECTIONS),
        out_buffer: 4096,
        in_buffer: 4096,
    }
}

/// testing.md §8: a process that creates the name first makes the host refuse to start ("pipe in use"),
/// naming the holder; nothing else starts (no status line).
#[test]
fn os_a_squatter_before_start_stops_the_host() {
    let name = test_name();
    let _squatter = Pipe::create_server(&name, Some(&mut console_sd()), &instance_options(true))
        .expect("squatter");
    let dir = perfy_testkit::TestDir::new("ipc-squat-before");
    let out = common::exe()
        .arg("--console")
        .arg("--data-dir")
        .arg(dir.join("data"))
        .args([
            "--pipe",
            &name,
            "--source",
            "synthetic",
            "--duration-s",
            "5",
        ])
        .stdin(Stdio::null())
        .output()
        .expect("the binary starts");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(!out.status.success());
    assert!(stderr.contains("pipe in use"), "{stderr}");
    assert!(
        stderr.contains(&format!("PID {}", std::process::id())),
        "{stderr}"
    );
    assert!(
        !String::from_utf8_lossy(&out.stdout).contains("console host:"),
        "the runtime did not start"
    );
}

/// ipc.md §3 rule 4: a squatter that takes every remaining instance slot of the name makes the next instance
/// creation fail; the running host exits with an error. Its log cannot give the squatter's PID ("PID unknown"): it
/// gives the squatter's owner. The host creates the next instance
/// once a client that is still there has landed on its own, among those of the squatter, so each client stays and new
/// ones come until the host exits (at most [`common::LOAD_WAIT`]). Item 601 (BC-87): clients that left at once could be
/// gone before a loaded PC had run the host's thread, which then listens on the same instance again.
#[test]
fn os_a_squatter_taking_the_instances_stops_the_running_host() {
    let mut host = Host::start("ipc-squat-running");
    let mut sd = console_sd();
    let mut squatted = Vec::new();
    while let Ok(p) = Pipe::create_server(&host.name, Some(&mut sd), &instance_options(false)) {
        squatted.push(p);
    }
    assert!(!squatted.is_empty());
    // The squatter serves its instances: a client that lands there stays connected.
    let quit = Arc::new(AtomicBool::new(false));
    let threads: Vec<_> = squatted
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
    let mut clients = Vec::new();
    let start = Instant::now();
    while host.child.try_wait().expect("try_wait").is_none() && start.elapsed() < common::LOAD_WAIT
    {
        clients.extend(Pipe::open_client(&host.name, Duration::from_millis(200)));
        std::thread::sleep(Duration::from_millis(20));
    }
    let (status, stderr) = host.wait_exit(WAIT);
    quit.store(true, Ordering::SeqCst);
    for t in threads {
        t.join().expect("squatter thread");
    }
    assert!(!status.success());
    assert!(stderr.contains("cannot create a new instance"), "{stderr}");
    // Windows reports the PID of the process that created the name (the host itself) for every instance,
    // so the squatter's PID cannot be read; its owner can.
    let owner = process_user_sid().expect("user");
    assert!(
        stderr.contains(&format!("PID unknown, owner {owner}")),
        "{stderr}"
    );
}

/// The token of "another account": this process's token with its user and INTERACTIVE SIDs deny-only.
fn other_account() -> Token {
    let me = process_user_sid().expect("user");
    Token::process()
        .and_then(|t| t.restricted(&[&me, INTERACTIVE]))
        .expect("restricted token")
}

/// testing.md §8 churn: 1000 connections while another principal loops `CreateNamedPipe` on the name; the
/// squatter never obtains an instance, every connection reaches the host, and the host still listens.
#[test]
fn os_churn_keeps_the_name_against_a_looping_squatter() {
    let host = Host::start("ipc-churn");
    let quit = Arc::new(AtomicBool::new(false));
    let wins = Arc::new(AtomicUsize::new(0));
    let tries = Arc::new(AtomicUsize::new(0));
    let squatter = {
        let (quit, wins, tries, name) = (
            Arc::clone(&quit),
            Arc::clone(&wins),
            Arc::clone(&tries),
            host.name.clone(),
        );
        std::thread::spawn(move || {
            let token = other_account();
            let _as = token.impersonate().expect("impersonate");
            while !quit.load(Ordering::SeqCst) {
                tries.fetch_add(1, Ordering::SeqCst);
                for first in [true, false] {
                    if Pipe::create_server(&name, None, &instance_options(first)).is_ok() {
                        wins.fetch_add(1, Ordering::SeqCst);
                    }
                }
            }
        })
    };
    let mut quota_retries = 0;
    for _ in 0..1000 {
        let mut c = loop {
            match Client::connect(&host.name, &host.check(), ClientKind::Cli, WAIT) {
                Ok(c) => break c,
                Err(e) => {
                    assert_eq!(code(e), ErrorCode::QuotaExceeded);
                    quota_retries += 1;
                    std::thread::sleep(Duration::from_millis(5));
                }
            }
        };
        assert!(matches!(
            c.request(Request::Status, WAIT),
            Ok(Reply::Status(_))
        ));
    }
    quit.store(true, Ordering::SeqCst);
    squatter.join().expect("squatter");
    assert!(tries.load(Ordering::SeqCst) > 0);
    assert_eq!(
        wins.load(Ordering::SeqCst),
        0,
        "the squatter never won an instance"
    );
    assert!(quota_retries < 100, "{quota_retries} quota retries");
    host.client();
}

/// ipc.md §10 T1 and T3 against the running host: a non-reader (user and INTERACTIVE deny-only) is denied by the
/// DACL and a low-integrity client by the mandatory label, whether it opens the pipe to read and write or only to
/// read; the user's own client is accepted.
#[test]
fn os_restricted_and_low_integrity_clients_are_denied_by_the_host() {
    let host = Host::start("ipc-restricted");
    let low = Token::process()
        .and_then(|t| t.low_integrity())
        .expect("low token");
    for (who, token) in [("another account", other_account()), ("low integrity", low)] {
        let _as = token.impersonate().expect("impersonate");
        for (what, access) in [("read and write", CLIENT_ACCESS), ("read", GENERIC_READ)] {
            let path = format!("{LOCAL_PREFIX}{}", host.name);
            let Err(e) = Pipe::open_path(&path, access, Duration::from_secs(2)) else {
                panic!("{who}: an open to {what} succeeded");
            };
            assert!(e.is_access_denied(), "{who}, {what}: {e}");
        }
    }
    let c = Client::connect(
        &host.name,
        &ServerCheck::console_host(),
        ClientKind::Ui,
        WAIT,
    );
    assert!(c.is_ok());
}
