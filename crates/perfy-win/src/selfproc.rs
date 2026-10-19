//! Resource use of a process (the collector's self-cost, docs/design/sensors.md sections 1 and 14, and the
//! V5 overhead measurement of docs/dev/testing.md section 13): CPU cycles (`QueryProcessCycleTime`), CPU times
//! (`GetProcessTimes`), working set and private bytes (`K32GetProcessMemoryInfo`), handle count
//! (`GetProcessHandleCount`), thread count of the current process (a thread-list-only process snapshot,
//! `PssCaptureSnapshot` with `PSS_CAPTURE_THREADS`: it walks this process's threads only, where the system process
//! list would cost about 2 ms), and the time-stamp counter that the cycle counts are in.

#![deny(
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    clippy::unwrap_used
)]

use crate::error::{Error, Result};
use std::os::windows::io::{AsRawHandle, BorrowedHandle};
use windows_sys::Win32::Foundation::{FILETIME, HANDLE};
use windows_sys::Win32::System::Diagnostics::ProcessSnapshotting::{
    HPSS, PSS_CAPTURE_THREADS, PSS_QUERY_THREAD_INFORMATION, PSS_THREAD_INFORMATION,
    PssCaptureSnapshot, PssFreeSnapshot, PssQuerySnapshot,
};
use windows_sys::Win32::System::ProcessStatus::{
    K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS, PROCESS_MEMORY_COUNTERS_EX,
};
use windows_sys::Win32::System::Threading::{
    GetCurrentProcess, GetCurrentThread, GetProcessHandleCount, GetProcessTimes,
};
use windows_sys::Win32::System::WindowsProgramming::{QueryProcessCycleTime, QueryThreadCycleTime};

const _: () = assert!(size_of::<PROCESS_MEMORY_COUNTERS_EX>() == 80);
const _: () = assert!(size_of::<PSS_THREAD_INFORMATION>() == 8);

/// The pseudo-handle of the current process.
fn pseudo_handle() -> HANDLE {
    // SAFETY: GetCurrentProcess has no preconditions; it returns the constant pseudo-handle -1.
    unsafe { GetCurrentProcess() }
}

/// The current process (its pseudo-handle, valid for the life of the process).
pub fn current() -> BorrowedHandle<'static> {
    let handle = pseudo_handle();
    // SAFETY: the pseudo-handle needs no closing and stays valid for the whole life of the process.
    unsafe { BorrowedHandle::borrow_raw(handle) }
}

/// CPU cycles used by the threads of `process` (user and kernel mode), in time-stamp-counter units.
pub fn cycle_time(process: BorrowedHandle<'_>) -> Result<u64> {
    let mut cycles = 0u64;
    // SAFETY: `process` is a live handle with PROCESS_QUERY_LIMITED_INFORMATION (or the pseudo-handle);
    // `cycles` is a valid out pointer.
    let ok = unsafe { QueryProcessCycleTime(process.as_raw_handle(), &mut cycles) };
    if ok == 0 {
        return Err(Error::last("QueryProcessCycleTime"));
    }
    Ok(cycles)
}

/// CPU cycles used so far by the calling thread (user and kernel mode), in time-stamp-counter units: the cost of
/// a piece of work on this thread, without the process's other threads (the frame-ingestion benchmark).
pub fn thread_cycle_time() -> Result<u64> {
    let mut cycles = 0u64;
    // SAFETY: GetCurrentThread has no preconditions and returns the calling thread's pseudo-handle, valid for
    // the call and needing no closing.
    let thread = unsafe { GetCurrentThread() };
    // SAFETY: `thread` is the calling thread's pseudo-handle (full access); `cycles` is a valid out pointer.
    let ok = unsafe { QueryThreadCycleTime(thread, &mut cycles) };
    if ok == 0 {
        return Err(Error::last("QueryThreadCycleTime"));
    }
    Ok(cycles)
}

