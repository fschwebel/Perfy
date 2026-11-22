//! Package queries for the calling user (appmodel.h; item 395): how many packages of a package family are installed
//! for the user of the calling thread, through `GetPackagesByPackageFamily`. The agent asks it, in the user's session,
//! for the Xbox Game Bar ([`XBOX_GAME_BAR_FAMILY`]): the registry key Microsoft documents for the Store apps of the
//! current user (`HKCU\Software\Classes\ActivatableClasses\Package`) is absent on a Windows 11 build 26300 PC with the
//! Game Bar installed, and the service, under its own account in session 0, is not that user.
//!
//! Only the count is asked: both output buffers are null with zero sizes, so the call writes two integers and no
//! package name, and nothing is allocated from its answer. The answer is checked ([`count_of`]): a success must
//! report no package, a short buffer at least one and at most [`MAX_PACKAGES`]; anything else is an error. Read-only.

#![deny(
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    clippy::unwrap_used
)]

use crate::bytes::wide_z;
use crate::error::{Error, Result};
use windows_sys::Win32::Foundation::{
    ERROR_INSUFFICIENT_BUFFER, ERROR_INVALID_PARAMETER, ERROR_SUCCESS,
};
use windows_sys::Win32::Storage::Packaging::Appx::GetPackagesByPackageFamily;

/// The package family of the Xbox Game Bar (the Store app `Microsoft.XboxGamingOverlay`).
pub const XBOX_GAME_BAR_FAMILY: &str = "Microsoft.XboxGamingOverlay_8wekyb3d8bbwe";
/// Longest package family name, characters (appmodel.h `PACKAGE_FAMILY_NAME_MAX_LENGTH`).
pub const MAX_FAMILY_NAME: usize = 64;
/// Most packages of one family taken as an answer: a user has one version of an app registered, and a few more while
/// an update is staged; a larger count is not a plausible answer.
pub const MAX_PACKAGES: u32 = 64;

const API: &str = "GetPackagesByPackageFamily";

/// Whether `name` has the shape of a package family name: 3 to [`MAX_FAMILY_NAME`] ASCII letters, digits, `.`, `-`
/// and one `_` between the package name and the publisher id, neither empty.
pub fn is_family_name(name: &str) -> bool {
    let shaped = |part: &str| {
        !part.is_empty()
            && part
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'-')
    };
    name.len() <= MAX_FAMILY_NAME
        && name
            .split_once('_')
            .is_some_and(|(package, publisher)| shaped(package) && shaped(publisher))
}

/// The package count of a size-only call (`status` returned, `count` written back): `Ok(0)` for a success with no
/// package, `Ok(count)` for `ERROR_INSUFFICIENT_BUFFER` with 1 to [`MAX_PACKAGES`] packages; a success that reports
/// packages it could not have written, a short buffer with no package or too many, are [`Error::Malformed`]; any other
/// status is the API's error.
pub fn count_of(status: u32, count: u32) -> Result<u32> {
    match status {
        ERROR_SUCCESS if count == 0 => Ok(0),
        ERROR_INSUFFICIENT_BUFFER if (1..=MAX_PACKAGES).contains(&count) => Ok(count),
        ERROR_SUCCESS | ERROR_INSUFFICIENT_BUFFER => Err(Error::Malformed {
            api: API,
            what: "a package count that does not match the status",
        }),
        other => Err(Error::win32(API, other)),
    }
}

/// How many packages of `family` are installed for the calling thread's user. A name that is not a package family
/// name ([`is_family_name`]) is refused with `ERROR_INVALID_PARAMETER` before the call.
pub fn family_count(family: &str) -> Result<u32> {
    if !is_family_name(family) {
        return Err(Error::win32(API, ERROR_INVALID_PARAMETER));
    }
    let name = wide_z(family);
    let (mut count, mut length) = (0u32, 0u32);
    // SAFETY: `name` is NUL-terminated and outlives the call; `count` and `length` are writable and zero, so the
    // null name array and null buffer have room for nothing, and the API writes only the two counts.
    let status = unsafe {
        GetPackagesByPackageFamily(
            name.as_ptr(),
            &mut count,
            std::ptr::null_mut(),
            &mut length,
            std::ptr::null_mut(),
        )
    };
    count_of(status, count)
}

