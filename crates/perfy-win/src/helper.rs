//! Helper processes (threat model section 9.6, design section 5): a job object with the helper limits and
//! process creation with the job, the mitigation policies and the child-process policy applied at
//! creation through `STARTUPINFOEXW`, so that the helper never runs a single instruction outside them.
//!
//! Job: `KILL_ON_JOB_CLOSE`, one active process, a per-process memory cap, `DIE_ON_UNHANDLED_EXCEPTION`
//! and a hard CPU-rate cap. Creation: `PROC_THREAD_ATTRIBUTE_JOB_LIST`, `..._MITIGATION_POLICY` (the
//! enabled set of the mitigation matrix, plus the optional ones under test) and
//! `..._CHILD_PROCESS_POLICY` (restricted); no handle is inherited, except the two pipe ends of a piped
//! helper ([`spawn_piped`], `..._HANDLE_LIST`); the environment is exactly the one given; detached from any
//! console (`DETACHED_PROCESS`: a console would start a `conhost.exe`, which the one-process job and the
//! child-process policy refuse, and the helper would fail to start).
//!
//! Piped helpers (ipc.md section 9, M4b): two anonymous pipes with an explicit security descriptor, one for
//! the helper's records (helper to parent) and one for the parent's commands (parent to helper). Only the
//! helper's two ends are inheritable and they are the only entries of the handle list; their values are
//! added to the helper's environment ([`RECORDS_VARIABLE`], [`COMMANDS_VARIABLE`]; the block is built from
//! scratch by the parent), and the helper takes them with [`ChildChannel::from_environment`], which accepts
//! only inheritable pipe handles. The parent closes its copies of the
//! helper's ends right after creation, so its reads end when the helper exits.

#![deny(
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    clippy::unwrap_used
)]

use crate::bytes::wide_z;
use crate::error::{Error, Result};
use crate::sddl::SecurityDescriptor;
use std::ffi::c_void;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::sync::atomic::{AtomicBool, Ordering};
use windows_sys::Win32::Foundation::{
    ERROR_BROKEN_PIPE, ERROR_NO_DATA, ERROR_PIPE_NOT_CONNECTED, GetHandleInformation, GetLastError,
    HANDLE, HANDLE_FLAG_INHERIT, SetHandleInformation,
};
use windows_sys::Win32::Storage::FileSystem::{FILE_TYPE_PIPE, GetFileType, ReadFile, WriteFile};
use windows_sys::Win32::System::JobObjects::{
    CreateJobObjectW, JOB_OBJECT_CPU_RATE_CONTROL_ENABLE, JOB_OBJECT_CPU_RATE_CONTROL_HARD_CAP,
    JOB_OBJECT_LIMIT_ACTIVE_PROCESS, JOB_OBJECT_LIMIT_DIE_ON_UNHANDLED_EXCEPTION,
    JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE, JOB_OBJECT_LIMIT_PROCESS_MEMORY,
    JOBOBJECT_CPU_RATE_CONTROL_INFORMATION, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
    JobObjectCpuRateControlInformation, JobObjectExtendedLimitInformation, SetInformationJobObject,
};
use windows_sys::Win32::System::Pipes::{CreatePipe, PeekNamedPipe};
use windows_sys::Win32::System::Threading::{
    CREATE_UNICODE_ENVIRONMENT, CreateProcessW, DETACHED_PROCESS, DeleteProcThreadAttributeList,
    EXTENDED_STARTUPINFO_PRESENT, GetExitCodeProcess, InitializeProcThreadAttributeList,
    PROC_THREAD_ATTRIBUTE_CHILD_PROCESS_POLICY, PROC_THREAD_ATTRIBUTE_HANDLE_LIST,
    PROC_THREAD_ATTRIBUTE_JOB_LIST, PROC_THREAD_ATTRIBUTE_MITIGATION_POLICY, PROCESS_INFORMATION,
    STARTF_USESTDHANDLES, STARTUPINFOEXW, TerminateProcess, UpdateProcThreadAttribute,
    WaitForSingleObject,
};

/// `PROCESS_CREATION_MITIGATION_POLICY_*_ALWAYS_ON` bits of the first policy word (winbase.h).
pub mod policy {
    pub const HEAP_TERMINATE: u64 = 1 << 12;
    pub const BOTTOM_UP_ASLR: u64 = 1 << 16;
    pub const HIGH_ENTROPY_ASLR: u64 = 1 << 20;
    pub const STRICT_HANDLE_CHECKS: u64 = 1 << 24;
    pub const WIN32K_SYSTEM_CALL_DISABLE: u64 = 1 << 28;
    pub const EXTENSION_POINT_DISABLE: u64 = 1 << 32;
    pub const PROHIBIT_DYNAMIC_CODE: u64 = 1 << 36;
    pub const BLOCK_NON_MICROSOFT_BINARIES: u64 = 1 << 44;
    pub const FONT_DISABLE: u64 = 1 << 48;
    pub const IMAGE_LOAD_NO_REMOTE: u64 = 1 << 52;
    pub const IMAGE_LOAD_NO_LOW_LABEL: u64 = 1 << 56;
    pub const IMAGE_LOAD_PREFER_SYSTEM32: u64 = 1 << 60;
    /// Second policy word: CET user-mode shadow stacks in compatibility mode (`ALWAYS_ON`), not strict.
    pub const CET_USER_SHADOW_STACKS_COMPAT: u64 = 1 << 28;
    /// Second policy word: strict mode, never used (the AMD DLLs are not CET compatible).
    pub const CET_USER_SHADOW_STACKS_STRICT: u64 = 3 << 28;
}

/// `PROCESS_CREATION_CHILD_PROCESS_RESTRICTED`.
const CHILD_PROCESS_RESTRICTED: u32 = 1;
/// Attributes of the creation list: job list, mitigation policy, child-process policy, handle list.
const ATTRIBUTES: u32 = 4;
/// Size of each anonymous pipe's buffer, in bytes (advisory).
const PIPE_BUFFER: u32 = 16 * 1024;
/// Size of the standard-output pipe of [`spawn_with_output`]: its reader reads in batches (the PresentMon child's
/// rows of up to 50 ms, docs/dev/overhead.md §5), so the pipe holds several batches before the child's writes wait.
pub const OUTPUT_PIPE_BUFFER: u32 = 64 * 1024;
/// `WAIT_OBJECT_0` and `WAIT_TIMEOUT`.
const WAIT_OBJECT_0: u32 = 0;
const WAIT_TIMEOUT: u32 = 258;

/// The optional mitigations that M0b.5 tests for compatibility with the SDK (design section 5); the
/// enabled set is always applied.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Optional {
    pub prohibit_dynamic_code: bool,
    pub win32k_disable: bool,
}

/// The two mitigation policy words for a helper: the enabled set of the mitigation matrix, plus the
/// optional ones asked for. Never strict CFG, CET strict mode or block-non-Microsoft.
pub fn mitigation_policy(optional: Optional) -> [u64; 2] {
    let mut first = policy::HEAP_TERMINATE
        | policy::BOTTOM_UP_ASLR
        | policy::HIGH_ENTROPY_ASLR
        | policy::STRICT_HANDLE_CHECKS
        | policy::EXTENSION_POINT_DISABLE
        | policy::FONT_DISABLE
        | policy::IMAGE_LOAD_NO_REMOTE
        | policy::IMAGE_LOAD_NO_LOW_LABEL
        | policy::IMAGE_LOAD_PREFER_SYSTEM32;
    if optional.prohibit_dynamic_code {
        first |= policy::PROHIBIT_DYNAMIC_CODE;
    }
    if optional.win32k_disable {
        first |= policy::WIN32K_SYSTEM_CALL_DISABLE;
    }
    [first, policy::CET_USER_SHADOW_STACKS_COMPAT]
}

/// Limits of a helper job.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct JobLimits {
    /// Committed memory per process, in bytes (256 MiB for the helpers).
    pub process_memory: usize,
    /// Hard CPU-rate cap in percent of the machine (1 to 100).
    pub cpu_percent: u32,
}

impl JobLimits {
    /// The helper job of the design: 256 MiB per process; `cpu_percent` of the machine.
    pub fn helper(cpu_percent: u32) -> Self {
        Self {
            process_memory: 256 << 20,
            cpu_percent,
        }
    }
}

/// A job object with the helper limits; closing it kills every process in it.
#[derive(Debug)]
pub struct Job(OwnedHandle);

