//! `NtQuerySystemInformation` classes 2, 5, 80, 88 and 103, and the OS build that guards their layouts.
//!
//! Classes 5, 80 and 88 use hand-written layouts (phnt `ntexapi.h`, x64), because `windows-sys`
//! 0.61.2 has only partial or no definitions for them (docs/security/dependencies.md section 2.3).
//! They are read only on the OS builds of [`LAYOUT_BUILDS`]; any other build gives
//! [`Error::OsBuildNotAllowed`] (R5). Buffers are parsed by explicit offsets with bounded reads, never
//! by casting the buffer to a structure. Class 103 (`SystemCodeIntegrityInformation`) has a documented
//! 8-byte structure (`SYSTEM_CODEINTEGRITY_INFORMATION`, winternl.h) defined by `windows-sys`, so it needs
//! no build guard.

#![deny(
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    clippy::unwrap_used
)]

use crate::bytes::{AlignedBuf, i32_at, i64_at, ptr_to_offset, u16_at, u32_at, u64_at};
use crate::error::{Error, Result};
use windows_sys::Wdk::System::SystemInformation::{
    NtQuerySystemInformation, SystemCodeIntegrityInformation, SystemPerformanceInformation,
    SystemProcessInformation,
};
use windows_sys::Wdk::System::SystemServices::RtlGetVersion;
use windows_sys::Win32::Foundation::{STATUS_INFO_LENGTH_MISMATCH, UNICODE_STRING};
use windows_sys::Win32::System::SystemInformation::OSVERSIONINFOW;
use windows_sys::Win32::System::WindowsProgramming::SYSTEM_CODEINTEGRITY_INFORMATION;

/// `CODEINTEGRITY_OPTION_*` bits of class 103 (winnt.h values as in `windows-sys`).
pub mod code_integrity {
    pub const ENABLED: u32 = 0x01;
    /// Hypervisor-enforced kernel-mode code integrity (HVCI, memory integrity) runs.
    pub const HVCI_KMCI_ENABLED: u32 = 0x400;
    /// HVCI runs in audit mode.
    pub const HVCI_KMCI_AUDITMODE_ENABLED: u32 = 0x800;
    pub const HVCI_KMCI_STRICTMODE_ENABLED: u32 = 0x1000;
    /// Isolated User Mode, the secure kernel of virtualization-based security, runs.
    pub const HVCI_IUM_ENABLED: u32 = 0x2000;
}

const _: () = assert!(size_of::<SYSTEM_CODEINTEGRITY_INFORMATION>() == 8);

/// The `CodeIntegrityOptions` of class 103 (`SystemCodeIntegrityInformation`; see [`code_integrity`]).
pub fn code_integrity_options() -> Result<u32> {
    let mut info = SYSTEM_CODEINTEGRITY_INFORMATION {
        Length: 8,
        CodeIntegrityOptions: 0,
    };
    let mut needed = 0u32;
    // SAFETY: `info` is a writable 8-byte SYSTEM_CODEINTEGRITY_INFORMATION whose Length is set as the class
    // requires; `needed` is a valid out pointer; both outlive the call.
    let status = unsafe {
        NtQuerySystemInformation(
            SystemCodeIntegrityInformation,
            std::ptr::from_mut(&mut info).cast(),
            8,
            &mut needed,
        )
    };
    if status < 0 {
        return Err(Error::nt("NtQuerySystemInformation", status));
    }
    Ok(info.CodeIntegrityOptions)
}

/// `SystemMemoryListInformation` (phnt `SYSTEM_INFORMATION_CLASS`); not in `windows-sys` 0.61.2.
pub const SYSTEM_MEMORY_LIST_INFORMATION_CLASS: i32 = 80;
/// `SystemProcessIdInformation` (phnt `SYSTEM_INFORMATION_CLASS`); not in `windows-sys` 0.61.2.
pub const SYSTEM_PROCESS_ID_INFORMATION_CLASS: i32 = 88;

/// Windows 11 builds whose class 5, 80 and 88 layouts were checked: 21H2 (22000), 22H2 and 23H2
/// (22621, 22631), 24H2 (26100), 25H2 (26200, M0b) and 26300 (checked after its
/// 2026-10 release; the snapshot, memory-list and process-id tests of this module and their consumers
/// pass on it, so the checked offsets are unchanged there).
pub const LAYOUT_BUILDS: &[u32] = &[22000, 22621, 22631, 26100, 26200, 26300];

/// Largest buffer any class may ask for (class 5 is about 0.9 MB with 400 processes and 9,000 threads).
const MAX_BUFFER: usize = 64 << 20;

/// Windows version from `RtlGetVersion` (not subject to manifest-based version lies).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OsVersion {
    pub major: u32,
    pub minor: u32,
    pub build: u32,
}

pub fn os_version() -> Result<OsVersion> {
    let mut info = OSVERSIONINFOW {
        dwOSVersionInfoSize: size_of::<OSVERSIONINFOW>() as u32,
        ..Default::default()
    };
    // SAFETY: `info` is a valid, writable OSVERSIONINFOW whose size field is set as the API requires.
    let status = unsafe { RtlGetVersion(&mut info) };
    if status < 0 {
        return Err(Error::nt("RtlGetVersion", status));
    }
    Ok(OsVersion {
        major: info.dwMajorVersion,
        minor: info.dwMinorVersion,
        build: info.dwBuildNumber,
    })
}

/// Whether the hand-written layouts may be used on `build`.
pub fn layout_allowed(build: u32) -> bool {
    LAYOUT_BUILDS.contains(&build)
}

fn require_layout() -> Result<()> {
    let build = os_version()?.build;
    if layout_allowed(build) {
        Ok(())
    } else {
        Err(Error::OsBuildNotAllowed { build })
    }
}

/// Raw query of `class` into a fresh buffer of `initial` bytes (see [`query_into`]).
pub fn query_raw(class: i32, initial: usize) -> Result<AlignedBuf> {
    let mut buf = AlignedBuf::zeroed(initial.max(64));
    query_into(class, &mut buf)?;
    Ok(buf)
}

/// Queries `class` into `buf`, reusing its memory. The buffer is replaced by a larger one only on
/// `STATUS_INFO_LENGTH_MISMATCH` (up to [`MAX_BUFFER`]) and never shrinks, so a caller that keeps it
/// across calls pays for the allocation and the first-touch page faults once. On success the buffer's
/// length is the number of bytes written; on error it is 0.
pub fn query_into(class: i32, buf: &mut AlignedBuf) -> Result<()> {
    buf.set_len(0);
    for _ in 0..6 {
        let mut needed = 0u32;
        // SAFETY: the buffer is writable for `capacity_u32()` bytes, 8-byte aligned and outlives the call;
        // `needed` is a valid out pointer.
        let status = unsafe {
            NtQuerySystemInformation(class, buf.as_mut_ptr(), buf.capacity_u32(), &mut needed)
        };
        if status == STATUS_INFO_LENGTH_MISMATCH {
            // Processes may start between the two calls: leave a margin.
            let next = (needed as usize)
                .max(buf.capacity().saturating_mul(2))
                .saturating_add(64 << 10);
            if next > MAX_BUFFER {
                return Err(Error::TooLarge {
                    api: "NtQuerySystemInformation",
                    needed: next,
                });
            }
            *buf = AlignedBuf::zeroed(next);
            continue;
        }
        if status < 0 {
            return Err(Error::nt("NtQuerySystemInformation", status));
        }
        buf.set_len(needed as usize);
        return Ok(());
    }
    Err(Error::Malformed {
        api: "NtQuerySystemInformation",
        what: "the required size kept growing",
    })
}

