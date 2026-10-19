//! Control of a named ETW trace session (M8, sensors.md section 8): query whether it runs, and stop it.
//!
//! The collector's PresentMon child creates the real-time session `Perfy_PM` (`Perfy_PM_<pid>` for console
//! hosts, `perfy-test-<uuid>` in tests). An ETW session outlives the process that created it, so after the child
//! was killed the collector stops the session by its name ([`stop_session`]); the next start reclaims a session
//! left by a crash through PresentMon's `--stop_existing_session`. These calls need the right to control the
//! session (its creator, Performance Log Users or an administrator). [`stop_session`] stops only Perfy's own
//! names ([`session_allowed`], SG4-04, SG4-F06): the rule is checked here, not only by the caller, so that no
//! launcher or refactor can make the service stop another session it controls through Performance Log Users
//! (AMD's `RSXTraceSession`, for example).

#![deny(
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    clippy::unwrap_used
)]

use crate::bytes::wide_z;
use crate::error::{Error, Result};
use windows_sys::Win32::Foundation::{ERROR_SUCCESS, ERROR_WMI_INSTANCE_NOT_FOUND};
use windows_sys::Win32::System::Diagnostics::Etw::{
    CONTROLTRACE_HANDLE, ControlTraceW, EVENT_TRACE_CONTROL, EVENT_TRACE_CONTROL_QUERY,
    EVENT_TRACE_CONTROL_STOP, EVENT_TRACE_PROPERTIES,
};

/// Longest session name accepted, in UTF-16 units (ETW allows 1024 including the terminator).
pub const MAX_NAME_UNITS: usize = 1023;
/// Room for each of the two names ETW writes after the properties (logger name, log file name), in UTF-16
/// units.
const NAME_ROOM: usize = 1024;

/// The properties block `ControlTraceW` fills: the structure followed by room for the two names. Built from
/// `u64` words so that it is aligned for `EVENT_TRACE_PROPERTIES`.
struct Properties {
    words: Vec<u64>,
}

impl Properties {
    fn new() -> Result<Self> {
        let head = std::mem::size_of::<EVENT_TRACE_PROPERTIES>();
        let room = NAME_ROOM.saturating_mul(2);
        let total = head.saturating_add(room).saturating_add(room);
        let mut words = vec![0u64; total.div_ceil(8)];
        let total_bytes = words.len().saturating_mul(8);
        let size = u32::try_from(total_bytes).map_err(|_| Error::Unsupported {
            api: "ControlTraceW",
            what: "a properties block above 4 GiB",
        })?;
        let head_u32 = u32::try_from(head).unwrap_or(u32::MAX);
        let room_u32 = u32::try_from(room).unwrap_or(u32::MAX);
        let mut value = EVENT_TRACE_PROPERTIES::default();
        value.Wnode.BufferSize = size;
        value.LoggerNameOffset = head_u32;
        value.LogFileNameOffset = head_u32.saturating_add(room_u32);
        // SAFETY: `words` holds at least size_of::<EVENT_TRACE_PROPERTIES>() bytes, 8-byte aligned (the
        // structure's alignment), exclusively borrowed here; the structure is plain data.
        unsafe { std::ptr::write(words.as_mut_ptr().cast::<EVENT_TRACE_PROPERTIES>(), value) };
        Ok(Self { words })
    }

    fn as_mut_ptr(&mut self) -> *mut EVENT_TRACE_PROPERTIES {
        self.words.as_mut_ptr().cast()
    }
}

/// The service's PresentMon session.
pub const SERVICE_SESSION: &str = "Perfy_PM";

/// The only session names Perfy creates or stops (SG4-04): `Perfy_PM`, `Perfy_PM_<pid>` (console hosts) and the
/// injected test names `perfy-test-<letters, digits, dashes>` (at most 64 characters). Never AMD's
/// `RSXTraceSession` or any other name.
pub fn session_allowed(name: &str) -> bool {
    if name == SERVICE_SESSION {
        return true;
    }
    if let Some(pid) = name.strip_prefix("Perfy_PM_") {
        return !pid.is_empty() && pid.len() <= 10 && pid.bytes().all(|b| b.is_ascii_digit());
    }
    if let Some(rest) = name.strip_prefix("perfy-test-") {
        return !rest.is_empty()
            && name.len() <= 64
            && rest.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-');
    }
    false
}

