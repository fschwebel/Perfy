//! Security descriptors of files and folders, read through a handle, and the "admin-only" policy of
//! the vendor loader (`docs/security/threat-model.md` section 9.4, step 3).
//!
//! The descriptor is parsed here from its self-relative byte form with bounded readers, so that the
//! policy is a pure function with unit tests on hand-built descriptors; only [`read`] calls the OS.

#![deny(
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    clippy::unwrap_used
)]

use crate::bytes::{AlignedBuf, slice_at, u8_at, u16_at, u32_at};
use crate::error::{Error, Result};
use std::fmt;
use std::os::windows::io::{AsRawHandle, BorrowedHandle};
use windows_sys::Win32::Foundation::ERROR_INSUFFICIENT_BUFFER;
use windows_sys::Win32::Security::{
    DACL_SECURITY_INFORMATION, GetKernelObjectSecurity, OWNER_SECURITY_INFORMATION,
};

/// `S-1-5-18`, LocalSystem.
pub const SYSTEM: &str = "S-1-5-18";
/// `S-1-5-32-544`, BUILTIN\Administrators.
pub const ADMINISTRATORS: &str = "S-1-5-32-544";
/// `NT SERVICE\TrustedInstaller`.
pub const TRUSTED_INSTALLER: &str =
    "S-1-5-80-956008885-3418522649-1831038044-1853292631-2271478464";
/// `S-1-5-11`, Authenticated Users.
pub const AUTHENTICATED_USERS: &str = "S-1-5-11";
/// BUILTIN\Users.
pub const USERS: &str = "S-1-5-32-545";

/// Owners and ACE trustees that may write a vendor file or one of its folders.
pub const TRUSTED: [&str; 3] = [SYSTEM, ADMINISTRATORS, TRUSTED_INSTALLER];

const SE_DACL_PRESENT: u16 = 0x0004;
/// `SE_DACL_PROTECTED`: the DACL does not inherit from the parent (`D:P` in SDDL).
pub const SE_DACL_PROTECTED: u16 = 0x1000;
const SE_SELF_RELATIVE: u16 = 0x8000;

const ACCESS_ALLOWED: u8 = 0;
const ACCESS_DENIED: u8 = 1;
const ACCESS_ALLOWED_CALLBACK: u8 = 9;
const ACCESS_DENIED_OBJECT: u8 = 6;
const ACCESS_DENIED_CALLBACK: u8 = 10;
const ACCESS_DENIED_CALLBACK_OBJECT: u8 = 12;

/// `OBJECT_INHERIT_ACE | CONTAINER_INHERIT_ACE` (the tests' entries).
#[cfg(test)]
const INHERITS: u8 = 0x01 | 0x02;
/// `INHERIT_ONLY_ACE`: the entry applies to children only, not to this object.
const INHERIT_ONLY: u8 = 0x08;

/// `FILE_ADD_SUBDIRECTORY`: the right of the standard `C:\` entries for Authenticated Users (Windows 11) and Users
/// (Windows Server).
const ADD_SUBDIRECTORY: u32 = 0x0004;
/// `FILE_ADD_FILE` (the same bit as write data).
const ADD_FILE: u32 = 0x0002;

/// `CONTAINER_INHERIT_ACE`.
const CONTAINER_INHERIT: u8 = 0x02;
/// The rights that count on a volume root (DEC-188): those that let a trustee rename, delete or replace an entry
/// that exists under the root, or give itself that right: delete child, WRITE_DAC, WRITE_OWNER, GENERIC_ALL and
/// GENERIC_WRITE (kept although it maps to no delete-child right). Creating files and folders, writing attributes
/// and extended attributes, and DELETE (a volume root cannot be deleted or renamed) cannot change what
/// `X:\Program Files` or `X:\ProgramData` resolve to; each folder below the root is checked in full on its own.
const VOLUME_ROOT_RIGHTS: u32 = 0x0000_0040 | 0x0004_0000 | 0x0008_0000 | 0x1000_0000 | 0x4000_0000;
/// The rights of Windows' default `%ProgramData%` entry for Users, `(A;CI;DCLCRPCR;;;BU)`: add file, add
/// subfolder, write extended attributes, write attributes (0x116). No DELETE and no delete-child: a user can
/// create entries in `%ProgramData%` but cannot rename or delete a protected folder there (SG5-F01, DEC-107).
const PROGRAM_DATA_USERS_RIGHTS: u32 = 0x0116;

