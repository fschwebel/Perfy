//! Service configuration written by the installer's custom action and read back in full (M3b,
//! architecture.md §7.4, threat model §9.1, SG2-26): failure actions through `ChangeServiceConfig2W` (Microsoft
//! documents `MsiServiceConfigFailureActions` as not working as expected), and a read-back of every setting
//! the services must have, where any mismatch fails the install. The native tables (ServiceInstall,
//! MsiServiceConfig, MsiLockPermissionsEx) write the rest; [`read_back`] checks their result too.
//!
//! [`restart_if_running`] stops and starts a running service after a group-membership change (the service's
//! token keeps its groups until it restarts).
//!
//! [`set_sid_type`], [`set_preshutdown`] and [`set_required_privileges`] write what `MsiServiceConfig` writes, for the
//! rollback of a removal: Windows Installer creates the deleted service again without these settings (item 732).
//!
//! `scm.rs` stays query-only; every write of the installer is here.

#![deny(
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    clippy::unwrap_used
)]

use crate::bytes::{AlignedBuf, wide_z};
use crate::error::{Error, Result};
use crate::scm::wide_ptr;
use crate::secdesc::{self, Descriptor};
use std::time::{Duration, Instant};
use windows_sys::Win32::Security::DACL_SECURITY_INFORMATION;
use windows_sys::Win32::System::Services::{
    ChangeServiceConfig2W, CloseServiceHandle, ControlService, OpenSCManagerW, OpenServiceW,
    QUERY_SERVICE_CONFIGW, QueryServiceConfig2W, QueryServiceConfigW, QueryServiceObjectSecurity,
    QueryServiceStatus, SC_ACTION, SC_ACTION_RESTART, SC_HANDLE, SC_MANAGER_CONNECT,
    SERVICE_CHANGE_CONFIG, SERVICE_CONFIG_DELAYED_AUTO_START_INFO, SERVICE_CONFIG_FAILURE_ACTIONS,
    SERVICE_CONFIG_FAILURE_ACTIONS_FLAG, SERVICE_CONFIG_PRESHUTDOWN_INFO,
    SERVICE_CONFIG_REQUIRED_PRIVILEGES_INFO, SERVICE_CONFIG_SERVICE_SID_INFO, SERVICE_CONTROL_STOP,
    SERVICE_DELAYED_AUTO_START_INFO, SERVICE_FAILURE_ACTIONS_FLAG, SERVICE_FAILURE_ACTIONSW,
    SERVICE_PRESHUTDOWN_INFO, SERVICE_QUERY_CONFIG, SERVICE_QUERY_STATUS,
    SERVICE_REQUIRED_PRIVILEGES_INFOW, SERVICE_SID_INFO, SERVICE_START, SERVICE_STATUS,
    SERVICE_STOP, StartServiceW,
};

const ERROR_INSUFFICIENT_BUFFER: u32 = 122;
const ERROR_SERVICE_DOES_NOT_EXIST: u32 = 1060;
const ERROR_SERVICE_NOT_ACTIVE: u32 = 1062;
const ERROR_SERVICE_ALREADY_RUNNING: u32 = 1056;
const MAX_BUFFER: usize = 64 << 10;
const READ_CONTROL: u32 = 0x0002_0000;
const SERVICE_STOPPED: u32 = 1;
const SERVICE_START_PENDING: u32 = 2;
const SERVICE_STOP_PENDING: u32 = 3;
const SERVICE_RUNNING: u32 = 4;
const SERVICE_CONTINUE_PENDING: u32 = 5;
const SERVICE_PAUSE_PENDING: u32 = 6;
const SERVICE_PAUSED: u32 = 7;

/// One failure action: `SC_ACTION_*` type and delay in milliseconds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FailureAction {
    pub kind: i32,
    pub delay_ms: u32,
}

/// `SERVICE_FAILURE_ACTIONSW` as read back.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FailureActions {
    pub reset_period_s: u32,
    pub reboot_message: String,
    pub command: String,
    pub actions: Vec<FailureAction>,
}

/// Every setting the installer must leave on a Perfy service.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ServiceSettings {
    pub kind: u32,
    pub start_type: u32,
    pub error_control: u32,
    pub binary_path: String,
    pub account: String,
    pub delayed_auto_start: bool,
    pub required_privileges: Vec<String>,
    pub sid_type: u32,
    pub preshutdown_ms: u32,
    pub failure_actions: FailureActions,
    pub failure_actions_on_non_crash: bool,
    /// The service object's DACL, as SIDs and masks.
    pub dacl: Descriptor,
}

