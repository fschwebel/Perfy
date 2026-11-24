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
    DEVPKEY_Device_Address, DEVPKEY_Device_BusNumber, DEVPKEY_Device_CompatibleIds,
    DEVPKEY_Device_DeviceDesc, DEVPKEY_Device_HardwareIds, DEVPKEY_Device_PowerData,
    DEVPROP_TYPE_BINARY, DEVPROP_TYPE_BYTE, DEVPROP_TYPE_STRING, DEVPROP_TYPE_STRING_LIST,
    DEVPROP_TYPE_UINT16, DEVPROP_TYPE_UINT32,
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

// --- String properties, PCI hardware IDs and platform devices (HRS-6) -------------------------------------------

/// Largest string property read, in UTF-16 code units (a device description or a list of hardware IDs).
const MAX_STRING_UNITS: usize = 4096;
/// Most strings of a list property considered (hardware or compatible IDs: about a dozen).
const MAX_LIST_STRINGS: usize = 32;
/// Longest hardware ID parsed, in bytes (`PCI\VEN_vvvv&DEV_dddd&SUBSYS_ssssssss&REV_rr` is 47).
const MAX_ID_LEN: usize = 160;
/// Most PCI devices read ([`platform_devices`]); a PC has about a hundred.
const MAX_PCI_NODES: usize = 2048;

/// The raw UTF-16 value of a `DEVPROP_TYPE_STRING` (`list` false) or `DEVPROP_TYPE_STRING_LIST` (`list` true)
/// property, including its terminators; `None` when the device has no such property.
fn property_units(node: u32, key: &DEVPROPKEY, list: bool) -> Result<Option<Vec<u16>>> {
    let expected = if list {
        DEVPROP_TYPE_STRING_LIST
    } else {
        DEVPROP_TYPE_STRING
    };
    let mut ty = 0u32;
    let mut size = 0u32;
    // SAFETY: `key` is a valid DEVPROPKEY; a null buffer with size 0 only asks for the size; the out pointers are
    // valid for the call.
    let cr =
        unsafe { CM_Get_DevNode_PropertyW(node, key, &mut ty, std::ptr::null_mut(), &mut size, 0) };
    if cr == CR_NO_SUCH_VALUE {
        return Ok(None);
    }
    if cr != CR_BUFFER_SMALL && cr != CR_SUCCESS {
        return Err(Error::cr("CM_Get_DevNode_PropertyW", cr));
    }
    for _ in 0..3 {
        let bytes = size as usize;
        if bytes > MAX_STRING_UNITS.saturating_mul(2) {
            return Err(Error::TooLarge {
                api: "CM_Get_DevNode_PropertyW",
                needed: bytes,
            });
        }
        let mut units = vec![0u16; bytes.div_ceil(2).max(1)];
        let mut got = u32::try_from(units.len().saturating_mul(2)).unwrap_or(u32::MAX);
        // SAFETY: `units` is writable for `got` bytes (its length in bytes) and outlives the call; `key` is a
        // valid DEVPROPKEY; the out pointers are valid for the call.
        let cr = unsafe {
            CM_Get_DevNode_PropertyW(
                node,
                key,
                &mut ty,
                units.as_mut_ptr().cast::<u8>(),
                &mut got,
                0,
            )
        };
        if cr == CR_NO_SUCH_VALUE {
            return Ok(None);
        }
        if cr == CR_BUFFER_SMALL {
            size = got;
            continue;
        }
        if cr != CR_SUCCESS {
            return Err(Error::cr("CM_Get_DevNode_PropertyW", cr));
        }
        if ty != expected || got % 2 != 0 {
            return Err(Error::Malformed {
                api: "CM_Get_DevNode_PropertyW",
                what: "property is not a string of the expected type",
            });
        }
        units.truncate((got / 2) as usize);
        return Ok(Some(units));
    }
    Err(Error::Malformed {
        api: "CM_Get_DevNode_PropertyW",
        what: "the property kept growing",
    })
}

