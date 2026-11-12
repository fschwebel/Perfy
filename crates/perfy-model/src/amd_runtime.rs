//! The trust entry of the AMD display-driver runtimes (`amdadlx64.dll`, `atiadlxx.dll` in System32), recorded once
//! for the agent's loader (`perfy-gpu-amd` `pins`) and the collector's `doctor` (BC-72). Data only; the checks are
//! `perfy_win::vendor::SignerWindow`.
//!
//! SG3a decision D1 (option B): the agent accepts both by catalog signer [`SIGNER`] and a version window: FileVersion
//! branch [`BRANCH`], build at least [`MIN_BUILD`] (the first audited build), until [`WINDOW_ENDS`] (at most 12
//! months after [`WINDOW_AUDITED`]). The audited SHA-256 values are markers ([`ADLX_MARKERS`], [`ADL_MARKERS`]): a
//! build of the branch whose hash is not one of them is accepted and reported as not audited. A new branch, an
//! older build or the end of the window needs a diff-reviewed commit of this file. Audits: AMD driver package
//! 32.0.31041.3013 on 2026-10-04 (SG3a), 32.0.32015.7029 on 2026-11-10 (209 ADLX-PIN,
//! `docs/security/audits/ADLX-PIN-2026-11-10.md`); the window and its dates are those of the first audit.

/// The ADLX runtime in System32.
pub const ADLX_DLL: &str = "amdadlx64.dll";
/// The ADL runtime in System32.
pub const ADL_DLL: &str = "atiadlxx.dll";
/// Leaf signer of the catalog that lists the AMD driver files.
pub const SIGNER: &str = "Microsoft Windows Hardware Compatibility Publisher";
/// The audited FileVersion branch (major, minor).
pub const BRANCH: [u16; 2] = [32, 0];
/// The window's minimum: the first audited build (driver package 32.0.31041.3013); an older build is refused.
pub const MIN_BUILD: [u16; 4] = PREVIOUS_BUILD;
/// The numeric FileVersion of both runtimes of the latest audited build (driver package 32.0.32015.7029).
pub const AUDITED_BUILD: [u16; 4] = [32, 0, 32015, 7029];
/// The numeric FileVersion of both runtimes of the previous audited build (driver package 32.0.31041.3013).
pub const PREVIOUS_BUILD: [u16; 4] = [32, 0, 31041, 3013];
/// The audit date of the window, 2026-10-04T00:00:00Z, in UTC Unix seconds.
pub const WINDOW_AUDITED: i64 = 1_791_072_000;
/// The end of the window, 2027-10-04T00:00:00Z, in UTC Unix seconds (12 months after the audit).
pub const WINDOW_ENDS: i64 = 1_822_608_000;

/// `amdadlx64.dll` of the latest audited build, 5,239,312 bytes, SHA-256 F095CBD8...AF6F6486.
pub const ADLX_SHA256: [u8; 32] = [
    0xf0, 0x95, 0xcb, 0xd8, 0xc7, 0x50, 0x67, 0x2a, 0xfe, 0x5b, 0x45, 0xb9, 0x0e, 0x2f, 0x04, 0xc2,
    0x61, 0x6b, 0xe2, 0x9a, 0xa2, 0x09, 0x2f, 0x4b, 0x51, 0x46, 0x83, 0x96, 0xaf, 0x6f, 0x64, 0x86,
];
/// `atiadlxx.dll` of the latest audited build, 2,511,888 bytes, SHA-256 BE8396D4...60798111.
pub const ADL_SHA256: [u8; 32] = [
    0xbe, 0x83, 0x96, 0xd4, 0x43, 0xfa, 0x7e, 0x7c, 0x6e, 0x8a, 0xb7, 0xb7, 0xb0, 0x18, 0xf6, 0x18,
    0xeb, 0x42, 0xaf, 0xb1, 0x67, 0xb0, 0xa6, 0x7c, 0x8c, 0x2b, 0xc1, 0xf8, 0x60, 0x79, 0x81, 0x11,
];
/// `amdadlx64.dll` of the previous audited build, 5,224,976 bytes, SHA-256 A040F699...5AD02436.
pub const ADLX_SHA256_PREVIOUS: [u8; 32] = [
    0xa0, 0x40, 0xf6, 0x99, 0xc1, 0xf2, 0x8f, 0x1b, 0xa7, 0x5f, 0xc8, 0x35, 0xa8, 0x1f, 0x8b, 0x3e,
    0x73, 0xb4, 0x25, 0x89, 0xbd, 0x5e, 0xa8, 0x1f, 0x2d, 0xe6, 0x0f, 0xf5, 0x5a, 0xd0, 0x24, 0x36,
];
/// `atiadlxx.dll` of the previous audited build, 2,508,304 bytes, SHA-256 EC356501...8A63F827.
pub const ADL_SHA256_PREVIOUS: [u8; 32] = [
    0xec, 0x35, 0x65, 0x01, 0x3c, 0x62, 0x0a, 0x70, 0x3c, 0x70, 0x65, 0x33, 0x7a, 0x03, 0xc2, 0xbc,
    0x80, 0x53, 0xe6, 0xe9, 0x5e, 0x21, 0x89, 0x42, 0xfd, 0xb6, 0x72, 0x55, 0x8a, 0x63, 0xf8, 0x27,
];

