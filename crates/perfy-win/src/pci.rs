//! PCI devices and their PCIe link properties (`DEVPKEY_PciDevice_*`) through the configuration
//! manager (docs/design/sensors.md section 12). Bridges expose no link properties; endpoints do. The memory
//! ranges of a device's allocated configuration give its BAR sizes (GPU Resizable BAR, inventory).

#![deny(
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    clippy::unwrap_used
)]

use crate::bytes::{split_multi_sz, wide_z};
use crate::error::{Error, Result};
use windows_sys::Win32::Devices::DeviceAndDriverInstallation::{
    ALLOC_LOG_CONF, CM_Free_Log_Conf_Handle, CM_Free_Res_Des_Handle,
    CM_GETIDLIST_FILTER_ENUMERATOR, CM_GETIDLIST_FILTER_PRESENT, CM_Get_DevNode_PropertyW,
    CM_Get_Device_ID_List_SizeW, CM_Get_Device_ID_ListW, CM_Get_First_Log_Conf,
    CM_Get_Next_Res_Des, CM_Get_Res_Des_Data, CM_Get_Res_Des_Data_Size, CM_LOCATE_DEVNODE_NORMAL,
    CM_LOCATE_DEVNODE_PHANTOM, CM_Locate_DevNodeW, CR_BUFFER_SMALL, CR_NO_MORE_LOG_CONF,
    CR_NO_MORE_RES_DES, CR_NO_SUCH_VALUE, CR_SUCCESS, ResType_Mem, ResType_MemLarge,
};
use windows_sys::Win32::Devices::Properties::{
    DEVPKEY_Device_Address, DEVPKEY_Device_BusNumber, DEVPROP_TYPE_UINT32,
};
use windows_sys::Win32::Foundation::DEVPROPKEY;
use windows_sys::Win32::NetworkManagement::WiFi::{
    DEVPKEY_PciDevice_CurrentLinkSpeed, DEVPKEY_PciDevice_CurrentLinkWidth,
    DEVPKEY_PciDevice_MaxLinkSpeed, DEVPKEY_PciDevice_MaxLinkWidth,
};

const MAX_LIST_UNITS: u32 = 1 << 20;

/// Instance ids of the present devices of `enumerator` (for example `PCI`).
pub fn device_ids(enumerator: &str) -> Result<Vec<String>> {
    id_list(
        enumerator,
        CM_GETIDLIST_FILTER_ENUMERATOR | CM_GETIDLIST_FILTER_PRESENT,
    )
}

/// Instance ids of every device of `enumerator` the system knows, present or not (for example the monitors
/// under `DISPLAY`, which leave the present list while a DisplayPort monitor is switched off).
pub fn known_device_ids(enumerator: &str) -> Result<Vec<String>> {
    id_list(enumerator, CM_GETIDLIST_FILTER_ENUMERATOR)
}

fn id_list(enumerator: &str, flags: u32) -> Result<Vec<String>> {
    let filter = wide_z(enumerator);
    for _ in 0..3 {
        let mut len = 0u32;
        // SAFETY: `filter` is NUL-terminated and outlives the call; `len` is a valid out pointer.
        let cr = unsafe { CM_Get_Device_ID_List_SizeW(&mut len, filter.as_ptr(), flags) };
        if cr != CR_SUCCESS {
            return Err(Error::cr("CM_Get_Device_ID_List_SizeW", cr));
        }
        if len > MAX_LIST_UNITS {
            return Err(Error::TooLarge {
                api: "CM_Get_Device_ID_ListW",
                needed: len as usize,
            });
        }
        let mut units = vec![0u16; (len as usize).max(1)];
        // SAFETY: `units` is writable for `len` (at least one) code units and outlives the call.
        let cr = unsafe {
            CM_Get_Device_ID_ListW(filter.as_ptr(), units.as_mut_ptr(), len.max(1), flags)
        };
        if cr == CR_BUFFER_SMALL {
            continue;
        }
        if cr != CR_SUCCESS {
            return Err(Error::cr("CM_Get_Device_ID_ListW", cr));
        }
        return Ok(split_multi_sz(&units)
            .iter()
            .map(|u| String::from_utf16_lossy(u))
            .collect());
    }
    Err(Error::Malformed {
        api: "CM_Get_Device_ID_ListW",
        what: "the list kept growing",
    })
}

