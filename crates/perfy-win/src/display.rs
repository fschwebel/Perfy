//! Monitors and their EDID (inventory, docs/design/sensors.md section 12): every monitor device the system knows
//! (`DISPLAY` enumerator, present or not) and the `EDID` value of each one's hardware key (`Device Parameters`),
//! opened with `KEY_QUERY_VALUE` through the configuration manager, which works without a session or privilege.
//! Item 223: the displays connected now ([`connected`], read by the agent in the user's session) narrow that list
//! in the inventory, so the inventory changes when a monitor is connected, disconnected or switched off for longer
//! than the agent's two reads (sensors.md section 12).
//! Item 406: the refresh rate Windows runs the display that shows the foreground window at ([`foreground`],
//! [`showing`], read by the agent): the active mode, where the EDID gives only the monitor's preferred timing.
//! Item 466: which display of the [`connected`] list shows the foreground window, so that the inventory facts of that
//! display, not those of the primary one, describe the display a game ran on. Item 483 (R466-F2): [`showing`] gives
//! both from one read of the display configuration, so a change of the displays between two reads cannot pair one
//! display's rate with another's place in the list.
//!
//! The EDID bytes include the monitor's serial number (bytes 12-15 and the 0xFF descriptor): callers parse
//! only the timing and range fields and never store, log or print the raw bytes.

#![deny(
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    clippy::unwrap_used
)]

use crate::error::{CodeKind, Error, Result};
use crate::pci;
use crate::reg::{self, Key};
use windows_sys::Win32::Devices::DeviceAndDriverInstallation::{
    CM_Open_DevNode_Key, CM_REGISTRY_HARDWARE, CR_SUCCESS, RegDisposition_OpenExisting,
};
use windows_sys::Win32::System::Registry::HKEY;

/// One monitor the system knows (connected now or before).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Monitor {
    /// Device instance id (`DISPLAY\<model>\<instance>`); an identifier of the port, never stored.
    pub instance_id: String,
    /// The EDID value: `Ok(None)` when the monitor has none (no hardware key, or no `EDID` value in it), `Err`
    /// when it could not be read (BC-2840: an error is not a monitor without an EDID).
    pub edid: Result<Option<Vec<u8>>>,
}

/// `CR_NO_SUCH_REGISTRY_KEY`: the device has no hardware key, so no EDID.
const CR_NO_SUCH_REGISTRY_KEY: u32 = 0x2E;

/// Opens the hardware key (`Device Parameters`) of device node `node` for queries.
fn hardware_key(node: u32) -> Result<Key> {
    let mut key: HKEY = std::ptr::null_mut();
    // SAFETY: `key` is a valid out pointer; the access is KEY_QUERY_VALUE only and the disposition opens an
    // existing key (never creates one).
    let cr = unsafe {
        CM_Open_DevNode_Key(
            node,
            reg::QUERY_ONLY,
            0,
            RegDisposition_OpenExisting,
            &mut key,
            CM_REGISTRY_HARDWARE,
        )
    };
    if cr != CR_SUCCESS {
        return Err(Error::cr("CM_Open_DevNode_Key", cr));
    }
    // SAFETY: CM_Open_DevNode_Key succeeded, so `key` is an open key owned by nobody else.
    Ok(unsafe { Key::from_raw(key) })
}

/// The monitors the system knows, present or not, sorted by instance id, with their EDID.
pub fn monitors() -> Result<Vec<Monitor>> {
    let mut out = Vec::new();
    for instance_id in pci::known_device_ids("DISPLAY")? {
        let edid = no_key_is_no_edid(
            pci::locate_known(&instance_id)
                .and_then(hardware_key)
                .and_then(|key| reg::query_binary(&key, "EDID")),
        );
        out.push(Monitor { instance_id, edid });
    }
    out.sort_by(|a, b| a.instance_id.cmp(&b.instance_id));
    out.dedup_by(|b, a| a.instance_id == b.instance_id);
    Ok(out)
}

/// An EDID read whose only failure is a device without a hardware key is a monitor without an EDID; every other
/// failure stays an error (BC-2840).
fn no_key_is_no_edid(read: Result<Option<Vec<u8>>>) -> Result<Option<Vec<u8>>> {
    match read {
        Err(e) if e.code() == Some((CodeKind::ConfigRet, CR_NO_SUCH_REGISTRY_KEY)) => Ok(None),
        read => read,
    }
}

// --- Connected displays (item 223) -----------------------------------------------------------------------

/// How a connected display is attached, from its display path's output technology (`DISPLAYCONFIG_VIDEO_OUTPUT_
/// TECHNOLOGY`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Connection {
    /// The laptop's own panel: internal, LVDS, embedded DisplayPort or embedded UDI.
    BuiltIn,
    Hdmi,
    /// External DisplayPort, also over USB-C (USB tunnel).
    DisplayPort,
    Dvi,
    /// HD15 (VGA).
    Vga,
    /// Miracast.
    Wireless,
    /// An indirect display driver on a wire (USB display adapters).
    Usb,
    /// An indirect display driver without a device (virtual monitors of VR, streaming or remote-desktop tools).
    Virtual,
    Other,
}

