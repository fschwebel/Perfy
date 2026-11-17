//! The user session from a windowed process (the agent, architecture.md §6): a hidden top-level window that
//! receives the end-of-session and close messages, the foreground window's process and the time since the last
//! input.
//!
//! - [`SessionWindow`]: a hidden top-level window (never shown; a message-only window would not receive the
//!   `WM_QUERYENDSESSION` broadcast) and its message loop. `WM_QUERYENDSESSION` is answered TRUE (Perfy never
//!   blocks a logoff), `WM_ENDSESSION` with `wParam` TRUE and `WM_CLOSE` (Restart Manager, `taskkill` without
//!   `/F`) reach the handler synchronously, inside the window procedure, because the process may be ended as soon
//!   as `WM_ENDSESSION` returns. The window procedure runs the handler inside `catch_unwind`: a panic unwinding out
//!   of an `extern "system"` function would abort the process. [`SessionWindow::run_until`] waits for a message or
//!   a [`StopEvent`] without a time-out; [`SessionWindow::run`] looks at a stop flag every 100 ms.
//! - [`foreground_process_id`]: `GetForegroundWindow` and `GetWindowThreadProcessId` (no window title is read).
//! - [`input_idle_ms`]: `GetLastInputInfo` against `GetTickCount` (both 32-bit millisecond counters).
//! - [`send_to_process`]: test support that delivers the same messages to another process's window.
//! - [`find_peer_windows`] and [`activate`]: the window of another instance of this program (the UI's single
//!   instance, ui.md §1.1): matched by window class, session, token user and image path, never by title (no
//!   window title is read); restored if minimized and brought to the foreground.
//! - [`user_windows`] and [`UserWindow::close`]: the windows of a class that another process of this user owns in
//!   this session, not elevated, with their owner's age, and `WM_CLOSE` to one (the agent supervisor that replaces
//!   a stale one, item 207).

use crate::bytes::wide_z;
use crate::error::{Error, Result};
use crate::pipe::StopEvent;
use std::cell::RefCell;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, WAIT_FAILED, WPARAM};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::SystemInformation::GetTickCount;
use windows_sys::Win32::System::Threading::INFINITE;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{GetLastInputInfo, LASTINPUTINFO};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    AllowSetForegroundWindow, CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW,
    ENDSESSION_CLOSEAPP, EnumWindows, GetClassNameW, GetForegroundWindow, GetWindowThreadProcessId,
    IsIconic, IsWindowVisible, MSG, MsgWaitForMultipleObjects, PM_REMOVE, PeekMessageW,
    PostMessageW, PostQuitMessage, QS_ALLINPUT, RegisterClassExW, SMTO_ABORTIFHUNG, SW_RESTORE,
    SendMessageTimeoutW, SetForegroundWindow, ShowWindowAsync, TranslateMessage, UnregisterClassW,
    WM_CLOSE, WM_DESTROY, WM_ENDSESSION, WM_POWERBROADCAST, WM_QUERYENDSESSION, WM_QUIT,
    WNDCLASSEXW, WS_OVERLAPPED,
};

/// What the session told the window.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SessionEvent {
    /// The session ends (logoff, shutdown) or Restart Manager closes the application (`close_app`): the process
    /// may be ended as soon as the handler returns.
    Ending { close_app: bool },
    /// `WM_CLOSE`: someone asked the application to close.
    Close,
    /// `WM_POWERBROADCAST` with `PBT_APMRESUMEAUTOMATIC`: the system resumed from sleep (vendor sessions are
    /// reopened).
    Resumed,
}

type Handler = Box<dyn FnMut(SessionEvent)>;

thread_local! {
    /// The handler of the session window of this thread, set while [`SessionWindow::run`] runs.
    static HANDLER: RefCell<Option<Handler>> = const { RefCell::new(None) };
}

fn deliver(event: SessionEvent) {
    // A panic in the handler must not unwind through the window procedure (it would abort): it is caught and
    // the event counts as delivered.
    let _ = catch_unwind(AssertUnwindSafe(|| {
        HANDLER.with(|h| {
            if let Ok(mut slot) = h.try_borrow_mut()
                && let Some(handler) = slot.as_mut()
            {
                handler(event);
            }
        });
    }));
}

