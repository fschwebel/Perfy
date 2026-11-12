//! The loader entries of the AMD display-driver runtimes, built from their trust entry
//! (`perfy_model::amd_runtime`, the one place where the signer, the version window, its end date and the audited
//! hashes are recorded).
//!
//! SG3a decision D1 (option B, `docs/design/security-architecture.md` section 3): the agent accepts both runtimes
//! by catalog signer and version window ([`WINDOW_ADLX`], [`WINDOW_ADL`]). The link rule, the admin-only folders,
//! the held handle and the module audits are unchanged. The audited SHA-256 values are markers: another build of
//! the branch is loaded and reported as not audited (the agent's log, the dump, the collector's `doctor`). The
//! window's markers are those of every audited build; the [`ADLX`] and [`ADL`] hash pins (the latest audited
//! build) remain for the hw test. Hash pins stay mandatory for vendor code of SYSTEM, service and elevated
//! processes (`perfy_win::vendor::signer_path_allowed`).

use perfy_model::amd_runtime as trust;
use perfy_win::pe::FileVersion;
use perfy_win::trust::SignatureKind;
use perfy_win::vendor::{Expected, SignerWindow};

/// The ADLX runtime in System32.
pub const ADLX_DLL: &str = trust::ADLX_DLL;
/// The ADL runtime in System32.
pub const ADL_DLL: &str = trust::ADL_DLL;

/// Leaf signer of the catalog that lists the AMD driver files (`docs/design/security-architecture.md` §3).
pub const DRIVER_SIGNER: &str = trust::SIGNER;

/// Numeric file version of both runtimes in driver package 32.0.32015.7029, the latest audited build (the ADLX
/// product version, 1.5.0.124, is what `ADLXQueryFullVersion` returns).
pub const DRIVER_FILE_VERSION: FileVersion = FileVersion(trust::AUDITED_BUILD);

/// The window's minimum: the first audited build, 32.0.31041.3013.
pub const MIN_FILE_VERSION: FileVersion = FileVersion(trust::MIN_BUILD);

/// `amdadlx64.dll` of the latest audited build, as a hash pin.
pub const ADLX: Expected<'static> = Expected {
    sha256: trust::ADLX_SHA256,
    version: DRIVER_FILE_VERSION,
    signature: SignatureKind::Catalog,
    signer: DRIVER_SIGNER,
};

/// `atiadlxx.dll` of the latest audited build, as a hash pin.
pub const ADL: Expected<'static> = Expected {
    sha256: trust::ADL_SHA256,
    version: DRIVER_FILE_VERSION,
    signature: SignatureKind::Catalog,
    signer: DRIVER_SIGNER,
};

/// The signer window of a runtime whose audited hashes are `audited`.
pub const fn window(audited: &'static [[u8; 32]]) -> SignerWindow<'static> {
    SignerWindow {
        signature: SignatureKind::Catalog,
        signer: DRIVER_SIGNER,
        branch: trust::BRANCH,
        min: MIN_FILE_VERSION,
        ends_unix_s: trust::WINDOW_ENDS,
        audited,
    }
}

/// `amdadlx64.dll` by catalog signer and version window; the audited hashes are markers.
pub const WINDOW_ADLX: SignerWindow<'static> = window(trust::ADLX_MARKERS);
/// `atiadlxx.dll` by catalog signer and version window; the audited hashes are markers.
pub const WINDOW_ADL: SignerWindow<'static> = window(trust::ADL_MARKERS);

#[cfg(test)]
mod tests {
    use super::*;
    use perfy_win::vendor::{self, Links};

    /// This machine (hw tier): both System32 runtimes pass the pinned entries under the driver-store
    /// link rule, without being loaded. Fails after an AMD driver update (the window still accepts it).
    #[test]
    fn hw_the_pinned_runtimes_verify_without_loading() {
        let system32 = vendor::system32().unwrap();
        for (name, pin) in [(ADLX_DLL, &ADLX), (ADL_DLL, &ADL)] {
            let held = vendor::verify_with(&format!("{system32}\\{name}"), pin, Links::DriverStore);
            assert!(held.is_ok(), "{name}: {}", held.unwrap_err());
            assert!(!perfy_win::dll::is_loaded(name), "{name}");
        }
    }

    /// This machine (hw tier): both System32 runtimes pass the signer window under the driver-store link rule
    /// as this non-elevated user, without being loaded.
    #[test]
    fn hw_the_runtimes_pass_the_signer_window() {
        let system32 = vendor::system32().unwrap();
        for (name, window) in [(ADLX_DLL, &WINDOW_ADLX), (ADL_DLL, &WINDOW_ADL)] {
            let path = format!("{system32}\\{name}");
            let verdict =
                vendor::verify_window(&path, window, Links::DriverStore, vendor::unix_now());
            let (_held, build) = verdict.unwrap_or_else(|r| panic!("{name}: {r}"));
            println!("{name}: {build:?}");
            assert!(!perfy_win::dll::is_loaded(name), "{name}");
        }
    }

    #[test]
    fn both_entries_name_the_catalog_signer_one_window_and_their_own_marker() {
        for (pin, window) in [(&ADLX, &WINDOW_ADLX), (&ADL, &WINDOW_ADL)] {
            assert_eq!(pin.signature, SignatureKind::Catalog);
            assert_eq!(pin.signer, DRIVER_SIGNER);
            assert_eq!(pin.version, DRIVER_FILE_VERSION);
            assert_eq!(window.signature, SignatureKind::Catalog);
            assert_eq!(window.signer, DRIVER_SIGNER);
            assert_eq!(window.min, MIN_FILE_VERSION);
            assert!(
                window.min <= pin.version,
                "the pinned build is in the window"
            );
            assert_eq!(
                window.branch,
                [DRIVER_FILE_VERSION.0[0], DRIVER_FILE_VERSION.0[1]]
            );
            assert_eq!(window.ends_unix_s, trust::WINDOW_ENDS);
            assert_eq!(window.audited.first(), Some(&pin.sha256));
        }
        assert_eq!(WINDOW_ADLX.audited, trust::ADLX_MARKERS);
        assert_eq!(WINDOW_ADL.audited, trust::ADL_MARKERS);
        assert_ne!(ADLX.sha256, ADL.sha256);
    }
}