/// Whether the Xbox Game Bar is installed for the calling thread's user.
pub fn xbox_game_bar() -> Result<bool> {
    family_count(XBOX_GAME_BAR_FAMILY).map(|n| n > 0)
}

#[cfg(test)]
#[allow(clippy::indexing_slicing, clippy::unwrap_used)]
mod tests {
    use super::*;

    /// A size-only answer: no package, some packages, the documented errors.
    #[test]
    fn a_size_only_answer_gives_the_package_count() {
        assert_eq!(count_of(ERROR_SUCCESS, 0), Ok(0));
        assert_eq!(count_of(ERROR_INSUFFICIENT_BUFFER, 1), Ok(1));
        assert_eq!(
            count_of(ERROR_INSUFFICIENT_BUFFER, MAX_PACKAGES),
            Ok(MAX_PACKAGES)
        );
        assert_eq!(
            count_of(ERROR_INVALID_PARAMETER, 0),
            Err(Error::win32(API, ERROR_INVALID_PARAMETER))
        );
    }

    /// Fault cases: the API failing (any error code: 127 and 120 here stand for arbitrary codes, access denied, out
    /// of memory) or giving a garbage answer (a success with packages it had no room to write, a short buffer with no
    /// package, an implausible count) are errors, never a count. The API is in kernel32 since Windows 8 and imported
    /// statically, so a system without it would not start the agent at all (R399-F01); every Windows 11 has it.
    #[test]
    fn a_missing_failing_or_garbage_answer_is_an_error() {
        for code in [127, 120, 5, 8, 1168] {
            assert_eq!(count_of(code, 0), Err(Error::win32(API, code)), "{code}");
            assert_eq!(count_of(code, 1), Err(Error::win32(API, code)), "{code}");
        }
        for (status, count) in [
            (ERROR_SUCCESS, 1),
            (ERROR_SUCCESS, u32::MAX),
            (ERROR_INSUFFICIENT_BUFFER, 0),
            (ERROR_INSUFFICIENT_BUFFER, MAX_PACKAGES + 1),
            (ERROR_INSUFFICIENT_BUFFER, u32::MAX),
        ] {
            assert!(
                matches!(count_of(status, count), Err(Error::Malformed { .. })),
                "{status} {count}"
            );
        }
    }

    #[test]
    fn package_family_names_are_checked_before_the_call() {
        assert!(is_family_name(XBOX_GAME_BAR_FAMILY));
        assert!(is_family_name("Microsoft.WindowsStore_8wekyb3d8bbwe"));
        for bad in [
            "",
            "_",
            "NoPublisher",
            "_8wekyb3d8bbwe",
            "Name_",
            "a_b_c",
            "Name with space_8wekyb3d8bbwe",
            "Name\0_8wekyb3d8bbwe",
            "Näme_8wekyb3d8bbwe",
            &format!("{}_8wekyb3d8bbwe", "x".repeat(MAX_FAMILY_NAME)),
        ] {
            assert!(!is_family_name(bad), "{bad:?}");
            assert_eq!(
                family_count(bad),
                Err(Error::win32(API, ERROR_INVALID_PARAMETER)),
                "{bad:?}"
            );
        }
    }

    /// A family no package has answers with no package (the size-only call succeeds), for any user.
    #[test]
    fn os_a_family_without_a_package_counts_none() {
        assert_eq!(family_count("Perfy.NoSuchPackage_0000000000000"), Ok(0));
    }

    /// This machine's user has the Xbox Game Bar installed (it ships with Windows 11 and was not removed here).
    #[test]
    fn hw_this_user_has_the_xbox_game_bar() {
        assert_eq!(xbox_game_bar(), Ok(true));
    }
}
