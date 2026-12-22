//! Sessions: the active console session, the session of a process, whether this process runs in a Remote Desktop
//! session, a per-session single-instance mutex (`Local\Perfy.Agent`, architecture.md §6), and the Restart Manager
//! registration of the agent (SG3a decision D2).

use crate::bytes::wide_z;
use crate::error::{Error, Result};
use std::os::windows::io::{FromRawHandle, OwnedHandle};
use windows_sys::Win32::Foundation::{ERROR_ALREADY_EXISTS, GetLastError};
use windows_sys::Win32::System::Recovery::{
    RESTART_NO_CRASH, RESTART_NO_HANG, RESTART_NO_REBOOT, RegisterApplicationRestart,
};
use windows_sys::Win32::System::RemoteDesktop::{
    ProcessIdToSessionId, WTSGetActiveConsoleSessionId,
};
use windows_sys::Win32::System::Threading::CreateMutexW;
use windows_sys::Win32::UI::WindowsAndMessaging::{GetSystemMetrics, SM_REMOTESESSION};

/// The `RegisterApplicationRestart` flags of the agent: restarted only after Restart Manager closed it for an update
/// (an MSI upgrade), never after a crash, a hang or a reboot (the supervisor and the Run value cover those).
pub const RESTART_AFTER_UPDATE_ONLY: u32 = RESTART_NO_CRASH | RESTART_NO_HANG | RESTART_NO_REBOOT;

/// Registers this process with Restart Manager to be started again with `arguments` (no image path: Windows uses
/// this process's image) after an update closed it ([`RESTART_AFTER_UPDATE_ONLY`]). At most 1024 characters.
pub fn register_restart_after_update(arguments: &str) -> Result<()> {
    let wide = wide_z(arguments);
    // SAFETY: `wide` is a NUL-terminated UTF-16 string that outlives the call; Windows copies it.
    let hr = unsafe { RegisterApplicationRestart(wide.as_ptr(), RESTART_AFTER_UPDATE_ONLY) };
    if hr < 0 {
        return Err(Error::Os {
            api: "RegisterApplicationRestart",
            kind: crate::error::CodeKind::HResult,
            code: hr.cast_unsigned(),
        });
    }
    Ok(())
}

/// The session attached to the physical console, if any (none while a session switch is in progress).
pub fn active_console_session() -> Option<u32> {
    // SAFETY: no precondition.
    let id = unsafe { WTSGetActiveConsoleSessionId() };
    (id != u32::MAX).then_some(id)
}

/// The session of process `pid`.
pub fn session_of(pid: u32) -> Result<u32> {
    let mut session = 0u32;
    // SAFETY: `session` is a valid out pointer.
    if unsafe { ProcessIdToSessionId(pid, &mut session) } == 0 {
        return Err(Error::last("ProcessIdToSessionId"));
    }
    Ok(session)
}

/// The session of this process.
pub fn current_session() -> Result<u32> {
    session_of(std::process::id())
}

/// Whether this process runs in a Remote Desktop session: `GetSystemMetrics(SM_REMOTESESSION)` is nonzero for a
/// process of a Remote Desktop (Terminal Services client) session and 0 for one of the console session. The Perfy
/// window asks it only after its graphics failed to start (`perfy::ui::start`), to tell a session that gives it
/// Windows' OpenGL 1.1 alone from a driver to install (`user32.dll`, which `perfy.exe` imports already).
pub fn is_remote_session() -> bool {
    // SAFETY: GetSystemMetrics takes a documented index and has no other precondition.
    unsafe { GetSystemMetrics(SM_REMOTESESSION) != 0 }
}

/// A named mutex held for the life of this object: the proof that this process is the only instance in its
/// session (or in the namespace of the name).
pub struct SingleInstance {
    _handle: OwnedHandle,
}

impl SingleInstance {
    /// Creates the mutex `name` (for example `Local\Perfy.Agent`). `Ok(None)` when it exists already: another
    /// instance runs (or another process took the name; access denied counts the same, the name is taken).
    pub fn acquire(name: &str) -> Result<Option<SingleInstance>> {
        let wide = wide_z(name);
        // SAFETY: default security, not initially owned (the existence of the object is the lock); the name is
        // NUL-terminated and outlives the call.
        let raw = unsafe { CreateMutexW(std::ptr::null(), 0, wide.as_ptr()) };
        // SAFETY: reads the calling thread's last error right after the call.
        let last = unsafe { GetLastError() };
        if raw.is_null() {
            let e = Error::win32("CreateMutexW", last);
            return if e.is_access_denied() {
                Ok(None)
            } else {
                Err(e)
            };
        }
        // SAFETY: `raw` is a handle just returned by CreateMutexW and owned by nothing else.
        let handle = unsafe { OwnedHandle::from_raw_handle(raw) };
        if last == ERROR_ALREADY_EXISTS {
            return Ok(None);
        }
        Ok(Some(SingleInstance { _handle: handle }))
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn os_a_second_instance_of_a_name_is_refused_until_the_first_ends() {
        let name = format!(
            "Local\\perfy-test-mutex-{}-{:x}",
            std::process::id(),
            std::ptr::from_ref(&0u8) as usize
        );
        let first = SingleInstance::acquire(&name).unwrap();
        assert!(first.is_some());
        assert!(SingleInstance::acquire(&name).unwrap().is_none());
        drop(first);
        assert!(SingleInstance::acquire(&name).unwrap().is_some());
    }

    #[test]
    fn os_this_process_runs_in_a_session() {
        let mine = current_session().unwrap();
        assert_eq!(session_of(std::process::id()).unwrap(), mine);
        // A test runner in Session 0 (a service) has no console session of its own; elsewhere the console
        // session exists while someone is logged on at the machine.
        if let Some(console) = active_console_session() {
            assert!(console < 65_536);
        }
    }

    /// The session attached to the physical console is not a Remote Desktop session: in it, the answer is false.
    /// Elsewhere (a Remote Desktop session, a disconnected one, session 0) no second source decides, so the test
    /// asserts nothing there.
    #[test]
    fn os_the_console_session_is_not_a_remote_session() {
        let on_console = active_console_session() == Some(current_session().unwrap());
        assert!(!(on_console && is_remote_session()));
    }
}