impl Connection {
    /// The connection of output technology `tech`.
    pub fn from_technology(tech: i32) -> Connection {
        use windows_sys::Win32::Devices::Display::{
            DISPLAYCONFIG_OUTPUT_TECHNOLOGY_DISPLAYPORT_EMBEDDED,
            DISPLAYCONFIG_OUTPUT_TECHNOLOGY_DISPLAYPORT_EXTERNAL,
            DISPLAYCONFIG_OUTPUT_TECHNOLOGY_DISPLAYPORT_USB_TUNNEL,
            DISPLAYCONFIG_OUTPUT_TECHNOLOGY_DVI, DISPLAYCONFIG_OUTPUT_TECHNOLOGY_HD15,
            DISPLAYCONFIG_OUTPUT_TECHNOLOGY_HDMI, DISPLAYCONFIG_OUTPUT_TECHNOLOGY_INDIRECT_VIRTUAL,
            DISPLAYCONFIG_OUTPUT_TECHNOLOGY_INDIRECT_WIRED,
            DISPLAYCONFIG_OUTPUT_TECHNOLOGY_INTERNAL, DISPLAYCONFIG_OUTPUT_TECHNOLOGY_LVDS,
            DISPLAYCONFIG_OUTPUT_TECHNOLOGY_MIRACAST, DISPLAYCONFIG_OUTPUT_TECHNOLOGY_UDI_EMBEDDED,
        };
        match tech {
            DISPLAYCONFIG_OUTPUT_TECHNOLOGY_INTERNAL
            | DISPLAYCONFIG_OUTPUT_TECHNOLOGY_LVDS
            | DISPLAYCONFIG_OUTPUT_TECHNOLOGY_DISPLAYPORT_EMBEDDED
            | DISPLAYCONFIG_OUTPUT_TECHNOLOGY_UDI_EMBEDDED => Connection::BuiltIn,
            DISPLAYCONFIG_OUTPUT_TECHNOLOGY_HDMI => Connection::Hdmi,
            DISPLAYCONFIG_OUTPUT_TECHNOLOGY_DISPLAYPORT_EXTERNAL
            | DISPLAYCONFIG_OUTPUT_TECHNOLOGY_DISPLAYPORT_USB_TUNNEL => Connection::DisplayPort,
            DISPLAYCONFIG_OUTPUT_TECHNOLOGY_DVI => Connection::Dvi,
            DISPLAYCONFIG_OUTPUT_TECHNOLOGY_HD15 => Connection::Vga,
            DISPLAYCONFIG_OUTPUT_TECHNOLOGY_MIRACAST => Connection::Wireless,
            DISPLAYCONFIG_OUTPUT_TECHNOLOGY_INDIRECT_WIRED => Connection::Usb,
            DISPLAYCONFIG_OUTPUT_TECHNOLOGY_INDIRECT_VIRTUAL => Connection::Virtual,
            _ => Connection::Other,
        }
    }
}

/// One display Windows shows the desktop on now (an active display path).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Connected {
    /// The monitor's device instance id (`DISPLAY\<model>\<instance>`, from the path's monitor device path),
    /// upper case; `None` when the path names no monitor device. An identifier of the port, never stored.
    pub instance_id: Option<String>,
    pub connection: Connection,
    /// The desktop's primary display (its source at position 0,0).
    pub primary: bool,
}

/// `\\?\DISPLAY#ABC1234#4&1a2b3c4d&0&UID256#{e6f07b5f-...}` -> `DISPLAY\ABC1234\4&1A2B3C4D&0&UID256`: the device
/// instance id of a monitor device interface path, upper case; `None` for any other shape.
pub fn instance_of_interface(path: &str) -> Option<String> {
    let rest = path.strip_prefix(r"\\?\")?;
    let (id, guid) = rest.rsplit_once("#{")?;
    if !guid.ends_with('}') || !id.is_ascii() {
        return None;
    }
    let id = id.replace('#', "\\").to_ascii_uppercase();
    let mut parts = id.split('\\');
    let ok = parts.next() == Some("DISPLAY")
        && parts.next().is_some_and(|p| !p.is_empty())
        && parts.next().is_some_and(|p| !p.is_empty())
        && parts.next().is_none()
        && !id.chars().any(|c| c.is_ascii_control());
    ok.then_some(id)
}

/// The active display paths and the mode table that goes with them (`QueryDisplayConfig(QDC_ONLY_ACTIVE_PATHS)`),
/// at most [`MAX_PATHS`] paths and twice as many modes. Needs the caller's interactive session (a service in
/// session 0, or a remote session, gets `ERROR_ACCESS_DENIED`).
fn active_paths() -> Result<(
    Vec<windows_sys::Win32::Devices::Display::DISPLAYCONFIG_PATH_INFO>,
    Vec<windows_sys::Win32::Devices::Display::DISPLAYCONFIG_MODE_INFO>,
)> {
    use windows_sys::Win32::Devices::Display::{
        DISPLAYCONFIG_MODE_INFO, DISPLAYCONFIG_PATH_INFO, GetDisplayConfigBufferSizes,
        QDC_ONLY_ACTIVE_PATHS, QueryDisplayConfig,
    };
    use windows_sys::Win32::Foundation::{ERROR_INSUFFICIENT_BUFFER, ERROR_SUCCESS};
    // The configuration can change between the size query and the query: retried a few times.
    for _ in 0..3 {
        let (mut n_paths, mut n_modes) = (0u32, 0u32);
        // SAFETY: both out pointers are valid for the call.
        let rc = unsafe {
            GetDisplayConfigBufferSizes(QDC_ONLY_ACTIVE_PATHS, &mut n_paths, &mut n_modes)
        };
        if rc != ERROR_SUCCESS {
            return Err(Error::win32("GetDisplayConfigBufferSizes", rc));
        }
        let paths_len = usize::try_from(n_paths).unwrap_or(0).min(MAX_PATHS);
        let modes_len = usize::try_from(n_modes)
            .unwrap_or(0)
            .min(MAX_PATHS.saturating_mul(2));
        // SAFETY: the structures are plain data (integers, LUIDs, unions of plain data): all-zero is valid.
        let mut paths: Vec<DISPLAYCONFIG_PATH_INFO> =
            vec![unsafe { core::mem::zeroed() }; paths_len];
        // SAFETY: as above.
        let mut modes: Vec<DISPLAYCONFIG_MODE_INFO> =
            vec![unsafe { core::mem::zeroed() }; modes_len];
        let mut n_paths = u32::try_from(paths.len()).unwrap_or(0);
        let mut n_modes = u32::try_from(modes.len()).unwrap_or(0);
        // SAFETY: the arrays hold `n_paths` and `n_modes` elements; the topology pointer may be null with
        // QDC_ONLY_ACTIVE_PATHS.
        let rc = unsafe {
            QueryDisplayConfig(
                QDC_ONLY_ACTIVE_PATHS,
                &mut n_paths,
                paths.as_mut_ptr(),
                &mut n_modes,
                modes.as_mut_ptr(),
                core::ptr::null_mut(),
            )
        };
        if rc == ERROR_INSUFFICIENT_BUFFER {
            continue;
        }
        if rc != ERROR_SUCCESS {
            return Err(Error::win32("QueryDisplayConfig", rc));
        }
        paths.truncate(usize::try_from(n_paths).unwrap_or(0));
        modes.truncate(usize::try_from(n_modes).unwrap_or(0));
        return Ok((paths, modes));
    }
    Err(Error::win32(
        "QueryDisplayConfig",
        ERROR_INSUFFICIENT_BUFFER,
    ))
}

/// The displays Windows shows the desktop on now (`QueryDisplayConfig(QDC_ONLY_ACTIVE_PATHS)`), primary first.
/// Needs the caller's interactive session (a service in session 0 gets `ERROR_ACCESS_DENIED`).
pub fn connected() -> Result<Vec<Connected>> {
    Ok(
        in_list_order(read_paths()?.into_iter().map(|(l, _)| l).collect())
            .into_iter()
            .map(|l| l.display)
            .collect(),
    )
}

/// One entry of the [`connected`] list with the GDI device names (`\\.\DISPLAY1`) of the sources of its display
/// paths (item 466), so that the display that shows a window is found in that list, in its order. A name that could
/// not be read is left out.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Listed {
    display: Connected,
    sources: Vec<Vec<u16>>,
}

