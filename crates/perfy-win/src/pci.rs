//! PCI devices and their PCIe link properties (`DEVPKEY_PciDevice_*`) through the configuration
//! manager (docs/design/sensors.md section 12). Bridges expose no link properties; endpoints do. The memory
//! ranges of a device's allocated configuration give its BAR sizes (GPU Resizable BAR, inventory). A device's
//! PCI base class tells a display controller from a processing accelerator (NPU-EXCLUDE), and its most recent
//! device power state is read for diagnostics (ADAPTER-DOCTOR).

#![deny(
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    clippy::unwrap_used
)]

use crate::bytes::{i32_at, split_multi_sz, u32_at, wide_z};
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
    DEVPKEY_Device_Address, DEVPKEY_Device_BusNumber, DEVPKEY_Device_PowerData,
    DEVPROP_TYPE_BINARY, DEVPROP_TYPE_BYTE, DEVPROP_TYPE_UINT16, DEVPROP_TYPE_UINT32,
};
use windows_sys::Win32::Foundation::DEVPROPKEY;
use windows_sys::Win32::NetworkManagement::WiFi::{
    DEVPKEY_PciDevice_BaseClass, DEVPKEY_PciDevice_CurrentLinkSpeed,
    DEVPKEY_PciDevice_CurrentLinkWidth, DEVPKEY_PciDevice_MaxLinkSpeed,
    DEVPKEY_PciDevice_MaxLinkWidth,
};
use windows_sys::Win32::System::Power::CM_POWER_DATA;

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

/// A small unsigned property value: `DEVPROP_TYPE_BYTE` (1 byte), `DEVPROP_TYPE_UINT16` (2 bytes) or
/// `DEVPROP_TYPE_UINT32` (4 bytes), little-endian; `None` for any other type or size.
pub fn small_uint(ty: u32, bytes: &[u8]) -> Option<u32> {
    match (ty, bytes) {
        (DEVPROP_TYPE_BYTE, &[b]) => Some(u32::from(b)),
        (DEVPROP_TYPE_UINT16, &[b0, b1]) => Some(u32::from(u16::from_le_bytes([b0, b1]))),
        (DEVPROP_TYPE_UINT32, &[b0, b1, b2, b3]) => Some(u32::from_le_bytes([b0, b1, b2, b3])),
        _ => None,
    }
}

/// A `DEVPROP_TYPE_BYTE`, `UINT16` or `UINT32` property ([`small_uint`]); `None` when the device has no such
/// property. A larger value or another type is an error.
pub fn property_small_uint(node: u32, key: &DEVPROPKEY) -> Result<Option<u32>> {
    let mut ty = 0u32;
    let mut value = [0u8; 4];
    let mut size = 4u32;
    // SAFETY: `key` is a valid DEVPROPKEY; the buffer is writable for `size` bytes; the out pointers are valid for
    // the call.
    let cr =
        unsafe { CM_Get_DevNode_PropertyW(node, key, &mut ty, value.as_mut_ptr(), &mut size, 0) };
    if cr == CR_NO_SUCH_VALUE {
        return Ok(None);
    }
    if cr != CR_SUCCESS {
        return Err(Error::cr("CM_Get_DevNode_PropertyW", cr));
    }
    value
        .get(..size as usize)
        .and_then(|bytes| small_uint(ty, bytes))
        .map(Some)
        .ok_or(Error::Malformed {
            api: "CM_Get_DevNode_PropertyW",
            what: "property is not a BYTE, UINT16 or UINT32",
        })
}

/// The PCI base class code of a device node (`DEVPKEY_PciDevice_BaseClass`, "valid for all PCI devices": 0x03
/// display controller, 0x11 signal processing controller, 0x12 processing accelerator; PCI-SIG class codes);
/// `None` when the device has no such property (not a PCI device, or one of the present PCI functions that lack it:
/// an AMD 1022:14E4 function here, measured 2026-11-01). The header does not state the property type
/// (*unverified*: a byte expected), so [`small_uint`] accepts a byte, a word or a double word. With
/// [`crate::d3dkmt::classify`], it lets the collector keep a compute-only GPU in MCDM mode that is a display
/// controller (NPU-EXCLUDE).
pub fn base_class(node: u32) -> Result<Option<u8>> {
    property_small_uint(node, &DEVPKEY_PciDevice_BaseClass)?
        .map(|v| {
            u8::try_from(v).map_err(|_| Error::Malformed {
                api: "CM_Get_DevNode_PropertyW",
                what: "a PCI base class above 0xFF",
            })
        })
        .transpose()
}