/// Device node of the instance id of a present device.
pub fn locate(instance_id: &str) -> Result<u32> {
    locate_with(instance_id, CM_LOCATE_DEVNODE_NORMAL)
}

/// Device node of an instance id, present or not (a "phantom" node: its registry keys stay readable).
pub fn locate_known(instance_id: &str) -> Result<u32> {
    locate_with(instance_id, CM_LOCATE_DEVNODE_PHANTOM)
}

fn locate_with(instance_id: &str, flags: u32) -> Result<u32> {
    let id = wide_z(instance_id);
    let mut node = 0u32;
    // SAFETY: `id` is NUL-terminated and outlives the call; `node` is a valid out pointer.
    let cr = unsafe { CM_Locate_DevNodeW(&mut node, id.as_ptr(), flags) };
    if cr != CR_SUCCESS {
        return Err(Error::cr("CM_Locate_DevNodeW", cr));
    }
    Ok(node)
}

/// A `DEVPROP_TYPE_UINT32` property; `None` when the device has no such property.
pub fn property_u32(node: u32, key: &DEVPROPKEY) -> Result<Option<u32>> {
    let mut ty = 0u32;
    let mut value = [0u8; 4];
    let mut size = 4u32;
    // SAFETY: `key` is a valid DEVPROPKEY; the buffer is writable for `size` bytes; the out pointers are
    // valid for the call.
    let cr =
        unsafe { CM_Get_DevNode_PropertyW(node, key, &mut ty, value.as_mut_ptr(), &mut size, 0) };
    if cr == CR_NO_SUCH_VALUE {
        return Ok(None);
    }
    if cr != CR_SUCCESS {
        return Err(Error::cr("CM_Get_DevNode_PropertyW", cr));
    }
    if ty != DEVPROP_TYPE_UINT32 || size != 4 {
        return Err(Error::Malformed {
            api: "CM_Get_DevNode_PropertyW",
            what: "property is not a UINT32",
        });
    }
    Ok(Some(u32::from_le_bytes(value)))
}

/// PCIe link state of one device. Speeds are the PCIe generation (1 = 2.5 GT/s ... 5 = 32 GT/s).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Link {
    pub current_speed: Option<u32>,
    pub current_width: Option<u32>,
    pub max_speed: Option<u32>,
    pub max_width: Option<u32>,
}

impl Link {
    pub fn is_reported(&self) -> bool {
        self.current_speed.is_some() || self.current_width.is_some()
    }
}

pub fn link(node: u32) -> Result<Link> {
    Ok(Link {
        current_speed: property_u32(node, &DEVPKEY_PciDevice_CurrentLinkSpeed)?,
        current_width: property_u32(node, &DEVPKEY_PciDevice_CurrentLinkWidth)?,
        max_speed: property_u32(node, &DEVPKEY_PciDevice_MaxLinkSpeed)?,
        max_width: property_u32(node, &DEVPKEY_PciDevice_MaxLinkWidth)?,
    })
}

/// PCI location of one device: bus, device and function numbers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Location {
    pub bus: u32,
    pub device: u32,
    pub function: u32,
}

/// The PCI location of a device node from `DEVPKEY_Device_BusNumber` and `DEVPKEY_Device_Address` (for PCI the
/// address is the device number in the high word and the function number in the low word); `None` when either
/// property is missing. Used to match a vendor library's PCI bus id to the device's PnP instance id (NVML, CP.1).
pub fn location(node: u32) -> Result<Option<Location>> {
    let (Some(bus), Some(address)) = (
        property_u32(node, &DEVPKEY_Device_BusNumber)?,
        property_u32(node, &DEVPKEY_Device_Address)?,
    ) else {
        return Ok(None);
    };
    Ok(Some(Location {
        bus,
        device: address >> 16,
        function: address & 0xFFFF,
    }))
}

