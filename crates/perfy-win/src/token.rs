//! Access tokens: the user SID and the groups of the current process, the one rule that decides whether an
//! account is privileged ([`is_privileged`]), and restricted or low-integrity copies of the process token with a
//! scoped impersonation guard.
//!
//! The copies are the test support of the pipe DACL tests (testing.md §8, ipc.md §10): a token derived from
//! one's own token with SIDs set deny-only, or with a lower integrity level, can be impersonated with
//! `ImpersonateLoggedOnUser` without any privilege. SIDs are `S-1-...` strings; no account or group name is
//! ever looked up or used.

#![deny(
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    clippy::unwrap_used
)]

use crate::bytes::wide_z;
use crate::error::{Error, Result};
use crate::process::{parse_token_groups, sid_at_ptr, token_info, token_u32};
use std::marker::PhantomData;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use windows_sys::Win32::Foundation::{HANDLE, HLOCAL, LocalFree};
use windows_sys::Win32::Security::Authorization::ConvertStringSidToSidW;
use windows_sys::Win32::Security::{
    CreateRestrictedToken, DuplicateTokenEx, ImpersonateLoggedOnUser, PSID, RevertToSelf,
    SID_AND_ATTRIBUTES, SecurityImpersonation, SetTokenInformation, TOKEN_ADJUST_DEFAULT,
    TOKEN_ASSIGN_PRIMARY, TOKEN_DUPLICATE, TOKEN_IMPERSONATE, TOKEN_MANDATORY_LABEL, TOKEN_QUERY,
    TokenElevation, TokenGroups, TokenImpersonationLevel, TokenIntegrityLevel, TokenPrimary,
    TokenUser,
};
use windows_sys::Win32::System::Threading::{
    GetCurrentProcess, OpenProcess, OpenProcessToken, PROCESS_QUERY_LIMITED_INFORMATION,
};

/// Opens process `pid` with `PROCESS_QUERY_LIMITED_INFORMATION`. While the handle is open the process object
/// stays, so its id cannot be given to another process.
pub(crate) fn open_process_query(pid: u32) -> Result<OwnedHandle> {
    // SAFETY: no pointer argument; a null result is checked.
    let raw = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
    if raw.is_null() {
        return Err(Error::last("OpenProcess"));
    }
    // SAFETY: `raw` is a process handle just opened and owned by nobody else.
    Ok(unsafe { OwnedHandle::from_raw_handle(raw) })
}

/// `S-1-16-4096`, the low mandatory level.
pub const LOW_INTEGRITY: &str = "S-1-16-4096";
/// `S-1-5-4`, INTERACTIVE.
pub const INTERACTIVE: &str = "S-1-5-4";
/// `S-1-5-18`, LocalSystem.
pub const SYSTEM: &str = "S-1-5-18";
/// `S-1-5-32-544`, the built-in Administrators group.
pub const ADMINISTRATORS: &str = "S-1-5-32-544";

/// `SE_GROUP_ENABLED` (winnt.h): the group is matched by the allow entries of an access check.
pub const SE_GROUP_ENABLED: u32 = 0x4;
/// `SE_GROUP_USE_FOR_DENY_ONLY` (winnt.h): the group is matched by deny entries only; Windows clears
/// `SE_GROUP_ENABLED` when it sets this bit (the Administrators group of a filtered administrator token).
pub const SE_GROUP_USE_FOR_DENY_ONLY: u32 = 0x10;

/// `SE_GROUP_INTEGRITY` (winnt.h): the SID of a `TOKEN_MANDATORY_LABEL` is an integrity level.
const SE_GROUP_INTEGRITY: u32 = 0x20;

/// Impersonation level of a token (`SECURITY_IMPERSONATION_LEVEL`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImpersonationLevel {
    Anonymous,
    Identification,
    Impersonation,
    Delegation,
}

impl ImpersonationLevel {
    fn from_raw(level: u32) -> Option<ImpersonationLevel> {
        Some(match level {
            0 => ImpersonationLevel::Anonymous,
            1 => ImpersonationLevel::Identification,
            2 => ImpersonationLevel::Impersonation,
            3 => ImpersonationLevel::Delegation,
            _ => return None,
        })
    }
}

/// A SID allocated by `ConvertStringSidToSidW`, freed with `LocalFree`.
pub(crate) struct LocalSid(PSID);

