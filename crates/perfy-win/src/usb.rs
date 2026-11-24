//! USB devices by vendor and product ID, from the hardware IDs the configuration manager reports for the present
//! devices of the `USB` enumerator (docs/design/sensors.md section 12, HRS-7).
//!
//! Privacy: the vendor and product ID come from the device's hardware IDs (`USB\VID_xxxx&PID_yyyy`), never from its
//! instance ID, whose last part can be the device's serial number. A serial-number string is never asked for, and
//! the instance ID is used only to find the device node: it is neither kept nor written into an error. Names are
//! read only for the devices the caller keeps (a maker's, [`devices`]).

#![deny(
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    clippy::unwrap_used
)]

use crate::error::Result;
use crate::pci::{
    device_ids, hex_exact, locate, property_string, property_strings, set_once, strip_prefix_ci,
};
use windows_sys::Win32::Devices::Properties::{
    DEVPKEY_Device_BusReportedDeviceDesc, DEVPKEY_Device_CompatibleIds, DEVPKEY_Device_DeviceDesc,
    DEVPKEY_Device_HardwareIds,
};

/// Longest hardware ID parsed, in bytes (`USB\VID_vvvv&PID_pppp&REV_rrrr&MI_mm` is 33).
const MAX_ID_LEN: usize = 160;
/// Most hardware IDs of a device considered.
const MAX_IDS: usize = 32;
/// Most USB device nodes read.
const MAX_USB_NODES: usize = 1024;

/// The vendor and product ID of a USB hardware ID such as `USB\VID_1B1C&PID_0C32&REV_0100`,
/// `USB\VID_1B1C&PID_0C32` or `USB\VID_1B1C&PID_1B11&MI_00` (a function of a composite device); `None` when it is
/// not a `USB\` ID with both fields (a root hub's `USB\ROOT_HUB30&VID8086&PID1A31&REV0001` has none), longer than
/// [`MAX_ID_LEN`], or a field is malformed, repeated or not exactly four hexadecimal digits. Other fields are
/// skipped.
pub fn parse_usb_id(id: &str) -> Option<(u16, u16)> {
    if id.len() > MAX_ID_LEN {
        return None;
    }
    let rest = strip_prefix_ci(id, "USB\\")?;
    let (mut vendor, mut product) = (None, None);
    for token in rest.split('&') {
        if let Some(v) = strip_prefix_ci(token, "VID_") {
            set_once(&mut vendor, u16::try_from(hex_exact(v, 4)?).ok()?)?;
        } else if let Some(v) = strip_prefix_ci(token, "PID_") {
            set_once(&mut product, u16::try_from(hex_exact(v, 4)?).ok()?)?;
        }
    }
    Some((vendor?, product?))
}

/// The vendor and product ID of the first of `hardware_ids` that [`parse_usb_id`] reads.
pub fn parse_usb_ids(hardware_ids: &[String]) -> Option<(u16, u16)> {
    hardware_ids
        .iter()
        .take(MAX_IDS)
        .find_map(|id| parse_usb_id(id))
}

/// One present USB device (or one function of a composite device).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UsbDevice {
    pub vendor: u16,
    pub product: u16,
    /// The product string the device itself reports (`DEVPKEY_Device_BusReportedDeviceDesc`), else the device
    /// description (`DEVPKEY_Device_DeviceDesc`, the INF's text); `None` when neither reads. External data.
    pub name: Option<String>,
    /// Whether `name` is the device's own product string.
    pub bus_reported: bool,
    /// Whether the node's compatible IDs name the HID interface class (`USB\Class_03`, [`has_hid_class`]): the
    /// node of a single-interface device, or of one function of a composite device (R430-F03).
    pub hid: bool,
}

/// Whether one of `compatible_ids` names the USB HID interface class: `USB\Class_03`, alone or followed by
/// `&SubClass_xx` and `&Prot_xx` (`USB\Class_03&SubClass_01&Prot_01`), compared without regard to case. A
/// composite device's own node has `USB\COMPOSITE` and device-class IDs instead: its HID functions are nodes of
/// their own (`&MI_xx`).
pub fn has_hid_class(compatible_ids: &[String]) -> bool {
    compatible_ids.iter().take(MAX_IDS).any(|id| {
        id.len() <= MAX_ID_LEN
            && strip_prefix_ci(id, "USB\\Class_03")
                .is_some_and(|rest| rest.is_empty() || rest.starts_with('&'))
    })
}