/// The checked UTF-16 form of a session name.
fn session_name(name: &str) -> Result<Vec<u16>> {
    let units = name.encode_utf16().count();
    if units == 0 || units > MAX_NAME_UNITS || name.chars().any(char::is_control) {
        return Err(Error::Unsupported {
            api: "ControlTraceW",
            what: "an empty, control-character or over-long session name",
        });
    }
    Ok(wide_z(name))
}

/// `ControlTraceW` on the session named `name`: `Ok(true)` when it acted, `Ok(false)` when no session of that
/// name runs.
fn control(name: &str, code: EVENT_TRACE_CONTROL) -> Result<bool> {
    let name_z = session_name(name)?;
    let mut props = Properties::new()?;
    // SAFETY: a zero handle with an instance name addresses the session by name; `name_z` is NUL-terminated and
    // outlives the call; `props` points to a writable block of `Wnode.BufferSize` bytes with the name offsets
    // inside it, owned by this frame.
    let status = unsafe {
        ControlTraceW(
            CONTROLTRACE_HANDLE { Value: 0 },
            name_z.as_ptr(),
            props.as_mut_ptr(),
            code,
        )
    };
    match status {
        ERROR_SUCCESS => Ok(true),
        ERROR_WMI_INSTANCE_NOT_FOUND => Ok(false),
        other => Err(Error::win32("ControlTraceW", other)),
    }
}

/// Whether a trace session named `name` runs.
pub fn session_exists(name: &str) -> Result<bool> {
    control(name, EVENT_TRACE_CONTROL_QUERY)
}

/// Stops the trace session named `name`: `Ok(true)` when it was stopped, `Ok(false)` when none ran. Its consumer
/// (the process reading it in real time) sees the end of the trace. A name outside [`session_allowed`] is
/// refused before any call.
pub fn stop_session(name: &str) -> Result<bool> {
    if !session_allowed(name) {
        return Err(Error::Unsupported {
            api: "ControlTraceW",
            what: "stopping a trace session that is not Perfy's own",
        });
    }
    control(name, EVENT_TRACE_CONTROL_STOP)
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn unique() -> String {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        format!("perfy-test-{}-{nanos:x}", std::process::id())
    }

    #[test]
    fn a_session_that_does_not_run_is_reported_absent() {
        let name = unique();
        assert!(!session_exists(&name).unwrap());
        assert!(!stop_session(&name).unwrap());
    }

    /// SG4-F06: the stop names only Perfy's own sessions, checked here and not only by the launcher; a foreign
    /// name (here one that cannot run, never AMD's real session) is refused before any call.
    #[test]
    fn a_foreign_session_name_is_never_stopped() {
        let foreign = format!("perfy-sg4-foreign-{}", std::process::id());
        assert!(!session_allowed(&foreign));
        assert!(!session_allowed("RSXTraceSession"));
        assert!(matches!(
            stop_session(&foreign),
            Err(Error::Unsupported { .. })
        ));
        assert!(session_allowed(&unique()));
        assert!(
            !stop_session(&unique()).unwrap(),
            "an allowed name that does not run"
        );
    }

    #[test]
    fn bad_names_are_refused_before_any_call() {
        for bad in ["", "a\nb", &"x".repeat(MAX_NAME_UNITS + 1)] {
            assert!(session_exists(bad).is_err(), "{bad:?}");
            assert!(stop_session(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn only_perfys_session_names_are_allowed() {
        for ok in [
            "Perfy_PM",
            "Perfy_PM_1234",
            "perfy-test-0123abcd-ef",
            "perfy-test-x",
        ] {
            assert!(session_allowed(ok), "{ok}");
        }
        for bad in [
            "",
            "RSXTraceSession",
            "PresentMon",
            "Perfy_PM_",
            "Perfy_PM_12a",
            "perfy_pm",
            "perfy-test-",
            "perfy-test-a b",
            "perfy-test-a;b",
            &format!("perfy-test-{}", "a".repeat(60)),
            "NT Kernel Logger",
        ] {
            assert!(!session_allowed(bad), "{bad}");
        }
    }

    #[test]
    fn the_properties_block_leaves_room_for_both_names() {
        let mut p = Properties::new().unwrap();
        // SAFETY: the block was just built for this structure, aligned and large enough.
        let h = unsafe { std::ptr::read(p.as_mut_ptr()) };
        let (size, logger, file) = (h.Wnode.BufferSize, h.LoggerNameOffset, h.LogFileNameOffset);
        let head = u32::try_from(std::mem::size_of::<EVENT_TRACE_PROPERTIES>()).unwrap();
        assert_eq!(logger, head);
        assert_eq!(file, head + 2048);
        assert!(size >= file + 2048);
    }
}
