//! Named pipes (ipc.md §3-§5): server instances and client handles in byte mode with overlapped I/O and
//! timeouts, and the identity checks of both ends.
//!
//! - Server instances: `CreateNamedPipeW` with an explicit security descriptor, `PIPE_REJECT_REMOTE_CLIENTS`,
//!   byte mode, bounded buffers, and `FILE_FLAG_FIRST_PIPE_INSTANCE` for the first instance (a name held by
//!   another process then fails with `ERROR_ACCESS_DENIED`).
//! - Clients: `CreateFileW` with `GENERIC_READ | FILE_WRITE_DATA` and `SECURITY_SQOS_PRESENT |
//!   SECURITY_IDENTIFICATION`, so a squatting server obtains at most an identification-level token.
//! - Server authentication by the client: the owner of the pipe ([`Pipe::owner_sid`], the descriptor read
//!   through the handle) and the server process id ([`Pipe::server_process_id`]).
//! - Client identity on the server: [`Pipe::client_token`], a checked `ImpersonateNamedPipeClient` +
//!   `OpenThreadToken` + `RevertToSelf` sequence (the token is identification level at most), and
//!   [`Pipe::client_session_id`].
//!
//! Every read and write has a timeout; an operation still pending when the handle is dropped is cancelled
//! and waited for before its buffer and `OVERLAPPED` are freed. A thread that waits for a client or for data
//! can wait for a stop request as well ([`StopEvent`], [`Pipe::connect_until`], [`Pipe::read_until`]): it then
//! wakes up for the client, the data, the time-out or the stop, and not every 50 ms to look at a flag. A thread
//! that waits for a delay or for another process or thread to end waits for the stop as well ([`StopEvent::wait`],
//! [`StopEvent::wait_for`]). A thread that also has something to do when another thread says so (a frame to push)
//! waits for a wake-up beside the data and the stop ([`WakeEvent`], [`Pipe::read_or_wake`]).

#![deny(
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    clippy::unwrap_used
)]

use crate::bytes::wide_z;
use crate::error::{CodeKind, Error, Result};
use crate::sddl::SecurityDescriptor;
use crate::secdesc;
use crate::token::{Token, revert_or_abort};
use std::cell::UnsafeCell;
use std::os::windows::io::{AsHandle, AsRawHandle, BorrowedHandle, FromRawHandle, OwnedHandle};
use std::time::{Duration, Instant};
use windows_sys::Win32::Foundation::{
    ERROR_BROKEN_PIPE, ERROR_IO_INCOMPLETE, ERROR_IO_PENDING, ERROR_NO_DATA,
    ERROR_OPERATION_ABORTED, ERROR_PIPE_BUSY, ERROR_PIPE_CONNECTED, ERROR_PIPE_NOT_CONNECTED,
    GENERIC_READ, GetLastError, HANDLE, INVALID_HANDLE_VALUE, WAIT_ABANDONED_0, WAIT_OBJECT_0,
    WAIT_TIMEOUT,
};
use windows_sys::Win32::Security::{SECURITY_ATTRIBUTES, TOKEN_QUERY};
use windows_sys::Win32::Storage::FileSystem::{
    CreateFileW, FILE_FLAG_FIRST_PIPE_INSTANCE, FILE_FLAG_OVERLAPPED, FILE_SHARE_NONE,
    FILE_WRITE_DATA, OPEN_EXISTING, PIPE_ACCESS_DUPLEX, ReadFile, SECURITY_IDENTIFICATION,
    SECURITY_SQOS_PRESENT, WriteFile,
};
use windows_sys::Win32::System::IO::{CancelIoEx, GetOverlappedResult, OVERLAPPED};
use windows_sys::Win32::System::Pipes::{
    ConnectNamedPipe, CreateNamedPipeW, DisconnectNamedPipe, GetNamedPipeClientProcessId,
    GetNamedPipeClientSessionId, GetNamedPipeServerProcessId, ImpersonateNamedPipeClient,
    PIPE_READMODE_BYTE, PIPE_REJECT_REMOTE_CLIENTS, PIPE_TYPE_BYTE, PIPE_WAIT, WaitNamedPipeW,
};
use windows_sys::Win32::System::Threading::{
    CreateEventW, GetCurrentThread, INFINITE, OpenThreadToken, SetEvent, WaitForMultipleObjects,
    WaitForSingleObject,
};

/// Prefix of local pipe paths.
pub const LOCAL_PREFIX: &str = r"\\.\pipe\";
/// Access requested by every Perfy client: `GENERIC_READ | FILE_WRITE_DATA` (never `GENERIC_WRITE`, whose
/// `FILE_APPEND_DATA` bit is `FILE_CREATE_PIPE_INSTANCE`).
pub const CLIENT_ACCESS: u32 = GENERIC_READ | FILE_WRITE_DATA;
/// Longest pipe name accepted (without the prefix).
pub const MAX_NAME: usize = 200;
/// Largest single read.
pub const READ_CHUNK: usize = 64 * 1024;
/// The write buffer a pipe keeps between two writes, bytes at most (R476-B7): the pipe buffer's size, so that the
/// small messages of [`Pipe::write_all`] reuse it and a large message's copy is freed once written. A buffer handed
/// over to [`Pipe::write_owned`] above this size is freed whole once written (item 595): the next `write_owned`
/// replaces the slot's buffer, so a buffer shrunk to this size would be freed unused.
pub const WRITE_KEPT: usize = 64 * 1024;
/// How long one wait step lasts while a connect or a client open polls for a stop request or a free
/// instance.
const POLL: Duration = Duration::from_millis(50);

/// A stop request that ends a wait at once: a manual-reset event, raised once and never lowered, so a thread
/// that starts to wait after [`StopEvent::set`] sees it too. A thread that waits for a pipe waits for it as well
/// ([`Pipe::connect_until`], [`Pipe::read_until`]) instead of looking at a flag every [`POLL`] (item 255).
#[derive(Debug)]
pub struct StopEvent {
    event: OwnedHandle,
}

impl StopEvent {
    pub fn new() -> Result<StopEvent> {
        // SAFETY: no security attributes and no name; a manual-reset event, initially non-signalled.
        let event = unsafe { CreateEventW(std::ptr::null(), 1, 0, std::ptr::null()) };
        if event.is_null() {
            return Err(Error::last("CreateEventW"));
        }
        Ok(StopEvent {
            // SAFETY: `event` is a handle just created and owned by nobody else.
            event: unsafe { OwnedHandle::from_raw_handle(event) },
        })
    }

    /// Raises the stop: every wait on it ends, the ones in progress and the later ones.
    pub fn set(&self) -> Result<()> {
        // SAFETY: the event handle is owned by `self` and live.
        let ok = unsafe { SetEvent(self.event.as_raw_handle()) };
        if ok == 0 {
            return Err(Error::last("SetEvent"));
        }
        Ok(())
    }

    /// Whether the stop was raised. A failed query counts as raised: the caller stops instead of waiting for a
    /// request it could no longer see.
    pub fn is_set(&self) -> bool {
        // SAFETY: the event handle is owned by `self` and live; a zero time-out only reads its state.
        let r = unsafe { WaitForSingleObject(self.event.as_raw_handle(), 0) };
        r != WAIT_TIMEOUT
    }

    /// Waits up to `timeout` for the stop: `Ok(true)` once it is raised (at once when it already was), `Ok(false)`
    /// after the time-out (item 255: a thread that waits out a delay ends it on the stop instead of looking at a
    /// flag every few milliseconds).
    pub fn wait(&self, timeout: Duration) -> Result<bool> {
        // SAFETY: the event handle is owned by `self` and live for the call.
        let r = unsafe { WaitForSingleObject(self.event.as_raw_handle(), millis(timeout)) };
        match r {
            WAIT_OBJECT_0 => Ok(true),
            WAIT_TIMEOUT => Ok(false),
            _ => Err(Error::last("WaitForSingleObject")),
        }
    }

    /// Waits until `object` is signalled (a process or a thread that ended) or the stop is raised, at most `timeout`
    /// (`None`: without a time-out), instead of looking at both in turns (item 255). An object signalled when the
    /// stop is raised as well gives [`Waited::Completed`].
    pub fn wait_for(
        &self,
        object: BorrowedHandle<'_>,
        timeout: Option<Duration>,
    ) -> Result<Waited> {
        wait_either(object, self, timeout)
    }

    /// The event handle, for a wait in another module of this crate (a window's message loop).
    pub(crate) fn raw(&self) -> HANDLE {
        self.event.as_raw_handle()
    }
}

/// A wake-up request for one waiting thread (item 255): an auto-reset event. Whoever changes a state the thread
/// reads (a frame to push, settings to send) raises it after the change; the thread reads the state after every
/// wake-up and before every wait ([`Pipe::read_or_wake`]). A wake-up raised before the wait stays up and ends that
/// wait at once, so none is lost; several raised before the wait count once; the wait that ends on it lowers it.
#[derive(Debug)]
pub struct WakeEvent {
    event: OwnedHandle,
}

impl WakeEvent {
    pub fn new() -> Result<WakeEvent> {
        // SAFETY: no security attributes and no name; an auto-reset event, initially non-signalled.
        let event = unsafe { CreateEventW(std::ptr::null(), 0, 0, std::ptr::null()) };
        if event.is_null() {
            return Err(Error::last("CreateEventW"));
        }
        Ok(WakeEvent {
            // SAFETY: `event` is a handle just created and owned by nobody else.
            event: unsafe { OwnedHandle::from_raw_handle(event) },
        })
    }