impl Job {
    pub fn new(limits: JobLimits) -> Result<Self> {
        if !(1..=100).contains(&limits.cpu_percent) {
            return Err(Error::Unsupported {
                api: "SetInformationJobObject",
                what: "a CPU rate outside 1-100 %",
            });
        }
        // SAFETY: default security, unnamed job (no squatting of a global name).
        let raw = unsafe { CreateJobObjectW(std::ptr::null(), std::ptr::null()) };
        if raw.is_null() {
            return Err(Error::last("CreateJobObjectW"));
        }
        // SAFETY: `raw` is a job handle just created and owned by nobody else.
        let job = Self(unsafe { OwnedHandle::from_raw_handle(raw) });
        let mut info = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        info.BasicLimitInformation.LimitFlags = JOB_LIMIT_FLAGS;
        info.BasicLimitInformation.ActiveProcessLimit = 1;
        info.ProcessMemoryLimit = limits.process_memory;
        let size = u32::try_from(std::mem::size_of_val(&info)).unwrap_or(0);
        // SAFETY: the job handle is open; `info` is a valid JOBOBJECT_EXTENDED_LIMIT_INFORMATION of `size`
        // bytes that outlives the call.
        let ok = unsafe {
            SetInformationJobObject(
                job.0.as_raw_handle(),
                JobObjectExtendedLimitInformation,
                std::ptr::from_ref(&info).cast(),
                size,
            )
        };
        if ok == 0 {
            return Err(Error::last("SetInformationJobObject"));
        }
        let mut rate = JOBOBJECT_CPU_RATE_CONTROL_INFORMATION {
            ControlFlags: JOB_CPU_CONTROL,
            ..Default::default()
        };
        // CpuRate is in 1/100 of a percent.
        rate.Anonymous.CpuRate = limits.cpu_percent.saturating_mul(100);
        let size = u32::try_from(std::mem::size_of_val(&rate)).unwrap_or(0);
        // SAFETY: as above, with a JOBOBJECT_CPU_RATE_CONTROL_INFORMATION.
        let ok = unsafe {
            SetInformationJobObject(
                job.0.as_raw_handle(),
                JobObjectCpuRateControlInformation,
                std::ptr::from_ref(&rate).cast(),
                size,
            )
        };
        if ok == 0 {
            return Err(Error::last("SetInformationJobObject"));
        }
        Ok(job)
    }
}

/// The limits of a job as the kernel holds them ([`Job::limits`]).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct JobLimitsRead {
    /// `JOB_OBJECT_LIMIT_*` flags.
    pub flags: u32,
    pub active_processes: u32,
    /// Committed memory per process, bytes.
    pub process_memory: usize,
    /// `JOB_OBJECT_CPU_RATE_CONTROL_*` flags.
    pub cpu_control: u32,
    /// CPU rate in 1/100 of a percent of the machine.
    pub cpu_rate: u32,
}

/// The `JOB_OBJECT_LIMIT_*` flags every job of [`Job::new`] sets: kill on close, the active-process limit,
/// the per-process memory limit, die on unhandled exception.
pub const JOB_LIMIT_FLAGS: u32 = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE
    | JOB_OBJECT_LIMIT_ACTIVE_PROCESS
    | JOB_OBJECT_LIMIT_PROCESS_MEMORY
    | JOB_OBJECT_LIMIT_DIE_ON_UNHANDLED_EXCEPTION;
/// The CPU-rate control flags of [`Job::new`]: enabled, hard cap.
pub const JOB_CPU_CONTROL: u32 =
    JOB_OBJECT_CPU_RATE_CONTROL_ENABLE | JOB_OBJECT_CPU_RATE_CONTROL_HARD_CAP;

/// Resource use of a job's processes, from its accounting and extended limit information.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct JobUsage {
    /// User plus kernel time of every process that ran in the job, in 100 ns units, charged by Windows in whole
    /// clock ticks (15.625 ms): for short intervals of a light process use [`Helper::cycle_time`].
    pub cpu_100ns: u64,
    /// Processes started in the job so far.
    pub processes: u32,
    /// Peak committed memory of any one process of the job, in bytes.
    pub peak_process_memory: usize,
}

impl Job {
    /// What the job's processes used so far (the job outlives their exit).
    pub fn usage(&self) -> Result<JobUsage> {
        use windows_sys::Win32::System::JobObjects::{
            JOBOBJECT_BASIC_ACCOUNTING_INFORMATION, JobObjectBasicAccountingInformation,
            QueryInformationJobObject,
        };
        let mut acct = JOBOBJECT_BASIC_ACCOUNTING_INFORMATION::default();
        let size = u32::try_from(std::mem::size_of_val(&acct)).unwrap_or(0);
        // SAFETY: the job handle is open with JOB_OBJECT_QUERY (creator rights); `acct` is a writable
        // JOBOBJECT_BASIC_ACCOUNTING_INFORMATION of `size` bytes; the returned length is not needed.
        let ok = unsafe {
            QueryInformationJobObject(
                self.0.as_raw_handle(),
                JobObjectBasicAccountingInformation,
                std::ptr::from_mut(&mut acct).cast(),
                size,
                std::ptr::null_mut(),
            )
        };
        if ok == 0 {
            return Err(Error::last("QueryInformationJobObject"));
        }
        let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        let size = u32::try_from(std::mem::size_of_val(&limits)).unwrap_or(0);
        // SAFETY: as above, with a writable JOBOBJECT_EXTENDED_LIMIT_INFORMATION.
        let ok = unsafe {
            QueryInformationJobObject(
                self.0.as_raw_handle(),
                JobObjectExtendedLimitInformation,
                std::ptr::from_mut(&mut limits).cast(),
                size,
                std::ptr::null_mut(),
            )
        };
        if ok == 0 {
            return Err(Error::last("QueryInformationJobObject"));
        }
        let user = u64::try_from(acct.TotalUserTime).unwrap_or(0);
        let kernel = u64::try_from(acct.TotalKernelTime).unwrap_or(0);
        Ok(JobUsage {
            cpu_100ns: user.saturating_add(kernel),
            processes: acct.TotalProcesses,
            peak_process_memory: limits.PeakProcessMemoryUsed,
        })
    }

    /// The limits the job holds, read back from the kernel (SG4-F16: tests compare them with [`JobLimits`]).
    pub fn limits(&self) -> Result<JobLimitsRead> {
        use windows_sys::Win32::System::JobObjects::QueryInformationJobObject;
        let mut info = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        let size = u32::try_from(std::mem::size_of_val(&info)).unwrap_or(0);
        // SAFETY: the job handle is open with JOB_OBJECT_QUERY (creator rights); `info` is a writable
        // JOBOBJECT_EXTENDED_LIMIT_INFORMATION of `size` bytes; the returned length is not needed.
        let ok = unsafe {
            QueryInformationJobObject(
                self.0.as_raw_handle(),
                JobObjectExtendedLimitInformation,
                std::ptr::from_mut(&mut info).cast(),
                size,
                std::ptr::null_mut(),
            )
        };
        if ok == 0 {
            return Err(Error::last("QueryInformationJobObject"));
        }
        let mut rate = JOBOBJECT_CPU_RATE_CONTROL_INFORMATION::default();
        let size = u32::try_from(std::mem::size_of_val(&rate)).unwrap_or(0);
        // SAFETY: as above, with a writable JOBOBJECT_CPU_RATE_CONTROL_INFORMATION.
        let ok = unsafe {
            QueryInformationJobObject(
                self.0.as_raw_handle(),
                JobObjectCpuRateControlInformation,
                std::ptr::from_mut(&mut rate).cast(),
                size,
                std::ptr::null_mut(),
            )
        };
        if ok == 0 {
            return Err(Error::last("QueryInformationJobObject"));
        }
        // SAFETY: `CpuRate` is the member the job uses without JOB_OBJECT_CPU_RATE_CONTROL_WEIGHT_BASED or
        // MIN_MAX_RATE; every member of the union is a plain integer, so reading it is defined in any case.
        let cpu_rate = unsafe { rate.Anonymous.CpuRate };
        Ok(JobLimitsRead {
            flags: info.BasicLimitInformation.LimitFlags,
            active_processes: info.BasicLimitInformation.ActiveProcessLimit,
            process_memory: info.ProcessMemoryLimit,
            cpu_control: rate.ControlFlags,
            cpu_rate,
        })
    }

    /// Ends every process of the job with `code` (the job stays usable for [`Job::usage`]).
    pub fn terminate(&self, code: u32) -> Result<()> {
        use windows_sys::Win32::System::JobObjects::TerminateJobObject;
        // SAFETY: the job handle is open with JOB_OBJECT_TERMINATE (creator rights).
        let ok = unsafe { TerminateJobObject(self.0.as_raw_handle(), code) };
        if ok == 0 {
            return Err(Error::last("TerminateJobObject"));
        }
        Ok(())
    }
}

/// A running helper process.
#[derive(Debug)]
pub struct Helper {
    process: OwnedHandle,
    pub pid: u32,
}

/// Quotes one command-line element; refuses what could end a quoted element or start another.
pub fn quote(arg: &str) -> Result<String> {
    if arg.is_empty()
        || arg.contains('"')
        || arg.ends_with('\\')
        || arg.chars().any(char::is_control)
    {
        return Err(Error::Unsupported {
            api: "CreateProcessW",
            what: "an empty argument, a quote, a control character or a trailing backslash",
        });
    }
    Ok(if arg.contains(' ') || arg.contains('\t') {
        format!("\"{arg}\"")
    } else {
        arg.to_owned()
    })
}

/// The `CREATE_UNICODE_ENVIRONMENT` block of `vars`, sorted by name as Windows expects.
pub fn environment_block(vars: &[(&str, &str)]) -> Vec<u16> {
    let mut sorted: Vec<(&str, &str)> = vars.to_vec();
    sorted.sort_by_key(|(k, _)| k.to_ascii_uppercase());
    let mut block = Vec::new();
    for (k, v) in sorted {
        block.extend(format!("{k}={v}").encode_utf16());
        block.push(0);
    }
    if block.is_empty() {
        block.push(0);
    }
    block.push(0);
    block
}

