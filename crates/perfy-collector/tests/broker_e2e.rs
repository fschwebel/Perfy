//! The real collector broker client against the real broker console host (SG3B-F07), non-elevated, on
//! `perfy-test-<uuid>` pipes. The broker is started without an SDK folder, so no helper starts and no AMD code is
//! loaded: it reports `BuiltWithoutFeature` (default build) or `NotPresent` (built with `rmsdk`) for the source
//! `rmsdk`. The test shows the handshake (the broker admits the collector's `Hello`, whose build id must equal its
//! own: one definition, `perfy_wire::BUILD_ID`) and the record flow (the broker's status reaches the collector's
//! `rmsdk` provider, which reports the broker's reason).
//!
//! `perfy-broker.exe` is another package's binary: the test takes the one cargo built next to
//! `perfy-collector.exe` (`cargo nextest run --workspace`, as in the gate, builds both) and fails, never skips,
//! when it is missing or older than the broker and wire sources.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use perfy_ipc::name::test_name;
use perfy_testkit::TestDir;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant, SystemTime};

/// Sources under `perfy-broker/src` that belong to the package's other targets, never to `perfy-broker.exe`
/// (BC-96): the `perfy-msi-lint` folder, `rm_probe.rs` and the `setup` folder (the custom-action library
/// `perfy_setup`, which the broker does not link; item 211).
const OTHER_BINARIES: [&str; 3] = ["msi_lint", "rm_probe.rs", "setup"];

/// The newest modification time of the files under `dir` that the binary is built from: `*_tests.rs` files are
/// compiled into test binaries only, and the sources of the package's other executables
/// ([`OTHER_BINARIES`]) into those only, so a change to them does not rebuild the executable.
fn newest(dir: &Path) -> SystemTime {
    let mut out = SystemTime::UNIX_EPOCH;
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        for e in std::fs::read_dir(&d).expect("a source folder") {
            let e = e.expect("a folder entry");
            let meta = e.metadata().expect("metadata");
            if OTHER_BINARIES.contains(&e.file_name().to_string_lossy().as_ref()) {
                continue;
            }
            if meta.is_dir() {
                stack.push(e.path());
            } else if !e.file_name().to_string_lossy().ends_with("_tests.rs") {
                out = out.max(meta.modified().expect("a modification time"));
            }
        }
    }
    out
}

/// `perfy-broker.exe` next to `perfy-collector.exe`, built after its sources last changed.
fn broker_exe() -> PathBuf {
    let collector = Path::new(env!("CARGO_BIN_EXE_perfy-collector"));
    let broker = collector.with_file_name("perfy-broker.exe");
    let built = std::fs::metadata(&broker)
        .and_then(|m| m.modified())
        .unwrap_or_else(|e| {
            panic!(
                "{} is missing ({e}): build the workspace (cargo nextest run --workspace)",
                broker.display()
            )
        });
    let crates = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
    for sources in ["perfy-broker/src", "perfy-wire/src"] {
        assert!(
            built >= newest(&crates.join(sources)),
            "{} is older than crates/{sources}: build the workspace (cargo nextest run --workspace)",
            broker.display()
        );
    }
    broker
}

#[test]
fn the_collector_reads_the_broker_console_host() {
    let broker_pipe = test_name();
    let mut broker = Command::new(broker_exe())
        .args(["--console", "--pipe", &broker_pipe, "--duration-s", "120"])
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .expect("the broker starts");
    let end = Instant::now() + Duration::from_secs(20);
    while perfy_win::pipe::Pipe::open_client(&broker_pipe, Duration::from_millis(100)).is_err() {
        assert!(Instant::now() < end, "the broker did not serve its pipe");
        assert!(
            broker.try_wait().expect("try_wait").is_none(),
            "the broker exited"
        );
        std::thread::sleep(Duration::from_millis(50));
    }
    let dir = TestDir::new("collector-broker-e2e");
    let collector = Command::new(env!("CARGO_BIN_EXE_perfy-collector"))
        .arg("--console")
        .arg("--data-dir")
        .arg(dir.join("data"))
        .args([
            "--pipe",
            &test_name(),
            "--source",
            "native",
            "--broker-pipe",
            &broker_pipe,
            "--interval-s",
            "1",
            "--duration-s",
            "6",
        ])
        .stdin(Stdio::null())
        .output()
        .expect("the collector runs");
    let _ = broker
        .stdin
        .as_mut()
        .expect("the broker's input")
        .write_all(b"q\n");
    let broker_out = broker.wait_with_output().expect("the broker stops");
    let collector_text = String::from_utf8_lossy(&collector.stdout);
    let broker_text = String::from_utf8_lossy(&broker_out.stderr);
    assert!(
        collector.status.success(),
        "{collector_text}\n{}",
        String::from_utf8_lossy(&collector.stderr)
    );
    assert!(broker_out.status.success(), "{broker_text}");
    // The handshake: the broker admitted the collector's Hello with this build's id.
    let admitted = format!(
        "broker: client admitted (protocol {}, build {})",
        perfy_wire::broker::PROTO_VERSION,
        perfy_ipc::BUILD_ID
    );
    assert!(broker_text.contains(&admitted), "{broker_text}");
    // The record flow: the broker's status reached the provider, which reports the broker's reason.
    let line = collector_text
        .lines()
        .find(|l| l.contains("provider rmsdk:"))
        .unwrap_or_else(|| panic!("no rmsdk provider line: {collector_text}"));
    assert!(
        line.contains("BuiltWithoutFeature") || line.contains("NotPresent"),
        "{line}"
    );
    assert!(!line.contains("BrokerNotRunning"), "{line}");
}
