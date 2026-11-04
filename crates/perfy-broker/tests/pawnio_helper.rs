//! M9.5 measurement on this machine (hw tier, non-elevated): the real `perfy-broker --helper pawnio`, created as the
//! broker creates it (a helper job, the helper mitigation set with the dynamic-code prohibition and the Win32k
//! disable at creation, a System32-only `PATH`, two pipes), removes its privileges, loads the installed
//! `PawnIOLib.dll` through the verified loader with the pinned hash, version and signer, audits its modules, and
//! then refuses a modules folder that is not admin-only. It stops there: no bus mutex is opened, the PawnIO device
//! is never opened and no module reaches the driver.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use perfy_model::status::ReasonCode;
use perfy_win::helper::{Job, JobLimits, Optional, mitigation_policy, spawn_piped};
use perfy_wire::broker::{Body, RECORD_LEN, Record, State, Status};

/// The installed PawnIO folder on this machine (docs/security/dependencies.md §11.2).
const PAWNIO_DIR: &str = r"C:\Program Files\PawnIO";

#[test]
fn hw_the_pawnio_helper_loads_pawniolib_under_its_mitigations_and_refuses_an_unsafe_modules_folder()
{
    let exe = env!("CARGO_BIN_EXE_perfy-broker");
    let exe = exe.strip_prefix(r"\\?\").unwrap_or(exe);
    let cwd = std::path::Path::new(exe)
        .parent()
        .unwrap()
        .to_str()
        .unwrap()
        .to_owned();
    // A modules folder this user owns, holding a file of the pinned name: refused for its ACL before any read.
    let modules = std::env::temp_dir().join(format!(
        "perfy-test-pawnio-modules-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir(&modules).unwrap();
    std::fs::write(modules.join("LpcIO.bin"), b"not a module").unwrap();
    let modules_text = modules.to_str().unwrap().to_owned();
    let root = std::env::var("SystemRoot").unwrap();
    let path = format!(r"{root}\System32;{root}");
    let me = perfy_win::token::process_user_sid().unwrap();
    let job = Job::new(JobLimits::helper(25)).unwrap();
    let policy = mitigation_policy(Optional {
        prohibit_dynamic_code: true,
        win32k_disable: true,
    });
    let (helper, mut channel) = spawn_piped(
        exe,
        &[
            "--helper",
            "pawnio",
            "--modules-dir",
            &modules_text,
            "--pawnio-dir",
            PAWNIO_DIR,
        ],
        &cwd,
        &[("SystemRoot", root.as_str()), ("PATH", path.as_str())],
        &job,
        policy,
        &format!("O:{me}D:P(A;;FA;;;{me})"),
    )
    .unwrap();
    let mut statuses: Vec<Status> = Vec::new();
    let mut buf = [0u8; RECORD_LEN];
    while channel.records.read_exact(&mut buf).unwrap() {
        let r = Record::decode(&buf).unwrap();
        if let Body::Status(s) = r.body {
            statuses.push(s);
        }
    }
    let code = helper.wait(30_000).unwrap().unwrap();
    let _ = std::fs::remove_dir_all(&modules);
    println!("exit {code}; statuses {statuses:#?}");
    assert!(
        statuses
            .iter()
            .any(|s| s.state == State::Starting
                && s.detail.starts_with("PawnIOLib loaded and audited")),
        "{statuses:?}"
    );
    let last = statuses.last().unwrap();
    assert_eq!(
        (last.state, last.reason),
        (State::Unavailable, Some(ReasonCode::UnsafeDirectoryAcl)),
        "{last:?}"
    );
    assert!(last.detail.contains("LpcIO.bin"), "{last:?}");
    assert_eq!(code, 6, "exit::FAILED");
}
