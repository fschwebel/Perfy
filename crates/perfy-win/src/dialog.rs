//! Message boxes: the Perfy window's last way to tell the user that it could not start or stopped (item 266, S-F13 of
//! the 0.2.4 performance and stability audit, docs/design/ui.md section 1.3). `perfy.exe` has no console when the
//! Start menu starts it (its manifest's `consoleAllocationPolicy` is `detached`, DEC-98), so a failure it writes only
//! to standard error is seen by nobody.
//!
//! - [`interactive`]: whether someone can see and close a message box of the calling thread. [`can_show`] decides
//!   from three readings: the process runs in a session other than 0; its window station has visible display
//!   surfaces (`WSF_VISIBLE` in its `UOI_FLAGS`: "Window station has visible display surfaces", "USEROBJECTFLAGS
//!   (winuser.h)", Microsoft Learn, page of 2024-02-22, read 2026-12-21); and the thread's desktop is
//!   [`USER_DESKTOP`], the desktop of `WinSta0` that the signed-in user sees and that a locked session returns to.
//!   Session 0 runs the services and what they start; its own `WinSta0` (an interactive service, a program started
//!   there with `psexec -s -i 0`) can carry the flag, but nobody views session 0 since its isolation (Windows Vista),
//!   so the session is checked as well. A window station that a program creates has no visible surfaces, and a
//!   desktop that a program creates on `WinSta0` is seen only if that program switches to it (both tested).
//! - [`error_box`]: an error message box with an OK button and no owner window, shown only where [`interactive`] says
//!   it can be seen. `MessageBoxW` returns only when someone closes the box: where nobody can, the thread would wait
//!   for ever.
//! - [`stop_raw_input`]: removes this process's raw-input registration of mice and keyboards before a box is shown on
//!   a thread where winit's event loop ran (BC-3397). winit registers them for its thread's message window when its
//!   event loop is created, and eframe keeps that event loop on the thread after its run; the box's modal loop would
//!   deliver every mouse report and key press to winit, which buffers each one, without a bound, while no handler
//!   runs (winit 0.30.13 `EventLoopRunner::send_event`). Nothing else in Perfy reads raw input.

use crate::bytes::wide_z;
use crate::error::{Error, Result};
use windows_sys::Win32::System::StationsAndDesktops::{
    GetProcessWindowStation, GetThreadDesktop, GetUserObjectInformationW, UOI_FLAGS, UOI_NAME,
    USEROBJECTFLAGS,
};
use windows_sys::Win32::System::Threading::GetCurrentThreadId;
use windows_sys::Win32::UI::Input::{RAWINPUTDEVICE, RIDEV_REMOVE, RegisterRawInputDevices};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    MB_ICONERROR, MB_OK, MB_SETFOREGROUND, MESSAGEBOX_STYLE, MessageBoxW, WSF_VISIBLE,
};

/// The size of `USEROBJECTFLAGS` (two `BOOL`s and a `DWORD`, winuser.h), as `GetUserObjectInformationW` takes it.
const FLAGS_SIZE: u32 = 12;
const _: () = assert!(size_of::<USEROBJECTFLAGS>() == FLAGS_SIZE as usize);

/// The desktop of `WinSta0` that the signed-in user sees: Windows names it `Default`. A locked session shows the
/// `Winlogon` desktop and returns to this one, so a box shown there while the session is locked is seen at sign-in.
pub const USER_DESKTOP: &str = "Default";

/// The UTF-16 units read of a desktop's name, its terminator included; a longer name is not [`USER_DESKTOP`], and
/// reading it fails, which counts the same.
const NAME_UNITS: usize = 64;
/// [`NAME_UNITS`] in bytes, as `GetUserObjectInformationW` takes it.
const NAME_BYTES: u32 = 128;
const _: () = assert!(NAME_UNITS * size_of::<u16>() == NAME_BYTES as usize);

/// The HID usage page and usages that winit 0.30 registers for raw input
/// (`register_all_mice_and_keyboards_for_raw_input`): generic desktop controls, mouse and keyboard.
const GENERIC_DESKTOP: u16 = 0x01;
const MOUSE: u16 = 0x02;
const KEYBOARD: u16 = 0x06;

/// The size of `RAWINPUTDEVICE` (two `USHORT`s, a `DWORD` and an `HWND`, winuser.h), as the raw-input functions
/// take it.
const DEVICE_SIZE: u32 = 16;
const _: () = assert!(size_of::<RAWINPUTDEVICE>() == DEVICE_SIZE as usize);

