//! Platform PCI devices and USB devices of cooler and lighting makers in the inventory (HRS-6 and HRS-7,
//! docs/design/sensors.md section 12), read through the configuration manager from the devices' hardware and
//! compatible IDs: no privilege, no session, nothing sent to a device.
//!
//! - `platform.count` (at most [`MAX_PLATFORM`]), `platform.<i>.{role,id,rev,name}`: the host bridge (`host`, PCI
//!   class `0x0600`), the ISA or LPC bridge (`isa`, `0x0601`) and the SMBus controller (`smbus`, `0x0C05`).
//!   `id` is `VVVV:DDDD` and `rev` is `0xRR` (upper-case hexadecimal; `rev` is left out when the IDs give none);
//!   `name` is the device description. They tell a chipset from another and a revision from another without a
//!   vendor tool. Order: role, then PCI location; a device that repeats another's role, ID and revision is listed
//!   once, and each role has places of its own ([`PLATFORM_PLACES`]) so that a chipset with many host-bridge
//!   functions does not push out the ISA bridge and the SMBus controller. `platform.more` is the number of distinct
//!   devices found beyond the places, written only when it is not zero (R430-F08). `platform.error` when the
//!   devices could not be listed, or some could not be read (the others are listed).
//! - `usb.count` (at most [`MAX_USB`]), `usb.<i>.{id,name}`: the present USB devices whose vendor ID is one of the
//!   cooler and lighting makers of [`MAKERS`] and that have a HID interface (`USB\Class_03` among the compatible
//!   IDs of the device or of one of its functions, R430-F03: coolers and RGB controllers are HID devices, a phone,
//!   a flash drive or a wireless adapter of the same maker is not), by `VVVV:PPPP` (upper-case hexadecimal), once
//!   per ID and ordered by it. `usb.more` is the number of such devices beyond the first [`MAX_USB`], written only
//!   when it is not zero (R430-F08). The IDs come from the hardware IDs (`USB\VID_xxxx&PID_yyyy`), never from the
//!   instance ID, which can hold a serial number; no serial number string is read. `name` is the product string
//!   the device reports, else the device description. For a device of another maker only its hardware IDs are
//!   read, to apply the list: its name is not read and nothing of it is written; for a device of a listed maker
//!   that has no HID interface, the name is read and dropped (R430-F09). `usb.error` when the devices could not be
//!   listed, or some could not be read.
//!
//! The vendor and product IDs name hardware models and identify no person. Names come from a driver or a device:
//! control characters are removed, white space is collapsed, and the text is escaped and cut to [`NAME_BYTES`]
//! bytes (`sanitize::text`). Each read runs on a worker under the inventory's bounded wait with a place of its own,
//! so a device tree that does not answer costs the one fact and never the snapshot (AGENTS.md section 15). The
//! `platform` and `usb` families, and `net.virtual_count`, are stored with the snapshot but never as change events
//! (`perfy_model::inventory::is_untimed`, R430-F04): what was plugged in, and when, is not a fact of the machine.

#![deny(
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    clippy::unwrap_used
)]

use super::Facts;
use perfy_win::pci::{PlatformDevice, PlatformRole};
use perfy_win::usb::UsbDevice;
use std::time::Duration;

/// Longest wait for the device reads of one fact.
pub const DEVICE_WAIT: Duration = Duration::from_secs(5);
/// Most device reads of one kind left waiting at once.
pub const MAX_WAITING_DEVICE_READS: usize = 1;
/// The places of the platform PCI reads.
pub static PLATFORM_READS: super::Places = super::Places::new(MAX_WAITING_DEVICE_READS);
/// The places of the USB reads.
pub static USB_READS: super::Places = super::Places::new(MAX_WAITING_DEVICE_READS);
/// Longest device name kept, in bytes after escaping.
pub const NAME_BYTES: usize = 96;
/// Most platform devices listed.
pub const MAX_PLATFORM: usize = 8;
/// The places of each role among the [`MAX_PLATFORM`]: four host bridges, two ISA bridges, two SMBus controllers.
pub const PLATFORM_PLACES: [(PlatformRole, usize); 3] = [
    (PlatformRole::Host, 4),
    (PlatformRole::Isa, 2),
    (PlatformRole::Smbus, 2),
];
/// Most USB devices listed.
pub const MAX_USB: usize = 16;