unsafe extern "system" fn window_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        // Never block the end of the session.
        WM_QUERYENDSESSION => 1,
        WM_ENDSESSION => {
            if wparam != 0 {
                let close_app = lparam.cast_unsigned() & ENDSESSION_CLOSEAPP as usize != 0;
                deliver(SessionEvent::Ending { close_app });
            }
            0
        }
        WM_POWERBROADCAST => {
            if wparam == crate::service::PBT_APMRESUMEAUTOMATIC as usize {
                deliver(SessionEvent::Resumed);
            }
            1
        }
        WM_CLOSE => {
            deliver(SessionEvent::Close);
            // SAFETY: `hwnd` is this window, on its own thread.
            unsafe { DestroyWindow(hwnd) };
            0
        }
        WM_DESTROY => {
            // SAFETY: no precondition; ends this thread's message loop.
            unsafe { PostQuitMessage(0) };
            0
        }
        // SAFETY: the default procedure with the arguments the system passed.
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}

/// A hidden top-level window of the current thread, destroyed on drop.
pub struct SessionWindow {
    hwnd: HWND,
    class: Vec<u16>,
}

impl SessionWindow {
    /// Registers the window class `class` (for this process) and creates the hidden window.
    pub fn create(class: &str) -> Result<SessionWindow> {
        let class = wide_z(class);
        // SAFETY: a null name returns the handle of the executable module; no precondition.
        let instance = unsafe { GetModuleHandleW(std::ptr::null()) };
        let wc = WNDCLASSEXW {
            cbSize: size_of::<WNDCLASSEXW>() as u32,
            style: 0,
            lpfnWndProc: Some(window_proc),
            cbClsExtra: 0,
            cbWndExtra: 0,
            hInstance: instance,
            hIcon: std::ptr::null_mut(),
            hCursor: std::ptr::null_mut(),
            hbrBackground: std::ptr::null_mut(),
            lpszMenuName: std::ptr::null(),
            lpszClassName: class.as_ptr(),
            hIconSm: std::ptr::null_mut(),
        };
        // SAFETY: `wc` is fully initialised with this module's instance and a NUL-terminated class name that
        // outlives the class (kept in `SessionWindow::class` until it is unregistered).
        if unsafe { RegisterClassExW(&wc) } == 0 {
            return Err(Error::last("RegisterClassExW"));
        }
        // SAFETY: the class was just registered; the title is the class name (NUL-terminated); a hidden
        // overlapped window without parent, menu or creation data.
        let hwnd = unsafe {
            CreateWindowExW(
                0,
                class.as_ptr(),
                class.as_ptr(),
                WS_OVERLAPPED,
                0,
                0,
                0,
                0,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                instance,
                std::ptr::null(),
            )
        };
        if hwnd.is_null() {
            let e = Error::last("CreateWindowExW");
            // SAFETY: the class registered above, with the same instance.
            unsafe { UnregisterClassW(class.as_ptr(), instance) };
            return Err(e);
        }
        Ok(SessionWindow { hwnd, class })
    }

    /// Pumps this thread's messages, giving each session event to `handler` (synchronously, inside the window
    /// procedure), until the window is destroyed (`WM_CLOSE`) or `stop` is set (then the window is destroyed).
    /// The thread looks at `stop` every 100 ms; [`SessionWindow::run_until`] waits without a time-out.
    pub fn run(self, stop: &AtomicBool, handler: impl FnMut(SessionEvent) + 'static) {
        self.pump(handler, &|| stop.load(Ordering::SeqCst), None);
    }

    /// [`SessionWindow::run`] until `stop` is raised: the thread waits for a message or the stop, without a
    /// time-out (item 255: it no longer wakes every 100 ms to look at a flag). A stop raised before the call ends
    /// it at once. Should the wait fail, the thread falls back to looking at the stop every 100 ms.
    pub fn run_until(self, stop: &StopEvent, handler: impl FnMut(SessionEvent) + 'static) {
        self.pump(handler, &|| stop.is_set(), Some(stop));
    }

