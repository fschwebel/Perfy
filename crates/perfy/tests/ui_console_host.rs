//! UI against the console host (docs/design/ui.md §6, testing.md §11): `perfy-collector --console` replays the
//! committed E2E trace at maximum speed on a `perfy-test-<uuid>` pipe; the UI's production data path (the pipe
//! `DataSource` on a worker thread, with the owner and PID checks) feeds a headless kittest harness, and the pages
//! are read through AccessKit. No window is opened. One test runs the console host on this PC's native sources
//! instead, without `--broker-pipe` (item 619).
//!
//! The collector executable is the workspace build's `perfy-collector.exe` next to this test's `deps` folder
//! (`cargo nextest run --workspace` builds it); the test fails with a clear message when it is missing.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use common::*;
use perfy::ui::app::App;
use perfy::ui::source::pipe::{Endpoint, PipeSource};
use perfy::ui::source::session::ThreadFeed;
use perfy_ipc::client::{ExpectedOwner, ServerCheck, ServerPid};
use perfy_wire::ui::ClientKind;
use std::io::{BufRead, BufReader, Write};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

const WAIT: Duration = Duration::from_secs(30);

fn collector_exe() -> PathBuf {
    perfy_testkit::built_artifact(
        "perfy-collector.exe",
        "build the workspace first (cargo build -p perfy-collector)",
    )
}

/// A console host replaying the committed trace on a fresh test pipe.
struct Host {
    child: Child,
    lines: mpsc::Receiver<String>,
    name: String,
    _dir: TempDir,
}

impl Host {
    fn start() -> Host {
        let replay = format!("replay:{}", trace_path().display());
        let host = Host::spawn(
            "console-host",
            &[
                "--source",
                &replay,
                "--replay-speed",
                "max",
                "--interval-s",
                "3600",
            ],
        );
        host.expect_line("replay finished: the pipe is served until the host is stopped");
        host
    }

    /// A console host reading this PC with the native source, without `--broker-pipe` (item 619).
    fn start_native() -> Host {
        let host = Host::spawn("console-host-native", &["--interval-s", "1"]);
        host.expect_line(": listening");
        host
    }

    /// A console host with the synthetic source, which reads no hardware (item 619 review).
    fn start_synthetic() -> Host {
        let host = Host::spawn(
            "console-host-synthetic",
            &["--source", "synthetic", "--interval-s", "1"],
        );
        host.expect_line(": listening");
        host
    }

    /// The console host with `args` after its data folder and test pipe.
    fn spawn(folder: &str, args: &[&str]) -> Host {
        let dir = TempDir::new(folder);
        let name = perfy_ipc::name::test_name();
        let mut child = Command::new(collector_exe())
            .arg("--console")
            .arg("--data-dir")
            .arg(dir.0.join("data"))
            .args(["--pipe", &name])
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .expect("the collector starts");
        let stdout = child.stdout.take().expect("stdout");
        let (send, lines) = mpsc::channel();
        std::thread::spawn(move || {
            for line in BufReader::new(stdout).lines().map_while(Result::ok) {
                let _ = send.send(line);
            }
        });
        Host {
            child,
            lines,
            name,
            _dir: dir,
        }
    }

    fn expect_line(&self, text: &str) {
        let deadline = Instant::now() + WAIT;
        loop {
            match self
                .lines
                .recv_timeout(deadline.saturating_duration_since(Instant::now()))
            {
                Ok(line) if line.contains(text) => return,
                Ok(_) => {}
                Err(_) => panic!("no line with {text:?} from the console host"),
            }
        }
    }

    /// The production check of a console host, plus the host's PID.
    fn endpoint(&self) -> Endpoint {
        Endpoint {
            name: self.name.clone(),
            check: ServerCheck {
                owner: ExpectedOwner::CurrentUser,
                pid: ServerPid::Is(self.child.id()),
            },
        }
    }
}