/// A `DEVPROP_TYPE_STRING` property up to its first NUL, with invalid UTF-16 replaced and white space trimmed;
/// `None` when the device has no such property or it is empty. The text is a driver's or a device's: external
/// data, to be made display-safe and bounded by its user.
pub fn property_string(node: u32, key: &DEVPROPKEY) -> Result<Option<String>> {
    Ok(property_units(node, key, false)?
        .map(|u| crate::bytes::wide_until_nul(&u).trim().to_owned())
        .filter(|s| !s.is_empty()))
}

/// A `DEVPROP_TYPE_STRING_LIST` property (at most [`MAX_LIST_STRINGS`] strings), with invalid UTF-16 replaced;
/// `None` when the device has no such property.
pub fn property_strings(node: u32, key: &DEVPROPKEY) -> Result<Option<Vec<String>>> {
    Ok(property_units(node, key, true)?.map(|u| {
        split_multi_sz(&u)
            .iter()
            .take(MAX_LIST_STRINGS)
            .map(|s| String::from_utf16_lossy(s))
            .collect()
    }))
}

/// `s` without its first `prefix.len()` bytes when it starts with `prefix`, compared without regard to ASCII case.
pub fn strip_prefix_ci<'a>(s: &'a str, prefix: &str) -> Option<&'a str> {
    let head = s.get(..prefix.len())?;
    if head.eq_ignore_ascii_case(prefix) {
        s.get(prefix.len()..)
    } else {
        None
    }
}

/// The value of exactly `digits` hexadecimal digits (no sign, no prefix, no other character).
pub fn hex_exact(s: &str, digits: usize) -> Option<u32> {
    if s.len() != digits || !s.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    u32::from_str_radix(s, 16).ok()
}

/// Stores `value` in `slot` unless the field was already set (a repeated field makes the ID malformed).
pub fn set_once<T>(slot: &mut Option<T>, value: T) -> Option<()> {
    if slot.is_some() {
        return None;
    }
    *slot = Some(value);
    Some(())
}

/// The fields of a PCI hardware or compatible ID.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct IdFields {
    vendor: Option<u16>,
    device: Option<u16>,
    revision: Option<u8>,
    /// Base class and subclass: `CC_bbss`, or the first four digits of `CC_bbsspp`.
    class: Option<u16>,
}

/// The fields of one ID such as `PCI\VEN_1022&DEV_790B&SUBSYS_00001022&REV_61` or `PCI\VEN_1022&CC_0C05`; `None`
/// when it is not a PCI ID, is longer than [`MAX_ID_LEN`], or a known field is malformed or repeated. Fields it
/// does not know (`SUBSYS_`) are skipped.
fn id_fields(id: &str) -> Option<IdFields> {
    if id.len() > MAX_ID_LEN {
        return None;
    }
    let rest = strip_prefix_ci(id, "PCI\\")?;
    let mut f = IdFields::default();
    for token in rest.split('&') {
        if let Some(v) = strip_prefix_ci(token, "VEN_") {
            set_once(&mut f.vendor, u16::try_from(hex_exact(v, 4)?).ok()?)?;
        } else if let Some(v) = strip_prefix_ci(token, "DEV_") {
            set_once(&mut f.device, u16::try_from(hex_exact(v, 4)?).ok()?)?;
        } else if let Some(v) = strip_prefix_ci(token, "REV_") {
            set_once(&mut f.revision, u8::try_from(hex_exact(v, 2)?).ok()?)?;
        } else if let Some(v) = strip_prefix_ci(token, "CC_") {
            // `bbss` or `bbsspp`; the programming interface is checked, not kept.
            if v.len() == 6 {
                hex_exact(v.get(4..)?, 2)?;
            } else if v.len() != 4 {
                return None;
            }
            set_once(
                &mut f.class,
                u16::try_from(hex_exact(v.get(..4)?, 4)?).ok()?,
            )?;
        }
    }
    Some(f)
}

/// What a PCI device's hardware and compatible IDs say of it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PciIds {
    pub vendor: u16,
    pub device: u16,
    /// `REV_rr` of an ID that names the vendor and device.
    pub revision: Option<u8>,
    /// Base class (high byte) and subclass (low byte) from a `CC_` ID: `0x0600` host bridge, `0x0601` ISA bridge,
    /// `0x0C05` SMBus controller.
    pub class: Option<u16>,
}