// ---------------------------------------------------------------------------------------------------
// Class 2: SystemPerformanceInformation

/// Size of `SYSTEM_PERFORMANCE_INFORMATION` up to `SystemCalls` (phnt; equals `windows-sys`'s 312-byte
/// opaque definition). Newer builds append fields, so longer results are accepted.
pub const PERFORMANCE_INFORMATION_MIN: usize = 0x138;
const PERF_CONTEXT_SWITCHES: usize = 0x128;
const PERF_SYSTEM_CALLS: usize = 0x134;
const PERF_AVAILABLE_PAGES: usize = 0x2C;
const PERF_COMMITTED_PAGES: usize = 0x30;
const PERF_COMMIT_LIMIT: usize = 0x34;

/// Cumulative counters of class 2 (32-bit counters; they wrap).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SystemPerformance {
    pub context_switches: u32,
    pub system_calls: u32,
    pub available_pages: u32,
    pub committed_pages: u32,
    pub commit_limit_pages: u32,
}

pub fn parse_performance(b: &[u8]) -> Option<SystemPerformance> {
    if b.len() < PERFORMANCE_INFORMATION_MIN {
        return None;
    }
    Some(SystemPerformance {
        context_switches: u32_at(b, PERF_CONTEXT_SWITCHES)?,
        system_calls: u32_at(b, PERF_SYSTEM_CALLS)?,
        available_pages: u32_at(b, PERF_AVAILABLE_PAGES)?,
        committed_pages: u32_at(b, PERF_COMMITTED_PAGES)?,
        commit_limit_pages: u32_at(b, PERF_COMMIT_LIMIT)?,
    })
}

pub fn system_performance() -> Result<SystemPerformance> {
    let buf = query_raw(SystemPerformanceInformation, 1024)?;
    parse_performance(buf.bytes()).ok_or(Error::Malformed {
        api: "NtQuerySystemInformation",
        what: "SystemPerformanceInformation is shorter than 0x138 bytes",
    })
}

// ---------------------------------------------------------------------------------------------------
// Class 5: SystemProcessInformation

/// `SYSTEM_PROCESS_INFORMATION` size on x64 (phnt; `windows-sys` agrees: 0x100).
pub const PROCESS_ENTRY_SIZE: usize = 0x100;
/// `SYSTEM_THREAD_INFORMATION` size on x64 (phnt).
pub const THREAD_ENTRY_SIZE: usize = 0x50;
/// Initial buffer of a [`ProcessReader`]: a class-5 snapshot is about 0.9 MB with 370 processes and
/// 8,600 threads here (measured).
const PROCESS_BUFFER_INITIAL: usize = 1 << 20;

/// `KTHREAD_STATE` values (phnt `ketypes.h`).
pub const THREAD_STATE_READY: u32 = 1;
pub const THREAD_STATE_RUNNING: u32 = 2;
pub const THREAD_STATE_WAITING: u32 = 5;
pub const THREAD_STATE_DEFERRED_READY: u32 = 7;

/// One thread of a class-5 snapshot. Times in 100 ns units.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ThreadEntry {
    pub kernel_time: i64,
    pub user_time: i64,
    pub create_time: i64,
    pub thread_id: u64,
    pub priority: i32,
    pub context_switches: u32,
    pub state: u32,
    pub wait_reason: u32,
}

impl ThreadEntry {
    /// Ready to run but not running (Ready or DeferredReady).
    pub fn is_ready(&self) -> bool {
        self.state == THREAD_STATE_READY || self.state == THREAD_STATE_DEFERRED_READY
    }
}

/// The fixed-size fields of one class-5 process entry. Times in 100 ns units, sizes in bytes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ProcessInfo {
    pub pid: u64,
    pub parent_pid: u64,
    pub create_time: i64,
    pub user_time: i64,
    pub kernel_time: i64,
    pub cycle_time: u64,
    pub base_priority: i32,
    pub thread_count: u32,
    pub handle_count: u32,
    pub session_id: u32,
    pub working_set: u64,
    pub private_working_set: u64,
    pub private_bytes: u64,
    pub read_operations: u64,
    pub write_operations: u64,
    pub other_operations: u64,
    pub read_bytes: u64,
    pub write_bytes: u64,
    pub other_bytes: u64,
}

/// One process of a snapshot, borrowed from the snapshot buffer: the image name and the thread
/// entries are decoded only when asked for, so a caller that needs neither allocates nothing.
#[derive(Clone, Copy, Debug)]
pub struct ProcessView<'a> {
    pub info: ProcessInfo,
    /// UTF-16LE image name (even length, possibly empty).
    name: &'a [u8],
    /// `thread_count` thread entries of [`THREAD_ENTRY_SIZE`] bytes each.
    threads: &'a [u8],
}

impl<'a> ProcessView<'a> {
    /// The image name (for example `System`, `cargo.exe`; empty for the idle process).
    pub fn image_name(&self) -> String {
        String::from_utf16_lossy(&self.name_units().collect::<Vec<_>>())
    }

    /// The image name as UTF-16 code units, without allocating.
    pub fn name_units(&self) -> impl Iterator<Item = u16> + 'a {
        self.name
            .as_chunks::<2>()
            .0
            .iter()
            .map(|c| u16::from_le_bytes(*c))
    }

    /// Whether the image name equals `name` exactly (no allocation).
    pub fn image_name_is(&self, name: &str) -> bool {
        self.name_units().eq(name.encode_utf16())
    }

    /// The process's threads, decoded one at a time.
    pub fn threads(&self) -> impl Iterator<Item = ThreadEntry> + 'a {
        self.threads
            .as_chunks::<THREAD_ENTRY_SIZE>()
            .0
            .iter()
            .filter_map(parse_thread)
    }

    /// An owned copy with the name and threads decoded.
    pub fn to_entry(&self) -> ProcessEntry {
        ProcessEntry {
            info: self.info,
            image_name: self.image_name(),
            threads: self.threads().collect(),
        }
    }
}

/// One process of a class-5 snapshot, owned (see [`ProcessView`] for the allocation-free form).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProcessEntry {
    pub info: ProcessInfo,
    pub image_name: String,
    pub threads: Vec<ThreadEntry>,
}

