//! The service's Windows event-log source (M3b.6, architecture.md §3.1 "Event log", threat model TM-39):
//! `ReportEventW` on a source the installer registered.
//!
//! [`EventSource::open`] fails closed: it opens the source only when its registration exists under
//! `HKLM\SYSTEM\CurrentControlSet\Services\EventLog\Application\<source>` and its `EventMessageFile` is the
//! expected installed executable. `RegisterEventSourceW` itself succeeds for any name (Windows then writes under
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
    /// The registration's message file is not the installed executable.
    MessageFileMismatch { found: String },
    /// Reading the registration or opening the source failed.
    Os(Error),
}

impl fmt::Display for Unavailable {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Unavailable::NotRegistered => f.write_str("the event source is not registered"),
            Unavailable::MessageFileMismatch { found } => {
                write!(
                    f,
                    "the event source's message file is {found}, not the installed executable"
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
        Some([one]) if one.eq_ignore_ascii_case(expected_message_file) => Ok(()),
        Some(other) => Err(Unavailable::MessageFileMismatch {
            found: other.join(";"),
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