/// Creates `exe` (absolute path, also passed as `lpApplicationName`, so no search happens) with `args`,
/// working folder `cwd` and exactly the environment `env`, inside `job`, with the mitigation `policy`
/// words and the restricted child-process policy applied at creation.
pub fn spawn(
    exe: &str,
    args: &[&str],
    cwd: &str,
    env: &[(&str, &str)],
    job: &Job,
    policy: [u64; 2],
) -> Result<Helper> {
    spawn_in(exe, args, cwd, env, Some(job), policy)
}

/// [`spawn`] with the job optional: with `None` the process is created outside any job of ours (it still
/// belongs to every job the calling process is in, unless that job allows breakaway). Only the M0b.5c
/// workstation diagnostic creates processes without a job; every vendor helper uses [`spawn`].
pub fn spawn_in(
    exe: &str,
    args: &[&str],
    cwd: &str,
    env: &[(&str, &str)],
    job: Option<&Job>,
    policy: [u64; 2],
) -> Result<Helper> {
    spawn_inner(exe, args, cwd, env, job, policy, &[], None)
}

/// The creation shared by [`spawn_in`], [`spawn_piped`] and [`spawn_with_output`]: `inherit` lists the only
/// handles the process inherits (`PROC_THREAD_ATTRIBUTE_HANDLE_LIST`; each must be inheritable); empty, nothing
/// is inherited. `std` (input, output, error) sets the standard handles (`STARTF_USESTDHANDLES`); each non-null
/// one must be in `inherit`.
#[allow(clippy::too_many_arguments)]
fn spawn_inner(
    exe: &str,
    args: &[&str],
    cwd: &str,
    env: &[(&str, &str)],
    job: Option<&Job>,
    policy: [u64; 2],
    inherit: &[HANDLE],
    std: Option<[HANDLE; 3]>,
) -> Result<Helper> {
    if let Some(handles) = std
        && handles.iter().any(|h| !h.is_null() && !inherit.contains(h))
    {
        return Err(Error::Unsupported {
            api: "CreateProcessW",
            what: "a standard handle outside the handle list",
        });
    }
    let mut line = quote(exe)?;
    for a in args {
        line.push(' ');
        line.push_str(&quote(a)?);
    }
    let mut line_w = wide_z(&line);
    let exe_w = wide_z(exe);
    let cwd_w = wide_z(cwd);
    let env_w = environment_block(env);

    let mut size = 0usize;
    // SAFETY: a null list with a size pointer asks for the required size (the call fails by design).
    unsafe { InitializeProcThreadAttributeList(std::ptr::null_mut(), ATTRIBUTES, 0, &mut size) };
    if size == 0 || size > 4096 {
        return Err(Error::last("InitializeProcThreadAttributeList"));
    }
    let mut list_buf = vec![0u64; size.div_ceil(8)];
    let list = list_buf.as_mut_ptr().cast::<c_void>();
    // SAFETY: `list` points to `size` writable, 8-byte aligned bytes; ATTRIBUTES attributes.
    let ok = unsafe { InitializeProcThreadAttributeList(list, ATTRIBUTES, 0, &mut size) };
    if ok == 0 {
        return Err(Error::last("InitializeProcThreadAttributeList"));
    }
    let jobs = job.map(|j| [j.0.as_raw_handle()]);
    let child_policy = CHILD_PROCESS_RESTRICTED;
    let mut attrs: Vec<(u32, *const c_void, usize)> = vec![
        (
            PROC_THREAD_ATTRIBUTE_MITIGATION_POLICY,
            policy.as_ptr().cast(),
            std::mem::size_of_val(&policy),
        ),
        (
            PROC_THREAD_ATTRIBUTE_CHILD_PROCESS_POLICY,
            std::ptr::from_ref(&child_policy).cast(),
            std::mem::size_of_val(&child_policy),
        ),
    ];
    if let Some(jobs) = jobs.as_ref() {
        attrs.insert(
            0,
            (
                PROC_THREAD_ATTRIBUTE_JOB_LIST,
                jobs.as_ptr().cast(),
                std::mem::size_of_val(jobs),
            ),
        );
    }
    if !inherit.is_empty() {
        attrs.push((
            PROC_THREAD_ATTRIBUTE_HANDLE_LIST,
            inherit.as_ptr().cast(),
            std::mem::size_of_val(inherit),
        ));
    }
    let result = (|| {
        for &(attr, value, len) in &attrs {
            // SAFETY: the list was initialised for ATTRIBUTES attributes (at most that many are set);
            // `value` points to `len` bytes that outlive the CreateProcessW call below (they live in this
            // function's frame or in the caller's `inherit`).
            let ok = unsafe {
                UpdateProcThreadAttribute(
                    list,
                    0,
                    attr as usize,
                    value,
                    len,
                    std::ptr::null_mut(),
                    std::ptr::null(),
                )
            };
            if ok == 0 {
                return Err(Error::last("UpdateProcThreadAttribute"));
            }
        }
        let mut si = STARTUPINFOEXW::default();
        si.StartupInfo.cb = u32::try_from(std::mem::size_of::<STARTUPINFOEXW>()).unwrap_or(0);
        si.lpAttributeList = list;
        if let Some([input, output, error]) = std {
            si.StartupInfo.dwFlags = STARTF_USESTDHANDLES;
            si.StartupInfo.hStdInput = input;
            si.StartupInfo.hStdOutput = output;
            si.StartupInfo.hStdError = error;
        }
        let mut pi = PROCESS_INFORMATION::default();
        // SAFETY: every string is NUL-terminated and outlives the call; the command line buffer is
        // writable as required; handles are inherited only with a handle list, which limits inheritance to
        // its entries; the environment block is a valid Unicode block; `si` is a STARTUPINFOEXW whose
        // attribute list was initialised above.
        let ok = unsafe {
            CreateProcessW(
                exe_w.as_ptr(),
                line_w.as_mut_ptr(),
                std::ptr::null(),
                std::ptr::null(),
                i32::from(!inherit.is_empty()),
                EXTENDED_STARTUPINFO_PRESENT | CREATE_UNICODE_ENVIRONMENT | DETACHED_PROCESS,
                env_w.as_ptr().cast(),
                cwd_w.as_ptr(),
                std::ptr::from_ref(&si.StartupInfo),
                &mut pi,
            )
        };
        if ok == 0 {
            return Err(Error::last("CreateProcessW"));
        }
        // SAFETY: both handles were just returned by CreateProcessW and are owned here.
        let process = unsafe { OwnedHandle::from_raw_handle(pi.hProcess) };
        // SAFETY: as above; the thread handle is not needed.
        drop(unsafe { OwnedHandle::from_raw_handle(pi.hThread) });
        Ok(Helper {
            process,
            pid: pi.dwProcessId,
        })
    })();
    // SAFETY: the list was initialised above and is deleted once, after CreateProcessW returned.
    unsafe { DeleteProcThreadAttributeList(list) };
    result
}

impl Helper {
    /// CPU cycles used by the helper's threads so far (`QueryProcessCycleTime`, time-stamp-counter units), also
    /// after it exited, while this handle is open. Unlike the user and kernel times of the process or its job,
    /// which Windows charges in whole clock ticks (15.625 ms), cycles count every instruction: a helper that
    /// uses a few milliseconds per second shows it every second.
    pub fn cycle_time(&self) -> Result<u64> {
        use std::os::windows::io::AsHandle;
        crate::selfproc::cycle_time(self.process.as_handle())
    }

    /// Waits at most `timeout_ms` for the helper to exit: `Some(exit code)`, or `None` on timeout.
    pub fn wait(&self, timeout_ms: u32) -> Result<Option<u32>> {
        // SAFETY: the process handle is open (SYNCHRONIZE is part of the creation rights).
        let w = unsafe { WaitForSingleObject(self.process.as_raw_handle(), timeout_ms) };
        match w {
            WAIT_OBJECT_0 => {
                let mut code = 0u32;
                // SAFETY: the process handle is open with PROCESS_QUERY_INFORMATION; `code` is valid.
                let ok = unsafe { GetExitCodeProcess(self.process.as_raw_handle(), &mut code) };
                if ok == 0 {
                    return Err(Error::last("GetExitCodeProcess"));
                }
                Ok(Some(code))
            }
            WAIT_TIMEOUT => Ok(None),
            _ => Err(Error::last("WaitForSingleObject")),
        }
    }

    /// Terminates the helper with `code`.
    pub fn kill(&self, code: u32) -> Result<()> {
        // SAFETY: the process handle is open with PROCESS_TERMINATE.
        let ok = unsafe { TerminateProcess(self.process.as_raw_handle(), code) };
        if ok == 0 {
            return Err(Error::last("TerminateProcess"));
        }
        Ok(())
    }
}

/// Creates one anonymous pipe whose two ends are inheritable, with the descriptor `sd`: (read, write).
fn inheritable_pipe(sd: &mut SecurityDescriptor, size: u32) -> Result<(OwnedHandle, OwnedHandle)> {
    let mut attributes = sd.attributes();
    attributes.bInheritHandle = 1;
    let mut read: HANDLE = std::ptr::null_mut();
    let mut write: HANDLE = std::ptr::null_mut();
    // SAFETY: `read` and `write` are valid out pointers; `attributes` points to a descriptor borrowed through
    // `sd` for the whole call.
    let ok = unsafe { CreatePipe(&mut read, &mut write, &attributes, size) };
    if ok == 0 {
        return Err(Error::last("CreatePipe"));
    }
    // SAFETY: the handle was just returned by CreatePipe and is owned by nobody else.
    let read = unsafe { OwnedHandle::from_raw_handle(read) };
    // SAFETY: as above.
    let write = unsafe { OwnedHandle::from_raw_handle(write) };
    Ok((read, write))
}