const MALFORMED_5: Error = Error::Malformed {
    api: "NtQuerySystemInformation",
    what: "SystemProcessInformation entry out of bounds",
};

fn parse_thread(t: &[u8; THREAD_ENTRY_SIZE]) -> Option<ThreadEntry> {
    Some(ThreadEntry {
        kernel_time: i64_at(t, 0x00)?,
        user_time: i64_at(t, 0x08)?,
        create_time: i64_at(t, 0x10)?,
        thread_id: u64_at(t, 0x30)?,
        priority: i32_at(t, 0x38)?,
        context_switches: u32_at(t, 0x40)?,
        state: u32_at(t, 0x44)?,
        wait_reason: u32_at(t, 0x48)?,
    })
}

/// The entry at `at` and the offset of the next one (`None` for the last entry).
fn parse_process(b: &[u8], at: usize, base: usize) -> Option<(ProcessView<'_>, Option<usize>)> {
    let p = crate::bytes::slice_at(b, at, PROCESS_ENTRY_SIZE)?;
    let link = u32_at(p, 0x00)? as usize;
    let threads_n = u32_at(p, 0x04)?;
    // ImageName: UNICODE_STRING { Length, MaximumLength, Buffer } at 0x38; the buffer points into `b`.
    let name_len = (u16_at(p, 0x38)? as usize) & !1;
    let name_ptr = u64_at(p, 0x40)?;
    let name = match ptr_to_offset(name_ptr, base, b.len(), name_len) {
        Some(off) => crate::bytes::slice_at(b, off, name_len)?,
        None if name_ptr == 0 => &[],
        None => return None,
    };
    let threads_len = (threads_n as usize).checked_mul(THREAD_ENTRY_SIZE)?;
    let threads_at = at.checked_add(PROCESS_ENTRY_SIZE)?;
    let threads = crate::bytes::slice_at(b, threads_at, threads_len)?;
    // The next entry starts after this one's threads: a shorter link would overlap them, and a link
    // that does not move forward could loop.
    let next = match link {
        0 => None,
        n if n < PROCESS_ENTRY_SIZE.checked_add(threads_len)? => return None,
        n => Some(at.checked_add(n)?),
    };
    let info = ProcessInfo {
        pid: u64_at(p, 0x50)?,
        parent_pid: u64_at(p, 0x58)?,
        create_time: i64_at(p, 0x20)?,
        user_time: i64_at(p, 0x28)?,
        kernel_time: i64_at(p, 0x30)?,
        cycle_time: u64_at(p, 0x18)?,
        base_priority: i32_at(p, 0x48)?,
        thread_count: threads_n,
        handle_count: u32_at(p, 0x60)?,
        session_id: u32_at(p, 0x64)?,
        working_set: u64_at(p, 0x90)?,
        private_working_set: u64_at(p, 0x08)?,
        private_bytes: u64_at(p, 0xC8)?,
        read_operations: u64_at(p, 0xD0)?,
        write_operations: u64_at(p, 0xD8)?,
        other_operations: u64_at(p, 0xE0)?,
        read_bytes: u64_at(p, 0xE8)?,
        write_bytes: u64_at(p, 0xF0)?,
        other_bytes: u64_at(p, 0xF8)?,
    };
    Some((
        ProcessView {
            info,
            name,
            threads,
        },
        next,
    ))
}

/// A class-5 buffer whose first byte is at address `base` (pointers in the buffer are turned into
/// offsets against it). Entries are chained by `NextEntryOffset`; parsing is bounded by the buffer.
#[derive(Clone, Copy, Debug)]
pub struct ProcessSnapshot<'a> {
    bytes: &'a [u8],
    base: usize,
}

impl<'a> ProcessSnapshot<'a> {
    pub fn new(bytes: &'a [u8], base: usize) -> ProcessSnapshot<'a> {
        ProcessSnapshot { bytes, base }
    }

    /// The processes in buffer order. A malformed entry yields one `Err` and ends the iteration, so
    /// a corrupt buffer can neither loop nor read out of bounds.
    pub fn iter(&self) -> ProcessIter<'a> {
        ProcessIter {
            bytes: self.bytes,
            base: self.base,
            at: (!self.bytes.is_empty()).then_some(0),
        }
    }
}

/// Iterator over the entries of a [`ProcessSnapshot`].
#[derive(Clone, Debug)]
pub struct ProcessIter<'a> {
    bytes: &'a [u8],
    base: usize,
    at: Option<usize>,
}

impl<'a> Iterator for ProcessIter<'a> {
    type Item = Result<ProcessView<'a>>;

    fn next(&mut self) -> Option<Self::Item> {
        let at = self.at.take()?;
        match parse_process(self.bytes, at, self.base) {
            Some((view, next)) => {
                self.at = next;
                Some(Ok(view))
            }
            None => Some(Err(MALFORMED_5)),
        }
    }
}

/// Parses a whole class-5 buffer into owned entries (tests and one-off callers; the sampling path
/// uses [`ProcessReader`] and [`ProcessView`]).
pub fn parse_processes(b: &[u8], base: usize) -> Result<Vec<ProcessEntry>> {
    ProcessSnapshot::new(b, base)
        .iter()
        .map(|p| p.map(|v| v.to_entry()))
        .collect()
}

/// Reads class-5 snapshots into one buffer kept across calls (grown only when the system needs more).
pub struct ProcessReader {
    buf: AlignedBuf,
}

impl ProcessReader {
    /// Fails with [`Error::OsBuildNotAllowed`] on a build outside [`LAYOUT_BUILDS`].
    pub fn new() -> Result<ProcessReader> {
        require_layout()?;
        Ok(ProcessReader {
            buf: AlignedBuf::zeroed(PROCESS_BUFFER_INITIAL),
        })
    }

    /// A snapshot of every process and thread (all users and protected processes included), valid
    /// until the next call.
    pub fn snapshot(&mut self) -> Result<ProcessSnapshot<'_>> {
        query_into(SystemProcessInformation, &mut self.buf)?;
        Ok(ProcessSnapshot::new(self.buf.bytes(), self.buf.base()))
    }

    /// Current buffer capacity in bytes.
    pub fn capacity(&self) -> usize {
        self.buf.capacity()
    }
}

/// Snapshot of every process and thread, owned (allocates a buffer per call; see [`ProcessReader`]).
pub fn processes() -> Result<Vec<ProcessEntry>> {
    let mut reader = ProcessReader::new()?;
    let snap = reader.snapshot()?;
    parse_processes(snap.bytes, snap.base)
}

/// The most process ids [`image_names`] looks for in one snapshot.
pub const IMAGE_NAMES_MAX: usize = 16;

