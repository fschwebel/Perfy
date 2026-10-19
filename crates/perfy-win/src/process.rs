//! The current process: mitigation policies (`SetProcessMitigationPolicy`, threat model section 9.6)
//! and a token dump (user, groups, privileges, elevation, integrity level, session).
//!
//! SIDs are returned as `S-1-...` strings; redacting machine- and user-specific SIDs is the
//! caller's job before anything is written out.

#![deny(
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    clippy::unwrap_used
)]

use crate::bytes::{AlignedBuf, ptr_to_offset, slice_at, u8_at, u32_at, u64_at};
use crate::error::{Error, Result};
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use windows_sys::Win32::Foundation::{ERROR_INSUFFICIENT_BUFFER, GetLastError, HANDLE, LUID};
use windows_sys::Win32::Security::{
    GetTokenInformation, LookupPrivilegeNameW, TOKEN_INFORMATION_CLASS, TOKEN_QUERY,
    TokenElevation, TokenElevationType, TokenGroups, TokenIntegrityLevel, TokenPrivileges,
    TokenSessionId, TokenUser,
};
use windows_sys::Win32::System::Threading::{
    GetCurrentProcess, GetProcessMitigationPolicy, OpenProcessToken, PROCESS_MITIGATION_POLICY,
    ProcessDynamicCodePolicy, ProcessExtensionPointDisablePolicy, ProcessFontDisablePolicy,
    ProcessImageLoadPolicy, ProcessRedirectionTrustPolicy, ProcessSignaturePolicy,
    ProcessStrictHandleCheckPolicy, ProcessSystemCallDisablePolicy, SetProcessMitigationPolicy,
};

/// A mitigation policy of the collector's set (threat model section 9.6), with the flag bits Perfy
/// sets in the policy's 32-bit structure.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mitigation {
    /// `PROCESS_MITIGATION_BINARY_SIGNATURE_POLICY.MicrosoftSignedOnly`.
    MicrosoftSignedOnly,
    /// `PROCESS_MITIGATION_DYNAMIC_CODE_POLICY.ProhibitDynamicCode`.
    ProhibitDynamicCode,
    /// `PROCESS_MITIGATION_EXTENSION_POINT_DISABLE_POLICY.DisableExtensionPoints`.
    DisableExtensionPoints,
    /// `PROCESS_MITIGATION_IMAGE_LOAD_POLICY`: NoRemoteImages, NoLowMandatoryLabelImages,
    /// PreferSystem32Images.
    ImageLoad,
    /// `PROCESS_MITIGATION_STRICT_HANDLE_CHECK_POLICY`: RaiseExceptionOnInvalidHandleReference and
    /// HandleExceptionsPermanentlyEnabled.
    StrictHandleChecks,
    /// `PROCESS_MITIGATION_FONT_DISABLE_POLICY.DisableNonSystemFonts`.
    DisableNonSystemFonts,
    /// `PROCESS_MITIGATION_REDIRECTION_TRUST_POLICY.EnforceRedirectionTrust`.
    EnforceRedirectionTrust,
    /// `PROCESS_MITIGATION_SYSTEM_CALL_DISABLE_POLICY.DisallowWin32kSystemCalls`. In no set: applied at run time it
    /// reaches every process created afterwards, whatever their creation attributes ask, and the broker's rmsdk
    /// helper needs `user32.dll` (SG3B-F02, BC-79; `helper::tests::os_measure_what_a_helper_inherits`).
    DisableWin32kSystemCalls,
}

/// The collector's mitigation set, in the order it applies them.
pub const COLLECTOR_MITIGATIONS: &[Mitigation] = &[
    Mitigation::MicrosoftSignedOnly,
    Mitigation::ProhibitDynamicCode,
    Mitigation::DisableExtensionPoints,
    Mitigation::ImageLoad,
    Mitigation::StrictHandleChecks,
    Mitigation::DisableNonSystemFonts,
    Mitigation::EnforceRedirectionTrust,
];