/// The device of one node when `keep(vendor, product)` accepts its IDs; `None` otherwise. The name is read only
/// for a kept device and an unreadable name is left out.
fn read_device(node: u32, keep: &impl Fn(u16, u16) -> bool) -> Result<Option<UsbDevice>> {
    let hardware = property_strings(node, &DEVPKEY_Device_HardwareIds)?.unwrap_or_default();
    let Some((vendor, product)) = parse_usb_ids(&hardware) else {
        return Ok(None);
    };
    if !keep(vendor, product) {
        return Ok(None);
    }
    let compatible = property_strings(node, &DEVPKEY_Device_CompatibleIds)?.unwrap_or_default();
    let bus = property_string(node, &DEVPKEY_Device_BusReportedDeviceDesc).unwrap_or(None);
    let (name, bus_reported) = match bus {
        Some(n) => (Some(n), true),
        None => (
            property_string(node, &DEVPKEY_Device_DeviceDesc).unwrap_or(None),
            false,
        ),
    };
    Ok(Some(UsbDevice {
        vendor,
        product,
        name,
        bus_reported,
        hid: has_hid_class(&compatible),
    }))
}

/// The present USB devices (at most [`MAX_USB_NODES`] nodes read) for which `keep(vendor, product)` is true, each
/// with its name. A node whose hardware IDs cannot be read is an `Err` of its own and the others are listed. No
/// privilege is needed; nothing is sent to a device.
pub fn devices(keep: impl Fn(u16, u16) -> bool) -> Result<Vec<Result<UsbDevice>>> {
    let mut out = Vec::new();
    for id in device_ids("USB")?.iter().take(MAX_USB_NODES) {
        match locate(id).and_then(|node| read_device(node, &keep)) {
            Ok(Some(d)) => out.push(Ok(d)),
            Ok(None) => {}
            Err(e) => out.push(Err(e)),
        }
    }
    Ok(out)
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::indexing_slicing)]
mod tests {
    use super::*;