/// Vendor and device id from a PCI instance id such as `PCI\VEN_1002&DEV_7550&SUBSYS_...\...`.
pub fn parse_ven_dev(instance_id: &str) -> Option<(u16, u16)> {
    let hardware = instance_id.split('\\').nth(1)?;
    let field = |prefix: &str| {
        hardware
            .split('&')
            .find_map(|p| p.strip_prefix(prefix))
            .and_then(|hex| u16::from_str_radix(hex.get(..4)?, 16).ok())
    };
    Some((field("VEN_")?, field("DEV_")?))
}

/// One memory range of a device's allocated configuration (a PCI BAR mapped by the firmware or the OS).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MemoryRange {
    pub base: u64,
    /// Length in bytes (`end - base + 1`).
    pub len: u64,
}

/// The allocated range of a `MEM_DES` or `MEM_LARGE_DES` header (cfgmgr32.h, packed: count at 0, type at 4,
/// base at 8, inclusive end at 16); `None` when the data is short or the range is empty or reversed.
pub fn parse_memory_header(data: &[u8]) -> Option<MemoryRange> {
    let base = crate::bytes::u64_at(data, 8)?;
    let end = crate::bytes::u64_at(data, 16)?;
    let len = end.checked_sub(base)?.checked_add(1)?;
    Some(MemoryRange { base, len })
}

/// Largest resource descriptor accepted.
const MAX_RES_DES: u32 = 64 * 1024;

/// The memory ranges (`ResType_Mem` and `ResType_MemLarge`) of the allocated logical configuration of device
/// node `node`; empty when the device has no allocated configuration (not started).
pub fn memory_ranges(node: u32) -> Result<Vec<MemoryRange>> {
    let mut conf = 0usize;
    // SAFETY: `conf` is a valid out pointer; ALLOC_LOG_CONF only reads the allocated configuration.
    let cr = unsafe { CM_Get_First_Log_Conf(&mut conf, node, ALLOC_LOG_CONF) };
    if cr == CR_NO_MORE_LOG_CONF {
        return Ok(Vec::new());
    }
    if cr != CR_SUCCESS {
        return Err(Error::cr("CM_Get_First_Log_Conf", cr));
    }
    let conf = LogConf(conf);
    let mut out = Vec::new();
    for kind in [ResType_Mem, ResType_MemLarge] {
        let mut current: Option<ResDes> = None;
        loop {
            let mut next = 0usize;
            let from = current.as_ref().map_or(conf.0, |r| r.0);
            // SAFETY: `next` is a valid out pointer; `from` is the open log-conf handle or the previous
            // resource descriptor handle, both still open; no resource id is requested (null).
            let cr = unsafe { CM_Get_Next_Res_Des(&mut next, from, kind, std::ptr::null_mut(), 0) };
            if cr == CR_NO_MORE_RES_DES {
                break;
            }
            if cr != CR_SUCCESS {
                return Err(Error::cr("CM_Get_Next_Res_Des", cr));
            }
            let des = ResDes(next);
            let mut size = 0u32;
            // SAFETY: `size` is a valid out pointer and `des` an open descriptor handle.
            let cr = unsafe { CM_Get_Res_Des_Data_Size(&mut size, des.0, 0) };
            if cr != CR_SUCCESS {
                return Err(Error::cr("CM_Get_Res_Des_Data_Size", cr));
            }
            if size > MAX_RES_DES {
                return Err(Error::TooLarge {
                    api: "CM_Get_Res_Des_Data",
                    needed: size as usize,
                });
            }
            let mut buf = crate::bytes::AlignedBuf::zeroed(size as usize);
            // SAFETY: `buf` is writable for at least `size` bytes and outlives the call; `des` is open.
            let cr = unsafe { CM_Get_Res_Des_Data(des.0, buf.as_mut_ptr(), size, 0) };
            if cr != CR_SUCCESS {
                return Err(Error::cr("CM_Get_Res_Des_Data", cr));
            }
            buf.set_len(size as usize);
            if let Some(range) = parse_memory_header(buf.bytes()) {
                out.push(range);
            }
            current = Some(des);
        }
    }
    Ok(out)
}

