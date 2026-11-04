//! Monitors and their EDID (inventory, docs/design/sensors.md section 12): every monitor device the system
//! knows (`DISPLAY` enumerator, present or not: a DisplayPort monitor that is switched off leaves the present
//! list, and the inventory must not change with it) and the `EDID` value of each one's hardware key
//! (`Device Parameters`), opened with `KEY_QUERY_VALUE` through the configuration manager. Works without a
//! session or privilege.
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