/// A device's most recent power state (`CM_POWER_DATA.PD_MostRecentPowerState`, `DEVICE_POWER_STATE`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DevicePower {
    D0,
    D1,
    D2,
    D3,
    /// `PowerDeviceUnspecified` (0) or any value outside D0 to D3.
    Unspecified,
}

impl DevicePower {
    /// Stable short name, for diagnostics.
    pub fn name(self) -> &'static str {
        match self {
            DevicePower::D0 => "D0",
            DevicePower::D1 => "D1",
            DevicePower::D2 => "D2",
            DevicePower::D3 => "D3",
            DevicePower::Unspecified => "unspecified",
        }
    }
}

/// Size of `CM_POWER_DATA` (winnt.h).
pub const POWER_DATA_SIZE: usize = 56;
/// Offset of `PD_MostRecentPowerState`; `PD_Capabilities` follows at 8.
const POWER_STATE_AT: usize = 4;
const POWER_STATE_END: usize = 8;

const _: () = assert!(size_of::<CM_POWER_DATA>() == POWER_DATA_SIZE);
const _: () =
    assert!(core::mem::offset_of!(CM_POWER_DATA, PD_MostRecentPowerState) == POWER_STATE_AT);
const _: () = assert!(core::mem::offset_of!(CM_POWER_DATA, PD_Capabilities) == POWER_STATE_END);

/// Decodes a `CM_POWER_DATA` value: `PD_Size` (at 0) must cover `PD_MostRecentPowerState` (at least 8 bytes, the
/// offset of the next field) and fit in the bytes returned; states 1 to 4 give D0 to D3 (`PowerDeviceD0` to
/// `PowerDeviceD3`), any other value [`DevicePower::Unspecified`]. `None` for a short or inconsistent buffer.
pub fn parse_power_data(b: &[u8]) -> Option<DevicePower> {
    let size = usize::try_from(u32_at(b, 0)?).ok()?;
    if size < POWER_STATE_END || size > b.len() {
        return None;
    }
    Some(match i32_at(b, POWER_STATE_AT)? {
        1 => DevicePower::D0,
        2 => DevicePower::D1,
        3 => DevicePower::D2,
        4 => DevicePower::D3,
        _ => DevicePower::Unspecified,
    })
}

/// Largest power-data property read (`CM_POWER_DATA` is 56 bytes).
const MAX_POWER_DATA: u32 = 256;

/// The most recent power state of device node `node` (`DEVPKEY_Device_PowerData`, `DEVPROP_TYPE_BINARY`); `None`
/// when the device has no power data. Whether it follows a GPU's runtime D3 is unverified (ADAPTER-DOCTOR: the
/// purpose of a tester's capture).
pub fn power_state(node: u32) -> Result<Option<DevicePower>> {
    let mut ty = 0u32;
    let mut value = [0u8; MAX_POWER_DATA as usize];
    let mut size = MAX_POWER_DATA;
    // SAFETY: the key is a valid DEVPROPKEY; the buffer is writable for `size` bytes; the out pointers are valid for
    // the call.
    let cr = unsafe {
        CM_Get_DevNode_PropertyW(
            node,
            &DEVPKEY_Device_PowerData,
            &mut ty,
            value.as_mut_ptr(),
            &mut size,
            0,
        )
    };
    if cr == CR_NO_SUCH_VALUE {
        return Ok(None);
    }
    if cr == CR_BUFFER_SMALL {
        return Err(Error::TooLarge {
            api: "CM_Get_DevNode_PropertyW(DEVPKEY_Device_PowerData)",
            needed: size as usize,
        });
    }
    if cr != CR_SUCCESS {
        return Err(Error::cr("CM_Get_DevNode_PropertyW", cr));
    }
    let bad = Error::Malformed {
        api: "CM_Get_DevNode_PropertyW(DEVPKEY_Device_PowerData)",
        what: "power data that is not a CM_POWER_DATA",
    };
    if ty != DEVPROP_TYPE_BINARY {
        return Err(bad);
    }
    value
        .get(..size as usize)
        .and_then(parse_power_data)
        .map(Some)
        .ok_or(bad)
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
#[allow(
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    clippy::unwrap_used
)]
mod tests {
    use super::*;
    use perfy_testkit::prop::check;
    use windows_sys::Win32::Devices::Properties::DEVPROP_TYPE_SBYTE;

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