/// Kernel and user CPU time of `process`, in 100 ns units.
pub fn cpu_times(process: BorrowedHandle<'_>) -> Result<(u64, u64)> {
    let mut t = [FILETIME::default(); 4];
    let [created, exited, kernel, user] = &mut t;
    // SAFETY: `process` is a live handle with PROCESS_QUERY_LIMITED_INFORMATION (or the pseudo-handle); the
    // four FILETIME out pointers are valid and distinct.
    let ok = unsafe { GetProcessTimes(process.as_raw_handle(), created, exited, kernel, user) };
    if ok == 0 {
        return Err(Error::last("GetProcessTimes"));
    }
    let v = |f: &FILETIME| (u64::from(f.dwHighDateTime) << 32) | u64::from(f.dwLowDateTime);
    Ok((v(kernel), v(user)))
}

/// Creation time of `process`: the FILETIME (100 ns since 1601-01-01 UTC) that the process snapshot reports as
/// its CreateTime, so that (PID, CreateTime) names this process and no later one with the same PID.
pub fn creation_time(process: BorrowedHandle<'_>) -> Result<i64> {
    let mut t = [FILETIME::default(); 4];
    let [created, exited, kernel, user] = &mut t;
    // SAFETY: as in `cpu_times`.
    let ok = unsafe { GetProcessTimes(process.as_raw_handle(), created, exited, kernel, user) };
    if ok == 0 {
        return Err(Error::last("GetProcessTimes"));
    }
    let v = (u64::from(created.dwHighDateTime) << 32) | u64::from(created.dwLowDateTime);
    i64::try_from(v).map_err(|_| Error::Malformed {
        api: "GetProcessTimes",
        what: "creation time beyond i64",
    })
}

/// Working set and private bytes (commit charge) of a process.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Memory {
    pub working_set: u64,
    pub private_bytes: u64,
}

pub fn memory(process: BorrowedHandle<'_>) -> Result<Memory> {
    let mut m = PROCESS_MEMORY_COUNTERS_EX {
        cb: size_of::<PROCESS_MEMORY_COUNTERS_EX>() as u32,
        ..Default::default()
    };
    // SAFETY: `m` is a PROCESS_MEMORY_COUNTERS_EX whose `cb` holds its size; the API writes at most `cb` bytes
    // through a pointer derived from a mutable borrow (BC-25); `process` is a live handle.
    let ok = unsafe {
        K32GetProcessMemoryInfo(
            process.as_raw_handle(),
            std::ptr::from_mut(&mut m).cast::<PROCESS_MEMORY_COUNTERS>(),
            m.cb,
        )
    };
    if ok == 0 {
        return Err(Error::last("K32GetProcessMemoryInfo"));
    }
    Ok(Memory {
        working_set: m.WorkingSetSize as u64,
        private_bytes: m.PrivateUsage as u64,
    })
}

/// Open handles of a process.
pub fn handle_count(process: BorrowedHandle<'_>) -> Result<u32> {
    let mut n = 0u32;
    // SAFETY: `process` is a live handle; `n` is a valid out pointer.
    let ok = unsafe { GetProcessHandleCount(process.as_raw_handle(), &mut n) };
    if ok == 0 {
        return Err(Error::last("GetProcessHandleCount"));
    }
    Ok(n)
}

/// A process snapshot handle, freed on drop.
struct Snapshot(HPSS);

impl Drop for Snapshot {
    fn drop(&mut self) {
        let process = pseudo_handle();
        // SAFETY: the snapshot came from a successful PssCaptureSnapshot of the current process and is freed
        // once, with the same process handle.
        unsafe { PssFreeSnapshot(process, self.0) };
    }
}

/// Threads of the current process.
pub fn thread_count() -> Result<u32> {
    let mut snap: HPSS = std::ptr::null_mut();
    let process = pseudo_handle();
    // SAFETY: the pseudo-handle of the current process has every access; PSS_CAPTURE_THREADS captures the
    // thread list only (no thread context, no memory clone); `snap` is a valid out pointer.
    let status = unsafe { PssCaptureSnapshot(process, PSS_CAPTURE_THREADS, 0, &mut snap) };
    if status != 0 {
        return Err(Error::win32("PssCaptureSnapshot", status));
    }
    let snap = Snapshot(snap);
    let mut info = PSS_THREAD_INFORMATION::default();
    // SAFETY: `snap.0` is a live snapshot; `info` is a PSS_THREAD_INFORMATION written through a pointer from a
    // mutable borrow, with its exact size.
    let status = unsafe {
        PssQuerySnapshot(
            snap.0,
            PSS_QUERY_THREAD_INFORMATION,
            std::ptr::from_mut(&mut info).cast(),
            size_of::<PSS_THREAD_INFORMATION>() as u32,
        )
    };
    if status != 0 {
        return Err(Error::win32("PssQuerySnapshot", status));
    }
    Ok(info.ThreadsCaptured)
}

