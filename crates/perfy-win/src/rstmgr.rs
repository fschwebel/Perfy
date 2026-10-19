//! Restart Manager as an installer drives it (`RmStartSession`, `RmRegisterResources` by process, `RmShutdown`,
//! `RmRestart`, `RmEndSession`): the test support that closes processes and starts them again the way an MSI
//! upgrade does, so that the agent's restart registration ([`crate::session::register_restart_after_update`],
//! SG3a decision D2, BC-185) is shown to work by running it. No shipped binary calls this module.

use crate::error::{Error, Result};
use std::os::windows::io::{FromRawHandle, OwnedHandle};
use windows_sys::Win32::Foundation::FILETIME;
use windows_sys::Win32::System::RestartManager::{
    CCH_RM_SESSION_KEY, RM_UNIQUE_PROCESS, RmEndSession, RmRegisterResources, RmRestart,
    RmShutdown, RmStartSession,
};
use windows_sys::Win32::System::Threading::{
    GetProcessTimes, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
};

fn check(api: &'static str, code: u32) -> Result<()> {
    if code == 0 {
        Ok(())
    } else {
        Err(Error::win32(api, code))
    }
}

/// The identity Restart Manager uses for a process: its id and creation time.
fn unique_process(pid: u32) -> Result<RM_UNIQUE_PROCESS> {
    // SAFETY: no pointer argument; a null result is checked.
    let raw = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
    if raw.is_null() {
        return Err(Error::last("OpenProcess"));
    }
    // SAFETY: `raw` is a process handle this function owns from here on.
    let process = unsafe { OwnedHandle::from_raw_handle(raw) };
    let zero = FILETIME {
        dwLowDateTime: 0,
        dwHighDateTime: 0,
    };
    let (mut created, mut exited, mut kernel, mut user) = (zero, zero, zero, zero);
    // SAFETY: `process` stays open for the call; the four out pointers are valid FILETIMEs.
    let ok = unsafe {
        GetProcessTimes(
            std::os::windows::io::AsRawHandle::as_raw_handle(&process),
            &mut created,
            &mut exited,
            &mut kernel,
            &mut user,
        )
    };
    if ok == 0 {
        return Err(Error::last("GetProcessTimes"));
    }
    Ok(RM_UNIQUE_PROCESS {
        dwProcessId: pid,
        ProcessStartTime: created,
    })
}

/// A Restart Manager session of this process, ended when dropped.
pub struct Session {
    handle: u32,
}

impl Session {
    /// Starts a session.
    pub fn start() -> Result<Self> {
        let mut handle = 0u32;
        let mut key = [0u16; CCH_RM_SESSION_KEY as usize + 1];
        // SAFETY: `handle` is a valid out pointer; `key` holds CCH_RM_SESSION_KEY + 1 characters as required.
        let code = unsafe { RmStartSession(&mut handle, 0, key.as_mut_ptr()) };
        check("RmStartSession", code)?;
        Ok(Self { handle })
    }

    /// Registers the running processes `pids` (by id and creation time, never by file, so that no other process
    /// of the same image is affected).
    pub fn register_processes(&self, pids: &[u32]) -> Result<()> {
        let apps = pids
            .iter()
            .map(|&p| unique_process(p))
            .collect::<Result<Vec<_>>>()?;
        let count = u32::try_from(apps.len()).map_err(|_| Error::Malformed {
            api: "RmRegisterResources",
            what: "too many processes",
        })?;
        // SAFETY: `apps` holds `count` valid RM_UNIQUE_PROCESS entries for the call; no file or service array.
        let code = unsafe {
            RmRegisterResources(
                self.handle,
                0,
                std::ptr::null(),
                count,
                apps.as_ptr(),
                0,
                std::ptr::null(),
            )
        };
        check("RmRegisterResources", code)
    }

    /// Shuts the registered processes down the way an installer does: a close request (`WM_QUERYENDSESSION` and
    /// `WM_ENDSESSION` with `ENDSESSION_CLOSEAPP`), no forced end.
    pub fn shutdown(&self) -> Result<()> {
        // SAFETY: a session handle of this object; no callback.
        let code = unsafe { RmShutdown(self.handle, 0, None) };
        check("RmShutdown", code)
    }

    /// Starts again the processes [`Session::shutdown`] closed that registered for a restart.
    pub fn restart(&self) -> Result<()> {
        // SAFETY: a session handle of this object; no callback.
        let code = unsafe { RmRestart(self.handle, 0, None) };
        check("RmRestart", code)
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        // SAFETY: a session handle of this object, ended once.
        let _ = unsafe { RmEndSession(self.handle) };
    }
}