/// A logical-configuration handle, freed on drop.
struct LogConf(usize);

impl Drop for LogConf {
    fn drop(&mut self) {
        // SAFETY: the handle came from CM_Get_First_Log_Conf and is freed once, here.
        unsafe { CM_Free_Log_Conf_Handle(self.0) };
    }
}

/// A resource-descriptor handle, freed on drop.
struct ResDes(usize);

impl Drop for ResDes {
    fn drop(&mut self) {
        // SAFETY: the handle came from CM_Get_Next_Res_Des and is freed once, here.
        unsafe { CM_Free_Res_Des_Handle(self.0) };
    }
}

#[cfg(test)]
#[allow(clippy::indexing_slicing, clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn vendor_and_device_come_from_the_hardware_part_only() {
        assert_eq!(
            parse_ven_dev("PCI\\VEN_1002&DEV_7550&SUBSYS_00001002&REV_C0\\6&1&0&0"),
            Some((0x1002, 0x7550))
        );
        assert_eq!(parse_ven_dev("PCI\\VEN_10DE"), None);
        assert_eq!(parse_ven_dev("ACPI\\PNP0A08\\0"), None);
        assert_eq!(parse_ven_dev("PCI\\VEN_ZZZZ&DEV_0001\\x"), None);
    }

    #[test]
    fn memory_headers_give_inclusive_ranges() {
        let mut d = vec![0u8; 32];
        d[8..16].copy_from_slice(&0xF000_0000u64.to_le_bytes());
        d[16..24].copy_from_slice(&0xFFFF_FFFFu64.to_le_bytes());
        assert_eq!(
            parse_memory_header(&d),
            Some(MemoryRange {
                base: 0xF000_0000,
                len: 256 << 20
            })
        );
        d[16..24].copy_from_slice(&0u64.to_le_bytes());
        assert_eq!(parse_memory_header(&d), None, "reversed");
        assert_eq!(parse_memory_header(&d[..20]), None, "short");
        d[8..16].copy_from_slice(&0u64.to_le_bytes());
        d[16..24].copy_from_slice(&u64::MAX.to_le_bytes());
        assert_eq!(parse_memory_header(&d), None, "length overflows");
    }

    /// Valid anywhere: the allocated memory ranges of every PCI device are readable without privileges.
    #[test]
    fn os_pci_memory_ranges_are_readable() {
        let mut with_ranges = 0;
        for id in device_ids("PCI").unwrap() {
            let ranges = memory_ranges(locate(&id).unwrap()).unwrap();
            assert!(ranges.iter().all(|r| r.len > 0));
            with_ranges += usize::from(!ranges.is_empty());
        }
        assert!(with_ranges > 0, "some PCI device has a memory BAR");
    }

    #[test]
    fn os_pci_devices_are_listed_and_located() {
        let ids = device_ids("PCI").unwrap();
        assert!(!ids.is_empty());
        let node = locate(&ids[0]).unwrap();
        assert!(link(node).is_ok());
        assert!(ids.iter().any(|i| parse_ven_dev(i).is_some()));
    }

    /// Every present PCI device has a bus number and an address, with a device number below 32 and a function
    /// number below 8 (PCI limits).
    #[test]
    fn os_pci_devices_have_locations() {
        let ids = device_ids("PCI").unwrap();
        assert!(!ids.is_empty());
        for id in ids {
            let l = location(locate(&id).unwrap()).unwrap().unwrap();
            assert!(l.device < 32 && l.function < 8, "{id}: {l:?}");
        }
    }
}
