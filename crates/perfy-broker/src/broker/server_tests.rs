//! Broker pipe tests on console-host pipes (`perfy-test-<uuid>` names), non-elevated: the handshake, every
//! refusal, the fan-out, the squatter rules and the DACL (with the production entries and with restricted
//! tokens, ipc.md §10).

use super::*;
use perfy_model::accounts::{COLLECTOR_SERVICE_SID, SYSTEM_SID};
use perfy_model::status::ReasonCode;
use perfy_win::pipe::{CLIENT_ACCESS, LOCAL_PREFIX};
use perfy_win::token::{Token, process_user_sid};
use perfy_wire::broker::{RECORD_LEN, RmField, RmSample, State, Status, pipe_sddl};

/// A fresh `perfy-test-<uuid>` name.
fn test_name() -> String {
    use std::hash::{BuildHasher, Hasher};
    let h = |salt: u64| {
        let mut h = std::collections::hash_map::RandomState::new().build_hasher();
        h.write_u64(salt);
        h.write_u128(
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos(),
        );
        h.finish()
    };
    let (a, b) = (h(1), h(2));
    format!(
        "perfy-test-{:08x}-{:04x}-{:04x}-{:04x}-{:012x}",
        a >> 32,
        (a >> 16) & 0xffff,
        a & 0xffff,
        b >> 48,
        b & 0xffff_ffff_ffff
    )
}

fn me() -> String {
    process_user_sid().unwrap()
}

fn config(name: &str) -> ServerConfig {
    ServerConfig {
        name: name.to_owned(),
        sddl: pipe_sddl(&me(), &me()),
        client_sid: me(),
        build_id: "0.1.0".to_owned(),
    }
}

fn hello(build: &str) -> [u8; HELLO_LEN] {
    Hello::new(build).encode().unwrap()
}

/// Opens the pipe, writes `bytes` and returns the client end.
fn connect(name: &str, bytes: &[u8]) -> Pipe {
    let mut p = Pipe::open_client(name, Duration::from_secs(5)).unwrap();
    if !bytes.is_empty() {
        p.write_all(bytes, Duration::from_secs(5)).unwrap();
    }
    p
}

/// Reads records until `n` arrived or the pipe closed (at most 10 s).
fn records(p: &mut Pipe, n: usize) -> Vec<Record> {
    let end = Instant::now() + Duration::from_secs(10);
    let mut buf = Vec::new();
    let mut out = Vec::new();
    while out.len() < n && Instant::now() < end {
        match p.read(Duration::from_millis(100)).unwrap() {
            ReadOutcome::Data(d) => buf.extend_from_slice(d),
            ReadOutcome::TimedOut => {}
            ReadOutcome::Closed => break,
        }
        while buf.len() >= RECORD_LEN {
            out.push(Record::decode(&buf[..RECORD_LEN]).unwrap());
            buf.drain(..RECORD_LEN);
        }
    }
    out
}

/// The connection was closed without a byte for the client.
fn assert_closed_silently(p: &mut Pipe) {
    let end = Instant::now() + Duration::from_secs(10);
    loop {
        match p.read(Duration::from_millis(100)).unwrap() {
            ReadOutcome::Closed => return,
            ReadOutcome::Data(d) => panic!("{} bytes sent to a refused client", d.len()),
            ReadOutcome::TimedOut => assert!(Instant::now() < end, "still open"),
        }
    }
}

fn running() -> Status {
    Status::new(State::Running, None, 0, "")
}

/// SG3b-01: an authentic client gets HelloAck, then the current statuses, then what is published.
#[test]
fn os_an_authentic_collector_gets_the_ack_statuses_and_samples() {
    let name = test_name();
    let hub = Arc::new(Hub::default());
    hub.status(Source::Rmsdk, running());
    let server = Server::start(config(&name), Arc::clone(&hub)).unwrap();
    let mut client = connect(&name, &hello("0.1.0"));
    let first = records(&mut client, 2);
    assert_eq!(
        first[0].body,
        Body::HelloAck {
            proto_version: PROTO_VERSION
        }
    );
    assert_eq!(first[0].source, Source::Broker);
    assert_eq!(first[1].body, Body::Status(running()));
    let sample = RmSample::from_raw(16, &[50.0; RmField::COUNT]);
    let end = Instant::now() + Duration::from_secs(5);
    while hub.subscribers() == 0 && Instant::now() < end {
        std::thread::sleep(Duration::from_millis(10));
    }
    hub.sample(4242, sample.clone());
    let next = records(&mut client, 1);
    assert_eq!(next[0].body, Body::Sample(sample));
    assert_eq!(
        (next[0].seq, next[0].qpc),
        (2, 4242),
        "one sequence per connection"
    );
    assert_eq!(server.fatal(), None);
    server.stop();
}

