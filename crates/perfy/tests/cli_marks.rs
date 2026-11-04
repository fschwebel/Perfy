//! `perfy mark` and `perfy run` against a console host (`perfy-collector --console --source synthetic` on a
//! `perfy-test-<uuid>` pipe, non-elevated): the exit codes, the stored-marks message and the command's exit
//! code passed through. What the collector stores (the events with the caller's SID) is tested in
//! `perfy-collector` (`tests/ipc.rs`).

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use common::TempDir;
use std::io::{BufRead, BufReader, Write};
use std::path::PathBuf;
use std::process::{Child, Command, Output, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

fn collector_exe() -> PathBuf {
    let exe = std::env::current_exe().expect("test executable");
    let dir = exe
        .parent()
        .and_then(|deps| deps.parent())
        .expect("target profile folder");
    let collector = dir.join("perfy-collector.exe");
    assert!(
        collector.is_file(),
        "{} is missing: build the workspace first (cargo build -p perfy-collector)",
        collector.display()
    );
    collector
}

/// A console host with the synthetic source on a fresh test pipe.
struct Host {
    child: Child,
    name: String,
    _dir: TempDir,
}

impl Host {
    fn start() -> Host {
        let dir = TempDir::new("cli-marks");
        let name = perfy_ipc::name::test_name();
        let mut child = Command::new(collector_exe())
            .arg("--console")
            .arg("--data-dir")
            .arg(dir.0.join("data"))
            .args([
                "--pipe",
                &name,
                "--source",
                "synthetic",
                "--interval-s",
                "3600",
            ])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .expect("the collector starts");
        let stdout = child.stdout.take().expect("stdout");
        let (send, lines) = mpsc::channel::<String>();
        std::thread::spawn(move || {
            for line in BufReader::new(stdout).lines().map_while(Result::ok) {
                let _ = send.send(line);
            }
        });
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            match lines.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
                Ok(line) if line.contains("listening") => break,
                Ok(_) => {}
                Err(_) => panic!("the console host did not listen"),
            }
        }
        Host {
            child,
            name,
            _dir: dir,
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

fn perfy(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_perfy"))
        .args(args)
        .output()
        .expect("perfy starts")
}

fn text(out: &Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    )
}

#[test]
fn os_marks_are_stored_and_run_passes_the_command_exit_code_through() {
    let host = Host::start();
    let out = perfy(&["mark", "start", "bench 1", "--pipe", &host.name]);
    assert_eq!(out.status.code(), Some(0), "{}", text(&out));
    assert!(text(&out).contains("start of \"bench 1\" stored"));
    let out = perfy(&["mark", "stop", "bench 1", "--pipe", &host.name]);
    assert_eq!(out.status.code(), Some(0), "{}", text(&out));
    let out = perfy(&[
        "run",
        "--label",
        "exit-seven",
        "--pipe",
        &host.name,
        "--",
        r"C:\Windows\System32\cmd.exe",
        "/d",
        "/c",
        "exit 7",
    ]);
    assert_eq!(out.status.code(), Some(7), "{}", text(&out));
    let t = text(&out);
    assert!(t.contains("perfy run: exit-seven: wall "), "{t}");
    assert!(t.contains("exit code 7; marks stored"), "{t}");
    assert!(
        !t.contains("not measured"),
        "the job accounts the tree: {t}"
    );
}

/// DEC-172 (Q4): the start mark of `perfy run --workload render` (code 5, with `perfy`'s own root) is accepted as it
/// is, not stored again without its root; that it opens a RENDER root is tested in `perfy-collector`
/// (`ipc::tests::a_render_start_mark_opens_a_render_root_of_the_caller_only`).
#[test]
fn os_run_with_the_render_workload_stores_its_marks_with_the_tree() {
    let host = Host::start();
    let out = perfy(&[
        "run",
        "--workload",
        "render",
        "--label",
        "render-zero",
        "--pipe",
        &host.name,
        "--",
        r"C:\Windows\System32\cmd.exe",
        "/d",
        "/c",
        "exit 0",
    ]);
    assert_eq!(out.status.code(), Some(0), "{}", text(&out));
    let t = text(&out);
    assert!(t.contains("exit code 0; marks stored"), "{t}");
    assert!(!t.contains("not tagged"), "{t}");
}

#[test]
fn os_run_still_runs_the_command_without_a_collector() {
    let name = perfy_ipc::name::test_name();
    let out = perfy(&[
        "run",
        "--label",
        "offline",
        "--pipe",
        &name,
        "--",
        r"C:\Windows\System32\cmd.exe",
        "/d",
        "/c",
        "exit 3",
    ]);
    assert_eq!(out.status.code(), Some(3), "{}", text(&out));
    let t = text(&out);
    assert!(t.contains("the start mark was not stored"), "{t}");
    assert!(t.contains("the stop mark was not stored"), "{t}");
    let out = perfy(&["mark", "start", "x", "--pipe", &name]);
    assert_eq!(out.status.code(), Some(1), "{}", text(&out));
    assert!(text(&out).contains("Service not running"), "{}", text(&out));
}

#[test]
fn bad_command_lines_are_usage_errors() {
    for args in [
        &["mark"][..],
        &["mark", "start"],
        &["mark", "start", "a;b"],
        &["run", "--label", "x"],
        &["run", "--", "cmd"],
        &["run", "--workload", "build", "--label", "x", "--", "cmd"],
        &["mark", "start", "x", "--pipe", "Perfy.Ui.v1"],
    ] {
        let out = perfy(args);
        assert_eq!(out.status.code(), Some(2), "{args:?}: {}", text(&out));
    }
    let help = perfy(&["--help"]);
    assert!(help.status.success());
    assert!(
        String::from_utf8_lossy(&help.stdout)
            .contains("perfy run [--workload render] --label <label> --")
    );
}