/// The image names (`ollama.exe`, no path) of the processes `wanted` (at most [`IMAGE_NAMES_MAX`] ids; the rest are
/// ignored), from one class-5 snapshot read as the calling user (every process is listed, protected ones included, so
/// a service's name is known although its handle is not). A process that is not in the snapshot, or whose entry has no
/// name, is left out. Used by the window to name the programs that hold GPU memory; the names never leave it
/// (item 434). Fails like [`ProcessReader::new`] and [`ProcessReader::snapshot`], and on a malformed entry.
pub fn image_names(wanted: &[u64]) -> Result<Vec<(u64, String)>> {
    let wanted = wanted.get(..IMAGE_NAMES_MAX).unwrap_or(wanted);
    if wanted.is_empty() {
        return Ok(Vec::new());
    }
    let mut reader = ProcessReader::new()?;
    let snap = reader.snapshot()?;
    names_of(&snap, wanted)
}

/// The names of the processes `wanted` in `snapshot`, in snapshot order.
fn names_of(snapshot: &ProcessSnapshot<'_>, wanted: &[u64]) -> Result<Vec<(u64, String)>> {
    let mut found = Vec::new();
    for process in snapshot.iter() {
        let process = process?;
        if wanted.contains(&process.info.pid) {
            let name = process.image_name();
            if !name.is_empty() {
                found.push((process.info.pid, name));
            }
        }
    }
    Ok(found)
}

// ---------------------------------------------------------------------------------------------------
// Class 5 layout self-check (PG-02 item 3): a diagnostic for builds outside LAYOUT_BUILDS

/// `SYSTEM_THREAD_INFORMATION.ClientId.UniqueProcess` (phnt: `CLIENT_ID` at 0x28, `UniqueThread` at 0x30).
const THREAD_UNIQUE_PROCESS: usize = 0x28;

/// One check of [`check_layout`], in the order they run.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LayoutItem {
    /// Every entry parses with the rules the sampling path applies (bounds, forward links that clear the entry's
    /// threads, names inside the buffer) and the chain ends.
    Chain,
    /// The first entry is the idle process: PID 0 with an empty name.
    IdleFirst,
    /// PID 4 is listed and named `System`.
    SystemNamed,
    /// The calling process is listed by its PID with its image name.
    OwnProcess,
    /// Each of the calling process's threads names it as its process (`ClientId.UniqueProcess`).
    ThreadsOwned,
    /// The calling thread is listed among the calling process's threads.
    OwnThread,
}

impl LayoutItem {
    /// The checks in the order they run.
    pub const ALL: [LayoutItem; 6] = [
        LayoutItem::Chain,
        LayoutItem::IdleFirst,
        LayoutItem::SystemNamed,
        LayoutItem::OwnProcess,
        LayoutItem::ThreadsOwned,
        LayoutItem::OwnThread,
    ];

    /// A stable name for facts and reports.
    pub fn name(self) -> &'static str {
        match self {
            LayoutItem::Chain => "chain",
            LayoutItem::IdleFirst => "idle-first",
            LayoutItem::SystemNamed => "system-named",
            LayoutItem::OwnProcess => "own-process",
            LayoutItem::ThreadsOwned => "threads-owned",
            LayoutItem::OwnThread => "own-thread",
        }
    }
}

/// What [`check_layout`] found.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LayoutCheck {
    /// Every check held; `processes` entries were read.
    Passed { processes: usize },
    /// The first check that failed (the later ones were not run).
    Failed(LayoutItem),
}

/// The pure self-check of a class-5 (`SystemProcessInformation`) buffer whose first byte is at `base`, taken by
/// the process `own_pid` on its thread `own_tid` (image name `own_image`, compared without ASCII case): whether the
/// hand-written layout reads it as Windows wrote it, by facts every Windows build holds ([`LayoutItem`]). A
/// diagnostic for a build outside [`LAYOUT_BUILDS`] (a tester's `perfy-probe`, PG-02): the service still refuses
/// such a build (R5). Bounded by the buffer: never a panic, a loop or an allocation beyond one view per entry, on
/// any bytes.
pub fn check_layout(
    bytes: &[u8],
    base: usize,
    own_pid: u64,
    own_tid: u64,
    own_image: &str,
) -> LayoutCheck {
    let mut views = Vec::new();
    for view in ProcessSnapshot::new(bytes, base).iter() {
        match view {
            Ok(v) => views.push(v),
            Err(_) => return LayoutCheck::Failed(LayoutItem::Chain),
        }
    }
    let Some(first) = views.first() else {
        return LayoutCheck::Failed(LayoutItem::Chain);
    };
    if first.info.pid != 0 || first.name_units().next().is_some() {
        return LayoutCheck::Failed(LayoutItem::IdleFirst);
    }
    if !views
        .iter()
        .any(|v| v.info.pid == 4 && v.image_name_is("System"))
    {
        return LayoutCheck::Failed(LayoutItem::SystemNamed);
    }
    let own = views
        .iter()
        .find(|v| v.info.pid == own_pid && v.image_name().eq_ignore_ascii_case(own_image));
    let Some(own) = own else {
        return LayoutCheck::Failed(LayoutItem::OwnProcess);
    };
    let entries = own.threads.as_chunks::<THREAD_ENTRY_SIZE>().0;
    let owned = !entries.is_empty()
        && entries
            .iter()
            .all(|t| u64_at(t, THREAD_UNIQUE_PROCESS) == Some(own_pid));
    if !owned {
        return LayoutCheck::Failed(LayoutItem::ThreadsOwned);
    }
    if !own.threads().any(|t| t.thread_id == own_tid) {
        return LayoutCheck::Failed(LayoutItem::OwnThread);
    }
    LayoutCheck::Passed {
        processes: views.len(),
    }
}

/// [`check_layout`] on a class-5 snapshot taken now, by the calling process on the calling thread with its own image
/// name: the diagnostic that a tester's `perfy-probe` runs on any build (PG-02; the service still refuses a build
/// outside [`LAYOUT_BUILDS`], R5). Read-only. `Err` when the snapshot cannot be taken or the process's image name
/// cannot be read.
pub fn check_own_layout() -> Result<LayoutCheck> {
    let buf = query_raw(SystemProcessInformation, PROCESS_BUFFER_INITIAL)?;
    // SAFETY: GetCurrentThreadId has no preconditions.
    let tid = unsafe { windows_sys::Win32::System::Threading::GetCurrentThreadId() };
    let image = std::env::current_exe()
        .ok()
        .and_then(|p| p.file_name().and_then(|n| n.to_str()).map(str::to_owned))
        .ok_or(Error::Unsupported {
            api: "GetModuleFileNameW",
            what: "the process's own image name",
        })?;
    Ok(check_layout(
        buf.bytes(),
        buf.base(),
        u64::from(std::process::id()),
        u64::from(tid),
        &image,
    ))
}

// ---------------------------------------------------------------------------------------------------
// Class 80: SystemMemoryListInformation

/// `SYSTEM_MEMORY_LIST_INFORMATION` size on x64 (phnt: 5 + 8 + 8 + 1 `ULONG_PTR`; measured 176 bytes).
pub const MEMORY_LIST_SIZE: usize = 176;