struct ScHandle(SC_HANDLE);

impl Drop for ScHandle {
    fn drop(&mut self) {
        // SAFETY: the handle came from a successful OpenSCManagerW or OpenServiceW and is closed once, here.
        unsafe { CloseServiceHandle(self.0) };
    }
}

/// Opens `name` with `access`; `Ok(None)` when no such service exists.
fn open(name: &str, access: u32) -> Result<Option<ScHandle>> {
    // SAFETY: local SCM, active database, connect right only.
    let scm = unsafe { OpenSCManagerW(std::ptr::null(), std::ptr::null(), SC_MANAGER_CONNECT) };
    if scm.is_null() {
        return Err(Error::last("OpenSCManagerW"));
    }
    let scm = ScHandle(scm);
    let wide = wide_z(name);
    // SAFETY: the SCM handle is open; `wide` is NUL-terminated.
    let h = unsafe { OpenServiceW(scm.0, wide.as_ptr(), access) };
    if h.is_null() {
        let e = Error::last("OpenServiceW");
        if e.code().map(|(_, c)| c) == Some(ERROR_SERVICE_DOES_NOT_EXIST) {
            return Ok(None);
        }
        return Err(e);
    }
    Ok(Some(ScHandle(h)))
}

fn require(name: &str, access: u32) -> Result<ScHandle> {
    open(name, access)?.ok_or(Error::win32("OpenServiceW", ERROR_SERVICE_DOES_NOT_EXIST))
}

/// Sets RESTART failure actions after `delays_ms`, the reset period, no reboot message and no command (empty
/// strings delete them; null would keep them), and the failure-actions flag (non-crash failures too).
pub fn set_failure_actions(name: &str, delays_ms: &[u32], reset_period_s: u32) -> Result<()> {
    // SERVICE_START is required when the actions include SC_ACTION_RESTART.
    let service = require(name, SERVICE_CHANGE_CONFIG | SERVICE_START)?;
    let mut actions: Vec<SC_ACTION> = delays_ms
        .iter()
        .map(|&d| SC_ACTION {
            Type: SC_ACTION_RESTART,
            Delay: d,
        })
        .collect();
    let mut empty_reboot = [0u16; 1];
    let mut empty_command = [0u16; 1];
    let info = SERVICE_FAILURE_ACTIONSW {
        dwResetPeriod: reset_period_s,
        lpRebootMsg: empty_reboot.as_mut_ptr(),
        lpCommand: empty_command.as_mut_ptr(),
        cActions: u32::try_from(actions.len()).unwrap_or(0),
        lpsaActions: actions.as_mut_ptr(),
    };
    // SAFETY: the handle has SERVICE_CHANGE_CONFIG and SERVICE_START; `info` and the arrays it points to
    // live for the call.
    if unsafe {
        ChangeServiceConfig2W(
            service.0,
            SERVICE_CONFIG_FAILURE_ACTIONS,
            std::ptr::from_ref(&info).cast(),
        )
    } == 0
    {
        return Err(Error::last("ChangeServiceConfig2W(FAILURE_ACTIONS)"));
    }
    let flag = SERVICE_FAILURE_ACTIONS_FLAG {
        fFailureActionsOnNonCrashFailures: 1,
    };
    // SAFETY: as above; `flag` lives for the call.
    if unsafe {
        ChangeServiceConfig2W(
            service.0,
            SERVICE_CONFIG_FAILURE_ACTIONS_FLAG,
            std::ptr::from_ref(&flag).cast(),
        )
    } == 0
    {
        return Err(Error::last("ChangeServiceConfig2W(FAILURE_ACTIONS_FLAG)"));
    }
    Ok(())
}

/// Sets the service SID type (`SERVICE_SID_TYPE_*`; 1 is unrestricted).
pub fn set_sid_type(name: &str, sid_type: u32) -> Result<()> {
    let service = require(name, SERVICE_CHANGE_CONFIG)?;
    let info = SERVICE_SID_INFO {
        dwServiceSidType: sid_type,
    };
    // SAFETY: the handle has SERVICE_CHANGE_CONFIG; `info` lives for the call.
    if unsafe {
        ChangeServiceConfig2W(
            service.0,
            SERVICE_CONFIG_SERVICE_SID_INFO,
            std::ptr::from_ref(&info).cast(),
        )
    } == 0
    {
        return Err(Error::last("ChangeServiceConfig2W(SERVICE_SID_INFO)"));
    }
    Ok(())
}

