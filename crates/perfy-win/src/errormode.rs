//! The process error mode (item 414, docs/design/architecture.md section 2): a DLL that cannot be loaded returns
//! its error to the thread that loads it, instead of a modal system dialog that waits for a click.
//!
//! With Windows' default error mode (0) the loader shows a hard-error dialog when a DLL it maps is not a valid image
//! ("Bad Image": a planted or damaged file, a vendor library's broken dependency) or, while a process starts, when one
//! of its imports is missing, and the thread that raised it waits until someone answers. Nobody answers in session 0
//! (the services), in a helper or in a test run nobody watches: a test that planted a file that is not a PE image as
//! `wkscli.dll` waited for its 120 s limit in a gate started from PowerShell, whose chain of starts left its helper
//! without `SEM_FAILCRITICALERRORS`, and got status 193 at once from Git Bash, whose error mode (0x0003) its children
//! inherit. Microsoft: "To enable or disable error messages displayed by the
//! loader during DLL loads, use the SetErrorMode function" ("LoadLibraryExW function", Microsoft Learn, page of
//! 2024-07-15, read 2026-11-22) and "Best practice is that all applications call the process-wide SetErrorMode
//! function with a parameter of SEM_FAILCRITICALERRORS at startup. This is to prevent error mode dialogs from hanging
//! the application." ("SetErrorMode function", Microsoft Learn, page of 2024-06-17, read 2026-11-22).
//!
//! Every Perfy binary calls [`turn_off_dialogs`] first in `main()`, before `SetDefaultDllDirectories`: it adds
//! `SEM_FAILCRITICALERRORS` and `SEM_NOOPENFILEERRORBOX` ([`DIALOGS_OFF`]) to the mode the process inherited and keeps
//! every bit already set. It never adds `SEM_NOGPFAULTERRORBOX`, with which "the system does not invoke Windows Error
//! Reporting" (same page): a crash is reported as before.
//!
//! "A child process inherits the error mode of its parent process" (same page), unless it is created with
//! `CREATE_DEFAULT_ERROR_MODE`, with which it "gets the default error mode" ("Process Creation Flags", Microsoft Learn,
//! page of 2025-07-14, read 2026-11-22). The inherited mode also covers what the loader does before the child's
//! `main` runs (its static imports). Perfy's own children (the broker's and the probes' helpers, the agent's worker)
//! and the PresentMon child inherit it. A program of the user (`perfy run`'s command; Explorer, Task Manager and the
//! agent started from the window) is created with [`user_program_flags`]: it gets the error mode it would get without
//! Perfy as far as Windows allows ([`user_program_flags`] says how).

use std::sync::OnceLock;
use windows_sys::Win32::System::Diagnostics::Debug::{
    GetErrorMode, SEM_FAILCRITICALERRORS, SEM_NOOPENFILEERRORBOX, SetErrorMode,
};

/// `CREATE_DEFAULT_ERROR_MODE` (0x0400_0000): the creation flag with which a child gets Windows' default error mode
/// (0) instead of its parent's.
pub const CREATE_DEFAULT_ERROR_MODE: u32 =
    windows_sys::Win32::System::Threading::CREATE_DEFAULT_ERROR_MODE;

/// The bits [`turn_off_dialogs`] adds: `SEM_FAILCRITICALERRORS` (0x0001: the loader's and the critical-error
/// handler's dialogs; the error goes to the calling thread) and `SEM_NOOPENFILEERRORBOX` (0x8000: no `OpenFile`
/// prompt for a file it cannot find).
pub const DIALOGS_OFF: u32 = SEM_FAILCRITICALERRORS | SEM_NOOPENFILEERRORBOX;

/// The error mode of this process before its first [`turn_off_dialogs`].
static STARTED_WITH: OnceLock<u32> = OnceLock::new();

/// Adds [`DIALOGS_OFF`] to this process's error mode, keeping every bit already set (those it inherited included),
/// and returns the mode it had before. The first call of a process records that mode ([`started_with`]). Every Perfy
/// binary calls it first in `main()`; it cannot fail.
pub fn turn_off_dialogs() -> u32 {
    let before = current();
    let _ = STARTED_WITH.get_or_init(|| before);
    // SAFETY: SetErrorMode takes a flags value only (no pointer) and has no memory-safety precondition; it cannot
    // fail (it returns the previous mode, not needed here). The bits already set are passed back, so none is cleared.
    unsafe { SetErrorMode(before | DIALOGS_OFF) };
    before
}

/// This process's error mode (`GetErrorMode`).
pub fn current() -> u32 {
    // SAFETY: GetErrorMode has no parameter and no precondition.
    unsafe { GetErrorMode() }
}

/// The error mode this process was started with: the mode before its first [`turn_off_dialogs`], or its current mode
/// when it never called it.
pub fn started_with() -> u32 {
    STARTED_WITH.get().copied().unwrap_or_else(current)
}

