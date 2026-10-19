//! Monitors and their work areas, for the window's first placement (WINDOW-PLACE): every attached monitor with its
//! bounds and work area (the bounds less the taskbar and docked bars) in physical pixels of the virtual desktop,
//! its effective DPI, and the monitor under the mouse pointer. Needs no session privilege.
//!
//! The coordinates are physical only in a per-monitor DPI-aware process (`perfy.exe` declares PerMonitorV2 in its
//! manifest). The DPI comes from `GetDpiForMonitor` of `shcore.dll`, loaded from System32 on demand and released
//! at once, as the window toolkit does: the executable does not import it, so its import allow-list stays as it is.
//! A monitor whose DPI cannot be read counts as 96.

use crate::error::{Error, Result};
use std::panic::{AssertUnwindSafe, catch_unwind};
use windows_sys::Win32::Foundation::{FALSE, FreeLibrary, LPARAM, POINT, RECT, TRUE};
use windows_sys::Win32::Graphics::Gdi::{
    EnumDisplayMonitors, GetMonitorInfoW, HDC, HMONITOR, MONITOR_DEFAULTTONULL, MONITORINFO,
    MonitorFromPoint,
};
use windows_sys::Win32::System::LibraryLoader::{
    GetProcAddress, LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{GetCursorPos, MONITORINFOF_PRIMARY};

/// Most monitors listed (a bound on a count the system reports).
const MAX_MONITORS: usize = 64;

/// The DPI of a monitor that cannot be read.
pub const DEFAULT_DPI: u32 = 96;

/// A rectangle in physical pixels, `right` and `bottom` exclusive.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rect {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

impl From<RECT> for Rect {
    fn from(r: RECT) -> Rect {
        Rect {
            left: r.left,
            top: r.top,
            right: r.right,
            bottom: r.bottom,
        }
    }
}

/// One attached monitor.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MonitorArea {
    /// The whole monitor.
    pub bounds: Rect,
    /// The monitor less the taskbar and docked bars.
    pub work: Rect,
    /// The effective DPI (96 at 100 % scaling).
    pub dpi: u32,
    pub primary: bool,
}

/// The monitors and, when known, the index of the one under the mouse pointer.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Monitors {
    pub list: Vec<MonitorArea>,
    pub under_pointer: Option<usize>,
}

/// `GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut x, &mut y)`.
type GetDpiForMonitor = unsafe extern "system" fn(HMONITOR, i32, *mut u32, *mut u32) -> i32;

/// `MDT_EFFECTIVE_DPI`.
const EFFECTIVE_DPI: i32 = 0;

struct Collected {
    monitors: Vec<(HMONITOR, MonitorArea)>,
    dpi: Option<GetDpiForMonitor>,
}

fn info_of(monitor: HMONITOR) -> Option<MONITORINFO> {
    let mut info = MONITORINFO {
        cbSize: size_of::<MONITORINFO>() as u32,
        rcMonitor: RECT {
            left: 0,
            top: 0,
            right: 0,
            bottom: 0,
        },
        rcWork: RECT {
            left: 0,
            top: 0,
            right: 0,
            bottom: 0,
        },
        dwFlags: 0,
    };
    // SAFETY: `monitor` is a handle of the enumeration (or of `MonitorFromPoint`); `info` is a valid out structure
    // with `cbSize` set.
    let ok = unsafe { GetMonitorInfoW(monitor, &mut info) };
    (ok != 0).then_some(info)
}

unsafe extern "system" fn collect(
    monitor: HMONITOR,
    _dc: HDC,
    _rect: *mut RECT,
    lparam: LPARAM,
) -> i32 {
    let result = catch_unwind(AssertUnwindSafe(|| {
        // SAFETY: `lparam` is the `Collected` that `monitors` passed to EnumDisplayMonitors, alive and not
        // otherwise borrowed during the enumeration.
        let collected = unsafe { &mut *(lparam as *mut Collected) };
        if collected.monitors.len() >= MAX_MONITORS {
            return FALSE;
        }
        if let Some(info) = info_of(monitor) {
            let dpi = collected
                .dpi
                .and_then(|f| dpi_of(f, monitor))
                .unwrap_or(DEFAULT_DPI);
            collected.monitors.push((
                monitor,
                MonitorArea {
                    bounds: info.rcMonitor.into(),
                    work: info.rcWork.into(),
                    dpi,
                    primary: info.dwFlags & MONITORINFOF_PRIMARY != 0,
                },
            ));
        }
        TRUE
    }));
    // A panic must not unwind through the OS: stop the enumeration instead.
    result.unwrap_or(FALSE)
}