/// A maker of coolers or lighting controllers, by USB vendor ID.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Maker {
    pub vendor: u16,
    /// The vendor's name in the list the ID was confirmed in (for the reader of this file; never written).
    pub name: &'static str,
    /// The products of the vendor that count; `None`: every product of the vendor.
    pub products: Option<&'static [u16]>,
}

/// The USB vendors whose devices are listed: makers of coolers, fan and lighting controllers, and the vendors of
/// the RGB controllers on ASUS, MSI and Gigabyte boards. Each vendor ID and name was confirmed in the public
/// `usb.ids` list (<http://www.linux-usb.org/usb.ids>, "Version: 2026.06.26", dated 2026-06-26 20:34:02, fetched
/// 2026-11-24 with a generic User-Agent), the list that Linux's `usbutils` uses. Vendors that the list does not
/// name are left out until it does: Lian Li, DeepCool, ARCTIC and EK. ITE Tech makes many other USB devices, so only
/// the products that the list names board RGB controllers count: `5702` "RGB LED Controller" and `8297` "IT8297 RGB
/// LED Controller" (`6008`, "8291 RGB keyboard backlight controller", is a keyboard part and left out, R430-F03).
/// A maker's device counts only with a HID interface ([`usb_items`]): the list names phones, flash drives and
/// wireless adapters under some of these vendors.
pub const MAKERS: [Maker; 9] = [
    Maker {
        vendor: 0x0414,
        name: "Giga-Byte Technology Co., Ltd",
        products: None,
    },
    Maker {
        vendor: 0x048D,
        name: "Integrated Technology Express, Inc.",
        products: Some(&[0x5702, 0x8297]),
    },
    Maker {
        vendor: 0x0B05,
        name: "ASUSTek Computer, Inc.",
        products: None,
    },
    Maker {
        vendor: 0x1462,
        name: "Micro Star International",
        products: None,
    },
    Maker {
        vendor: 0x1B1C,
        name: "Corsair",
        products: None,
    },
    Maker {
        vendor: 0x1E71,
        name: "NZXT",
        products: None,
    },
    Maker {
        vendor: 0x2433,
        name: "ASETEK",
        products: None,
    },
    Maker {
        vendor: 0x2516,
        name: "Cooler Master Co., Ltd.",
        products: None,
    },
    Maker {
        vendor: 0x264A,
        name: "Thermaltake",
        products: None,
    },
];

/// Whether USB device `vendor`:`product` is one of a maker of [`MAKERS`].
pub fn is_listed(vendor: u16, product: u16) -> bool {
    MAKERS.iter().any(|m| {
        m.vendor == vendor
            && m.products
                .is_none_or(|products| products.contains(&product))
    })
}

/// What reading the platform devices gave: the devices (each `Err` is the text of a device that could not be
/// read), or the text of the error that stopped the listing.
pub type PlatformRead = Result<Vec<Result<PlatformDevice, String>>, String>;
/// What reading the USB devices gave, as [`PlatformRead`].
pub type UsbRead = Result<Vec<Result<UsbDevice, String>>, String>;

/// The platform devices of this PC (`perfy_win::pci::platform_devices`).
pub fn read_platform() -> PlatformRead {
    perfy_win::pci::platform_devices()
        .map(|all| {
            all.into_iter()
                .map(|r| r.map_err(|e| e.to_string()))
                .collect()
        })
        .map_err(|e| e.to_string())
}

/// The USB devices of the makers of [`MAKERS`] (`perfy_win::usb::devices`: the names of other devices are not read).
pub fn read_usb() -> UsbRead {
    perfy_win::usb::devices(is_listed)
        .map(|all| {
            all.into_iter()
                .map(|r| r.map_err(|e| e.to_string()))
                .collect()
        })
        .map_err(|e| e.to_string())
}