/// Clears the inherit flag of a handle the parent keeps.
fn not_inheritable(handle: &OwnedHandle) -> Result<()> {
    // SAFETY: the handle is open (owned by the caller) for the call.
    let ok = unsafe { SetHandleInformation(handle.as_raw_handle(), HANDLE_FLAG_INHERIT, 0) };
    if ok == 0 {
        return Err(Error::last("SetHandleInformation"));
    }
    Ok(())
}

/// The text form of a handle value passed on a helper's command line.
fn handle_text(handle: &OwnedHandle) -> String {
    (handle.as_raw_handle() as usize).to_string()
}

/// The environment variable that names the helper's record handle (decimal handle value).
pub const RECORDS_VARIABLE: &str = "PERFY_RECORDS_HANDLE";
/// The environment variable that names the helper's command handle (decimal handle value).
pub const COMMANDS_VARIABLE: &str = "PERFY_COMMANDS_HANDLE";

/// Like [`spawn`], with two anonymous pipes created with the descriptor `pipe_sddl` (ipc.md section 9): the
/// helper writes records into one and reads commands from the other. Their handle values are added to `env`
/// as [`RECORDS_VARIABLE`] and [`COMMANDS_VARIABLE`]; only those two ends are inherited. Returns the helper
/// and the parent's ends.
pub fn spawn_piped(
    exe: &str,
    args: &[&str],
    cwd: &str,
    env: &[(&str, &str)],
    job: &Job,
    policy: [u64; 2],
    pipe_sddl: &str,
) -> Result<(Helper, ParentChannel)> {
    let mut sd = SecurityDescriptor::from_sddl(pipe_sddl)?;
    let (records_read, records_write) = inheritable_pipe(&mut sd, PIPE_BUFFER)?;
    let (commands_read, commands_write) = inheritable_pipe(&mut sd, PIPE_BUFFER)?;
    not_inheritable(&records_read)?;
    not_inheritable(&commands_write)?;
    let records = handle_text(&records_write);
    let commands = handle_text(&commands_read);
    if env.iter().any(|(k, _)| {
        k.eq_ignore_ascii_case(RECORDS_VARIABLE) || k.eq_ignore_ascii_case(COMMANDS_VARIABLE)
    }) {
        return Err(Error::Unsupported {
            api: "CreateProcessW",
            what: "a caller-provided channel handle variable",
        });
    }
    let mut all: Vec<(&str, &str)> = env.to_vec();
    all.extend([
        (RECORDS_VARIABLE, records.as_str()),
        (COMMANDS_VARIABLE, commands.as_str()),
    ]);
    let inherit = [records_write.as_raw_handle(), commands_read.as_raw_handle()];
    let helper = spawn_inner(exe, args, cwd, &all, Some(job), policy, &inherit, None)?;
    // The helper's ends are closed here: the parent's reads end when the helper exits.
    drop(records_write);
    drop(commands_read);
    Ok((
        helper,
        ParentChannel {
            records: RecordReader(records_read),
            commands: CommandWriter(commands_write),
        },
    ))
}

/// Like [`spawn`], with the child's standard output and standard error redirected into two anonymous pipes
/// created with the descriptor `pipe_sddl` (a console tool such as PresentMon writing CSV rows to its output).
/// The child's standard input is null. Only the two write ends are inherited (the handle list); the parent
/// closes its copies right after creation, so its reads end when the child exits. Returns the child and the
/// parent's read ends: (output, error).
pub fn spawn_with_output(
    exe: &str,
    args: &[&str],
    cwd: &str,
    env: &[(&str, &str)],
    job: &Job,
    policy: [u64; 2],
    pipe_sddl: &str,
) -> Result<(Helper, PipeReader, PipeReader)> {
    let mut sd = SecurityDescriptor::from_sddl(pipe_sddl)?;
    let (out_read, out_write) = inheritable_pipe(&mut sd, OUTPUT_PIPE_BUFFER)?;
    let (err_read, err_write) = inheritable_pipe(&mut sd, PIPE_BUFFER)?;
    not_inheritable(&out_read)?;
    not_inheritable(&err_read)?;
    let inherit = [out_write.as_raw_handle(), err_write.as_raw_handle()];
    let std = [
        std::ptr::null_mut(),
        out_write.as_raw_handle(),
        err_write.as_raw_handle(),
    ];
    let helper = spawn_inner(exe, args, cwd, env, Some(job), policy, &inherit, Some(std))?;
    drop(out_write);
    drop(err_write);
    Ok((helper, PipeReader(out_read), PipeReader(err_read)))
}

/// The parent's read end of a child's output pipe ([`spawn_with_output`]); blocking reads, one reader thread.
#[derive(Debug)]
pub struct PipeReader(OwnedHandle);

impl PipeReader {
    /// Reads what is available, at most `buf.len()` bytes, blocking until at least one byte arrived:
    /// `Ok(0)` once the writer closed its end (the child exited).
    pub fn read(&mut self, buf: &mut [u8]) -> Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        let len = u32::try_from(buf.len()).unwrap_or(u32::MAX);
        let mut n = 0u32;
        // SAFETY: the handle is open for the call; `buf` holds `len` writable bytes; `n` is a valid out pointer;
        // no OVERLAPPED (synchronous pipe).
        let ok = unsafe {
            ReadFile(
                self.0.as_raw_handle(),
                buf.as_mut_ptr(),
                len,
                &mut n,
                std::ptr::null_mut(),
            )
        };
        if ok == 0 {
            // SAFETY: reads the calling thread's last-error value; no preconditions.
            let code = unsafe { GetLastError() };
            if is_closed(code) {
                return Ok(0);
            }
            return Err(Error::win32("ReadFile", code));
        }
        Ok(usize::try_from(n).unwrap_or(0))
    }
}

/// The parent's ends of a piped helper's channel.
#[derive(Debug)]
pub struct ParentChannel {
    pub records: RecordReader,
    pub commands: CommandWriter,
}

/// Reads the helper's records (blocking; one reader thread per helper).
#[derive(Debug)]
pub struct RecordReader(OwnedHandle);

/// Writes commands to the helper.
#[derive(Debug)]
pub struct CommandWriter(OwnedHandle);

/// True for the codes an anonymous pipe gives once the other end is closed.
fn is_closed(code: u32) -> bool {
    matches!(
        code,
        ERROR_BROKEN_PIPE | ERROR_NO_DATA | ERROR_PIPE_NOT_CONNECTED
    )
}

/// Writes all of `bytes` to a synchronous pipe handle.
fn write_all_to(handle: &OwnedHandle, bytes: &[u8]) -> Result<()> {
    let mut done = 0usize;
    while let Some(rest) = bytes.get(done..).filter(|r| !r.is_empty()) {
        let len = u32::try_from(rest.len()).unwrap_or(u32::MAX);
        let mut n = 0u32;
        // SAFETY: the handle is open for the call; `rest` holds `len` readable bytes; `n` is a valid out
        // pointer; no OVERLAPPED (synchronous pipe).
        let ok = unsafe {
            WriteFile(
                handle.as_raw_handle(),
                rest.as_ptr(),
                len,
                &mut n,
                std::ptr::null_mut(),
            )
        };
        if ok == 0 {
            return Err(Error::last("WriteFile"));
        }
        if n == 0 {
            return Err(Error::Malformed {
                api: "WriteFile",
                what: "no byte written",
            });
        }
        done = done.saturating_add(usize::try_from(n).unwrap_or(usize::MAX));
    }
    Ok(())
}

/// Reads exactly `buf.len()` bytes from a synchronous pipe handle: `Ok(true)` when they arrived, `Ok(false)`
/// when the writer closed the pipe before the first byte; a pipe closed inside the record is malformed.
fn read_exact_from(handle: &OwnedHandle, buf: &mut [u8]) -> Result<bool> {
    let mut done = 0usize;
    while done < buf.len() {
        let Some(rest) = buf.get_mut(done..) else {
            break;
        };
        let len = u32::try_from(rest.len()).unwrap_or(u32::MAX);
        let mut n = 0u32;
        // SAFETY: the handle is open for the call; `rest` holds `len` writable bytes; `n` is a valid out
        // pointer; no OVERLAPPED (synchronous pipe).
        let ok = unsafe {
            ReadFile(
                handle.as_raw_handle(),
                rest.as_mut_ptr(),
                len,
                &mut n,
                std::ptr::null_mut(),
            )
        };
        if ok == 0 {
            // SAFETY: reads the calling thread's last-error value; no preconditions.
            let code = unsafe { GetLastError() };
            if is_closed(code) && done == 0 {
                return Ok(false);
            }
            if is_closed(code) {
                return Err(Error::Malformed {
                    api: "ReadFile",
                    what: "the pipe closed inside a record",
                });
            }
            return Err(Error::win32("ReadFile", code));
        }
        if n == 0 && done == 0 {
            return Ok(false);
        }
        done = done.saturating_add(usize::try_from(n).unwrap_or(usize::MAX));
    }
    Ok(true)
}

