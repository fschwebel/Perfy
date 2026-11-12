//! Monitors and their EDID (inventory, docs/design/sensors.md section 12): every monitor device the system knows
//! (`DISPLAY` enumerator, present or not) and the `EDID` value of each one's hardware key (`Device Parameters`),
//! opened with `KEY_QUERY_VALUE` through the configuration manager, which works without a session or privilege.
//! Item 223: the displays connected now ([`connected`], read by the agent in the user's session) narrow that list
//! in the inventory, so the inventory changes when a monitor is connected, disconnected or switched off for longer
//! than the agent's two reads (sensors.md section 12).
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

/// The displays Windows shows the desktop on now (`QueryDisplayConfig(QDC_ONLY_ACTIVE_PATHS)`), primary first.
/// Needs the caller's interactive session (a service in session 0 gets `ERROR_ACCESS_DENIED`).
pub fn connected() -> Result<Vec<Connected>> {
    use windows_sys::Win32::Devices::Display::{
        DISPLAYCONFIG_DEVICE_INFO_GET_TARGET_NAME, DISPLAYCONFIG_DEVICE_INFO_HEADER,
        DISPLAYCONFIG_MODE_INFO, DISPLAYCONFIG_MODE_INFO_TYPE_SOURCE, DISPLAYCONFIG_PATH_INFO,
        DISPLAYCONFIG_TARGET_DEVICE_NAME, DisplayConfigGetDeviceInfo, GetDisplayConfigBufferSizes,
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
        let mut out = Vec::with_capacity(paths.len());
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
                u32::try_from(core::mem::size_of::<DISPLAYCONFIG_TARGET_DEVICE_NAME>())
                    .unwrap_or(0);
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
                let len = name
                    .monitorDevicePath
                    .iter()
                    .position(|c| *c == 0)
                    .unwrap_or(name.monitorDevicePath.len());
                let path_text =
                    String::from_utf16_lossy(name.monitorDevicePath.get(..len).unwrap_or(&[]));
                instance_of_interface(&path_text)
            } else {
                None
            };
            // A cloned desktop shows one source at 0,0 on several displays: only the first is the primary.
            let primary = at_origin && !out.iter().any(|c: &Connected| c.primary);
            out.push(Connected {
                instance_id,
                connection: Connection::from_technology(path.targetInfo.outputTechnology),
                primary,
            });
        }
        // Primary first, then Windows' order; one entry per monitor (a cloned desktop lists a monitor once).
        out.sort_by_key(|c| !c.primary);
        let mut seen = Vec::new();
        out.retain(|c| match &c.instance_id {
            Some(id) if seen.contains(id) => false,
            Some(id) => {
                seen.push(id.clone());
                true
            }
            None => true,
        });
        return Ok(out);
    }
    Err(Error::win32(
        "QueryDisplayConfig",
        ERROR_INSUFFICIENT_BUFFER,
    ))
}

/// At most this many display paths are read.
const MAX_PATHS: usize = 64;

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