/// Sets how long Windows waits for the service after the preshutdown notification, in milliseconds.
pub fn set_preshutdown(name: &str, timeout_ms: u32) -> Result<()> {
    let service = require(name, SERVICE_CHANGE_CONFIG)?;
    let info = SERVICE_PRESHUTDOWN_INFO {
        dwPreshutdownTimeout: timeout_ms,
    };
    // SAFETY: the handle has SERVICE_CHANGE_CONFIG; `info` lives for the call.
    if unsafe {
        ChangeServiceConfig2W(
            service.0,
            SERVICE_CONFIG_PRESHUTDOWN_INFO,
            std::ptr::from_ref(&info).cast(),
        )
    } == 0
    {
        return Err(Error::last("ChangeServiceConfig2W(PRESHUTDOWN_INFO)"));
    }
    Ok(())
}

/// `privileges` as the double-NUL-terminated list of `SERVICE_REQUIRED_PRIVILEGES_INFOW`.
fn privilege_list(privileges: &[&str]) -> Vec<u16> {
    let mut list: Vec<u16> = privileges.iter().flat_map(|p| wide_z(p)).collect();
    list.push(0);
    list
}

/// Sets the privileges that the service's token keeps, from the next start on: exactly `privileges`.
pub fn set_required_privileges(name: &str, privileges: &[&str]) -> Result<()> {
    let service = require(name, SERVICE_CHANGE_CONFIG)?;
    let mut list = privilege_list(privileges);
    let info = SERVICE_REQUIRED_PRIVILEGES_INFOW {
        pmszRequiredPrivileges: list.as_mut_ptr(),
    };
    // SAFETY: the handle has SERVICE_CHANGE_CONFIG; `info` and the double-NUL-terminated list it points to live for
    // the call.
    if unsafe {
        ChangeServiceConfig2W(
            service.0,
            SERVICE_CONFIG_REQUIRED_PRIVILEGES_INFO,
            std::ptr::from_ref(&info).cast(),
        )
    } == 0
    {
        return Err(Error::last(
            "ChangeServiceConfig2W(REQUIRED_PRIVILEGES_INFO)",
        ));
    }
    Ok(())
}

/// Runs `QueryServiceConfig2W(level)` into an aligned buffer and hands it to `read`.
fn query2<T>(
    service: &ScHandle,
    level: u32,
    read: impl FnOnce(&mut AlignedBuf) -> Result<T>,
) -> Result<T> {
    let mut size = 512usize;
    loop {
        let mut buf = AlignedBuf::zeroed(size);
        let mut needed = 0u32;
        // SAFETY: the handle has SERVICE_QUERY_CONFIG; the buffer is writable for its capacity and 8-byte
        // aligned for the structures with pointers.
        let ok = unsafe {
            QueryServiceConfig2W(
                service.0,
                level,
                buf.as_mut_ptr().cast(),
                buf.capacity_u32(),
                &mut needed,
            )
        };
        if ok != 0 {
            buf.set_len(usize::try_from(needed).unwrap_or(0).max(buf.capacity()));
            return read(&mut buf);
        }
        let e = Error::last("QueryServiceConfig2W");
        let grow = usize::try_from(needed).unwrap_or(MAX_BUFFER);
        if e.code().map(|(_, c)| c) != Some(ERROR_INSUFFICIENT_BUFFER)
            || grow > MAX_BUFFER
            || grow <= size
        {
            return Err(e);
        }
        size = grow;
    }
}