/// RS-3: an admitted collector is in the hub's audience while connected, and leaves it when it disconnects, with
/// nothing published meanwhile (an idle broker publishes nothing); the supervisors then idle their helpers.
#[test]
fn os_a_collector_that_disconnects_leaves_the_audience() {
    let name = test_name();
    let hub = Arc::new(Hub::default());
    let server = Server::start(config(&name), Arc::clone(&hub)).unwrap();
    let mut client = connect(&name, &hello("0.1.0"));
    assert_eq!(records(&mut client, 1).len(), 1, "the HelloAck");
    let attached = |n: usize| {
        let end = Instant::now() + Duration::from_secs(10);
        while hub.audience().attached != n && Instant::now() < end {
            std::thread::sleep(Duration::from_millis(10));
        }
        hub.audience()
    };
    assert_eq!(
        attached(1),
        crate::broker::hub::Audience {
            attached: 1,
            subscriptions: 1
        }
    );
    drop(client);
    assert_eq!(attached(0).attached, 0, "left without a publication");
    server.stop();
}

/// SG3b-01: a client whose token user is not the configured client gets nothing; so does a wrong build id,
/// a wrong protocol version, a malformed Hello, a Hello with one byte more, and silence.
#[test]
fn os_every_refused_client_is_closed_without_a_byte() {
    let name = test_name();
    let hub = Arc::new(Hub::default());
    hub.status(Source::Rmsdk, running());
    let mut other = config(&name);
    other.client_sid = COLLECTOR_SERVICE_SID.to_owned();
    let server = Server::start(other, Arc::clone(&hub)).unwrap();
    let mut c = connect(&name, &hello("0.1.0"));
    assert_closed_silently(&mut c);
    server.stop();

    let name = test_name();
    let server = Server::start(config(&name), Arc::clone(&hub)).unwrap();
    let mut wrong_proto = hello("0.1.0");
    wrong_proto[4] = 1;
    let mut longer = hello("0.1.0").to_vec();
    longer.push(0);
    let mut malformed = hello("0.1.0");
    malformed[0] = b'X';
    for bytes in [
        hello("0.2.0").to_vec(),
        wrong_proto.to_vec(),
        malformed.to_vec(),
        longer,
    ] {
        let mut c = connect(&name, &bytes);
        assert_closed_silently(&mut c);
    }
    let t = Instant::now();
    let mut silent = connect(&name, &[]);
    assert_closed_silently(&mut silent);
    assert!(t.elapsed() >= HELLO_TIMEOUT - Duration::from_millis(100));
    // RS-3: no refused client ever subscribed, so none can keep the helpers running.
    assert_eq!(hub.audience().subscriptions, 0);
    // An authentic client still gets in afterwards.
    let mut ok = connect(&name, &hello("0.1.0"));
    assert_eq!(records(&mut ok, 1).len(), 1);
    server.stop();
}