/// The agent's mitigation set (security-architecture.md §5: "the subset compatible with ADLX/ADL, verified in
/// M4a"): the collector's whole set. Measured on 2026-10-04 (M4a): with all seven applied first, the verified
/// `amdadlx64.dll` (catalog-signed by Microsoft Windows Hardware Compatibility Publisher, which the
/// Microsoft-signed-only policy accepts) loads, initialises and samples both GPUs; the session window and the shell
/// property read run under it too. Win32k system calls stay enabled: the agent has a window.
pub const AGENT_MITIGATIONS: &[Mitigation] = COLLECTOR_MITIGATIONS;

/// The broker's mitigation set (security-architecture.md §5): the collector's. Win32k system calls stay enabled
/// because the broker creates the rmsdk helper, which inherits that policy and needs `user32.dll` (SG3B-F02).
/// Of this set only redirection trust reaches the helper (measured).
pub const BROKER_MITIGATIONS: &[Mitigation] = &[
    Mitigation::MicrosoftSignedOnly,
    Mitigation::ProhibitDynamicCode,
    Mitigation::DisableExtensionPoints,
    Mitigation::ImageLoad,
    Mitigation::StrictHandleChecks,
    Mitigation::DisableNonSystemFonts,
    Mitigation::EnforceRedirectionTrust,
];

impl Mitigation {
    pub fn name(self) -> &'static str {
        match self {
            Self::MicrosoftSignedOnly => "microsoft_signed_only",
            Self::ProhibitDynamicCode => "prohibit_dynamic_code",
            Self::DisableExtensionPoints => "disable_extension_points",
            Self::ImageLoad => "image_load_no_remote_no_low_label_prefer_system32",
            Self::StrictHandleChecks => "strict_handle_checks",
            Self::DisableNonSystemFonts => "disable_non_system_fonts",
            Self::EnforceRedirectionTrust => "enforce_redirection_trust",
            Self::DisableWin32kSystemCalls => "disable_win32k_system_calls",
        }
    }

    fn policy(self) -> PROCESS_MITIGATION_POLICY {
        match self {
            Self::MicrosoftSignedOnly => ProcessSignaturePolicy,
            Self::ProhibitDynamicCode => ProcessDynamicCodePolicy,
            Self::DisableExtensionPoints => ProcessExtensionPointDisablePolicy,
            Self::ImageLoad => ProcessImageLoadPolicy,
            Self::StrictHandleChecks => ProcessStrictHandleCheckPolicy,
            Self::DisableNonSystemFonts => ProcessFontDisablePolicy,
            Self::EnforceRedirectionTrust => ProcessRedirectionTrustPolicy,
            Self::DisableWin32kSystemCalls => ProcessSystemCallDisablePolicy,
        }
    }

    /// The flag bits Perfy sets.
    pub fn flags(self) -> u32 {
        match self {
            Self::ImageLoad => 0b111,
            Self::StrictHandleChecks => 0b11,
            _ => 0b1,
        }
    }
}

/// The pseudo-handle of the current process (needs no closing).
fn current_process() -> HANDLE {
    // SAFETY: GetCurrentProcess has no preconditions and returns a constant pseudo-handle.
    unsafe { GetCurrentProcess() }
}

/// Turns a mitigation on for the current process (irreversible).
pub fn apply(m: Mitigation) -> Result<()> {
    let flags = m.flags();
    // SAFETY: every policy structure used here is a single 32-bit flags field; `flags` is readable for
    // exactly 4 bytes during the call.
    let ok =
        unsafe { SetProcessMitigationPolicy(m.policy(), std::ptr::from_ref(&flags).cast(), 4) };
    if ok == 0 {
        return Err(Error::last("SetProcessMitigationPolicy"));
    }
    Ok(())
}