/// The [`connected`] list's order: primary first, then Windows' order; one entry per monitor (a cloned desktop lists
/// a monitor once, and the entry kept holds the source names of the ones left out).
fn in_list_order(mut entries: Vec<Listed>) -> Vec<Listed> {
    entries.sort_by_key(|l| !l.display.primary);
    let mut out: Vec<Listed> = Vec::with_capacity(entries.len());
    for entry in entries {
        let kept = entry.display.instance_id.as_ref().and_then(|id| {
            out.iter_mut()
                .find(|k| k.display.instance_id.as_ref() == Some(id))
        });
        match kept {
            Some(kept) => kept.sources.extend(entry.sources),
            None => out.push(entry),
        }
    }
    out
}

/// The position in `list` of the display whose paths include one from the source named `device` (item 466); `None`
/// when no entry has such a path, or when several do (a source cloned to several displays shows the window on each:
/// no single display to name, as [`rate_of_source`] gives no single rate for clones at different rates).
fn position_of(device: &[u16], list: &[Listed]) -> Option<usize> {
    let mut found = None;
    for (i, entry) in list.iter().enumerate() {
        if entry.sources.iter().any(|s| same_device(s, device)) {
            if found.is_some() {
                return None;
            }
            found = Some(i);
        }
    }
    found
}

/// What one read of the display configuration says of the display that shows a window ([`showing`], items 406, 466
/// and 483).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Showing {
    /// The displays connected now: [`connected`]'s list and order.
    pub connected: Vec<Connected>,
    /// The position in `connected` of the display that shows the window ([`position_of`]); `None` when no display
    /// shows it, when its monitor's name cannot be read, when no listed display has its source, or when a source
    /// cloned to several displays shows it.
    pub position: Option<usize>,
    /// The refresh rate Windows runs the window's source at ([`rate_of_source`]): the active mode, not the monitor's
    /// EDID timing; `None` as `position`, and when the rate is invalid or clones run at different rates.
    pub rate: Option<RefreshRate>,
}

/// The display that shows `shown`'s window now, from one read of the display configuration (items 406, 466; item 483,
/// R466-F2: the rate and the place came from two reads, so during a change of the displays one report could pair one
/// display's rate with another display's place): the window's monitor (`MonitorFromWindow` again, as the window may
/// have moved since `shown` was taken), that monitor's GDI device name (`GetMonitorInfoW`), and among the active
/// display paths (`QueryDisplayConfig(QDC_ONLY_ACTIVE_PATHS)`, each path's source name read once with
/// `DisplayConfigGetDeviceInfo`) the listed display whose path has that source ([`position_of`]) and the paths'
/// `targetInfo.refreshRate`, "the refresh rate of the target" (Microsoft Learn, `DISPLAYCONFIG_PATH_TARGET_INFO`),
/// as [`rate_of_source`] judges it. `Err` only when the configuration cannot be read; a window no display shows gives
/// the list without a position or a rate. Needs the caller's interactive session; reads no window title.
pub fn showing(shown: Shown) -> Result<Showing> {
    let paths = read_paths()?;
    let window: windows_sys::Win32::Foundation::HWND =
        core::ptr::without_provenance_mut(shown.window);
    let device = monitor_of(window).and_then(monitor_device);
    Ok(showing_from(paths, device.as_deref()))
}