/// The vendor, device, revision and class of a PCI device from its hardware IDs and compatible IDs (the lists
/// `DEVPKEY_Device_HardwareIds` and `DEVPKEY_Device_CompatibleIds`; never its instance ID, whose last part is a
/// location). Vendor and device come from the first ID that has both; the revision from the first ID of that
/// vendor and device that has one; the class from the first ID that has one and, when it names a vendor, names the
/// same one. An ID that does not parse is skipped; `None` when no ID names a vendor and a device.
pub fn parse_pci_ids(hardware: &[String], compatible: &[String]) -> Option<PciIds> {
    let all: Vec<IdFields> = hardware
        .iter()
        .chain(compatible)
        .take(MAX_LIST_STRINGS)
        .filter_map(|id| id_fields(id))
        .collect();
    let (vendor, device) = all.iter().find_map(|f| Some((f.vendor?, f.device?)))?;
    let revision = all
        .iter()
        .filter(|f| f.vendor == Some(vendor) && f.device == Some(device))
        .find_map(|f| f.revision);
    let class = all
        .iter()
        .filter(|f| f.vendor.is_none_or(|v| v == vendor))
        .find_map(|f| f.class);
    Some(PciIds {
        vendor,
        device,
        revision,
        class,
    })
}

/// The part a platform PCI device plays (HRS-6).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PlatformRole {
    /// A host bridge (class `0x0600`).
    Host,
    /// An ISA or LPC bridge (class `0x0601`).
    Isa,
    /// An SMBus controller (class `0x0C05`).
    Smbus,
}

impl PlatformRole {
    /// The role of PCI class (base and subclass) `class`; `None` for any other class.
    pub fn from_class(class: u16) -> Option<PlatformRole> {
        match class {
            0x0600 => Some(PlatformRole::Host),
            0x0601 => Some(PlatformRole::Isa),
            0x0C05 => Some(PlatformRole::Smbus),
            _ => None,
        }
    }

    /// The inventory value: `host`, `isa` or `smbus`.
    pub fn name(self) -> &'static str {
        match self {
            PlatformRole::Host => "host",
            PlatformRole::Isa => "isa",
            PlatformRole::Smbus => "smbus",
        }
    }
}

/// A host bridge, ISA bridge or SMBus controller of this PC.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlatformDevice {
    pub role: PlatformRole,
    pub vendor: u16,
    pub device: u16,
    pub revision: Option<u8>,
    /// The device description (`DEVPKEY_Device_DeviceDesc`): the INF's or the driver's text, external data.
    pub name: Option<String>,
    /// Bus number, and address (device number in the high word, function in the low word), when known: they order
    /// the devices, they are never written out.
    pub bus: Option<u32>,
    pub address: Option<u32>,
}

/// The platform device of one node, `None` when it is not one (another class, or IDs that do not parse).
fn platform_device(node: u32) -> Result<Option<PlatformDevice>> {
    let hardware = property_strings(node, &DEVPKEY_Device_HardwareIds)?.unwrap_or_default();
    let compatible = property_strings(node, &DEVPKEY_Device_CompatibleIds)?.unwrap_or_default();
    let Some(ids) = parse_pci_ids(&hardware, &compatible) else {
        return Ok(None);
    };
    let Some(role) = ids.class.and_then(PlatformRole::from_class) else {
        return Ok(None);
    };
    Ok(Some(PlatformDevice {
        role,
        vendor: ids.vendor,
        device: ids.device,
        revision: ids.revision,
        name: property_string(node, &DEVPKEY_Device_DeviceDesc).unwrap_or(None),
        bus: property_u32(node, &DEVPKEY_Device_BusNumber).unwrap_or(None),
        address: property_u32(node, &DEVPKEY_Device_Address).unwrap_or(None),
    }))
}