/// Applies every mitigation of `set` in order and reads each back (SG2-16): the first one that cannot be set or
/// does not read back as set is an error naming it. Policies already applied stay applied (irreversible).
pub fn apply_set(set: &[Mitigation]) -> std::result::Result<(), String> {
    for &m in set {
        apply(m).map_err(|e| format!("mitigation {}: {e}", m.name()))?;
        let flags = current_flags(m).map_err(|e| format!("mitigation {}: {e}", m.name()))?;
        if flags & m.flags() != m.flags() {
            return Err(format!(
                "mitigation {}: reads back as {flags:#x}, expected the bits {:#x}",
                m.name(),
                m.flags()
            ));
        }
    }
    Ok(())
}

/// The current flags of a mitigation policy of the current process.
pub fn current_flags(m: Mitigation) -> Result<u32> {
    flags_of_handle(current_process(), m)
}

/// The current flags of a mitigation policy of another process, through a handle with
/// `PROCESS_QUERY_INFORMATION` or `PROCESS_QUERY_LIMITED_INFORMATION` access (for example a
/// `std::process::Child`).
pub fn flags_of(process: &impl AsRawHandle, m: Mitigation) -> Result<u32> {
    flags_of_handle(process.as_raw_handle(), m)
}

fn flags_of_handle(process: HANDLE, m: Mitigation) -> Result<u32> {
    let mut flags = 0u32;
    // SAFETY: `process` is the current-process pseudo-handle or a handle the caller keeps open for the call;
    // every policy read here is a single 32-bit flags field and `flags` is writable for 4 bytes.
    let ok = unsafe {
        GetProcessMitigationPolicy(
            process,
            m.policy(),
            std::ptr::from_mut(&mut flags).cast(),
            4,
        )
    };
    if ok == 0 {
        return Err(Error::last("GetProcessMitigationPolicy"));
    }
    Ok(flags)
}

// ---------------------------------------------------------------------------------------------------
// Token dump

/// A SID in its binary form (revision, sub-authority count, 48-bit big-endian authority,
/// little-endian 32-bit sub-authorities) as `S-1-...`.
pub fn sid_to_string(b: &[u8]) -> Option<String> {
    let revision = u8_at(b, 0)?;
    let count = u8_at(b, 1)? as usize;
    if revision != 1 || count > 15 {
        return None;
    }
    let mut authority = 0u64;
    for i in 2..8 {
        authority = (authority << 8) | u64::from(u8_at(b, i)?);
    }
    let mut s = format!("S-1-{authority}");
    for i in 0..count {
        let sub = u32_at(b, 8usize.checked_add(i.checked_mul(4)?)?)?;
        s.push('-');
        s.push_str(&sub.to_string());
    }
    Some(s)
}

/// Byte length of the SID at `off` (8 + 4 per sub-authority).
fn sid_len(b: &[u8], off: usize) -> Option<usize> {
    let count = u8_at(b, off.checked_add(1)?)? as usize;
    8usize.checked_add(count.checked_mul(4)?)
}

/// The SID that a pointer at `ptr_off` (inside a token buffer based at `base`) points to.
pub(crate) fn sid_at_ptr(b: &[u8], base: usize, ptr_off: usize) -> Option<String> {
    let ptr = u64_at(b, ptr_off)?;
    let off = ptr_to_offset(ptr, base, b.len(), 8)?;
    sid_to_string(slice_at(b, off, sid_len(b, off)?)?)
}

/// `TOKEN_GROUPS`: GroupCount, then `SID_AND_ATTRIBUTES` entries (Sid pointer, Attributes) of 16
/// bytes from offset 8; the SIDs live in the same buffer.
pub fn parse_token_groups(b: &[u8], base: usize) -> Option<Vec<(String, u32)>> {
    let count = u32_at(b, 0)? as usize;
    (0..count)
        .map(|i| {
            let at = 8usize.checked_add(i.checked_mul(16)?)?;
            Some((sid_at_ptr(b, base, at)?, u32_at(b, at.checked_add(8)?)?))
        })
        .collect()
}

