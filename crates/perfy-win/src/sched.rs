//! Scheduling and cost of the current process: above-normal priority for the threads that answer the pipes
//! (the query pool and the pipe servers, sensors.md §14), normal again for a connection beyond its request
//! budget, and the process CPU time, working set and private
//! bytes reported by `Diagnostics` (ipc.md §6.4).

use crate::error::{Error, Result};
use windows_sys::Win32::Foundation::FILETIME;
use windows_sys::Win32::System::ProcessStatus::{
    K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS, PROCESS_MEMORY_COUNTERS_EX,
};
use windows_sys::Win32::System::Threading::{
    GetCurrentProcess, GetCurrentThread, GetProcessTimes, GetThreadPriority, GetThreadTimes,
    SetThreadPriority, THREAD_PRIORITY_ABOVE_NORMAL, THREAD_PRIORITY_BELOW_NORMAL,
    THREAD_PRIORITY_NORMAL,
};

/// `GetThreadPriority`'s failure value (`THREAD_PRIORITY_ERROR_RETURN`, `MAXLONG`).
const PRIORITY_ERROR: i32 = i32::MAX;

/// A thread's priority level relative to its process's priority class.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ThreadPriority {
    BelowNormal,
    Normal,
    AboveNormal,
    /// Any other level (`THREAD_PRIORITY_*` value).
    Other(i32),
}

/// Raises the calling thread to above-normal priority. The scheduler always runs the ready thread of the
/// highest priority, so such a thread runs ahead of every normal-priority thread, for example a stress test's
/// one thread per logical CPU, whereas a below-normal thread then runs only through the starvation boost, about
/// one time slice every 4 s (STRESS-Q, BC-641). Only for threads that wait most of the time and do bounded work.
pub fn above_normal_priority() -> Result<()> {
    // SAFETY: returns the pseudo-handle of the calling thread; no preconditions.
    let thread = unsafe { GetCurrentThread() };
    // SAFETY: the pseudo-handle of the current thread is always valid; the priority is a documented value.
    let ok = unsafe { SetThreadPriority(thread, THREAD_PRIORITY_ABOVE_NORMAL) };
    if ok == 0 {
        return Err(Error::last("SetThreadPriority"));
    }
    Ok(())
}

/// Sets the calling thread back to normal priority (a pipe connection beyond its request budget, T3-F02).
pub fn normal_priority() -> Result<()> {
    // SAFETY: returns the pseudo-handle of the calling thread; no preconditions.
    let thread = unsafe { GetCurrentThread() };
    // SAFETY: the pseudo-handle of the current thread is always valid; the priority is a documented value.
    let ok = unsafe { SetThreadPriority(thread, THREAD_PRIORITY_NORMAL) };
    if ok == 0 {
        return Err(Error::last("SetThreadPriority"));
    }
    Ok(())
}

/// Lowers the calling thread to below-normal priority: background work that may wait behind every normal thread,
/// such as the collector's Advice evaluation (ADVICE-BG), which has its own deadline.
pub fn below_normal_priority() -> Result<()> {
    // SAFETY: returns the pseudo-handle of the calling thread; no preconditions.
    let thread = unsafe { GetCurrentThread() };
    // SAFETY: the pseudo-handle of the current thread is always valid; the priority is a documented value.
    let ok = unsafe { SetThreadPriority(thread, THREAD_PRIORITY_BELOW_NORMAL) };
    if ok == 0 {
        return Err(Error::last("SetThreadPriority"));
    }
    Ok(())
}

/// The calling thread's priority level.
pub fn current_thread_priority() -> Result<ThreadPriority> {
    // SAFETY: returns the pseudo-handle of the calling thread; no preconditions.
    let thread = unsafe { GetCurrentThread() };
    // SAFETY: the pseudo-handle of the current thread is always valid and has THREAD_QUERY_INFORMATION access.
    let level = unsafe { GetThreadPriority(thread) };
    Ok(match level {
        PRIORITY_ERROR => return Err(Error::last("GetThreadPriority")),
        THREAD_PRIORITY_BELOW_NORMAL => ThreadPriority::BelowNormal,
        THREAD_PRIORITY_NORMAL => ThreadPriority::Normal,
        THREAD_PRIORITY_ABOVE_NORMAL => ThreadPriority::AboveNormal,
        other => ThreadPriority::Other(other),
    })
}

fn hundred_ns(t: FILETIME) -> u64 {
    (u64::from(t.dwHighDateTime) << 32) | u64::from(t.dwLowDateTime)
}

/// User plus kernel CPU time of the current process, in microseconds.
pub fn process_cpu_time_us() -> Result<u64> {
    let mut times = [FILETIME::default(); 4];
    let [creation, exit, kernel, user] = &mut times;
    // SAFETY: returns the pseudo-handle of the current process; no preconditions.
    let process = unsafe { GetCurrentProcess() };
    // SAFETY: the pseudo-handle of the current process is always valid; the four out pointers are valid,
    // distinct FILETIME values.
    let ok = unsafe { GetProcessTimes(process, creation, exit, kernel, user) };
    if ok == 0 {
        return Err(Error::last("GetProcessTimes"));
    }
    Ok(hundred_ns(*kernel).saturating_add(hundred_ns(*user)) / 10)
}