impl LocalSid {
    /// Converts `S-1-...` text; aliases such as `SY` are refused, so a SID never comes from a name.
    pub(crate) fn parse(text: &str) -> Result<LocalSid> {
        if !is_sid_text(text) {
            return Err(Error::Malformed {
                api: "ConvertStringSidToSidW",
                what: "SID text other than S-1-<digits>-...",
            });
        }
        let wide = wide_z(text);
        let mut sid: PSID = std::ptr::null_mut();
        // SAFETY: `wide` is a NUL-terminated UTF-16 string that outlives the call; `sid` is a valid out
        // pointer that receives a LocalAlloc'd SID on success.
        let ok = unsafe { ConvertStringSidToSidW(wide.as_ptr(), &mut sid) };
        if ok == 0 || sid.is_null() {
            return Err(Error::last("ConvertStringSidToSidW"));
        }
        Ok(LocalSid(sid))
    }

    pub(crate) fn as_psid(&self) -> PSID {
        self.0
    }
}

impl Drop for LocalSid {
    fn drop(&mut self) {
        // SAFETY: the pointer was allocated by ConvertStringSidToSidW (LocalAlloc), is owned by this value
        // only and is freed exactly once here.
        unsafe { LocalFree(self.0 as HLOCAL) };
    }
}

/// True for `S-1-<authority>(-<sub-authority>)*` written with decimal digits only.
pub fn is_sid_text(text: &str) -> bool {
    let Some(rest) = text.strip_prefix("S-1-") else {
        return false;
    };
    let parts: Vec<&str> = rest.split('-').collect();
    !parts.is_empty()
        && parts.len() <= 16
        && parts
            .iter()
            .all(|p| !p.is_empty() && p.len() <= 10 && p.bytes().all(|b| b.is_ascii_digit()))
}

/// An access token handle.
pub struct Token(OwnedHandle);

impl Token {
    /// The token of the current process, opened for query, duplication and use as a primary token.
    pub fn process() -> Result<Token> {
        let mut raw: HANDLE = std::ptr::null_mut();
        // SAFETY: returns the pseudo-handle of the current process; no preconditions.
        let process = unsafe { GetCurrentProcess() };
        // SAFETY: the pseudo-handle of the current process is always valid; `raw` is a valid out pointer.
        let ok = unsafe {
            OpenProcessToken(
                process,
                TOKEN_QUERY | TOKEN_DUPLICATE | TOKEN_ASSIGN_PRIMARY | TOKEN_IMPERSONATE,
                &mut raw,
            )
        };
        if ok == 0 {
            return Err(Error::last("OpenProcessToken"));
        }
        // SAFETY: `raw` is a token handle just opened and owned by nobody else.
        Ok(Token(unsafe { OwnedHandle::from_raw_handle(raw) }))
    }

    /// The token of process `pid`, opened for query only. The process is opened with
    /// `PROCESS_QUERY_LIMITED_INFORMATION` and closed again; the token DACL decides whether a process of another
    /// user or of a higher integrity level can be queried (usually not).
    pub(crate) fn of_process(pid: u32) -> Result<Token> {
        Token::of_process_handle(&open_process_query(pid)?)
    }

    /// The token of the process `process` (opened with `PROCESS_QUERY_LIMITED_INFORMATION` at least), opened for
    /// query only.
    pub(crate) fn of_process_handle(process: &OwnedHandle) -> Result<Token> {
        let mut token: HANDLE = std::ptr::null_mut();
        // SAFETY: `process` is an open process handle for the call; `token` is a valid out pointer.
        let ok = unsafe { OpenProcessToken(process.as_raw_handle(), TOKEN_QUERY, &mut token) };
        if ok == 0 {
            return Err(Error::last("OpenProcessToken"));
        }
        // SAFETY: `token` is a token handle just opened and owned by nobody else.
        Ok(Token(unsafe { OwnedHandle::from_raw_handle(token) }))
    }

    /// Whether the token is elevated (`TokenElevation`).
    pub(crate) fn elevated(&self) -> Result<bool> {
        Ok(token_u32(self.raw(), TokenElevation)? != 0)
    }

    /// Wraps a token handle opened elsewhere in this crate.
    pub(crate) fn from_owned(handle: OwnedHandle) -> Token {
        Token(handle)
    }

    fn raw(&self) -> HANDLE {
        self.0.as_raw_handle()
    }

    /// The token user as `S-1-...` text.
    pub fn user_sid(&self) -> Result<String> {
        let user = token_info(self.raw(), TokenUser)?;
        sid_at_ptr(user.bytes(), user.base(), 0).ok_or(Error::Malformed {
            api: "GetTokenInformation",
            what: "TokenUser out of bounds",
        })
    }