    /// Raises the wake-up: the waiting thread's wait ends, or its next one when it is not waiting.
    pub fn wake(&self) -> Result<()> {
        // SAFETY: the event handle is owned by `self` and live.
        let ok = unsafe { SetEvent(self.event.as_raw_handle()) };
        if ok == 0 {
            return Err(Error::last("SetEvent"));
        }
        Ok(())
    }
}

/// The most handles one `WaitForMultipleObjects` takes (`MAXIMUM_WAIT_OBJECTS`).
const MAX_WAIT_OBJECTS: u32 = 64;

/// Waits until one of `objects` is signalled, up to `timeout` (`None`: without a time-out): the index of the
/// signalled one (the lowest when several are), or `None` after the time-out. Only the object that ends the wait has
/// its state changed (an auto-reset event lowered, a mutex owned); a mutex its owner left counts as signalled.
fn wait_any(objects: &[BorrowedHandle<'_>], timeout: Option<Duration>) -> Result<Option<usize>> {
    let handles: Vec<HANDLE> = objects.iter().map(AsRawHandle::as_raw_handle).collect();
    let count = u32::try_from(handles.len())
        .ok()
        .filter(|n| (1..=MAX_WAIT_OBJECTS).contains(n))
        .ok_or(Error::Malformed {
            api: "WaitForMultipleObjects",
            what: "no handle or too many handles to wait for",
        })?;
    let ms = timeout.map_or(INFINITE, millis);
    // SAFETY: every handle is borrowed from its owner for the call (the `BorrowedHandle` lifetimes), so all stay
    // live; `handles` holds exactly `count` of them; the call waits for any one (no wait-all) and changes no memory.
    let r = unsafe { WaitForMultipleObjects(count, handles.as_ptr(), 0, ms) };
    if r == WAIT_TIMEOUT {
        return Ok(None);
    }
    let index = if r.wrapping_sub(WAIT_OBJECT_0) < count {
        r.wrapping_sub(WAIT_OBJECT_0)
    } else if r.wrapping_sub(WAIT_ABANDONED_0) < count {
        r.wrapping_sub(WAIT_ABANDONED_0)
    } else {
        return Err(Error::last("WaitForMultipleObjects"));
    };
    usize::try_from(index)
        .map(Some)
        .map_err(|_| Error::Malformed {
            api: "WaitForMultipleObjects",
            what: "index out of range",
        })
}

/// How [`Pipe::read_or_wake`] ended.
#[derive(Debug, PartialEq, Eq)]
pub enum ReadWait<'a> {
    /// What [`Pipe::read`] gives: data, the time-out (the read stays pending) or the end of the pipe.
    Read(ReadOutcome<'a>),
    /// The stop was raised; the read stays pending.
    Stopped,
    /// The wake-up was raised (this wait lowered it); the read stays pending.
    Woken,
}

/// How a wait for an operation or an object and a [`StopEvent`] ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Waited {
    /// The operation completed or the object was signalled (also when the stop was raised at the same time).
    Completed,
    Stopped,
    TimedOut,
}

/// Waits for `first` or `stop`, up to `timeout` (`None`: without a time-out); `first` wins when both are signalled.
fn wait_either(
    first: BorrowedHandle<'_>,
    stop: &StopEvent,
    timeout: Option<Duration>,
) -> Result<Waited> {
    let handles = [first.as_raw_handle(), stop.event.as_raw_handle()];
    let ms = timeout.map_or(INFINITE, millis);
    // SAFETY: `first` is borrowed and `stop` owns its event, so both handles stay live for the call; the array holds
    // exactly the two handles passed as the count; the call waits for either (no wait-all) and changes no memory.
    let r = unsafe { WaitForMultipleObjects(2, handles.as_ptr(), 0, ms) };
    match r {
        // A mutex its owner left without releasing it is signalled (and now owned): it counts as the first.
        WAIT_OBJECT_0 | WAIT_ABANDONED_0 => Ok(Waited::Completed),
        WAIT_TIMEOUT => Ok(Waited::TimedOut),
        // WAIT_OBJECT_0 + 1: the second handle. Any other value is a failure.
        r if r == WAIT_OBJECT_0.wrapping_add(1) => Ok(Waited::Stopped),
        _ => Err(Error::last("WaitForMultipleObjects")),
    }
}

/// Settings of a server instance.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ServerOptions {
    /// `FILE_FLAG_FIRST_PIPE_INSTANCE`: fail if the name exists.
    pub first_instance: bool,
    /// `nMaxInstances` (1-254); must be the same for every instance of a name.
    pub max_instances: u32,
    /// Output buffer size in bytes (advisory).
    pub out_buffer: u32,
    /// Input buffer size in bytes (advisory).
    pub in_buffer: u32,
}

/// True for the codes a pipe gives once the other end is gone.
pub fn is_disconnect(e: &Error) -> bool {
    matches!(
        e.code(),
        Some((
            CodeKind::Win32,
            ERROR_BROKEN_PIPE | ERROR_NO_DATA | ERROR_PIPE_NOT_CONNECTED
        ))
    )
}

/// What a read gave.
#[derive(Debug, PartialEq, Eq)]
pub enum ReadOutcome<'a> {
    /// Bytes received (possibly empty).
    Data(&'a [u8]),
    /// Nothing arrived within the timeout; the read stays pending and is continued by the next call.
    TimedOut,
    /// The other end closed the pipe.
    Closed,
}

fn check_name(name: &str) -> Result<()> {
    if name.is_empty() || name.len() > MAX_NAME || name.contains(['\0', '\\', '/']) {
        return Err(Error::Malformed {
            api: "CreateNamedPipeW",
            what: "pipe name empty, too long or with a separator",
        });
    }
    Ok(())
}

/// `now + timeout`, saturated at about a year.
pub(crate) fn deadline_after(timeout: Duration) -> Instant {
    let now = Instant::now();
    now.checked_add(timeout)
        .or_else(|| now.checked_add(Duration::from_secs(365 * 86_400)))
        .unwrap_or(now)
}

fn millis(d: Duration) -> u32 {
    u32::try_from(d.as_millis())
        .unwrap_or(u32::MAX - 1)
        .min(u32::MAX - 1)
}

/// One overlapped operation slot: its `OVERLAPPED`, manual-reset event and buffer. The `OVERLAPPED` is boxed
/// so that its address stays fixed while an operation is pending; neither it nor the buffer is touched from
/// Rust until the operation has completed.
struct Op {
    ov: Box<UnsafeCell<OVERLAPPED>>,
    event: OwnedHandle,
    buf: Vec<u8>,
    pending: bool,
}

impl Op {
    fn new(capacity: usize) -> Result<Op> {
        // SAFETY: no security attributes and no name; a manual-reset event, initially non-signalled.
        let event = unsafe { CreateEventW(std::ptr::null(), 1, 0, std::ptr::null()) };
        if event.is_null() {
            return Err(Error::last("CreateEventW"));
        }
        Ok(Op {
            ov: Box::new(UnsafeCell::new(OVERLAPPED::default())),
            // SAFETY: `event` is a handle just created and owned by nobody else.
            event: unsafe { OwnedHandle::from_raw_handle(event) },
            buf: vec![0; capacity],
            pending: false,
        })
    }

    /// Prepares the `OVERLAPPED` for a new operation. An operation still pending on this slot is cancelled
    /// and waited for first, so that its `OVERLAPPED` and buffer are never reused while the kernel holds
    /// them (SG1A-F11).
    fn fresh(&mut self, handle: HANDLE) -> *mut OVERLAPPED {
        self.cancel(handle);
        *self.ov.get_mut() = OVERLAPPED {
            hEvent: self.event.as_raw_handle(),
            ..OVERLAPPED::default()
        };
        self.ov.get()
    }

    /// Waits up to `timeout` for the event; true once signalled.
    fn wait(&self, timeout: Duration) -> Result<bool> {
        // SAFETY: the event handle is owned by `self` and live.
        let r = unsafe { WaitForSingleObject(self.event.as_raw_handle(), millis(timeout)) };
        match r {
            WAIT_OBJECT_0 => Ok(true),
            WAIT_TIMEOUT => Ok(false),
            _ => Err(Error::last("WaitForSingleObject")),
        }
    }

    /// Waits for the event or for `stop`, up to `timeout` (`None`: without a time-out). A completed operation
    /// wins over a stop raised at the same time, so its result is never left unread.
    fn wait_or(&self, timeout: Option<Duration>, stop: &StopEvent) -> Result<Waited> {
        wait_either(self.event.as_handle(), stop, timeout)
    }

    /// The result of the completed (or, with `block`, the pending) operation: bytes transferred or the
    /// Win32 error code. Marks the slot free, unless the operation is still in progress
    /// (`ERROR_IO_INCOMPLETE` without `block`): it then stays pending (SG1A-F10).
    fn result(&mut self, handle: HANDLE, block: bool) -> std::result::Result<u32, u32> {
        let mut n = 0u32;
        // SAFETY: `handle` is the pipe the operation was started on and `ov` its OVERLAPPED, still at the same
        // address; with `block` the call waits for the operation to finish, otherwise the event was signalled.
        let ok = unsafe { GetOverlappedResult(handle, self.ov.get(), &mut n, i32::from(block)) };
        if ok == 0 {
            // SAFETY: reads the calling thread's last-error value; no preconditions.
            let code = unsafe { GetLastError() };
            if block || code != ERROR_IO_INCOMPLETE {
                self.pending = false;
            }
            Err(code)
        } else {
            self.pending = false;
            Ok(n)
        }
    }