/// The pure part of [`showing`]: from the active paths of one read (each as its entry of the list and its rate) and
/// the GDI device name of the window's monitor (`None`: no display shows it), the list in [`connected`]'s order, the
/// position of the display that shows the window and the rate of its source, so that the position and the rate
/// always describe the same display.
fn showing_from(paths: Vec<(Listed, PathRate)>, device: Option<&[u16]>) -> Showing {
    let (listed, rates): (Vec<Listed>, Vec<PathRate>) = paths.into_iter().unzip();
    let list = in_list_order(listed);
    Showing {
        position: device.and_then(|d| position_of(d, &list)),
        rate: device.and_then(|d| rate_of_source(d, &rates)),
        connected: list.into_iter().map(|l| l.display).collect(),
    }
}

/// The active display paths of one read, in Windows' path order: each as an entry of the [`connected`] list with its
/// source's GDI device name, and as [`rate_of_source`] judges it (the same source name, read once per path).
fn read_paths() -> Result<Vec<(Listed, PathRate)>> {
    use windows_sys::Win32::Devices::Display::{
        DISPLAYCONFIG_DEVICE_INFO_GET_TARGET_NAME, DISPLAYCONFIG_DEVICE_INFO_HEADER,
        DISPLAYCONFIG_MODE_INFO_TYPE_SOURCE, DISPLAYCONFIG_TARGET_DEVICE_NAME,
        DisplayConfigGetDeviceInfo,
    };
    let (paths, modes) = active_paths()?;
    let mut out: Vec<(Listed, PathRate)> = Vec::with_capacity(paths.len());
    for path in &paths {
        // SAFETY: without QDC_VIRTUAL_MODE_AWARE the union holds `modeInfoIdx`.
        let mode_index = unsafe { path.sourceInfo.Anonymous.modeInfoIdx };
        let at_origin = usize::try_from(mode_index)
            .ok()
            .and_then(|i| modes.get(i))
            .filter(|m| m.infoType == DISPLAYCONFIG_MODE_INFO_TYPE_SOURCE)
            .is_some_and(|m| {
                // SAFETY: a source mode entry holds `sourceMode`.
                let position = unsafe { m.Anonymous.sourceMode.position };
                position.x == 0 && position.y == 0
            });
        // SAFETY: plain data, all-zero is valid.
        let mut name: DISPLAYCONFIG_TARGET_DEVICE_NAME = unsafe { core::mem::zeroed() };
        name.header.r#type = DISPLAYCONFIG_DEVICE_INFO_GET_TARGET_NAME;
        name.header.size =
            u32::try_from(core::mem::size_of::<DISPLAYCONFIG_TARGET_DEVICE_NAME>()).unwrap_or(0);
        name.header.adapterId = path.targetInfo.adapterId;
        name.header.id = path.targetInfo.id;
        // SAFETY: the pointer covers the whole `name` (the header is the first field of the `repr(C)`
        // DISPLAYCONFIG_TARGET_DEVICE_NAME, so the pointer to `name` is a pointer to its header), and the header
        // names that type and its full size, which is what the API writes.
        let named = unsafe {
            DisplayConfigGetDeviceInfo(
                core::ptr::addr_of_mut!(name).cast::<DISPLAYCONFIG_DEVICE_INFO_HEADER>(),
            )
        } == 0;
        let instance_id = if named {
            let path_text = String::from_utf16_lossy(until_nul(&name.monitorDevicePath));
            instance_of_interface(&path_text)
        } else {
            None
        };
        // A cloned desktop shows one source at 0,0 on several displays: only the first is the primary.
        let primary = at_origin && !out.iter().any(|(l, _)| l.display.primary);
        let source = source_device(path);
        out.push((
            Listed {
                display: Connected {
                    instance_id,
                    connection: Connection::from_technology(path.targetInfo.outputTechnology),
                    primary,
                },
                sources: source.clone().into_iter().collect(),
            },
            PathRate {
                source,
                available: path.targetInfo.targetAvailable != 0,
                numerator: path.targetInfo.refreshRate.Numerator,
                denominator: path.targetInfo.refreshRate.Denominator,
            },
        ));
    }
    Ok(out)
}

/// At most this many display paths are read.
const MAX_PATHS: usize = 64;

/// `s` up to its first NUL (all of it without one).
fn until_nul(s: &[u16]) -> &[u16] {
    let len = s.iter().position(|c| *c == 0).unwrap_or(s.len());
    s.get(..len).unwrap_or(s)
}

// --- Active refresh rate (item 406) -------------------------------------------------------------------------

/// A refresh rate as Windows reports it for a display path: `DISPLAYCONFIG_RATIONAL`, a number of hertz given as a
/// numerator and a denominator. Valid only with both non-zero: a zero denominator is no number, and DISPLAYCONFIG
/// writes 0/0 for a rate it does not specify ("A refresh rate with both the numerator and denominator set to zero
/// indicates that the caller does not specify a refresh rate", Microsoft Learn, `DISPLAYCONFIG_PATH_TARGET_INFO`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RefreshRate {
    numerator: u32,
    denominator: u32,
}

impl RefreshRate {
    /// `numerator / denominator` Hz; `None` when either is zero.
    pub fn new(numerator: u32, denominator: u32) -> Option<RefreshRate> {
        (numerator != 0 && denominator != 0).then_some(RefreshRate {
            numerator,
            denominator,
        })
    }

    pub fn numerator(self) -> u32 {
        self.numerator
    }

    pub fn denominator(self) -> u32 {
        self.denominator
    }

    /// The rate in hertz: finite and above zero, since both terms are non-zero 32-bit integers (from 2.3e-10 Hz to
    /// 4.3e9 Hz; whether that is a plausible display rate is the reader's judgement).
    pub fn hz(self) -> f64 {
        f64::from(self.numerator) / f64::from(self.denominator)
    }

    /// Whether `self` and `other` are the same number (60/1 and 60000/1000 are).
    pub fn same_as(self, other: RefreshRate) -> bool {
        let cross = |a: u32, b: u32| u64::from(a).checked_mul(u64::from(b));
        cross(self.numerator, other.denominator) == cross(other.numerator, self.denominator)
    }
}