    /// The token groups: each SID as `S-1-...` text with its attributes (`SE_GROUP_ENABLED` 0x4,
    /// `SE_GROUP_USE_FOR_DENY_ONLY` 0x10).
    pub fn groups(&self) -> Result<Vec<(String, u32)>> {
        let groups = token_info(self.raw(), TokenGroups)?;
        parse_token_groups(groups.bytes(), groups.base()).ok_or(Error::Malformed {
            api: "GetTokenInformation",
            what: "TokenGroups out of bounds",
        })
    }

    /// The impersonation level of an impersonation token.
    pub fn impersonation_level(&self) -> Result<ImpersonationLevel> {
        let level = token_u32(self.raw(), TokenImpersonationLevel)?;
        ImpersonationLevel::from_raw(level).ok_or(Error::Malformed {
            api: "GetTokenInformation",
            what: "unknown impersonation level",
        })
    }

    /// A restricted copy (`CreateRestrictedToken`) in which every SID of `deny_only` is set deny-only: it
    /// matches deny entries only, never allow entries.
    pub fn restricted(&self, deny_only: &[&str]) -> Result<Token> {
        let sids = deny_only
            .iter()
            .map(|s| LocalSid::parse(s))
            .collect::<Result<Vec<_>>>()?;
        let entries: Vec<SID_AND_ATTRIBUTES> = sids
            .iter()
            .map(|s| SID_AND_ATTRIBUTES {
                Sid: s.as_psid(),
                Attributes: 0,
            })
            .collect();
        let count = u32::try_from(entries.len()).map_err(|_| Error::TooLarge {
            api: "CreateRestrictedToken",
            needed: entries.len(),
        })?;
        let mut raw: HANDLE = std::ptr::null_mut();
        // SAFETY: the existing token is open with TOKEN_DUPLICATE and TOKEN_QUERY; `entries` holds `count`
        // entries whose SIDs (owned by `sids`) outlive the call; no privilege or restricting SID is passed;
        // `raw` is a valid out pointer.
        let ok = unsafe {
            CreateRestrictedToken(
                self.raw(),
                0,
                count,
                entries.as_ptr(),
                0,
                std::ptr::null(),
                0,
                std::ptr::null(),
                &mut raw,
            )
        };
        if ok == 0 {
            return Err(Error::last("CreateRestrictedToken"));
        }
        // SAFETY: `raw` is a token handle just created and owned by nobody else.
        Ok(Token(unsafe { OwnedHandle::from_raw_handle(raw) }))
    }

    /// A primary copy of this token at low integrity (`S-1-16-4096`).
    pub fn low_integrity(&self) -> Result<Token> {
        let mut raw: HANDLE = std::ptr::null_mut();
        // SAFETY: the existing token is open with TOKEN_DUPLICATE; no security attributes are passed; `raw`
        // is a valid out pointer.
        let ok = unsafe {
            DuplicateTokenEx(
                self.raw(),
                TOKEN_QUERY
                    | TOKEN_DUPLICATE
                    | TOKEN_ASSIGN_PRIMARY
                    | TOKEN_IMPERSONATE
                    | TOKEN_ADJUST_DEFAULT,
                std::ptr::null(),
                SecurityImpersonation,
                TokenPrimary,
                &mut raw,
            )
        };
        if ok == 0 {
            return Err(Error::last("DuplicateTokenEx"));
        }
        // SAFETY: `raw` is a token handle just created and owned by nobody else.
        let token = Token(unsafe { OwnedHandle::from_raw_handle(raw) });
        let low = LocalSid::parse(LOW_INTEGRITY)?;
        let label = TOKEN_MANDATORY_LABEL {
            Label: SID_AND_ATTRIBUTES {
                Sid: low.as_psid(),
                Attributes: SE_GROUP_INTEGRITY,
            },
        };
        let size = u32::try_from(std::mem::size_of::<TOKEN_MANDATORY_LABEL>()).unwrap_or(u32::MAX);
        // SAFETY: the token is open with TOKEN_ADJUST_DEFAULT; `label` is a valid TOKEN_MANDATORY_LABEL of
        // `size` bytes whose SID (owned by `low`) outlives the call. Lowering the level needs no privilege.
        let ok = unsafe {
            SetTokenInformation(
                token.raw(),
                TokenIntegrityLevel,
                std::ptr::from_ref(&label).cast(),
                size,
            )
        };
        if ok == 0 {
            return Err(Error::last("SetTokenInformation"));
        }
        Ok(token)
    }