/// The creation flags that give a program of the user the error mode it would get without Perfy, as far as Windows
/// allows (a child gets either its parent's mode or the default): [`CREATE_DEFAULT_ERROR_MODE`] when this process was
/// started with Windows' default mode (0), and 0 otherwise, so that the program inherits this process's mode, which
/// keeps every bit the starting shell had set and adds [`DIALOGS_OFF`]. Measured on 2026-11-22 with a child that
/// exits with its error mode: cmd starts programs with 0; Git Bash and PowerShell 7 with 0x0003
/// (`SEM_FAILCRITICALERRORS | SEM_NOGPFAULTERRORBOX`), Windows PowerShell 5.1 with 0x8001.
pub fn user_program_flags() -> u32 {
    if started_with() == 0 {
        CREATE_DEFAULT_ERROR_MODE
    } else {
        0
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::os::windows::process::CommandExt;
    use windows_sys::Win32::System::Diagnostics::Debug::SEM_NOGPFAULTERRORBOX;

    /// The child role that ends its process with its error mode as exit code.
    pub(crate) const REPORTER: &str = "errormode::tests::exits_with_its_error_mode";

    /// The arguments that run this test binary as [`REPORTER`].
    pub(crate) const REPORTER_ARGS: [&str; 3] = [REPORTER, "--exact", "--ignored"];

    /// Child role: ends this process with its error mode as exit code.
    #[test]
    #[ignore = "a child role of the error-mode tests"]
    fn exits_with_its_error_mode() {
        std::process::exit(i32::try_from(current()).unwrap_or(-1));
    }

    /// Sets this process's error mode to exactly `mode`, as a parent would have left it.
    pub(crate) fn set(mode: u32) {
        // SAFETY: SetErrorMode takes a flags value only (no pointer).
        unsafe { SetErrorMode(mode) };
    }

    /// From Windows' default mode exactly the two bits are added: never SEM_NOGPFAULTERRORBOX, so a crash still
    /// reaches Windows Error Reporting.
    #[test]
    fn from_the_default_mode_only_the_two_bits_are_added() {
        // The error mode is process-wide: run alone (as `crate::fresh` does for the DLL search).
        const NAME: &str = "errormode::tests::from_the_default_mode_only_the_two_bits_are_added";
        if !crate::fresh::is_child(NAME) {
            return crate::fresh::run(NAME);
        }
        set(0);
        assert_eq!(turn_off_dialogs(), 0, "the mode before");
        assert_eq!(current(), SEM_FAILCRITICALERRORS | SEM_NOOPENFILEERRORBOX);
    }

    /// The bits a process inherited stay; a second call changes nothing and keeps the recorded start.
    #[test]
    fn the_bits_a_process_inherited_stay() {
        const NAME: &str = "errormode::tests::the_bits_a_process_inherited_stay";
        if !crate::fresh::is_child(NAME) {
            return crate::fresh::run(NAME);
        }
        set(SEM_NOGPFAULTERRORBOX);
        assert_eq!(turn_off_dialogs(), SEM_NOGPFAULTERRORBOX);
        assert_eq!(current(), SEM_NOGPFAULTERRORBOX | DIALOGS_OFF);
        assert_eq!(turn_off_dialogs(), SEM_NOGPFAULTERRORBOX | DIALOGS_OFF);
        assert_eq!(current(), SEM_NOGPFAULTERRORBOX | DIALOGS_OFF);
        assert_eq!(started_with(), SEM_NOGPFAULTERRORBOX);
    }

    /// A program of the user gets the default mode when this process started with it, and this process's mode
    /// otherwise; a process that never turned the dialogs off reads its current mode as the one it started with.
    #[test]
    fn a_program_of_the_user_gets_the_default_mode_only_after_a_default_start() {
        const NAME: &str = "errormode::tests::a_program_of_the_user_gets_the_default_mode_only_after_a_default_start";
        if !crate::fresh::is_child(NAME) {
            return crate::fresh::run(NAME);
        }
        set(SEM_FAILCRITICALERRORS);
        assert_eq!(started_with(), SEM_FAILCRITICALERRORS);
        assert_eq!(user_program_flags(), 0);
        set(0);
        assert_eq!(user_program_flags(), CREATE_DEFAULT_ERROR_MODE);
        assert_eq!(turn_off_dialogs(), 0);
        assert_eq!(
            user_program_flags(),
            CREATE_DEFAULT_ERROR_MODE,
            "the start, not the mode turned off"
        );
    }

    /// The premise of the per-site choices (architecture.md section 2): a child inherits the error mode of its
    /// parent, and gets the default one (0) when created with CREATE_DEFAULT_ERROR_MODE.
    #[test]
    fn a_child_inherits_the_mode_unless_created_with_the_default_mode() {
        const NAME: &str =
            "errormode::tests::a_child_inherits_the_mode_unless_created_with_the_default_mode";
        if !crate::fresh::is_child(NAME) {
            return crate::fresh::run(NAME);
        }
        set(0);
        turn_off_dialogs();
        let child_mode = |flags: u32| {
            std::process::Command::new(std::env::current_exe().unwrap())
                .args(REPORTER_ARGS)
                .creation_flags(flags)
                .output()
                .unwrap()
                .status
                .code()
        };
        assert_eq!(
            child_mode(0),
            Some(i32::try_from(DIALOGS_OFF).unwrap()),
            "inherited"
        );
        assert_eq!(
            child_mode(CREATE_DEFAULT_ERROR_MODE),
            Some(0),
            "the default"
        );
    }
}
