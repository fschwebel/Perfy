//! Behaviour of the command-line entry point of `perfy`.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::process::Command;

fn run(args: &[&str]) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_perfy"))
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
        format!("perfy {}", perfy_model::build::version_text())
    );
}

#[test]
fn unknown_command_exits_with_usage_error() {
    let out = run(&["no-such-command"]);
    assert_eq!(out.status.code(), Some(2));
    // Item 447: it said the command was "not implemented yet".
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(
        err.contains("unknown command \"no-such-command\"") && err.contains("perfy --help"),
        "{err}"
    );
}

/// HR-1: the hardware report is the current state, so a time is a usage error, refused before any connection.
#[test]
fn the_hardware_report_refuses_a_time() {
    let out = run(&["report", "--hardware", "--at", "2026-10-04T12:00:00Z"]);
    assert_eq!(out.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&out.stderr).contains("--at applies to the advice report"));
}

/// glutin loads the OpenGL library named by this variable; the window refuses to start instead
/// (glutin audit condition, M5.0.2). The check runs before any window is created.
#[test]
fn ui_refuses_an_opengl_library_override() {
    let out = Command::new(env!("CARGO_BIN_EXE_perfy"))
        .arg("ui")
        .env("GLUTIN_WGL_OPENGL_DLL", "not-a-real-library.dll")
        .output()
        .expect("the binary starts");
    assert_eq!(out.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&out.stderr).contains("GLUTIN_WGL_OPENGL_DLL is set"));
}

/// Without arguments (the Start-menu shortcut, SG2-30) `perfy` takes the window path, not the help (B2-F04):
/// the same pre-window refusal proves it without opening a window.
#[test]
fn no_argument_takes_the_window_path() {
    let out = Command::new(env!("CARGO_BIN_EXE_perfy"))
        .env("GLUTIN_WGL_OPENGL_DLL", "not-a-real-library.dll")
        .output()
        .expect("the binary starts");
    assert_eq!(out.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&out.stderr).contains("GLUTIN_WGL_OPENGL_DLL is set"));
}