    #[test]
    fn small_uint_accepts_byte_word_and_dword_properties_only() {
        assert_eq!(small_uint(DEVPROP_TYPE_BYTE, &[0x03]), Some(3));
        assert_eq!(small_uint(DEVPROP_TYPE_UINT16, &[0x34, 0x12]), Some(0x1234));
        assert_eq!(
            small_uint(DEVPROP_TYPE_UINT32, &[1, 0, 0, 0x80]),
            Some(0x8000_0001)
        );
        assert_eq!(
            small_uint(DEVPROP_TYPE_BYTE, &[1, 2]),
            None,
            "two bytes for a BYTE"
        );
        assert_eq!(
            small_uint(DEVPROP_TYPE_UINT32, &[1, 2]),
            None,
            "two bytes for a UINT32"
        );
        assert_eq!(small_uint(DEVPROP_TYPE_UINT16, &[]), None);
        assert_eq!(small_uint(DEVPROP_TYPE_SBYTE, &[1]), None, "a signed type");
        assert_eq!(small_uint(DEVPROP_TYPE_BINARY, &[1, 0, 0, 0]), None);
    }

    /// One case of `small_uint`'s property: it reads exactly a BYTE of 1 byte, a UINT16 of 2 bytes and a UINT32 of 4
    /// bytes, little-endian, and gives `None` for every other type or size.
    fn small_uint_case(rng: &mut perfy_testkit::rng::Rng) -> std::result::Result<(), String> {
        let ty = match rng.below(3) {
            0 => {
                [DEVPROP_TYPE_BYTE, DEVPROP_TYPE_UINT16, DEVPROP_TYPE_UINT32][rng.below(3) as usize]
            }
            1 => rng.below(0x40) as u32,
            _ => rng.next_u64() as u32,
        };
        let n = rng.below(9) as usize;
        let b = rng.bytes(n);
        let size = match ty {
            DEVPROP_TYPE_BYTE => Some(1),
            DEVPROP_TYPE_UINT16 => Some(2),
            DEVPROP_TYPE_UINT32 => Some(4),
            _ => None,
        };
        let expected =
            (size == Some(n)).then(|| b.iter().rev().fold(0u32, |v, &x| (v << 8) | u32::from(x)));
        let got = small_uint(ty, &b);
        if got == expected {
            Ok(())
        } else {
            Err(format!(
                "type {ty:#x}, bytes {b:?}: {got:?}, expected {expected:?}"
            ))
        }
    }

    /// N4-WIN-05: `small_uint` reads exactly its three types and sizes (default tier).
    #[test]
    fn small_uint_reads_exactly_its_three_types() {
        check("pci-small-uint-arbitrary", 20_000, |rng, _| {
            small_uint_case(rng)
        });
    }

    /// N4-WIN-05: the same property over 10^6 cases (slow tier, conventions.md section 2.4).
    #[test]
    fn slow_small_uint_survives_a_million_inputs() {
        check("pci-small-uint-campaign", 1_000_000, |rng, _| {
            small_uint_case(rng)
        });
    }

    fn power_data(size: u32, state: i32) -> Vec<u8> {
        let mut b = vec![0u8; POWER_DATA_SIZE];
        b[..4].copy_from_slice(&size.to_le_bytes());
        b[4..8].copy_from_slice(&state.to_le_bytes());
        b
    }

    #[test]
    fn power_data_gives_the_most_recent_device_state() {
        use DevicePower::{D0, D1, D2, D3, Unspecified};
        for (state, expected) in [
            (0, Unspecified),
            (1, D0),
            (2, D1),
            (3, D2),
            (4, D3),
            (5, Unspecified),
            (-1, Unspecified),
            (i32::MAX, Unspecified),
        ] {
            assert_eq!(
                parse_power_data(&power_data(56, state)),
                Some(expected),
                "{state}"
            );
        }
        assert_eq!(D3.name(), "D3");
        assert_eq!(
            parse_power_data(&power_data(8, 1)),
            Some(D0),
            "a size that covers the state is enough"
        );
    }

