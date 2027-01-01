//! Security descriptors built from SDDL text (`ConvertStringSecurityDescriptorToSecurityDescriptorW`), kept as
//! a self-relative copy owned by Rust so that it can move between threads.
//!
//! The SDDL text itself is composed by `perfy-ipc` from SIDs only (ipc.md §3, §5, §6.1). This module accepts
//! only the characters of the SDDL subset Perfy writes, which keeps out lower-case account names, spaces and
//! conditional or resource attributes. It does not refuse two-letter aliases (`SY`, `BA`, `AU`, ...): they are
//! upper-case letters like the rest of the subset, so the callers alone decide which principals appear
//! (SG1A-F18, agent review I-2).

#![deny(
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    clippy::unwrap_used
)]

use crate::bytes::{AlignedBuf, wide_z};
use crate::error::{Error, Result};
use windows_sys::Win32::Foundation::{HLOCAL, LocalFree};
use windows_sys::Win32::Security::Authorization::{
    ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
};
use windows_sys::Win32::Security::{
    GetSecurityDescriptorLength, PSECURITY_DESCRIPTOR, SECURITY_ATTRIBUTES,
};

/// Longest SDDL text accepted.
pub const MAX_SDDL: usize = 4096;

/// A self-relative security descriptor.
pub struct SecurityDescriptor {
    buf: AlignedBuf,
}

impl SecurityDescriptor {
    /// Converts SDDL text. Only the characters of Perfy's subset are accepted: `O:`, `D:P`, `S:`, and entries
    /// `(A;flags;rights;;;S-1-...)` or `(ML;;NRNW;;;S-1-16-...)` with upper-case letters, digits, `x` (hexadecimal masks), `;`, `:`,
    /// `-`, `(` and `)`.
    pub fn from_sddl(sddl: &str) -> Result<SecurityDescriptor> {
        let allowed = |c: char| {
            c.is_ascii_uppercase()
                || c.is_ascii_digit()
                || matches!(c, 'x' | ';' | ':' | '-' | '(' | ')')
        };
        if sddl.is_empty() || sddl.len() > MAX_SDDL || !sddl.chars().all(allowed) {
            return Err(Error::Malformed {
                api: "ConvertStringSecurityDescriptorToSecurityDescriptorW",
                what: "SDDL outside Perfy's subset",
            });
        }
        let wide = wide_z(sddl);
        let mut sd: PSECURITY_DESCRIPTOR = std::ptr::null_mut();
        let mut size = 0u32;
        // SAFETY: `wide` is a NUL-terminated UTF-16 string that outlives the call; `sd` and `size` are
        // valid out pointers; on success `sd` is a LocalAlloc'd self-relative descriptor of `size` bytes.
        let ok = unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                wide.as_ptr(),
                SDDL_REVISION_1,
                &mut sd,
                &mut size,
            )
        };
        if ok == 0 || sd.is_null() {
            return Err(Error::last(
                "ConvertStringSecurityDescriptorToSecurityDescriptorW",
            ));
        }
        // SAFETY: `sd` is the valid descriptor just returned.
        let len = unsafe { GetSecurityDescriptorLength(sd) };
        let len = usize::try_from(len.min(size)).unwrap_or(0);
        let mut buf = AlignedBuf::zeroed(len);
        // SAFETY: `sd` points to at least `len` readable bytes (its own length, bounded by the allocation
        // size); `buf` has room for `len` bytes; the regions do not overlap.
        unsafe {
            std::ptr::copy_nonoverlapping(sd.cast::<u8>(), buf.as_mut_ptr().cast::<u8>(), len);
        }
        buf.set_len(len);
        // SAFETY: `sd` was allocated by the conversion (LocalAlloc), is not used after this point and is
        // freed exactly once.
        unsafe { LocalFree(sd as HLOCAL) };
        if len == 0 {
            return Err(Error::Malformed {
                api: "GetSecurityDescriptorLength",
                what: "empty descriptor",
            });
        }
        Ok(SecurityDescriptor { buf })
    }

    /// The self-relative bytes (for [`crate::secdesc::parse`]).
    pub fn bytes(&self) -> &[u8] {
        self.buf.bytes()
    }

    /// `SECURITY_ATTRIBUTES` pointing at this descriptor, not inheritable. The pointer is valid while
    /// `self` is borrowed by the caller.
    pub(crate) fn attributes(&mut self) -> SECURITY_ATTRIBUTES {
        SECURITY_ATTRIBUTES {
            nLength: u32::try_from(std::mem::size_of::<SECURITY_ATTRIBUTES>()).unwrap_or(0),
            lpSecurityDescriptor: self.buf.as_mut_ptr(),
            bInheritHandle: 0,
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::indexing_slicing)]
mod tests {
    use super::*;
    use crate::secdesc;

    #[test]
    fn os_sddl_converts_to_the_descriptor_it_names() {
        let sd = SecurityDescriptor::from_sddl(
            "O:S-1-5-18D:P(A;;FA;;;S-1-5-18)(A;;0x0012008B;;;S-1-5-32-544)",
        )
        .unwrap();
        let d = secdesc::parse(sd.bytes()).unwrap();
        assert_eq!(d.owner.as_deref(), Some("S-1-5-18"));
        let dacl = d.dacl.unwrap();
        assert_eq!(dacl.len(), 2);
        assert_eq!(dacl[0].mask, 0x001F_01FF);
        assert_eq!(dacl[1].mask, 0x0012_008B);
        assert_eq!(dacl[1].sid.as_deref(), Some("S-1-5-32-544"));
    }

    #[test]
    fn text_outside_the_subset_is_refused() {
        for bad in ["", "D:P(A;;FA;;;S-1-5-18) ", "garbage"] {
            let e = SecurityDescriptor::from_sddl(bad).err();
            assert!(matches!(e, Some(Error::Malformed { .. })), "{bad:?}: {e:?}");
        }
        assert!(
            SecurityDescriptor::from_sddl("O:D:P").is_err(),
            "refused by the OS"
        );
    }
}