impl RecordReader {
    /// Blocks until `buf` is filled (`true`) or the helper closed its end (`false`).
    pub fn read_exact(&mut self, buf: &mut [u8]) -> Result<bool> {
        read_exact_from(&self.0, buf)
    }
}

impl CommandWriter {
    /// Writes one command; fails once the helper is gone.
    pub fn write_all(&mut self, bytes: &[u8]) -> Result<()> {
        write_all_to(&self.0, bytes)
    }
}

/// What [`ChildChannel::poll_command`] found.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Poll {
    /// A whole command was read into the buffer.
    Command,
    /// Fewer bytes than a command are waiting.
    Empty,
    /// The parent closed its end.
    Closed,
}

/// Set once the inherited channel has been taken, so that its handle values are owned once.
static CHANNEL_TAKEN: AtomicBool = AtomicBool::new(false);

/// The helper's ends of its channel (records out, commands in).
#[derive(Debug)]
pub struct ChildChannel {
    records: OwnedHandle,
    commands: OwnedHandle,
}

/// Parses an inherited handle value and checks that it names an open, inheritable pipe handle of this process
/// (an inherited handle keeps `HANDLE_FLAG_INHERIT`; a handle the process opened itself does not, unless it asked
/// for it, SG3B-F10).
fn inherited_pipe(text: &str) -> Result<HANDLE> {
    let malformed = Error::Malformed {
        api: "GetFileType",
        what: "not an inherited pipe handle",
    };
    if text.is_empty() || text.len() > 20 || !text.bytes().all(|b| b.is_ascii_digit()) {
        return Err(malformed);
    }
    let value: usize = text.parse().map_err(|_| malformed.clone())?;
    if value == 0 || value & 3 != 0 {
        return Err(malformed);
    }
    let handle = value as HANDLE;
    let mut flags = 0u32;
    // SAFETY: GetHandleInformation only reads the handle table; an invalid value fails cleanly.
    if unsafe { GetHandleInformation(handle, &mut flags) } == 0 {
        return Err(Error::last("GetHandleInformation"));
    }
    if flags & HANDLE_FLAG_INHERIT == 0 {
        return Err(malformed);
    }
    // SAFETY: the handle is open (checked above); GetFileType only queries it.
    if unsafe { GetFileType(handle) } != FILE_TYPE_PIPE {
        return Err(malformed);
    }
    Ok(handle)
}

impl ChildChannel {
    /// [`ChildChannel::from_values`] with the values of [`RECORDS_VARIABLE`] and [`COMMANDS_VARIABLE`].
    pub fn from_environment() -> Result<ChildChannel> {
        let missing = Error::Unsupported {
            api: "GetEnvironmentVariableW",
            what: "a helper started without its channel",
        };
        let records = std::env::var(RECORDS_VARIABLE).map_err(|_| missing.clone())?;
        let commands = std::env::var(COMMANDS_VARIABLE).map_err(|_| missing)?;
        ChildChannel::from_values(&records, &commands)
    }

    /// Takes the inherited ends named by the two handle values. Each must be an open, inheritable pipe handle of
    /// this process; the channel can be taken once per process (the handles are then owned and closed by it).
    /// Precondition: called first thing in the helper's `main`, before any other code of the process opens a
    /// handle, so that nothing else owns these values.
    /// Under the strict handle checks of the helper mitigation set, a value that is not an open handle ends
    /// the process with STATUS_INVALID_HANDLE before this returns (fail closed).
    pub fn from_values(records: &str, commands: &str) -> Result<ChildChannel> {
        let r = inherited_pipe(records)?;
        let c = inherited_pipe(commands)?;
        if r == c {
            return Err(Error::Malformed {
                api: "GetFileType",
                what: "the same handle for records and commands",
            });
        }
        if CHANNEL_TAKEN.swap(true, Ordering::SeqCst) {
            return Err(Error::Unsupported {
                api: "GetFileType",
                what: "a second channel from the inherited handles",
            });
        }
        // SAFETY: the value names an open, inheritable pipe handle of this process (checked). Nothing else owns
        // it: the parent built this process's environment from scratch and listed only these two handles for
        // inheritance, this is called first thing in the helper's `main` (the precondition above, before any
        // other code could open and own a handle), and the flag above makes this the only taker in the process.
        let records = unsafe { OwnedHandle::from_raw_handle(r) };
        // SAFETY: as above, for the other (distinct) handle.
        let commands = unsafe { OwnedHandle::from_raw_handle(c) };
        Ok(ChildChannel { records, commands })
    }

    /// Writes one record (blocks while the parent's buffer is full).
    pub fn send(&mut self, bytes: &[u8]) -> Result<()> {
        write_all_to(&self.records, bytes)
    }

    /// Reads one command of `buf.len()` bytes if a whole one is waiting; never blocks.
    pub fn poll_command(&mut self, buf: &mut [u8]) -> Result<Poll> {
        let mut available = 0u32;
        // SAFETY: the handle is open; no buffer is read (null, size 0); `available` is a valid out pointer.
        let ok = unsafe {
            PeekNamedPipe(
                self.commands.as_raw_handle(),
                std::ptr::null_mut(),
                0,
                std::ptr::null_mut(),
                &mut available,
                std::ptr::null_mut(),
            )
        };
        if ok == 0 {
            // SAFETY: reads the calling thread's last-error value; no preconditions.
            let code = unsafe { GetLastError() };
            if is_closed(code) {
                return Ok(Poll::Closed);
            }
            return Err(Error::win32("PeekNamedPipe", code));
        }
        if usize::try_from(available).unwrap_or(0) < buf.len() {
            return Ok(Poll::Empty);
        }
        match read_exact_from(&self.commands, buf)? {
            true => Ok(Poll::Command),
            false => Ok(Poll::Closed),
        }
    }
}

/// The job membership of the calling process (M0b.5c diagnostic record).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct JobMembership {
    /// `IsProcessInJob(self, NULL)`: the process is in at least one job.
    pub in_job: bool,
    /// `LimitFlags` and `ActiveProcessLimit` of the job's basic limits as this process sees them (the
    /// innermost job), when it is in one.
    pub limits: Option<(u32, u32)>,
}

/// Reads the job membership of the calling process.
pub fn job_membership() -> Result<JobMembership> {
    use windows_sys::Win32::System::JobObjects::{
        IsProcessInJob, JOBOBJECT_BASIC_LIMIT_INFORMATION, JobObjectBasicLimitInformation,
        QueryInformationJobObject,
    };
    use windows_sys::Win32::System::Threading::GetCurrentProcess;
    let mut in_job = 0;
    // SAFETY: GetCurrentProcess has no preconditions and returns a constant pseudo-handle.
    let process = unsafe { GetCurrentProcess() };
    // SAFETY: `process` is the current process pseudo-handle; a null job handle means "any job"; `in_job`
    // is a valid out pointer.
    let ok = unsafe { IsProcessInJob(process, std::ptr::null_mut(), &mut in_job) };
    if ok == 0 {
        return Err(Error::last("IsProcessInJob"));
    }
    if in_job == 0 {
        return Ok(JobMembership {
            in_job: false,
            limits: None,
        });
    }
    let mut info = JOBOBJECT_BASIC_LIMIT_INFORMATION::default();
    let size = u32::try_from(std::mem::size_of_val(&info)).unwrap_or(0);
    // SAFETY: a null job handle queries the job of the calling process; `info` is writable for `size`
    // bytes; no return length is requested.
    let ok = unsafe {
        QueryInformationJobObject(
            std::ptr::null_mut(),
            JobObjectBasicLimitInformation,
            std::ptr::from_mut(&mut info).cast(),
            size,
            std::ptr::null_mut(),
        )
    };
    if ok == 0 {
        return Err(Error::last("QueryInformationJobObject"));
    }
    Ok(JobMembership {
        in_job: true,
        limits: Some((info.LimitFlags, info.ActiveProcessLimit)),
    })
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::indexing_slicing)]
mod tests {
    use super::*;

    fn cmd() -> String {
        format!(
            "{}\\System32\\cmd.exe",
            std::env::var("SystemRoot").unwrap()
        )
    }

    fn system32() -> String {
        format!("{}\\System32", std::env::var("SystemRoot").unwrap())
    }

    #[test]
    fn the_enabled_set_never_holds_the_forbidden_mitigations() {
        let base = mitigation_policy(Optional::default());
        assert_eq!(base[0] & policy::PROHIBIT_DYNAMIC_CODE, 0);
        assert_eq!(base[0] & policy::WIN32K_SYSTEM_CALL_DISABLE, 0);
        assert_eq!(base[0] & policy::BLOCK_NON_MICROSOFT_BINARIES, 0);
        assert_eq!(base[1], policy::CET_USER_SHADOW_STACKS_COMPAT);
        assert_ne!(base[1], policy::CET_USER_SHADOW_STACKS_STRICT);
        let all = mitigation_policy(Optional {
            prohibit_dynamic_code: true,
            win32k_disable: true,
        });
        assert_eq!(
            all[0] & !base[0],
            policy::PROHIBIT_DYNAMIC_CODE | policy::WIN32K_SYSTEM_CALL_DISABLE
        );
    }

