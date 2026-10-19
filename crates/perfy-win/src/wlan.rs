//! WLAN: only the `rssi`, `channel_number` and `interface_state` opcodes of `WlanQueryInterface`,
//! which are not location-gated (docs/design/sensors.md section 7). Never `current_connection`,
//! scans, BSS lists or MSM notifications.

use crate::bytes::guid_to_u128;
use crate::error::{Error, Result};
use windows_sys::Win32::Foundation::HANDLE;
use windows_sys::Win32::NetworkManagement::WiFi::{
    WLAN_INTERFACE_INFO, WLAN_INTERFACE_INFO_LIST, WLAN_INTF_OPCODE, WlanCloseHandle,
    WlanEnumInterfaces, WlanFreeMemory, WlanOpenHandle, WlanQueryInterface,
    wlan_intf_opcode_channel_number, wlan_intf_opcode_interface_state, wlan_intf_opcode_rssi,
};
use windows_sys::core::GUID;

/// The interface GUID type taken by the queries.
pub type Guid = GUID;

/// Client version 2 (Windows Vista and later).
const CLIENT_VERSION: u32 = 2;
const MAX_INTERFACES: usize = 64;

/// A WLAN interface: GUID (identity, never written out) and `WLAN_INTERFACE_STATE`.
#[derive(Clone, Copy)]
pub struct WlanInterface {
    pub guid: GUID,
    pub state: i32,
}

impl WlanInterface {
    pub fn guid_u128(&self) -> u128 {
        guid_to_u128(&self.guid)
    }
}

/// Frees memory returned by the WLAN API.
struct WlanMemory(*mut core::ffi::c_void);

impl Drop for WlanMemory {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: the pointer was allocated by the WLAN API and is freed exactly once.
            unsafe { WlanFreeMemory(self.0) };
        }
    }
}

/// An open WLAN client handle; closed on drop.
pub struct Client {
    handle: HANDLE,
}

impl Client {
    /// `ERROR_SERVICE_NOT_ACTIVE` (1062) when the WLAN AutoConfig service is stopped.
    pub fn open() -> Result<Self> {
        let mut negotiated = 0u32;
        let mut handle: HANDLE = std::ptr::null_mut();
        // SAFETY: the reserved argument is null; both out pointers are valid.
        let err = unsafe {
            WlanOpenHandle(
                CLIENT_VERSION,
                std::ptr::null(),
                &mut negotiated,
                &mut handle,
            )
        };
        if err != 0 {
            return Err(Error::win32("WlanOpenHandle", err));
        }
        Ok(Self { handle })
    }

    pub fn interfaces(&self) -> Result<Vec<WlanInterface>> {
        let mut list: *mut WLAN_INTERFACE_INFO_LIST = std::ptr::null_mut();
        // SAFETY: the client handle is open; `list` is a valid out pointer freed by WlanMemory below.
        let err = unsafe { WlanEnumInterfaces(self.handle, std::ptr::null(), &mut list) };
        if err != 0 {
            return Err(Error::win32("WlanEnumInterfaces", err));
        }
        let guard = WlanMemory(list.cast());
        if list.is_null() {
            return Ok(Vec::new());
        }
        // SAFETY: the list is non-null; the API allocates the header and `dwNumberOfItems` contiguous
        // entries in one block, which stays allocated until `guard` drops after the last use of `items`.
        let items = unsafe { list_items(list) };
        let out = items
            .iter()
            .map(|i| WlanInterface {
                guid: i.InterfaceGuid,
                state: i.isState,
            })
            .collect();
        drop(guard);
        Ok(out)
    }

    fn query_u32(&self, guid: &GUID, opcode: WLAN_INTF_OPCODE, api: &'static str) -> Result<u32> {
        let mut size = 0u32;
        let mut data: *mut core::ffi::c_void = std::ptr::null_mut();
        // SAFETY: the client handle is open, `guid` is valid, the out pointers are valid; the returned
        // data is freed by WlanMemory below.
        let err = unsafe {
            WlanQueryInterface(
                self.handle,
                guid,
                opcode,
                std::ptr::null(),
                &mut size,
                &mut data,
                std::ptr::null_mut(),
            )
        };
        if err != 0 {
            return Err(Error::win32(api, err));
        }
        let guard = WlanMemory(data);
        if data.is_null() || size < 4 {
            return Err(Error::Malformed {
                api,
                what: "reply shorter than 4 bytes",
            });
        }
        // SAFETY: `data` is non-null and the API reports at least 4 readable bytes; the read is
        // unaligned-safe and happens before `guard` frees the memory.
        let v = unsafe { data.cast::<u32>().read_unaligned() };
        drop(guard);
        Ok(v)
    }

    /// Received signal strength in dBm (connected interfaces only).
    pub fn rssi(&self, guid: &GUID) -> Result<i32> {
        self.query_u32(guid, wlan_intf_opcode_rssi, "WlanQueryInterface(rssi)")
            .map(u32::cast_signed)
    }

