//! The broker's console host end to end (non-elevated, `perfy-test-<uuid>` pipe names): the handshake of a
//! client, the status of an unconfigured SDK, the DACL against a token with this user's SID deny-only, the
//! "pipe in use" start refusal (a squatter that took the name first), the reserved `Perfy.` names, and
//! `--service` outside the SCM. No SDK folder is ever given, so no helper starts.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use perfy_model::status::ReasonCode;
use perfy_win::pipe::{CLIENT_ACCESS, LOCAL_PREFIX, Pipe, ReadOutcome};
use perfy_win::token::{Token, process_user_sid};
use perfy_wire::broker::{Body, Hello, RECORD_LEN, Record, Source, State};
use std::io::Write;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

fn test_name() -> String {
    use std::hash::{BuildHasher, Hasher};
    let h = |salt: u64| {
        let mut h = std::collections::hash_map::RandomState::new().build_hasher();
        h.write_u64(salt);
        h.write_u32(std::process::id());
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

/// Starts a console broker on `name` and waits until it serves.
fn broker(name: &str, extra: &[&str]) -> Child {
    let mut child = Command::new(env!("CARGO_BIN_EXE_perfy-broker"))
        .args(["--console", "--pipe", name, "--duration-s", "120"])
        .args(extra)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let end = Instant::now() + Duration::from_secs(20);
    while Pipe::open_client(name, Duration::from_millis(100)).is_err() {
        assert!(Instant::now() < end, "the broker did not serve {name}");
        if let Ok(Some(status)) = child.try_wait() {
            panic!("the broker exited with {status}");
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    child
}

fn stop(mut child: Child) {
    if let Some(stdin) = child.stdin.as_mut() {
        let _ = stdin.write_all(b"q\n");
    }
    let end = Instant::now() + Duration::from_secs(20);
    loop {
        if let Ok(Some(s)) = child.try_wait() {
            assert!(s.success(), "{s}");
            return;
        }
        assert!(Instant::now() < end, "the broker did not stop on q");
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn records(p: &mut Pipe, n: usize) -> Vec<Record> {
    let end = Instant::now() + Duration::from_secs(20);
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

fn hello() -> Vec<u8> {
    Hello::new(perfy_wire::BUILD_ID).encode().unwrap().to_vec()
}

/// The console broker greets its client and reports why the SDK is not used: built without the feature, or
/// (with it) no SDK folder configured.
#[test]
fn a_client_gets_the_ack_and_the_rmsdk_status() {
    let name = test_name();
    let child = broker(&name, &[]);
    let mut c = Pipe::open_client(&name, Duration::from_secs(5)).unwrap();
    assert_eq!(c.owner_sid().unwrap(), process_user_sid().unwrap());
    c.write_all(&hello(), Duration::from_secs(5)).unwrap();
    // The HelloAck, then one status per helper source (rmsdk and pawnio, M9.6), in either order.
    let r = records(&mut c, 3);
    assert!(
        matches!(r[0].body, Body::HelloAck { proto_version } if proto_version == perfy_wire::broker::PROTO_VERSION),
        "{r:?}"
    );
    let status_of = |source: Source| {
        r.iter()
            .find_map(|x| match &x.body {
                Body::Status(s) if x.source == source => Some(s.clone()),
                _ => None,
            })
            .unwrap_or_else(|| panic!("no {source:?} status in {r:?}"))
    };
    let s = status_of(Source::Rmsdk);
    assert_eq!(s.state, State::Unavailable);
    let expected = if cfg!(feature = "rmsdk") {
        ReasonCode::NotPresent
    } else {
        ReasonCode::BuiltWithoutFeature
    };
    assert_eq!(s.reason, Some(expected), "{s:?}");
    // No PawnIO folder was given: the PawnIO source is not configured, and no helper starts.
    let p = status_of(Source::Pawnio);
    assert_eq!(
        (p.state, p.reason),
        (State::Unavailable, Some(ReasonCode::NotPresent)),
        "{p:?}"
    );
    assert_eq!(p.detail, "PawnioDir is not configured");
    stop(child);
}

/// SG3B-F05: the console host writes its events to standard error: the source's state once, and the
/// admitted client.
#[test]
fn the_console_host_writes_the_state_and_client_events() {
    let name = test_name();
    let mut child = Command::new(env!("CARGO_BIN_EXE_perfy-broker"))
        .args(["--console", "--pipe", &name, "--duration-s", "120"])
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let end = Instant::now() + Duration::from_secs(20);
    let mut c = loop {
        if let Ok(p) = Pipe::open_client(&name, Duration::from_millis(100)) {
            break p;
        }
        assert!(Instant::now() < end, "the broker did not serve {name}");
        std::thread::sleep(Duration::from_millis(50));
    };
    c.write_all(&hello(), Duration::from_secs(5)).unwrap();
    assert!(records(&mut c, 2).len() >= 2, "the ack and the statuses");
    drop(c);
    let _ = child.stdin.as_mut().unwrap().write_all(b"q\n");
    let out = child.wait_with_output().unwrap();
    assert!(out.status.success(), "{}", out.status);
    let err = String::from_utf8_lossy(&out.stderr);
    let reason = if cfg!(feature = "rmsdk") {
        "NotPresent"
    } else {
        "BuiltWithoutFeature"
    };
    let state = format!("perfy-broker: rmsdk: Unavailable ({reason})");
    assert_eq!(err.matches(&state).count(), 1, "{err}");
    let admitted = format!(
        "perfy-broker: broker: client admitted (protocol {}, build {})",
        perfy_wire::broker::PROTO_VERSION,
        perfy_wire::BUILD_ID
    );
    assert_eq!(err.matches(&admitted).count(), 1, "{err}");
}

/// The longest the console host's refusal output is awaited (BC-2891). The console host runs the broker with
/// `Timings::PRODUCTION`, whose first helper start waits until the services have been unchanged for `first_quiet`
/// (10 s), up to `settle_cap` (30 s; DEC-259, `src/broker/supervisor.rs`): the refusal cannot come before that
/// wait ends. The cap is that wait's longest plus 30 s for the helper to start, check the folder and refuse it; a
/// run that passes it is hung. The broker is a binary, so this test cannot read `settle_cap`: raise the cap with
/// it.
#[cfg(feature = "rmsdk")]
const REFUSAL_CAP: Duration = Duration::from_secs(30 + 30);

/// A child's output pipe read on its own thread, so a test waits for a line to appear instead of sleeping a
/// fixed time (BC-2891) and the child never blocks on a full pipe.
struct OutputTap {
    bytes: std::sync::Arc<std::sync::Mutex<Vec<u8>>>,
    ended: std::sync::Arc<std::sync::atomic::AtomicBool>,
    reader: std::thread::JoinHandle<()>,
}

impl OutputTap {
    fn start(mut pipe: impl std::io::Read + Send + 'static) -> Self {
        use std::sync::atomic::{AtomicBool, Ordering};
        use std::sync::{Arc, Mutex};
        let bytes = Arc::new(Mutex::new(Vec::new()));
        let ended = Arc::new(AtomicBool::new(false));
        let (sink, flag) = (Arc::clone(&bytes), Arc::clone(&ended));
        let reader = std::thread::spawn(move || {
            let mut chunk = [0u8; 4096];
            while let Ok(n) = pipe.read(&mut chunk) {
                if n == 0 {
                    break;
                }
                sink.lock().unwrap().extend_from_slice(&chunk[..n]);
            }
            flag.store(true, Ordering::Release);
        });
        Self {
            bytes,
            ended,
            reader,
        }
    }

    fn text(&self) -> String {
        String::from_utf8_lossy(&self.bytes.lock().unwrap()).into_owned()
    }

    /// Polls until `found` accepts the text read so far (true), the pipe ends (false unless the whole text is
    /// accepted) or `cap` passes (false).
    fn wait_for(&self, cap: Duration, found: impl Fn(&str) -> bool) -> bool {
        let end = Instant::now() + cap;
        loop {
            let ended = self.ended.load(std::sync::atomic::Ordering::Acquire);
            if found(&self.text()) {
                return true;
            }
            if ended || Instant::now() >= end {
                return false;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// Waits for the pipe to end (the child has exited) and returns everything read.
    fn finish(self) -> String {
        let Self { bytes, reader, .. } = self;
        let _ = reader.join();
        let bytes = bytes.lock().unwrap();
        String::from_utf8_lossy(&bytes).into_owned()
    }
}

#[test]
fn an_output_tap_returns_as_soon_as_the_text_appears_and_keeps_what_follows() {
    let (reader, mut writer) = std::io::pipe().unwrap();
    let tap = OutputTap::start(reader);
    let late = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(300));
        writer.write_all(b"before\nrefused\n").unwrap();
        std::thread::sleep(Duration::from_millis(100));
        writer.write_all(b"after\n").unwrap();
    });
    let start = Instant::now();
    assert!(tap.wait_for(Duration::from_secs(60), |t| t.contains("refused")));
    assert!(
        start.elapsed() < Duration::from_secs(30),
        "{:?}",
        start.elapsed()
    );
    late.join().unwrap();
    assert_eq!(tap.finish(), "before\nrefused\nafter\n");
}

#[test]
fn an_output_tap_gives_up_at_its_cap_when_the_text_never_comes() {
    let (reader, writer) = std::io::pipe().unwrap();
    let tap = OutputTap::start(reader);
    let start = Instant::now();
    assert!(!tap.wait_for(Duration::from_millis(400), |t| t.contains("refused")));
    assert!(start.elapsed() >= Duration::from_millis(400));
    drop(writer);
    assert_eq!(tap.finish(), "");
}

#[test]
fn an_output_tap_stops_waiting_when_the_pipe_ends_without_the_text() {
    let (reader, mut writer) = std::io::pipe().unwrap();
    let tap = OutputTap::start(reader);
    writer.write_all(b"other\n").unwrap();
    drop(writer);
    let start = Instant::now();
    assert!(!tap.wait_for(Duration::from_secs(60), |t| t.contains("refused")));
    assert!(
        start.elapsed() < Duration::from_secs(30),
        "{:?}",
        start.elapsed()
    );
    assert_eq!(tap.finish(), "other\n");
}

/// SG3B-F02 (BC-78, BC-79): the broker built with `rmsdk`, under its own mitigation set, starts the real
/// helper on its inherited channel; the helper removes its privileges, sets the COM preset (ole32 resolved at run
/// time) and refuses a folder of two non-DLL files in a user-writable folder (the loader checks the folder and
/// the hashes before any `LoadLibraryExW`, so nothing of the folder is loaded; no AMD file is involved). Needs
/// `PERFY_RMSDK_DIR` at build time only; the gate builds without the feature, so this runs at each change of the
/// broker's mitigations or helper start (the run is recorded in security-architecture.md §5). Until SG3B-F02 the
/// helper ended at the COM preset with `LoadLibraryExW failed: win32 0x0000045A` (ERROR_DLL_INIT_FAILED): the
/// broker's Win32k disable reached it (`perfy-win` `helper::tests::os_measure_what_a_helper_inherits`).
#[cfg(feature = "rmsdk")]
#[test]
fn the_rmsdk_broker_starts_a_helper_that_refuses_an_unverified_folder() {
    let name = test_name();
    let sdk = std::env::temp_dir().join(format!("{name}-sdk")).join("bin");
    std::fs::create_dir_all(&sdk).unwrap();
    for f in ["Device.dll", "Platform.dll"] {
        std::fs::write(sdk.join(f), b"not a dll").unwrap();
    }
    let mut child = Command::new(env!("CARGO_BIN_EXE_perfy-broker"))
        .args([
            "--console",
            "--pipe",
            &name,
            "--duration-s",
            "120",
            "--rmsdk-dir",
        ])
        .arg(&sdk)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    // Both pipes are read on threads from the start (a full pipe would stall the child), and the refusal is
    // awaited, not slept for: the helper starts only after the broker's settle wait of 10 to 30 s (REFUSAL_CAP),
    // so a fixed 10 s sleep quit the host before the refusal; the cap only ends a hung run.
    let started = Instant::now();
    let stdout = OutputTap::start(child.stdout.take().unwrap());
    let stderr = OutputTap::start(child.stderr.take().unwrap());
    let refused = |text: &str| {
        text.contains("rmsdk: Unavailable (UnsafeDirectoryAcl)")
            || text.contains("rmsdk: Unavailable (HashNotAllowListed)")
    };
    let found = stdout.wait_for(REFUSAL_CAP, refused);
    // The wait's length, shown by `--no-capture`: the margin left under REFUSAL_CAP.
    eprintln!(
        "refusal found: {found}, after {:.2} s",
        started.elapsed().as_secs_f64()
    );
    let _ = child.stdin.as_mut().unwrap().write_all(b"q\n");
    let status = child.wait().unwrap();
    let _ = std::fs::remove_dir_all(sdk.parent().unwrap());
    let text = stdout.finish();
    let _ = stderr.finish();
    assert!(status.success(), "{status}: {text}");
    assert!(
        refused(&text),
        "the helper did not reach the loader's refusal: {text}"
    );
    assert!(!text.contains("COM security"), "{text}");
}

/// SG5-F13: a run bounded by `--duration-s` lasts its duration when standard input is closed (as it may be under
/// the staged PawnIO batch's task, through `cmd.exe` with only the output redirected), then ends by itself with
/// exit code 0. Before SG5-F13 the end of input quit the run at once.
#[test]
fn a_bounded_run_lasts_its_duration_with_a_closed_input() {
    let name = test_name();
    let start = Instant::now();
    let mut child = Command::new(env!("CARGO_BIN_EXE_perfy-broker"))
        .args(["--console", "--pipe", &name, "--duration-s", "4"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let status = loop {
        if let Some(s) = child.try_wait().unwrap() {
            break s;
        }
        assert!(
            start.elapsed() < Duration::from_secs(60),
            "the bounded run did not end"
        );
        std::thread::sleep(Duration::from_millis(50));
    };
    assert!(status.success(), "{status}");
    assert!(
        start.elapsed() >= Duration::from_secs(4),
        "the run ended after {:?}, before its duration",
        start.elapsed()
    );
}

/// SG3b-01 with the console host: a client whose token has this user's SID deny-only is refused by the
/// descriptor; a client SID other than this user's is refused by the identity check (closed, nothing sent).
#[test]
fn other_identities_are_refused() {
    let name = test_name();
    let child = broker(&name, &[]);
    let me = process_user_sid().unwrap();
    let denied = Token::process().unwrap().restricted(&[&me]).unwrap();
    {
        let _as = denied.impersonate().unwrap();
        let e = Pipe::open_path(
            &format!("{LOCAL_PREFIX}{name}"),
            CLIENT_ACCESS,
            Duration::from_secs(1),
        )
        .err()
        .unwrap();
        assert!(e.is_access_denied(), "{e}");
    }
    stop(child);

    let name = test_name();
    let child = broker(
        &name,
        &[
            "--client-sid",
            "S-1-5-80-571165717-1733123474-1306267671-3442470543-793156743",
        ],
    );
    let mut c = Pipe::open_client(&name, Duration::from_secs(5)).unwrap();
    c.write_all(&hello(), Duration::from_secs(5)).unwrap();
    assert!(
        records(&mut c, 1).is_empty(),
        "nothing for another identity"
    );
    stop(child);
}

/// ipc.md §3 rule 4: a name taken by another process before the broker starts stops the broker ("pipe in
/// use", exit 1) before any helper runs.
#[test]
fn a_squatted_name_stops_the_broker() {
    let name = test_name();
    let me = process_user_sid().unwrap();
    let mut sd =
        perfy_win::sddl::SecurityDescriptor::from_sddl(&format!("O:{me}D:P(A;;FA;;;{me})"))
            .unwrap();
    let _squatter = Pipe::create_server(
        &name,
        Some(&mut sd),
        &perfy_win::pipe::ServerOptions {
            first_instance: true,
            max_instances: 4,
            out_buffer: 4096,
            in_buffer: 4096,
        },
    )
    .unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_perfy-broker"))
        .args(["--console", "--pipe", &name, "--duration-s", "5"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(1));
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(err.contains("pipe in use"), "{err}");
}

#[test]
fn production_names_and_bad_options_are_refused() {
    for args in [
        vec!["--console", "--pipe", "Perfy.Broker.v1"],
        vec!["--console", "--pipe", "perfy.broker.v1"],
        vec!["--console"],
        vec!["--console", "--pipe", "perfy-dev-1-0123abcd", "--x", "1"],
    ] {
        let out = Command::new(env!("CARGO_BIN_EXE_perfy-broker"))
            .args(&args)
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(2), "{args:?}");
    }
}

/// `--service` outside the SCM exits 1063 with a message naming the console host.
#[test]
fn the_service_mode_needs_the_scm() {
    let out = Command::new(env!("CARGO_BIN_EXE_perfy-broker"))
        .arg("--service")
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(1063));
    assert!(String::from_utf8_lossy(&out.stderr).contains("--console"));
}