    #[test]
    fn arguments_and_environment_are_built_safely() {
        assert_eq!(quote("a b").unwrap(), "\"a b\"");
        assert_eq!(quote("--x").unwrap(), "--x");
        for bad in ["", "a\"b", "C:\\dir\\", "a\nb"] {
            assert!(quote(bad).is_err(), "{bad:?}");
        }
        let block = environment_block(&[("b", "2"), ("A", "1")]);
        assert_eq!(String::from_utf16_lossy(&block), "A=1\0b=2\0\0");
        assert_eq!(environment_block(&[]), [0, 0]);
    }

    /// The test that runs this binary again in each role of the inheritance measurement.
    const MEASURE: &str = "helper::tests::os_measure_what_a_helper_inherits";
    /// The variable that selects the role of this binary in the inheritance measurement.
    const MEASURE_MODE: &str = "PERFY_T_INHERIT";
    /// Every run-time policy, in the bit order of a measured helper's policy word.
    const ALL_POLICIES: [crate::process::Mitigation; 8] = {
        use crate::process::Mitigation as M;
        [
            M::MicrosoftSignedOnly,
            M::ProhibitDynamicCode,
            M::DisableExtensionPoints,
            M::ImageLoad,
            M::StrictHandleChecks,
            M::DisableNonSystemFonts,
            M::EnforceRedirectionTrust,
            M::DisableWin32kSystemCalls,
        ]
    };

    /// The bit of `m` in a measured helper's policy word.
    fn policy_bit(m: crate::process::Mitigation) -> u32 {
        1 << ALL_POLICIES.iter().position(|&x| x == m).unwrap()
    }

    /// The variable that names the unsigned image a measuring helper maps (a copy of this test binary).
    const MEASURE_UNSIGNED: &str = "PERFY_T_UNSIGNED";
    /// Set: the measuring helper applies MicrosoftSignedOnly to itself first (the control of the unsigned load).
    const MEASURE_SELF_SIGNED: &str = "PERFY_T_SELF_SIGNED";

    /// Helper role: loads System32 `ole32.dll`, `user32.dll` and `combase.dll`, then maps the unsigned image named by
    /// [`MEASURE_UNSIGNED`] as an image (as the loader maps the AMD DLLs, which are not Microsoft-signed); the result
    /// is the exit code (bit 0 ole32, bit 1 user32, bit 2 combase, bit 3 the unsigned image failed). An image that
    /// imports `user32.dll` (this test binary does) ends with STATUS_DLL_INIT_FAILED before `main` when Win32k
    /// system calls are disabled.
    fn measure_helper() -> i32 {
        use windows_sys::Win32::Foundation::FreeLibrary;
        use windows_sys::Win32::System::LibraryLoader::{
            DONT_RESOLVE_DLL_REFERENCES, LoadLibraryExW,
        };
        if std::env::var_os(MEASURE_SELF_SIGNED).is_some() {
            crate::process::apply(crate::process::Mitigation::MicrosoftSignedOnly).unwrap();
        }
        let mut code = 0i32;
        for (bit, dll) in [(0, "ole32.dll"), (1, "user32.dll"), (2, "combase.dll")] {
            if crate::oscheck::load_system32_module(dll).is_err() {
                code |= 1 << bit;
            }
        }
        let unsigned = wide_z(&std::env::var(MEASURE_UNSIGNED).unwrap());
        // SAFETY: `unsigned` is NUL-terminated and outlives the call; the reserved handle is null; the image is
        // mapped without its imports resolved and without running any of its code.
        let module = unsafe {
            LoadLibraryExW(
                unsigned.as_ptr(),
                std::ptr::null_mut(),
                DONT_RESOLVE_DLL_REFERENCES,
            )
        };
        if module.is_null() {
            code |= 1 << 3;
        } else {
            // SAFETY: `module` was just returned by LoadLibraryExW and is released once.
            unsafe { FreeLibrary(module) };
        }
        code
    }

    /// Creates one measuring helper (this binary) in a helper job with the production helper policy and prints its
    /// exit code and the run-time policies it holds, read through its process handle once it ended (bit i for
    /// `ALL_POLICIES[i]`; a policy that cannot be read for another process counts as off).
    fn measure_spawn(case: &str) {
        measure_spawn_with(case, mitigation_policy(Optional::default()), &[]);
    }

