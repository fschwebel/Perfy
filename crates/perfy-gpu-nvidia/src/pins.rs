//! Where `nvml.dll` is loaded from and how it is trusted (C-D4, DEC-122): by full path, Authenticode signer and
//! numeric file version range, without a hash pin (driver updates replace the file).
//!
//! - Paths (NVIDIA's NVML API Reference, "Windows": DCH drivers install `nvml.dll` in System32, standard drivers in
//!   `%ProgramW6432%\NVIDIA Corporation\NVSMI`): System32 first, under the driver-store link rule (a driver package
//!   file in System32 may be a hard link to its driver-store copy, as the AMD runtimes are, DEC-93); then the NVSMI
//!   folder of the 64-bit Program Files folder that HKLM names (never the environment), single link. Both go through
//!   every other loader step (admin-only folders, held handle, signer).
//! - Signer: the file's embedded Authenticode signature, leaf `NVIDIA Corporation` *(verified for driver 497.33:
//!   embedded signature by NVIDIA; the exact subject spelling of current drivers is unverified, CP.1 M4)*.
//! - Version range [`RANGE`]: `8.17.15.5000` (driver 550.00, R550, 2024) up to, not including, `8.17.17.0`: the
//!   driver generations 5xx and 6xx (R26-F07). NVIDIA numbers `nvml.dll` `8.17.1X.YYYY` for driver `(X-10)YY.YY`
//!   *(verified for 497.33 = 8.17.14.9733; later drivers unverified)*, so `8.17.15.x` is 5xx and `8.17.16.x` is 6xx.
//!   Reasoning for the end: NVIDIA's NVML change log (2026-09-09) documents the branches up to v595, v610 and v615,
//!   which the review covers; a 7xx driver (`8.17.17.x`) is a generation nobody reviewed and is refused until the
//!   range is extended by a reviewed change, as is a file after [`RANGE_ENDS`] (12 months). A file outside the
//!   range is refused with `VersionNotAllowListed` and its version, which the probe report shows, so the range is
//!   corrected from the first real run.

use perfy_win::pe::FileVersion;
use perfy_win::trust::SignatureKind;
use perfy_win::vendor::{Links, SignerRange};

/// The library's file name, recorded once in `perfy_model` for the window's local check (HR-5).
pub use perfy_model::nvml_runtime::NVML_DLL;
/// The NVSMI folder below the 64-bit Program Files folder.
pub const NVSMI_DIR: &str = "NVIDIA Corporation\\NVSMI";
/// The leaf signer of the embedded signature.
pub const SIGNER: &str = "NVIDIA Corporation";
/// The reviewed range starts at driver 550.00.
pub const MIN: FileVersion = FileVersion([8, 17, 15, 5000]);
/// The first version outside the range: driver 700.00, a generation after the reviewed 5xx and 6xx.
pub const BELOW: FileVersion = FileVersion([8, 17, 17, 0]);
/// Review date of the range (2026-10-10, CP.1), UTC Unix seconds.
pub const RANGE_REVIEWED: i64 = 1_791_590_400;
/// End of the range: 2027-10-10 00:00 UTC.
pub const RANGE_ENDS: i64 = 1_823_126_400;

/// The trust entry of `nvml.dll`.
pub const RANGE: SignerRange<'static> = SignerRange {
    signature: SignatureKind::Embedded,
    signer: SIGNER,
    min: MIN,
    below: BELOW,
    ends_unix_s: RANGE_ENDS,
};

/// The HKLM key and value that name the 64-bit Program Files folder.
const CURRENT_VERSION_KEY: &str = "SOFTWARE\\Microsoft\\Windows\\CurrentVersion";
const PROGRAM_FILES_VALUE: &str = "ProgramFilesDir";

/// The candidate paths of `nvml.dll`, in order, with their link rule: System32 (`system32` from the OS), then
/// NVSMI under `program_files` when known.
pub fn candidates(system32: &str, program_files: Option<&str>) -> Vec<(String, Links)> {
    let mut out = vec![(format!("{system32}\\{NVML_DLL}"), Links::DriverStore)];
    if let Some(pf) = program_files.map(|p| p.trim().trim_end_matches('\\'))
        && !pf.is_empty()
    {
        out.push((format!("{pf}\\{NVSMI_DIR}\\{NVML_DLL}"), Links::Single));
    }
    out
}

/// The 64-bit Program Files folder from HKLM (`ProgramFilesDir`), if it is a local drive path.
pub fn program_files() -> Option<String> {
    let dirs = perfy_win::reg::hklm_strings(CURRENT_VERSION_KEY, PROGRAM_FILES_VALUE).ok()??;
    let dir = dirs.into_iter().next()?.trim().to_owned();
    // The registry is external input: a network or relative path is never opened (BC-74).
    perfy_win::netpath::check(&dir).ok()?;
    Some(dir)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn system32_comes_first_and_nvsmi_follows_under_program_files() {
        let c = candidates("C:\\Windows\\System32", Some("C:\\Program Files\\"));
        assert_eq!(
            c,
            [
                (
                    "C:\\Windows\\System32\\nvml.dll".to_owned(),
                    Links::DriverStore
                ),
                (
                    "C:\\Program Files\\NVIDIA Corporation\\NVSMI\\nvml.dll".to_owned(),
                    Links::Single
                ),
            ]
        );
        assert_eq!(candidates("C:\\Windows\\System32", None).len(), 1);
        assert_eq!(candidates("C:\\Windows\\System32", Some(" ")).len(), 1);
    }

    #[test]
    fn the_range_is_reviewed_for_at_most_12_months_and_accepts_the_driver_generations_of_its_review()
     {
        const { assert!(RANGE_ENDS > RANGE_REVIEWED && RANGE_ENDS - RANGE_REVIEWED <= 366 * 86_400) };
        assert!(MIN < BELOW);
        assert_eq!(RANGE.signature, SignatureKind::Embedded);
        for accepted in [
            [8, 17, 15, 5000],
            [8, 17, 15, 8160],
            [8, 17, 16, 1033],
            [8, 17, 16, 9999],
        ] {
            let v = FileVersion(accepted);
            assert!(v >= RANGE.min && v < RANGE.below, "{v:?}");
        }
        for refused in [
            [8, 17, 14, 9733],
            [8, 17, 17, 0],
            [8, 18, 0, 0],
            [32, 0, 15, 7602],
        ] {
            let v = FileVersion(refused);
            assert!(!(v >= RANGE.min && v < RANGE.below), "{v:?}");
        }
    }

    #[test]
    fn os_program_files_is_a_local_folder() {
        let pf = program_files().unwrap();
        assert!(pf.len() > 3 && pf.as_bytes()[1] == b':', "{pf}");
    }
}