    /// Impersonates this token on the calling thread until the guard is dropped.
    pub fn impersonate(&self) -> Result<Impersonation> {
        // SAFETY: the token is open with TOKEN_QUERY and TOKEN_DUPLICATE (primary) or TOKEN_IMPERSONATE; the
        // call only changes the calling thread's token, which the returned guard reverts.
        let ok = unsafe { ImpersonateLoggedOnUser(self.raw()) };
        if ok == 0 {
            return Err(Error::last("ImpersonateLoggedOnUser"));
        }
        Ok(Impersonation {
            _thread_bound: PhantomData,
        })
    }
}

/// The user SID of the current process token, as `S-1-...` text.
pub fn process_user_sid() -> Result<String> {
    Token::process()?.user_sid()
}

/// The user SID and the groups of the current process token: two queries (`TokenUser`, `TokenGroups`) instead of
/// the eight of [`crate::process::token_dump`], for a caller that applies an access rule to its own account
/// ([`process_is_privileged`]).
pub fn process_user_and_groups() -> Result<(String, Vec<(String, u32)>)> {
    let token = Token::process()?;
    Ok((token.user_sid()?, token.groups()?))
}

/// Whether a token is privileged (BC-2401, N3-SG5R-01 and -06): its user is SYSTEM ([`SYSTEM`]), or its
/// Administrators group ([`ADMINISTRATORS`]) is enabled and not deny-only. `user` and `groups` are the token's user
/// SID and groups as [`Token::user_sid`] and [`Token::groups`] read them. These are the tokens that a DACL granting
/// only SYSTEM and Administrators admits, as the PawnIO device's `D:P(A;;GA;;;SY)(A;;GA;;;BA)`: a filtered
/// administrator token holds the group for deny only and is refused, and `TokenElevation` does not count (an
/// elevated token without the group enabled, for example an elevated Backup Operators token, is refused too).
///
/// The one rule of `perfy-collector doctor` and the window's local checks (an open of the device as a privileged
/// account succeeds whatever the device's rights are, so it is not made) and of `perfy-probe` (a privileged run
/// keeps PDH from loading Perflib provider DLLs, SG1-F15). What a token that cannot be read means is the caller's
/// policy, not this rule's.
pub fn is_privileged(user: &str, groups: &[(String, u32)]) -> bool {
    user == SYSTEM
        || groups.iter().any(|(sid, attributes)| {
            sid == ADMINISTRATORS
                && attributes & SE_GROUP_ENABLED != 0
                && attributes & SE_GROUP_USE_FOR_DENY_ONLY == 0
        })
}

/// [`is_privileged`] of the current process token, read with two queries ([`process_user_and_groups`]). `Err`
/// when the token cannot be read: each caller decides what that means (doctor and the window open the device
/// and say that the account was not classified; `perfy-probe` takes the run as privileged).
pub fn process_is_privileged() -> Result<bool> {
    let (user, groups) = process_user_and_groups()?;
    Ok(is_privileged(&user, &groups))
}

/// While alive, the calling thread impersonates a token; dropping it calls `RevertToSelf`. Not `Send`: the
/// impersonation belongs to the thread that started it.
pub struct Impersonation {
    _thread_bound: PhantomData<*const ()>,
}

impl Drop for Impersonation {
    fn drop(&mut self) {
        revert_or_abort();
    }
}

/// Ends the calling thread's impersonation. A thread that cannot revert would keep acting as the other
/// token, so a failure aborts the process (threat-model §9.2: the connection is never handled further).
pub(crate) fn revert_or_abort() {
    // SAFETY: no arguments; reverts the calling thread to the process token.
    let ok = unsafe { RevertToSelf() };
    if ok == 0 {
        std::process::abort();
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::indexing_slicing)]
mod tests {
    use super::*;

    #[test]
    fn sid_text_is_digits_only() {
        for good in [
            "S-1-5-18",
            "S-1-5-32-544",
            "S-1-16-4096",
            "S-1-5-21-1-2-3-1001",
        ] {
            assert!(is_sid_text(good), "{good}");
        }
        for bad in [
            "SY",
            "S-1-",
            "S-1-5--18",
            "S-1-5-18)(A;;FA;;;WD",
            "s-1-5-18",
            "S-1-5-x",
            "S-1-5-12345678901",
        ] {
            assert!(!is_sid_text(bad), "{bad}");
        }
    }

    #[test]
    fn os_the_process_user_is_a_sid() {
        let sid = process_user_sid().unwrap();
        assert!(is_sid_text(&sid), "{sid}");
    }

