//! `perfy-collector --service` started outside the service control manager (architecture.md §3.1.1): it exits
//! with code 1063 (ERROR_FAILED_SERVICE_CONTROLLER_CONNECT) and a message naming the console host, before
//! touching any file.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::process::Command;

#[test]
fn service_mode_outside_the_scm_exits_1063_without_touching_the_tree() {
    let root = std::path::Path::new(r"C:\ProgramData\Perfy");
    let existed = root.exists();
    let out = Command::new(env!("CARGO_BIN_EXE_perfy-collector"))
        .arg("--service")
        .output()
        .expect("run perfy-collector --service");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(1063), "{stderr}");
    assert!(
        stderr.contains("not started by the service control manager (error 1063")
            && stderr.contains("--console --data-dir"),
        "{stderr}"
    );
    assert!(out.stdout.is_empty());
    assert_eq!(root.exists(), existed, "the service tree was not created");
}