    /// Cancels a pending operation and waits until the OS no longer uses its buffer.
    fn cancel(&mut self, handle: HANDLE) {
        if !self.pending {
            return;
        }
        // SAFETY: `handle` is live and `ov` identifies the pending operation; a failure (already completed)
        // is harmless because the blocking result below waits for completion either way.
        unsafe { CancelIoEx(handle, self.ov.get()) };
        let _ = self.result(handle, true);
    }

    /// Replaces the slot's buffer with `data` and returns the old one, once an operation still pending on it is
    /// cancelled and waited for (SG1A-F10, item 539): the old buffer is never freed while the OS reads it.
    fn replace_buf(&mut self, handle: HANDLE, data: Vec<u8>) -> Vec<u8> {
        self.cancel(handle);
        std::mem::replace(&mut self.buf, data)
    }
}

// SAFETY: the raw pointer inside OVERLAPPED is the event handle owned by the same `Op`; kernel handles and
// the boxed OVERLAPPED and buffer may be used from any thread, and `Op` has no thread-affine state. It is not
// `Sync`: operations take `&mut self`.
unsafe impl Send for Op {}

/// A named-pipe handle, server instance or client, with one read and one write slot.
pub struct Pipe {
    handle: OwnedHandle,
    read: Op,
    write: Op,
}

impl Pipe {
    fn from_handle(handle: HANDLE) -> Result<Pipe> {
        // SAFETY: `handle` is a valid pipe handle just opened or created and owned by nobody else.
        let handle = unsafe { OwnedHandle::from_raw_handle(handle) };
        Ok(Pipe {
            handle,
            read: Op::new(READ_CHUNK)?,
            write: Op::new(0)?,
        })
    }

    fn raw(&self) -> HANDLE {
        self.handle.as_raw_handle()
    }