    /// [`measure_spawn`] with the helper's creation policy words and extra environment variables given.
    fn measure_spawn_with(case: &str, policy: [u64; 2], extra: &[(&str, &str)]) {
        let exe = std::env::current_exe().unwrap();
        let exe = exe.to_str().unwrap();
        let exe = exe.strip_prefix(r"\\?\").unwrap_or(exe);
        let unsigned = std::env::temp_dir().join(format!(
            "perfy-test-unsigned-{}-{case}.dll",
            std::process::id()
        ));
        std::fs::copy(exe, &unsigned).unwrap();
        let unsigned_text = unsigned.to_str().unwrap().to_owned();
        let root = std::env::var("SystemRoot").unwrap();
        let mut env = vec![
            ("SystemRoot", root.as_str()),
            (MEASURE_MODE, "helper"),
            (MEASURE_UNSIGNED, unsigned_text.as_str()),
        ];
        env.extend_from_slice(extra);
        let job = Job::new(JobLimits::helper(50)).unwrap();
        let h = spawn(
            exe,
            &["--exact", MEASURE, "--nocapture", "--test-threads=1"],
            &system32(),
            &env,
            &job,
            policy,
        )
        .unwrap();
        let code = h.wait(30_000).unwrap().unwrap();
        let _ = std::fs::remove_file(&unsigned);
        let mut policies = 0u32;
        for m in ALL_POLICIES {
            if crate::process::flags_of(&h.process, m).is_ok_and(|f| f & m.flags() == m.flags()) {
                policies |= policy_bit(m);
            }
        }
        println!("case={case} code={code} policies={policies}");
    }

    /// Runs this binary in the parent role `mode` and returns the helper's exit code and policy word.
    fn measure_case(mode: &str) -> (u32, u32) {
        let out = std::process::Command::new(std::env::current_exe().unwrap())
            .args([MEASURE, "--exact", "--nocapture", "--test-threads=1"])
            .env(MEASURE_MODE, mode)
            .output()
            .unwrap();
        let text = String::from_utf8_lossy(&out.stdout);
        assert!(out.status.success(), "{mode}: {text}");
        let line = text
            .lines()
            .find_map(|l| l.split_once(&format!("case={mode} code=")).map(|(_, r)| r))
            .unwrap_or_else(|| panic!("{mode}: {text}"));
        let (code, policies) = line.split_once(" policies=").unwrap();
        let seen = (
            code.trim().parse().unwrap(),
            policies.trim().parse().unwrap(),
        );
        println!("{mode}: exit {:#010x}, policies {:#06x}", seen.0, seen.1);
        seen
    }

    /// SG3B-F02 (BC-79), the measurement behind security-architecture.md §5: which of a parent's run-time
    /// policies reach the helper it creates, and which designs let the helper load `ole32.dll` (the COM preset),
    /// `user32.dll` (the SDK's modules include it, capabilities.md §4) and `combase.dll`. Each parent is a child
    /// of this binary, because the policies are irreversible:
    /// - `none`: the parent applies nothing (the control);
    /// - `self_signed_only`: as `none`, the helper applies MicrosoftSignedOnly to itself (the control of the
    ///   unsigned image load);
    /// - `win32k`: the parent applies the broker set and the Win32k disable (the broker set until SG3B-F02);
    /// - `win32k_always_off`: as `win32k`, the helper created with `WIN32K_SYSTEM_CALL_DISABLE_ALWAYS_OFF`;
    /// - `launcher`: the parent applies the broker set, creates a launcher, then applies the Win32k disable; the
    ///   launcher creates the helper afterwards (the design that would keep the broker's Win32k disable).
    #[test]
    fn os_measure_what_a_helper_inherits() {
        use crate::process::{BROKER_MITIGATIONS, Mitigation};
        use std::io::{BufRead, Write};
        let win32k = Mitigation::DisableWin32kSystemCalls;
        match std::env::var(MEASURE_MODE).ok().as_deref() {
            Some("helper") => std::process::exit(measure_helper()),
            Some("none") => return measure_spawn("none"),
            Some("self_signed_only") => {
                return measure_spawn_with(
                    "self_signed_only",
                    mitigation_policy(Optional::default()),
                    &[(MEASURE_SELF_SIGNED, "1")],
                );
            }
            Some("broker") => {
                crate::process::apply_set(BROKER_MITIGATIONS).unwrap();
                return measure_spawn("broker");
            }
            Some("win32k") => {
                crate::process::apply_set(BROKER_MITIGATIONS).unwrap();
                crate::process::apply_set(&[win32k]).unwrap();
                return measure_spawn("win32k");
            }
            Some("win32k_always_off") => {
                crate::process::apply_set(BROKER_MITIGATIONS).unwrap();
                crate::process::apply_set(&[win32k]).unwrap();
                let mut policy = mitigation_policy(Optional::default());
                // PROCESS_CREATION_MITIGATION_POLICY_WIN32K_SYSTEM_CALL_DISABLE_ALWAYS_OFF.
                policy[0] |= 2 << 28;
                return measure_spawn_with("win32k_always_off", policy, &[]);
            }
            Some("launched") => {
                let mut line = String::new();
                std::io::stdin().lock().read_line(&mut line).unwrap();
                return measure_spawn("launcher");
            }
            Some("launcher") => {
                crate::process::apply_set(BROKER_MITIGATIONS).unwrap();
                let mut launcher = std::process::Command::new(std::env::current_exe().unwrap())
                    .args([MEASURE, "--exact", "--nocapture", "--test-threads=1"])
                    .env(MEASURE_MODE, "launched")
                    .stdin(std::process::Stdio::piped())
                    .stdout(std::process::Stdio::piped())
                    .spawn()
                    .unwrap();
                crate::process::apply_set(&[win32k]).unwrap();
                launcher.stdin.take().unwrap().write_all(b"go\n").unwrap();
                let out = launcher.wait_with_output().unwrap();
                print!("{}", String::from_utf8_lossy(&out.stdout));
                return;
            }
            Some(other) => panic!("unknown mode {other}"),
            None => {}
        }
        let none = measure_case("none");
        let self_signed = measure_case("self_signed_only");
        let locked = measure_case("win32k");
        let always_off = measure_case("win32k_always_off");
        let launched = measure_case("launcher");
        let w = policy_bit(win32k);
        let trust = policy_bit(Mitigation::EnforceRedirectionTrust);
        // The control: an unmitigated parent's helper maps the unsigned image, unless it applies
        // MicrosoftSignedOnly to itself (so the check would see an inherited signature policy).
        assert_eq!(none.0, 0, "{none:?}");
        assert_eq!(self_signed.0, 1 << 3, "{self_signed:?}");
        // A Win32k disable applied at run time reaches the helper: an image that needs user32.dll does not even
        // reach main (STATUS_DLL_INIT_FAILED).
        assert_eq!(locked.0, 0xC000_0142, "{locked:?}");
        assert_eq!(locked.1 & w, w, "{locked:?}");
        // The creation attributes cannot lift it for one child.
        assert_eq!(always_off, locked, "{always_off:?}");
        // A launcher created before the parent's Win32k disable creates helpers that load all three DLLs.
        assert_eq!(launched, (0, none.1 | trust), "{launched:?} {none:?}");
        // Of the broker set only redirection trust reaches the helper (harmless there: it refuses redirections
        // planted by non-administrators); MicrosoftSignedOnly (which would refuse the AMD DLLs) and the
        // dynamic-code prohibition do not.
        assert_eq!(none.1 & (trust | w), 0, "{none:?}");
        assert_eq!(locked.1 & !w, none.1 | trust, "{locked:?} {none:?}");
    }

    /// SG3B-F02 (BC-79): a helper created by a process under the broker's real set (`BROKER_MITIGATIONS`, as
    /// `perfy-broker` applies it first thing in `main`) starts, loads `ole32.dll`, `user32.dll` and `combase.dll`,
    /// maps an image that is not Microsoft-signed (the broker's MicrosoftSignedOnly does not reach it: the helper's
    /// creation words are explicit, M8.9), and holds no Win32k disable.
    #[test]
    fn os_a_helper_of_the_broker_set_loads_ole32_and_user32() {
        let (code, policies) = measure_case("broker");
        assert_eq!(code, 0, "{code:#x}");
        assert_eq!(
            policies & policy_bit(crate::process::Mitigation::DisableWin32kSystemCalls),
            0
        );
    }

    /// SG3B-F10: the channel accepts only inheritable pipe handles; a pipe handle this process opened without
    /// inheritance (owned elsewhere in the process) is refused, an inheritable one is accepted.
    #[test]
    fn the_channel_refuses_a_pipe_handle_that_was_not_inherited() {
        let mut sd = SecurityDescriptor::from_sddl("D:P(A;;FA;;;OW)").unwrap();
        let (read, write) = inheritable_pipe(&mut sd, PIPE_BUFFER).unwrap();
        not_inheritable(&read).unwrap();
        assert!(inherited_pipe(&handle_text(&read)).is_err());
        assert_eq!(
            inherited_pipe(&handle_text(&write)).unwrap(),
            write.as_raw_handle()
        );
    }

    /// A helper runs inside the job with the mitigations and gets exactly the environment given.
    #[test]
    fn a_helper_runs_with_its_exit_code_and_environment() {
        let job = Job::new(JobLimits::helper(50)).unwrap();
        let root = std::env::var("SystemRoot").unwrap();
        let env = [("SystemRoot", root.as_str()), ("PERFY_T", "7")];
        let h = spawn(
            &cmd(),
            &["/d", "/c", "exit %PERFY_T%"],
            &system32(),
            &env,
            &job,
            mitigation_policy(Optional::default()),
        )
        .unwrap();
        assert_eq!(h.wait(30_000).unwrap(), Some(7));
    }

    /// The child-process policy and the one-process job stop the helper from starting another process.
    #[test]
    fn a_helper_cannot_start_a_child_process() {
        let job = Job::new(JobLimits::helper(50)).unwrap();
        let root = std::env::var("SystemRoot").unwrap();
        // cmd.exe is found in the working folder (System32): no quote is needed.
        let inner = "cmd.exe /d /c exit 0";
        let h = spawn(
            &cmd(),
            &["/d", "/c", inner],
            &system32(),
            &[("SystemRoot", root.as_str())],
            &job,
            mitigation_policy(Optional::default()),
        )
        .unwrap();
        // The inner start fails: cmd reports it with a non-zero exit code.
        let code = h.wait(30_000).unwrap();
        assert!(matches!(code, Some(c) if c != 0), "{code:?}");
    }

    /// Closing the job kills the helper (KILL_ON_JOB_CLOSE).
    #[test]
    fn closing_the_job_kills_the_helper() {
        let job = Job::new(JobLimits::helper(5)).unwrap();
        let root = std::env::var("SystemRoot").unwrap();
        // The helper is this test binary running the ignored `helper_sleeper` test (30 s).
        let exe = std::env::current_exe().unwrap();
        let exe = exe.to_str().unwrap();
        let exe = exe.strip_prefix("\\\\?\\").unwrap_or(exe);
        let h = spawn(
            exe,
            &["--exact", "helper::tests::helper_sleeper", "--ignored"],
            &system32(),
            &[("SystemRoot", root.as_str())],
            &job,
            mitigation_policy(Optional::default()),
        )
        .unwrap();
        assert_eq!(h.wait(300).unwrap(), None, "still running");
        drop(job);
        assert!(h.wait(10_000).unwrap().is_some(), "killed with the job");
    }

    /// Not a test on its own: the long-running helper of `closing_the_job_kills_the_helper`.
    #[test]
    #[ignore = "helper process of closing_the_job_kills_the_helper"]
    fn helper_sleeper() {
        std::thread::sleep(std::time::Duration::from_secs(30));
    }

    #[test]
    fn invalid_cpu_rates_are_refused() {
        assert!(Job::new(JobLimits::helper(0)).is_err());
        assert!(Job::new(JobLimits::helper(101)).is_err());
    }

    /// M0b.5c: without a job of ours the process still starts with the child-process policy (it cannot
    /// start cmd.exe itself) and with exactly the environment given.
    #[test]
    fn a_process_without_a_job_keeps_the_child_process_policy() {
        let root = std::env::var("SystemRoot").unwrap();
        let env = [("SystemRoot", root.as_str()), ("PERFY_T", "3")];
        let h = spawn_in(
            &cmd(),
            &["/d", "/c", "exit %PERFY_T%"],
            &system32(),
            &env,
            None,
            [0, 0],
        )
        .unwrap();
        assert_eq!(h.wait(30_000).unwrap(), Some(3));
        let h = spawn_in(
            &cmd(),
            &["/d", "/c", "cmd.exe /d /c exit 0"],
            &system32(),
            &env,
            None,
            [0, 0],
        )
        .unwrap();
        let code = h.wait(30_000).unwrap();
        assert!(matches!(code, Some(c) if c != 0), "{code:?}");
    }

    /// M0b.5c: a process in a helper job sees itself in a job with an active-process limit of 1.
    #[test]
    fn a_helper_sees_its_job_membership() {
        let job = Job::new(JobLimits::helper(50)).unwrap();
        let root = std::env::var("SystemRoot").unwrap();
        let exe = std::env::current_exe().unwrap();
        let exe = exe.to_str().unwrap();
        let exe = exe.strip_prefix("\\\\?\\").unwrap_or(exe);
        let h = spawn(
            exe,
            &["--exact", "helper::tests::helper_job_probe", "--ignored"],
            &system32(),
            &[("SystemRoot", root.as_str())],
            &job,
            mitigation_policy(Optional::default()),
        )
        .unwrap();
        assert_eq!(h.wait(60_000).unwrap(), Some(0));
    }

    /// Not a test on its own: the helper of `a_helper_sees_its_job_membership`.
    #[test]
    #[ignore = "helper process of a_helper_sees_its_job_membership"]
    fn helper_job_probe() {
        let m = job_membership().unwrap();
        assert!(m.in_job, "{m:?}");
        let (flags, active) = m.limits.unwrap();
        assert_eq!(active, 1, "{m:?}");
        assert_ne!(flags & JOB_OBJECT_LIMIT_ACTIVE_PROCESS, 0, "{m:?}");
    }

    /// Reads a child's pipe to the end (bounded).
    fn read_to_end(mut r: PipeReader) -> String {
        let mut all = Vec::new();
        let mut buf = [0u8; 256];
        loop {
            let n = r.read(&mut buf).unwrap();
            if n == 0 {
                break;
            }
            all.extend_from_slice(&buf[..n]);
            assert!(all.len() < 1 << 20);
        }
        String::from_utf8_lossy(&all).into_owned()
    }

    /// M8: a child's standard output and error arrive on two separate pipes; both end when it exits; the job
    /// accounts for the process.
    #[test]
    fn output_and_error_reach_the_parent_on_their_own_pipes() {
        let job = Job::new(JobLimits::helper(50)).unwrap();
        let root = std::env::var("SystemRoot").unwrap();
        let (h, out, err) = spawn_with_output(
            &cmd(),
            &["/d", "/c", "echo row1,2& echo warn 1>&2& exit 4"],
            &system32(),
            &[("SystemRoot", root.as_str())],
            &job,
            mitigation_policy(Optional::default()),
            &own_pipe_sddl(),
        )
        .unwrap();
        let out = std::thread::spawn(move || read_to_end(out));
        let err = read_to_end(err);
        assert_eq!(out.join().unwrap().trim(), "row1,2");
        assert_eq!(err.trim(), "warn");
        assert_eq!(h.wait(30_000).unwrap(), Some(4));
        let usage = job.usage().unwrap();
        assert_eq!(usage.processes, 1);
        assert!(usage.peak_process_memory > 0, "{usage:?}");
    }

    /// The output pipe holds about 40 KB that nobody reads yet: the child's writes complete and it exits (the
    /// collector reads PresentMon's rows in batches, `OUTPUT_PIPE_BUFFER`).
    #[test]
    fn the_output_pipe_holds_a_batch_without_a_reader() {
        let job = Job::new(JobLimits::helper(50)).unwrap();
        let root = std::env::var("SystemRoot").unwrap();
        let line = "0123456789".repeat(4);
        let (h, out, _err) = spawn_with_output(
            &cmd(),
            &[
                "/d",
                "/c",
                &format!("for /l %i in (1,1,1000) do @echo {line}"),
            ],
            &system32(),
            &[("SystemRoot", root.as_str())],
            &job,
            mitigation_policy(Optional::default()),
            &own_pipe_sddl(),
        )
        .unwrap();
        assert_eq!(h.wait(10_000).unwrap(), Some(0), "the writes did not wait");
        let all = read_to_end(out);
        assert_eq!(all.lines().count(), 1000);
        assert!(all.len() >= 42_000, "{}", all.len());
    }

    /// Terminating the job ends the child, its pipe reads end, and the job still answers usage queries.
    #[test]
    fn terminating_the_job_ends_the_child_and_its_output() {
        let job = Job::new(JobLimits::helper(5)).unwrap();
        let root = std::env::var("SystemRoot").unwrap();
        let (h, out, _err) = spawn_with_output(
            &self_exe(),
            &["--exact", "helper::tests::helper_sleeper", "--ignored"],
            &system32(),
            &[("SystemRoot", root.as_str())],
            &job,
            mitigation_policy(Optional::default()),
            &own_pipe_sddl(),
        )
        .unwrap();
        let reader = std::thread::spawn(move || read_to_end(out));
        assert_eq!(h.wait(300).unwrap(), None, "still running");
        job.terminate(9).unwrap();
        assert_eq!(h.wait(10_000).unwrap(), Some(9));
        // libtest's header line may or may not have arrived before the kill; the read ends with the process.
        let _ = reader.join().unwrap();
        assert_eq!(job.usage().unwrap().processes, 1);
    }

    #[test]
    fn a_standard_handle_outside_the_handle_list_is_refused() {
        let job = Job::new(JobLimits::helper(5)).unwrap();
        let stray = 0x40 as HANDLE;
        let e = spawn_inner(
            &cmd(),
            &[],
            &system32(),
            &[],
            Some(&job),
            mitigation_policy(Optional::default()),
            &[],
            Some([std::ptr::null_mut(), stray, std::ptr::null_mut()]),
        )
        .unwrap_err();
        assert!(matches!(e, Error::Unsupported { .. }), "{e:?}");
    }

    /// The descriptor of the test pipes: the current user only.
    fn own_pipe_sddl() -> String {
        let me = crate::token::process_user_sid().unwrap();
        format!("O:{me}D:P(A;;FA;;;{me})")
    }

    fn self_exe() -> String {
        let exe = std::env::current_exe().unwrap();
        let exe = exe.to_str().unwrap();
        exe.strip_prefix("\\\\?\\").unwrap_or(exe).to_owned()
    }

    /// M4b: a piped helper receives a command and answers with records over its two inherited pipe ends; the
    /// parent's read ends when the helper exits.
    #[test]
    fn a_piped_helper_exchanges_records_and_commands() {
        let job = Job::new(JobLimits::helper(50)).unwrap();
        let root = std::env::var("SystemRoot").unwrap();
        let (h, mut channel) = spawn_piped(
            &self_exe(),
            &["--exact", "helper::tests::helper_piped_echo", "--ignored"],
            &system32(),
            &[("SystemRoot", root.as_str())],
            &job,
            mitigation_policy(Optional::default()),
            &own_pipe_sddl(),
        )
        .unwrap();
        channel.commands.write_all(b"0123456789abcdef").unwrap();
        let mut record = [0u8; 16];
        for _ in 0..2 {
            let got = channel.records.read_exact(&mut record).unwrap();
            assert!(got, "helper exit: {:?}", h.wait(30_000));
            assert_eq!(&record, b"0123456789abcdef");
        }
        assert!(
            !channel.records.read_exact(&mut record).unwrap(),
            "end of the stream"
        );
        assert_eq!(h.wait(30_000).unwrap(), Some(0));
        assert!(
            channel.commands.write_all(b"x").is_err(),
            "the helper is gone"
        );
    }

    /// Not a test on its own: the helper of `a_piped_helper_exchanges_records_and_commands`.
    #[test]
    #[ignore = "helper process of a_piped_helper_exchanges_records_and_commands"]
    fn helper_piped_echo() {
        let mut channel = ChildChannel::from_environment().unwrap();
        assert!(
            ChildChannel::from_environment().is_err(),
            "the channel is taken once"
        );
        let mut command = [0u8; 16];
        let start = std::time::Instant::now();
        loop {
            match channel.poll_command(&mut command).unwrap() {
                Poll::Command => break,
                Poll::Empty if start.elapsed().as_secs() < 20 => {
                    std::thread::sleep(std::time::Duration::from_millis(10));
                }
                other => panic!("{other:?}"),
            }
        }
        channel.send(&command).unwrap();
        channel.send(&command).unwrap();
    }

    /// An inheritable handle of the parent that is not in the handle list is not inherited. The helper runs
    /// without strict handle checks here: under them, querying a handle value that is not open in the process
    /// ends it with STATUS_INVALID_HANDLE (which is also what a production helper given a wrong value gets).
    #[test]
    fn only_the_listed_pipe_ends_are_inherited() {
        let job = Job::new(JobLimits::helper(50)).unwrap();
        let root = std::env::var("SystemRoot").unwrap();
        let mut sd = SecurityDescriptor::from_sddl(&own_pipe_sddl()).unwrap();
        let (other, _keep) = inheritable_pipe(&mut sd, PIPE_BUFFER).unwrap();
        let other = handle_text(&other);
        let (h, mut channel) = spawn_piped(
            &self_exe(),
            &[
                "--exact",
                "helper::tests::helper_not_inherited",
                "--ignored",
            ],
            &system32(),
            &[("SystemRoot", root.as_str()), ("PERFY_T_OTHER", &other)],
            &job,
            [0, 0],
            &own_pipe_sddl(),
        )
        .unwrap();
        let mut record = [0u8; 1];
        assert!(!channel.records.read_exact(&mut record).unwrap());
        assert_eq!(h.wait(30_000).unwrap(), Some(0));
    }

    /// Not a test on its own: the helper of `only_the_listed_pipe_ends_are_inherited`.
    #[test]
    #[ignore = "helper process of only_the_listed_pipe_ends_are_inherited"]
    fn helper_not_inherited() {
        let other = std::env::var("PERFY_T_OTHER").unwrap();
        assert!(inherited_pipe(&other).is_err(), "not in the handle list");
        ChildChannel::from_environment().unwrap();
    }

    /// Values that do not name an open pipe handle are refused before any handle is taken.
    #[test]
    fn channel_values_must_name_open_pipe_handles() {
        for bad in ["", "0", "x4", "6", "-4", "123456789012345678901234"] {
            assert!(inherited_pipe(bad).is_err(), "{bad:?}");
        }
        // An open handle that is not a pipe: the job object.
        let job = Job::new(JobLimits::helper(50)).unwrap();
        let text = (job.0.as_raw_handle() as usize).to_string();
        assert!(inherited_pipe(&text).is_err());
        let mut sd = SecurityDescriptor::from_sddl(&own_pipe_sddl()).unwrap();
        let (read, _write) = inheritable_pipe(&mut sd, PIPE_BUFFER).unwrap();
        assert!(inherited_pipe(&handle_text(&read)).is_ok());
        let mut base = vec![("SystemRoot", "C:\\Windows")];
        base.push((RECORDS_VARIABLE, "4"));
        let e = spawn_piped(
            &cmd(),
            &[],
            &system32(),
            &base,
            &job,
            mitigation_policy(Optional::default()),
            &own_pipe_sddl(),
        )
        .err()
        .unwrap();
        assert!(e.to_string().contains("channel handle variable"), "{e}");
    }
}