/// Page counts of the memory lists (pages of 4 KiB).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MemoryLists {
    pub zero_pages: u64,
    pub free_pages: u64,
    pub modified_pages: u64,
    pub modified_no_write_pages: u64,
    pub bad_pages: u64,
    /// Standby pages per priority 0-7.
    pub standby_by_priority: [u64; 8],
    /// Cumulative repurposed pages per priority 0-7.
    pub repurposed_by_priority: [u64; 8],
    pub modified_pagefile_pages: u64,
}

pub fn parse_memory_lists(b: &[u8]) -> Option<MemoryLists> {
    if b.len() < MEMORY_LIST_SIZE {
        return None;
    }
    let word = |i: usize| u64_at(b, i.checked_mul(8)?);
    let mut standby = [0u64; 8];
    let mut repurposed = [0u64; 8];
    for (i, (s, r)) in standby.iter_mut().zip(repurposed.iter_mut()).enumerate() {
        *s = word(5usize.checked_add(i)?)?;
        *r = word(13usize.checked_add(i)?)?;
    }
    Some(MemoryLists {
        zero_pages: word(0)?,
        free_pages: word(1)?,
        modified_pages: word(2)?,
        modified_no_write_pages: word(3)?,
        bad_pages: word(4)?,
        standby_by_priority: standby,
        repurposed_by_priority: repurposed,
        modified_pagefile_pages: word(21)?,
    })
}

pub fn memory_lists() -> Result<MemoryLists> {
    require_layout()?;
    let buf = query_raw(SYSTEM_MEMORY_LIST_INFORMATION_CLASS, MEMORY_LIST_SIZE)?;
    parse_memory_lists(buf.bytes()).ok_or(Error::Malformed {
        api: "NtQuerySystemInformation",
        what: "SystemMemoryListInformation is shorter than 176 bytes",
    })
}

// ---------------------------------------------------------------------------------------------------
// Class 88: SystemProcessIdInformation

/// `SYSTEM_PROCESS_ID_INFORMATION` (phnt): `{ HANDLE ProcessId; UNICODE_STRING ImageName; }`.
#[repr(C)]
struct SystemProcessIdInformation {
    process_id: *mut core::ffi::c_void,
    image_name: UNICODE_STRING,
}
const _: () = assert!(size_of::<SystemProcessIdInformation>() == 24);

/// Longest NT path the wrapper accepts (`UNICODE_STRING` lengths are 16-bit byte counts).
const MAX_PATH_UNITS: usize = 32767;

/// NT image path (`\Device\HarddiskVolumeN\...`) of process `pid`, without opening the process.
pub fn process_image_name(pid: u64) -> Result<String> {
    require_layout()?;
    let pid = usize::try_from(pid).map_err(|_| Error::Malformed {
        api: "NtQuerySystemInformation",
        what: "process id does not fit a handle",
    })?;
    let mut units = 260usize;
    for _ in 0..2 {
        let mut name = vec![0u16; units];
        let bytes = u16::try_from(units.saturating_mul(2)).unwrap_or(0xFFFE);
        let mut info = SystemProcessIdInformation {
            process_id: std::ptr::without_provenance_mut(pid),
            image_name: UNICODE_STRING {
                Length: 0,
                MaximumLength: bytes,
                Buffer: name.as_mut_ptr(),
            },
        };
        // SAFETY: `info` is a valid SYSTEM_PROCESS_ID_INFORMATION (size checked above) whose buffer
        // pointer refers to `name`, writable for `MaximumLength` bytes and alive during the call.
        let status = unsafe {
            NtQuerySystemInformation(
                SYSTEM_PROCESS_ID_INFORMATION_CLASS,
                (&raw mut info).cast(),
                size_of::<SystemProcessIdInformation>() as u32,
                std::ptr::null_mut(),
            )
        };
        if status == STATUS_INFO_LENGTH_MISMATCH {
            let wanted = (info.image_name.MaximumLength as usize).div_ceil(2);
            if wanted <= units || wanted > MAX_PATH_UNITS {
                break;
            }
            units = wanted;
            continue;
        }
        if status < 0 {
            return Err(Error::nt("NtQuerySystemInformation", status));
        }
        let len = (info.image_name.Length as usize / 2).min(name.len());
        return Ok(String::from_utf16_lossy(name.get(..len).unwrap_or(&[])));
    }
    Err(Error::Malformed {
        api: "NtQuerySystemInformation",
        what: "SystemProcessIdInformation length did not settle",
    })
}

#[cfg(test)]
#[allow(
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    clippy::unwrap_used
)]
mod tests {
    use super::*;
    use perfy_testkit::prop::check;

    #[test]
    fn code_integrity_bits_match_windows_sys() {
        use windows_sys::Win32::System::WindowsProgramming as wp;
        assert_eq!(code_integrity::ENABLED, wp::CODEINTEGRITY_OPTION_ENABLED);
        assert_eq!(
            code_integrity::HVCI_KMCI_ENABLED,
            wp::CODEINTEGRITY_OPTION_HVCI_KMCI_ENABLED
        );
        assert_eq!(
            code_integrity::HVCI_KMCI_AUDITMODE_ENABLED,
            wp::CODEINTEGRITY_OPTION_HVCI_KMCI_AUDITMODE_ENABLED
        );
        assert_eq!(
            code_integrity::HVCI_KMCI_STRICTMODE_ENABLED,
            wp::CODEINTEGRITY_OPTION_HVCI_KMCI_STRICTMODE_ENABLED
        );
        assert_eq!(
            code_integrity::HVCI_IUM_ENABLED,
            wp::CODEINTEGRITY_OPTION_HVCI_IUM_ENABLED
        );
    }

    #[test]
    fn os_code_integrity_is_readable_without_privileges() {
        let options = code_integrity_options().unwrap();
        assert_ne!(
            options & code_integrity::ENABLED,
            0,
            "kernel code integrity is always on"
        );
        eprintln!("code integrity options: 0x{options:08X}");
    }

    /// Where a synthetic class-5 buffer puts the fields that [`check_layout`] depends on: the thread entry size, the
    /// `ImageName` `UNICODE_STRING` (its length, then its buffer pointer 8 bytes later) and the thread's `ClientId`
    /// (`UniqueProcess`, then `UniqueThread` 8 bytes later).
    #[derive(Clone, Copy)]
    struct Layout {
        thread_size: usize,
        name_at: usize,
        client_at: usize,
    }

    impl Layout {
        /// The layout of phnt that `LAYOUT_BUILDS` checked.
        const CHECKED: Layout = Layout {
            thread_size: THREAD_ENTRY_SIZE,
            name_at: 0x38,
            client_at: 0x28,
        };
    }

