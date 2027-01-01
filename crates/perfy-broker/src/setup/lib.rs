//! `perfy_setup.dll`: the custom actions of Perfy's MSI (M3b, architecture.md §7.4, threat model §9.8).
//!
//! One first-party DLL, streamed from the package's Binary table (`PerfySetup`) and run by Windows Installer
//! as deferred, rollback or commit actions without impersonation (types 3073, 3329 and 3585). Every export
//! takes the install handle and returns `ERROR_SUCCESS` (0) or `ERROR_INSTALL_FAILURE` (1603):
//!
//! | Export | Mode | Job |
//! |---|---|---|
//! | `PerfyConfigure` / `PerfyConfigureRollback` | deferred / rollback | reader, `HKLM\SOFTWARE\Perfy`, data tree, 558, collector failure actions and read-back |
//! | `PerfyFrameTimingOn` / `...Rollback` | deferred / rollback | 559 membership, restart of a running collector |
//! | `PerfyFrameTimingOff` / `...Rollback` | deferred / rollback | 559 removed, restart |
//! | `PerfyBrokerOn` / `...Rollback` | deferred / rollback | `RMSDK_DIR` validated (the pinned SDK folder only) and written as `RmsdkDir`; `PAWNIO_DIR`, optional, validated (the pinned PawnIO folder only) and written as `PawnioDir` (M9.12); broker failure actions and read-back, restart of a running collector |
//! | `PerfyBrokerOff` / `...Rollback` | deferred / rollback | `RmsdkDir` and `PawnioDir` removed (admin feature change); the helper-image leftovers removed (R475-F8) |
//! | `PerfyUnconfigure` / `...Rollback` | deferred / rollback | memberships and reader removed; the helper-image leftovers removed (R475-F8) |
//! | `PerfyServicesRollback` | rollback | the settings that Windows Installer does not give back to a service it deleted (item 732) |
//! | `PerfyPurge` | commit | trusted data tree and trusted quarantine folders deleted (`PERFY_PURGE=1`); a tree kept fails it (R475-F2) |
//! | `PerfyCommit` | commit | journal cleared; key deleted after a real uninstall, except the broker's safety marks (484) |
//!
//! Code rules (SG2-33, SG2-34): the only input is `CustomActionData` (bounded and parsed strictly, `data`)
//! and the run mode, which must be the one the export is written for; no environment variable, current
//! directory, relative path, temporary folder, process creation, window or COM; logs only through
//! `MsiProcessMessage`; a panic is caught at the export and returns 1603. Every export first replaces std's
//! default panic hook, which would read `RUST_BACKTRACE` and load `dbghelp.dll` by its bare name to capture a
//! backtrace, with one that only records the message for the log (C2-F02). The C runtime is linked statically
//! (`build.rs`), so the DLL imports only system DLLs (`cargo xtask msi` checks the import and export tables and
//! the imported functions).

#![deny(unsafe_code)]
// The panic lints (unwrap_used, expect_used, panic) are denied in [workspace.lints] (DEC-136, LINT-2).

mod data;
mod helpers;
mod jobs;
mod plan;
mod system;
mod tree;

#[cfg(test)]
#[path = "../source_scan_tests.rs"]
mod source_scan_tests;

use perfy_win::msi::{RunMode, Session};
use std::panic::{AssertUnwindSafe, PanicHookInfo, catch_unwind};
use std::sync::{Mutex, Once};

/// `ERROR_INSTALL_FAILURE`.
const FAILURE: u32 = 1603;

/// At most this many characters of a panic message reach the MSI log.
const PANIC_TEXT_MAX: usize = 300;

type Job = fn(&jobs::Ctx, &str) -> Result<(), String>;

static HOOK: Once = Once::new();
/// The location and message of the last panic, recorded by [`record_panic`] and taken by [`guarded`].
static LAST_PANIC: Mutex<Option<String>> = Mutex::new(None);

/// Replaces std's default panic hook, once per process and before any job code runs. The default hook reads
/// `RUST_BACKTRACE` from the environment and, when it is set, captures a backtrace, which loads `dbghelp.dll`
/// by its bare name (SG2-34, C2-F02). This DLL is the only user of its own copy of std, so the hook affects
/// nothing else in the custom-action server.
fn install_panic_hook() {
    HOOK.call_once(|| std::panic::set_hook(Box::new(record_panic)));
}