fn dpi_of(f: GetDpiForMonitor, monitor: HMONITOR) -> Option<u32> {
    let (mut x, mut y) = (0u32, 0u32);
    // SAFETY: `f` is `GetDpiForMonitor` resolved from the loaded `shcore.dll`, which stays loaded for the call;
    // `monitor` is a handle of the enumeration; both out pointers are valid.
    let hr = unsafe { f(monitor, EFFECTIVE_DPI, &mut x, &mut y) };
    (hr >= 0 && x >= 24).then_some(x)
}

/// A System32 `shcore.dll` and its `GetDpiForMonitor`; the module is released on drop.
struct Shcore {
    module: windows_sys::Win32::Foundation::HMODULE,
    function: GetDpiForMonitor,
}

impl Shcore {
    fn load() -> Option<Shcore> {
        let name = crate::bytes::wide_z("shcore.dll");
        // SAFETY: a NUL-terminated name, a null file handle and a flag that restricts the search to System32.
        let module = unsafe {
            LoadLibraryExW(
                name.as_ptr(),
                std::ptr::null_mut(),
                LOAD_LIBRARY_SEARCH_SYSTEM32,
            )
        };
        if module.is_null() {
            return None;
        }
        // SAFETY: `module` is a loaded module; the name is NUL-terminated.
        let address = unsafe { GetProcAddress(module, c"GetDpiForMonitor".as_ptr().cast()) };
        match address {
            Some(address) => {
                // SAFETY: `GetDpiForMonitor` has exactly the signature of [`GetDpiForMonitor`] (shellscalingapi.h).
                let function: GetDpiForMonitor = unsafe { std::mem::transmute(address) };
                Some(Shcore { module, function })
            }
            None => {
                // SAFETY: `module` was loaded above and is not used again.
                unsafe { FreeLibrary(module) };
                None
            }
        }
    }
}

impl Drop for Shcore {
    fn drop(&mut self) {
        // SAFETY: the module was loaded by `load` and the function pointer is not used after the drop.
        unsafe { FreeLibrary(self.module) };
    }
}

/// The attached monitors in the system's order, with the one under the mouse pointer. An empty list is a valid
/// answer (a session without a display); an error only when the enumeration itself fails.
pub fn monitors() -> Result<Monitors> {
    let shcore = Shcore::load();
    let mut collected = Collected {
        monitors: Vec::new(),
        dpi: shcore.as_ref().map(|s| s.function),
    };
    // SAFETY: a null device context and rectangle enumerate every monitor of the virtual screen; the callback only
    // reads `lparam`, which points to `collected` for the whole call.
    let ok = unsafe {
        EnumDisplayMonitors(
            std::ptr::null_mut(),
            std::ptr::null(),
            Some(collect),
            (&mut collected as *mut Collected) as LPARAM,
        )
    };
    if ok == 0 && collected.monitors.is_empty() {
        return Err(Error::last("EnumDisplayMonitors"));
    }
    let mut point = POINT { x: 0, y: 0 };
    // SAFETY: `point` is a valid out pointer.
    let under = if unsafe { GetCursorPos(&mut point) } != 0 {
        // SAFETY: a plain point; the flag returns null when no monitor holds it.
        let monitor = unsafe { MonitorFromPoint(point, MONITOR_DEFAULTTONULL) };
        collected
            .monitors
            .iter()
            .position(|(handle, _)| *handle == monitor)
    } else {
        None
    };
    Ok(Monitors {
        list: collected.monitors.into_iter().map(|(_, m)| m).collect(),
        under_pointer: under,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Valid on any Windows session: every listed monitor has a non-empty work area inside its bounds, a sane DPI
    /// and at most one is primary; the pointer's monitor, when known, is in the list.
    #[test]
    fn os_the_monitors_have_work_areas_inside_their_bounds() {
        let found = monitors().unwrap();
        for m in &found.list {
            assert!(
                m.work.right > m.work.left && m.work.bottom > m.work.top,
                "{m:?}"
            );
            assert!(
                m.work.left >= m.bounds.left
                    && m.work.top >= m.bounds.top
                    && m.work.right <= m.bounds.right
                    && m.work.bottom <= m.bounds.bottom,
                "{m:?}"
            );
            assert!((48..=960).contains(&m.dpi), "{m:?}");
        }
        assert!(found.list.iter().filter(|m| m.primary).count() <= 1);
        if let Some(i) = found.under_pointer {
            assert!(i < found.list.len());
        }
    }
}
