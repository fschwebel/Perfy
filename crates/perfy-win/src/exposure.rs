//! The PawnIO exposure check (security-architecture.md §6, threat model TM-59, gate item SG5-01). PawnIO's installer
//! can expose its device to non-administrators; then any local process could load the signed modules and read or
//! write the Super I/O, SMBus and PCI buses. The non-admin collector (at start, as its service account) and
//! `doctor` (as the user) open the device the way PawnIOLib does (read and write) and close the handle at once, with
//! no I/O control: an open that succeeds means the device is exposed.
//!
//! This is the one place that opens a device for writing; [`crate::device`] opens devices for query or read only.
//! Tests pass other device paths (`\Device\Null`, a missing name, a disk a standard user may not write), never
//! [`PAWNIO_DEVICE`].

use std::fs::OpenOptions;
use std::os::windows::fs::OpenOptionsExt;

/// PawnIO's device (`\Device\PawnIO`, PawnIOLib's `k_device_path`) as a Win32 path.
pub const PAWNIO_DEVICE: &str = r"\\.\GLOBALROOT\Device\PawnIO";

/// What an open of the device showed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Exposure {
    /// The open succeeded: this account can use the device.
    Exposed,
    /// Access denied: the device is not exposed to this account.
    NotExposed,
    /// No such device (PawnIO not installed or its driver not running).
    Absent,
    /// Another error (the Win32 code).
    Unknown(i32),
}

/// `ERROR_FILE_NOT_FOUND`, `ERROR_PATH_NOT_FOUND`, `ERROR_ACCESS_DENIED`.
const NOT_FOUND: [i32; 2] = [2, 3];
const ACCESS_DENIED: i32 = 5;

/// Opens `device` for read and write (all sharing allowed, the existing object only) and closes it at once.
pub fn check(device: &str) -> Exposure {
    let opened = OpenOptions::new()
        .read(true)
        .write(true)
        .share_mode(7)
        .open(device);
    match opened {
        Ok(handle) => {
            drop(handle);
            Exposure::Exposed
        }
        Err(e) => match e.raw_os_error() {
            Some(ACCESS_DENIED) => Exposure::NotExposed,
            Some(code) if NOT_FOUND.contains(&code) => Exposure::Absent,
            Some(code) => Exposure::Unknown(code),
            None => Exposure::Unknown(-1),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A device every account may open reads as exposed; a missing one as absent; a raw disk, which a standard
    /// user may not open for writing, as not exposed (the tests run non-elevated, AGENTS.md §3).
    #[test]
    fn os_the_check_tells_exposed_absent_and_refused_devices_apart() {
        assert_eq!(check(r"\\.\GLOBALROOT\Device\Null"), Exposure::Exposed);
        assert_eq!(
            check(r"\\.\GLOBALROOT\Device\PerfyTestNoSuchDevice0"),
            Exposure::Absent
        );
        assert_eq!(check(r"\\.\PhysicalDrive0"), Exposure::NotExposed);
    }
}