    /// The handle, for descriptor reads.
    pub fn handle(&self) -> BorrowedHandle<'_> {
        self.handle.as_handle()
    }

    /// Creates a server instance of `\\.\pipe\<name>` with the descriptor `sd` (`None`: the default
    /// descriptor of the caller's token, for squatter tests only).
    pub fn create_server(
        name: &str,
        sd: Option<&mut SecurityDescriptor>,
        options: &ServerOptions,
    ) -> Result<Pipe> {
        check_name(name)?;
        let path = wide_z(&format!("{LOCAL_PREFIX}{name}"));
        let mut open_mode = PIPE_ACCESS_DUPLEX | FILE_FLAG_OVERLAPPED;
        if options.first_instance {
            open_mode |= FILE_FLAG_FIRST_PIPE_INSTANCE;
        }
        let pipe_mode =
            PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS;
        let attributes: Option<SECURITY_ATTRIBUTES> = sd.map(|sd| sd.attributes());
        let sa_ptr = attributes
            .as_ref()
            .map_or(std::ptr::null(), std::ptr::from_ref);
        // SAFETY: `path` is a NUL-terminated UTF-16 string; `sa_ptr` is null or points to attributes whose
        // descriptor is borrowed (through `sd`) for the whole call; the other arguments are plain values.
        let h = unsafe {
            CreateNamedPipeW(
                path.as_ptr(),
                open_mode,
                pipe_mode,
                options.max_instances.clamp(1, 254),
                options.out_buffer,
                options.in_buffer,
                0,
                sa_ptr,
            )
        };
        if h == INVALID_HANDLE_VALUE || h.is_null() {
            return Err(Error::last("CreateNamedPipeW"));
        }
        Pipe::from_handle(h)
    }

    /// Starts a connect on a server instance: `true` when a client is connected already, `false` when the
    /// connect is pending on the read slot.
    fn begin_connect(&mut self) -> Result<bool> {
        let h = self.raw();
        let ov = self.read.fresh(h);
        // SAFETY: the handle is a live server instance in overlapped mode; `ov` stays at a fixed address and
        // is not touched until the operation completes or is cancelled.
        let ok = unsafe { ConnectNamedPipe(self.raw(), ov) };
        if ok == 0 {
            // SAFETY: reads the calling thread's last-error value; no preconditions.
            match unsafe { GetLastError() } {
                ERROR_PIPE_CONNECTED => return Ok(true),
                ERROR_IO_PENDING => {}
                code => return Err(Error::win32("ConnectNamedPipe", code)),
            }
        }
        self.read.pending = true;
        Ok(false)
    }

    /// The result of a connect whose event was signalled.
    fn end_connect(&mut self) -> Result<bool> {
        let h = self.raw();
        match self.read.result(h, false) {
            Ok(_) => Ok(true),
            Err(code) => Err(Error::win32("ConnectNamedPipe", code)),
        }
    }

    /// Waits for a client on a server instance. Returns false if `stop` became true first (the wait is
    /// cancelled). `ERROR_NO_DATA` (a client connected and left already) is returned as an error; the caller
    /// calls [`Pipe::disconnect`] and connects again. `stop` is asked every 50 ms: a caller with a
    /// [`StopEvent`] uses [`Pipe::connect_until`], which does not wake up meanwhile.
    pub fn connect(&mut self, stop: &dyn Fn() -> bool) -> Result<bool> {
        if self.begin_connect()? {
            return Ok(true);
        }
        loop {
            if self.read.wait(POLL)? {
                return self.end_connect();
            }
            if stop() {
                let h = self.raw();
                self.read.cancel(h);
                return Ok(false);
            }
        }
    }

    /// [`Pipe::connect`] without a time-out: waits until a client connects or `stop` is raised (false; the
    /// wait is cancelled), and wakes up for nothing else (item 255). A client that connected is returned even
    /// when the stop is raised at the same time; the caller then looks at its stop request as before.
    pub fn connect_until(&mut self, stop: &StopEvent) -> Result<bool> {
        if self.begin_connect()? {
            return Ok(true);
        }
        match self.read.wait_or(None, stop) {
            Ok(Waited::Completed) => self.end_connect(),
            Ok(Waited::Stopped | Waited::TimedOut) => {
                let h = self.raw();
                self.read.cancel(h);
                Ok(false)
            }
            Err(e) => {
                // No connect is left in flight on the slot after a failed wait.
                let h = self.raw();
                self.read.cancel(h);
                Err(e)
            }
        }
    }

    /// Ends the current connection of a server instance (unread data is discarded).
    pub fn disconnect(&mut self) -> Result<()> {
        let h = self.raw();
        self.read.cancel(h);
        self.write.cancel(h);
        // SAFETY: the handle is a live server instance.
        let ok = unsafe { DisconnectNamedPipe(h) };
        if ok == 0 {
            return Err(Error::last("DisconnectNamedPipe"));
        }
        Ok(())
    }

    /// Opens `\\.\pipe\<name>` as a client with [`CLIENT_ACCESS`], waiting up to `timeout` for a free
    /// instance.
    pub fn open_client(name: &str, timeout: Duration) -> Result<Pipe> {
        check_name(name)?;
        Pipe::open_path(&format!("{LOCAL_PREFIX}{name}"), CLIENT_ACCESS, timeout)
    }

    /// Opens a full pipe path (`\\<server>\pipe\<name>`) as a client with `access`, always with
    /// identification-level SQOS; tests use it for the remote-rejection and access-mask checks.
    pub fn open_path(path: &str, access: u32, timeout: Duration) -> Result<Pipe> {
        let wide = wide_z(path);
        let deadline = deadline_after(timeout);
        loop {
            // SAFETY: `wide` is a NUL-terminated UTF-16 string; no security attributes and no template; the
            // flags request overlapped I/O and an identification-level token for the server.
            let h = unsafe {
                CreateFileW(
                    wide.as_ptr(),
                    access,
                    FILE_SHARE_NONE,
                    std::ptr::null(),
                    OPEN_EXISTING,
                    FILE_FLAG_OVERLAPPED | SECURITY_SQOS_PRESENT | SECURITY_IDENTIFICATION,
                    std::ptr::null_mut(),
                )
            };
            if h != INVALID_HANDLE_VALUE && !h.is_null() {
                return Pipe::from_handle(h);
            }
            let e = Error::last("CreateFileW");
            let now = Instant::now();
            if e.code() != Some((CodeKind::Win32, ERROR_PIPE_BUSY)) || now >= deadline {
                return Err(e);
            }
            let wait = deadline.saturating_duration_since(now).min(POLL);
            // SAFETY: `wide` is a NUL-terminated UTF-16 string; a timeout is not an error here.
            unsafe { WaitNamedPipeW(wide.as_ptr(), millis(wait).max(1)) };
        }
    }

    /// Starts a read unless one is pending. `true`: the other end closed the pipe already, no read is pending.
    fn begin_read(&mut self) -> Result<bool> {
        let h = self.raw();
        if self.read.pending {
            return Ok(false);
        }
        let ov = self.read.fresh(h);
        let cap = u32::try_from(self.read.buf.len()).unwrap_or(u32::MAX);
        // SAFETY: the buffer holds `cap` writable bytes and, like `ov`, is not touched until the read
        // completes or is cancelled (Drop cancels and waits); the handle is live.
        let ok = unsafe { ReadFile(h, self.read.buf.as_mut_ptr(), cap, std::ptr::null_mut(), ov) };
        if ok == 0 {
            // SAFETY: reads the calling thread's last-error value; no preconditions.
            match unsafe { GetLastError() } {
                ERROR_IO_PENDING => {}
                ERROR_BROKEN_PIPE | ERROR_PIPE_NOT_CONNECTED | ERROR_NO_DATA => return Ok(true),
                code => return Err(Error::win32("ReadFile", code)),
            }
        }
        self.read.pending = true;
        Ok(false)
    }

    /// Reads what is available, waiting up to `timeout`. A read that times out stays pending and is
    /// continued by the next call.
    pub fn read(&mut self, timeout: Duration) -> Result<ReadOutcome<'_>> {
        if self.begin_read()? {
            return Ok(ReadOutcome::Closed);
        }
        if !self.read.wait(timeout)? {
            return Ok(ReadOutcome::TimedOut);
        }
        self.end_read()
    }

    /// [`Pipe::read`] that also ends when `stop` is raised: `None` then, at once and without waiting for the
    /// time-out (item 255: a connection thread that waits for a request does not wake up to look at a flag). The
    /// read stays pending, as after a time-out, and is cancelled when the pipe is dropped. Data that arrived
    /// is returned even when the stop is raised at the same time.
    pub fn read_until(
        &mut self,
        timeout: Duration,
        stop: &StopEvent,
    ) -> Result<Option<ReadOutcome<'_>>> {
        if self.begin_read()? {
            return Ok(Some(ReadOutcome::Closed));
        }
        match self.read.wait_or(Some(timeout), stop)? {
            Waited::Completed => self.end_read().map(Some),
            Waited::TimedOut => Ok(Some(ReadOutcome::TimedOut)),
            Waited::Stopped => Ok(None),
        }
    }

    /// [`Pipe::read_until`] that also ends on `wake` (item 255): a connection thread that waits for a request and
    /// has something to push when another thread says so waits for the request, the time-out (`None`: none), the stop
    /// or the wake-up, and wakes up for nothing else. A completed read wins over a stop and a wake-up raised at the
    /// same time, and the stop over the wake-up; what did not end the wait stays raised for the next one. After a
    /// stop or a wake-up the read stays pending, as after a time-out: the next call continues it (no byte is lost or
    /// read twice) and dropping the pipe cancels it. Without `wake` it is [`Pipe::read_until`] with an optional
    /// time-out.
    pub fn read_or_wake(
        &mut self,
        timeout: Option<Duration>,
        stop: &StopEvent,
        wake: Option<&WakeEvent>,
    ) -> Result<ReadWait<'_>> {
        if self.begin_read()? {
            return Ok(ReadWait::Read(ReadOutcome::Closed));
        }
        let (read, stopped) = (self.read.event.as_handle(), stop.event.as_handle());
        let waited = match wake {
            Some(w) => wait_any(&[read, stopped, w.event.as_handle()], timeout)?,
            None => wait_any(&[read, stopped], timeout)?,
        };
        match waited {
            Some(0) => self.end_read().map(ReadWait::Read),
            Some(1) => Ok(ReadWait::Stopped),
            Some(_) => Ok(ReadWait::Woken),
            None => Ok(ReadWait::Read(ReadOutcome::TimedOut)),
        }
    }

    /// The outcome of a read whose event was signalled.
    fn end_read(&mut self) -> Result<ReadOutcome<'_>> {
        let h = self.raw();
        match self.read.result(h, false) {
            Ok(n) => {
                let n = usize::try_from(n).unwrap_or(0).min(self.read.buf.len());
                Ok(ReadOutcome::Data(self.read.buf.get(..n).unwrap_or(&[])))
            }
            Err(
                ERROR_BROKEN_PIPE
                | ERROR_PIPE_NOT_CONNECTED
                | ERROR_NO_DATA
                | ERROR_OPERATION_ABORTED,
            ) => Ok(ReadOutcome::Closed),
            Err(code) => Err(Error::win32("ReadFile", code)),
        }
    }

    /// Writes all of `data` within `timeout`. On a timeout the write is cancelled and
    /// `Error::Timeout{WriteFile}` returned; the stream may then hold a partial frame, so the caller closes
    /// the pipe. Afterwards the write slot keeps at most [`WRITE_KEPT`] bytes of buffer (R476-B7): it kept the
    /// size of the largest message written, up to a 16 MiB reply, for as long as the connection lasted.
    pub fn write_all(&mut self, data: &[u8], timeout: Duration) -> Result<()> {
        let h = self.raw();
        // A write left pending (none should be) is cancelled and waited for before its buffer is reused
        // (SG1A-F10).
        self.write.cancel(h);
        self.write.buf.clear();
        self.write.buf.extend_from_slice(data);
        let written = self.write_slot(deadline_after(timeout));
        self.trim_write_slot();
        written
    }

    /// [`Pipe::write_all`] of a buffer the pipe takes over instead of copying it (item 539): `data` becomes the write
    /// slot's buffer, so a reply of several MB is held once while it is written, not twice. Afterwards the slot
    /// keeps the buffer only when it holds at most [`WRITE_KEPT`] bytes; a larger one is freed whole (item 595).
    pub fn write_owned(&mut self, data: Vec<u8>, timeout: Duration) -> Result<()> {
        let h = self.raw();
        // A write left pending (none should be) is cancelled and waited for before its buffer is replaced
        // (SG1A-F10).
        drop(self.write.replace_buf(h, data));
        let written = self.write_slot(deadline_after(timeout));
        self.free_large_write_slot();
        written
    }

    /// Frees the write slot's buffer beyond [`WRITE_KEPT`] bytes (R476-B7).
    fn trim_write_slot(&mut self) {
        // No operation is pending here (completed, or cancelled and waited for), so the buffer may move.
        if !self.write.pending && self.write.buf.capacity() > WRITE_KEPT {
            self.write.buf.clear();
            self.write.buf.shrink_to(WRITE_KEPT);
        }
    }

    /// Frees the write slot's buffer whole when it holds more than [`WRITE_KEPT`] bytes (item 595): after
    /// [`Pipe::write_owned`], whose next call replaces the buffer, a buffer shrunk as [`Pipe::trim_write_slot`] does
    /// would cost a reallocation and then be freed unused.
    fn free_large_write_slot(&mut self) {
        // No operation is pending here (completed, or cancelled and waited for), so the buffer may be freed.
        if !self.write.pending && self.write.buf.capacity() > WRITE_KEPT {
            self.write.buf = Vec::new();
        }
    }

    /// The capacity of the write slot's buffer, for tests.
    #[cfg(test)]
    fn write_capacity(&self) -> usize {
        self.write.buf.capacity()
    }

    /// Writes the write slot's whole buffer by `deadline` ([`Pipe::write_all`], [`Pipe::write_owned`]).
    fn write_slot(&mut self, deadline: Instant) -> Result<()> {
        let h = self.raw();
        let mut done = 0usize;
        while done < self.write.buf.len() {
            let rest = self.write.buf.get(done..).unwrap_or(&[]);
            let len = u32::try_from(rest.len()).unwrap_or(u32::MAX);
            let ptr = rest.as_ptr();
            let ov = self.write.fresh(h);
            // SAFETY: `ptr` points to `len` readable bytes of the slot's buffer, which is not modified until
            // the write completes or is cancelled; `ov` stays at a fixed address; the handle is live.
            let ok = unsafe { WriteFile(h, ptr, len, std::ptr::null_mut(), ov) };
            if ok == 0 {
                // SAFETY: reads the calling thread's last-error value; no preconditions.
                match unsafe { GetLastError() } {
                    ERROR_IO_PENDING => {}
                    code => return Err(Error::win32("WriteFile", code)),
                }
            }
            self.write.pending = true;
            let remaining = deadline.saturating_duration_since(Instant::now());
            // A failed wait leaves no write in flight on the buffer (SG1A-F10).
            let signalled = match self.write.wait(remaining) {
                Ok(s) => s,
                Err(e) => {
                    self.write.cancel(h);
                    return Err(e);
                }
            };
            if !signalled {
                self.write.cancel(h);
                return Err(Error::Timeout { api: "WriteFile" });
            }
            match self.write.result(h, false) {
                Ok(0) => {
                    return Err(Error::Malformed {
                        api: "WriteFile",
                        what: "no byte written",
                    });
                }
                Ok(n) => done = done.saturating_add(usize::try_from(n).unwrap_or(0)),
                Err(code) => return Err(Error::win32("WriteFile", code)),
            }
        }
        Ok(())
    }

    /// Process id of the server end (client side).
    pub fn server_process_id(&self) -> Result<u32> {
        let mut pid = 0u32;
        // SAFETY: the handle is a live pipe handle; `pid` is a valid out pointer.
        let ok = unsafe { GetNamedPipeServerProcessId(self.raw(), &mut pid) };
        if ok == 0 {
            return Err(Error::last("GetNamedPipeServerProcessId"));
        }
        Ok(pid)
    }

    /// Process id of the client end (server side; diagnostics only, never authentication).
    pub fn client_process_id(&self) -> Result<u32> {
        let mut pid = 0u32;
        // SAFETY: the handle is a live pipe handle; `pid` is a valid out pointer.
        let ok = unsafe { GetNamedPipeClientProcessId(self.raw(), &mut pid) };
        if ok == 0 {
            return Err(Error::last("GetNamedPipeClientProcessId"));
        }
        Ok(pid)
    }

    /// Session id of the client end (server side).
    pub fn client_session_id(&self) -> Result<u32> {
        let mut session = 0u32;
        // SAFETY: the handle is a live pipe handle; `session` is a valid out pointer.
        let ok = unsafe { GetNamedPipeClientSessionId(self.raw(), &mut session) };
        if ok == 0 {
            return Err(Error::last("GetNamedPipeClientSessionId"));
        }
        Ok(session)
    }

    /// The owner SID of the pipe, from its security descriptor read through this handle (the client
    /// opened it with `GENERIC_READ`, which includes `READ_CONTROL`).
    pub fn owner_sid(&self) -> Result<String> {
        let bytes = secdesc::read(self.handle())?;
        secdesc::parse(&bytes)
            .and_then(|d| d.owner)
            .ok_or(Error::Malformed {
                api: "GetKernelObjectSecurity",
                what: "no owner in the pipe's descriptor",
            })
    }

    /// The client's token (server side), through a checked `ImpersonateNamedPipeClient` + `OpenThreadToken` +
    /// `RevertToSelf` sequence. The client must have written data first (`ERROR_CANNOT_IMPERSONATE`
    /// otherwise). A client that opened with identification SQOS yields an identification-level token.
    pub fn client_token(&self) -> Result<Token> {
        // SAFETY: the handle is a live, connected server instance; the impersonation is reverted below on
        // every path before this function returns.
        let ok = unsafe { ImpersonateNamedPipeClient(self.raw()) };
        if ok == 0 {
            return Err(Error::last("ImpersonateNamedPipeClient"));
        }
        let mut raw: HANDLE = std::ptr::null_mut();
        // SAFETY: returns the pseudo-handle of the calling thread; no preconditions.
        let thread = unsafe { GetCurrentThread() };
        // SAFETY: the pseudo-handle of the current thread is valid; the token is opened with the process's
        // own security context (OpenAsSelf), as an identification-level token cannot open objects; `raw` is
        // a valid out pointer.
        let ok = unsafe { OpenThreadToken(thread, TOKEN_QUERY, 1, &mut raw) };
        let opened = if ok == 0 {
            Err(Error::last("OpenThreadToken"))
        } else {
            // SAFETY: `raw` is a token handle just opened and owned by nobody else.
            Ok(unsafe { OwnedHandle::from_raw_handle(raw) })
        };
        revert_or_abort();
        opened.map(Token::from_owned)
    }
}

