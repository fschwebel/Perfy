//! Local group membership by SID (architecture.md §3.1 "Groups", threat model §9.1, SG2-36): the installer
//! adds `NT SERVICE\Perfy` to Performance Monitor Users (`S-1-5-32-558`) and, with FrameTiming, Performance Log
//! Users (`S-1-5-32-559`), and removes it on uninstall.
//!
//! Members are always passed as SIDs (`LOCALGROUP_MEMBERS_INFO_0`), never as account names; the group's local
//! (localized) name is resolved from its well-known SID with `LookupAccountSidW` and only handed back to the
//! `NetLocalGroup*` call. Only the built-in groups `S-1-5-32-*` are accepted, and never Administrators
//! (`S-1-5-32-544`). Adding and removing need an administrator; reading the member list does not.

#![deny(
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    clippy::unwrap_used
)]

use crate::account::{SID_TYPE_ALIAS, lookup_sid};
use crate::bytes::wide_z;
use crate::error::{Error, Result};
use crate::token::LocalSid;
use windows_sys::Win32::NetworkManagement::NetManagement::{
    LOCALGROUP_MEMBERS_INFO_0, MAX_PREFERRED_LENGTH, NetApiBufferFree, NetLocalGroupAddMembers,
    NetLocalGroupDelMembers, NetLocalGroupGetMembers,
};
use windows_sys::Win32::Security::{GetLengthSid, IsValidSid};

const NERR_SUCCESS: u32 = 0;
/// `ERROR_MEMBER_IN_ALIAS`: already a member.
const ERROR_MEMBER_IN_ALIAS: u32 = 1378;
/// `ERROR_MEMBER_NOT_IN_ALIAS`: not a member.
const ERROR_MEMBER_NOT_IN_ALIAS: u32 = 1377;
const ERROR_MORE_DATA: u32 = 234;

/// `S-1-5-32-558`, Performance Monitor Users.
pub const PERFORMANCE_MONITOR_USERS: &str = "S-1-5-32-558";
/// `S-1-5-32-559`, Performance Log Users.
pub const PERFORMANCE_LOG_USERS: &str = "S-1-5-32-559";
/// `S-1-5-32-544`, never a target.
const ADMINISTRATORS: &str = "S-1-5-32-544";

/// The local name of the built-in group `group_sid`, refusing anything but a built-in alias other than
/// Administrators.
fn group_name(group_sid: &str) -> Result<Vec<u16>> {
    let refused = Error::Malformed {
        api: "NetLocalGroup",
        what: "only built-in groups other than Administrators are managed",
    };
    if !group_sid.starts_with("S-1-5-32-") || group_sid == ADMINISTRATORS {
        return Err(refused);
    }
    match lookup_sid(group_sid)? {
        Some(a) if a.kind == SID_TYPE_ALIAS => Ok(wide_z(&a.name)),
        _ => Err(refused),
    }
}

fn change(
    group_sid: &str,
    member_sid: &str,
    call: unsafe extern "system" fn(*const u16, *const u16, u32, *const u8, u32) -> u32,
) -> Result<u32> {
    let group = group_name(group_sid)?;
    let member = LocalSid::parse(member_sid)?;
    let info = LOCALGROUP_MEMBERS_INFO_0 {
        lgrmi0_sid: member.as_psid(),
    };
    // SAFETY: local machine (null server); `group` is NUL-terminated; level 0 with one
    // LOCALGROUP_MEMBERS_INFO_0 whose SID lives in `member` for the call.
    let status = unsafe {
        call(
            std::ptr::null(),
            group.as_ptr(),
            0,
            std::ptr::from_ref(&info).cast(),
            1,
        )
    };
    Ok(status)
}

/// Adds `member_sid` to the built-in group `group_sid`: `Ok(true)` when added, `Ok(false)` when it was
/// already a member.
pub fn add_member(group_sid: &str, member_sid: &str) -> Result<bool> {
    match change(group_sid, member_sid, NetLocalGroupAddMembers)? {
        NERR_SUCCESS => Ok(true),
        ERROR_MEMBER_IN_ALIAS => Ok(false),
        other => Err(Error::win32("NetLocalGroupAddMembers", other)),
    }
}

/// Removes `member_sid` from the built-in group `group_sid`: `Ok(true)` when removed, `Ok(false)` when it
/// was not a member.
pub fn remove_member(group_sid: &str, member_sid: &str) -> Result<bool> {
    match change(group_sid, member_sid, NetLocalGroupDelMembers)? {
        NERR_SUCCESS => Ok(true),
        ERROR_MEMBER_NOT_IN_ALIAS => Ok(false),
        other => Err(Error::win32("NetLocalGroupDelMembers", other)),
    }
}

