//! Physical memory and commit totals (`GlobalMemoryStatusEx`): the installed memory visible to Windows, which no
//! PDH `Memory` counter reports.

use crate::error::{Error, Result};
use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};

const _: () = assert!(size_of::<MEMORYSTATUSEX>() == 64);

/// Byte totals of `MEMORYSTATUSEX`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MemoryStatus {
    /// Physical memory usable by Windows (`ullTotalPhys`).
    pub total_physical: u64,
    pub available_physical: u64,
    /// Commit limit (`ullTotalPageFile`).
    pub commit_limit: u64,
    /// Commit limit minus commit charge (`ullAvailPageFile`).
    pub commit_available: u64,
}

pub fn memory_status() -> Result<MemoryStatus> {
    let mut m = MEMORYSTATUSEX {
        dwLength: size_of::<MEMORYSTATUSEX>() as u32,
        dwMemoryLoad: 0,
        ullTotalPhys: 0,
        ullAvailPhys: 0,
        ullTotalPageFile: 0,
        ullAvailPageFile: 0,
        ullTotalVirtual: 0,
        ullAvailVirtual: 0,
        ullAvailExtendedVirtual: 0,
    };
    // SAFETY: `m` is a valid, writable MEMORYSTATUSEX whose dwLength is set as the API requires.
    let ok = unsafe { GlobalMemoryStatusEx(&mut m) };
    if ok == 0 {
        return Err(Error::last("GlobalMemoryStatusEx"));
    }
    Ok(MemoryStatus {
        total_physical: m.ullTotalPhys,
        available_physical: m.ullAvailPhys,
        commit_limit: m.ullTotalPageFile,
        commit_available: m.ullAvailPageFile,
    })
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn os_memory_status_is_consistent() {
        let s = memory_status().unwrap();
        assert!(s.total_physical > 0);
        assert!(s.available_physical <= s.total_physical);
        assert!(s.commit_available <= s.commit_limit);
        assert!(s.commit_limit >= s.total_physical / 2);
    }
}