/// `TOKEN_PRIVILEGES`: PrivilegeCount, then `LUID_AND_ATTRIBUTES` entries of 12 bytes from offset 4.
pub fn parse_token_privileges(b: &[u8]) -> Option<Vec<(LUID, u32)>> {
    let count = u32_at(b, 0)? as usize;
    (0..count)
        .map(|i| {
            let at = 4usize.checked_add(i.checked_mul(12)?)?;
            let luid = LUID {
                LowPart: u32_at(b, at)?,
                HighPart: u32_at(b, at.checked_add(4)?)?.cast_signed(),
            };
            Some((luid, u32_at(b, at.checked_add(8)?)?))
        })
        .collect()
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TokenDump {
    pub user: String,
    pub groups: Vec<(String, u32)>,
    /// Privilege name (for example `SeChangeNotifyPrivilege`) and attributes
    /// (bit 0 enabled by default, bit 1 enabled, bit 2 removed).
    pub privileges: Vec<(String, u32)>,
    pub elevated: bool,
    /// `TOKEN_ELEVATION_TYPE`: 1 default, 2 full, 3 limited.
    pub elevation_type: i32,
    pub integrity: Option<String>,
    pub session_id: u32,
}

pub(crate) fn token_info(token: HANDLE, class: TOKEN_INFORMATION_CLASS) -> Result<AlignedBuf> {
    let mut size = 256usize;
    for _ in 0..4 {
        let mut buf = AlignedBuf::zeroed(size);
        let mut needed = 0u32;
        // SAFETY: the token handle is open with TOKEN_QUERY; the buffer is writable for its capacity and
        // 8-byte aligned; `needed` is a valid out pointer.
        let ok = unsafe {
            GetTokenInformation(
                token,
                class,
                buf.as_mut_ptr(),
                buf.capacity_u32(),
                &mut needed,
            )
        };
        if ok != 0 {
            buf.set_len(needed as usize);
            return Ok(buf);
        }
        // SAFETY: reads the calling thread's last-error value; no preconditions.
        let err = unsafe { GetLastError() };
        if err != ERROR_INSUFFICIENT_BUFFER || needed as usize > (1 << 20) {
            return Err(Error::win32("GetTokenInformation", err));
        }
        size = (needed as usize).max(size.saturating_mul(2));
    }
    Err(Error::Malformed {
        api: "GetTokenInformation",
        what: "the required size kept growing",
    })
}

/// A fixed-size 32-bit class (elevation, elevation type, session id): the API wants the exact size.
pub(crate) fn token_u32(token: HANDLE, class: TOKEN_INFORMATION_CLASS) -> Result<u32> {
    let mut v = 0u32;
    let mut needed = 0u32;
    // SAFETY: the token handle is open with TOKEN_QUERY; `v` is writable for exactly 4 bytes.
    let ok = unsafe {
        GetTokenInformation(
            token,
            class,
            std::ptr::from_mut(&mut v).cast(),
            4,
            &mut needed,
        )
    };
    if ok == 0 {
        return Err(Error::last("GetTokenInformation"));
    }
    Ok(v)
}

fn privilege_name(luid: &LUID) -> Result<String> {
    let mut name = [0u16; 128];
    let mut len = 128u32;
    // SAFETY: a null system name means the local system; `name` is writable for `len` code units.
    let ok = unsafe { LookupPrivilegeNameW(std::ptr::null(), luid, name.as_mut_ptr(), &mut len) };
    if ok == 0 {
        return Err(Error::last("LookupPrivilegeNameW"));
    }
    Ok(String::from_utf16_lossy(
        name.get(..len as usize).unwrap_or(&[]),
    ))
}

const BAD_TOKEN: Error = Error::Malformed {
    api: "GetTokenInformation",
    what: "token information out of bounds",
};

/// The current process token.
pub fn token_dump() -> Result<TokenDump> {
    let mut raw: HANDLE = std::ptr::null_mut();
    let process = current_process();
    // SAFETY: the pseudo-handle of the current process is always valid; `raw` is a valid out pointer.
    let ok = unsafe { OpenProcessToken(process, TOKEN_QUERY, &mut raw) };
    if ok == 0 {
        return Err(Error::last("OpenProcessToken"));
    }
    // SAFETY: `raw` is a token handle just opened and owned by nobody else.
    let token = unsafe { OwnedHandle::from_raw_handle(raw) };
    let t = token.as_raw_handle();

    let user = token_info(t, TokenUser)?;
    let user = sid_at_ptr(user.bytes(), user.base(), 0).ok_or(BAD_TOKEN)?;
    let groups = token_info(t, TokenGroups)?;
    let groups = parse_token_groups(groups.bytes(), groups.base()).ok_or(BAD_TOKEN)?;
    let privs = token_info(t, TokenPrivileges)?;
    let privileges = parse_token_privileges(privs.bytes())
        .ok_or(BAD_TOKEN)?
        .into_iter()
        .map(|(luid, attrs)| Ok((privilege_name(&luid)?, attrs)))
        .collect::<Result<Vec<_>>>()?;
    let elevated = token_u32(t, TokenElevation)? != 0;
    let elevation_type = token_u32(t, TokenElevationType)?.cast_signed();
    let integrity = token_info(t, TokenIntegrityLevel)?;
    let integrity = sid_at_ptr(integrity.bytes(), integrity.base(), 0);
    let session_id = token_u32(t, TokenSessionId)?;
    Ok(TokenDump {
        user,
        groups,
        privileges,
        elevated,
        elevation_type,
        integrity,
        session_id,
    })
}

#[cfg(test)]
#[allow(
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    clippy::unwrap_used
)]
mod tests {
    use super::*;
    use perfy_testkit::prop::check;

