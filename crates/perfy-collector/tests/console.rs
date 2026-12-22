//! The console host as a process: it creates the data directory and the database, prints status lines,
//! and stops cleanly at the end of `--duration-s` or on the line `q` on standard input.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use perfy_testkit::TestDir;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::Path;
use std::process::{Child, Command, Output, Stdio};
use std::time::{Duration, Instant};

fn exe() -> Command {
    Command::new(env!("CARGO_BIN_EXE_perfy-collector"))
}

fn query(dir: &Path, q: &str) -> Output {
    exe()
        .arg("query")
        .arg("--data-dir")
        .arg(dir)
        .arg(q)
        .output()
        .expect("the binary starts")
}

/// Waits for the child to exit, killing it after `limit`.
fn wait(child: &mut Child, limit: Duration) -> std::process::ExitStatus {
    let start = Instant::now();
    loop {
        if let Some(status) = child.try_wait().expect("try_wait") {
            return status;
        }
        if start.elapsed() > limit {
            let _ = child.kill();
            panic!("the console host did not stop within {limit:?}");
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn the_host_runs_for_the_given_duration_and_stops_cleanly() {
    let dir = TestDir::new("collector-console-duration");
    let data = dir.join("data");
    let out = exe()
        .arg("--console")
        .arg("--data-dir")
        .arg(&data)
        .args(["--source", "none", "--interval-s", "1", "--duration-s", "3"])
        .stdin(Stdio::null())
        .output()
        .expect("the binary starts");
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        out.status.success(),
        "{stdout}\n{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(stdout.contains("console host: data directory"), "{stdout}");
    // BC-2891: a status line within the run, whatever its uptime: under load the host loop's first status came at
    // 2 s, and with a 2 s run the line of 00:00:01 was missing. BC-3654: the status line waits for the writer thread
    // at most the service's 2 s, and a loaded PC can delay the thread past it; the line then says so, and the counts
    // are checked on the stop line, which waits for them.
    assert!(
        stdout.lines().any(|l| (l.contains(" up 00:00:0")
            && l.contains(" | series 0 | frames 0 ok, 0 rejected"))
            || l.contains(" the writer thread is busy")),
        "{stdout}"
    );
    assert!(
        stdout
            .lines()
            .any(|l| l.starts_with("stopped (duration reached) after ")
                && l.contains(": 0 frame(s) accepted, 0 rejected;")),
        "{stdout}"
    );
    assert!(data.join("perfy.db").is_file());
    let series = query(&data, "series");
    assert!(series.status.success());
    assert_eq!(
        String::from_utf8_lossy(&series.stdout).lines().next(),
        Some("0 series in 0 sample group(s)")
    );
}

/// The native providers of any Windows 11 PC (at least CPU and memory) sample into the store, and the inventory
/// snapshot of the start is stored.
#[test]
fn os_the_native_source_records_this_machine() {
    let dir = TestDir::new("collector-console-native");
    let data = dir.join("data");
    let out = exe()
        .arg("--console")
        .arg("--data-dir")
        .arg(&data)
        .args(["--interval-s", "1", "--duration-s", "3"])
        .stdin(Stdio::null())
        .output()
        .expect("the binary starts");
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        out.status.success(),
        "{stdout}\n{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stopped = stdout
        .lines()
        .find(|l| l.starts_with("stopped (duration reached)"))
        .unwrap_or_else(|| panic!("no stop line: {stdout}"));
    // The stop line waits up to 60 s for the writer's counters (BC-3654), longer than a loaded PC delays it.
    assert!(
        stopped.contains(", 0 rejected") && !stopped.contains(": 0 frame(s) accepted"),
        "{stdout}"
    );
    let now = query(&data, "now");
    let now = String::from_utf8_lossy(&now.stdout);
    for metric in ["cpu.busy", "mem.available"] {
        assert!(now.contains(metric), "{metric} missing: {now}");
    }
    // The inventory thread stored the start snapshot (M2b.11).
    let view = perfy_store::view::StoreView::open(&data.join("perfy.db")).expect("view");
    let snapshot = view
        .latest_inventory()
        .expect("inventory")
        .expect("a start snapshot");
    for key in ["pagefile.mode", "path.entries", "wsl.config"] {
        assert!(snapshot.get(key).is_some(), "{key} missing");
    }
}

#[test]
fn q_on_standard_input_stops_the_host() {
    let dir = TestDir::new("collector-console-stdin");
    let mut child = exe()
        .arg("--console")
        .arg("--data-dir")
        .arg(dir.join("data"))
        .args(["--source", "none", "--interval-s", "3600"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("the binary starts");
    let mut stdout = BufReader::new(child.stdout.take().expect("stdout"));
    let mut first = String::new();
    stdout.read_line(&mut first).expect("first line");
    assert!(first.contains("console host"), "{first}");
    let mut stdin = child.stdin.take().expect("stdin");
    writeln!(stdin, "status?").expect("write");
    writeln!(stdin, "q").expect("write");
    let status = wait(&mut child, Duration::from_secs(20));
    assert!(status.success());
    let mut rest = String::new();
    stdout.read_to_string(&mut rest).expect("rest");
    assert!(rest.contains("stopped (stop requested)"), "{rest}");
    let mut stderr = String::new();
    child
        .stderr
        .take()
        .expect("stderr")
        .read_to_string(&mut stderr)
        .expect("stderr");
    assert!(stderr.contains("unknown command \"status?\""), "{stderr}");
}

#[test]
fn a_refused_data_directory_is_an_error() {
    let out = exe()
        .args(["--console", "--data-dir", "relative", "--duration-s", "1"])
        .output()
        .expect("the binary starts");
    assert_eq!(out.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&out.stderr).contains("absolute path"));
    assert!(!Path::new("relative").exists());
}

#[test]
fn a_foreign_database_is_refused_and_left_unchanged() {
    let dir = TestDir::new("collector-console-foreign");
    let db = dir.join("perfy.db");
    std::fs::write(&db, b"not a database at all, just text").expect("write");
    let out = exe()
        .arg("--console")
        .arg("--data-dir")
        .arg(dir.path())
        .args(["--duration-s", "1"])
        .output()
        .expect("the binary starts");
    assert_eq!(out.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&out.stderr).contains("cannot open the database"));
    assert_eq!(
        std::fs::read(&db).expect("read"),
        b"not a database at all, just text"
    );
}