/// The style of [`error_box`]: an OK button and the error icon, brought to the foreground when Windows lets this
/// process take it (`MB_SETFOREGROUND` goes through `SetForegroundWindow`, so it takes no focus from another program
/// that the user is using). Not topmost and not system-modal: a box that comes while the user works in another
/// program does not cover it.
pub const ERROR_BOX_STYLE: MESSAGEBOX_STYLE = MB_OK | MB_ICONERROR | MB_SETFOREGROUND;

/// Whether someone can see and close a message box of the calling thread ([`can_show`] on this process's session,
/// its window station's flags and this thread's desktop). False when one of them cannot be read.
pub fn interactive() -> bool {
    can_show(
        crate::session::current_session().ok(),
        station_flags(),
        thread_desktop().as_deref(),
    )
}

/// The decision of [`interactive`] from what it reads, `None` where a reading failed: a session other than 0, a window
/// station whose flags carry `WSF_VISIBLE`, and the desktop [`USER_DESKTOP`] (compared without regard to case, as
/// Windows compares the names of its objects).
pub fn can_show(session: Option<u32>, station_flags: Option<u32>, desktop: Option<&str>) -> bool {
    session.is_some_and(|s| s != 0)
        && station_flags.is_some_and(|f| f & WSF_VISIBLE.cast_unsigned() != 0)
        && desktop.is_some_and(|d| d.eq_ignore_ascii_case(USER_DESKTOP))
}

/// The flags of this process's window station (`dwFlags` of `UOI_FLAGS`), `None` when they cannot be read.
fn station_flags() -> Option<u32> {
    // SAFETY: GetProcessWindowStation has no parameter and no precondition; the handle it returns belongs to the
    // process and is never closed here.
    let station = unsafe { GetProcessWindowStation() };
    if station.is_null() {
        return None;
    }
    let mut flags = USEROBJECTFLAGS::default();
    let mut needed = 0u32;
    // SAFETY: `station` is this process's window station; `flags` is a writable USEROBJECTFLAGS of FLAGS_SIZE bytes
    // (asserted above) and `needed` a writable u32, both live for the call.
    let ok = unsafe {
        GetUserObjectInformationW(
            station,
            UOI_FLAGS,
            (&raw mut flags).cast(),
            FLAGS_SIZE,
            &raw mut needed,
        )
    };
    (ok != 0).then_some(flags.dwFlags)
}

/// The name of the calling thread's desktop (`UOI_NAME`), `None` when it cannot be read.
fn thread_desktop() -> Option<String> {
    // SAFETY: GetCurrentThreadId has no parameter and no precondition.
    let thread = unsafe { GetCurrentThreadId() };
    // SAFETY: `thread` is the calling thread's id; the handle returned belongs to the thread's desktop assignment and
    // is not to be closed ("You do not need to call the CloseDesktop function to close the returned handle").
    let desktop = unsafe { GetThreadDesktop(thread) };
    if desktop.is_null() {
        return None;
    }
    let mut name = [0u16; NAME_UNITS];
    let mut needed = 0u32;
    // SAFETY: `desktop` is the calling thread's desktop; `name` is writable for NAME_BYTES bytes (asserted above) and
    // `needed` a writable u32, both live for the call.
    let ok = unsafe {
        GetUserObjectInformationW(
            desktop,
            UOI_NAME,
            name.as_mut_ptr().cast(),
            NAME_BYTES,
            &raw mut needed,
        )
    };
    if ok == 0 {
        return None;
    }
    let end = name.iter().position(|&unit| unit == 0)?;
    String::from_utf16(name.get(..end)?).ok()
}

/// Shows an error message box titled `caption` with `text` and an OK button ([`ERROR_BOX_STYLE`]), owned by no window,
/// and waits until the user closes it: `Ok(true)`. `Ok(false)` without a box when the calling thread is not
/// [`interactive`]. An error when `MessageBoxW` fails.
pub fn error_box(caption: &str, text: &str) -> Result<bool> {
    if !interactive() {
        return Ok(false);
    }
    let caption = wide_z(caption);
    let text = wide_z(text);
    // SAFETY: `text` and `caption` are NUL-terminated UTF-16 strings that outlive the call (Windows copies them); a
    // null owner window is allowed (the box has no owner); the style is a combination of documented MB_ flags.
    let answer = unsafe {
        MessageBoxW(
            std::ptr::null_mut(),
            text.as_ptr(),
            caption.as_ptr(),
            ERROR_BOX_STYLE,
        )
    };
    if answer == 0 {
        return Err(Error::last("MessageBoxW"));
    }
    Ok(true)
}