    /// Builds a class-5 buffer: one process entry per (name, PID, thread count), chained, with the name strings
    /// placed after the entries; `base` is the pretend address of byte 0. Thread `t` of a process has the ID
    /// `100 + t` and names the process in its `ClientId`.
    fn class5_with(procs: &[(&str, u64, u32)], base: usize, layout: Layout) -> Vec<u8> {
        let mut entries: Vec<Vec<u8>> = Vec::new();
        for (_, pid, threads) in procs {
            let mut e = vec![0u8; PROCESS_ENTRY_SIZE + *threads as usize * layout.thread_size];
            e[0x04..0x08].copy_from_slice(&threads.to_le_bytes());
            e[0x50..0x58].copy_from_slice(&pid.to_le_bytes());
            e[0x90..0x98].copy_from_slice(&(4096 * pid).to_le_bytes());
            for t in 0..*threads as usize {
                let at = PROCESS_ENTRY_SIZE + t * layout.thread_size;
                let client = at + layout.client_at;
                e[client..client + 8].copy_from_slice(&pid.to_le_bytes());
                e[client + 8..client + 16].copy_from_slice(&(100 + t as u64).to_le_bytes());
                e[at + 0x44..at + 0x48].copy_from_slice(&(t as u32 % 3 + 1).to_le_bytes());
            }
            entries.push(e);
        }
        let names_at: usize = entries.iter().map(Vec::len).sum();
        let mut out = Vec::new();
        let mut name_off = names_at;
        let n = entries.len();
        for (i, (mut e, (name, _, _))) in entries.into_iter().zip(procs).enumerate() {
            let next = if i + 1 == n { 0 } else { e.len() as u32 };
            e[0..4].copy_from_slice(&next.to_le_bytes());
            let bytes = (name.encode_utf16().count() * 2) as u16;
            let at = layout.name_at;
            e[at..at + 2].copy_from_slice(&bytes.to_le_bytes());
            e[at + 2..at + 4].copy_from_slice(&bytes.to_le_bytes());
            let ptr = if name.is_empty() {
                0
            } else {
                (base + name_off) as u64
            };
            e[at + 8..at + 16].copy_from_slice(&ptr.to_le_bytes());
            name_off += bytes as usize;
            out.extend(e);
        }
        for (name, _, _) in procs {
            for u in name.encode_utf16() {
                out.extend_from_slice(&u.to_le_bytes());
            }
        }
        out
    }

    /// [`class5_with`] in the checked layout.
    fn class5(procs: &[(&str, u64, u32)], base: usize) -> Vec<u8> {
        class5_with(procs, base, Layout::CHECKED)
    }

    /// The base address of the synthetic snapshots of the layout check.
    const CHECK_BASE: usize = 0x10_0000;
    /// The processes of a synthetic snapshot: the idle process, System, the calling process (PID 1234, image
    /// `perfy-probe.exe`, threads 100 and 101) and another one.
    const CHECKED_PROCESSES: [(&str, u64, u32); 4] = [
        ("", 0, 1),
        ("System", 4, 2),
        ("perfy-probe.exe", 1234, 2),
        ("x.exe", 99, 1),
    ];

    /// [`check_layout`] of `procs` built in `layout`, taken by PID 1234 on thread 101.
    fn layout_check(procs: &[(&str, u64, u32)], layout: Layout) -> LayoutCheck {
        let b = class5_with(procs, CHECK_BASE, layout);
        check_layout(&b, CHECK_BASE, 1234, 101, "perfy-probe.exe")
    }

    /// PG-02: the self-check passes on the synthetic snapshot of the checked layout, the image name compared without
    /// ASCII case.
    #[test]
    fn the_layout_check_passes_on_the_checked_layout() {
        assert_eq!(
            layout_check(&CHECKED_PROCESSES, Layout::CHECKED),
            LayoutCheck::Passed { processes: 4 }
        );
        let b = class5(&CHECKED_PROCESSES, CHECK_BASE);
        assert_eq!(
            check_layout(&b, CHECK_BASE, 1234, 100, "PERFY-PROBE.EXE"),
            LayoutCheck::Passed { processes: 4 }
        );
        assert_eq!(
            LayoutItem::ALL.map(LayoutItem::name),
            [
                "chain",
                "idle-first",
                "system-named",
                "own-process",
                "threads-owned",
                "own-thread"
            ]
        );
    }

    /// PG-02: the three broken layouts fail, each naming the check that saw it: thread entries of 0x48 bytes (the
    /// links no longer clear threads read 0x50 bytes apart), `ImageName` moved to 0x40 (the pointer read at 0x40 is
    /// the name's lengths) and `ClientId` 8 bytes later (`UniqueProcess` read at 0x28 is zero).
    #[test]
    fn the_layout_check_names_the_check_a_broken_layout_fails() {
        let checked = Layout::CHECKED;
        for (layout, item) in [
            (
                Layout {
                    thread_size: 0x48,
                    ..checked
                },
                LayoutItem::Chain,
            ),
            (
                Layout {
                    name_at: 0x40,
                    ..checked
                },
                LayoutItem::Chain,
            ),
            (
                Layout {
                    client_at: 0x30,
                    ..checked
                },
                LayoutItem::ThreadsOwned,
            ),
        ] {
            assert_eq!(
                layout_check(&CHECKED_PROCESSES, layout),
                LayoutCheck::Failed(item),
                "{}",
                item.name()
            );
        }
    }

    /// PG-02: each fact the self-check relies on fails its own check when it does not hold.
    #[test]
    fn the_layout_check_names_each_fact_that_does_not_hold() {
        let checked = Layout::CHECKED;
        let mut no_idle = CHECKED_PROCESSES;
        no_idle[0] = ("", 8, 1);
        let mut named_idle = CHECKED_PROCESSES;
        named_idle[0] = ("Idle", 0, 1);
        let mut no_system = CHECKED_PROCESSES;
        no_system[1] = ("Sys", 4, 2);
        let mut threadless = CHECKED_PROCESSES;
        threadless[2] = ("perfy-probe.exe", 1234, 0);
        for (procs, item) in [
            (no_idle, LayoutItem::IdleFirst),
            (named_idle, LayoutItem::IdleFirst),
            (no_system, LayoutItem::SystemNamed),
            (threadless, LayoutItem::ThreadsOwned),
        ] {
            assert_eq!(layout_check(&procs, checked), LayoutCheck::Failed(item));
        }
        let b = class5(&CHECKED_PROCESSES, CHECK_BASE);
        for (pid, tid, image, item) in [
            (5678, 101, "perfy-probe.exe", LayoutItem::OwnProcess),
            (1234, 101, "other.exe", LayoutItem::OwnProcess),
            (1234, 999, "perfy-probe.exe", LayoutItem::OwnThread),
            (99, 101, "x.exe", LayoutItem::OwnThread),
        ] {
            assert_eq!(
                check_layout(&b, CHECK_BASE, pid, tid, image),
                LayoutCheck::Failed(item),
                "{pid} {tid} {image}"
            );
        }
        assert_eq!(
            check_layout(&[], CHECK_BASE, 1234, 101, "perfy-probe.exe"),
            LayoutCheck::Failed(LayoutItem::Chain)
        );
        assert_eq!(
            check_layout(&b[..b.len() - 2], CHECK_BASE, 1234, 101, "perfy-probe.exe"),
            LayoutCheck::Failed(LayoutItem::Chain)
        );
    }