/// Where the foreground window is shown: the window and the monitor that shows it, as handle values that are only
/// compared (a new window in front, or the window moved to another display). Nothing else of the window is read: no
/// title, class or position (DEC-80).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Shown {
    window: usize,
    monitor: usize,
}

/// The foreground window and the monitor that shows it (`GetForegroundWindow`, then `MonitorFromWindow` with
/// `MONITOR_DEFAULTTONULL`): `None` without a foreground window (a locked or secure desktop) or when no display shows
/// it.
pub fn foreground() -> Option<Shown> {
    use windows_sys::Win32::UI::WindowsAndMessaging::GetForegroundWindow;
    // SAFETY: no precondition.
    let window = unsafe { GetForegroundWindow() };
    if window.is_null() {
        return None;
    }
    let monitor = monitor_of(window)?;
    Some(Shown {
        window: window.addr(),
        monitor: monitor.addr(),
    })
}

/// The monitor that shows `window` (the one with the largest part of it; a minimized window's restored place), or
/// `None` when no monitor does or the handle is no window (any more).
fn monitor_of(
    window: windows_sys::Win32::Foundation::HWND,
) -> Option<windows_sys::Win32::Graphics::Gdi::HMONITOR> {
    use windows_sys::Win32::Graphics::Gdi::{MONITOR_DEFAULTTONULL, MonitorFromWindow};
    // SAFETY: MonitorFromWindow takes any handle value; a window that was destroyed, or a value that is no window,
    // gives NULL with MONITOR_DEFAULTTONULL, as does a window that no display shows.
    let monitor = unsafe { MonitorFromWindow(window, MONITOR_DEFAULTTONULL) };
    (!monitor.is_null()).then_some(monitor)
}

/// The GDI device name of `monitor` (`\\.\DISPLAY1`), from `GetMonitorInfoW` with a `MONITORINFOEXW`; `None` when the
/// call fails (a monitor removed since its handle was taken) or the name is empty.
fn monitor_device(monitor: windows_sys::Win32::Graphics::Gdi::HMONITOR) -> Option<Vec<u16>> {
    use windows_sys::Win32::Graphics::Gdi::{GetMonitorInfoW, MONITORINFO, MONITORINFOEXW};
    let mut info = MONITORINFOEXW::default();
    info.monitorInfo.cbSize = u32::try_from(core::mem::size_of::<MONITORINFOEXW>()).ok()?;
    // SAFETY: `info` is a MONITORINFOEXW whose `cbSize` is its full size, which tells the API to fill the extended
    // structure; MONITORINFOEXW is `repr(C)` and starts with its MONITORINFO, so the pointer is a MONITORINFO pointer
    // to that many writable bytes. A handle that is no monitor makes the call fail without writing.
    let ok =
        unsafe { GetMonitorInfoW(monitor, core::ptr::addr_of_mut!(info).cast::<MONITORINFO>()) };
    if ok == 0 {
        return None;
    }
    let device = until_nul(&info.szDevice);
    (!device.is_empty()).then(|| device.to_vec())
}

/// The GDI device name of the source of display path `path` (`DisplayConfigGetDeviceInfo` with
/// `DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME`); `None` when it cannot be read or is empty.
fn source_device(
    path: &windows_sys::Win32::Devices::Display::DISPLAYCONFIG_PATH_INFO,
) -> Option<Vec<u16>> {
    use windows_sys::Win32::Devices::Display::{
        DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME, DISPLAYCONFIG_DEVICE_INFO_HEADER,
        DISPLAYCONFIG_SOURCE_DEVICE_NAME, DisplayConfigGetDeviceInfo,
    };
    let mut name = DISPLAYCONFIG_SOURCE_DEVICE_NAME::default();
    name.header.r#type = DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME;
    name.header.size =
        u32::try_from(core::mem::size_of::<DISPLAYCONFIG_SOURCE_DEVICE_NAME>()).ok()?;
    name.header.adapterId = path.sourceInfo.adapterId;
    name.header.id = path.sourceInfo.id;
    // SAFETY: the pointer covers the whole `name` (the header is the first field of the `repr(C)`
    // DISPLAYCONFIG_SOURCE_DEVICE_NAME), and the header names that type and its full size, which is what the API
    // writes.
    let rc = unsafe {
        DisplayConfigGetDeviceInfo(
            core::ptr::addr_of_mut!(name).cast::<DISPLAYCONFIG_DEVICE_INFO_HEADER>(),
        )
    };
    if rc != 0 {
        return None;
    }
    let device = until_nul(&name.viewGdiDeviceName);
    (!device.is_empty()).then(|| device.to_vec())
}

/// One active display path as [`rate_of_source`] judges it: the GDI device name of its source (`None` when it could
/// not be read), whether its target is available (`targetAvailable`: a monitor removed a moment ago can leave its
/// path active, Microsoft Learn), and its target's refresh rate as numerator and denominator.
#[derive(Clone, Debug, PartialEq, Eq)]
struct PathRate {
    source: Option<Vec<u16>>,
    available: bool,
    numerator: u32,
    denominator: u32,
}

/// Whether two GDI device names are the same, ignoring ASCII case (`\\.\DISPLAY1`).
fn same_device(a: &[u16], b: &[u16]) -> bool {
    let upper = |c: u16| u8::try_from(c).map_or(c, |b| u16::from(b.to_ascii_uppercase()));
    a.len() == b.len() && a.iter().zip(b).all(|(x, y)| upper(*x) == upper(*y))
}