    fn ids(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| (*s).to_owned()).collect()
    }

    #[test]
    fn a_device_id_gives_its_vendor_and_product() {
        for (id, want) in [
            (r"USB\VID_1B1C&PID_0C32&REV_0100", Some((0x1B1C, 0x0C32))),
            (r"USB\VID_1B1C&PID_0C32", Some((0x1B1C, 0x0C32))),
            (r"USB\VID_1b1c&PID_1b11&MI_00", Some((0x1B1C, 0x1B11))),
            (r"usb\vid_1e71&pid_170e", Some((0x1E71, 0x170E))),
            (r"USB\PID_0C32&VID_1B1C", Some((0x1B1C, 0x0C32))),
        ] {
            assert_eq!(parse_usb_id(id), want, "{id}");
        }
    }

    #[test]
    fn a_malformed_device_id_gives_nothing() {
        let long = format!(r"USB\VID_1B1C&PID_0C32&X_{}", "A".repeat(300));
        for id in [
            "",
            r"USB\",
            r"USB\VID_1B1C",
            r"USB\PID_0C32",
            r"USB\ROOT_HUB30&VID8086&PID1A31&REV0001",
            r"USB\VID_1B1&PID_0C32",
            r"USB\VID_1B1C0&PID_0C32",
            r"USB\VID_+B1C&PID_0C32",
            r"USB\VID_ 1B1&PID_0C32",
            r"USB\VID_1B1C&PID_0C3G",
            r"USB\VID_1B1C&VID_1B1C&PID_0C32",
            r"USB\VID_1B1C&PID_0C32&PID_0C33",
            r"PCI\VEN_1B1C&DEV_0C32",
            r"HID\VID_1B1C&PID_0C32",
            r"VID_1B1C&PID_0C32",
            "USB\\VID_\u{ff21}\u{ff22}1C&PID_0C32",
            "USB\\VID_1B1C&PID_0C32\u{0}",
            long.as_str(),
        ] {
            assert_eq!(parse_usb_id(id), None, "{id:?}");
        }
    }

    /// The first ID that reads decides; the ones that do not are skipped, and a long list is read only in part.
    #[test]
    fn the_first_readable_id_of_a_list_decides() {
        assert_eq!(
            parse_usb_ids(&ids(&[
                "junk",
                r"USB\VID_0B05&PID_19AF&REV_0100",
                r"USB\VID_1B1C&PID_0C32"
            ])),
            Some((0x0B05, 0x19AF))
        );
        assert_eq!(parse_usb_ids(&[]), None);
        assert_eq!(parse_usb_ids(&ids(&["", "x", r"USB\ROOT_HUB30"])), None);
        let mut many = vec!["x".to_owned(); MAX_IDS];
        many.push(r"USB\VID_0B05&PID_19AF".to_owned());
        assert_eq!(parse_usb_ids(&many), None, "past the ids considered");
    }

    /// R430-F03: the HID class is read from the compatible IDs of Windows (a keyboard function, a single-interface
    /// controller), not from the vendor ID; mass storage (08), a phone's MTP (06), a vendor-specific interface (FF),
    /// a hub (09) and a composite device's own node are not HID.
    #[test]
    fn only_the_hid_class_ids_name_a_hid_device() {
        let l = |ids: &[&str]| -> Vec<String> { ids.iter().map(|s| (*s).to_owned()).collect() };
        for hid in [
            l(&[
                r"USB\Class_03&SubClass_01&Prot_01",
                r"USB\Class_03&SubClass_01",
                r"USB\Class_03",
            ]),
            l(&[r"usb\class_03"]),
            l(&[r"USB\Class_03&SubClass_00&Prot_00"]),
            l(&["x", r"USB\Class_03"]),
        ] {
            assert!(has_hid_class(&hid), "{hid:?}");
        }
        for not in [
            l(&[]),
            l(&[
                r"USB\Class_08&SubClass_06&Prot_50",
                r"USB\Class_08&SubClass_06",
                r"USB\Class_08",
            ]),
            l(&[r"USB\Class_06&SubClass_01&Prot_01", r"USB\Class_06"]),
            l(&[r"USB\Class_FF&SubClass_FF&Prot_00", r"USB\Class_FF"]),
            l(&[r"USB\Class_E0&SubClass_01&Prot_01"]),
            l(&[
                r"USB\DevClass_00&SubClass_00&Prot_00",
                r"USB\DevClass_00",
                r"USB\COMPOSITE",
            ]),
            l(&[r"USB\DevClass_03"]),
            l(&[r"USB\Class_031"]),
            l(&[r"USB\Class_3"]),
            l(&[r"USB\Class_03x&SubClass_01"]),
            l(&[r"USB\Class_0"]),
            l(&[r"HID\Class_03"]),
            l(&[""]),
            l(&[&format!(r"USB\Class_03&{}", "A".repeat(300))]),
        ] {
            assert!(!has_hid_class(&not), "{not:?}");
        }
        let mut many = vec!["x".to_owned(); MAX_IDS];
        many.push(r"USB\Class_03".to_owned());
        assert!(!has_hid_class(&many), "past the IDs considered");
    }

    /// An instance ID (`USB\VID_xxxx&PID_yyyy\<serial or port>`) is not a hardware ID: its last part makes the
    /// product field malformed, so it gives nothing, and no serial number can reach a result through the parser.
    #[test]
    fn an_instance_id_is_not_read_as_a_hardware_id() {
        assert_eq!(
            parse_usb_id(r"USB\VID_1B1C&PID_0C32\0123456789ABCDEF"),
            None
        );
        assert_eq!(parse_usb_id(r"USB\VID_1B1C&PID_0C32\6&1A2B3C&0&2"), None);
        assert_eq!(parse_usb_id(r"USB\0123456789ABCDEF"), None);
    }

    /// Valid on any Windows 11 PC: the enumeration answers, and every device it lists is one the filter keeps.
    #[test]
    fn os_usb_devices_are_listed_through_the_filter() {
        let all = devices(|_, _| true).unwrap();
        let none = devices(|_, _| false).unwrap();
        assert!(none.is_empty());
        for d in all.iter().flatten() {
            assert!(d.name.as_deref().is_none_or(|n| !n.is_empty()));
        }
        let one = all.iter().flatten().next();
        if let Some(first) = one {
            let (v, p) = (first.vendor, first.product);
            let only = devices(move |vv, pp| (vv, pp) == (v, p)).unwrap();
            assert!(!only.is_empty());
            assert!(
                only.iter()
                    .flatten()
                    .all(|d| (d.vendor, d.product) == (v, p))
            );
        }
    }
}