impl Drop for Pipe {
    fn drop(&mut self) {
        let h = self.raw();
        self.read.cancel(h);
        self.write.cancel(h);
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::indexing_slicing)]
mod tests {
    use super::*;
    use crate::token::{ImpersonationLevel, process_user_sid};
    use windows_sys::Win32::Foundation::{ERROR_ACCESS_DENIED, GENERIC_WRITE};

    /// A unique test pipe name (`perfy-test-<random>`).
    fn test_name() -> String {
        use std::hash::{BuildHasher, Hasher};
        let mut h = std::collections::hash_map::RandomState::new().build_hasher();
        h.write_u128(Instant::now().elapsed().as_nanos());
        h.write_u32(std::process::id());
        let a = h.finish();
        let mut h = std::collections::hash_map::RandomState::new().build_hasher();
        h.write_u64(a);
        format!("perfy-test-{a:016x}{:016x}", h.finish())
    }

    fn console_sd(me: &str) -> SecurityDescriptor {
        SecurityDescriptor::from_sddl(&format!(
            "O:{me}D:P(A;;FA;;;{me})(A;;0x0012008B;;;S-1-5-18)"
        ))
        .unwrap()
    }

    const OPTIONS: ServerOptions = ServerOptions {
        first_instance: true,
        max_instances: 4,
        out_buffer: 4096,
        in_buffer: 4096,
    };

    fn server(name: &str) -> Pipe {
        let me = process_user_sid().unwrap();
        Pipe::create_server(name, Some(&mut console_sd(&me)), &OPTIONS).unwrap()
    }

    /// Accepts one client on another thread and returns the server instance.
    fn accept(mut s: Pipe) -> std::thread::JoinHandle<Pipe> {
        std::thread::spawn(move || {
            assert!(s.connect(&|| false).unwrap());
            s
        })
    }

    fn read_exact(p: &mut Pipe, n: usize) -> Vec<u8> {
        let mut got = Vec::new();
        while got.len() < n {
            match p.read(Duration::from_secs(5)).unwrap() {
                ReadOutcome::Data(d) => got.extend_from_slice(d),
                other => panic!("{other:?} after {} bytes", got.len()),
            }
        }
        got
    }

    #[test]
    fn os_bytes_cross_in_both_directions_and_both_ends_identify_each_other() {
        let name = test_name();
        let accepted = accept(server(&name));
        let mut client = Pipe::open_client(&name, Duration::from_secs(5)).unwrap();
        let mut srv = accepted.join().unwrap();
        client.write_all(b"hello", Duration::from_secs(5)).unwrap();
        assert_eq!(read_exact(&mut srv, 5), b"hello");
        let big = vec![7u8; 200_000];
        let writer = std::thread::spawn(move || {
            srv.write_all(&big, Duration::from_secs(10)).unwrap();
            srv
        });
        assert_eq!(read_exact(&mut client, 200_000).len(), 200_000);
        let srv = writer.join().unwrap();
        let me = process_user_sid().unwrap();
        assert_eq!(client.owner_sid().unwrap(), me);
        assert_eq!(client.server_process_id().unwrap(), std::process::id());
        assert_eq!(srv.client_process_id().unwrap(), std::process::id());
        let token = srv.client_token().unwrap();
        assert_eq!(token.user_sid().unwrap(), me);
        assert_eq!(
            token.impersonation_level().unwrap(),
            ImpersonationLevel::Identification,
            "SQOS identification: the server never gets more"
        );
        srv.client_session_id().unwrap();
        drop(srv);
        assert_eq!(
            client.read(Duration::from_secs(5)).unwrap(),
            ReadOutcome::Closed
        );
    }

    #[test]
    fn os_a_second_first_instance_is_refused_with_access_denied() {
        let name = test_name();
        let _first = server(&name);
        let me = process_user_sid().unwrap();
        let e = Pipe::create_server(&name, Some(&mut console_sd(&me)), &OPTIONS)
            .err()
            .unwrap();
        assert_eq!(
            e.code(),
            Some((CodeKind::Win32, ERROR_ACCESS_DENIED)),
            "{e}"
        );
        let more = ServerOptions {
            first_instance: false,
            ..OPTIONS
        };
        Pipe::create_server(&name, Some(&mut console_sd(&me)), &more)
            .expect("the owner may add instances");
    }

    #[test]
    fn os_a_read_times_out_and_continues() {
        let name = test_name();
        let accepted = accept(server(&name));
        let mut client = Pipe::open_client(&name, Duration::from_secs(5)).unwrap();
        let mut srv = accepted.join().unwrap();
        assert_eq!(
            srv.read(Duration::from_millis(50)).unwrap(),
            ReadOutcome::TimedOut
        );
        client.write_all(b"x", Duration::from_secs(5)).unwrap();
        assert_eq!(read_exact(&mut srv, 1), b"x");
    }

    /// Regression (SG1A-F11): connecting while a read is pending (after a timed-out read) cancels the read
    /// before its OVERLAPPED is reused; the data sent afterwards is read normally.
    #[test]
    fn os_connect_after_a_timed_out_read_cancels_the_read() {
        let name = test_name();
        let accepted = accept(server(&name));
        let mut client = Pipe::open_client(&name, Duration::from_secs(5)).unwrap();
        let mut srv = accepted.join().unwrap();
        assert_eq!(
            srv.read(Duration::from_millis(50)).unwrap(),
            ReadOutcome::TimedOut
        );
        assert!(srv.read.pending);
        assert!(srv.connect(&|| false).unwrap(), "already connected");
        assert!(!srv.read.pending, "the pending read was cancelled");
        client.write_all(b"y", Duration::from_secs(5)).unwrap();
        assert_eq!(read_exact(&mut srv, 1), b"y");
    }

    /// Regression (SG1A-F10): a read still in progress stays pending when its result is asked without
    /// waiting (ERROR_IO_INCOMPLETE), so no second read is started on the same OVERLAPPED.
    #[test]
    fn os_an_incomplete_result_keeps_the_operation_pending() {
        let name = test_name();
        let accepted = accept(server(&name));
        let mut client = Pipe::open_client(&name, Duration::from_secs(5)).unwrap();
        let mut srv = accepted.join().unwrap();
        assert_eq!(
            client.read(Duration::from_millis(50)).unwrap(),
            ReadOutcome::TimedOut
        );
        let h = client.raw();
        assert_eq!(client.read.result(h, false), Err(ERROR_IO_INCOMPLETE));
        assert!(client.read.pending, "still pending");
        srv.write_all(b"z", Duration::from_secs(5)).unwrap();
        assert_eq!(read_exact(&mut client, 1), b"z");
    }

