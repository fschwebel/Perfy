//! The service's Windows event-log source (M3b.6, architecture.md §3.1 "Event log", threat model TM-39):
//! `ReportEventW` on a source the installer registered.
//!
//! [`EventSource::open`] fails closed: it opens the source only when its registration exists under
//! `HKLM\SYSTEM\CurrentControlSet\Services\EventLog\Application\<source>` and its `EventMessageFile` is the
//! expected file: since #145 .NET's `EventLogMessages.dll` in the Windows folder ([`expected_message_file`];
//! the installed executables have no message table, so Windows could not format Perfy's events). `RegisterEventSourceW` itself succeeds for any name (Windows then writes under
//! the Application log with no message file), so without this check a missing or hijacked registration would
//! go unnoticed. The caller keeps its file log either way. Nothing here registers a source or reads events
//! back (Perfy never reads its status from the Application log, which any interactive user can write).

use crate::bytes::wide_z;
use crate::error::{Error, Result};
use std::fmt;
use windows_sys::Win32::Foundation::HANDLE;
use windows_sys::Win32::System::EventLog::{
    DeregisterEventSource, EVENTLOG_ERROR_TYPE, EVENTLOG_INFORMATION_TYPE, EVENTLOG_WARNING_TYPE,
    RegisterEventSourceW, ReportEventW,
};

/// The registry key holding the Application log's sources (under `HKEY_LOCAL_MACHINE`).
pub const APPLICATION_SOURCES: &str = r"SYSTEM\CurrentControlSet\Services\EventLog\Application";
/// Longest message reported (UTF-16 units); `ReportEventW` limits one string to 31 839 characters.
pub const MAX_MESSAGE_UNITS: usize = 8192;

/// The message file both Perfy event sources register (#145), relative to the Windows folder: .NET Framework's
/// `EventLogMessages.dll`, which formats every event ID as its first insertion string ("%1"). The installer
/// writes it as `%SystemRoot%\<this>` (REG_EXPAND_SZ); only TrustedInstaller can write the file (TM-39).
pub const MESSAGE_FILE_IN_WINDOWS: &str =
    r"Microsoft.NET\Framework64\v4.0.30319\EventLogMessages.dll";

/// The `EventMessageFile` a Perfy event source must name: [`MESSAGE_FILE_IN_WINDOWS`] in the Windows folder as
/// the OS reports it (`GetSystemWindowsDirectoryW`, not the environment).
pub fn expected_message_file() -> Result<String> {
    let windows = crate::oscheck::system_root()?;
    Ok(format!(
        r"{}\{MESSAGE_FILE_IN_WINDOWS}",
        windows.trim_end_matches('\\')
    ))
}

/// The severity of an event.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Error,
    Warning,
    Information,
}

impl Kind {
    /// The `EVENTLOG_*_TYPE` value.
    pub fn event_type(self) -> u16 {
        match self {
            Kind::Error => EVENTLOG_ERROR_TYPE,
            Kind::Warning => EVENTLOG_WARNING_TYPE,
            Kind::Information => EVENTLOG_INFORMATION_TYPE,
        }
    }
}

/// Why the source was not opened.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Unavailable {
    /// No registration (the installer did not run, or the source name is not Perfy's).
    NotRegistered,
    /// The registration's message file is not the expected one ([`expected_message_file`], since #145 .NET's
    /// `EventLogMessages.dll`, not a Perfy executable).
    MessageFileMismatch { found: String, expected: String },
    /// Reading the registration or opening the source failed.
    Os(Error),
}

impl fmt::Display for Unavailable {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Unavailable::NotRegistered => f.write_str("the event source is not registered"),
            // Item 447: it said "not the installed executable", the rule before #145.
            // Security review of item 447 (F6): without the Windows folder the expected path is empty.
            Unavailable::MessageFileMismatch { found, expected } if expected.is_empty() => write!(
                f,
                "the event source's message file is {found}; the expected one is not known (the Windows folder \
                 was not read)"
            ),
            Unavailable::MessageFileMismatch { found, expected } => {
                write!(
                    f,
                    "the event source's message file is {found}, not {expected}"
                )
            }
            Unavailable::Os(e) => write!(f, "{e}"),
        }
    }
}

impl std::error::Error for Unavailable {}

/// Checks a source registration: its `EventMessageFile` value (`None` when absent) must be exactly
/// `expected_message_file` (ASCII case aside).
pub fn check_registration(
    message_file: Option<&[String]>,
    expected_message_file: &str,
) -> std::result::Result<(), Unavailable> {
    match message_file {
        None => Err(Unavailable::NotRegistered),
        // Follow-up of review R447: an unknown expected file (empty) never matches, not even an empty value.
        Some([one])
            if !expected_message_file.is_empty()
                && one.eq_ignore_ascii_case(expected_message_file) =>
        {
            Ok(())
        }
        Some(other) => Err(Unavailable::MessageFileMismatch {
            found: other.join(";"),
            expected: expected_message_file.to_owned(),
        }),
    }
}

/// An open event source; deregistered on drop.
#[derive(Debug)]
pub struct EventSource {
    handle: HANDLE,
}