/// Where a folder of an ancestor check is, for the one standard entry each such place may carry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FolderPlace {
    /// Any other folder: no exception.
    Plain,
    /// A volume root (`X:\`): only the rights of `VOLUME_ROOT_RIGHTS` count, from any trustee (DEC-188, replacing
    /// the exact Windows 11 and Windows Server entries of DEC-187): rights to create entries in the root cannot
    /// replace an entry that exists.
    VolumeRoot,
    /// A volume root that is itself a search folder (a PATH entry, for the inventory's report): the rights of
    /// `VolumeRoot` and add file (0x2), since a file planted in the root is found by name there (DEC-188 review).
    SearchRoot,
    /// `%ProgramData%` itself (never a subfolder): Windows' default `(A;CI;DCLCRPCR;;;BU)` entry is ignored, with
    /// exactly that mask and those flags (SG5-F01, DEC-107).
    ProgramData,
}

/// Rights that let a trustee change a file or folder, or what it contains or resolves to:
/// write data / add file, append data / add subfolder, write extended attributes, delete child, write
/// attributes, DELETE, WRITE_DAC, WRITE_OWNER, GENERIC_ALL and GENERIC_WRITE. Write-EA and
/// write-attributes are stricter than the design's list, which none of the expected folders grants.
pub const WRITE_RIGHTS: u32 = 0x0000_0002
    | 0x0000_0004
    | 0x0000_0010
    | 0x0000_0040
    | 0x0000_0100
    | 0x0001_0000
    | 0x0004_0000
    | 0x0008_0000
    | 0x1000_0000
    | 0x4000_0000;

/// Rights that let a trustee create a subfolder in a folder, or give itself that right: add subfolder
/// (`FILE_ADD_SUBDIRECTORY`, the same bit as append data), WRITE_DAC, WRITE_OWNER, GENERIC_ALL and
/// GENERIC_WRITE (which maps to `FILE_GENERIC_WRITE` and includes the add-subfolder bit). A subset of
/// [`WRITE_RIGHTS`]: advice D8 judges a missing PATH folder by these rights on its nearest existing parent.
pub const CREATE_FOLDER_RIGHTS: u32 =
    ADD_SUBDIRECTORY | 0x0004_0000 | 0x0008_0000 | 0x1000_0000 | 0x4000_0000;
/// Rights that let a trustee change a registry key or what it resolves to: KEY_SET_VALUE, KEY_CREATE_SUB_KEY,
/// KEY_CREATE_LINK, DELETE, WRITE_DAC, WRITE_OWNER, GENERIC_ALL and GENERIC_WRITE.
pub const KEY_WRITE_RIGHTS: u32 = 0x0000_0002
    | 0x0000_0004
    | 0x0000_0020
    | 0x0001_0000
    | 0x0004_0000
    | 0x0008_0000
    | 0x1000_0000
    | 0x4000_0000;

/// One access-control entry. `sid` is parsed for the allow and deny entry types only.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Ace {
    pub kind: u8,
    pub flags: u8,
    pub mask: u32,
    pub sid: Option<String>,
}

/// Owner and DACL of an object. `dacl == None` is a NULL DACL (full access for everyone).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Descriptor {
    pub owner: Option<String>,
    pub dacl: Option<Vec<Ace>>,
}

/// Why a descriptor is not admin-only.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AclProblem {
    /// The descriptor bytes did not parse.
    Malformed,
    /// No owner, or an owner other than SYSTEM, Administrators or TrustedInstaller.
    OwnerNotTrusted(Option<String>),
    /// No DACL: everyone has full access.
    NullDacl,
    /// An ACE type the policy does not know (fail closed).
    UnknownAceType(u8),
    /// An untrusted trustee holds a write right.
    WritableBy { sid: String, mask: u32 },
}

impl fmt::Display for AclProblem {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Malformed => write!(f, "malformed security descriptor"),
            Self::OwnerNotTrusted(Some(sid)) => write!(f, "owner {sid} is not an administrator"),
            Self::OwnerNotTrusted(None) => write!(f, "no owner"),
            Self::NullDacl => write!(f, "NULL DACL"),
            Self::UnknownAceType(t) => write!(f, "unknown ACE type {t}"),
            Self::WritableBy { sid, mask } => write!(f, "{sid} has write rights 0x{mask:08X}"),
        }
    }
}

/// A binary SID at `off` as `S-1-...` text, with its length in bytes.
pub fn sid_at(b: &[u8], off: usize) -> Option<(String, usize)> {
    if u8_at(b, off)? != 1 {
        return None;
    }
    let count = usize::from(u8_at(b, off.checked_add(1)?)?);
    if count > 15 {
        return None;
    }
    let auth = slice_at(b, off.checked_add(2)?, 6)?;
    let authority = auth
        .iter()
        .fold(0u64, |acc, &byte| (acc << 8) | u64::from(byte));
    let mut text = if authority < (1 << 32) {
        format!("S-1-{authority}")
    } else {
        format!("S-1-0x{authority:012X}")
    };
    for i in 0..count {
        let sub = u32_at(b, off.checked_add(8)?.checked_add(i.checked_mul(4)?)?)?;
        text.push_str(&format!("-{sub}"));
    }
    Some((text, count.checked_mul(4)?.checked_add(8)?))
}

