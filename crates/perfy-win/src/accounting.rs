//! CPU accounting of a process tree for `perfy run` (advisor.md §7, M7b): the calling process enters a new,
//! unnamed job object without limits, so that every process it starts afterwards (and their descendants,
//! unless a job allows breakaway) is accounted in the job, including those that have exited.
//!
//! Since Windows 8 jobs nest, so a process that already belongs to a job (a terminal, an IDE) can still enter
//! one. The job has no limits and no kill-on-close: closing it leaves the processes running.

#![deny(
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    clippy::unwrap_used
)]

use crate::error::{Error, Result};
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use windows_sys::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, JOBOBJECT_BASIC_ACCOUNTING_INFORMATION,
    JobObjectBasicAccountingInformation, QueryInformationJobObject,
};
use windows_sys::Win32::System::Threading::GetCurrentProcess;

/// A job the calling process is in, for its accounting.
#[derive(Debug)]
pub struct AccountingJob(OwnedHandle);

impl AccountingJob {
    /// Creates the job and puts the calling process in it.
    pub fn enter() -> Result<AccountingJob> {
        // SAFETY: default security, unnamed job (no squatting of a global name).
        let raw = unsafe { CreateJobObjectW(std::ptr::null(), std::ptr::null()) };
        if raw.is_null() {
            return Err(Error::last("CreateJobObjectW"));
        }
        // SAFETY: `raw` is a job handle just created and owned by nobody else.
        let job = AccountingJob(unsafe { OwnedHandle::from_raw_handle(raw) });
        // SAFETY: returns the pseudo-handle of the current process; no preconditions.
        let process = unsafe { GetCurrentProcess() };
        // SAFETY: the job handle is open with all access; the pseudo-handle of the current process is
        // always valid.
        let ok = unsafe { AssignProcessToJobObject(job.0.as_raw_handle(), process) };
        if ok == 0 {
            return Err(Error::last("AssignProcessToJobObject"));
        }
        Ok(job)
    }

    /// User plus kernel time of every process that ran in the job since it was created, in microseconds.
    pub fn cpu_time_us(&self) -> Result<u64> {
        let mut info = JOBOBJECT_BASIC_ACCOUNTING_INFORMATION::default();
        let size = u32::try_from(std::mem::size_of_val(&info)).unwrap_or(0);
        // SAFETY: the job handle is open with JOB_OBJECT_QUERY; `info` is a writable
        // JOBOBJECT_BASIC_ACCOUNTING_INFORMATION of `size` bytes that outlives the call; the returned length
        // is not needed.
        let ok = unsafe {
            QueryInformationJobObject(
                self.0.as_raw_handle(),
                JobObjectBasicAccountingInformation,
                std::ptr::from_mut(&mut info).cast(),
                size,
                std::ptr::null_mut(),
            )
        };
        if ok == 0 {
            return Err(Error::last("QueryInformationJobObject"));
        }
        // Both totals are in 100 ns units and never negative.
        let user = u64::try_from(info.TotalUserTime).unwrap_or(0);
        let kernel = u64::try_from(info.TotalKernelTime).unwrap_or(0);
        Ok(user.saturating_add(kernel) / 10)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The test process enters a job (nextest runs every test in its own process), starts a child and finds
    /// the job's CPU time grown by the child's share: the accounting covers processes that have exited.
    /// Windows charges CPU time per clock tick (about 15.6 ms), so a short child can be charged nothing
    /// (BC-41): children are run until the job's time moves, for at most 5 s of wall time.
    #[test]
    fn os_the_job_accounts_a_child_that_has_exited() {
        let job = AccountingJob::enter().expect("enter a job");
        let before = job.cpu_time_us().expect("accounting");
        let mut after = before;
        let start = std::time::Instant::now();
        while start.elapsed() < std::time::Duration::from_secs(5) {
            let status = std::process::Command::new(r"C:\Windows\System32\cmd.exe")
                .args(["/d", "/c", "for /l %i in (1,1,200000) do @rem"])
                .status()
                .expect("cmd runs");
            assert!(status.success());
            after = job.cpu_time_us().expect("accounting");
            if after > before {
                break;
            }
        }
        assert!(after > before, "{before} -> {after}");
    }
}