// SAFETY: an event-log handle may be used from any thread; ReportEventW and DeregisterEventSource are
// thread-safe on the same handle, and the handle is only closed by Drop (exclusive access).
unsafe impl Send for EventSource {}
// SAFETY: as above; `report` takes `&self` and only passes the handle to ReportEventW.
unsafe impl Sync for EventSource {}

impl EventSource {
    /// Opens `source` on the local machine if its registration names `expected_message_file`.
    pub fn open(
        source: &str,
        expected_message_file: &str,
    ) -> std::result::Result<EventSource, Unavailable> {
        let key = format!(r"{APPLICATION_SOURCES}\{source}");
        let found = crate::reg::hklm_strings(&key, "EventMessageFile").map_err(Unavailable::Os)?;
        check_registration(found.as_deref(), expected_message_file)?;
        let name = wide_z(source);
        // SAFETY: a null server name means the local machine; `name` is NUL-terminated and outlives the call.
        let handle = unsafe { RegisterEventSourceW(std::ptr::null(), name.as_ptr()) };
        if handle.is_null() {
            return Err(Unavailable::Os(Error::last("RegisterEventSourceW")));
        }
        Ok(EventSource { handle })
    }

    /// Reports one event with `text` as its only insertion string (cut at [`MAX_MESSAGE_UNITS`]).
    pub fn report(&self, kind: Kind, event_id: u32, text: &str) -> Result<()> {
        let mut wide: Vec<u16> = text.encode_utf16().take(MAX_MESSAGE_UNITS).collect();
        wide.push(0);
        let strings = [wide.as_ptr()];
        // SAFETY: the handle came from RegisterEventSourceW and lives until Drop; `strings` holds one pointer to
        // a NUL-terminated string; no SID and no raw data; all outlive the call.
        let ok = unsafe {
            ReportEventW(
                self.handle,
                kind.event_type(),
                0,
                event_id,
                std::ptr::null_mut(),
                1,
                0,
                strings.as_ptr(),
                std::ptr::null(),
            )
        };
        if ok == 0 {
            return Err(Error::last("ReportEventW"));
        }
        Ok(())
    }
}

impl Drop for EventSource {
    fn drop(&mut self) {
        // SAFETY: the handle came from RegisterEventSourceW and is closed once, here.
        unsafe { DeregisterEventSource(self.handle) };
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    const EXE: &str = r"C:\Program Files\Perfy\perfy-collector.exe";

    /// #145: the expected message file is .NET's EventLogMessages.dll in the Windows folder the OS names, and it
    /// exists on this PC (os_: every Windows 11 PC has .NET Framework 4.8).
    #[test]
    fn os_the_expected_message_file_is_in_the_windows_folder_and_exists() {
        let file = expected_message_file().unwrap();
        let windows = crate::oscheck::system_root().unwrap();
        assert!(
            file.to_ascii_lowercase()
                .starts_with(&windows.to_ascii_lowercase()),
            "{file}"
        );
        assert!(file.ends_with(MESSAGE_FILE_IN_WINDOWS), "{file}");
        assert!(std::path::Path::new(&file).is_file(), "{file}");
    }

    #[test]
    fn only_the_installed_message_file_is_accepted() {
        assert_eq!(check_registration(Some(&[EXE.to_owned()]), EXE), Ok(()));
        assert_eq!(
            check_registration(Some(&[EXE.to_ascii_lowercase()]), EXE),
            Ok(())
        );
        assert_eq!(
            check_registration(None, EXE),
            Err(Unavailable::NotRegistered)
        );
        assert_eq!(
            check_registration(Some(&[r"C:\x.dll".to_owned()]), EXE).map_err(|e| e.to_string()),
            Err(format!(
                "the event source's message file is C:\\x.dll, not {EXE}"
            )),
            "item 447: the message names the file expected"
        );
        assert!(
            check_registration(Some(&["x.dll".to_owned()]), "")
                .map_err(|e| e.to_string())
                .is_err_and(|e| e
                    .ends_with("the expected one is not known (the Windows folder was not read)")),
            "no message ending in 'not '"
        );
        assert!(
            check_registration(Some(&[String::new()]), "").is_err(),
            "an empty value does not match an unknown expected file"
        );
        for found in [
            vec![r"C:\Users\Public\evil.dll".to_owned()],
            vec![EXE.to_owned(), "other.dll".to_owned()],
            Vec::new(),
        ] {
            assert!(
                matches!(
                    check_registration(Some(&found), EXE),
                    Err(Unavailable::MessageFileMismatch { .. })
                ),
                "{found:?}"
            );
        }
    }

    /// Fail closed: an unregistered source is not opened (and nothing is written to the Application log).
    #[test]
    fn os_an_unregistered_source_is_not_opened() {
        let name = format!("PerfyTest-{}-{}", std::process::id(), line!());
        assert_eq!(
            EventSource::open(&name, EXE).unwrap_err(),
            Unavailable::NotRegistered
        );
    }

    #[test]
    fn severities_map_to_the_event_types() {
        assert_eq!(Kind::Error.event_type(), 1);
        assert_eq!(Kind::Warning.event_type(), 2);
        assert_eq!(Kind::Information.event_type(), 4);
    }
}