fn aces_at(b: &[u8], off: usize) -> Option<Vec<Ace>> {
    let revision = u8_at(b, off)?;
    if revision != 2 && revision != 4 {
        return None;
    }
    let size = usize::from(u16_at(b, off.checked_add(2)?)?);
    let count = u16_at(b, off.checked_add(4)?)?;
    let acl = slice_at(b, off, size)?;
    let mut aces = Vec::with_capacity(usize::from(count));
    let mut pos = 8usize;
    for _ in 0..count {
        let kind = u8_at(acl, pos)?;
        let flags = u8_at(acl, pos.checked_add(1)?)?;
        let ace_size = usize::from(u16_at(acl, pos.checked_add(2)?)?);
        if ace_size < 8 {
            return None;
        }
        let ace = slice_at(acl, pos, ace_size)?;
        let mask = u32_at(ace, 4)?;
        let sid = match kind {
            ACCESS_ALLOWED | ACCESS_DENIED | ACCESS_ALLOWED_CALLBACK | ACCESS_DENIED_CALLBACK => {
                Some(sid_at(ace, 8)?.0)
            }
            _ => None,
        };
        aces.push(Ace {
            kind,
            flags,
            mask,
            sid,
        });
        pos = pos.checked_add(ace_size)?;
    }
    Some(aces)
}

/// Parses a self-relative security descriptor; `None` if it is malformed.
pub fn parse(b: &[u8]) -> Option<Descriptor> {
    if u8_at(b, 0)? != 1 {
        return None;
    }
    let control = u16_at(b, 2)?;
    if control & SE_SELF_RELATIVE == 0 {
        return None;
    }
    let owner_off = usize::try_from(u32_at(b, 4)?).ok()?;
    let dacl_off = usize::try_from(u32_at(b, 16)?).ok()?;
    let owner = if owner_off == 0 {
        None
    } else {
        Some(sid_at(b, owner_off)?.0)
    };
    let dacl = if control & SE_DACL_PRESENT == 0 || dacl_off == 0 {
        None
    } else {
        Some(aces_at(b, dacl_off)?)
    };
    Some(Descriptor { owner, dacl })
}

/// The control word of a self-relative descriptor (`SE_*` bits); `None` if it is malformed.
pub fn control(b: &[u8]) -> Option<u16> {
    if u8_at(b, 0)? != 1 {
        return None;
    }
    u16_at(b, 2)
}

/// The admin-only policy: the owner is SYSTEM, Administrators or TrustedInstaller, and no other
/// trustee holds a [`WRITE_RIGHTS`] bit. Inherit-only entries and deny entries are ignored (deny
/// entries only remove rights); unknown entry types fail closed. On a volume root (`volume_root`), only the
/// rights that can replace or re-permission an existing entry count (DEC-188): delete child, WRITE_DAC,
/// WRITE_OWNER, GENERIC_ALL and GENERIC_WRITE.
pub fn admin_only(d: &Descriptor, volume_root: bool) -> std::result::Result<(), AclProblem> {
    writable_only_by(d, &TRUSTED, volume_root)
}

/// [`admin_only`] for a folder of a known place ([`FolderPlace`]): the vendor loader's ancestor check, where the
/// staged modules folder lies under `%ProgramData%` (SG5-F01).
pub fn admin_only_at(d: &Descriptor, place: FolderPlace) -> std::result::Result<(), AclProblem> {
    held_only_by(d, &TRUSTED, WRITE_RIGHTS, place)
}

/// The admin-only policy with an explicit list of trusted owners and writers (the service's `config.toml`
/// trusts SYSTEM and Administrators only; tests trust their own user in their place).
pub fn writable_only_by(
    d: &Descriptor,
    trusted_sids: &[&str],
    volume_root: bool,
) -> std::result::Result<(), AclProblem> {
    let place = if volume_root {
        FolderPlace::VolumeRoot
    } else {
        FolderPlace::Plain
    };
    held_only_by(d, trusted_sids, WRITE_RIGHTS, place)
}

/// The "create subfolder" policy: the owner is SYSTEM, Administrators or TrustedInstaller, and no other
/// trustee holds a [`CREATE_FOLDER_RIGHTS`] bit on the folder itself. Used for the nearest existing parent of
/// a missing PATH folder: whoever may create a subfolder there can create the missing folder and plant
/// files in it. The volume-root exception of [`admin_only`] does not apply: the standard `C:\` entry
/// granting Authenticated Users "create folders" is exactly that right. A `WritableBy` problem carries the
/// trustee and its mask.
pub fn subfolders_only_by_admins(d: &Descriptor) -> std::result::Result<(), AclProblem> {
    held_only_by(d, &TRUSTED, CREATE_FOLDER_RIGHTS, FolderPlace::Plain)
}