/// A device name made safe to write: control characters removed, white space collapsed, then escaped and cut to
/// [`NAME_BYTES`] bytes; `None` when nothing is left.
pub fn clean_name(raw: &str) -> Option<String> {
    let kept: String = raw
        .chars()
        .filter(|c| !c.is_control() || c.is_whitespace())
        .collect();
    let words: Vec<&str> = kept.split_whitespace().collect();
    let text = words.join(" ");
    (!text.is_empty()).then(|| perfy_model::sanitize::text(&text, NAME_BYTES))
}

/// The error text of a read in which `errors` devices could not be read, beginning with the first's.
fn error_text(errors: &[&String]) -> Option<String> {
    let first = errors.first()?;
    let first = perfy_model::sanitize::text(first, 256);
    let more = errors.len().saturating_sub(1);
    Some(if more == 0 {
        first
    } else {
        format!("{first} (and {more} more)")
    })
}

/// The order of a role in the list: host, ISA, SMBus.
fn role_rank(role: PlatformRole) -> usize {
    PLATFORM_PLACES
        .iter()
        .position(|(r, _)| *r == role)
        .unwrap_or(PLATFORM_PLACES.len())
}

/// The platform devices that are listed: by role and PCI location, each role, vendor, device and revision once,
/// within the places of each role ([`PLATFORM_PLACES`]), and how many distinct devices the places left out.
fn chosen_platform(devices: &[&PlatformDevice]) -> (Vec<PlatformDevice>, usize) {
    let mut sorted: Vec<&PlatformDevice> = devices.to_vec();
    sorted.sort_by_key(|d| {
        (
            role_rank(d.role),
            d.bus.unwrap_or(u32::MAX),
            d.address.unwrap_or(u32::MAX),
            d.vendor,
            d.device,
            d.revision,
        )
    });
    let mut out: Vec<PlatformDevice> = Vec::new();
    let mut distinct: Vec<(PlatformRole, u16, u16, Option<u8>)> = Vec::new();
    for d in sorted {
        let id = (d.role, d.vendor, d.device, d.revision);
        if distinct.contains(&id) {
            continue;
        }
        distinct.push(id);
        let places = PLATFORM_PLACES
            .iter()
            .find(|(r, _)| *r == d.role)
            .map_or(0, |(_, n)| *n);
        let used = out.iter().filter(|o| o.role == d.role).count();
        if out.len() < MAX_PLATFORM && used < places {
            out.push(d.clone());
        }
    }
    let more = distinct.len().saturating_sub(out.len());
    (out, more)
}

/// The platform facts of one read ([`read_platform`]).
pub fn platform_items(facts: &mut Facts, read: &PlatformRead) {
    let devices = match read {
        Ok(devices) => devices,
        Err(e) => {
            facts.put("platform.error", &perfy_model::sanitize::text(e, 256));
            return;
        }
    };
    let read_ok: Vec<&PlatformDevice> = devices.iter().filter_map(|d| d.as_ref().ok()).collect();
    let errors: Vec<&String> = devices.iter().filter_map(|d| d.as_ref().err()).collect();
    let (chosen, more) = chosen_platform(&read_ok);
    facts.put("platform.count", &chosen.len().to_string());
    if more > 0 {
        facts.put("platform.more", &more.to_string());
    }
    for (i, d) in chosen.iter().enumerate() {
        let k = |name: &str| format!("platform.{i}.{name}");
        facts.put(&k("role"), d.role.name());
        facts.put(&k("id"), &format!("{:04X}:{:04X}", d.vendor, d.device));
        if let Some(r) = d.revision {
            facts.put(&k("rev"), &format!("0x{r:02X}"));
        }
        if let Some(name) = d.name.as_deref().and_then(clean_name) {
            facts.put(&k("name"), &name);
        }
    }
    if let Some(e) = error_text(&errors) {
        facts.put("platform.error", &e);
    }
}

