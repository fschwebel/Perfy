//! Behaviour of the command-line entry point of `perfy-agent`.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::process::Command;

fn run(args: &[&str]) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_perfy-agent"))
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
        format!("perfy-agent {}", perfy_model::build::version_text())
    );
}

/// CP.1: the NVML probe writes its report to a new file and never overwrites one (any machine: with or without an
/// NVIDIA GPU, the report names what it found).
#[test]
fn the_nvml_probe_writes_a_new_report_file_once() {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let path = std::env::temp_dir().join(format!(
        "perfy-test-nvml-{}-{nanos}.json",
        std::process::id()
    ));
    let path_text = path.to_str().unwrap().to_owned();
    let out = run(&["--probe-nvml", &path_text]);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let report = std::fs::read_to_string(&path).unwrap();
    assert!(
        report.starts_with("{\"schema\":\"perfy-nvml-probe/1\""),
        "{report}"
    );
    assert!(report.is_ascii());
    let again = run(&["--probe-nvml", &path_text]);
    assert_eq!(
        again.status.code(),
        Some(1),
        "an existing file is never overwritten"
    );
    assert_eq!(std::fs::read_to_string(&path).unwrap(), report);
    std::fs::remove_file(&path).unwrap();
}

#[test]
fn unknown_command_exits_with_usage_error() {
    let out = run(&["no-such-command"]);
    assert_eq!(out.status.code(), Some(2));
}