/// The admin-only policy of a registry key (SG2 B1-F03): owner in `trusted_sids`, and no other trustee holds a
/// [`KEY_WRITE_RIGHTS`] bit on the key itself (inherit-only entries apply to subkeys only).
pub fn key_writable_only_by(
    d: &Descriptor,
    trusted_sids: &[&str],
) -> std::result::Result<(), AclProblem> {
    held_only_by(d, trusted_sids, KEY_WRITE_RIGHTS, FolderPlace::Plain)
}

/// Whether only the owner and entries of `trusted_sids` hold a bit of `rights` (see [`admin_only`]).
fn held_only_by(
    d: &Descriptor,
    trusted_sids: &[&str],
    rights: u32,
    place: FolderPlace,
) -> std::result::Result<(), AclProblem> {
    let trusted = |sid: &str| trusted_sids.contains(&sid);
    match &d.owner {
        Some(sid) if trusted(sid) => {}
        other => return Err(AclProblem::OwnerNotTrusted(other.clone())),
    }
    let Some(dacl) = &d.dacl else {
        return Err(AclProblem::NullDacl);
    };
    let rights = match place {
        FolderPlace::VolumeRoot => rights & VOLUME_ROOT_RIGHTS,
        FolderPlace::SearchRoot => rights & (VOLUME_ROOT_RIGHTS | ADD_FILE),
        FolderPlace::Plain | FolderPlace::ProgramData => rights,
    };
    for ace in dacl {
        match ace.kind {
            ACCESS_DENIED
            | ACCESS_DENIED_OBJECT
            | ACCESS_DENIED_CALLBACK
            | ACCESS_DENIED_CALLBACK_OBJECT => continue,
            ACCESS_ALLOWED => {}
            other => return Err(AclProblem::UnknownAceType(other)),
        }
        if ace.flags & INHERIT_ONLY != 0 {
            continue;
        }
        let Some(sid) = &ace.sid else {
            return Err(AclProblem::Malformed);
        };
        if trusted(sid) || ace.mask & rights == 0 {
            continue;
        }
        if place == FolderPlace::ProgramData
            && sid == USERS
            && ace.mask == PROGRAM_DATA_USERS_RIGHTS
            && ace.flags == CONTAINER_INHERIT
        {
            continue;
        }
        return Err(AclProblem::WritableBy {
            sid: sid.clone(),
            mask: ace.mask,
        });
    }
    Ok(())
}

/// Largest descriptor accepted.
const MAX_DESCRIPTOR: u32 = 64 * 1024;

/// Reads the owner and DACL of the object behind `handle` (opened with `READ_CONTROL`) as a
/// self-relative descriptor.
pub fn read(handle: BorrowedHandle<'_>) -> Result<Vec<u8>> {
    let info = OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION;
    let mut needed = 0u32;
    // SAFETY: a size query: the buffer pointer is null with length 0, `needed` is a valid out pointer,
    // and `handle` is a live handle borrowed for the call.
    let ok = unsafe {
        GetKernelObjectSecurity(
            handle.as_raw_handle(),
            info,
            std::ptr::null_mut(),
            0,
            &mut needed,
        )
    };
    if ok != 0 {
        return Err(Error::Malformed {
            api: "GetKernelObjectSecurity",
            what: "empty descriptor",
        });
    }
    let e = Error::last("GetKernelObjectSecurity");
    if e.code() != Some((crate::CodeKind::Win32, ERROR_INSUFFICIENT_BUFFER)) {
        return Err(e);
    }
    if needed == 0 || needed > MAX_DESCRIPTOR {
        return Err(Error::TooLarge {
            api: "GetKernelObjectSecurity",
            needed: usize::try_from(needed).unwrap_or(usize::MAX),
        });
    }
    let mut buf = AlignedBuf::zeroed(usize::try_from(needed).unwrap_or(0));
    let mut written = 0u32;
    // SAFETY: `buf` is a writable, 8-byte aligned buffer of `capacity_u32()` bytes that outlives the
    // call; `written` is a valid out pointer; `handle` is live for the call.
    let ok = unsafe {
        GetKernelObjectSecurity(
            handle.as_raw_handle(),
            info,
            buf.as_mut_ptr(),
            buf.capacity_u32(),
            &mut written,
        )
    };
    if ok == 0 {
        return Err(Error::last("GetKernelObjectSecurity"));
    }
    buf.set_len(usize::try_from(needed).unwrap_or(0));
    Ok(buf.bytes().to_vec())
}

#[cfg(test)]
#[allow(
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    clippy::unwrap_used
)]
mod tests {
    use super::*;

    /// A binary SID from `S-1-<auth>-<sub>...` text (test builder).
    fn sid(text: &str) -> Vec<u8> {
        let parts: Vec<u64> = text[2..].split('-').map(|p| p.parse().unwrap()).collect();
        let mut b = vec![1u8, (parts.len() - 2) as u8];
        b.extend_from_slice(&parts[1].to_be_bytes()[2..]);
        for sub in &parts[2..] {
            b.extend_from_slice(&(*sub as u32).to_le_bytes());
        }
        b
    }