/// The replacement hook: no environment read, no backtrace, no output, no allocation beyond the message.
/// `try_lock`, so that a panic while the slot is held can never block.
fn record_panic(info: &PanicHookInfo<'_>) {
    let payload = info.payload();
    let message = payload
        .downcast_ref::<&str>()
        .copied()
        .or_else(|| payload.downcast_ref::<String>().map(String::as_str))
        .unwrap_or("(no message)");
    // The file name only: a dependency's source path would name the build account's profile.
    let location = info
        .location()
        .map(|l| {
            let file = l.file().rsplit(['/', '\\']).next().unwrap_or_default();
            format!("{file}:{}", l.line())
        })
        .unwrap_or_default();
    let text: String = format!("{location}: {message}")
        .chars()
        .take(PANIC_TEXT_MAX)
        .collect();
    if let Ok(mut slot) = LAST_PANIC.try_lock() {
        *slot = Some(text);
    }
}

/// Runs `f` with the quiet hook installed; a panic becomes an error naming its location and message.
fn guarded(f: impl FnOnce() -> Result<(), String>) -> Result<(), String> {
    install_panic_hook();
    match catch_unwind(AssertUnwindSafe(f)) {
        Ok(result) => result,
        Err(_) => {
            let detail = LAST_PANIC
                .lock()
                .ok()
                .and_then(|mut slot| slot.take())
                .unwrap_or_default();
            Err(format!("internal error (panic caught: {detail})"))
        }
    }
}

/// Runs `job` for the export `name` in `mode`; never unwinds into the caller.
fn run(handle: u32, name: &str, mode: RunMode, job: Job) -> u32 {
    let session = Session::new(handle);
    let log = |text: &str| session.log(&format!("Perfy {name}: {text}"));
    let outcome = guarded(|| {
        if !session.mode(mode) {
            return Err(format!("not running as a {mode:?} action"));
        }
        let text = session
            .custom_action_data(data::MAX_CHARS)
            .map_err(|e| format!("CustomActionData: {e}"))?;
        let names = tree::SystemNames;
        let ctx = jobs::Ctx::production(&system::Windows, &names, &log);
        job(&ctx, &text)
    });
    match outcome {
        Ok(()) => {
            log("done");
            0
        }
        Err(e) => {
            log(&format!("failed: {e}"));
            FAILURE
        }
    }
}

/// Declares one export. `#[unsafe(no_mangle)]` is the only unsafe construct of the crate: it gives the
/// function the unmangled name the CustomAction table's `Target` column refers to; the signature is the one
/// Windows Installer calls (`UINT __stdcall f(MSIHANDLE)`).
macro_rules! export {
    ($name:ident, $mode:expr, $job:path) => {
        #[allow(unsafe_code)]
        #[unsafe(no_mangle)]
        pub extern "system" fn $name(handle: u32) -> u32 {
            run(handle, stringify!($name), $mode, $job)
        }
    };
}