    #[test]
    fn power_data_with_a_wrong_size_or_a_short_buffer_gives_nothing() {
        assert_eq!(parse_power_data(&power_data(0, 1)), None, "size 0");
        assert_eq!(
            parse_power_data(&power_data(7, 1)),
            None,
            "short of the state"
        );
        assert_eq!(
            parse_power_data(&power_data(57, 1)),
            None,
            "past the bytes returned"
        );
        assert_eq!(parse_power_data(&power_data(u32::MAX, 1)), None);
        assert_eq!(
            parse_power_data(&power_data(56, 1)[..7]),
            None,
            "short buffer"
        );
        assert_eq!(parse_power_data(&[]), None);
    }

    #[test]
    fn power_data_parser_never_panics() {
        check("pci-power-data-arbitrary", 20_000, |rng, _| {
            let n = rng.below(80) as usize;
            let _ = parse_power_data(&rng.bytes(n));
            Ok(())
        });
    }

    #[test]
    fn slow_power_data_parser_survives_a_million_inputs() {
        check("pci-power-data-campaign", 1_000_000, |rng, _| {
            let mut b = power_data(56, 1);
            let at = rng.below(b.len() as u64 + 1) as usize;
            if at == b.len() {
                b.truncate(rng.below(POWER_DATA_SIZE as u64) as usize);
            } else {
                b[at] = rng.below(256) as u8;
            }
            let _ = parse_power_data(&b);
            Ok(())
        });
    }

    /// `DEVPKEY_PciDevice_BaseClass` is "valid for all PCI devices" (pciprop.h), yet a present device may lack it
    /// (measured 2026-11-01: an AMD 1022:14E4 function here): every present PCI device answers with a class in a
    /// type [`small_uint`] accepts or with none, never an error, and some device has one.
    #[test]
    fn os_pci_devices_answer_with_a_base_class_or_none() {
        let ids = device_ids("PCI").unwrap();
        let mut with_class = 0;
        for id in &ids {
            let class = base_class(locate(id).unwrap());
            assert!(class.is_ok(), "{id}: {class:?}");
            with_class += usize::from(class.is_ok_and(|c| c.is_some()));
        }
        assert!(
            with_class > 0,
            "{} PCI devices, none with a class",
            ids.len()
        );
    }

    /// The instance ids and device nodes of the GPU-class D3DKMT adapters that are PCI devices.
    fn gpu_pci_nodes() -> Vec<(String, u32)> {
        use crate::d3dkmt::{AdapterClass, adapters, classify, instance_id_from_key};
        let mut out = Vec::new();
        for a in adapters().unwrap() {
            let Ok(flags) = a.adapter_type() else {
                continue;
            };
            if classify(flags) != AdapterClass::Gpu {
                continue;
            }
            let key = a.pnp_key(0).unwrap();
            let id = instance_id_from_key(&key).to_owned();
            if id.to_ascii_uppercase().starts_with(r"PCI\") {
                let node = locate(&id).unwrap();
                out.push((id, node));
            }
        }
        out
    }

    /// Valid on any Windows 11 PC: a GPU-class adapter that is a PCI device is a display controller (base class
    /// 0x03), the class the MCDM exception of NPU-EXCLUDE keeps.
    #[test]
    fn os_every_hardware_render_gpu_is_a_display_class_pci_device() {
        for (id, node) in gpu_pci_nodes() {
            assert_eq!(base_class(node).unwrap(), Some(0x03), "{id}");
        }
    }

    /// Valid on any Windows 11 PC: each GPU-class PCI adapter answers with a power state or none, never an error.
    #[test]
    fn os_every_gpu_reads_a_device_power_state() {
        for (id, node) in gpu_pci_nodes() {
            assert!(power_state(node).is_ok(), "{id}");
        }
    }

    /// This desktop's RX 9070 is a display controller and, driving the display, in D0.
    #[test]
    fn hw_this_desktops_gpu_is_a_display_controller_in_d0() {
        let nodes = gpu_pci_nodes();
        let (id, node) = nodes
            .iter()
            .find(|(id, _)| id.to_ascii_uppercase().contains("DEV_7550"))
            .unwrap();
        assert_eq!(base_class(*node).unwrap(), Some(0x03), "{id}");
        assert_eq!(power_state(*node).unwrap(), Some(DevicePower::D0), "{id}");
    }
}