/// Reads every setting of `name` (query and READ_CONTROL rights only); `Ok(None)` when it does not exist.
pub fn read_back(name: &str) -> Result<Option<ServiceSettings>> {
    let Some(service) = open(name, SERVICE_QUERY_CONFIG | READ_CONTROL)? else {
        return Ok(None);
    };
    let (kind, start_type, error_control, binary_path, account) = {
        let mut size = 1024usize;
        loop {
            let mut buf = AlignedBuf::zeroed(size);
            let mut needed = 0u32;
            // SAFETY: SERVICE_QUERY_CONFIG; aligned buffer writable for its capacity.
            let ok = unsafe {
                QueryServiceConfigW(
                    service.0,
                    buf.as_mut_ptr().cast(),
                    buf.capacity_u32(),
                    &mut needed,
                )
            };
            if ok != 0 {
                // SAFETY: the SCM wrote a QUERY_SERVICE_CONFIGW at the start of the buffer, with string
                // pointers into the same live buffer.
                let c = unsafe { &*buf.as_mut_ptr().cast::<QUERY_SERVICE_CONFIGW>() };
                // SAFETY: as above.
                let path = unsafe { wide_ptr(c.lpBinaryPathName) };
                // SAFETY: as above.
                let acct = unsafe { wide_ptr(c.lpServiceStartName) };
                break (c.dwServiceType, c.dwStartType, c.dwErrorControl, path, acct);
            }
            let e = Error::last("QueryServiceConfigW");
            let grow = usize::try_from(needed).unwrap_or(MAX_BUFFER);
            if e.code().map(|(_, c)| c) != Some(ERROR_INSUFFICIENT_BUFFER)
                || grow > MAX_BUFFER
                || grow <= size
            {
                return Err(e);
            }
            size = grow;
        }
    };
    let delayed_auto_start =
        query2(&service, SERVICE_CONFIG_DELAYED_AUTO_START_INFO, |b| {
            // SAFETY: the SCM wrote a SERVICE_DELAYED_AUTO_START_INFO at the start of the aligned buffer.
            Ok(unsafe {
                (*b.as_mut_ptr().cast::<SERVICE_DELAYED_AUTO_START_INFO>()).fDelayedAutostart
            } != 0)
        })?;
    let required_privileges = query2(&service, SERVICE_CONFIG_REQUIRED_PRIVILEGES_INFO, |b| {
        // SAFETY: the SCM wrote a SERVICE_REQUIRED_PRIVILEGES_INFOW whose pointer is null or points to a
        // double-NUL-terminated list inside the same buffer.
        let p = unsafe {
            (*b.as_mut_ptr().cast::<SERVICE_REQUIRED_PRIVILEGES_INFOW>()).pmszRequiredPrivileges
        };
        let mut out = Vec::new();
        let mut at = p.cast_const();
        while !at.is_null() && out.len() < 64 {
            // SAFETY: `at` is inside the list (it starts at an entry); `wide_ptr` stops at the entry's NUL.
            let entry = unsafe { wide_ptr(at) };
            if entry.is_empty() {
                break;
            }
            let units = entry.encode_utf16().count().saturating_add(1);
            at = at.wrapping_add(units);
            out.push(entry);
        }
        Ok(out)
    })?;
    let sid_type = query2(&service, SERVICE_CONFIG_SERVICE_SID_INFO, |b| {
        // SAFETY: the SCM wrote a SERVICE_SID_INFO at the start of the aligned buffer.
        Ok(unsafe { (*b.as_mut_ptr().cast::<SERVICE_SID_INFO>()).dwServiceSidType })
    })?;
    let preshutdown_ms = query2(&service, SERVICE_CONFIG_PRESHUTDOWN_INFO, |b| {
        // SAFETY: the SCM wrote a SERVICE_PRESHUTDOWN_INFO at the start of the aligned buffer.
        Ok(unsafe { (*b.as_mut_ptr().cast::<SERVICE_PRESHUTDOWN_INFO>()).dwPreshutdownTimeout })
    })?;
    let failure_actions = query2(&service, SERVICE_CONFIG_FAILURE_ACTIONS, |b| {
        // SAFETY: the SCM wrote a SERVICE_FAILURE_ACTIONSW whose pointers are null or point into the same
        // buffer; `cActions` entries follow `lpsaActions`.
        let f = unsafe { &*b.as_mut_ptr().cast::<SERVICE_FAILURE_ACTIONSW>() };
        let count = usize::try_from(f.cActions).unwrap_or(0).min(16);
        let actions = if f.lpsaActions.is_null() || count == 0 {
            Vec::new()
        } else {
            // SAFETY: `count` SC_ACTION entries at `lpsaActions` inside the buffer (capped at 16).
            unsafe { std::slice::from_raw_parts(f.lpsaActions, count) }
                .iter()
                .map(|a| FailureAction {
                    kind: a.Type,
                    delay_ms: a.Delay,
                })
                .collect()
        };
        Ok(FailureActions {
            reset_period_s: f.dwResetPeriod,
            // SAFETY: null or NUL-terminated strings inside the buffer.
            reboot_message: unsafe { wide_ptr(f.lpRebootMsg) },
            // SAFETY: as above.
            command: unsafe { wide_ptr(f.lpCommand) },
            actions,
        })
    })?;
    let failure_actions_on_non_crash =
        query2(&service, SERVICE_CONFIG_FAILURE_ACTIONS_FLAG, |b| {
            // SAFETY: the SCM wrote a SERVICE_FAILURE_ACTIONS_FLAG at the start of the aligned buffer.
            Ok(unsafe {
                (*b.as_mut_ptr().cast::<SERVICE_FAILURE_ACTIONS_FLAG>())
                    .fFailureActionsOnNonCrashFailures
            } != 0)
        })?;
    let dacl = object_dacl(&service)?;
    Ok(Some(ServiceSettings {
        kind,
        start_type,
        error_control,
        binary_path,
        account,
        delayed_auto_start,
        required_privileges,
        sid_type,
        preshutdown_ms,
        failure_actions,
        failure_actions_on_non_crash,
        dacl,
    }))
}