/// The time-stamp counter, the unit of [`cycle_time`] on processors with an invariant TSC.
pub fn tsc() -> u64 {
    // SAFETY: RDTSC has no preconditions on x86-64 (the only target, `.cargo/config.toml`).
    unsafe { core::arch::x86_64::_rdtsc() }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::arithmetic_side_effects)]
mod tests {
    use super::*;

    /// Valid anywhere: every counter of the current process is readable and plausible.
    /// The creation time is the process snapshot's CreateTime of this process.
    #[test]
    fn os_the_creation_time_matches_the_process_snapshot() {
        let created = creation_time(current()).unwrap();
        let mut reader = crate::nt::ProcessReader::new().unwrap();
        let snap = reader.snapshot().unwrap();
        let me = snap
            .iter()
            .map(|p| p.unwrap().info)
            .find(|i| i.pid == u64::from(std::process::id()))
            .expect("this process is in the snapshot");
        assert_eq!(me.create_time, created);
    }

    #[test]
    fn os_the_current_process_reports_its_resources() {
        let p = current();
        let c0 = cycle_time(p).unwrap();
        let mut x = 0u64;
        for i in 0..2_000_000u64 {
            x = x.wrapping_add(i ^ (x >> 3));
        }
        assert_ne!(x, 1);
        assert!(cycle_time(p).unwrap() > c0, "cycles grow while computing");
        let m = memory(p).unwrap();
        assert!(
            m.working_set > 1 << 20 && m.private_bytes > 1 << 20,
            "{m:?}"
        );
        assert!(handle_count(p).unwrap() > 0);
        let threads = thread_count().unwrap();
        assert!((1..10_000).contains(&threads), "{threads}");
        // GetProcessTimes advances in timer ticks (about 15.6 ms): compute until it moves, at most 2 s
        // (BC-41), instead of assuming the few milliseconds above crossed a tick.
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
        let mut spent = 0;
        while spent == 0 && std::time::Instant::now() < deadline {
            for i in 0..1_000_000u64 {
                x = x.wrapping_add(i ^ (x >> 3));
            }
            let (kernel, user) = cpu_times(p).unwrap();
            spent = kernel + user;
        }
        assert_ne!(x, 1);
        assert!(
            spent > 0,
            "process CPU time advances within 2 s of computing"
        );
        assert!(tsc() > 0);
    }

    /// The calling thread's cycles grow with its own work and not with another thread's.
    #[test]
    fn os_the_thread_cycles_count_only_the_calling_thread() {
        let spin = |n: u64| {
            let mut x = 0u64;
            for i in 0..n {
                x = x.wrapping_add(i ^ (x >> 3));
            }
            std::hint::black_box(x)
        };
        let c0 = thread_cycle_time().unwrap();
        spin(2_000_000);
        let c1 = thread_cycle_time().unwrap();
        assert!(c1 > c0, "cycles grow while computing");
        // Another thread computes about 50 times as much; this one only waits for it.
        std::thread::spawn(move || spin(100_000_000))
            .join()
            .unwrap();
        let c2 = thread_cycle_time().unwrap();
        assert!(
            c2 - c1 < 10 * (c1 - c0),
            "own work {} cycles, while the other thread computed {}",
            c1 - c0,
            c2 - c1
        );
    }

    /// A new thread is counted while it lives.
    #[test]
    fn os_thread_count_follows_threads_of_this_process() {
        let before = thread_count().unwrap();
        let (stop, wait) = std::sync::mpsc::channel::<()>();
        let t = std::thread::spawn(move || {
            let _ = wait.recv();
        });
        let during = thread_count().unwrap();
        stop.send(()).unwrap();
        t.join().unwrap();
        assert!(during > before, "{before} then {during}");
    }
}
