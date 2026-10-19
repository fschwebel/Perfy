//! The trust entry of the AMD display-driver runtimes (`amdadlx64.dll`, `atiadlxx.dll` in System32), recorded once
//! for the agent's loader (`perfy-gpu-amd` `pins`) and the collector's `doctor` (BC-72). Data only; the checks are
//! `perfy_win::vendor::SignerWindow`.
//!
//! SG3a decision D1 (option B): the agent accepts both by catalog signer [`SIGNER`] and a version window: FileVersion
//! branch [`BRANCH`], build at least [`AUDITED_BUILD`], until [`WINDOW_ENDS`] (at most 12 months after
//! [`WINDOW_AUDITED`]). The audited SHA-256 values are markers: a newer build of the branch is accepted and
//! reported as not audited. A new branch, an older build or the end of the window needs a diff-reviewed commit of
//! this file. Measured on this machine, AMD driver package 32.0.31041.3013, 2026-10-04.

/// The ADLX runtime in System32.
pub const ADLX_DLL: &str = "amdadlx64.dll";
/// The ADL runtime in System32.
pub const ADL_DLL: &str = "atiadlxx.dll";
/// Leaf signer of the catalog that lists the AMD driver files.
pub const SIGNER: &str = "Microsoft Windows Hardware Compatibility Publisher";
/// The audited FileVersion branch (major, minor).
pub const BRANCH: [u16; 2] = [32, 0];
/// The numeric FileVersion of both audited runtimes (driver package 32.0.31041.3013).
pub const AUDITED_BUILD: [u16; 4] = [32, 0, 31041, 3013];
/// The audit date of the window, 2026-10-04T00:00:00Z, in UTC Unix seconds.
pub const WINDOW_AUDITED: i64 = 1_791_072_000;
/// The end of the window, 2027-10-04T00:00:00Z, in UTC Unix seconds (12 months after the audit).
pub const WINDOW_ENDS: i64 = 1_822_608_000;

/// `amdadlx64.dll` of the audited build, 5,224,976 bytes, SHA-256 A040F699...AD02436.
pub const ADLX_SHA256: [u8; 32] = [
    0xa0, 0x40, 0xf6, 0x99, 0xc1, 0xf2, 0x8f, 0x1b, 0xa7, 0x5f, 0xc8, 0x35, 0xa8, 0x1f, 0x8b, 0x3e,
    0x73, 0xb4, 0x25, 0x89, 0xbd, 0x5e, 0xa8, 0x1f, 0x2d, 0xe6, 0x0f, 0xf5, 0x5a, 0xd0, 0x24, 0x36,
];
/// `atiadlxx.dll` of the audited build, 2,508,304 bytes, SHA-256 EC356501...8A63F827.
pub const ADL_SHA256: [u8; 32] = [
    0xec, 0x35, 0x65, 0x01, 0x3c, 0x62, 0x0a, 0x70, 0x3c, 0x70, 0x65, 0x33, 0x7a, 0x03, 0xc2, 0xbc,
    0x80, 0x53, 0xe6, 0xe9, 0x5e, 0x21, 0x89, 0x42, 0xfd, 0xb6, 0x72, 0x55, 0x8a, 0x63, 0xf8, 0x27,
];

#[cfg(test)]
mod tests {
    use super::*;
    use crate::log::utc_day;
    use crate::time::Timestamp;

    /// The window starts at the audited build of its branch and ends at most 12 months after the audit; the dates
    /// of the constants are those their comments state (BC-49).
    #[test]
    fn the_window_is_the_audited_branch_for_at_most_twelve_months() {
        assert_eq!([AUDITED_BUILD[0], AUDITED_BUILD[1]], BRANCH);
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
}