    fn sid(authority: u8, subs: &[u32]) -> Vec<u8> {
        let mut b = vec![1, subs.len() as u8, 0, 0, 0, 0, 0, authority];
        for s in subs {
            b.extend(s.to_le_bytes());
        }
        b
    }

    #[test]
    fn sids_render_in_the_standard_form() {
        assert_eq!(
            sid_to_string(&sid(5, &[32, 544])).as_deref(),
            Some("S-1-5-32-544")
        );
        assert_eq!(
            sid_to_string(&sid(16, &[8192])).as_deref(),
            Some("S-1-16-8192")
        );
        assert_eq!(sid_to_string(&sid(1, &[0])).as_deref(), Some("S-1-1-0"));
        assert_eq!(sid_to_string(&sid(5, &[32, 544])[..10]), None);
        let mut bad = sid(5, &[18]);
        bad[0] = 2;
        assert_eq!(sid_to_string(&bad), None);
    }

    #[test]
    fn token_groups_follow_their_pointers() {
        let base = 0x5000usize;
        let s1 = sid(5, &[11]);
        let s2 = sid(5, &[32, 545]);
        let mut b = vec![0u8; 8 + 2 * 16];
        b[0..4].copy_from_slice(&2u32.to_le_bytes());
        let p1 = (base + b.len()) as u64;
        let p2 = p1 + s1.len() as u64;
        b[8..16].copy_from_slice(&p1.to_le_bytes());
        b[16..20].copy_from_slice(&7u32.to_le_bytes());
        b[24..32].copy_from_slice(&p2.to_le_bytes());
        b.extend(&s1);
        b.extend(&s2);
        let g = parse_token_groups(&b, base).unwrap();
        assert_eq!(
            g,
            vec![("S-1-5-11".to_owned(), 7), ("S-1-5-32-545".to_owned(), 0)]
        );
        assert_eq!(parse_token_groups(&b, base + 1), None);
    }