    /// The self-check of arbitrary bytes and of damaged snapshots: no panic, and a pass counts no more entries than
    /// the bytes can hold.
    fn layout_check_properties(rng: &mut perfy_testkit::Rng) -> std::result::Result<(), String> {
        let mut b = if rng.chance(0.5) {
            let len = rng.below(2048) as usize;
            rng.bytes(len)
        } else {
            class5(&CHECKED_PROCESSES, CHECK_BASE)
        };
        if !b.is_empty() && rng.chance(0.9) {
            let at = rng.below(b.len() as u64) as usize;
            let end = (at + rng.below(64) as usize).min(b.len());
            for x in &mut b[at..end] {
                *x = rng.below(256) as u8;
            }
        }
        let pid = if rng.chance(0.5) {
            1234
        } else {
            rng.next_u64()
        };
        match check_layout(&b, CHECK_BASE, pid, rng.below(200), "perfy-probe.exe") {
            LayoutCheck::Passed { processes } if processes > b.len() / PROCESS_ENTRY_SIZE + 1 => {
                Err(format!("{processes} entries from {} bytes", b.len()))
            }
            _ => Ok(()),
        }
    }

    #[test]
    fn the_layout_check_survives_arbitrary_bytes() {
        check("nt-layout-check-arbitrary", 3000, |rng, _| {
            layout_check_properties(rng)
        });
    }

    /// PG-02: the self-check's arbitrary-input campaign (10^6 cases, conventions.md §2.4).
    #[test]
    fn slow_layout_check_campaign() {
        check("nt-layout-check-campaign", 1_000_000, |rng, _| {
            layout_check_properties(rng)
        });
    }

    /// PG-02 on this PC: a class-5 snapshot taken here passes the self-check (this process by its PID and image
    /// name, the calling thread by its ID), whatever the build; on a build of `LAYOUT_BUILDS` this is the layout the
    /// service reads.
    #[test]
    fn os_the_layout_check_passes_on_this_build() {
        use windows_sys::Win32::System::Threading::GetCurrentThreadId;
        let buf = query_raw(SystemProcessInformation, PROCESS_BUFFER_INITIAL).unwrap();
        // SAFETY: GetCurrentThreadId has no preconditions.
        let tid = unsafe { GetCurrentThreadId() };
        let exe = std::env::current_exe().unwrap();
        let image = exe.file_name().unwrap().to_str().unwrap().to_owned();
        let check = check_layout(
            buf.bytes(),
            buf.base(),
            u64::from(std::process::id()),
            u64::from(tid),
            &image,
        );
        assert!(
            matches!(check, LayoutCheck::Passed { processes } if processes > 10),
            "{check:?} (build {})",
            os_version().unwrap().build
        );
        // The probe's form, which takes the snapshot, the thread and the image name itself.
        let own = check_own_layout();
        assert!(
            matches!(own, Ok(LayoutCheck::Passed { processes }) if processes > 10),
            "{own:?}"
        );
    }

    #[test]
    fn class5_entries_threads_and_names_are_decoded() {
        let base = 0x10_0000;
        let b = class5(&[("", 0, 2), ("System", 4, 3), ("a.exe", 1234, 1)], base);
        let p = parse_processes(&b, base).unwrap();
        assert_eq!(p.len(), 3);
        assert_eq!(p[0].image_name, "");
        assert_eq!(p[1].image_name, "System");
        assert_eq!(p[2].info.pid, 1234);
        assert_eq!(p[2].info.working_set, 4096 * 1234);
        assert_eq!(p[1].info.thread_count, 3);
        assert_eq!(p[1].threads.len(), 3);
        assert_eq!(p[1].threads[2].thread_id, 102);
        let ready = p
            .iter()
            .flat_map(|p| &p.threads)
            .filter(|t| t.is_ready())
            .count();
        assert_eq!(ready, 3);
    }

    #[test]
    fn class5_rejects_a_name_pointer_outside_the_buffer() {
        let base = 0x10_0000;
        let b = class5(&[("abc", 8, 0)], base);
        assert!(parse_processes(&b, base + 4096).is_err());
    }

    #[test]
    fn class5_rejects_truncated_threads_and_backward_links() {
        let base = 0x2000;
        let b = class5(&[("x", 1, 4)], base);
        assert!(parse_processes(&b[..PROCESS_ENTRY_SIZE + 10], base).is_err());
        let mut looped = class5(&[("x", 1, 0), ("y", 2, 0)], base);
        looped[0..4].copy_from_slice(&8u32.to_le_bytes());
        assert!(parse_processes(&looped, base).is_err());
    }

    #[test]
    fn class5_rejects_a_link_that_overlaps_the_threads() {
        let base = 0x2000;
        let mut b = class5(&[("x", 1, 2), ("y", 2, 0)], base);
        let short = (PROCESS_ENTRY_SIZE + THREAD_ENTRY_SIZE) as u32;
        b[0..4].copy_from_slice(&short.to_le_bytes());
        assert!(parse_processes(&b, base).is_err());
    }

    #[test]
    fn class5_rejects_a_name_that_runs_past_the_buffer() {
        let base = 0x2000;
        let b = class5(&[("abcd", 1, 0)], base);
        assert!(parse_processes(&b[..b.len() - 2], base).is_err());
    }

    #[test]
    fn class5_ignores_an_odd_last_name_byte() {
        let base = 0x2000;
        let mut b = class5(&[("ab", 1, 0)], base);
        b[0x38..0x3A].copy_from_slice(&3u16.to_le_bytes());
        assert_eq!(parse_processes(&b, base).unwrap()[0].image_name, "a");
    }

    #[test]
    fn class5_views_decode_names_and_threads_on_demand() {
        let base = 0x8000;
        let b = class5(&[("Memory Compression", 7, 0), ("cargo.exe", 9, 2)], base);
        let snap = ProcessSnapshot::new(&b, base);
        let views: Vec<_> = snap.iter().map(Result::unwrap).collect();
        assert!(views[0].image_name_is("Memory Compression"));
        assert!(!views[1].image_name_is("cargo"));
        assert_eq!(views[0].threads().count(), 0);
        let ids: Vec<u64> = views[1].threads().map(|t| t.thread_id).collect();
        assert_eq!(ids, [100, 101]);
        assert!(ProcessSnapshot::new(&[], base).iter().next().is_none());
    }

    #[test]
    fn class5_survives_arbitrary_bytes() {
        check("nt-class5-arbitrary", 3000, |rng, _| {
            let len = rng.below(2048) as usize;
            let b = rng.bytes(len);
            // Every link moves forward by at least one entry, so the item count is bounded.
            let n = ProcessSnapshot::new(&b, 0x1000).iter().count();
            if n > len / PROCESS_ENTRY_SIZE + 1 {
                return Err(format!("{n} items from {len} bytes"));
            }
            Ok(())
        });
    }