/// The present PCI devices that are host bridges, ISA bridges or SMBus controllers, from their hardware and
/// compatible IDs through the configuration manager (no privilege, no access to the hardware itself). A device
/// whose IDs cannot be read is an `Err` of its own and the others are listed. The description and the location
/// are optional: a failed read leaves them out.
pub fn platform_devices() -> Result<Vec<Result<PlatformDevice>>> {
    let mut out = Vec::new();
    for id in device_ids("PCI")?.iter().take(MAX_PCI_NODES) {
        match locate(id).and_then(platform_device) {
            Ok(Some(d)) => out.push(Ok(d)),
            Ok(None) => {}
            Err(e) => out.push(Err(e)),
        }
    }
    Ok(out)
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

    fn list(ids: &[&str]) -> Vec<String> {
        ids.iter().map(|s| (*s).to_owned()).collect()
    }

    /// The hardware and compatible IDs of an AMD SMBus controller as Windows lists them: the revision is in the
    /// first hardware IDs, the class in the compatible IDs.
    #[test]
    fn the_ids_of_an_smbus_controller_give_its_vendor_device_revision_and_class() {
        let hardware = list(&[
            r"PCI\VEN_1022&DEV_790B&SUBSYS_79001022&REV_61",
            r"PCI\VEN_1022&DEV_790B&SUBSYS_79001022",
            r"PCI\VEN_1022&DEV_790B&CC_0C0500",
            r"PCI\VEN_1022&DEV_790B&CC_0C05",
            r"PCI\VEN_1022&DEV_790B",
        ]);
        let compatible = list(&[
            r"PCI\VEN_1022&DEV_790B&REV_61",
            r"PCI\VEN_1022&CC_0C0500",
            r"PCI\VEN_1022&CC_0C05",
            r"PCI\VEN_1022",
            r"PCI\CC_0C0500",
            r"PCI\CC_0C05",
        ]);
        let ids = parse_pci_ids(&hardware, &compatible).unwrap();
        assert_eq!(
            ids,
            PciIds {
                vendor: 0x1022,
                device: 0x790B,
                revision: Some(0x61),
                class: Some(0x0C05)
            }
        );
        assert_eq!(
            ids.class.and_then(PlatformRole::from_class),
            Some(PlatformRole::Smbus)
        );
    }

    #[test]
    fn pci_ids_in_lower_case_or_with_missing_parts_still_read() {
        let lower = list(&[
            r"pci\ven_8086&dev_a2c9&cc_060100",
            r"pci\ven_8086&dev_a2c9&rev_0a",
        ]);
        assert_eq!(
            parse_pci_ids(&lower, &[]),
            Some(PciIds {
                vendor: 0x8086,
                device: 0xA2C9,
                revision: Some(0x0A),
                class: Some(0x0601)
            })
        );
        // No revision and no class: still a vendor and a device.
        let bare = parse_pci_ids(&list(&[r"PCI\VEN_10EC&DEV_8168"]), &[]).unwrap();
        assert_eq!((bare.revision, bare.class), (None, None));
        // The revision of another device is not this device's.
        let mixed = list(&[r"PCI\VEN_8086&DEV_0001", r"PCI\VEN_8086&DEV_0002&REV_09"]);
        assert_eq!(parse_pci_ids(&mixed, &[]).unwrap().revision, None);
        // A class of another vendor is not this device's.
        let other = list(&[r"PCI\VEN_8086&DEV_0001", r"PCI\VEN_1022&CC_0600"]);
        assert_eq!(parse_pci_ids(&other, &[]).unwrap().class, None);
    }

    #[test]
    fn malformed_pci_ids_give_nothing_and_never_panic() {
        let long = format!(r"PCI\VEN_8086&DEV_0001&SUBSYS_{}", "0".repeat(400));
        for bad in [
            "",
            r"PCI\",
            r"PCI\VEN_8086",
            r"PCI\DEV_0001",
            r"PCI\VEN_808&DEV_0001",
            r"PCI\VEN_80860&DEV_0001",
            r"PCI\VEN_+086&DEV_0001",
            r"PCI\VEN_8086&DEV_000G",
            r"PCI\VEN_8086&VEN_8086&DEV_0001",
            r"PCI\VEN_8086&DEV_0001&REV_1",
            r"PCI\VEN_8086&DEV_0001&REV_001",
            r"PCI\VEN_8086&DEV_0001&CC_06",
            r"PCI\VEN_8086&DEV_0001&CC_06010",
            r"PCI\VEN_8086&DEV_0001&CC_0601ZZ",
            r"USB\VEN_8086&DEV_0001",
            "PCI\\VEN_\u{ff18}086&DEV_0001",
            "\u{1F600}",
            long.as_str(),
        ] {
            assert_eq!(parse_pci_ids(&list(&[bad]), &[]), None, "{bad:?}");
        }
        // A malformed ID is skipped, not fatal: a good one after it still reads.
        let ids = parse_pci_ids(
            &list(&["x", r"PCI\VEN_8086&DEV_000G", r"PCI\VEN_8086&DEV_0001"]),
            &[],
        );
        assert_eq!(ids.unwrap().vendor, 0x8086);
        // Too many IDs: only the first ones are considered.
        let mut many = vec!["x".to_owned(); MAX_LIST_STRINGS];
        many.push(r"PCI\VEN_8086&DEV_0001".to_owned());
        assert_eq!(parse_pci_ids(&many, &[]), None);
    }

    #[test]
    fn pci_id_parser_never_panics() {
        check("pci-ids-arbitrary", 20_000, |rng, _| {
            let alphabet = b"PCIVENDEVREC_&\\0123456789abcdefABCDEF +-xz";
            let n = rng.below(80) as usize;
            let s: String = (0..n)
                .map(|_| alphabet[rng.below(alphabet.len() as u64) as usize] as char)
                .collect();
            let _ = parse_pci_ids(std::slice::from_ref(&s), std::slice::from_ref(&s));
            Ok(())
        });
    }

    #[test]
    fn only_three_classes_are_platform_roles() {
        assert_eq!(PlatformRole::from_class(0x0600), Some(PlatformRole::Host));
        assert_eq!(PlatformRole::from_class(0x0601), Some(PlatformRole::Isa));
        assert_eq!(PlatformRole::from_class(0x0C05), Some(PlatformRole::Smbus));
        assert_eq!(
            PlatformRole::from_class(0x0604),
            None,
            "a PCI-to-PCI bridge"
        );
        assert_eq!(PlatformRole::from_class(0x0C03), None, "a USB controller");
        assert_eq!(PlatformRole::from_class(0x0602), None);
        let names: Vec<&str> = [PlatformRole::Host, PlatformRole::Isa, PlatformRole::Smbus]
            .iter()
            .map(|r| r.name())
            .collect();
        assert_eq!(names, ["host", "isa", "smbus"]);
    }

    /// Valid on any Windows 11 PC: the platform devices are read without an error that stops the list, each has
    /// a role that matches a class and non-zero ids, and a device that is listed is also an enumerated PCI device.
    #[test]
    fn os_platform_devices_are_listed() {
        let listed = platform_devices().unwrap();
        for d in listed.iter().flatten() {
            assert_ne!((d.vendor, d.device), (0, 0));
            assert!(d.name.as_deref().is_none_or(|n| !n.is_empty()));
        }
        let ids = device_ids("PCI").unwrap();
        assert!(listed.len() <= ids.len());
    }

    /// Valid on any Windows 11 PC: the string properties read from a PCI device are its hardware IDs, which parse.
    #[test]
    fn os_pci_hardware_ids_are_read_and_parse() {
        let ids = device_ids("PCI").unwrap();
        let mut parsed = 0;
        for id in &ids {
            let node = locate(id).unwrap();
            let hardware = property_strings(node, &DEVPKEY_Device_HardwareIds)
                .unwrap()
                .unwrap_or_default();
            let compatible = property_strings(node, &DEVPKEY_Device_CompatibleIds)
                .unwrap()
                .unwrap_or_default();
            parsed += usize::from(parse_pci_ids(&hardware, &compatible).is_some());
        }
        assert!(
            parsed * 2 > ids.len(),
            "{parsed} of {} PCI devices parse",
            ids.len()
        );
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
