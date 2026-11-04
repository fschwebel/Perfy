//! Behaviour of the command-line entry point of `perfy-collector`.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::process::Command;

fn run(args: &[&str]) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_perfy-collector"))
        .args(args)
        .output()
        .expect("the binary starts")
}

#[test]
fn version_prints_name_and_version() {
    let out = run(&["--version"]);
    assert!(out.status.success());
    assert_eq!(
        String::from_utf8_lossy(&out.stdout).trim(),
        format!("perfy-collector {}", perfy_model::build::version_text())
    );
}

#[test]
fn unknown_command_exits_with_usage_error() {
    let out = run(&["no-such-command"]);
    assert_eq!(out.status.code(), Some(2));
}

#[test]
fn help_prints_the_usage() {
    let out = run(&["--help"]);
    assert!(out.status.success());
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(text.contains("perfy-collector --console --data-dir <dir>"));
    assert!(text.contains("perfy-collector query --data-dir <dir> history <metric>"));
}

#[test]
fn usage_errors_print_the_usage_on_stderr() {
    for args in [
        &["--console"][..],
        &["--console", "--data-dir", "C:\\x", "--bogus"],
        &["query", "--data-dir", "C:\\x"],
        &["query", "--data-dir", "C:\\x", "history"],
    ] {
        let out = run(args);
        assert_eq!(out.status.code(), Some(2), "{args:?}");
        assert!(out.stdout.is_empty(), "{args:?}");
        assert!(
            String::from_utf8_lossy(&out.stderr).contains("Usage:"),
            "{args:?}"
        );
    }
}

/// `doctor` exits with 2 on a usage error and with 1 when it cannot read the data directory or finds a
/// problem (a file that is not a Perfy database here); the report goes to standard output.
#[test]
fn doctor_exit_codes() {
    assert_eq!(run(&["doctor"]).status.code(), Some(2));
    let dir = perfy_testkit::TestDir::new("collector-doctor-exit");
    let missing = dir.join("missing");
    let out = run(&["doctor", "--data-dir", missing.to_str().expect("path")]);
    assert_eq!(out.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&out.stderr).contains("does not exist"));
    let data = dir.join("data");
    std::fs::create_dir(&data).expect("data directory");
    std::fs::write(data.join("perfy.db"), b"not a database at all").expect("foreign file");
    let out = run(&["doctor", "--data-dir", data.to_str().expect("path")]);
    assert_eq!(out.status.code(), Some(1));
    let report = String::from_utf8_lossy(&out.stdout);
    assert!(
        report.contains("store: cannot open the database"),
        "{report}"
    );
    assert!(String::from_utf8_lossy(&out.stderr).contains("doctor found"));
}
