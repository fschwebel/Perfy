//! Regression (SG1-F10): the static imports of `perfy-probe` resolve from System32 only.
//!
//! `windows-link` imports `pdh.dll`, `wlanapi.dll` and the other source DLLs statically (raw-dylib), and
//! the loader resolves them, like `VCRUNTIME140.dll`, before `main()` can restrict the DLL search. The
//! executable is linked with `/DEPENDENTLOADFLAG:0x800` (LOAD_LIBRARY_SEARCH_SYSTEM32), so a DLL planted
//! next to it is never loaded. The planted files are not PE images: if the loader reached one, the
//! process would fail to start (STATUS_INVALID_IMAGE_FORMAT) instead of printing its version.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use perfy_testkit::TestDir;
use std::process::Command;

#[test]
fn dlls_planted_next_to_the_probe_are_not_loaded() {
    // Item 414 (BC-3187): were a planted file reached, the loader would stop the copy before its `main` on a Bad
    // Image dialog that waits for a click, unless the copy inherited the dialogs off: it inherits this process's mode,
    // so such a failure ends the copy with its status at once.
    perfy_win::errormode::turn_off_dialogs();
    let dir = TestDir::new("probe-planted-dll");
    let exe = dir.join("perfy-probe.exe");
    std::fs::copy(env!("CARGO_BIN_EXE_perfy-probe"), &exe).expect("copy the probe");
    for name in [
        "pdh.dll",
        "wlanapi.dll",
        "iphlpapi.dll",
        "cfgmgr32.dll",
        "powrprof.dll",
        "VCRUNTIME140.dll",
    ] {
        std::fs::write(dir.join(name), b"planted, not a PE image").expect("plant");
    }
    let out = Command::new(&exe)
        .arg("--version")
        .current_dir(dir.path())
        .output()
        .expect("the copy starts");
    assert!(
        out.status.success(),
        "exit {:?}: a planted DLL was loaded",
        out.status.code().map(|c| format!("{:#010x}", c as u32))
    );
    assert!(String::from_utf8_lossy(&out.stdout).starts_with("perfy-probe "));
}