fn object_dacl(service: &ScHandle) -> Result<Descriptor> {
    let mut size = 512usize;
    loop {
        let mut buf = AlignedBuf::zeroed(size);
        let mut needed = 0u32;
        // SAFETY: the handle has READ_CONTROL; the buffer is writable for its capacity.
        let ok = unsafe {
            QueryServiceObjectSecurity(
                service.0,
                DACL_SECURITY_INFORMATION,
                buf.as_mut_ptr(),
                buf.capacity_u32(),
                &mut needed,
            )
        };
        if ok != 0 {
            buf.set_len(buf.capacity());
            return secdesc::parse(buf.bytes()).ok_or(Error::Malformed {
                api: "QueryServiceObjectSecurity",
                what: "security descriptor",
            });
        }
        let e = Error::last("QueryServiceObjectSecurity");
        let grow = usize::try_from(needed).unwrap_or(MAX_BUFFER);
        if e.code().map(|(_, c)| c) != Some(ERROR_INSUFFICIENT_BUFFER)
            || grow > MAX_BUFFER
            || grow <= size
        {
            return Err(e);
        }
        size = grow;
    }
}

fn state(service: &ScHandle) -> Result<u32> {
    let mut status = SERVICE_STATUS::default();
    // SAFETY: the handle has SERVICE_QUERY_STATUS; `status` is writable.
    if unsafe { QueryServiceStatus(service.0, &mut status) } == 0 {
        return Err(Error::last("QueryServiceStatus"));
    }
    Ok(status.dwCurrentState)
}

fn wait_for(service: &ScHandle, wanted: u32, timeout: Duration) -> Result<()> {
    let start = Instant::now();
    loop {
        if state(service)? == wanted {
            return Ok(());
        }
        if start.elapsed() > timeout {
            return Err(Error::Timeout {
                api: "QueryServiceStatus",
            });
        }
        std::thread::sleep(Duration::from_millis(200));
    }
}

/// What a restart after a group-membership change does for a service in `state`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum OnState {
    /// The process holds a token built before the change: stop and start it.
    Restart,
    /// The process exists and its state is changing: wait until it settles, then decide again.
    Wait,
    /// No process keeps the old token (stopped, or stopping): the next start builds a new one.
    Nothing,
}

fn on_state(state: u32) -> OnState {
    match state {
        SERVICE_RUNNING | SERVICE_PAUSED => OnState::Restart,
        // A starting service already has its token (C2-F08): its process was created before the change.
        SERVICE_START_PENDING | SERVICE_CONTINUE_PENDING | SERVICE_PAUSE_PENDING => OnState::Wait,
        SERVICE_STOPPED | SERVICE_STOP_PENDING => OnState::Nothing,
        _ => OnState::Nothing,
    }
}