/// User plus kernel CPU time of the calling thread, in microseconds: the cost of work done on one thread, which the
/// process time also charges with every other thread's (FLAKY-LOAD, BC-2505: `cargo test` runs many tests in one
/// process).
pub fn thread_cpu_time_us() -> Result<u64> {
    let mut times = [FILETIME::default(); 4];
    let [creation, exit, kernel, user] = &mut times;
    // SAFETY: returns the pseudo-handle of the calling thread; no preconditions.
    let thread = unsafe { GetCurrentThread() };
    // SAFETY: the pseudo-handle of the calling thread is always valid; the four out pointers are valid, distinct
    // FILETIME values.
    let ok = unsafe { GetThreadTimes(thread, creation, exit, kernel, user) };
    if ok == 0 {
        return Err(Error::last("GetThreadTimes"));
    }
    Ok(hundred_ns(*kernel).saturating_add(hundred_ns(*user)) / 10)
}

/// Memory of the current process, in bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProcessMemory {
    pub working_set: u64,
    /// Private committed memory (`PrivateUsage`).
    pub private_bytes: u64,
}

/// Working set and private bytes of the current process (`K32GetProcessMemoryInfo`, kernel32).
pub fn process_memory() -> Result<ProcessMemory> {
    let size = u32::try_from(size_of::<PROCESS_MEMORY_COUNTERS_EX>()).unwrap_or(u32::MAX);
    let mut counters = PROCESS_MEMORY_COUNTERS_EX {
        cb: size,
        ..Default::default()
    };
    // SAFETY: returns the pseudo-handle of the current process; no preconditions.
    let process = unsafe { GetCurrentProcess() };
    // SAFETY: the pseudo-handle is valid; `counters` is a writable PROCESS_MEMORY_COUNTERS_EX whose size is
    // passed as `cb`, which the function accepts in place of the smaller PROCESS_MEMORY_COUNTERS it is declared
    // with (the structure starts with the same fields).
    let ok = unsafe {
        K32GetProcessMemoryInfo(
            process,
            (&raw mut counters).cast::<PROCESS_MEMORY_COUNTERS>(),
            size,
        )
    };
    if ok == 0 {
        return Err(Error::last("K32GetProcessMemoryInfo"));
    }
    Ok(ProcessMemory {
        working_set: u64::try_from(counters.WorkingSetSize).unwrap_or(u64::MAX),
        private_bytes: u64::try_from(counters.PrivateUsage).unwrap_or(u64::MAX),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn os_private_bytes_follow_a_committed_allocation() {
        let before = process_memory().expect("memory");
        assert!(
            before.working_set > 0 && before.private_bytes > 0,
            "{before:?}"
        );
        let block = vec![1u8; 64 << 20];
        let after = process_memory().expect("memory");
        assert!(
            after.private_bytes >= before.private_bytes + (60 << 20),
            "{before:?} -> {after:?}"
        );
        assert!(
            after.working_set >= before.working_set + (60 << 20),
            "{before:?} -> {after:?}"
        );
        drop(block);
    }

    #[test]
    fn os_cpu_time_grows() {
        let before = process_cpu_time_us().expect("times");
        let mut x = 0u64;
        // CPU time advances in timer ticks and only while this thread runs: compute until it moves, at most
        // 2 s of wall time (BC-41), rather than for a fixed 50 ms that a loaded machine may not schedule.
        let start = std::time::Instant::now();
        let mut after = before;
        while after <= before && start.elapsed() < std::time::Duration::from_secs(2) {
            for _ in 0..100_000 {
                x = std::hint::black_box(x.wrapping_add(1));
            }
            after = process_cpu_time_us().expect("times");
        }
        assert!(
            after > before,
            "process CPU time advances within 2 s of computing"
        );
    }

    /// BC-2505: a thread's CPU time holds its own work only: a thread that waits while another computes 50 ms (three
    /// timer ticks or more) gains less than that.
    #[test]
    fn os_a_thread_cpu_time_leaves_out_the_other_threads() {
        let before = thread_cpu_time_us().expect("times");
        let spun = std::thread::spawn(|| {
            let start = thread_cpu_time_us().expect("times");
            let wall = std::time::Instant::now();
            let mut x = 0u64;
            let mut now = start;
            // A hang guard of 30 s: CPU time advances only while this thread runs.
            while now < start + 50_000 && wall.elapsed() < std::time::Duration::from_secs(30) {
                for _ in 0..100_000 {
                    x = std::hint::black_box(x.wrapping_add(1));
                }
                now = thread_cpu_time_us().expect("times");
            }
            now - start
        })
        .join()
        .expect("spinner");
        let waited = thread_cpu_time_us().expect("times") - before;
        assert!(
            spun >= 50_000 && waited < spun,
            "spun {spun} us, waited {waited} us"
        );
    }

    #[test]
    fn os_a_raised_thread_reads_back_above_normal() {
        let levels = std::thread::spawn(|| {
            let before = current_thread_priority().expect("priority");
            above_normal_priority().expect("raise");
            (before, current_thread_priority().expect("priority"))
        })
        .join()
        .expect("thread");
        assert_eq!(
            levels,
            (ThreadPriority::Normal, ThreadPriority::AboveNormal)
        );
    }

    #[test]
    fn os_a_lowered_thread_reads_back_below_normal() {
        let level = std::thread::spawn(|| {
            below_normal_priority().expect("lower");
            current_thread_priority().expect("priority")
        })
        .join()
        .expect("thread");
        assert_eq!(level, ThreadPriority::BelowNormal);
    }

    #[test]
    fn os_a_raised_thread_can_go_back_to_normal() {
        let level = std::thread::spawn(|| {
            above_normal_priority().expect("raise");
            normal_priority().expect("lower");
            current_thread_priority().expect("priority")
        })
        .join()
        .expect("thread");
        assert_eq!(level, ThreadPriority::Normal);
    }
}