    /// Regression (SG1A-F10): `write_all` cancels and waits for a write left pending before it reuses the
    /// write buffer; the new data arrives after whatever part of the old write went through.
    #[test]
    fn os_write_all_cancels_a_pending_write_before_reusing_its_buffer() {
        let name = test_name();
        let accepted = accept(server(&name));
        let mut client = Pipe::open_client(&name, Duration::from_secs(5)).unwrap();
        let mut srv = accepted.join().unwrap();
        let h = srv.raw();
        srv.write.buf = vec![5u8; 1 << 20];
        let len = u32::try_from(srv.write.buf.len()).unwrap();
        let ptr = srv.write.buf.as_ptr();
        let ov = srv.write.fresh(h);
        // SAFETY: `ptr` points to `len` readable bytes of the slot's buffer, which stays untouched until the
        // write completes or is cancelled (write_all below cancels and waits first); `ov` is the slot's boxed
        // OVERLAPPED; the handle is live.
        let ok = unsafe { WriteFile(h, ptr, len, std::ptr::null_mut(), ov) };
        // SAFETY: reads the calling thread's last-error value; no preconditions.
        assert!(ok == 0 && unsafe { GetLastError() } == ERROR_IO_PENDING);
        srv.write.pending = true;
        let reader = std::thread::spawn(move || {
            let mut got = Vec::new();
            let end = Instant::now() + Duration::from_secs(20);
            while !got.ends_with(b"after") && Instant::now() < end {
                if let ReadOutcome::Data(d) = client.read(Duration::from_millis(200)).unwrap() {
                    got.extend_from_slice(d);
                }
            }
            got
        });
        srv.write_all(b"after", Duration::from_secs(10)).unwrap();
        assert!(!srv.write.pending);
        let got = reader.join().unwrap();
        assert!(got.ends_with(b"after"), "{} bytes", got.len());
        assert!(got[..got.len() - 5].iter().all(|&b| b == 5));
    }

    /// Regression (SG1A-F10, item 539): replacing the write slot's buffer (`write_owned`) ends a write left pending
    /// on it first, so the old buffer is returned, and freed, only once the OS no longer reads it.
    #[test]
    fn os_replacing_the_write_buffer_ends_a_pending_write_first() {
        let name = test_name();
        let accepted = accept(server(&name));
        let _client = Pipe::open_client(&name, Duration::from_secs(5)).unwrap();
        let mut srv = accepted.join().unwrap();
        let h = srv.raw();
        srv.write.buf = vec![5u8; 1 << 20];
        let len = u32::try_from(srv.write.buf.len()).unwrap();
        let ptr = srv.write.buf.as_ptr();
        let ov = srv.write.fresh(h);
        // SAFETY: `ptr` points to `len` readable bytes of the slot's buffer, which stays allocated and untouched
        // until the write completes or is cancelled (replace_buf below cancels and waits first); `ov` is the slot's
        // boxed OVERLAPPED; the handle is live.
        let ok = unsafe { WriteFile(h, ptr, len, std::ptr::null_mut(), ov) };
        // SAFETY: reads the calling thread's last-error value; no preconditions.
        assert!(ok == 0 && unsafe { GetLastError() } == ERROR_IO_PENDING);
        srv.write.pending = true;
        let old = srv.write.replace_buf(h, b"after".to_vec());
        assert_eq!(
            (srv.write.pending, old.len(), srv.write.buf.as_slice()),
            (false, 1 << 20, b"after".as_slice())
        );
    }

    /// Regression (SG1A-F10, item 539): `write_owned` cancels and waits for a write left pending before it replaces,
    /// and so frees, the buffer that write reads; the new data arrives after the part of the old write that the pipe
    /// had taken in (less than the old write: the client reads only after `write_owned` has cancelled it).
    #[test]
    fn os_write_owned_cancels_a_pending_write_before_replacing_its_buffer() {
        let name = test_name();
        let accepted = accept(server(&name));
        let mut client = Pipe::open_client(&name, Duration::from_secs(5)).unwrap();
        let mut srv = accepted.join().unwrap();
        let h = srv.raw();
        srv.write.buf = vec![5u8; 1 << 20];
        let len = u32::try_from(srv.write.buf.len()).unwrap();
        let ptr = srv.write.buf.as_ptr();
        let ov = srv.write.fresh(h);
        // SAFETY: `ptr` points to `len` readable bytes of the slot's buffer, which stays allocated and untouched
        // until the write completes or is cancelled (write_owned below cancels and waits first); `ov` is the slot's
        // boxed OVERLAPPED; the handle is live.
        let ok = unsafe { WriteFile(h, ptr, len, std::ptr::null_mut(), ov) };
        // SAFETY: reads the calling thread's last-error value; no preconditions.
        assert!(ok == 0 && unsafe { GetLastError() } == ERROR_IO_PENDING);
        srv.write.pending = true;
        let reader = std::thread::spawn(move || {
            // The client reads once `write_owned` has had the time to cancel the old write.
            std::thread::sleep(Duration::from_millis(300));
            let mut got = Vec::new();
            let end = Instant::now() + Duration::from_secs(20);
            while !got.ends_with(b"after") && Instant::now() < end {
                if let ReadOutcome::Data(d) = client.read(Duration::from_millis(200)).unwrap() {
                    got.extend_from_slice(d);
                }
            }
            got
        });
        srv.write_owned(b"after".to_vec(), Duration::from_secs(10))
            .unwrap();
        let pending = srv.write.pending;
        let got = reader.join().unwrap();
        let before = got.len().saturating_sub(5);
        assert_eq!(
            (
                pending,
                got.ends_with(b"after"),
                got[..before].iter().all(|&b| b == 5),
                before < 1 << 20
            ),
            (false, true, true, true),
            "{} bytes",
            got.len()
        );
    }

    /// R476-B7: after a large message, written or timed out, the write slot keeps at most `WRITE_KEPT` bytes of
    /// buffer, and a small message after it is still written whole. The slot kept the largest message's size.
    #[test]
    fn os_the_write_slot_keeps_a_small_buffer_after_a_large_message() {
        let name = test_name();
        let accepted = accept(server(&name));
        let mut client = Pipe::open_client(&name, Duration::from_secs(5)).unwrap();
        let mut srv = accepted.join().unwrap();
        let large = vec![7u8; 4 << 20];
        let reader = std::thread::spawn(move || {
            let got = read_exact(&mut client, (4 << 20) + 5);
            (got, client)
        });
        srv.write_all(&large, Duration::from_secs(20)).unwrap();
        let after_large = srv.write_capacity();
        srv.write_all(b"small", Duration::from_secs(5)).unwrap();
        let (got, _client) = reader.join().unwrap();
        // The client no longer reads: this one times out.
        let timed_out = srv.write_all(&large, Duration::from_millis(100)).is_err();
        assert_eq!(
            (
                after_large <= WRITE_KEPT,
                got.len(),
                got.ends_with(b"small"),
                timed_out,
                srv.write_capacity() <= WRITE_KEPT
            ),
            (true, (4 << 20) + 5, true, true, true)
        );
    }

    /// Item 539: a buffer handed over is written whole, in order with a copied write after it, and the slot keeps none
    /// of it afterwards, also after a handed-over write that timed out (item 595: the next handed-over write would
    /// free a kept buffer unused, so one above `WRITE_KEPT` is freed whole rather than shrunk).
    #[test]
    fn os_a_handed_over_buffer_is_written_whole_and_not_kept() {
        let name = test_name();
        let accepted = accept(server(&name));
        let mut client = Pipe::open_client(&name, Duration::from_secs(5)).unwrap();
        let mut srv = accepted.join().unwrap();
        let large: Vec<u8> = (0..4u32 << 20).map(|i| (i % 251) as u8).collect();
        let expected = [large.as_slice(), b"small"].concat();
        let reader = std::thread::spawn(move || {
            let got = read_exact(&mut client, (4 << 20) + 5);
            (got, client)
        });
        srv.write_owned(large, Duration::from_secs(20)).unwrap();
        let after_large = srv.write_capacity();
        srv.write_all(b"small", Duration::from_secs(5)).unwrap();
        let (got, _client) = reader.join().unwrap();
        // The client no longer reads: this one times out.
        let timed_out = srv
            .write_owned(vec![1u8; 4 << 20], Duration::from_millis(100))
            .is_err();
        assert_eq!(
            (
                after_large,
                got == expected,
                timed_out,
                srv.write_capacity()
            ),
            (0, true, true, 0)
        );
    }

    #[test]
    fn os_a_write_to_a_client_that_never_reads_times_out() {
        let name = test_name();
        let accepted = accept(server(&name));
        let _client = Pipe::open_client(&name, Duration::from_secs(5)).unwrap();
        let mut srv = accepted.join().unwrap();
        let e = srv
            .write_all(&vec![1u8; 1 << 20], Duration::from_millis(300))
            .err()
            .unwrap();
        assert_eq!(e, Error::Timeout { api: "WriteFile" });
    }

    #[test]
    fn os_connect_returns_false_on_stop() {
        let mut s = server(&test_name());
        assert!(!s.connect(&|| true).unwrap());
    }

    /// A bound far above what a loaded test machine needs and far below "never": a wait that only a stop
    /// event or a client can end either ends within it or the test fails.
    const SOON: Duration = Duration::from_secs(20);