/// The audited markers of `amdadlx64.dll`, latest build first.
pub const ADLX_MARKERS: &[[u8; 32]] = &[ADLX_SHA256, ADLX_SHA256_PREVIOUS];
/// The audited markers of `atiadlxx.dll`, latest build first.
pub const ADL_MARKERS: &[[u8; 32]] = &[ADL_SHA256, ADL_SHA256_PREVIOUS];

#[cfg(test)]
mod tests {
    use super::*;
    use crate::log::utc_day;
    use crate::time::Timestamp;

    /// The window starts at the first audited build of its branch and ends at most 12 months after the audit; every
    /// audited build is of the branch and within the window; the dates of the constants are those their comments
    /// state (BC-49).
    #[test]
    fn the_window_is_the_audited_branch_for_at_most_twelve_months() {
        for build in [AUDITED_BUILD, PREVIOUS_BUILD, MIN_BUILD] {
            assert_eq!([build[0], build[1]], BRANCH);
        }
        assert!(MIN_BUILD <= PREVIOUS_BUILD && PREVIOUS_BUILD < AUDITED_BUILD);
        assert_eq!(utc_day(Timestamp::from_secs(WINDOW_AUDITED)), "20261004");
        assert_eq!(utc_day(Timestamp::from_secs(WINDOW_ENDS)), "20271004");
        const { assert!(WINDOW_ENDS > WINDOW_AUDITED) };
        const {
            assert!(
                WINDOW_ENDS - WINDOW_AUDITED <= 366 * 86_400,
                "at most 12 months"
            )
        };
        assert_ne!(ADLX_SHA256, ADL_SHA256);
    }

    fn hex(bytes: &[u8; 32]) -> String {
        bytes.iter().map(|b| format!("{b:02X}")).collect()
    }

    /// The markers are the SHA-256 values measured at each audit (209 ADLX-PIN: the latest build's in full), each
    /// runtime has its own, and the latest build comes first.
    #[test]
    fn the_markers_are_the_audited_hashes_of_each_runtime() {
        assert_eq!(
            hex(&ADLX_SHA256),
            "F095CBD8C750672AFE5B45B90E2F04C2616BE29AA2092F4B51468396AF6F6486"
        );
        assert_eq!(
            hex(&ADL_SHA256),
            "BE8396D443FA7E7C6E8AB7B7B018F618EB42AFB167B0A67C8C2BC1F860798111"
        );
        let previous = [hex(&ADLX_SHA256_PREVIOUS), hex(&ADL_SHA256_PREVIOUS)];
        assert!(previous[0].starts_with("A040F699") && previous[0].ends_with("5AD02436"));
        assert!(previous[1].starts_with("EC356501") && previous[1].ends_with("8A63F827"));
        assert_eq!(ADLX_MARKERS, &[ADLX_SHA256, ADLX_SHA256_PREVIOUS]);
        assert_eq!(ADL_MARKERS, &[ADL_SHA256, ADL_SHA256_PREVIOUS]);
        for adlx in ADLX_MARKERS {
            assert!(!ADL_MARKERS.contains(adlx));
        }
    }
}