    fn pump(
        self,
        handler: impl FnMut(SessionEvent) + 'static,
        stopped: &dyn Fn() -> bool,
        event: Option<&StopEvent>,
    ) {
        HANDLER.with(|h| *h.borrow_mut() = Some(Box::new(handler)));
        let mut destroyed = false;
        'pump: loop {
            let mut msg = MSG {
                hwnd: std::ptr::null_mut(),
                message: 0,
                wParam: 0,
                lParam: 0,
                time: 0,
                pt: windows_sys::Win32::Foundation::POINT { x: 0, y: 0 },
            };
            // SAFETY: `msg` is a valid out pointer; null window: every message of this thread.
            while unsafe { PeekMessageW(&mut msg, std::ptr::null_mut(), 0, 0, PM_REMOVE) } != 0 {
                if msg.message == WM_QUIT {
                    destroyed = true;
                    break 'pump;
                }
                // SAFETY: `msg` was filled by PeekMessageW.
                unsafe { TranslateMessage(&msg) };
                // SAFETY: as above.
                unsafe { DispatchMessageW(&msg) };
            }
            if stopped() {
                break;
            }
            // The queue was just emptied: any message from now on is new input and ends the wait.
            let waited = event.map(|stop| {
                let handle = stop.raw();
                // SAFETY: one live event handle, owned by `stop`, which outlives the call; waits for it or for any
                // new input of this thread, without a time-out; no memory is written.
                unsafe { MsgWaitForMultipleObjects(1, &handle, 0, INFINITE, QS_ALLINPUT) }
            });
            if waited.is_none_or(|r| r == WAIT_FAILED) {
                // SAFETY: no handle array (count 0); waits for any input of this thread or the timeout.
                unsafe { MsgWaitForMultipleObjects(0, std::ptr::null(), 0, 100, QS_ALLINPUT) };
            }
        }
        HANDLER.with(|h| *h.borrow_mut() = None);
        if destroyed {
            self.forget_window();
        }
    }

    fn forget_window(mut self) {
        self.hwnd = std::ptr::null_mut();
    }
}

impl Drop for SessionWindow {
    fn drop(&mut self) {
        if !self.hwnd.is_null() {
            // SAFETY: the window of this object, destroyed once, on the thread that created it (the object is
            // not Send: it holds a raw window handle).
            unsafe { DestroyWindow(self.hwnd) };
        }
        // SAFETY: a null name returns the handle of the executable module.
        let instance = unsafe { GetModuleHandleW(std::ptr::null()) };
        // SAFETY: the class registered by `create`, with the same instance; NUL-terminated name.
        unsafe { UnregisterClassW(self.class.as_ptr(), instance) };
    }
}

/// The process id of the foreground window's owner, if there is a foreground window. No title is read.
pub fn foreground_process_id() -> Option<u32> {
    // SAFETY: no precondition.
    let hwnd = unsafe { GetForegroundWindow() };
    if hwnd.is_null() {
        return None;
    }
    let mut pid = 0u32;
    // SAFETY: `hwnd` is a window handle (it may have been destroyed since, then the call returns 0); `pid` is a
    // valid out pointer.
    let thread = unsafe { GetWindowThreadProcessId(hwnd, &mut pid) };
    (thread != 0 && pid != 0).then_some(pid)
}

/// Milliseconds since the last keyboard or mouse input in this session.
pub fn input_idle_ms() -> Result<u32> {
    let mut info = LASTINPUTINFO {
        cbSize: size_of::<LASTINPUTINFO>() as u32,
        dwTime: 0,
    };
    // SAFETY: `info` is a valid LASTINPUTINFO with its size set.
    if unsafe { GetLastInputInfo(&mut info) } == 0 {
        return Err(Error::last("GetLastInputInfo"));
    }
    // SAFETY: no precondition.
    let now = unsafe { GetTickCount() };
    Ok(now.wrapping_sub(info.dwTime))
}

/// A message [`send_to_process`] delivers, as the session or Restart Manager would.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SessionMessage {
    /// `WM_CLOSE`, posted.
    Close,
    /// `WM_QUERYENDSESSION` then `WM_ENDSESSION` (`wParam` TRUE), sent; `close_app` sets `ENDSESSION_CLOSEAPP`.
    EndSession { close_app: bool },
}

/// Which owning processes a window [`Search`] keeps.
#[derive(Clone, Copy)]
enum Owner {
    /// This process id only.
    Is(u32),
    /// Every process but this one.
    IsNot(u32),
}

struct Search {
    owner: Owner,
    class: Vec<u16>,
    /// The windows found, with their owning process ids.
    found: Vec<(HWND, u32)>,
}