    fn ace(kind: u8, flags: u8, mask: u32, trustee: &str) -> Vec<u8> {
        let s = sid(trustee);
        let size = 8 + s.len();
        let mut b = vec![kind, flags];
        b.extend_from_slice(&(size as u16).to_le_bytes());
        b.extend_from_slice(&mask.to_le_bytes());
        b.extend_from_slice(&s);
        b
    }

    /// A self-relative descriptor with `owner` and a DACL of `aces` (`None` = no DACL).
    fn descriptor(owner: &str, aces: Option<&[Vec<u8>]>) -> Vec<u8> {
        let owner = sid(owner);
        let mut control = SE_SELF_RELATIVE;
        let owner_off = 20u32;
        let dacl_off = owner_off + owner.len() as u32;
        let mut tail = owner.clone();
        if let Some(aces) = aces {
            control |= SE_DACL_PRESENT;
            let body: Vec<u8> = aces.concat();
            tail.extend_from_slice(&[2, 0]);
            tail.extend_from_slice(&((8 + body.len()) as u16).to_le_bytes());
            tail.extend_from_slice(&(aces.len() as u16).to_le_bytes());
            tail.extend_from_slice(&[0, 0]);
            tail.extend_from_slice(&body);
        }
        let mut b = vec![1, 0];
        b.extend_from_slice(&control.to_le_bytes());
        b.extend_from_slice(&owner_off.to_le_bytes());
        b.extend_from_slice(&0u32.to_le_bytes());
        b.extend_from_slice(&0u32.to_le_bytes());
        let dacl = if aces.is_some() { dacl_off } else { 0 };
        b.extend_from_slice(&dacl.to_le_bytes());
        b.extend_from_slice(&tail);
        b
    }

    const USERS: &str = "S-1-5-32-545";
    const READ_EXECUTE: u32 = 0x0012_00A9;
    const FULL: u32 = 0x001F_01FF;

    fn check(owner: &str, aces: &[Vec<u8>], root: bool) -> std::result::Result<(), AclProblem> {
        admin_only(&parse(&descriptor(owner, Some(aces))).unwrap(), root)
    }

    #[test]
    fn sids_render_as_text() {
        let b = sid(TRUSTED_INSTALLER);
        assert_eq!(sid_at(&b, 0), Some((TRUSTED_INSTALLER.to_owned(), b.len())));
        assert_eq!(sid_at(&sid(SYSTEM), 0).unwrap().0, SYSTEM);
        assert_eq!(sid_at(&[2, 0, 0, 0, 0, 0, 0, 5], 0), None, "revision 2");
        assert_eq!(
            sid_at(&[1, 16, 0, 0, 0, 0, 0, 5], 0),
            None,
            "16 sub-authorities"
        );
        assert_eq!(sid_at(&sid(SYSTEM)[..11], 0), None, "truncated");
    }

    /// SG2 B1-F03: the registry policy counts KEY_CREATE_LINK (0x20, FILE_EXECUTE for a file) and the other key
    /// write rights; read rights (KEY_READ 0x20019) and inherit-only entries pass.
    #[test]
    fn key_policy_counts_registry_write_rights() {
        const KEY_READ: u32 = 0x0002_0019;
        const KEY_ALL: u32 = 0x000F_003F;
        let installed = [
            ace(0, 0x02, KEY_ALL, SYSTEM),
            ace(0, 0x02, KEY_ALL, ADMINISTRATORS),
            ace(0, 0x02, KEY_READ, USERS),
            ace(0, 0x0A, 0x1000_0000, "S-1-3-0"),
        ];
        let key = |owner: &str, aces: &[Vec<u8>]| {
            key_writable_only_by(
                &parse(&descriptor(owner, Some(aces))).unwrap(),
                &[SYSTEM, ADMINISTRATORS],
            )
        };
        assert_eq!(key(ADMINISTRATORS, &installed), Ok(()));
        for mask in [
            0x0000_0002,
            0x0000_0004,
            0x0000_0020,
            0x0004_0000,
            0x4000_0000,
        ] {
            let mut aces = installed.to_vec();
            aces.push(ace(0, 0, mask, USERS));
            assert_eq!(
                key(ADMINISTRATORS, &aces),
                Err(AclProblem::WritableBy {
                    sid: USERS.to_owned(),
                    mask
                })
            );
        }
        // KEY_CREATE_LINK is not a file write right: only the key policy catches it.
        let link = [ace(0, 0, 0x0000_0020, USERS)];
        assert_eq!(check(ADMINISTRATORS, &link, false), Ok(()));
        assert!(key(ADMINISTRATORS, &link).is_err());
        assert!(matches!(
            key(USERS, &installed),
            Err(AclProblem::OwnerNotTrusted(_))
        ));
    }

