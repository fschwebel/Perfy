//! Message boxes: the Perfy window's last way to tell the user that it could not start or stopped (item 266, S-F13 of
//! the 0.2.4 performance and stability audit, docs/design/ui.md section 1.3). `perfy.exe` has no console when the
//! Start menu starts it (its manifest's `consoleAllocationPolicy` is `detached`, DEC-98), so a failure it writes only
//! to standard error is seen by nobody.
//!
//! - [`interactive`]: whether this process's window station has visible display surfaces (`WSF_VISIBLE` in its
//!   `UOI_FLAGS`): "Window station has visible display surfaces" ("USEROBJECTFLAGS (winuser.h)", Microsoft Learn,
//!   page of 2024-02-22, read 2026-12-21). The interactive window station of a signed-in session (`WinSta0`) has
//!   them; the window stations of session 0 (services and the programs they start, such as a scheduled task set to
//!   run whether the user is signed in or not) and a window station a program creates (tested) have none.
//! - [`error_box`]: an error message box with an OK button and no owner window, shown only where [`interactive`] says
//!   it can be seen. `MessageBoxW` returns only when someone closes the box: on a window station without visible
//!   display surfaces nobody can, and the process would wait for ever.

use crate::bytes::wide_z;
use crate::error::{Error, Result};
use windows_sys::Win32::System::StationsAndDesktops::{
    GetProcessWindowStation, GetUserObjectInformationW, UOI_FLAGS, USEROBJECTFLAGS,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    MB_ICONERROR, MB_OK, MB_SETFOREGROUND, MESSAGEBOX_STYLE, MessageBoxW, WSF_VISIBLE,
};

/// The size of `USEROBJECTFLAGS` (two `BOOL`s and a `DWORD`, winuser.h), as `GetUserObjectInformationW` takes it.
const FLAGS_SIZE: u32 = 12;
const _: () = assert!(size_of::<USEROBJECTFLAGS>() == FLAGS_SIZE as usize);

/// The style of [`error_box`]: an OK button and the error icon, brought to the foreground when Windows lets this
/// process take it (`MB_SETFOREGROUND` goes through `SetForegroundWindow`, so it takes no focus from another program
/// that the user is using). Not topmost and not system-modal: a box that comes while the user works in another
/// program does not cover it.
pub const ERROR_BOX_STYLE: MESSAGEBOX_STYLE = MB_OK | MB_ICONERROR | MB_SETFOREGROUND;

/// Whether a message box of this process can be seen and closed: its window station has visible display surfaces
/// (`WSF_VISIBLE`). False on any other window station, and when the flags cannot be read.
pub fn interactive() -> bool {
    // SAFETY: GetProcessWindowStation has no parameter and no precondition; the handle it returns belongs to the
    // process and is never closed here.
    let station = unsafe { GetProcessWindowStation() };
    if station.is_null() {
        return false;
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
    ok != 0 && flags.dwFlags & WSF_VISIBLE.cast_unsigned() != 0
}

/// Shows an error message box titled `caption` with `text` and an OK button ([`ERROR_BOX_STYLE`]), owned by no window,
/// and waits until the user closes it: `Ok(true)`. `Ok(false)` without a box when this process's window station is
/// not [`interactive`]. An error when `MessageBoxW` fails.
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

#[cfg(test)]
mod tests {
    use super::*;
    use windows_sys::Win32::System::StationsAndDesktops::{
        CloseWindowStation, CreateWindowStationW, SetProcessWindowStation,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::WINSTA_ALL_ACCESS;

    /// A message box is offered only where it can be seen: this process's window station in a signed-in session is
    /// interactive, a window station of its own is not, and the answer follows the process's window station back.
    /// No message box is shown: [`error_box`] is not called (on a station without visible surfaces it would not show
    /// one, but a thread's desktop stays the one it started on, so a fault in [`interactive`] would show it there).
    #[test]
    fn os_a_window_station_of_its_own_is_not_interactive() {
        // The process's window station is process-wide: run alone (as `crate::fresh` does for the DLL search).
        const NAME: &str = "dialog::tests::os_a_window_station_of_its_own_is_not_interactive";
        if !crate::fresh::is_child(NAME) {
            return crate::fresh::run(NAME);
        }
        let before = interactive();
        // Session 0 (services, OpenSSH) has no interactive window station; a signed-in session runs its programs on
        // WinSta0.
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
}