/// Stops and starts `name` when a process of it is running (or starting, then once it has settled), waiting
/// at most `timeout` for each transition; `Ok(false)` when no process was running (or the service does not
/// exist), so nothing was done.
pub fn restart_if_running(name: &str, timeout: Duration) -> Result<bool> {
    let Some(service) = open(name, SERVICE_STOP | SERVICE_START | SERVICE_QUERY_STATUS)? else {
        return Ok(false);
    };
    let start = Instant::now();
    loop {
        match on_state(state(&service)?) {
            OnState::Restart => break,
            OnState::Nothing => return Ok(false),
            OnState::Wait if start.elapsed() > timeout => {
                return Err(Error::Timeout {
                    api: "QueryServiceStatus",
                });
            }
            OnState::Wait => std::thread::sleep(Duration::from_millis(200)),
        }
    }
    let mut status = SERVICE_STATUS::default();
    // SAFETY: the handle has SERVICE_STOP; `status` is writable.
    if unsafe { ControlService(service.0, SERVICE_CONTROL_STOP, &mut status) } == 0 {
        let e = Error::last("ControlService");
        if e.code().map(|(_, c)| c) != Some(ERROR_SERVICE_NOT_ACTIVE) {
            return Err(e);
        }
    }
    wait_for(&service, SERVICE_STOPPED, timeout)?;
    // SAFETY: the handle has SERVICE_START; no arguments (the ServiceInstall row's `--service` is part of the
    // configured command line).
    if unsafe { StartServiceW(service.0, 0, std::ptr::null()) } == 0 {
        let e = Error::last("StartServiceW");
        if e.code().map(|(_, c)| c) != Some(ERROR_SERVICE_ALREADY_RUNNING) {
            return Err(e);
        }
    }
    wait_for(&service, SERVICE_RUNNING, timeout)?;
    Ok(true)
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    /// The Windows Event Log service exists on every installation and grants interactive users query and
    /// READ_CONTROL access: every field reads back.
    #[test]
    fn os_an_existing_service_reads_back_completely() {
        let s = read_back("EventLog").unwrap().unwrap();
        assert_eq!(s.start_type, 2, "{s:?}");
        assert!(
            s.binary_path.to_ascii_lowercase().contains("svchost.exe"),
            "{s:?}"
        );
        assert!(s.dacl.dacl.as_ref().is_some_and(|d| !d.is_empty()), "{s:?}");
        assert!(!s.required_privileges.is_empty(), "{s:?}");
    }

    /// Regression (C2-F08, BC-30): a service that is still starting already has its token, so the restart
    /// waits for it to settle instead of skipping it; a stopping or stopped one needs nothing.
    #[test]
    fn a_starting_service_is_waited_for_and_then_restarted() {
        assert_eq!(on_state(SERVICE_START_PENDING), OnState::Wait);
        assert_eq!(on_state(SERVICE_CONTINUE_PENDING), OnState::Wait);
        assert_eq!(on_state(SERVICE_PAUSE_PENDING), OnState::Wait);
        assert_eq!(on_state(SERVICE_RUNNING), OnState::Restart);
        assert_eq!(on_state(SERVICE_PAUSED), OnState::Restart);
        assert_eq!(on_state(SERVICE_STOP_PENDING), OnState::Nothing);
        assert_eq!(on_state(SERVICE_STOPPED), OnState::Nothing);
        assert_eq!(on_state(0), OnState::Nothing);
    }

    #[test]
    fn os_a_missing_service_reads_as_none_and_is_not_changed() {
        let name = format!("perfy-test-{}", std::process::id());
        assert_eq!(read_back(&name).unwrap(), None);
        assert!(!restart_if_running(&name, Duration::from_secs(1)).unwrap());
        for result in [
            set_failure_actions(&name, &[5000], 86_400),
            set_sid_type(&name, 1),
            set_preshutdown(&name, 10_000),
            set_required_privileges(&name, &["SeChangeNotifyPrivilege"]),
        ] {
            let err = result.unwrap_err();
            assert_eq!(
                err.code().map(|(_, c)| c),
                Some(ERROR_SERVICE_DOES_NOT_EXIST),
                "{err}"
            );
        }
    }

    /// A standard user cannot change another service's configuration.
    #[test]
    fn os_a_standard_user_cannot_change_a_service() {
        if crate::process::token_dump().unwrap().elevated {
            return;
        }
        for result in [
            set_failure_actions("EventLog", &[5000], 86_400),
            set_sid_type("EventLog", 1),
            set_preshutdown("EventLog", 10_000),
            set_required_privileges("EventLog", &["SeChangeNotifyPrivilege"]),
        ] {
            let err = result.unwrap_err();
            assert_eq!(err.code().map(|(_, c)| c), Some(5), "{err}");
        }
    }

    /// Item 732: each privilege ends with a NUL and the list with a second one.
    #[test]
    fn a_privilege_list_ends_with_two_nuls() {
        let text = |list: &[u16]| String::from_utf16(list).unwrap();
        assert_eq!(text(&privilege_list(&["SeA", "SeB"])), "SeA\0SeB\0\0");
        assert_eq!(text(&privilege_list(&["SeA"])), "SeA\0\0");
    }
}