    /// Runs `wait` on another thread and returns what it gave, or `None` when it did not end within [`SOON`].
    fn within<T: Send + 'static>(wait: impl FnOnce() -> T + Send + 'static) -> Option<T> {
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let _ = tx.send(wait());
        });
        rx.recv_timeout(SOON).ok()
    }

    #[test]
    fn os_a_stop_event_is_raised_once_and_stays_raised() {
        let stop = StopEvent::new().unwrap();
        assert!(!stop.is_set());
        stop.set().unwrap();
        stop.set().unwrap();
        assert!(stop.is_set());
        assert!(stop.is_set(), "reading it does not lower it");
    }

    /// Item 255: a delay ends on its time-out, or at once on a stop raised before or during it.
    #[test]
    fn os_a_delay_ends_on_its_time_out_or_on_the_stop() {
        let stop = std::sync::Arc::new(StopEvent::new().unwrap());
        assert_eq!(stop.wait(Duration::from_millis(20)), Ok(false));
        let waiter = {
            let stop = std::sync::Arc::clone(&stop);
            std::thread::spawn(move || stop.wait(Duration::from_secs(3600)))
        };
        // Raised while the other thread waits (or before it starts to).
        stop.set().unwrap();
        assert_eq!(within(move || waiter.join().unwrap()), Some(Ok(true)));
        assert_eq!(
            within(move || stop.wait(Duration::from_secs(3600))),
            Some(Ok(true)),
            "raised before the wait"
        );
    }

    /// Item 255: a wait for another thread ends when that thread ends, on the stop while it runs, and on the time-out;
    /// a thread that already ended wins over a raised stop.
    #[test]
    fn os_a_wait_for_a_thread_ends_on_its_end_or_on_the_stop() {
        use std::sync::Arc;
        let stop = Arc::new(StopEvent::new().unwrap());
        let (release, released) = std::sync::mpsc::channel::<()>();
        let worker = Arc::new(std::thread::spawn(move || {
            let _ = released.recv();
        }));
        assert_eq!(
            stop.wait_for(worker.as_handle(), Some(Duration::from_millis(20))),
            Ok(Waited::TimedOut)
        );
        let stopped = {
            let (stop, worker) = (Arc::clone(&stop), Arc::clone(&worker));
            std::thread::spawn(move || stop.wait_for(worker.as_handle(), None))
        };
        stop.set().unwrap();
        assert_eq!(
            within(move || stopped.join().unwrap()),
            Some(Ok(Waited::Stopped)),
            "the stop ends a wait without a time-out"
        );
        drop(release);
        let ended = StopEvent::new().unwrap();
        let worker_again = Arc::clone(&worker);
        assert_eq!(
            within(move || ended.wait_for(worker_again.as_handle(), None)),
            Some(Ok(Waited::Completed)),
            "the thread's end ends the wait"
        );
        assert_eq!(
            stop.wait_for(worker.as_handle(), None),
            Ok(Waited::Completed),
            "an ended thread wins over a raised stop"
        );
    }

    #[test]
    fn os_a_stop_event_ends_a_connect_that_waits_for_a_client() {
        let mut s = server(&test_name());
        let stop = std::sync::Arc::new(StopEvent::new().unwrap());
        let (entered_tx, entered) = std::sync::mpsc::channel();
        let (tx, rx) = std::sync::mpsc::channel();
        {
            let stop = std::sync::Arc::clone(&stop);
            std::thread::spawn(move || {
                let _ = entered_tx.send(());
                let _ = tx.send(s.connect_until(&stop).unwrap());
            });
        }
        entered.recv_timeout(SOON).unwrap();
        // The connect has no time-out: without the stop it waits for ever.
        assert!(rx.recv_timeout(Duration::from_millis(300)).is_err());
        stop.set().unwrap();
        assert_eq!(rx.recv_timeout(SOON), Ok(false), "the stop ends the wait");
    }

    #[test]
    fn os_a_stop_raised_before_the_connect_ends_it_at_once() {
        let mut s = server(&test_name());
        let stop = StopEvent::new().unwrap();
        stop.set().unwrap();
        assert_eq!(within(move || s.connect_until(&stop).unwrap()), Some(false));
    }

    #[test]
    fn os_a_client_ends_a_connect_that_waits_with_a_stop_event() {
        let name = test_name();
        let mut s = server(&name);
        let stop = StopEvent::new().unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let _ = tx.send(s.connect_until(&stop).unwrap());
        });
        let _client = Pipe::open_client(&name, Duration::from_secs(5)).unwrap();
        assert_eq!(rx.recv_timeout(SOON), Ok(true));
    }

    #[test]
    fn os_a_client_that_connected_is_accepted_although_the_stop_is_raised() {
        let name = test_name();
        let mut s = server(&name);
        let _client = Pipe::open_client(&name, Duration::from_secs(5)).unwrap();
        let stop = StopEvent::new().unwrap();
        stop.set().unwrap();
        assert_eq!(within(move || s.connect_until(&stop).unwrap()), Some(true));
    }

    /// A connected pair: the server instance and the client.
    fn pair() -> (Pipe, Pipe) {
        let name = test_name();
        let accepted = accept(server(&name));
        let client = Pipe::open_client(&name, Duration::from_secs(5)).unwrap();
        (accepted.join().unwrap(), client)
    }

    #[test]
    fn os_a_stop_event_ends_a_read_before_its_time_out() {
        let (mut srv, _client) = pair();
        let stop = std::sync::Arc::new(StopEvent::new().unwrap());
        let (tx, rx) = std::sync::mpsc::channel();
        {
            let stop = std::sync::Arc::clone(&stop);
            std::thread::spawn(move || {
                // A time-out of a minute: only the stop can end this read within the test.
                let stopped = srv
                    .read_until(Duration::from_secs(60), &stop)
                    .unwrap()
                    .is_none();
                let _ = tx.send((stopped, srv.read.pending));
            });
        }
        assert!(rx.recv_timeout(Duration::from_millis(300)).is_err());
        stop.set().unwrap();
        assert_eq!(
            rx.recv_timeout(SOON),
            Ok((true, true)),
            "stopped, with the read left pending as after a time-out"
        );
    }

    #[test]
    fn os_a_stop_raised_before_a_read_ends_it_at_once() {
        let (mut srv, _client) = pair();
        let stop = StopEvent::new().unwrap();
        stop.set().unwrap();
        let stopped = within(move || {
            srv.read_until(Duration::from_secs(60), &stop)
                .unwrap()
                .is_none()
        });
        assert_eq!(stopped, Some(true));
    }

    #[test]
    fn os_data_ends_a_read_that_waits_with_a_stop_event() {
        let (mut srv, mut client) = pair();
        let stop = StopEvent::new().unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let got = match srv.read_until(Duration::from_secs(60), &stop).unwrap() {
                Some(ReadOutcome::Data(d)) => d.to_vec(),
                other => panic!("{other:?}"),
            };
            let _ = tx.send(got);
        });
        client.write_all(b"req", Duration::from_secs(5)).unwrap();
        assert_eq!(rx.recv_timeout(SOON).unwrap(), b"req");
    }

    #[test]
    fn os_data_that_arrived_is_read_although_the_stop_is_raised() {
        let (mut srv, mut client) = pair();
        let stop = StopEvent::new().unwrap();
        // The read is pending and completed by the write before the stop is raised.
        assert_eq!(
            srv.read(Duration::from_millis(50)).unwrap(),
            ReadOutcome::TimedOut
        );
        client.write_all(b"last", Duration::from_secs(5)).unwrap();
        assert!(srv.read.wait(SOON).unwrap(), "the read completed");
        stop.set().unwrap();
        match srv.read_until(Duration::from_secs(60), &stop).unwrap() {
            Some(ReadOutcome::Data(d)) => assert_eq!(d, b"last"),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn os_a_read_with_a_stop_event_times_out_and_continues() {
        let (mut srv, mut client) = pair();
        let stop = StopEvent::new().unwrap();
        assert_eq!(
            srv.read_until(Duration::from_millis(50), &stop).unwrap(),
            Some(ReadOutcome::TimedOut)
        );
        client.write_all(b"x", Duration::from_secs(5)).unwrap();
        match srv.read_until(Duration::from_secs(5), &stop).unwrap() {
            Some(ReadOutcome::Data(d)) => assert_eq!(d, b"x"),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn os_a_closed_client_ends_a_read_that_waits_with_a_stop_event() {
        let (mut srv, client) = pair();
        let stop = StopEvent::new().unwrap();
        drop(client);
        assert_eq!(
            srv.read_until(Duration::from_secs(5), &stop).unwrap(),
            Some(ReadOutcome::Closed)
        );
    }

    /// What a [`Pipe::read_or_wake`] gave, owned (so that it can leave a test thread).
    #[derive(Debug, PartialEq, Eq)]
    enum Got {
        Data(Vec<u8>),
        TimedOut,
        Closed,
        Stopped,
        Woken,
    }

    fn read_waking(
        p: &mut Pipe,
        timeout: Option<Duration>,
        stop: &StopEvent,
        wake: Option<&WakeEvent>,
    ) -> Got {
        match p.read_or_wake(timeout, stop, wake).unwrap() {
            ReadWait::Read(ReadOutcome::Data(d)) => Got::Data(d.to_vec()),
            ReadWait::Read(ReadOutcome::TimedOut) => Got::TimedOut,
            ReadWait::Read(ReadOutcome::Closed) => Got::Closed,
            ReadWait::Stopped => Got::Stopped,
            ReadWait::Woken => Got::Woken,
        }
    }

    const SHORT: Option<Duration> = Some(Duration::from_millis(20));

    /// Item 255: data that completed the read wins over a stop and a wake-up raised at the same time; the wake-up is
    /// not lost (it ends the next wait at once) and counts once.
    #[test]
    fn os_data_wins_over_a_wake_up_raised_at_the_same_time() {
        let (mut srv, mut client) = pair();
        let (stop, wake) = (StopEvent::new().unwrap(), WakeEvent::new().unwrap());
        assert_eq!(
            read_waking(&mut srv, SHORT, &stop, Some(&wake)),
            Got::TimedOut
        );
        client.write_all(b"req", Duration::from_secs(5)).unwrap();
        assert!(srv.read.wait(SOON).unwrap(), "the read completed");
        wake.wake().unwrap();
        assert_eq!(
            read_waking(&mut srv, Some(SOON), &stop, Some(&wake)),
            Got::Data(b"req".to_vec())
        );
        assert_eq!(
            read_waking(&mut srv, Some(SOON), &stop, Some(&wake)),
            Got::Woken
        );
        assert_eq!(
            read_waking(&mut srv, SHORT, &stop, Some(&wake)),
            Got::TimedOut
        );
    }

    /// Item 255: wake-ups raised before the wait end it at once and count once; the read stays pending.
    #[test]
    fn os_a_wake_up_raised_before_the_wait_is_not_lost() {
        let (mut srv, _client) = pair();
        let (stop, wake) = (StopEvent::new().unwrap(), WakeEvent::new().unwrap());
        wake.wake().unwrap();
        wake.wake().unwrap();
        assert_eq!(
            read_waking(&mut srv, Some(SOON), &stop, Some(&wake)),
            Got::Woken
        );
        assert!(srv.read.pending);
        assert_eq!(
            read_waking(&mut srv, SHORT, &stop, Some(&wake)),
            Got::TimedOut
        );
    }

    /// Item 255: a wake-up ends a read that waits without a time-out, and the read stays pending.
    #[test]
    fn os_a_wake_up_ends_a_read_that_waits_without_a_time_out() {
        let (mut srv, _client) = pair();
        let stop = StopEvent::new().unwrap();
        let wake = std::sync::Arc::new(WakeEvent::new().unwrap());
        let (tx, rx) = std::sync::mpsc::channel();
        {
            let wake = std::sync::Arc::clone(&wake);
            std::thread::spawn(move || {
                let got = read_waking(&mut srv, None, &stop, Some(&wake));
                let _ = tx.send((got, srv.read.pending));
            });
        }
        assert!(rx.recv_timeout(Duration::from_millis(300)).is_err());
        wake.wake().unwrap();
        assert_eq!(rx.recv_timeout(SOON), Ok((Got::Woken, true)));
    }

    /// Item 255: a read left pending by wake-ups is continued by the next call: every byte written meanwhile arrives
    /// once, in order.
    #[test]
    fn os_a_read_continued_after_wake_ups_delivers_every_byte_once() {
        let (mut srv, mut client) = pair();
        let (stop, wake) = (StopEvent::new().unwrap(), WakeEvent::new().unwrap());
        let mut got = Vec::new();
        let mut sent = Vec::new();
        for i in 0..20u8 {
            wake.wake().unwrap();
            assert_eq!(
                read_waking(&mut srv, Some(SOON), &stop, Some(&wake)),
                Got::Woken
            );
            client.write_all(&[i; 3], Duration::from_secs(5)).unwrap();
            sent.extend_from_slice(&[i; 3]);
            while got.len() < sent.len() {
                match read_waking(&mut srv, Some(SOON), &stop, Some(&wake)) {
                    Got::Data(d) => got.extend_from_slice(&d),
                    other => panic!("{other:?} after {} bytes", got.len()),
                }
            }
        }
        assert_eq!(got, sent);
        assert_eq!(
            read_waking(&mut srv, SHORT, &stop, Some(&wake)),
            Got::TimedOut
        );
    }

    /// Item 255: the stop ends a read that waits for a wake-up, at once when it was raised before, and wins over a
    /// wake-up raised with it (which stays up).
    #[test]
    fn os_a_stop_ends_a_read_that_waits_for_a_wake_up() {
        let (mut srv, _client) = pair();
        let stop = std::sync::Arc::new(StopEvent::new().unwrap());
        let wake = WakeEvent::new().unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        {
            let stop = std::sync::Arc::clone(&stop);
            std::thread::spawn(move || {
                let first = read_waking(&mut srv, None, &stop, Some(&wake));
                wake.wake().unwrap();
                let second = read_waking(&mut srv, None, &stop, Some(&wake));
                let third = read_waking(&mut srv, SHORT, &StopEvent::new().unwrap(), Some(&wake));
                let _ = tx.send((first, second, third, srv.read.pending));
            });
        }
        assert!(rx.recv_timeout(Duration::from_millis(300)).is_err());
        stop.set().unwrap();
        assert_eq!(
            rx.recv_timeout(SOON),
            Ok((Got::Stopped, Got::Stopped, Got::Woken, true))
        );
    }

    /// Item 255: dropping a pipe whose read was left pending by a wake-up cancels the read; the other end sees the
    /// pipe closed.
    #[test]
    fn os_dropping_a_pipe_with_a_read_left_pending_by_a_wake_up_closes_it() {
        let (mut srv, mut client) = pair();
        let (stop, wake) = (StopEvent::new().unwrap(), WakeEvent::new().unwrap());
        wake.wake().unwrap();
        assert_eq!(
            read_waking(&mut srv, Some(SOON), &stop, Some(&wake)),
            Got::Woken
        );
        assert!(srv.read.pending);
        assert_eq!(within(move || drop(srv)), Some(()));
        assert_eq!(client.read(SOON).unwrap(), ReadOutcome::Closed);
    }

    /// Without a wake-up event the read ends on data, its time-out or the stop.
    #[test]
    fn os_a_read_without_a_wake_up_event_ends_on_data_time_out_or_stop() {
        let (mut srv, mut client) = pair();
        let stop = StopEvent::new().unwrap();
        assert_eq!(read_waking(&mut srv, SHORT, &stop, None), Got::TimedOut);
        client.write_all(b"x", Duration::from_secs(5)).unwrap();
        assert_eq!(
            read_waking(&mut srv, Some(SOON), &stop, None),
            Got::Data(b"x".to_vec())
        );
        stop.set().unwrap();
        assert_eq!(read_waking(&mut srv, None, &stop, None), Got::Stopped);
    }

    #[test]
    fn a_wait_for_no_handle_is_refused() {
        assert!(wait_any(&[], SHORT).is_err());
    }

    #[test]
    fn os_a_missing_pipe_is_not_found() {
        let e = Pipe::open_client(&test_name(), Duration::from_millis(100))
            .err()
            .unwrap();
        assert_eq!(e.code(), Some((CodeKind::Win32, 2)), "{e}");
    }

    #[test]
    fn os_generic_write_is_denied_by_the_client_mask_dacl() {
        // A descriptor of the production shape with this user as a reader only (ipc.md §6.1).
        let me = process_user_sid().unwrap();
        let mut sd = SecurityDescriptor::from_sddl(&format!(
            "O:{me}D:P(A;;FA;;;S-1-5-18)(A;;0x0012008B;;;{me})"
        ))
        .unwrap();
        let name = test_name();
        let _s = Pipe::create_server(&name, Some(&mut sd), &OPTIONS).unwrap();
        let path = format!("{LOCAL_PREFIX}{name}");
        let e = Pipe::open_path(&path, GENERIC_READ | GENERIC_WRITE, Duration::from_secs(1))
            .err()
            .unwrap();
        assert!(e.is_access_denied(), "{e}");
        let more = ServerOptions {
            first_instance: false,
            ..OPTIONS
        };
        let e = Pipe::create_server(&name, Some(&mut sd), &more)
            .err()
            .unwrap();
        assert!(e.is_access_denied(), "a reader cannot add an instance: {e}");
        Pipe::open_client(&name, Duration::from_secs(1)).expect("the reader mask is granted");
    }

    /// ipc.md §10: a connection through the loopback SMB path is refused (`PIPE_REJECT_REMOTE_CLIENTS`).
    /// Needs the Server service, hence the `hw` tier.
    #[test]
    fn hw_a_remote_client_is_refused() {
        let name = test_name();
        let _s = server(&name);
        let e = Pipe::open_path(
            &format!(r"\\127.0.0.1\pipe\{name}"),
            CLIENT_ACCESS,
            Duration::from_secs(2),
        )
        .err()
        .expect("refused");
        // ERROR_BAD_NETPATH would mean the Server service is off and prove nothing.
        assert!(e.is_access_denied(), "{e}");
        Pipe::open_client(&name, Duration::from_secs(2)).expect("a local client is accepted");
    }

    #[test]
    fn names_with_separators_are_refused() {
        for bad in ["", "a\\b", "a/b", "a\0b"] {
            assert!(Pipe::open_client(bad, Duration::ZERO).is_err(), "{bad:?}");
        }
    }
}