/// The refresh rate of the source named `device` among the active paths `paths`: the rate of the paths of that
/// source whose target is available, when each is valid and all are the same number. `None` when no such path
/// exists, a rate is invalid ([`RefreshRate::new`]), or a cloned source drives its displays at different rates (no
/// single rate to report).
fn rate_of_source(device: &[u16], paths: &[PathRate]) -> Option<RefreshRate> {
    let mut rate: Option<RefreshRate> = None;
    for path in paths
        .iter()
        .filter(|p| p.available && p.source.as_deref().is_some_and(|s| same_device(s, device)))
    {
        let this = RefreshRate::new(path.numerator, path.denominator)?;
        match rate {
            Some(known) if !known.same_as(this) => return None,
            _ => rate = Some(this),
        }
    }
    rate
}

#[cfg(test)]
#[allow(clippy::indexing_slicing, clippy::unwrap_used)]
mod tests {
    use super::*;

    /// Valid anywhere: enumeration works without privileges (a machine without a monitor gives an empty list);
    /// every EDID read starts with the fixed EDID header.
    #[test]
    fn os_monitor_edids_are_readable_without_privileges() {
        for m in monitors().unwrap() {
            if let Ok(Some(edid)) = &m.edid {
                assert!(edid.len() >= 128, "EDID of {} bytes", edid.len());
                assert_eq!(&edid[..8], &[0, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0]);
            }
        }
    }

    /// Item 223: a monitor device interface path gives its instance id, upper case; any other shape gives none.
    #[test]
    fn a_monitor_interface_path_gives_its_instance_id() {
        assert_eq!(
            instance_of_interface(
                r"\\?\DISPLAY#ABC1234#4&1a2b3c4d&0&UID256#{e6f07b5f-ee97-4a90-b076-33f57bf4eaa7}"
            )
            .as_deref(),
            Some(r"DISPLAY\ABC1234\4&1A2B3C4D&0&UID256")
        );
        for bad in [
            "",
            r"DISPLAY#ABC1234#4&1a2b3c4d&0&UID256#{e6f07b5f}",
            r"\\?\USB#VID_1234#4&1a2b3c4d#{e6f07b5f}",
            r"\\?\DISPLAY#ABC1234#{e6f07b5f}",
            r"\\?\DISPLAY#ABC1234#4&1a2b3c4d&0&UID256",
            r"\\?\DISPLAY#ABC1234#5&2c\u{e9}#{e6f07b5f}",
        ] {
            assert_eq!(instance_of_interface(bad), None, "{bad}");
        }
    }

    /// Item 223: the laptop panel's technologies are built-in, a virtual monitor is virtual, an unknown one other.
    #[test]
    fn output_technologies_map_to_connections() {
        assert_eq!(Connection::from_technology(i32::MIN), Connection::BuiltIn);
        assert_eq!(Connection::from_technology(11), Connection::BuiltIn);
        assert_eq!(Connection::from_technology(5), Connection::Hdmi);
        assert_eq!(Connection::from_technology(10), Connection::DisplayPort);
        assert_eq!(Connection::from_technology(18), Connection::DisplayPort);
        assert_eq!(Connection::from_technology(16), Connection::Usb);
        assert_eq!(Connection::from_technology(17), Connection::Virtual);
        assert_eq!(Connection::from_technology(-1), Connection::Other);
        assert_eq!(Connection::from_technology(4242), Connection::Other);
    }

    /// Item 223: valid in an interactive session: the displays connected now, primary first, at most one primary.
    #[test]
    fn os_connected_displays_list_the_primary_first() {
        if let Ok(list) = connected() {
            assert!(list.iter().filter(|c| c.primary).count() <= 1, "{list:?}");
            assert!(list.iter().skip(1).all(|c| !c.primary), "{list:?}");
        }
    }