    #[test]
    fn a_system32_like_descriptor_is_admin_only() {
        let aces = [
            ace(0, 0x0B, 0x1000_0000, "S-1-3-0"), // (A;OICIIO;GA;;;CO)
            ace(0, 0, 0x0013_01BF, SYSTEM),
            ace(0, 0, 0x0013_01BF, ADMINISTRATORS),
            ace(0, 0, READ_EXECUTE, USERS),
            ace(0, 0, FULL, TRUSTED_INSTALLER),
            ace(0, 0, READ_EXECUTE, "S-1-15-2-1"),
        ];
        assert_eq!(check(TRUSTED_INSTALLER, &aces, false), Ok(()));
    }

    #[test]
    fn an_untrusted_owner_is_refused() {
        let aces = [ace(0, 0, FULL, SYSTEM)];
        assert_eq!(
            check("S-1-5-21-1-2-3-1001", &aces, false),
            Err(AclProblem::OwnerNotTrusted(Some(
                "S-1-5-21-1-2-3-1001".into()
            )))
        );
    }

    #[test]
    fn each_write_right_for_users_is_refused() {
        for bit in (0..32).map(|i| 1u32 << i).filter(|b| b & WRITE_RIGHTS != 0) {
            let aces = [ace(0, 0, READ_EXECUTE | bit, USERS)];
            assert_eq!(
                check(SYSTEM, &aces, false),
                Err(AclProblem::WritableBy {
                    sid: USERS.into(),
                    mask: READ_EXECUTE | bit
                }),
                "bit 0x{bit:08X}"
            );
        }
    }

    #[test]
    fn a_null_dacl_is_refused() {
        let d = parse(&descriptor(SYSTEM, None)).unwrap();
        assert_eq!(d.dacl, None);
        assert_eq!(admin_only(&d, false), Err(AclProblem::NullDacl));
    }

    #[test]
    fn inherit_only_and_deny_entries_are_ignored() {
        let aces = [
            ace(0, INHERIT_ONLY | INHERITS, FULL, USERS),
            ace(1, 0, FULL, USERS),
            ace(0, 0, READ_EXECUTE, USERS),
        ];
        assert_eq!(check(ADMINISTRATORS, &aces, false), Ok(()));
    }

    #[test]
    fn unknown_ace_types_fail_closed() {
        let mut odd = ace(0, 0, READ_EXECUTE, USERS);
        odd[0] = 5; // ACCESS_ALLOWED_OBJECT_ACE: not expected on files
        assert_eq!(
            check(SYSTEM, &[odd], false),
            Err(AclProblem::UnknownAceType(5))
        );
        let callback = ace(ACCESS_ALLOWED_CALLBACK, 0, READ_EXECUTE, USERS);
        assert_eq!(
            check(SYSTEM, &[callback], false),
            Err(AclProblem::UnknownAceType(ACCESS_ALLOWED_CALLBACK))
        );
    }

    /// DEC-188: on a volume root, any trustee may hold rights that only create entries (add file, add subfolder,
    /// write attributes and extended attributes) or DELETE, with any flags: Windows 11's `(A;;LC;;;AU)`, Windows
    /// Server's `(A;CI;LC;;;BU)` and Windows Sandbox's Modify entry for Authenticated Users all pass. On any other
    /// folder the same entries refuse.
    #[test]
    fn rights_that_only_create_entries_are_ignored_on_a_volume_root_only() {
        // Modify, (A;OICI;0x1301bf;;;AU): the Sandbox's C:\ entry seen on 2026-11-09.
        let sandbox = 0x0013_01BF;
        for (flags, mask, trustee) in [
            (0, ADD_SUBDIRECTORY, AUTHENTICATED_USERS),
            (CONTAINER_INHERIT, ADD_SUBDIRECTORY, USERS),
            (INHERITS, sandbox, AUTHENTICATED_USERS),
            (
                0,
                READ_EXECUTE | 0x0000_0002 | 0x0000_0004 | 0x0000_0010 | 0x0000_0100,
                "S-1-1-0",
            ),
            (INHERITS | 0x10, 0x0001_0000, "S-1-5-21-1-2-3-1001"),
        ] {
            let entry = ace(0, flags, mask, trustee);
            assert_eq!(
                check(TRUSTED_INSTALLER, std::slice::from_ref(&entry), true),
                Ok(()),
                "{flags:#x} {mask:#x} {trustee}"
            );
            assert_eq!(
                check(TRUSTED_INSTALLER, &[entry], false),
                Err(AclProblem::WritableBy {
                    sid: trustee.into(),
                    mask
                }),
                "{flags:#x} {mask:#x} {trustee}"
            );
        }
    }