    #[test]
    fn slow_class5_campaign() {
        check("nt-class5-campaign", 1_000_000, |rng, _| {
            let len = rng.below(1024) as usize;
            let mut b = class5(&[("p", 9, 1), ("q", 10, 2)], 0x4000);
            let at = rng.below(b.len() as u64) as usize;
            let end = (at + len).min(b.len());
            for x in &mut b[at..end] {
                *x = rng.below(256) as u8;
            }
            let _ = parse_processes(&b, 0x4000);
            Ok(())
        });
    }

    #[test]
    fn memory_lists_follow_the_phnt_layout() {
        let mut b = vec![0u8; MEMORY_LIST_SIZE];
        for i in 0..22u64 {
            b[i as usize * 8..i as usize * 8 + 8].copy_from_slice(&(i + 1).to_le_bytes());
        }
        let m = parse_memory_lists(&b).unwrap();
        assert_eq!(m.zero_pages, 1);
        assert_eq!(m.bad_pages, 5);
        assert_eq!(m.standby_by_priority, [6, 7, 8, 9, 10, 11, 12, 13]);
        assert_eq!(m.repurposed_by_priority[7], 21);
        assert_eq!(m.modified_pagefile_pages, 22);
        assert_eq!(parse_memory_lists(&b[..175]), None);
    }

    #[test]
    fn performance_counters_are_read_at_phnt_offsets() {
        let mut b = vec![0u8; PERFORMANCE_INFORMATION_MIN];
        b[0x128..0x12C].copy_from_slice(&77u32.to_le_bytes());
        b[0x134..0x138].copy_from_slice(&99u32.to_le_bytes());
        let p = parse_performance(&b).unwrap();
        assert_eq!((p.context_switches, p.system_calls), (77, 99));
        assert_eq!(parse_performance(&b[..0x137]), None);
    }

    #[test]
    fn hand_written_sizes_match_windows_sys_where_it_has_them() {
        use windows_sys::Win32::System::WindowsProgramming::{
            SYSTEM_PERFORMANCE_INFORMATION, SYSTEM_PROCESS_INFORMATION,
        };
        assert_eq!(size_of::<SYSTEM_PROCESS_INFORMATION>(), PROCESS_ENTRY_SIZE);
        assert_eq!(
            size_of::<SYSTEM_PERFORMANCE_INFORMATION>(),
            PERFORMANCE_INFORMATION_MIN
        );
    }

    // --- os tests: hold on any Windows 11 PC -------------------------------------------------------

    #[test]
    fn os_version_reports_windows_10_or_later() {
        let v = os_version().unwrap();
        assert_eq!(v.major, 10);
        assert!(v.build >= 22000, "Windows 11 builds start at 22000");
    }

    #[test]
    fn os_context_switches_advance() {
        let a = system_performance().unwrap();
        std::thread::sleep(std::time::Duration::from_millis(20));
        let b = system_performance().unwrap();
        assert_ne!(a.context_switches, b.context_switches);
        assert!(b.commit_limit_pages >= b.committed_pages);
    }

    #[test]
    fn os_process_snapshot_contains_this_process() {
        if !layout_allowed(os_version().unwrap().build) {
            assert!(matches!(processes(), Err(Error::OsBuildNotAllowed { .. })));
            return;
        }
        let procs = processes().unwrap();
        let me = u64::from(std::process::id());
        let mine = procs
            .iter()
            .find(|p| p.info.pid == me)
            .expect("own process listed");
        assert!(!mine.threads.is_empty());
        assert!(mine.info.working_set > 0);
        assert!(
            procs.iter().any(|p| p.info.pid == 4),
            "System process listed"
        );
    }

    /// Item 434: the image names of the wanted ids only, this process by its file name, an id that is not running and
    /// the System process (no file) left out or named as the snapshot names it; no id, no read; extra ids ignored.
    #[test]
    fn os_image_names_name_the_wanted_processes_and_leave_the_others_out() {
        if !layout_allowed(os_version().unwrap().build) {
            assert!(matches!(
                image_names(&[4]),
                Err(Error::OsBuildNotAllowed { .. })
            ));
            return;
        }
        let me = u64::from(std::process::id());
        let exe = std::env::current_exe().unwrap();
        let file = exe.file_name().unwrap().to_string_lossy().to_lowercase();
        let found = image_names(&[me, u64::MAX, 4]).unwrap();
        let mine = found.iter().find(|(pid, _)| *pid == me).expect("own name");
        assert_eq!(mine.1.to_lowercase(), file);
        assert!(
            found.iter().all(|(pid, _)| [me, 4].contains(pid)),
            "{found:?}"
        );
        assert!(
            found.iter().all(|(_, name)| !name.contains('\\')),
            "{found:?}"
        );
        assert_eq!(image_names(&[]).unwrap(), Vec::<(u64, String)>::new());
        assert_eq!(
            image_names(&[u64::MAX]).unwrap(),
            Vec::<(u64, String)>::new()
        );
        // Only the first IMAGE_NAMES_MAX ids are looked for.
        let mut many = vec![u64::MAX; IMAGE_NAMES_MAX];
        many.push(me);
        assert!(image_names(&many).unwrap().is_empty());
    }

    /// Item 434: a corrupt snapshot gives an error, never a panic or a read out of bounds.
    #[test]
    fn a_malformed_snapshot_gives_an_error_when_names_are_read() {
        let garbage = vec![0xFFu8; 64];
        let snapshot = ProcessSnapshot::new(&garbage, 0);
        assert!(names_of(&snapshot, &[4]).is_err());
        assert_eq!(
            names_of(&ProcessSnapshot::new(&[], 0), &[4]).unwrap(),
            Vec::new()
        );
    }

    #[test]
    fn os_a_reader_reuses_its_buffer_across_snapshots() {
        let Ok(mut reader) = ProcessReader::new() else {
            assert!(!layout_allowed(os_version().unwrap().build));
            return;
        };
        let me = u64::from(std::process::id());
        let mut capacities = Vec::new();
        for _ in 0..3 {
            let snap = reader.snapshot().unwrap();
            let mine = snap
                .iter()
                .map(Result::unwrap)
                .find(|p| p.info.pid == me)
                .expect("own process listed");
            assert_eq!(mine.threads().count(), mine.info.thread_count as usize);
            capacities.push(reader.capacity());
        }
        assert!(
            capacities.windows(2).all(|w| w[0] == w[1]),
            "{capacities:?}"
        );
    }

    #[test]
    fn os_memory_lists_and_own_image_name() {
        if !layout_allowed(os_version().unwrap().build) {
            return;
        }
        let m = memory_lists().unwrap();
        assert!(m.zero_pages + m.free_pages + m.standby_by_priority.iter().sum::<u64>() > 0);
        let name = process_image_name(u64::from(std::process::id())).unwrap();
        assert!(name.starts_with("\\Device\\"), "NT path expected");
        assert!(name.to_ascii_lowercase().ends_with(".exe"));
    }
}