unsafe extern "system" fn collect(hwnd: HWND, lparam: LPARAM) -> i32 {
    let result = catch_unwind(AssertUnwindSafe(|| {
        // SAFETY: `lparam` is the `Search` that `enumerate` passed to EnumWindows, alive and not otherwise borrowed
        // during the enumeration.
        let search = unsafe { &mut *(lparam as *mut Search) };
        let mut pid = 0u32;
        // SAFETY: `hwnd` comes from the enumeration; `pid` is a valid out pointer.
        unsafe { GetWindowThreadProcessId(hwnd, &mut pid) };
        let kept = match search.owner {
            Owner::Is(p) => pid == p,
            Owner::IsNot(p) => pid != 0 && pid != p,
        };
        if !kept {
            return;
        }
        let mut name = [0u16; 256];
        // SAFETY: `name` is writable for 256 units.
        let n = unsafe { GetClassNameW(hwnd, name.as_mut_ptr(), 256) };
        let n = usize::try_from(n).unwrap_or(0);
        let wanted = search.class.strip_suffix(&[0]).unwrap_or(&search.class);
        if name.get(..n) == Some(wanted) {
            search.found.push((hwnd, pid));
        }
    }));
    i32::from(result.is_ok())
}

/// The top-level windows of class `class` whose owner `owner` keeps, with their owning process ids.
fn enumerate(owner: Owner, class: &str) -> Vec<(HWND, u32)> {
    let mut search = Search {
        owner,
        class: wide_z(class),
        found: Vec::new(),
    };
    // SAFETY: `collect` matches WNDENUMPROC; `lparam` points to `search`, alive for the call.
    unsafe { EnumWindows(Some(collect), std::ptr::from_mut(&mut search) as LPARAM) };
    search.found
}

/// Delivers `message` to the top-level windows of class `class` owned by process `pid` and returns how many
/// received it (test support for the agent's end-of-session handling).
pub fn send_to_process(pid: u32, class: &str, message: SessionMessage) -> Result<usize> {
    let found = enumerate(Owner::Is(pid), class);
    for &(hwnd, _) in &found {
        match message {
            SessionMessage::Close => {
                // SAFETY: `hwnd` is a window found above; posting to a destroyed window fails harmlessly.
                if unsafe { PostMessageW(hwnd, WM_CLOSE, 0, 0) } == 0 {
                    return Err(Error::last("PostMessageW"));
                }
            }
            SessionMessage::EndSession { close_app } => {
                let lparam = if close_app {
                    ENDSESSION_CLOSEAPP as LPARAM
                } else {
                    0
                };
                let mut answer = 0usize;
                for (msg, wparam) in [(WM_QUERYENDSESSION, 0), (WM_ENDSESSION, 1)] {
                    // SAFETY: `hwnd` is a window found above; `answer` is a valid out pointer; the call returns
                    // after at most 5 s.
                    unsafe {
                        SendMessageTimeoutW(
                            hwnd,
                            msg,
                            wparam,
                            lparam,
                            SMTO_ABORTIFHUNG,
                            5000,
                            &mut answer,
                        )
                    };
                }
            }
        }
    }
    Ok(found.len())
}

/// A top-level window that another process of this user owns in this session ([`user_windows`]), with that process
/// held open: while the handle is open, the process id cannot be given to another process.
#[derive(Debug)]
pub struct UserWindow {
    /// The window handle as an address (a handle is not a pointer this process may dereference).
    hwnd: usize,
    /// The owning process.
    pub pid: u32,
    /// How long the owning process has run (zero when its creation time cannot be read).
    pub age: Duration,
    _process: std::os::windows::io::OwnedHandle,
}

/// 100 ns intervals from 1601-01-01 (FILETIME) to 1970-01-01 (the Unix epoch).
const FILETIME_UNIX_EPOCH: u64 = 116_444_736_000_000_000;

/// The age of a process created at `created` (FILETIME, 100 ns units) at `now` (the same units); zero for a
/// creation time in the future or out of range.
fn age_at(created: i64, now: u64) -> Duration {
    let created = u64::try_from(created).unwrap_or(u64::MAX);
    Duration::from_nanos(now.saturating_sub(created).saturating_mul(100))
}

impl UserWindow {
    /// Posts `WM_CLOSE` to the window (a hung window cannot block this process) after checking again that it still
    /// belongs to the held process (window handles are reused); `Ok(false)` when it no longer does or is gone.
    pub fn close(&self) -> Result<bool> {
        let hwnd: HWND = std::ptr::without_provenance_mut(self.hwnd);
        let mut pid = 0u32;
        // SAFETY: a window handle (a destroyed one returns 0); `pid` is a valid out pointer.
        let thread = unsafe { GetWindowThreadProcessId(hwnd, &mut pid) };
        if thread == 0 || pid != self.pid {
            return Ok(false);
        }
        // SAFETY: as above; posting to a window destroyed meanwhile fails harmlessly.
        if unsafe { PostMessageW(hwnd, WM_CLOSE, 0, 0) } == 0 {
            return Err(Error::last("PostMessageW"));
        }
        Ok(true)
    }
}

