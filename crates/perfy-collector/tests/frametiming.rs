//! The console host's frame timing (M8): `--frame-target` reaches the provider set. On a machine without the
//! FrameTiming feature (no installed PresentMon), the host runs without the provider and says why; the capture
//! itself is tested in `perfy-collect` (`frametiming_child.rs`, `presentmon_hw.rs`).

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use perfy_testkit::TestDir;
use std::process::{Command, Stdio};

#[test]
fn a_frame_target_without_the_installed_presentmon_is_reported_and_the_host_runs_on() {
    // The pinned file name, not a copy of it: an installed older release is not the pinned file, and the host
    // refuses it like a missing one.
    let installed = std::path::Path::new(r"C:\Program Files\Perfy")
        .join(perfy_collect::frametiming::pin::FILE_NAME)
        .is_file();
    let dir = TestDir::new("collector-frame-target");
    let out = Command::new(env!("CARGO_BIN_EXE_perfy-collector"))
        .arg("--console")
        .arg("--data-dir")
        .arg(dir.join("data"))
        .args(["--interval-s", "1", "--duration-s", "2", "--frame-target"])
        .arg(std::process::id().to_string())
        .stdin(Stdio::null())
        .output()
        .expect("the binary starts");
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{stdout}\n{stderr}");
    if installed {
        // The provider runs; its series are registered.
        assert!(
            !stderr.contains("provider presentmon not started"),
            "{stderr}"
        );
    } else {
        assert!(
            stderr.contains("provider presentmon not started")
                && stderr.contains("FrameTiming feature"),
            "{stderr}"
        );
    }
}

#[test]
fn a_frame_target_needs_the_native_source() {
    let dir = TestDir::new("collector-frame-target-source");
    let out = Command::new(env!("CARGO_BIN_EXE_perfy-collector"))
        .arg("--console")
        .arg("--data-dir")
        .arg(dir.join("data"))
        .args(["--source", "none", "--frame-target", "4"])
        .stdin(Stdio::null())
        .output()
        .expect("the binary starts");
    assert_eq!(out.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&out.stderr).contains("only with --source native"));
}
