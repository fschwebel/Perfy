//! Errors of the OS wrappers: the failing API with its raw status code, or a buffer that did not
//! parse. Codes are kept raw (never translated to localized text), so callers can record them as is.

use std::fmt;

/// Family of a raw status code.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CodeKind {
    /// `GetLastError` or a function returning a Win32 error code.
    Win32,
    /// An `NTSTATUS`.
    NtStatus,
    /// A PDH status (`PDH_*`).
    Pdh,
    /// A configuration-manager `CONFIGRET` (`CR_*`).
    ConfigRet,
    /// An `HRESULT`.
    HResult,
}

impl CodeKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Win32 => "win32",
            Self::NtStatus => "ntstatus",
            Self::Pdh => "pdh",
            Self::ConfigRet => "configret",
            Self::HResult => "hresult",
        }
    }
}

/// Failure of a wrapper.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Error {
    /// The API returned a failure code.
    Os {
        api: &'static str,
        kind: CodeKind,
        code: u32,
    },
    /// The API succeeded but its output did not have the documented layout.
    Malformed {
        api: &'static str,
        what: &'static str,
    },
    /// The API asked for a buffer larger than the wrapper's bound.
    TooLarge { api: &'static str, needed: usize },
    /// The structure layout is hand-written for specific OS builds only (R5).
    OsBuildNotAllowed { build: u32 },
    /// The API did not answer in time.
    Timeout { api: &'static str },
    /// The device or OS does not offer the requested interface version or feature.
    Unsupported {
        api: &'static str,
        what: &'static str,
    },
}

impl Error {
    pub fn win32(api: &'static str, code: u32) -> Self {
        Self::Os {
            api,
            kind: CodeKind::Win32,
            code,
        }
    }

    /// The calling thread's last Win32 error for `api`.
    pub fn last(api: &'static str) -> Self {
        let code = std::io::Error::last_os_error()
            .raw_os_error()
            .and_then(|c| u32::try_from(c).ok())
            .unwrap_or(0);
        Self::win32(api, code)
    }

    pub fn nt(api: &'static str, status: i32) -> Self {
        Self::Os {
            api,
            kind: CodeKind::NtStatus,
            code: status.cast_unsigned(),
        }
    }

    pub fn pdh(api: &'static str, code: u32) -> Self {
        Self::Os {
            api,
            kind: CodeKind::Pdh,
            code,
        }
    }

    pub fn cr(api: &'static str, code: u32) -> Self {
        Self::Os {
            api,
            kind: CodeKind::ConfigRet,
            code,
        }
    }

    pub fn hr(api: &'static str, hr: i32) -> Self {
        Self::Os {
            api,
            kind: CodeKind::HResult,
            code: hr.cast_unsigned(),
        }
    }

    /// The raw code, if the failure came from the OS.
    pub fn code(&self) -> Option<(CodeKind, u32)> {
        match self {
            Self::Os { kind, code, .. } => Some((*kind, *code)),
            _ => None,
        }
    }

    /// The API that failed.
    pub fn api(&self) -> &'static str {
        match self {
            Self::Os { api, .. }
            | Self::Malformed { api, .. }
            | Self::TooLarge { api, .. }
            | Self::Timeout { api }
            | Self::Unsupported { api, .. } => api,
            Self::OsBuildNotAllowed { .. } => "RtlGetVersion",
        }
    }

    /// Stable short name of the failure class, for result files.
    pub fn class(&self) -> &'static str {
        match self {
            Self::Os { kind, .. } => kind.as_str(),
            Self::Malformed { .. } => "malformed",
            Self::TooLarge { .. } => "too_large",
            Self::OsBuildNotAllowed { .. } => "os_build_not_allowed",
            Self::Timeout { .. } => "timeout",
            Self::Unsupported { .. } => "unsupported",
        }
    }

    /// True for "access denied" in any of the code families.
    pub fn is_access_denied(&self) -> bool {
        matches!(
            self.code(),
            Some((CodeKind::Win32, 5))
                | Some((CodeKind::NtStatus, 0xC000_0022))
                | Some((CodeKind::HResult, 0x8007_0005))
        )
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Os { api, kind, code } => {
                write!(f, "{api} failed: {} 0x{code:08X}", kind.as_str())
            }
            Self::Malformed { api, what } => write!(f, "{api} returned a malformed buffer: {what}"),
            Self::TooLarge { api, needed } => {
                write!(
                    f,
                    "{api} needs {needed} bytes, more than the wrapper allows"
                )
            }
            Self::OsBuildNotAllowed { build } => {
                write!(f, "OS build {build} is not on the layout allow-list")
            }
            Self::Timeout { api } => write!(f, "{api} did not answer in time"),
            Self::Unsupported { api, what } => write!(f, "{api}: {what} is not supported"),
        }
    }
}

impl std::error::Error for Error {}

pub type Result<T> = std::result::Result<T, Error>;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn display_names_the_api_and_the_raw_code() {
        let e = Error::nt("NtQuerySystemInformation", 0xC000_0022_u32.cast_signed());
        assert_eq!(
            e.to_string(),
            "NtQuerySystemInformation failed: ntstatus 0xC0000022"
        );
        assert!(e.is_access_denied());
        assert_eq!(e.class(), "ntstatus");
    }

    #[test]
    fn non_os_failures_have_no_code() {
        let e = Error::Malformed {
            api: "GetSystemFirmwareTable",
            what: "header",
        };
        assert_eq!(e.code(), None);
        assert_eq!(e.api(), "GetSystemFirmwareTable");
        assert!(!e.is_access_denied());
    }
}