/// The top-level windows of class `class` that another process of this user owns in this session, not elevated
/// (AGENT-UPGRADE, item 207: the agent supervisor that replaces a stale one, which an MSI upgrade left running).
/// The enumeration covers this desktop only, as `FindWindowW` does; no window title is read. A window of another
/// session or another user, of an elevated process, or whose owner cannot be opened or queried (already exited) is
/// left out: User Interface Privilege Isolation drops a message that a medium-integrity process posts to an
/// elevated window, and Perfy never closes an elevated program. Unlike [`find_peer_windows`], the image path is not
/// compared: the replaced process may run from an older executable that Windows Installer renamed when it replaced
/// the file in use. Each owner is opened once and kept open in its [`UserWindow`] across these checks and until
/// [`UserWindow::close`], so a process id reused meanwhile cannot be mistaken for it.
pub fn user_windows(class: &str) -> Result<Vec<UserWindow>> {
    let session = crate::session::current_session()?;
    let user = crate::token::process_user_sid()?;
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| {
            u64::try_from(d.as_nanos() / 100)
                .unwrap_or(u64::MAX)
                .saturating_add(FILETIME_UNIX_EPOCH)
        });
    let mut found = Vec::new();
    for (hwnd, pid) in enumerate(Owner::IsNot(std::process::id()), class) {
        let Ok(process) = crate::token::open_process_query(pid) else {
            continue;
        };
        if crate::session::session_of(pid).ok() != Some(session) {
            continue;
        }
        let Ok(token) = crate::token::Token::of_process_handle(&process) else {
            continue;
        };
        if !token.user_sid().is_ok_and(|sid| sid == user) || token.elevated().unwrap_or(true) {
            continue;
        }
        use std::os::windows::io::AsHandle;
        let age = crate::selfproc::creation_time(process.as_handle())
            .map_or(Duration::ZERO, |created| age_at(created, now));
        found.push(UserWindow {
            hwnd: hwnd.addr(),
            pid,
            age,
            _process: process,
        });
    }
    Ok(found)
}

/// A top-level window of another instance of this program ([`find_peer_windows`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PeerWindow {
    /// The window handle as an address (a handle is not a pointer this process may dereference).
    hwnd: usize,
    /// The owning process.
    pub pid: u32,
    /// Whether the window was visible when it was found (a window being created is still hidden).
    pub visible: bool,
}

impl PeerWindow {
    fn handle(&self) -> HWND {
        std::ptr::without_provenance_mut(self.hwnd)
    }
}

/// Whether two NT image paths name the same file path (NTFS compares names without case).
fn same_image(a: &str, b: &str) -> bool {
    a.chars()
        .flat_map(char::to_lowercase)
        .eq(b.chars().flat_map(char::to_lowercase))
}

/// The top-level windows of class `class` that another instance of this program owns: a process other than this
/// one, in this session, whose token user is this process's user and whose image path is this process's image
/// path. Visible windows come first. No window title is read. A process that cannot be queried (another user,
/// a higher integrity level, already exited) is skipped.
pub fn find_peer_windows(class: &str) -> Result<Vec<PeerWindow>> {
    let me = std::process::id();
    let session = crate::session::current_session()?;
    let user = crate::token::process_user_sid()?;
    let image = crate::nt::process_image_name(u64::from(me))?;
    let mut peers = Vec::new();
    for (hwnd, pid) in enumerate(Owner::IsNot(me), class) {
        if crate::session::session_of(pid).ok() != Some(session) {
            continue;
        }
        if !crate::nt::process_image_name(u64::from(pid)).is_ok_and(|p| same_image(&p, &image)) {
            continue;
        }
        let owner = crate::token::Token::of_process(pid).and_then(|t| t.user_sid());
        if !owner.is_ok_and(|sid| sid == user) {
            continue;
        }
        // SAFETY: `hwnd` comes from the enumeration; a destroyed window answers FALSE.
        let visible = unsafe { IsWindowVisible(hwnd) } != 0;
        peers.push(PeerWindow {
            hwnd: hwnd.addr(),
            pid,
            visible,
        });
    }
    peers.sort_by_key(|p| !p.visible);
    Ok(peers)
}