export!(PerfyConfigure, RunMode::Scheduled, jobs::configure);
export!(
    PerfyConfigureRollback,
    RunMode::Rollback,
    jobs::configure_rollback
);
export!(PerfyFrameTimingOn, RunMode::Scheduled, jobs::frametiming_on);
export!(
    PerfyFrameTimingOnRollback,
    RunMode::Rollback,
    jobs::frametiming_on_rollback
);
export!(
    PerfyFrameTimingOff,
    RunMode::Scheduled,
    jobs::frametiming_off
);
export!(
    PerfyFrameTimingOffRollback,
    RunMode::Rollback,
    jobs::frametiming_off_rollback
);
export!(PerfyBrokerOn, RunMode::Scheduled, jobs::broker_on);
export!(
    PerfyBrokerOnRollback,
    RunMode::Rollback,
    jobs::broker_on_rollback
);
export!(PerfyBrokerOff, RunMode::Scheduled, jobs::broker_off);
export!(
    PerfyBrokerOffRollback,
    RunMode::Rollback,
    jobs::broker_off_rollback
);
export!(PerfyUnconfigure, RunMode::Scheduled, jobs::unconfigure);
export!(
    PerfyUnconfigureRollback,
    RunMode::Rollback,
    jobs::unconfigure_rollback
);
export!(
    PerfyServicesRollback,
    RunMode::Rollback,
    jobs::services_rollback
);
export!(PerfyPurge, RunMode::Commit, jobs::purge);
export!(PerfyCommit, RunMode::Commit, jobs::commit);

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;

    /// The environment variable that tells a child run of this test binary which case to play.
    const CHILD: &str = "PERFY_SETUP_PANIC_CHILD";

    /// A panic inside the guard becomes an error that carries what the quiet hook recorded: the file name,
    /// line and message (the default hook records nothing), never a full source path.
    #[test]
    fn a_panic_is_caught_and_its_message_recorded_by_the_quiet_hook() {
        let e = guarded(|| panic!("boom {}", 42)).unwrap_err();
        assert!(e.contains("lib.rs:") && e.contains("boom 42"), "{e}");
        assert!(!e.contains('\\') && !e.contains("src/"), "{e}");
        assert_eq!(guarded(|| Err("plain".into())), Err("plain".into()));
        assert_eq!(guarded(|| Ok(())), Ok(()));
    }

    /// Runs one child case of this test binary with `RUST_BACKTRACE=full`; returns (stdout, stderr).
    fn child(case: &str) -> (String, String) {
        let out = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                case,
                "--ignored",
                "--nocapture",
                "--test-threads=1",
            ])
            .env("RUST_BACKTRACE", "full")
            .env(CHILD, "1")
            .output()
            .unwrap();
        assert!(out.status.success(), "{out:?}");
        (
            String::from_utf8_lossy(&out.stdout).into_owned(),
            String::from_utf8_lossy(&out.stderr).into_owned(),
        )
    }

    /// Regression (C2-F02, BC-21): with `RUST_BACKTRACE=full` in the environment, a panic in an export's guard
    /// runs no default hook: nothing is printed and no backtrace is captured (the capture is what loads
    /// `dbghelp.dll`). The control case, a bare `catch_unwind` in the same environment, shows that the default
    /// hook would have printed the panic and a backtrace, so the first assertion is not vacuous.
    #[test]
    fn the_guard_runs_no_default_hook_even_with_rust_backtrace_set() {
        let (out, err) = child("tests::child_guarded_panic");
        assert!(out.contains("child result: Err"), "{out}");
        assert!(!err.contains("panicked at"), "{err}");
        assert!(!err.contains("stack backtrace"), "{err}");
        let (_, err) = child("tests::child_unguarded_panic");
        assert!(err.contains("panicked at"), "control: {err}");
        assert!(err.contains("stack backtrace"), "control: {err}");
    }

    #[test]
    #[ignore = "child case of the_guard_runs_no_default_hook_even_with_rust_backtrace_set"]
    fn child_guarded_panic() {
        assert_eq!(std::env::var(CHILD).as_deref(), Ok("1"));
        let result = guarded(|| panic!("child boom"));
        println!("child result: {result:?}");
    }

    #[test]
    #[ignore = "control case of the_guard_runs_no_default_hook_even_with_rust_backtrace_set"]
    fn child_unguarded_panic() {
        assert_eq!(std::env::var(CHILD).as_deref(), Ok("1"));
        assert!(catch_unwind(|| panic!("control boom")).is_err());
    }

    /// Outside an installer session every export refuses to act (the engine never issued the handle, so the
    /// mode check fails first) and returns 1603 without touching anything.
    #[test]
    fn os_exports_refuse_a_foreign_handle() {
        assert_eq!(PerfyConfigure(0x7fff_0002), FAILURE);
        assert_eq!(PerfyPurge(0x7fff_0003), FAILURE);
        assert_eq!(PerfyServicesRollback(0x7fff_0004), FAILURE);
        assert_eq!(PerfyCommit(0), FAILURE);
    }

    /// The crate's own sources (test items excluded, each up to its own end: BC-2402, the scan stopped at the first
    /// `#[cfg(test)]` and missed the rest of tree.rs after its indented test constructor) name no process, window,
    /// shell or library-loading API.
    #[test]
    fn sources_use_no_forbidden_api() {
        let forbidden = [
            concat!("Create", "Process"),
            concat!("Shell", "Execute"),
            concat!("Win", "Exec"),
            concat!("Load", "Library"),
            concat!("Message", "Box"),
            concat!("std::", "process"),
            concat!("env::", "var"),
            concat!("temp_", "dir"),
            concat!("current_", "dir"),
            concat!("user", "32"),
            concat!("CoCreate", "Instance"),
        ];
        for (file, source) in [
            ("lib.rs", include_str!("lib.rs")),
            ("data.rs", include_str!("data.rs")),
            ("helpers.rs", include_str!("helpers.rs")),
            ("jobs.rs", include_str!("jobs.rs")),
            ("plan.rs", include_str!("plan.rs")),
            ("system.rs", include_str!("system.rs")),
            ("tree.rs", include_str!("tree.rs")),
        ] {
            let code = crate::source_scan_tests::without_test_items(source);
            for name in forbidden {
                assert!(!code.contains(name), "{file} names {name}");
            }
        }
    }
}