    /// The two-query read returns what the full dump reads for the same token.
    #[test]
    fn os_the_process_user_and_groups_match_the_token_dump() {
        let (user, groups) = process_user_and_groups().unwrap();
        let dump = crate::process::token_dump().unwrap();
        assert_eq!((user, groups), (dump.user, dump.groups));
    }

    /// BC-2401 (N3-SG5R-01, -06): the rule admits the tokens that a DACL granting only SYSTEM and Administrators
    /// admits. SYSTEM, whatever its groups, and an enabled Administrators group, wherever it is listed, are
    /// privileged. A filtered (deny-only) or disabled Administrators group, a standard account, a service account,
    /// an elevated token without the group (an elevated Backup Operators token) and SIDs that only resemble the
    /// two are not.
    #[test]
    fn privileged_tokens_are_system_or_enabled_administrators() {
        type Groups = Vec<(String, u32)>;
        let group = |sid: &str, attributes: u32| (sid.to_owned(), attributes);
        let user = "S-1-5-21-1-2-3-1001";
        let users = group("S-1-5-32-545", 0x7);
        let cases: Vec<(&str, Groups, bool)> = vec![
            (SYSTEM, vec![], true),
            (SYSTEM, vec![group(ADMINISTRATORS, 0x10)], true),
            // An elevated administrator: mandatory, enabled by default, enabled and owner (0xF).
            (user, vec![group(ADMINISTRATORS, 0xF)], true),
            (user, vec![group(ADMINISTRATORS, SE_GROUP_ENABLED)], true),
            (user, vec![users.clone(), group(ADMINISTRATORS, 0xF)], true),
            (
                user,
                vec![group(ADMINISTRATORS, !SE_GROUP_USE_FOR_DENY_ONLY)],
                true,
            ),
            // A filtered administrator token: the group for deny only.
            (
                user,
                vec![group(ADMINISTRATORS, SE_GROUP_USE_FOR_DENY_ONLY)],
                false,
            ),
            (user, vec![group(ADMINISTRATORS, 0)], false),
            // Deny-only wins over a stray enabled bit: allow entries ignore a deny-only SID.
            (user, vec![group(ADMINISTRATORS, 0x14)], false),
            (user, vec![group(ADMINISTRATORS, u32::MAX)], false),
            (user, vec![users.clone()], false),
            (user, vec![users, group("S-1-5-32-551", 0xF)], false),
            (
                "S-1-5-80-1-2-3-4-5",
                vec![group("S-1-5-32-558", 0x7)],
                false,
            ),
            (user, vec![], false),
            ("", vec![], false),
            ("s-1-5-18", vec![], false),
            ("S-1-5-18-0", vec![], false),
            (user, vec![group("S-1-5-32-5440", 0xF)], false),
            (user, vec![group("S-1-5-32-54", 0xF)], false),
            (user, vec![group("s-1-5-32-544", 0xF)], false),
        ];
        for (user, groups, privileged) in cases {
            assert_eq!(
                is_privileged(user, &groups),
                privileged,
                "{user} {groups:?}"
            );
        }
    }

    /// This process's own token is read and, as the tests run non-elevated (AGENTS.md section 3), not privileged.
    #[test]
    fn os_this_process_reads_as_not_privileged() {
        assert!(!process_is_privileged().unwrap());
    }

    #[test]
    fn os_the_token_of_a_process_by_id_names_its_user() {
        let me = process_user_sid().unwrap();
        let own = Token::of_process(std::process::id()).unwrap();
        assert_eq!(own.user_sid().unwrap(), me);
        // The System process (PID 4): its token is closed to a user, or names another user.
        let system = Token::of_process(4).and_then(|t| t.user_sid());
        assert!(system.is_err() || system.unwrap() != me);
    }

    #[test]
    fn os_a_restricted_copy_keeps_the_user_and_can_be_impersonated() {
        let me = process_user_sid().unwrap();
        let token = Token::process()
            .unwrap()
            .restricted(&[&me, INTERACTIVE])
            .unwrap();
        assert_eq!(token.user_sid().unwrap(), me);
        let guard = token.impersonate().unwrap();
        drop(guard);
        let low = Token::process().unwrap().low_integrity().unwrap();
        let _guard = low.impersonate().unwrap();
    }

    #[test]
    fn aliases_are_refused_as_sids() {
        let e = Token::process().unwrap().restricted(&["BA"]).err().unwrap();
        assert_eq!(e.api(), "ConvertStringSidToSidW");
    }
}