/// What [`activate`] did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Activation {
    /// The window was visible; a hidden window (still being created) is left alone.
    pub visible: bool,
    /// The window was minimized and was asked to restore itself.
    pub restored: bool,
    /// Windows accepted the window as the foreground window (it refuses unless this process may set the
    /// foreground, for example because the user just started it; the taskbar button flashes instead).
    pub foreground: bool,
}

/// Restores `window` if it is minimized and brings it to the foreground. The window's process is first allowed to
/// set the foreground itself (`AllowSetForegroundWindow`, effective only while this process has that right), so
/// that its own activation on restore is not refused. A window that is not visible (still being created) is left
/// alone: its process shows it, and the foreground never moves to a window nobody can see. Fails if the handle no
/// longer belongs to `window.pid` (the window was destroyed meanwhile).
pub fn activate(window: &PeerWindow) -> Result<Activation> {
    let hwnd = window.handle();
    let mut pid = 0u32;
    // SAFETY: a window handle (a destroyed one returns 0); `pid` is a valid out pointer.
    let thread = unsafe { GetWindowThreadProcessId(hwnd, &mut pid) };
    if thread == 0 || pid != window.pid {
        return Err(Error::Malformed {
            api: "GetWindowThreadProcessId",
            what: "the window no longer belongs to the process it was found in",
        });
    }
    // SAFETY: no pointer argument. Fails harmlessly when this process may not set the foreground.
    unsafe { AllowSetForegroundWindow(window.pid) };
    // SAFETY: a window handle checked above; a destroyed window answers FALSE.
    if unsafe { IsWindowVisible(hwnd) } == 0 {
        return Ok(Activation {
            visible: false,
            restored: false,
            foreground: false,
        });
    }
    // SAFETY: as above.
    let restored = unsafe { IsIconic(hwnd) } != 0;
    if restored {
        // SAFETY: as above; the asynchronous form posts the request, so a hung window cannot block this process.
        unsafe { ShowWindowAsync(hwnd, SW_RESTORE) };
    }
    // SAFETY: as above.
    let foreground = unsafe { SetForegroundWindow(hwnd) } != 0;
    Ok(Activation {
        visible: true,
        restored,
        foreground,
    })
}