/// The USB facts of one read ([`read_usb`]): only devices of a maker of [`MAKERS`] are written, even if the read
/// returned others.
pub fn usb_items(facts: &mut Facts, read: &UsbRead) {
    let devices = match read {
        Ok(devices) => devices,
        Err(e) => {
            facts.put("usb.error", &perfy_model::sanitize::text(e, 256));
            return;
        }
    };
    let errors: Vec<&String> = devices.iter().filter_map(|d| d.as_ref().err()).collect();
    // One entry per ID: the nodes of a composite device share it, and its HID function is not the node that holds
    // the device's own product string, so the entry takes the HID flag of any node and the first own name.
    let mut found: Vec<UsbDevice> = Vec::new();
    for d in devices
        .iter()
        .filter_map(|d| d.as_ref().ok())
        .filter(|d| is_listed(d.vendor, d.product))
    {
        match found
            .iter_mut()
            .find(|c| (c.vendor, c.product) == (d.vendor, d.product))
        {
            Some(c) => {
                c.hid |= d.hid;
                if (!c.bus_reported && d.bus_reported) || c.name.is_none() {
                    c.name.clone_from(&d.name);
                    c.bus_reported = d.bus_reported;
                }
            }
            None => found.push(d.clone()),
        }
    }
    // Only devices with a HID interface: a phone, a flash drive or a wireless adapter of a listed maker is not.
    found.retain(|d| d.hid);
    found.sort_by_key(|d| (d.vendor, d.product));
    let more = found.len().saturating_sub(MAX_USB);
    found.truncate(MAX_USB);
    let chosen = found;
    facts.put("usb.count", &chosen.len().to_string());
    if more > 0 {
        facts.put("usb.more", &more.to_string());
    }
    for (i, d) in chosen.iter().enumerate() {
        facts.put(
            &format!("usb.{i}.id"),
            &format!("{:04X}:{:04X}", d.vendor, d.product),
        );
        if let Some(name) = d.name.as_deref().and_then(clean_name) {
            facts.put(&format!("usb.{i}.name"), &name);
        }
    }
    if let Some(e) = error_text(&errors) {
        facts.put("usb.error", &e);
    }
}

/// The text of a read that gave no result.
fn not_read(w: super::Waited, wait: Duration) -> String {
    match w {
        super::Waited::TimedOut if wait.subsec_millis() == 0 => {
            format!("not read within {} s", wait.as_secs())
        }
        super::Waited::TimedOut => format!("not read within {} ms", wait.as_millis()),
        super::Waited::Busy => "an earlier read is still waiting".to_owned(),
        super::Waited::Thread(e) => format!("read thread: {e}"),
    }
}

/// [`platform_items`] of a read run by `read` under `wait`, in the place of [`PLATFORM_READS`].
pub fn platform_with(
    facts: &mut Facts,
    wait: Duration,
    read: impl FnOnce() -> PlatformRead + Send + 'static,
) {
    match super::wait_for(&PLATFORM_READS, wait, read) {
        Ok(read) => platform_items(facts, &read),
        Err(w) => facts.put("platform.error", &not_read(w, wait)),
    }
}

/// [`usb_items`] of a read run by `read` under `wait`, in the place of [`USB_READS`].
pub fn usb_with(
    facts: &mut Facts,
    wait: Duration,
    read: impl FnOnce() -> UsbRead + Send + 'static,
) {
    match super::wait_for(&USB_READS, wait, read) {
        Ok(read) => usb_items(facts, &read),
        Err(w) => facts.put("usb.error", &not_read(w, wait)),
    }
}

/// The platform PCI facts of this PC.
pub fn platform(facts: &mut Facts) {
    platform_with(facts, DEVICE_WAIT, read_platform);
}

/// The USB facts of this PC.
pub fn usb(facts: &mut Facts) {
    usb_with(facts, DEVICE_WAIT, read_usb);
}

#[cfg(test)]
#[path = "inventory_devices_tests.rs"]
mod tests;