    /// DEC-188: on a volume root, each right that can rename, delete or replace an existing entry, or grant itself
    /// that right, refuses, from any untrusted trustee and with the create rights beside it.
    #[test]
    fn each_right_that_can_replace_an_entry_refuses_on_a_volume_root() {
        for bit in [
            0x0000_0040,
            0x0004_0000,
            0x0008_0000,
            0x1000_0000,
            0x4000_0000,
        ] {
            for trustee in [AUTHENTICATED_USERS, USERS, "S-1-1-0", "S-1-5-21-1-2-3-1001"] {
                let mask = ADD_SUBDIRECTORY | bit;
                assert_eq!(
                    check(TRUSTED_INSTALLER, &[ace(0, INHERITS, mask, trustee)], true),
                    Err(AclProblem::WritableBy {
                        sid: trustee.into(),
                        mask
                    }),
                    "bit 0x{bit:08X} {trustee}"
                );
            }
        }
        assert_eq!(VOLUME_ROOT_RIGHTS & !WRITE_RIGHTS, 0, "a subset");
        // The owner rule is unchanged on a volume root.
        assert!(matches!(
            check("S-1-5-21-1-2-3-1001", &[ace(0, 0, FULL, SYSTEM)], true),
            Err(AclProblem::OwnerNotTrusted(_))
        ));
    }

    /// DEC-187: the complete `C:\` DACL of a default Windows Server 2025 (read on the first T4 session, 2026-11-08)
    /// passes as a volume root; the same DACL on any other folder still refuses.
    #[test]
    fn the_default_windows_server_root_passes() {
        // O:TI D:(A;OICIIO;GA;;;CO)(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)(A;OICI;0x1200a9;;;BU)(A;CI;LC;;;BU)
        // (A;CIIO;DC;;;BU)(A;;0x1000a1;;;S-1-15-3-65536-...)
        let server = [
            ace(0, INHERITS | INHERIT_ONLY, 0x1000_0000, "S-1-3-0"),
            ace(0, INHERITS, 0x001f_01ff, SYSTEM),
            ace(0, INHERITS, 0x001f_01ff, ADMINISTRATORS),
            ace(0, INHERITS, 0x0012_00a9, USERS),
            ace(0, CONTAINER_INHERIT, ADD_SUBDIRECTORY, USERS),
            ace(0, CONTAINER_INHERIT | INHERIT_ONLY, 0x0000_0002, USERS),
            ace(
                0,
                0,
                0x0010_00a1,
                "S-1-15-3-65536-1888954469-739942743-1668119174-2468466756-4239452838-1296943325-355587736-700089176",
            ),
        ];
        assert_eq!(check(TRUSTED_INSTALLER, &server, true), Ok(()));
        assert!(check(TRUSTED_INSTALLER, &server, false).is_err());
    }

    /// SG5-F01 (DEC-107): Windows' default `%ProgramData%` entry for Users is ignored on `%ProgramData%` itself
    /// only, with exactly its mask and flags; anything else still refuses.
    #[test]
    fn the_program_data_users_entry_is_ignored_only_on_program_data() {
        let at = |place: FolderPlace, aces: &[Vec<u8>]| {
            admin_only_at(&parse(&descriptor(SYSTEM, Some(aces))).unwrap(), place)
        };
        let system = ace(0, INHERITS, FULL, SYSTEM);
        let read = ace(0, INHERITS, READ_EXECUTE, USERS);
        let default = ace(0, CONTAINER_INHERIT, PROGRAM_DATA_USERS_RIGHTS, USERS);
        let all = [system.clone(), read.clone(), default.clone()];
        assert_eq!(at(FolderPlace::ProgramData, &all), Ok(()));
        // The same entry on a subfolder or another folder refuses (a volume root counts other rights, DEC-188).
        assert_eq!(
            at(FolderPlace::Plain, &all),
            Err(AclProblem::WritableBy {
                sid: USERS.into(),
                mask: PROGRAM_DATA_USERS_RIGHTS
            })
        );
        assert!(check(SYSTEM, &all, false).is_err());
        // Another mask (one more right: delete child, DELETE, or write DAC), other flags, or another SID refuses.
        for (flags, mask, trustee) in [
            (CONTAINER_INHERIT, PROGRAM_DATA_USERS_RIGHTS | 0x40, USERS),
            (
                CONTAINER_INHERIT,
                PROGRAM_DATA_USERS_RIGHTS | 0x0001_0000,
                USERS,
            ),
            (
                CONTAINER_INHERIT,
                PROGRAM_DATA_USERS_RIGHTS | 0x0004_0000,
                USERS,
            ),
            (CONTAINER_INHERIT, 0x0006, USERS),
            (INHERITS, PROGRAM_DATA_USERS_RIGHTS, USERS),
            (0, PROGRAM_DATA_USERS_RIGHTS, USERS),
            (CONTAINER_INHERIT | 0x10, PROGRAM_DATA_USERS_RIGHTS, USERS),
            (
                CONTAINER_INHERIT,
                PROGRAM_DATA_USERS_RIGHTS,
                AUTHENTICATED_USERS,
            ),
            (CONTAINER_INHERIT, PROGRAM_DATA_USERS_RIGHTS, "S-1-1-0"),
        ] {
            let other = ace(0, flags, mask, trustee);
            assert!(
                at(FolderPlace::ProgramData, &[system.clone(), other]).is_err(),
                "{flags:#x} {mask:#x} {trustee}"
            );
        }
        // The exception does not lift the owner rule.
        assert!(
            admin_only_at(
                &parse(&descriptor(USERS, Some(&all))).unwrap(),
                FolderPlace::ProgramData
            )
            .is_err()
        );
    }