/// Removes this process's raw-input registration of mice and keyboards (`RegisterRawInputDevices` with
/// `RIDEV_REMOVE` and no target window, as that flag requires): Windows then sends this process no `WM_INPUT` and no
/// `WM_INPUT_DEVICE_CHANGE`. Succeeds when nothing is registered.
pub fn stop_raw_input() -> Result<()> {
    let devices = [MOUSE, KEYBOARD].map(|usage| RAWINPUTDEVICE {
        usUsagePage: GENERIC_DESKTOP,
        usUsage: usage,
        dwFlags: RIDEV_REMOVE,
        hwndTarget: std::ptr::null_mut(),
    });
    let count = u32::try_from(devices.len()).unwrap_or(0);
    // SAFETY: `devices` holds `count` initialized RAWINPUTDEVICE values of DEVICE_SIZE bytes each (asserted above)
    // and lives for the call; Windows only reads it.
    let ok = unsafe { RegisterRawInputDevices(devices.as_ptr(), count, DEVICE_SIZE) };
    if ok == 0 {
        return Err(Error::last("RegisterRawInputDevices"));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;
    use std::time::Duration;
    use windows_sys::Win32::Foundation::GENERIC_ALL;
    use windows_sys::Win32::System::StationsAndDesktops::{
        CloseDesktop, CloseWindowStation, CreateDesktopW, CreateWindowStationW, HDESK,
        SetProcessWindowStation, SetThreadDesktop,
    };
    use windows_sys::Win32::UI::Input::GetRegisteredRawInputDevices;
    use windows_sys::Win32::UI::WindowsAndMessaging::WINSTA_ALL_ACCESS;

    /// A box is offered only in a session other than 0, on a window station with visible surfaces and on the
    /// user's desktop: session 0's `WinSta0` carries the flag but nobody views it, and a desktop that a program
    /// created is not the one the user sees. A reading that failed offers none.
    #[test]
    fn a_box_is_offered_only_on_the_users_desktop_of_a_visible_station_outside_session_0() {
        let visible = Some(WSF_VISIBLE.cast_unsigned());
        let cases = [
            can_show(Some(1), visible, Some("Default")),
            can_show(Some(3), visible, Some("default")),
            can_show(Some(0), visible, Some("Default")),
            can_show(None, visible, Some("Default")),
            can_show(Some(1), Some(0), Some("Default")),
            can_show(Some(1), None, Some("Default")),
            can_show(Some(1), visible, Some("Winlogon")),
            can_show(Some(1), visible, Some("perfy-test-1-2-box")),
            can_show(Some(1), visible, None),
        ];
        assert_eq!(
            cases,
            [true, true, false, false, false, false, false, false, false]
        );
    }

    /// The answer follows the process's window station: interactive on its own in a signed-in session, not on a
    /// window station it creates (no visible display surfaces), interactive again once back. No message box is
    /// shown: [`error_box`] is not called.
    #[test]
    fn os_a_window_station_of_its_own_is_not_interactive() {
        // The process's window station is process-wide: run alone (as `crate::fresh` does for the DLL search).
        const NAME: &str = "dialog::tests::os_a_window_station_of_its_own_is_not_interactive";
        if !crate::fresh::is_child(NAME) {
            return crate::fresh::run(NAME);
        }
        let before = interactive();
        // Session 0 (services, OpenSSH) is never interactive; a signed-in session runs its programs on WinSta0's
        // Default desktop.
        if crate::session::current_session().unwrap() != 0 {
            assert!(before, "WinSta0 of a signed-in session");
        }
        // SAFETY: no precondition; GetProcessWindowStation's handle is never closed.
        let original = unsafe { GetProcessWindowStation() };
        assert!(!original.is_null());
        // SAFETY: a null name lets Windows name the station after this logon session (only administrators may name
        // one); no security attributes; the handle is closed below.
        let own = unsafe {
            CreateWindowStationW(
                std::ptr::null(),
                0,
                WINSTA_ALL_ACCESS.cast_unsigned(),
                std::ptr::null(),
            )
        };
        assert!(!own.is_null(), "{}", std::io::Error::last_os_error());
        // SAFETY: `own` is a window station handle just created with all access.
        assert_ne!(unsafe { SetProcessWindowStation(own) }, 0);
        let on_its_own = interactive();
        // SAFETY: `original` is the process's window station from GetProcessWindowStation.
        assert_ne!(unsafe { SetProcessWindowStation(original) }, 0);
        // SAFETY: `own` is no longer the process's window station and is closed once.
        unsafe { CloseWindowStation(own) };
        assert!(!on_its_own, "a window station a program creates");
        assert_eq!(interactive(), before, "back on the process's own station");
    }

    /// A desktop handle moved to the thread that uses it.
    struct Desktop(HDESK);
    // SAFETY: a desktop handle is a process-wide kernel handle; the thread that receives it only assigns it to itself
    // while the creating thread keeps it open (until the join).
    unsafe impl Send for Desktop {}

    /// [`error_box`] on a thread whose desktop nobody sees returns at once without a box: the thread moves to a
    /// desktop of its own on this process's window station (in a signed-in session, a hidden desktop of `WinSta0`).
    /// Without the check, `MessageBoxW` would show the box on that desktop, where nobody can close it, and no
    /// answer would come within the limit; the box, if any, is never on the user's desktop.
    #[test]
    fn os_a_box_on_a_desktop_nobody_sees_returns_without_showing() {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .subsec_nanos();
        let name = wide_z(&format!("perfy-test-{}-{nanos:x}-box", std::process::id()));
        // SAFETY: `name` is NUL-terminated and outlives the call; device and mode must be null; no flags; default
        // security; the handle is closed below, after the thread that uses it ended.
        let desktop = unsafe {
            CreateDesktopW(
                name.as_ptr(),
                std::ptr::null(),
                std::ptr::null(),
                0,
                GENERIC_ALL,
                std::ptr::null(),
            )
        };
        assert!(!desktop.is_null(), "{}", std::io::Error::last_os_error());
        let (answer, answered) = mpsc::channel();
        let handle = Desktop(desktop);
        let thread = std::thread::spawn(move || {
            let handle = handle;
            // SAFETY: a new thread has no window and no hook yet; `handle.0` is the desktop created above on this
            // process's window station, open until this thread is joined.
            let moved = unsafe { SetThreadDesktop(handle.0) } != 0;
            let shown = moved.then(|| error_box("Perfy test", "No one can see this box."));
            let _ = answer.send(shown);
        });
        let shown = answered.recv_timeout(Duration::from_secs(10));
        let joined = shown.is_ok() && thread.join().is_ok();
        if joined {
            // SAFETY: `desktop` was created above and the thread that used it has ended; closed once.
            unsafe { CloseDesktop(desktop) };
        }
        assert_eq!(shown, Ok(Some(Ok(false))));
    }

    /// The raw-input devices registered by this process.
    fn registered_raw_input() -> u32 {
        let mut list = [RAWINPUTDEVICE::default(); 8];
        let mut room = u32::try_from(list.len()).unwrap();
        // SAFETY: `list` is writable for `room` RAWINPUTDEVICE values of DEVICE_SIZE bytes and `room` a writable u32,
        // both live for the call.
        unsafe { GetRegisteredRawInputDevices(list.as_mut_ptr(), &raw mut room, DEVICE_SIZE) }
    }

    /// Raw-input registrations belong to the process: in a process of its own, register mice and keyboards (no
    /// target window: input follows the keyboard focus, and this process has no window, so nothing reaches it),
    /// remove them, and remove again with nothing registered.
    #[test]
    fn os_stop_raw_input_removes_the_mouse_and_keyboard_registrations() {
        const NAME: &str =
            "dialog::tests::os_stop_raw_input_removes_the_mouse_and_keyboard_registrations";
        if !crate::fresh::is_child(NAME) {
            return crate::fresh::run(NAME);
        }
        let devices = [MOUSE, KEYBOARD].map(|usage| RAWINPUTDEVICE {
            usUsagePage: GENERIC_DESKTOP,
            usUsage: usage,
            dwFlags: 0,
            hwndTarget: std::ptr::null_mut(),
        });
        // SAFETY: `devices` holds two initialized RAWINPUTDEVICE values of DEVICE_SIZE bytes and lives for the call.
        let registered = unsafe { RegisterRawInputDevices(devices.as_ptr(), 2, DEVICE_SIZE) };
        assert_ne!(registered, 0, "{}", std::io::Error::last_os_error());
        let before = registered_raw_input();
        let first = stop_raw_input();
        let after = registered_raw_input();
        let again = stop_raw_input();
        assert_eq!((before, first, after, again), (2, Ok(()), 0, Ok(())));
    }
}
