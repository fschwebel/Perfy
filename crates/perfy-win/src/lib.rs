//! Operating-system FFI for Perfy: safe wrappers over the Win32 and WDK APIs (PDH, NtQuerySystemInformation,
//! energy meter, D3DKMT, storage IOCTLs, power state and battery queries, IP Helper, SMBIOS, security
//! descriptors, Authenticode, verified vendor-DLL loading, named pipes, services, console control events,
//! monitor work areas, time zones, the user's display language, the user's installed packages, the window's
//! error message box).
//!
//! Allowed dependencies: `windows-sys` (+ `windows-link`) only, no other Perfy crate.
//! `unsafe` is allowed here; every unsafe block carries a `// SAFETY:` justification.

// The panic lints (unwrap_used, expect_used, panic) are denied in [workspace.lints] (DEC-136, LINT-2).
#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used, clippy::panic))]

pub mod account;
pub mod accounting;
pub mod affinity;
pub mod battery;
pub mod busmutex;
pub mod bytes;
pub mod clock;
pub mod comsec;
pub mod console;
pub mod cpu;
pub mod d3dkmt;
pub mod device;
pub mod devnotify;
pub mod dialog;
pub mod display;
pub mod dll;
pub mod emi;
pub mod error;
pub mod errormode;
pub mod etw;
pub mod eventlog;
pub mod exposure;
pub mod fsobj;
pub mod gamestore;
pub mod groups;
pub mod helper;
pub mod hid;
pub mod installed;
pub mod locale;
pub mod memory;
pub mod msi;
pub mod net;
pub mod netpath;
pub mod nt;
pub mod oscheck;
pub mod outfile;
pub mod package;
pub mod pci;
pub mod pdh;
pub mod pe;
pub mod pipe;
pub mod power;
pub mod privilege;
pub mod process;
pub mod reg;
pub mod regsetup;
pub mod rstmgr;
pub mod sched;
pub mod scm;
pub mod sddl;
pub mod secdesc;
pub mod selfproc;
pub mod service;
pub mod session;
pub mod sha256;
pub mod shellprop;
pub mod smbios;
pub mod storage;
pub mod suspend;
pub mod svcreg;
pub mod svcsetup;
pub mod systemlog;
pub mod token;
pub mod trust;
pub mod tz;
pub mod usb;
pub mod vendor;
pub mod volume;
pub mod window;
pub mod wlan;
pub mod workarea;

pub use error::{CodeKind, Error, Result};

/// Test support: runs one test of this test binary alone in a new process (SG1S-F09). A test that
/// asserts a DLL is not loaded yet holds only in a process where no other test ran: nextest gives each
/// test its own process, `cargo test` runs them all in one.
#[cfg(test)]
pub(crate) mod fresh {
    const ENV: &str = "PERFY_WIN_FRESH_TEST";

    /// `true` in the process that [`run`] started for the test `name`.
    pub fn is_child(name: &str) -> bool {
        std::env::var(ENV).is_ok_and(|v| v == name)
    }

    /// Runs the test `name` (its full path in this binary) alone in a new process of this test binary
    /// and panics with its output unless exactly that one test ran and passed.
    pub fn run(name: &str) {
        let out = std::process::Command::new(std::env::current_exe().expect("test binary"))
            .args([name, "--exact", "--nocapture", "--test-threads", "1"])
            .env(ENV, name)
            .output()
            .expect("the child test process");
        let stdout = String::from_utf8_lossy(&out.stdout);
        assert!(
            out.status.success() && stdout.contains("test result: ok. 1 passed"),
            "{name} in its own process:\n{stdout}\n{}",
            String::from_utf8_lossy(&out.stderr)
        );
    }
}
