//! Privilege removal (threat model section 9.6, SG1-08): a process that loads vendor code, or a probe
//! that must measure the production privilege set while it runs as SYSTEM, removes every privilege of
//! its token except `SeChangeNotifyPrivilege` with `AdjustTokenPrivileges(SE_PRIVILEGE_REMOVED)`. A
//! removed privilege cannot be added back to the token.

use crate::error::{Error, Result};
use crate::process::token_dump;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use windows_sys::Win32::Foundation::{GetLastError, HANDLE, LUID};
use windows_sys::Win32::Security::{
    AdjustTokenPrivileges, LUID_AND_ATTRIBUTES, LookupPrivilegeValueW, SE_PRIVILEGE_ENABLED,
    SE_PRIVILEGE_REMOVED, TOKEN_ADJUST_PRIVILEGES, TOKEN_PRIVILEGES, TOKEN_QUERY,
};
use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

/// The only privilege Perfy's services and helpers keep.
pub const KEPT: &str = "SeChangeNotifyPrivilege";
/// `ERROR_NOT_ALL_ASSIGNED`: `AdjustTokenPrivileges` succeeded only in part.
const ERROR_NOT_ALL_ASSIGNED: u32 = 1300;

fn process_token(access: u32) -> Result<OwnedHandle> {
    let mut raw: HANDLE = std::ptr::null_mut();
    // SAFETY: GetCurrentProcess has no preconditions and returns a constant pseudo-handle.
    let process = unsafe { GetCurrentProcess() };
    // SAFETY: `process` is the current process pseudo-handle; `raw` is a valid out pointer.
    let ok = unsafe { OpenProcessToken(process, access, &mut raw) };
    if ok == 0 {
        return Err(Error::last("OpenProcessToken"));
    }
    // SAFETY: `raw` is a token handle just opened and owned by nobody else.
    Ok(unsafe { OwnedHandle::from_raw_handle(raw) })
}

fn luid(name: &str) -> Result<LUID> {
    let wide: Vec<u16> = name.encode_utf16().chain(Some(0)).collect();
    let mut luid = LUID::default();
    // SAFETY: a null system name means the local system; `wide` is NUL-terminated; `luid` is a valid
    // out pointer.
    let ok = unsafe { LookupPrivilegeValueW(std::ptr::null(), wide.as_ptr(), &mut luid) };
    if ok == 0 {
        return Err(Error::last("LookupPrivilegeValueW"));
    }
    Ok(luid)
}

/// Sets the attributes of one privilege of the process token (`SE_PRIVILEGE_REMOVED` or
/// `SE_PRIVILEGE_ENABLED`); fails unless the change applied in full.
fn adjust(token: &OwnedHandle, name: &str, attributes: u32) -> Result<()> {
    let state = TOKEN_PRIVILEGES {
        PrivilegeCount: 1,
        Privileges: [LUID_AND_ATTRIBUTES {
            Luid: luid(name)?,
            Attributes: attributes,
        }],
    };
    // SAFETY: the token is open with TOKEN_ADJUST_PRIVILEGES; `state` holds exactly one entry and
    // outlives the call; no previous state is requested.
    let ok = unsafe {
        AdjustTokenPrivileges(
            token.as_raw_handle(),
            0,
            &state,
            0,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
        )
    };
    // SAFETY: reads the calling thread's last-error value; no preconditions.
    let err = unsafe { GetLastError() };
    if ok == 0 {
        return Err(Error::win32("AdjustTokenPrivileges", err));
    }
    if err == ERROR_NOT_ALL_ASSIGNED {
        return Err(Error::win32("AdjustTokenPrivileges", err));
    }
    Ok(())
}

/// Removes every privilege of the process token except `keep` and returns the names removed. Fails at
/// the first privilege that cannot be removed (the token then still holds it).
pub fn remove_all_except(keep: &[&str]) -> Result<Vec<String>> {
    let token = process_token(TOKEN_ADJUST_PRIVILEGES | TOKEN_QUERY)?;
    let mut removed = Vec::new();
    for (name, _) in token_dump()?.privileges {
        if keep.iter().any(|k| k.eq_ignore_ascii_case(&name)) {
            continue;
        }
        adjust(&token, &name, SE_PRIVILEGE_REMOVED)?;
        removed.push(name);
    }
    Ok(removed)
}

/// Tries to enable `name` in the process token (used to prove a removal is permanent).
pub fn enable(name: &str) -> Result<()> {
    let token = process_token(TOKEN_ADJUST_PRIVILEGES | TOKEN_QUERY)?;
    adjust(&token, name, SE_PRIVILEGE_ENABLED)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Runs in its own process under nextest: afterwards the token holds SeChangeNotifyPrivilege only,
    /// and a removed privilege cannot be enabled again. The SMBIOS table still reads then (item 309 security
    /// review N3): the PawnIO helper reads the board product after it removed its privileges this way.
    #[test]
    fn every_privilege_but_change_notify_is_removed_for_good() {
        let before: Vec<String> = token_dump()
            .unwrap()
            .privileges
            .into_iter()
            .map(|(n, _)| n)
            .collect();
        assert!(before.iter().any(|n| n == KEPT), "{before:?}");
        let removed = remove_all_except(&[KEPT]).unwrap();
        assert_eq!(removed.len(), before.len() - 1, "{removed:?}");
        let after: Vec<String> = token_dump()
            .unwrap()
            .privileges
            .into_iter()
            .map(|(n, _)| n)
            .collect();
        assert_eq!(after, [KEPT]);
        let smbios = crate::smbios::table();
        assert!(
            smbios.is_ok(),
            "the SMBIOS read after the removal: {smbios:?}"
        );
        if let Some(name) = removed.first() {
            assert_eq!(
                enable(name),
                Err(Error::win32(
                    "AdjustTokenPrivileges",
                    ERROR_NOT_ALL_ASSIGNED
                )),
                "{name} came back"
            );
        }
        assert_eq!(remove_all_except(&[KEPT]).unwrap(), Vec::<String>::new());
    }
}