    pub fn channel_number(&self, guid: &GUID) -> Result<u32> {
        self.query_u32(
            guid,
            wlan_intf_opcode_channel_number,
            "WlanQueryInterface(channel_number)",
        )
    }

    /// `WLAN_INTERFACE_STATE` (1 connected, 4 disconnected, ...).
    pub fn interface_state(&self, guid: &GUID) -> Result<i32> {
        self.query_u32(
            guid,
            wlan_intf_opcode_interface_state,
            "WlanQueryInterface(interface_state)",
        )
        .map(u32::cast_signed)
    }
}

/// The entries of a `WLAN_INTERFACE_INFO_LIST` (at most [`MAX_INTERFACES`]).
///
/// # Safety
///
/// `list` points to a readable `WLAN_INTERFACE_INFO_LIST` header followed by `dwNumberOfItems`
/// contiguous, initialised `WLAN_INTERFACE_INFO` entries starting at `InterfaceInfo`, all in one
/// allocation that outlives `'a` and is not written meanwhile.
unsafe fn list_items<'a>(list: *const WLAN_INTERFACE_INFO_LIST) -> &'a [WLAN_INTERFACE_INFO] {
    // SAFETY: the header is readable (contract); the read goes through the raw pointer, no reference.
    let n = (unsafe { (*list).dwNumberOfItems } as usize).min(MAX_INTERFACES);
    // SAFETY: `&raw const` derives the entry pointer from `list`, whose provenance covers the whole
    // allocation, without creating a reference to the declared one-element `InterfaceInfo` array; a
    // pointer from `(&*list).InterfaceInfo.as_ptr()` would be valid for the first entry only (SG1-F12,
    // BC-26). The place is inside the header (contract), so the projection is in bounds.
    let first = unsafe { &raw const (*list).InterfaceInfo }.cast::<WLAN_INTERFACE_INFO>();
    // SAFETY: `n` contiguous, initialised entries start at `first` in the same live allocation (contract).
    unsafe { std::slice::from_raw_parts(first, n) }
}

impl Drop for Client {
    fn drop(&mut self) {
        // SAFETY: the handle came from WlanOpenHandle and is closed exactly once.
        unsafe { WlanCloseHandle(self.handle, std::ptr::null()) };
    }
}

// SAFETY: a WLAN client handle is a process-wide handle usable from any thread (the WLAN API serializes
// calls on it). `Client` owns its handle exclusively, so moving it to another thread (a provider moved
// onto its lane) cannot create shared access; it stays `!Sync`.
unsafe impl Send for Client {}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    /// Regression (SG1-F12, BC-26): entries past the declared one-element `InterfaceInfo` array are read
    /// from a constructed list of three entries (the provenance itself needs Miri, which does not run on
    /// this target; see the SAFETY comments of `list_items`).
    #[test]
    fn every_entry_of_a_constructed_list_is_read() {
        // Storage aligned for WLAN_INTERFACE_INFO and large enough for the header plus three entries.
        let mut storage = vec![WLAN_INTERFACE_INFO::default(); 4];
        assert!(
            std::mem::offset_of!(WLAN_INTERFACE_INFO_LIST, InterfaceInfo)
                + 3 * size_of::<WLAN_INTERFACE_INFO>()
                <= 4 * size_of::<WLAN_INTERFACE_INFO>()
        );
        let list = storage.as_mut_ptr().cast::<WLAN_INTERFACE_INFO_LIST>();
        // SAFETY: `list` points to the start of `storage`, aligned for the list (its alignment is the
        // entry's) and large enough for the header and three entries (asserted above).
        unsafe { (*list).dwNumberOfItems = 3 };
        // SAFETY: as above; `&raw mut` keeps the provenance of `list` over the whole of `storage`.
        let first = unsafe { &raw mut (*list).InterfaceInfo }.cast::<WLAN_INTERFACE_INFO>();
        for i in 0..3u32 {
            let entry = WLAN_INTERFACE_INFO {
                InterfaceGuid: GUID {
                    data1: 0x100 + i,
                    data2: 0,
                    data3: 0,
                    data4: [0; 8],
                },
                isState: 1 + i.cast_signed(),
                ..WLAN_INTERFACE_INFO::default()
            };
            // SAFETY: entry `i` (< 3) lies inside `storage` (asserted above) and is aligned.
            unsafe { first.wrapping_add(i as usize).write(entry) };
        }
        // SAFETY: `storage` holds the header and three initialised entries and outlives `items`.
        let items = unsafe { list_items(list) };
        let read: Vec<(u32, i32)> = items
            .iter()
            .map(|e| (e.InterfaceGuid.data1, e.isState))
            .collect();
        assert_eq!(read, [(0x100, 1), (0x101, 2), (0x102, 3)]);
    }

    #[test]
    fn os_wlan_open_succeeds_or_reports_a_code() {
        // Desktop PCs may have no WLAN service: a raw code is the expected failure, never a panic.
        match Client::open() {
            Ok(c) => {
                for i in c.interfaces().unwrap() {
                    let _ = c.interface_state(&i.guid);
                }
            }
            Err(e) => assert!(e.code().is_some()),
        }
    }
}