impl Drop for Host {
    fn drop(&mut self) {
        if let Some(stdin) = self.child.stdin.as_mut() {
            let _ = writeln!(stdin, "q");
        }
        let start = Instant::now();
        while matches!(self.child.try_wait(), Ok(None)) && start.elapsed() < Duration::from_secs(10)
        {
            std::thread::sleep(Duration::from_millis(20));
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// Steps the harness until `done` holds (the worker thread delivers data asynchronously).
fn run_until(h: &mut egui_kittest::Harness<'static, App>, what: &str, done: impl Fn(&App) -> bool) {
    let deadline = Instant::now() + WAIT;
    while !done(h.state()) {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(20));
        h.step();
    }
    h.run();
}

#[test]
fn os_now_shows_the_replayed_trace_last_values_over_the_pipe() {
    let trace = trace();
    let host = Host::start();
    let endpoint = host.endpoint();
    let feed = ThreadFeed::spawn(PipeSource::new(endpoint.clone()), |_| {}).expect("worker");
    let mut h = harness(app(Box::new(feed), DARK, None, Some(endpoint)));
    let last = last_tick(&trace);
    // Since M6b the replay also stores the online classifier's `label.*` series (source `analytics`): only the
    // trace's own series are counted.
    run_until(&mut h, "the last replayed tick", |app| {
        let replayed = app
            .model
            .series
            .values()
            .filter(|s| s.desc.key.source.as_str() != "analytics")
            .count();
        app.model.latest_tick == Some(last) && replayed == trace.header.series.len()
    });
    let connection = value_of(&h, "Connection");
    assert!(
        connection.starts_with("Console host running (pipe perfy-test-"),
        "{connection}"
    );
    // Drives and adapters idle over the trace are behind "n idle ... hidden" (UIR-21).
    open_idle(&mut h);
    // The energy meter's package power is under the CPU card's "Other values" (LUI-18).
    use egui_kittest::kittest::Queryable;
    h.get_by_label("Scheduler and counters").scroll_to_me();
    h.run();
    h.get_by_label("Scheduler and counters").click();
    h.run();
    // Each GPU's engine loads are collapsed (LUI-28).
    for i in 0..h
        .query_all_by_label("Engine loads and shared memory")
        .count()
    {
        let header = || {
            h.query_all_by_label("Engine loads and shared memory")
                .nth(i)
        };
        header().expect("a header").scroll_to_me();
        h.run();
        h.query_all_by_label("Engine loads and shared memory")
            .nth(i)
            .expect("a header")
            .click();
        h.run();
    }
    let expected = expected_now(h.state(), &trace);
    assert_eq!(expected.len(), trace.header.series.len());
    for (name, value) in expected {
        assert_eq!(value_of(&h, &name), value, "{name}");
    }
    // Wire v3 (UIR-39): the pipe's Processes message brings back the Processes card and the foreground item
    // (hidden without the message, UIR-D8).
    run_until(&mut h, "the process rows", |app| {
        matches!(&app.model.processes, Some(Ok(Some(_))))
    });
    assert!(has_value(&h, "Other processes"));
    assert!(has_value(&h, "Foreground application"));
    // About lists the replay source with its status.
    open(&mut h, "About");
    assert!(
        h.state()
            .model
            .status
            .as_ref()
            .is_some_and(|s| !s.sources.is_empty())
    );
    // History answers from the store through QuerySeries.
    open(&mut h, "Measurements");
    run_until(&mut h, "the Measurements answer", App::history_answered);
    // The legend table's maximum cell (UIR-14).
    assert!(value_of(&h, "Measurements CPU package 0: Load max").ends_with("\u{a0}%"));
    // Advice comes from the collector's store (wire v2): the day-0 checks, here without telemetry.
    open(&mut h, "Advice");
    run_until(&mut h, "the Advice answer", |app| app.advice_answered());
    assert!(value_of(&h, "Advice count").ends_with(" to act on"));
    // The details hold the window and the inventory of the collector's answer (DEC-210).
    egui_kittest::kittest::Queryable::get_by_label(&h, "Details").click();
    h.run();
    assert!(value_of(&h, "Advice window").starts_with("Period read: "));
}

#[test]
fn os_a_protocol_mismatch_is_shown_and_nothing_else_is_requested() {
    let host = Host::start();
    let endpoint = host.endpoint();
    let mut hello = perfy_ipc::client::hello(ClientKind::Ui);
    hello.proto_version = perfy_wire::ui::PROTO_VERSION + 1;
    let source = PipeSource::new(endpoint.clone()).with_hello(hello);
    let feed = ThreadFeed::spawn(source, |_| {}).expect("worker");
    let mut h = harness(app(Box::new(feed), LIGHT, None, Some(endpoint)));
    run_until(&mut h, "the refusal", |app| {
        matches!(
            app.model.connection,
            perfy::ui::model::Connection::Disconnected { .. }
        )
    });
    assert!(value_of(&h, "Connection").starts_with("Protocol mismatch"));
    assert!(h.state().model.series.is_empty());
}

/// Every name, value and description of the window's AccessKit tree under `node`.
fn texts_of(node: &egui_kittest::kittest::AccessKitNode<'_>, out: &mut Vec<String>) {
    out.extend(node.label());
    out.extend(node.value());
    out.extend(node.description());
    for c in node.children() {
        texts_of(&c, out);
    }
}

/// The texts of the page shown that say that the hardware sensors service is not installed.
fn service_not_installed(h: &egui_kittest::Harness<'static, App>, page: &str) -> Vec<String> {
    use egui_kittest::kittest::NodeT;
    let mut texts = Vec::new();
    texts_of(&h.root().accesskit_node(), &mut texts);
    texts
        .into_iter()
        .filter(|t| {
            let lower = t.to_lowercase();
            lower.contains("hardware sensors service") && lower.contains("not installed")
        })
        .map(|t| format!("{page}: {t}"))
        .collect()
}

/// Item 619 (BC-3787): a console host started without `--broker-pipe` lists the Ryzen Master SDK and PawnIO with its
/// own reason, and Now, Components and About word that state. Before, it listed neither, and the window read the
/// missing entries as "Hardware sensors service not installed" on Now and "Perfy's hardware sensors service is not
/// installed" on Components, whether or not the service was installed.
#[test]
fn os_a_console_host_without_a_broker_pipe_is_never_called_a_service_not_installed() {
    let host = Host::start_native();
    let endpoint = host.endpoint();
    let feed = ThreadFeed::spawn(PipeSource::new(endpoint.clone()), |_| {}).expect("worker");
    let mut h = harness(app(Box::new(feed), DARK, None, Some(endpoint)));
    // Components judges the CPU's and the board's lines from the inventory.
    run_until(&mut h, "the status, the inventory and a live tick", |app| {
        app.model.latest_tick.is_some()
            && matches!(app.model.inventory.as_ref(), Some(Some(_)))
            && app
                .model
                .status
                .as_ref()
                .is_some_and(|s| !s.sources.is_empty())
    });
    tall(&mut h);
    let mut found = service_not_installed(&h, "Now");
    open_components(&mut h);
    found.extend(service_not_installed(&h, "Components"));
    open(&mut h, "About");
    found.extend(service_not_installed(&h, "About"));
    assert_eq!(found, Vec::<String>::new());
}

/// Item 619 review (BC-3786): a console host of another source than native (here synthetic) reads no hardware and
/// lists neither the Ryzen Master SDK nor PawnIO; on a console host's window the window reads their absence as not
/// read by this console collector. Before, with no inventory the CPU's lines read as AMD's, and Now said "Hardware
/// sensors service not installed" 8 times whether or not the service was installed.
#[test]
fn os_a_console_host_of_another_source_is_never_called_a_service_not_installed() {
    let host = Host::start_synthetic();
    let endpoint = host.endpoint();
    let feed = ThreadFeed::spawn(PipeSource::new(endpoint.clone()), |_| {}).expect("worker");
    let mut h = harness(app(Box::new(feed), DARK, None, Some(endpoint)));
    run_until(&mut h, "the status and a live tick", |app| {
        app.model.latest_tick.is_some()
            && app
                .model
                .status
                .as_ref()
                .is_some_and(|s| !s.sources.is_empty())
    });
    tall(&mut h);
    let mut found = service_not_installed(&h, "Now");
    open_components(&mut h);
    found.extend(service_not_installed(&h, "Components"));
    open(&mut h, "About");
    found.extend(service_not_installed(&h, "About"));
    assert_eq!(found, Vec::<String>::new());
}