/// SG3B-F05: an admitted client is one Information event with the protocol and build; a refused one is none.
#[test]
fn os_an_admitted_client_is_an_information_event() {
    use super::super::notice::{Notices, id};
    let seen = Arc::new(std::sync::Mutex::new(Vec::new()));
    let sink = Arc::clone(&seen);
    let notices = Notices::from_fn(move |kind, id, text| {
        sink.lock().unwrap().push((kind, id, text.to_owned()));
    });
    let name = test_name();
    let server = Server::start_with(config(&name), Arc::new(Hub::default()), notices).unwrap();
    let mut refused = connect(&name, &hello("0.2.0"));
    assert_closed_silently(&mut refused);
    assert!(seen.lock().unwrap().is_empty(), "no event for a refusal");
    let mut ok = connect(&name, &hello("0.1.0"));
    assert_eq!(records(&mut ok, 1).len(), 1, "HelloAck");
    let end = Instant::now() + Duration::from_secs(10);
    while seen.lock().unwrap().is_empty() && Instant::now() < end {
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(
        *seen.lock().unwrap(),
        [(
            perfy_win::eventlog::Kind::Information,
            id::CLIENT,
            format!("broker: client admitted (protocol {PROTO_VERSION}, build 0.1.0)")
        )]
    );
    server.stop();
}

/// After the Hello the client may send nothing: a byte ends the connection.
#[test]
fn os_a_client_that_writes_after_its_hello_is_dropped() {
    let name = test_name();
    let hub = Arc::new(Hub::default());
    let server = Server::start(config(&name), hub).unwrap();
    let mut c = connect(&name, &hello("0.1.0"));
    assert_eq!(records(&mut c, 1).len(), 1, "HelloAck");
    c.write_all(b"x", Duration::from_secs(5)).unwrap();
    let end = Instant::now() + Duration::from_secs(10);
    loop {
        match c.read(Duration::from_millis(100)).unwrap() {
            ReadOutcome::Closed => break,
            _ => assert!(Instant::now() < end, "not closed"),
        }
    }
    server.stop();
}

/// ipc.md §3 rule 4: a name already taken stops the start with "pipe in use".
#[test]
fn os_a_taken_name_is_pipe_in_use() {
    let name = test_name();
    let hub = Arc::new(Hub::default());
    let _first = Server::start(config(&name), Arc::clone(&hub)).unwrap();
    let e = Server::start(config(&name), hub).err().unwrap();
    assert!(e.starts_with("pipe in use"), "{e}");
}

/// A third connection is closed at once (two at most).
#[test]
fn os_connections_above_the_limit_are_closed() {
    let name = test_name();
    let hub = Arc::new(Hub::default());
    let server = Server::start(config(&name), hub).unwrap();
    let mut held = Vec::new();
    for _ in 0..MAX_CONNECTIONS {
        let mut c = connect(&name, &hello("0.1.0"));
        assert_eq!(records(&mut c, 1).len(), 1);
        held.push(c);
    }
    // The server may close the third connection before its Hello is written (FLAKY-LOAD, BC-2503: on a loaded
    // machine the client's write comes after the close), so the write may fail.
    let mut third = connect(&name, &[]);
    let _ = third.write_all(&hello("0.1.0"), Duration::from_secs(5));
    assert_closed_silently(&mut third);
    server.stop();
}

fn open_as(token: &Token, name: &str, access: u32) -> perfy_win::Result<Pipe> {
    let _as = token.impersonate().unwrap();
    Pipe::open_path(
        &format!("{LOCAL_PREFIX}{name}"),
        access,
        Duration::from_secs(1),
    )
}

/// SG3b-01, ipc.md §10: the production DACL entries (full control for SYSTEM, the client mask for the
/// collector's service SID): this user, which is neither, is refused, to read only as well, so the pipe needs no
/// label against the user's low-integrity programs (item 726); with the client entry for this user,
/// the client mask is granted but GENERIC_WRITE and a new instance are not; a token with this user's SID
/// deny-only is refused by the console host's descriptor too.
#[test]
fn os_the_broker_dacl_admits_only_its_client_sid() {
    let me = me();
    let options = super::options(true);
    // Owner: this user (a non-elevated process cannot make SYSTEM the owner); entries: the production ones.
    let production = pipe_sddl(SYSTEM_SID, COLLECTOR_SERVICE_SID).replacen(
        &format!("O:{SYSTEM_SID}"),
        &format!("O:{me}"),
        1,
    );
    let name = test_name();
    let mut sd = SecurityDescriptor::from_sddl(&production).unwrap();
    let _server = Pipe::create_server(&name, Some(&mut sd), &options).unwrap();
    for access in [CLIENT_ACCESS, 0x8000_0000, 0] {
        let path = format!("{LOCAL_PREFIX}{name}");
        let e = Pipe::open_path(&path, access, Duration::from_secs(1))
            .err()
            .unwrap();
        assert!(e.is_access_denied(), "access {access:#x}: {e}");
    }

    let as_client =
        pipe_sddl(SYSTEM_SID, &me).replacen(&format!("O:{SYSTEM_SID}"), &format!("O:{me}"), 1);
    let name = test_name();
    let mut sd = SecurityDescriptor::from_sddl(&as_client).unwrap();
    let _server = Pipe::create_server(&name, Some(&mut sd), &options).unwrap();
    Pipe::open_client(&name, Duration::from_secs(1)).expect("the client mask is granted");
    let e = Pipe::open_path(
        &format!("{LOCAL_PREFIX}{name}"),
        0x8000_0000 | 0x4000_0000,
        Duration::from_secs(1),
    )
    .err()
    .unwrap();
    assert!(e.is_access_denied(), "GENERIC_WRITE: {e}");
    let more = ServerOptions {
        first_instance: false,
        ..options
    };
    let e = Pipe::create_server(&name, Some(&mut sd), &more)
        .err()
        .unwrap();
    assert!(e.is_access_denied(), "a client cannot add an instance: {e}");

    let name = test_name();
    let server = Server::start(config(&name), Arc::new(Hub::default())).unwrap();
    let denied = Token::process().unwrap().restricted(&[&me]).unwrap();
    let e = open_as(&denied, &name, CLIENT_ACCESS).err().unwrap();
    assert!(e.is_access_denied(), "{e}");
    server.stop();
}

/// The broker's status reason reaches the client as sent (a `CrashLoop` with its count).
#[test]
fn os_statuses_keep_their_reason_and_code() {
    let name = test_name();
    let hub = Arc::new(Hub::default());
    let crash = Status::new(
        State::Unavailable,
        Some(ReasonCode::CrashLoop),
        5,
        "restarting",
    );
    hub.status(Source::Rmsdk, crash.clone());
    let server = Server::start(config(&name), hub).unwrap();
    let mut c = connect(&name, &hello("0.1.0"));
    let r = records(&mut c, 2);
    assert_eq!(r[1].body, Body::Status(crash));
    server.stop();
}