    fn subfolders(owner: &str, aces: &[Vec<u8>]) -> std::result::Result<(), AclProblem> {
        subfolders_only_by_admins(&parse(&descriptor(owner, Some(aces))).unwrap())
    }

    #[test]
    fn the_create_subfolder_policy_counts_only_the_rights_that_create_a_folder() {
        // The standard C:\ entry (A;;LC;;;AU): admin-only for writing, but it lets any user create a folder.
        let lc = ace(0, 0, ADD_SUBDIRECTORY, AUTHENTICATED_USERS);
        assert_eq!(
            subfolders(TRUSTED_INSTALLER, std::slice::from_ref(&lc)),
            Err(AclProblem::WritableBy {
                sid: AUTHENTICATED_USERS.into(),
                mask: ADD_SUBDIRECTORY
            })
        );
        for bit in [0x0004_0000, 0x0008_0000, 0x1000_0000, 0x4000_0000] {
            assert!(
                subfolders(SYSTEM, &[ace(0, 0, READ_EXECUTE | bit, USERS)]).is_err(),
                "bit 0x{bit:08X}"
            );
        }
        // Write data, delete child and DELETE do not create a subfolder; inherit-only entries apply to
        // children only (the C:\ (A;OICIIO;SDGXGWGR;;;AU) entry).
        let aces = [
            ace(
                0,
                0,
                READ_EXECUTE | 0x0000_0002 | 0x0000_0040 | 0x0001_0000,
                USERS,
            ),
            ace(0, INHERIT_ONLY | INHERITS, 0x4001_0000, AUTHENTICATED_USERS),
            ace(0, 0, FULL, ADMINISTRATORS),
        ];
        assert_eq!(subfolders(SYSTEM, &aces), Ok(()));
        // An untrusted owner can rewrite the DACL.
        assert!(matches!(
            subfolders("S-1-5-21-1-2-3-1001", &[ace(0, 0, FULL, SYSTEM)]),
            Err(AclProblem::OwnerNotTrusted(_))
        ));
        assert_eq!(CREATE_FOLDER_RIGHTS & !WRITE_RIGHTS, 0, "a subset");
    }

    #[test]
    fn malformed_descriptors_do_not_parse() {
        let good = descriptor(SYSTEM, Some(&[ace(0, 0, FULL, SYSTEM)]));
        assert!(parse(&good).is_some());
        for cut in 0..good.len() {
            assert_eq!(parse(&good[..cut]), None, "truncated at {cut}");
        }
        let mut absolute = good.clone();
        absolute[3] &= 0x7F; // clear SE_SELF_RELATIVE
        assert_eq!(parse(&absolute), None);
    }

    #[test]
    fn arbitrary_bytes_never_panic() {
        perfy_testkit::check("secdesc-arbitrary", 20_000, |rng, _| {
            let len = rng.below(200) as usize;
            let mut b = rng.bytes(len);
            if b.len() > 4 && rng.chance(0.7) {
                b[0] = 1;
                b[3] |= 0x80;
            }
            if let Some(d) = parse(&b) {
                let _ = admin_only(&d, rng.chance(0.5));
                let _ = subfolders_only_by_admins(&d);
            }
            Ok(())
        });
    }

    /// The real descriptors of the system folders pass, and a fresh temporary folder (owned by the
    /// user) does not.
    #[test]
    fn real_descriptors_of_system_and_user_folders() {
        use std::os::windows::fs::OpenOptionsExt;
        use std::os::windows::io::AsHandle;
        const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;
        let open = |p: &std::path::Path| {
            std::fs::OpenOptions::new()
                .access_mode(0x0002_0000) // READ_CONTROL
                .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
                .open(p)
                .unwrap()
        };
        let windir = std::env::var_os("SystemRoot").unwrap();
        let system32 = std::path::Path::new(&windir).join("System32");
        let d = parse(&read(open(&system32).as_handle()).unwrap()).unwrap();
        assert_eq!(admin_only(&d, false), Ok(()));

        let dir = perfy_testkit::TestDir::new("secdesc");
        let d = parse(&read(open(dir.path()).as_handle()).unwrap()).unwrap();
        assert!(matches!(
            admin_only(&d, false),
            Err(AclProblem::OwnerNotTrusted(_))
        ));
    }
}