    /// Item 406: a rate needs a non-zero numerator and denominator (0/0 is DISPLAYCONFIG's "not specified"); equal
    /// fractions are the same rate.
    #[test]
    fn a_refresh_rate_needs_a_non_zero_numerator_and_denominator() {
        assert_eq!(RefreshRate::new(0, 0), None);
        assert_eq!(RefreshRate::new(60, 0), None);
        assert_eq!(RefreshRate::new(0, 1), None);
        assert_eq!(RefreshRate::new(144, 1).unwrap().hz(), 144.0);
        let ntsc = RefreshRate::new(60_000, 1_001).unwrap();
        assert!((ntsc.hz() - 59.940_06).abs() < 1e-5, "{}", ntsc.hz());
        assert_eq!((ntsc.numerator(), ntsc.denominator()), (60_000, 1_001));
        assert!(
            RefreshRate::new(60, 1)
                .unwrap()
                .same_as(RefreshRate::new(60_000, 1_000).unwrap())
        );
        assert!(!RefreshRate::new(60, 1).unwrap().same_as(ntsc));
        // The extremes stay finite and positive.
        assert_eq!(RefreshRate::new(u32::MAX, 1).unwrap().hz(), 4_294_967_295.0);
        let tiny = RefreshRate::new(1, u32::MAX).unwrap().hz();
        assert!(tiny.is_finite() && tiny > 0.0, "{tiny}");
        assert!(
            RefreshRate::new(u32::MAX, u32::MAX)
                .unwrap()
                .same_as(RefreshRate::new(1, 1).unwrap())
        );
    }

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().collect()
    }

    fn path(source: Option<&str>, available: bool, numerator: u32, denominator: u32) -> PathRate {
        PathRate {
            source: source.map(wide),
            available,
            numerator,
            denominator,
        }
    }

    /// Item 406: the rate of a display is that of the active paths of its source; another source's rate, a path whose
    /// name did not read or whose target is gone, an invalid rate and clones at different rates give none of it.
    #[test]
    fn a_source_has_the_rate_of_its_available_paths_when_they_agree() {
        let one = wide(r"\\.\DISPLAY1");
        let rate = |paths: &[PathRate]| rate_of_source(&one, paths).map(RefreshRate::hz);
        let primary = path(Some(r"\\.\DISPLAY1"), true, 144_000, 1_000);
        let second = path(Some(r"\\.\DISPLAY2"), true, 60, 1);
        assert_eq!(rate(&[second.clone(), primary.clone()]), Some(144.0));
        assert_eq!(rate(&[second]), None, "no path of that source");
        assert_eq!(rate(&[]), None);
        assert_eq!(
            rate(&[path(Some(r"\\.\display1"), true, 120, 1)]),
            Some(120.0),
            "the name's case does not matter"
        );
        assert_eq!(rate(&[path(Some(r"\\.\DISPLAY10"), true, 120, 1)]), None);
        assert_eq!(rate(&[path(None, true, 120, 1)]), None, "an unread name");
        assert_eq!(
            rate(&[path(Some(r"\\.\DISPLAY1"), true, 0, 0)]),
            None,
            "not specified"
        );
        assert_eq!(
            rate(&[path(Some(r"\\.\DISPLAY1"), true, 60, 0)]),
            None,
            "no number"
        );
        assert_eq!(
            rate(&[path(Some(r"\\.\DISPLAY1"), false, 60, 1)]),
            None,
            "a removed monitor's path"
        );
        // A source cloned to two displays: one rate when they agree (as numbers), none when they differ.
        let clone_60 = path(Some(r"\\.\DISPLAY1"), true, 60_000, 1_000);
        assert_eq!(
            rate(&[path(Some(r"\\.\DISPLAY1"), true, 60, 1), clone_60.clone()]),
            Some(60.0)
        );
        assert_eq!(rate(&[primary.clone(), clone_60.clone()]), None);
        assert_eq!(
            rate(&[path(Some(r"\\.\DISPLAY1"), false, 30, 1), clone_60]),
            Some(60.0),
            "a removed clone does not count"
        );
        assert_eq!(
            rate(&[primary, path(Some(r"\\.\DISPLAY1"), true, 0, 0)]),
            None,
            "an invalid clone"
        );
    }

    fn listed(id: Option<&str>, primary: bool, sources: &[&str]) -> Listed {
        Listed {
            display: Connected {
                instance_id: id.map(str::to_owned),
                connection: Connection::DisplayPort,
                primary,
            },
            sources: sources.iter().map(|s| wide(s)).collect(),
        }
    }

    /// Item 466: the list order is the one `connected` always gave (primary first, then Windows' order, one entry per
    /// monitor), and the entry kept for a monitor listed twice holds the source names of both paths.
    #[test]
    fn the_list_puts_the_primary_first_and_keeps_the_sources_of_a_monitor_listed_twice() {
        let ordered = in_list_order(vec![
            listed(Some(r"DISPLAY\B\2"), false, &[r"\\.\DISPLAY2"]),
            listed(None, false, &[r"\\.\DISPLAY3"]),
            listed(Some(r"DISPLAY\A\1"), true, &[r"\\.\DISPLAY1"]),
            listed(Some(r"DISPLAY\B\2"), false, &[r"\\.\DISPLAY4"]),
            listed(None, false, &[]),
        ]);
        assert_eq!(
            ordered,
            [
                listed(Some(r"DISPLAY\A\1"), true, &[r"\\.\DISPLAY1"]),
                listed(
                    Some(r"DISPLAY\B\2"),
                    false,
                    &[r"\\.\DISPLAY2", r"\\.\DISPLAY4"]
                ),
                listed(None, false, &[r"\\.\DISPLAY3"]),
                listed(None, false, &[]),
            ]
        );
    }

    /// Item 466: the display that shows a window is the listed display with a path from the window's source: the
    /// second one for a window on `\\.\DISPLAY2`, whatever the name's case; none for a source no display has, and
    /// none for a source cloned to two displays (no single display shows the window).
    #[test]
    fn the_window_is_on_the_listed_display_with_its_source_and_on_none_for_clones() {
        let list = in_list_order(vec![
            listed(Some(r"DISPLAY\A\1"), true, &[r"\\.\DISPLAY1"]),
            listed(Some(r"DISPLAY\B\2"), false, &[r"\\.\DISPLAY2"]),
            listed(Some(r"DISPLAY\C\3"), false, &[r"\\.\DISPLAY3"]),
            listed(Some(r"DISPLAY\D\4"), false, &[r"\\.\DISPLAY3"]),
        ]);
        let at = |device: &str| position_of(&wide(device), &list);
        assert_eq!(at(r"\\.\DISPLAY1"), Some(0));
        assert_eq!(at(r"\\.\DISPLAY2"), Some(1));
        assert_eq!(
            at(r"\\.\display2"),
            Some(1),
            "the name's case does not matter"
        );
        assert_eq!(at(r"\\.\DISPLAY9"), None, "no display of that source");
        assert_eq!(at(r"\\.\DISPLAY"), None);
        assert_eq!(at(r"\\.\DISPLAY3"), None, "a source cloned to two displays");
        assert_eq!(position_of(&wide(r"\\.\DISPLAY1"), &[]), None);
    }

    /// One path of one read: its entry of the list and its rate.
    fn read(
        id: &str,
        primary: bool,
        source: &str,
        numerator: u32,
        denominator: u32,
    ) -> (Listed, PathRate) {
        (
            listed(Some(id), primary, &[source]),
            path(Some(source), true, numerator, denominator),
        )
    }

    /// Item 483 (R466-F2): one read gives the place of the display that shows the window and the rate of that same
    /// display: with the secondary display (60 Hz) first in Windows' path order and the primary (144 Hz) second, a
    /// window on the secondary is at position 1 of the list (primary first) with 60 Hz, one on the primary at 0 with
    /// 144 Hz. A window on no display has neither, a cloned source a rate (when its displays agree) but no place.
    #[test]
    fn the_place_and_the_rate_of_one_read_are_those_of_one_display() {
        let paths = || {
            vec![
                read(r"DISPLAY\B\2", false, r"\\.\DISPLAY2", 60, 1),
                read(r"DISPLAY\A\1", true, r"\\.\DISPLAY1", 144_000, 1_000),
                read(r"DISPLAY\C\3", false, r"\\.\DISPLAY3", 75, 1),
                read(r"DISPLAY\D\4", false, r"\\.\DISPLAY3", 75, 1),
            ]
        };
        let on = |device: Option<&str>| showing_from(paths(), device.map(wide).as_deref());
        let second = on(Some(r"\\.\DISPLAY2"));
        assert_eq!(second.position, Some(1));
        assert_eq!(
            second.connected[1].instance_id.as_deref(),
            Some(r"DISPLAY\B\2")
        );
        assert_eq!(second.rate.map(RefreshRate::hz), Some(60.0));
        let primary = on(Some(r"\\.\DISPLAY1"));
        assert_eq!(primary.position, Some(0));
        assert_eq!(
            primary.connected[0].instance_id.as_deref(),
            Some(r"DISPLAY\A\1")
        );
        assert_eq!(primary.rate.map(RefreshRate::hz), Some(144.0));
        let nowhere = on(None);
        assert_eq!((nowhere.position, nowhere.rate), (None, None));
        assert_eq!(nowhere.connected.len(), 4, "the list is read all the same");
        let clone = on(Some(r"\\.\DISPLAY3"));
        assert_eq!(clone.position, None, "no single display");
        assert_eq!(clone.rate.map(RefreshRate::hz), Some(75.0));
        assert_eq!(
            on(Some(r"\\.\DISPLAY9")).rate,
            None,
            "no path of that source"
        );
        // The list is `connected`'s: primary first, then Windows' order.
        assert!(second.connected[0].primary && !second.connected[1].primary);
    }

    /// Item 466: valid in an interactive session: the list read with the foreground window's display is a valid
    /// `connected` list, and the position, when there is one, names an entry of it; item 483: a rate goes with a
    /// position or a cloned source, never with a window on no display.
    #[test]
    fn os_the_foreground_display_is_an_entry_of_the_connected_list() {
        let Some(shown) = foreground() else {
            return;
        };
        if let Ok(s) = showing(shown) {
            let list = &s.connected;
            assert!(list.iter().skip(1).all(|c| !c.primary), "{list:?}");
            assert!(
                s.position.is_none_or(|p| p < list.len()),
                "{:?} of {list:?}",
                s.position
            );
        }
    }

    /// Items 406, 466: a handle that is no window is on no display (`MonitorFromWindow` gives NULL): the list is still
    /// read, without a position or a refresh rate.
    #[test]
    fn os_a_handle_that_is_no_window_is_on_no_listed_display() {
        for window in [0, usize::MAX - 0xFF] {
            if let Ok(s) = showing(Shown { window, monitor: 0 }) {
                assert_eq!((s.position, s.rate), (None, None), "{window:#x}");
            }
        }
    }

    /// Item 406: valid in an interactive session with a display: the display that shows the foreground window runs at
    /// a rate whose whole hertz is the frequency `EnumDisplaySettingsW` reports for that display's current mode (an
    /// independent read of the same mode); without a foreground window or a display, both reads may give nothing.
    #[test]
    fn os_the_foreground_display_runs_at_the_rate_of_its_current_mode() {
        use windows_sys::Win32::Graphics::Gdi::{
            DEVMODEW, ENUM_CURRENT_SETTINGS, EnumDisplaySettingsW,
        };
        let Some(shown) = foreground() else {
            return;
        };
        let Some(rate) = showing(shown).ok().and_then(|s| s.rate) else {
            return;
        };
        let hz = rate.hz();
        assert!((1.0..=10_000.0).contains(&hz), "{rate:?}");
        let window: windows_sys::Win32::Foundation::HWND =
            core::ptr::without_provenance_mut(shown.window);
        let Some(mut device) = monitor_of(window).and_then(monitor_device) else {
            return;
        };
        device.push(0);
        let mut mode = DEVMODEW {
            dmSize: u16::try_from(core::mem::size_of::<DEVMODEW>()).unwrap(),
            ..Default::default()
        };
        // SAFETY: `device` is a NUL-terminated GDI device name and `mode` a DEVMODEW whose dmSize is its size.
        let ok = unsafe { EnumDisplaySettingsW(device.as_ptr(), ENUM_CURRENT_SETTINGS, &mut mode) };
        // 0 and 1 mean the hardware's default rate (DEVMODE documentation): nothing to compare.
        if ok != 0 && mode.dmDisplayFrequency > 1 {
            let whole = f64::from(mode.dmDisplayFrequency);
            assert!((hz - whole).abs() < 1.0, "{rate:?} against {whole} Hz");
        }
    }

    /// BC-2840: a device without a hardware key has no EDID; any other failure of the read stays an error (it was
    /// read as a monitor without an EDID).
    #[test]
    fn only_a_missing_hardware_key_reads_as_no_edid() {
        assert_eq!(
            no_key_is_no_edid(Err(Error::cr(
                "CM_Open_DevNode_Key",
                CR_NO_SUCH_REGISTRY_KEY
            ))),
            Ok(None)
        );
        let denied = Error::cr("CM_Open_DevNode_Key", 0x33);
        assert_eq!(no_key_is_no_edid(Err(denied.clone())), Err(denied));
        assert_eq!(no_key_is_no_edid(Ok(None)), Ok(None));
    }
}