/// The SIDs of every member of the built-in group `group_sid` (Administrators included, for checks).
pub fn members(group_sid: &str) -> Result<Vec<String>> {
    if !group_sid.starts_with("S-1-5-32-") {
        return Err(Error::Malformed {
            api: "NetLocalGroupGetMembers",
            what: "only built-in groups are read",
        });
    }
    let group = match lookup_sid(group_sid)? {
        Some(a) if a.kind == SID_TYPE_ALIAS => wide_z(&a.name),
        _ => {
            return Err(Error::Malformed {
                api: "NetLocalGroupGetMembers",
                what: "not a built-in group",
            });
        }
    };
    let mut buf: *mut u8 = std::ptr::null_mut();
    let mut read = 0u32;
    let mut total = 0u32;
    let mut resume = 0usize;
    // SAFETY: local machine; `group` is NUL-terminated; level 0; every out pointer is writable; the buffer
    // returned is freed below with NetApiBufferFree.
    let status = unsafe {
        NetLocalGroupGetMembers(
            std::ptr::null(),
            group.as_ptr(),
            0,
            &mut buf,
            MAX_PREFERRED_LENGTH,
            &mut read,
            &mut total,
            &mut resume,
        )
    };
    struct Buffer(*mut u8);
    impl Drop for Buffer {
        fn drop(&mut self) {
            if !self.0.is_null() {
                // SAFETY: the buffer came from NetLocalGroupGetMembers and is freed once, here.
                unsafe { NetApiBufferFree(self.0.cast()) };
            }
        }
    }
    let owned = Buffer(buf);
    if status == ERROR_MORE_DATA || read != total {
        return Err(Error::Malformed {
            api: "NetLocalGroupGetMembers",
            what: "partial member list with MAX_PREFERRED_LENGTH",
        });
    }
    if status != NERR_SUCCESS {
        return Err(Error::win32("NetLocalGroupGetMembers", status));
    }
    let count = usize::try_from(read).unwrap_or(0);
    let mut out = Vec::with_capacity(count);
    if owned.0.is_null() || count == 0 {
        return Ok(out);
    }
    // SAFETY: on success the buffer holds `read` LOCALGROUP_MEMBERS_INFO_0 entries, aligned by the API.
    let entries =
        unsafe { std::slice::from_raw_parts(owned.0.cast::<LOCALGROUP_MEMBERS_INFO_0>(), count) };
    for entry in entries {
        let psid = entry.lgrmi0_sid;
        // SAFETY: the SID pointer comes from the API's buffer, which is alive.
        if psid.is_null() || unsafe { IsValidSid(psid) } == 0 {
            continue;
        }
        // SAFETY: `psid` is a valid SID (checked above).
        let len = usize::try_from(unsafe { GetLengthSid(psid) }).unwrap_or(0);
        // SAFETY: a valid SID spans GetLengthSid bytes inside the API's buffer.
        let bytes = unsafe { std::slice::from_raw_parts(psid.cast::<u8>(), len) };
        if let Some((text, _)) = crate::secdesc::sid_at(bytes, 0) {
            out.push(text);
        }
    }
    Ok(out)
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    /// INTERACTIVE (S-1-5-4) is a member of Users on every Windows installation.
    #[test]
    fn os_members_are_read_by_sid() {
        let users = members("S-1-5-32-545").unwrap();
        assert!(users.iter().any(|s| s == "S-1-5-4"), "{users:?}");
    }

    #[test]
    fn administrators_and_non_builtin_groups_are_never_changed() {
        for group in [ADMINISTRATORS, "S-1-5-21-1-2-3-513", "S-1-1-0"] {
            assert!(add_member(group, "S-1-5-4").is_err(), "{group}");
            assert!(remove_member(group, "S-1-5-4").is_err(), "{group}");
        }
    }

    /// Without elevation the change is refused by the OS (and nothing changes); with elevation this test would
    /// change the machine, so it only runs non-elevated.
    #[test]
    fn os_a_standard_user_cannot_change_membership() {
        let token = crate::process::token_dump().unwrap();
        if token.elevated {
            return;
        }
        let before = members(PERFORMANCE_LOG_USERS).unwrap();
        let err = add_member(PERFORMANCE_LOG_USERS, "S-1-5-4").unwrap_err();
        assert_eq!(err.code().map(|(_, c)| c), Some(5), "{err}");
        assert_eq!(members(PERFORMANCE_LOG_USERS).unwrap(), before);
    }
}