/// How long a test waits for a window of another process to appear.
pub const WINDOW_WAIT: Duration = Duration::from_secs(10);

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use std::sync::mpsc;

    #[test]
    fn os_input_idle_reads_and_grows_without_input() {
        // Input may arrive between the two reads (someone at the keyboard): then the second value is small.
        let first = input_idle_ms().unwrap();
        std::thread::sleep(Duration::from_millis(50));
        let second = input_idle_ms().unwrap();
        assert!(second >= first || second < 50, "{first} then {second}");
    }

    /// The window receives the session messages another process (here: this one, from another thread) sends,
    /// and the loop ends after `WM_CLOSE`.
    #[test]
    fn os_the_session_window_reports_end_session_and_close() {
        let class = format!("perfy-test-window-{}", std::process::id());
        let (tx, rx) = mpsc::channel();
        let stop = Arc::new(AtomicBool::new(false));
        let worker = {
            let (class, stop) = (class.clone(), Arc::clone(&stop));
            std::thread::spawn(move || {
                let window = SessionWindow::create(&class).unwrap();
                window.run(&stop, move |e| tx.send(e).unwrap());
            })
        };
        let me = std::process::id();
        let start = std::time::Instant::now();
        while send_to_process(me, &class, SessionMessage::EndSession { close_app: true }).unwrap()
            == 0
        {
            assert!(start.elapsed() < WINDOW_WAIT, "no window");
            std::thread::sleep(Duration::from_millis(20));
        }
        assert_eq!(
            rx.recv_timeout(Duration::from_secs(5)).unwrap(),
            SessionEvent::Ending { close_app: true }
        );
        assert_eq!(
            send_to_process(me, &class, SessionMessage::Close).unwrap(),
            1
        );
        assert_eq!(
            rx.recv_timeout(Duration::from_secs(5)).unwrap(),
            SessionEvent::Close
        );
        worker.join().unwrap();
        assert_eq!(
            send_to_process(me, &class, SessionMessage::Close).unwrap(),
            0
        );
    }

    /// Environment variable naming the window class of [`os_peer_window_child`].
    const PEER_ENV: &str = "PERFY_WIN_PEER_CLASS";
    /// What the child prints once its window exists (libtest prints the test name on the same line first).
    const PEER_READY: &str = "perfy-win-peer-window-ready";

    /// The other instance of [`os_another_instance_s_window_is_found_and_left_hidden`]: in the process that test
    /// starts (this test binary again), a hidden window of the class in [`PEER_ENV`] that runs until `WM_CLOSE`;
    /// elsewhere it does nothing.
    #[test]
    fn os_peer_window_child() {
        use std::io::Write;
        let Ok(class) = std::env::var(PEER_ENV) else {
            return;
        };
        let window = SessionWindow::create(&class).unwrap();
        println!("{PEER_READY}");
        std::io::stdout().flush().unwrap();
        window.run(&AtomicBool::new(false), |_| {});
    }

    #[test]
    fn os_another_instance_s_window_is_found_and_left_hidden() {
        use std::io::BufRead;
        let class = format!(
            "perfy-test-peer-{}-{:x}",
            std::process::id(),
            std::ptr::from_ref(&0u8) as usize
        );
        // A window of this process never counts as another instance's.
        let stop = Arc::new(AtomicBool::new(false));
        let own = {
            let (class, stop) = (class.clone(), Arc::clone(&stop));
            let (tx, rx) = mpsc::channel();
            let worker = std::thread::spawn(move || {
                let window = SessionWindow::create(&class).unwrap();
                tx.send(()).unwrap();
                window.run(&stop, |_| {});
            });
            rx.recv_timeout(WINDOW_WAIT).unwrap();
            worker
        };
        assert_eq!(find_peer_windows(&class).unwrap(), []);

        let mut child = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "window::tests::os_peer_window_child",
                "--exact",
                "--nocapture",
                "--test-threads",
                "1",
            ])
            .env(PEER_ENV, &class)
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::null())
            .spawn()
            .unwrap();
        // The output stays open until the child ends: libtest writes its result after the window closes.
        let mut lines = std::io::BufReader::new(child.stdout.take().unwrap()).lines();
        let ready = lines
            .by_ref()
            .map_while(std::io::Result::ok)
            .any(|l| l.contains(PEER_READY));
        assert!(ready, "the child window did not start");

        let peers = find_peer_windows(&class).unwrap();
        assert_eq!(
            peers.iter().map(|p| (p.pid, p.visible)).collect::<Vec<_>>(),
            [(child.id(), false)]
        );
        // A hidden window is neither restored nor given the foreground.
        assert_eq!(
            activate(&peers[0]).unwrap(),
            Activation {
                visible: false,
                restored: false,
                foreground: false
            }
        );
        assert_eq!(
            send_to_process(child.id(), &class, SessionMessage::Close).unwrap(),
            1
        );
        assert!(child.wait().unwrap().success());
        drop(lines);
        // The handle of a destroyed window is refused.
        assert!(activate(&peers[0]).is_err());
        assert_eq!(find_peer_windows(&class).unwrap(), []);
        stop.store(true, Ordering::SeqCst);
        own.join().unwrap();
    }

    /// Item 207: another process's window of the class is asked to close (the process ends), a window of this
    /// process is left open, and a class nobody uses closes nothing.
    #[test]
    fn os_another_process_s_window_of_this_user_is_closed() {
        use std::io::BufRead;
        let class = format!(
            "perfy-test-close-{}-{:x}",
            std::process::id(),
            std::ptr::from_ref(&0u8) as usize
        );
        let stop = Arc::new(AtomicBool::new(false));
        let (tx, rx) = mpsc::channel();
        let own = {
            let (class, stop) = (class.clone(), Arc::clone(&stop));
            std::thread::spawn(move || {
                let window = SessionWindow::create(&class).unwrap();
                window.run(&stop, move |e| {
                    let _ = tx.send(e);
                });
            })
        };
        let mut child = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "window::tests::os_peer_window_child",
                "--exact",
                "--nocapture",
                "--test-threads",
                "1",
            ])
            .env(PEER_ENV, &class)
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::null())
            .spawn()
            .unwrap();
        let mut lines = std::io::BufReader::new(child.stdout.take().unwrap()).lines();
        let ready = lines
            .by_ref()
            .map_while(std::io::Result::ok)
            .any(|l| l.contains(PEER_READY));
        assert!(ready, "the child window did not start");
        let found = user_windows(&class).unwrap();
        assert_eq!(
            found.iter().map(|w| w.pid).collect::<Vec<_>>(),
            [child.id()]
        );
        // Just started: young (its creation time is read).
        assert!(found[0].age < Duration::from_secs(60), "{:?}", found[0].age);
        assert!(found[0].close().unwrap());
        assert!(child.wait().unwrap().success(), "WM_CLOSE ended the child");
        drop(lines);
        // The window is gone: closing it again posts nothing (the handle is checked against the held process).
        assert!(!found[0].close().unwrap());
        assert!(
            rx.recv_timeout(Duration::from_millis(200)).is_err(),
            "this process's own window got nothing"
        );
        assert!(user_windows(&class).unwrap().is_empty());
        assert!(user_windows(&format!("{class}-unused")).unwrap().is_empty());
        stop.store(true, Ordering::SeqCst);
        own.join().unwrap();
    }

    #[test]
    fn a_process_age_is_measured_from_its_creation_time() {
        let s = |secs: u64| secs * 10_000_000;
        assert_eq!(age_at(1_000, 1_000 + s(31)), Duration::from_secs(31));
        assert_eq!(age_at(5_000, 1_000), Duration::ZERO, "created later");
        assert_eq!(age_at(-1, s(1)), Duration::ZERO, "out of range");
        assert_eq!(age_at(0, u64::MAX), Duration::from_nanos(u64::MAX));
    }

    #[test]
    fn image_paths_compare_without_case() {
        assert!(same_image(
            r"\Device\HarddiskVolume3\Program Files\Perfy\perfy.exe",
            r"\Device\HarddiskVolume3\PROGRAM FILES\Perfy\Perfy.EXE"
        ));
        assert!(!same_image(
            r"\Device\HarddiskVolume3\Program Files\Perfy\perfy.exe",
            r"\Device\HarddiskVolume3\Users\x\perfy.exe"
        ));
        assert!(!same_image(r"\a\perfy.exe", r"\a\perfy.exe2"));
    }

    /// Item 255: a loop that waits without a time-out still delivers the session messages, and a stop raised from
    /// another thread ends it.
    #[test]
    fn os_a_loop_that_waits_for_its_stop_event_reports_messages_and_ends_on_the_stop() {
        let class = format!("perfy-test-window-until-{}", std::process::id());
        let (tx, rx) = mpsc::channel();
        let (done_tx, done) = mpsc::channel();
        let stop = Arc::new(StopEvent::new().unwrap());
        {
            let (class, stop) = (class.clone(), Arc::clone(&stop));
            std::thread::spawn(move || {
                let window = SessionWindow::create(&class).unwrap();
                window.run_until(&stop, move |e| tx.send(e).unwrap());
                let _ = done_tx.send(());
            });
        }
        let me = std::process::id();
        let start = std::time::Instant::now();
        while send_to_process(me, &class, SessionMessage::EndSession { close_app: false }).unwrap()
            == 0
        {
            assert!(start.elapsed() < WINDOW_WAIT, "no window");
            std::thread::sleep(Duration::from_millis(20));
        }
        assert_eq!(
            rx.recv_timeout(Duration::from_secs(5)).unwrap(),
            SessionEvent::Ending { close_app: false }
        );
        assert!(
            done.recv_timeout(Duration::from_millis(300)).is_err(),
            "the loop waits while nothing is raised"
        );
        stop.set().unwrap();
        assert_eq!(done.recv_timeout(WINDOW_WAIT), Ok(()), "the stop ends it");
        assert_eq!(
            send_to_process(me, &class, SessionMessage::Close).unwrap(),
            0,
            "the window is destroyed"
        );
    }

    #[test]
    fn os_a_stop_event_raised_before_the_loop_ends_it_at_once() {
        let class = format!("perfy-test-window-raised-{}", std::process::id());
        let stop = StopEvent::new().unwrap();
        stop.set().unwrap();
        let (done_tx, done) = mpsc::channel();
        std::thread::spawn(move || {
            SessionWindow::create(&class)
                .unwrap()
                .run_until(&stop, |_| {});
            let _ = done_tx.send(());
        });
        assert_eq!(done.recv_timeout(WINDOW_WAIT), Ok(()));
    }

    #[test]
    fn os_a_stop_request_ends_the_loop() {
        let class = format!("perfy-test-window-stop-{}", std::process::id());
        let stop = Arc::new(AtomicBool::new(false));
        let worker = {
            let (class, stop) = (class.clone(), Arc::clone(&stop));
            std::thread::spawn(move || {
                SessionWindow::create(&class).unwrap().run(&stop, |_| {});
            })
        };
        std::thread::sleep(Duration::from_millis(100));
        stop.store(true, Ordering::SeqCst);
        worker.join().unwrap();
    }
}
