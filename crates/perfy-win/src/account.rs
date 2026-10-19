//! Account lookups by SID (`LookupAccountSidW`) for the installer's custom action (M3b, architecture.md §7.3):
//! the reader SID must resolve to a user account, and the local name of a built-in group is what
//! `NetLocalGroupAddMembers` takes. Names are never parsed or compared: they are only logged or passed back to
//! the API they came for.

#![deny(
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    clippy::unwrap_used
)]

use crate::bytes::wide_until_nul;
use crate::error::{Error, Result};
use crate::token::LocalSid;
use windows_sys::Win32::Security::{LookupAccountSidW, SID_NAME_USE};

/// `ERROR_NONE_MAPPED`.
const ERROR_NONE_MAPPED: u32 = 1332;
const ERROR_INSUFFICIENT_BUFFER: u32 = 122;

/// `SidTypeUser`.
pub const SID_TYPE_USER: i32 = 1;
/// `SidTypeAlias` (a built-in local group such as Performance Monitor Users).
pub const SID_TYPE_ALIAS: i32 = 4;

/// A resolved account: domain (or `BUILTIN`, `NT SERVICE`), name and `SID_NAME_USE`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Account {
    pub domain: String,
    pub name: String,
    pub kind: i32,
}

impl Account {
    /// `domain\name`, for logs.
    pub fn display(&self) -> String {
        if self.domain.is_empty() {
            self.name.clone()
        } else {
            format!("{}\\{}", self.domain, self.name)
        }
    }
}

/// Resolves `sid` (`S-1-...` text) on the local machine; `None` when it maps to no account.
pub fn lookup_sid(sid: &str) -> Result<Option<Account>> {
    let local = LocalSid::parse(sid)?;
    let mut name_len = 256u32;
    let mut domain_len = 256u32;
    for _ in 0..3 {
        let mut name = vec![0u16; usize::try_from(name_len).unwrap_or(256)];
        let mut domain = vec![0u16; usize::try_from(domain_len).unwrap_or(256)];
        let mut kind: SID_NAME_USE = 0;
        // SAFETY: the SID is valid while `local` lives; both buffers are writable for the lengths passed;
        // every out pointer outlives the call; a null system name means the local machine.
        let ok = unsafe {
            LookupAccountSidW(
                std::ptr::null(),
                local.as_psid(),
                name.as_mut_ptr(),
                &mut name_len,
                domain.as_mut_ptr(),
                &mut domain_len,
                &mut kind,
            )
        };
        if ok != 0 {
            return Ok(Some(Account {
                domain: wide_until_nul(&domain),
                name: wide_until_nul(&name),
                kind,
            }));
        }
        let e = Error::last("LookupAccountSidW");
        match e.code().map(|(_, c)| c) {
            Some(ERROR_NONE_MAPPED) => return Ok(None),
            Some(ERROR_INSUFFICIENT_BUFFER) if name_len <= 4096 && domain_len <= 4096 => {}
            _ => return Err(e),
        }
    }
    Err(Error::Malformed {
        api: "LookupAccountSidW",
        what: "the name kept growing",
    })
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn os_builtin_groups_and_the_current_user_resolve() {
        let users = lookup_sid("S-1-5-32-545").unwrap().unwrap();
        assert_eq!(users.kind, SID_TYPE_ALIAS);
        let me = crate::token::process_user_sid().unwrap();
        let account = lookup_sid(&me).unwrap().unwrap();
        assert_eq!(account.kind, SID_TYPE_USER, "{}", account.display());
    }

    #[test]
    fn os_an_unknown_account_maps_to_nothing() {
        assert_eq!(lookup_sid("S-1-5-21-1-2-3-4000000000").unwrap(), None);
    }

    #[test]
    fn aliases_and_names_are_not_sids() {
        assert!(lookup_sid("SY").is_err());
        assert!(lookup_sid("Administrators").is_err());
    }
}