    #[test]
    fn token_privileges_are_luid_and_attributes() {
        let mut b = vec![0u8; 4 + 12];
        b[0] = 1;
        b[4..8].copy_from_slice(&23u32.to_le_bytes());
        b[12..16].copy_from_slice(&3u32.to_le_bytes());
        let p = parse_token_privileges(&b).unwrap();
        assert_eq!((p[0].0.LowPart, p[0].1), (23, 3));
        b[0] = 2;
        assert!(parse_token_privileges(&b).is_none());
    }

    /// security-architecture.md §5 (SG3B-F02): the broker's set is the collector's, without the Win32k disable
    /// that its rmsdk helper would inherit.
    #[test]
    fn the_broker_set_is_the_collector_set_without_win32k() {
        assert_eq!(BROKER_MITIGATIONS, COLLECTOR_MITIGATIONS);
        assert!(!BROKER_MITIGATIONS.contains(&Mitigation::DisableWin32kSystemCalls));
    }

    /// SG2-16: the broker's set applies and reads back in a process of this
    /// test binary; the policies are irreversible, so the test runs itself again as a child.
    #[test]
    fn os_the_broker_set_applies_and_reads_back_in_a_child() {
        const CHILD: &str = "PERFY_TEST_MITIGATION_CHILD";
        if std::env::var_os(CHILD).is_some() {
            apply_set(BROKER_MITIGATIONS).unwrap();
            for &m in BROKER_MITIGATIONS {
                assert_eq!(
                    current_flags(m).unwrap() & m.flags(),
                    m.flags(),
                    "{}",
                    m.name()
                );
            }
            return;
        }
        let out = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "process::tests::os_the_broker_set_applies_and_reads_back_in_a_child",
                "--exact",
                "--nocapture",
                "--test-threads=1",
            ])
            .env(CHILD, "1")
            .output()
            .unwrap();
        let text = String::from_utf8_lossy(&out.stdout);
        assert!(
            out.status.success(),
            "{text}{}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert!(text.contains("1 passed"), "{text}");
    }

    #[test]
    fn token_parsers_survive_arbitrary_bytes() {
        check("token-arbitrary", 3000, |rng, _| {
            let n = rng.below(300) as usize;
            let b = rng.bytes(n);
            let _ = parse_token_groups(&b, 0x1000);
            let _ = parse_token_privileges(&b);
            let _ = sid_to_string(&b);
            Ok(())
        });
    }

    #[test]
    fn slow_token_campaign() {
        check("token-campaign", 1_000_000, |rng, _| {
            let n = rng.below(200) as usize;
            let b = rng.bytes(n);
            let _ = parse_token_groups(&b, 0x1000);
            let _ = parse_token_privileges(&b);
            let _ = sid_to_string(&b);
            Ok(())
        });
    }

    #[test]
    fn os_token_dump_has_everyone_and_change_notify() {
        let t = token_dump().unwrap();
        assert!(t.user.starts_with("S-1-5-"));
        assert!(t.groups.iter().any(|(s, _)| s == "S-1-1-0"), "Everyone");
        assert!(
            t.privileges
                .iter()
                .any(|(n, _)| n == "SeChangeNotifyPrivilege")
        );
        assert!(
            t.integrity
                .as_deref()
                .is_some_and(|s| s.starts_with("S-1-16-"))
        );
    }

    /// nextest runs every test in its own process, so the irreversible policy stays in this one;
    /// extension-point disabling is harmless for any other test sharing the process under `cargo test`.
    #[test]
    fn os_applied_mitigation_reads_back() {
        apply(Mitigation::DisableExtensionPoints).unwrap();
        assert_eq!(
            current_flags(Mitigation::DisableExtensionPoints).unwrap() & 1,
            1
        );
    }

    #[test]
    fn os_mitigation_flags_are_readable() {
        for m in COLLECTOR_MITIGATIONS {
            assert!(current_flags(*m).is_ok(), "{}", m.name());
        }
    }
}
