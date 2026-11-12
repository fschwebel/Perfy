//! Storage IOCTLs on zero-access handles (docs/design/sensors.md section 6): device number and
//! descriptor, seek penalty, temperature properties, NVMe SMART / health log, ATA device statistics and
//! `IOCTL_STORAGE_PREDICT_FAILURE`. None of these needs a privilege.
//!
//! Serial numbers are identifiers: [`DeviceDescriptor`] never carries one; only [`parse_serial_number`] (through
//! [`Disk::serial_number`]) decodes it, for the collector's `disk/<model>/<serial>` identity. Callers never log it
//! or write it to result files.

#![deny(
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    clippy::unwrap_used
)]

use crate::bytes::{
    AlignedBuf, cstr_at, i16_at, slice_at, u8_at, u16_at, u32_at, u64_at, uint_le, wide_until_nul,
    wide_z,
};
use crate::device::{self, ControlCode};
use crate::error::{Error, Result};
use std::os::windows::io::{AsRawHandle, OwnedHandle};
use windows_sys::Win32::Storage::FileSystem::{
    BusTypeAta, BusTypeFileBackedVirtual, BusTypeMmc, BusTypeNvme, BusTypeRAID, BusTypeSas,
    BusTypeSata, BusTypeScsi, BusTypeSd, BusTypeSpaces, BusTypeUsb, BusTypeVirtual,
};
use windows_sys::Win32::System::Ioctl::{
    AtaDataTypeLogPage, DEVICE_SEEK_PENALTY_DESCRIPTOR, GUID_DEVINTERFACE_DISK,
    NVMeDataTypeLogPage, PropertyStandardQuery, ProtocolTypeAta, ProtocolTypeNvme,
    STORAGE_DEVICE_NUMBER, STORAGE_PREDICT_FAILURE, STORAGE_PROTOCOL_SPECIFIC_DATA,
    STORAGE_TEMPERATURE_INFO, StorageAdapterTemperatureProperty, StorageDeviceProperty,
    StorageDeviceProtocolSpecificProperty, StorageDeviceSeekPenaltyProperty,
    StorageDeviceTemperatureProperty,
};
use windows_sys::Win32::System::Power::GetDevicePowerState;

/// `STORAGE_PROTOCOL_SPECIFIC_DATA` size (winioctl.h); the protocol data follows it.
pub const PROTOCOL_SPECIFIC_SIZE: usize = 40;
const _: () = assert!(size_of::<STORAGE_PROTOCOL_SPECIFIC_DATA>() == PROTOCOL_SPECIFIC_SIZE);
/// `STORAGE_TEMPERATURE_INFO` size; the array starts at offset 24 of the descriptor.
const TEMP_INFO_SIZE: usize = 16;
const TEMP_INFO_AT: usize = 24;
const _: () = assert!(size_of::<STORAGE_TEMPERATURE_INFO>() == TEMP_INFO_SIZE);
/// Size of the `STORAGE_PROPERTY_QUERY` header before `AdditionalParameters`.
const QUERY_HEADER: usize = 8;
/// NVMe and ATA log pages read here are 512 bytes.
pub const LOG_PAGE_SIZE: usize = 512;
/// The fixed-size replies, asked with exactly their size (BC-2939, item 225): `STORAGE_DEVICE_NUMBER`,
/// `DEVICE_SEEK_PENALTY_DESCRIPTOR` and `STORAGE_PREDICT_FAILURE` (PredictFailure, then the 512 vendor bytes).
const DEVICE_NUMBER_SIZE: usize = 12;
const SEEK_PENALTY_SIZE: usize = 12;
const PREDICT_FAILURE_SIZE: usize = 4 + LOG_PAGE_SIZE;
const _: () = assert!(size_of::<STORAGE_DEVICE_NUMBER>() == DEVICE_NUMBER_SIZE);
const _: () = assert!(size_of::<DEVICE_SEEK_PENALTY_DESCRIPTOR>() == SEEK_PENALTY_SIZE);
const _: () = assert!(size_of::<STORAGE_PREDICT_FAILURE>() == PREDICT_FAILURE_SIZE);
/// `NVME_LOG_PAGE_HEALTH_INFO`.
const NVME_LOG_HEALTH: u32 = 0x02;
/// `IDE_GP_LOG_DEVICE_STATISTICS` (ATA General Purpose log 04h).
const ATA_LOG_DEVICE_STATISTICS: u32 = 0x04;

/// `STORAGE_PROPERTY_QUERY` for a standard query of `property` (12 bytes with padding).
pub fn property_query(property: i32) -> Vec<u8> {
    let mut q = Vec::with_capacity(12);
    q.extend_from_slice(&property.to_le_bytes());
    q.extend_from_slice(&PropertyStandardQuery.to_le_bytes());
    q.extend_from_slice(&[0u8; 4]);
    q
}

/// `STORAGE_PROPERTY_QUERY` + `STORAGE_PROTOCOL_SPECIFIC_DATA` asking for `LOG_PAGE_SIZE` bytes of
/// protocol data (an NVMe or ATA log page).
pub fn protocol_query(protocol: i32, data_type: i32, value: u32, sub_value: u32) -> Vec<u8> {
    let mut q = Vec::with_capacity(QUERY_HEADER + PROTOCOL_SPECIFIC_SIZE + LOG_PAGE_SIZE);
    q.extend_from_slice(&StorageDeviceProtocolSpecificProperty.to_le_bytes());
    q.extend_from_slice(&PropertyStandardQuery.to_le_bytes());
    for field in [
        protocol.cast_unsigned(),
        data_type.cast_unsigned(),
        value,
        sub_value,
        PROTOCOL_SPECIFIC_SIZE as u32, // ProtocolDataOffset
        LOG_PAGE_SIZE as u32,          // ProtocolDataLength
        0,
        0,
        0,
        0,
    ] {
        q.extend_from_slice(&field.to_le_bytes());
    }
    q.resize(QUERY_HEADER + PROTOCOL_SPECIFIC_SIZE + LOG_PAGE_SIZE, 0);
    q
}

/// The protocol data of a `STORAGE_PROTOCOL_DATA_DESCRIPTOR` reply (Version, Size, then the
/// protocol-specific header whose offset is relative to its own start).
pub fn protocol_data(reply: &[u8]) -> Option<&[u8]> {
    let off = u32_at(reply, QUERY_HEADER.checked_add(16)?)? as usize;
    let len = u32_at(reply, QUERY_HEADER.checked_add(20)?)? as usize;
    slice_at(reply, QUERY_HEADER.checked_add(off)?, len)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DeviceNumber {
    pub device_type: u32,
    pub number: u32,
    pub partition: u32,
}

/// The identifying text of a disk, without its serial number.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DeviceDescriptor {
    pub vendor: String,
    pub product: String,
    pub revision: String,
    /// `STORAGE_BUS_TYPE`: 3 ATA, 7 USB, 11 SATA, 17 NVMe, ...
    pub bus_type: u32,
    pub removable: bool,
}

pub fn parse_device_descriptor(b: &[u8]) -> Option<DeviceDescriptor> {
    let text = |at: usize| -> Option<String> {
        let off = u32_at(b, at)? as usize;
        if off == 0 {
            return Some(String::new());
        }
        Some(cstr_at(b, off, 256)?.trim().to_owned())
    };
    Some(DeviceDescriptor {
        removable: u8_at(b, 10)? != 0,
        vendor: text(12)?,
        product: text(16)?,
        revision: text(20)?,
        bus_type: u32_at(b, 28)?,
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TemperatureSensor {
    pub index: u16,
    /// Degrees Celsius.
    pub celsius: i16,
    pub over_threshold: i16,
    pub under_threshold: i16,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Temperatures {
    pub critical: i16,
    pub warning: i16,
    pub sensors: Vec<TemperatureSensor>,
}

pub fn parse_temperatures(b: &[u8]) -> Option<Temperatures> {
    let count = u16_at(b, 12)? as usize;
    let sensors = (0..count)
        .map(|i| {
            let at = TEMP_INFO_AT.checked_add(i.checked_mul(TEMP_INFO_SIZE)?)?;
            Some(TemperatureSensor {
                index: u16_at(b, at)?,
                celsius: i16_at(b, at.checked_add(2)?)?,
                over_threshold: i16_at(b, at.checked_add(4)?)?,
                under_threshold: i16_at(b, at.checked_add(6)?)?,
            })
        })
        .collect::<Option<Vec<_>>>()?;
    Some(Temperatures {
        critical: i16_at(b, 8)?,
        warning: i16_at(b, 10)?,
        sensors,
    })
}

/// Fields of the NVMe SMART / Health Information log (log page 02h, NVMe base specification).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NvmeHealth {
    pub critical_warning: u8,
    /// Composite temperature in kelvin.
    pub composite_kelvin: u16,
    pub available_spare: u8,
    pub available_spare_threshold: u8,
    pub percentage_used: u8,
    /// Units of 512,000 bytes (low 64 bits of the 128-bit counters).
    pub data_units_read: u64,
    pub data_units_written: u64,
    pub power_cycles: u64,
    pub power_on_hours: u64,
    pub unsafe_shutdowns: u64,
    pub media_errors: u64,
    pub warning_temp_minutes: u32,
    pub critical_temp_minutes: u32,
    /// Temperature sensors 1-8 in kelvin (0 = not implemented).
    pub sensors_kelvin: [u16; 8],
    pub thermal_transitions: [u32; 2],
    pub thermal_seconds: [u32; 2],
}

pub fn parse_nvme_health(b: &[u8]) -> Option<NvmeHealth> {
    if b.len() < LOG_PAGE_SIZE {
        return None;
    }
    let mut sensors = [0u16; 8];
    for (i, s) in sensors.iter_mut().enumerate() {
        *s = u16_at(b, 200usize.checked_add(i.checked_mul(2)?)?)?;
    }
    Some(NvmeHealth {
        critical_warning: u8_at(b, 0)?,
        composite_kelvin: u16_at(b, 1)?,
        available_spare: u8_at(b, 3)?,
        available_spare_threshold: u8_at(b, 4)?,
        percentage_used: u8_at(b, 5)?,
        data_units_read: u64_at(b, 32)?,
        data_units_written: u64_at(b, 48)?,
        power_cycles: u64_at(b, 112)?,
        power_on_hours: u64_at(b, 128)?,
        unsafe_shutdowns: u64_at(b, 144)?,
        media_errors: u64_at(b, 160)?,
        warning_temp_minutes: u32_at(b, 192)?,
        critical_temp_minutes: u32_at(b, 196)?,
        sensors_kelvin: sensors,
        thermal_transitions: [u32_at(b, 216)?, u32_at(b, 220)?],
        thermal_seconds: [u32_at(b, 224)?, u32_at(b, 228)?],
    })
}

/// One statistic of an ATA Device Statistics page (ACS-3 9.5): the value if the entry is both
/// supported (bit 63) and valid (bit 62), masked to its low 48 bits.
pub fn ata_statistic(page: &[u8], offset: usize) -> Option<u64> {
    let q = u64_at(page, offset)?;
    (q >> 62 == 0b11).then_some(q & 0x0000_FFFF_FFFF_FFFF)
}

/// Page header check: revision in bytes 0-1 (non-zero), page number in byte 2.
pub fn ata_page_is(page: &[u8], number: u8) -> bool {
    u8_at(page, 2) == Some(number) && u16_at(page, 0).is_some_and(|r| r != 0)
}

/// Decoded statistics of pages 1 (general), 5 (temperature) and 7 (solid state), each read on its own
/// ([`Disk::ata_statistics`]).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct AtaStatistics {
    /// The pages page 00h lists; `None` when the drive did not answer it (all three pages were then asked for).
    pub listed: Option<AtaPages>,
    pub power_on_resets: Option<u64>,
    pub power_on_hours: Option<u64>,
    pub sectors_written: Option<u64>,
    pub sectors_read: Option<u64>,
    pub current_celsius: Option<i8>,
    pub highest_celsius: Option<i8>,
    /// Page 7's Percentage Used Endurance Indicator, 0 to 255 % (a solid-state drive's wear).
    pub percentage_used: Option<u8>,
}

pub fn parse_ata_general(page: &[u8], out: &mut AtaStatistics) {
    out.power_on_resets = ata_statistic(page, 0x08);
    out.power_on_hours = ata_statistic(page, 0x10);
    out.sectors_written = ata_statistic(page, 0x18);
    out.sectors_read = ata_statistic(page, 0x28);
}

pub fn parse_ata_temperature(page: &[u8], out: &mut AtaStatistics) {
    let temp = |off| ata_statistic(page, off).map(|v| (v & 0xFF) as u8 as i8);
    out.current_celsius = temp(0x08);
    out.highest_celsius = temp(0x20);
}

/// The name of a `STORAGE_BUS_TYPE` (winioctl.h) for facts and the hardware support card: `nvme`, `sata`, `ata`,
/// `raid`, `scsi`, `sas`, `usb`, `spaces`, `sd`, `mmc`, `virtual`, `file-backed`, or `other` for every other
/// value (unknown, ATAPI, 1394, SSA, Fibre Channel, iSCSI, SCM, UFS and any value a later Windows adds).
pub fn bus_name(bus_type: u32) -> &'static str {
    let Ok(bus) = i32::try_from(bus_type) else {
        return "other";
    };
    BUS_NAMES
        .iter()
        .find(|(b, _)| *b == bus)
        .map_or("other", |&(_, name)| name)
}

/// The bus types [`bus_name`] names (`STORAGE_BUS_TYPE`, winioctl.h).
const BUS_NAMES: [(i32, &str); 12] = [
    (BusTypeNvme, "nvme"),
    (BusTypeSata, "sata"),
    (BusTypeAta, "ata"),
    (BusTypeRAID, "raid"),
    (BusTypeScsi, "scsi"),
    (BusTypeSas, "sas"),
    (BusTypeUsb, "usb"),
    (BusTypeSpaces, "spaces"),
    (BusTypeSd, "sd"),
    (BusTypeMmc, "mmc"),
    (BusTypeVirtual, "virtual"),
    (BusTypeFileBackedVirtual, "file-backed"),
];

impl DeviceDescriptor {
    /// [`bus_name`] of the descriptor's bus type.
    pub fn bus(&self) -> &'static str {
        bus_name(self.bus_type)
    }
}

/// Device Statistics pages (ATA General Purpose log 04h, ACS-3 9.5): 00h lists the supported pages, 01h General
/// Statistics, 05h Temperature Statistics, 07h Solid State Device Statistics.
pub const ATA_PAGE_LIST: u8 = 0x00;
pub const ATA_PAGE_GENERAL: u8 = 0x01;
pub const ATA_PAGE_TEMPERATURE: u8 = 0x05;
pub const ATA_PAGE_SOLID_STATE: u8 = 0x07;

/// A set of Device Statistics page numbers (page 00h's list).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct AtaPages([u64; 4]);

impl AtaPages {
    /// Whether `page` is in the set.
    pub fn contains(&self, page: u8) -> bool {
        let bit = 1u64.checked_shl(u32::from(page & 63)).unwrap_or(0);
        self.0
            .get(usize::from(page >> 6))
            .is_some_and(|w| w & bit != 0)
    }

    fn insert(&mut self, page: u8) {
        let bit = 1u64.checked_shl(u32::from(page & 63)).unwrap_or(0);
        if let Some(w) = self.0.get_mut(usize::from(page >> 6)) {
            *w |= bit;
        }
    }
}

/// Page 00h (ACS-3 9.5.2): the header (non-zero revision, page number 00h), then at byte 8 the number of entries and
/// from byte 9 one supported page number per byte. `None` for another page or a list that runs past the bytes read.
pub fn parse_ata_page_list(page: &[u8]) -> Option<AtaPages> {
    if !ata_page_is(page, ATA_PAGE_LIST) {
        return None;
    }
    let count = usize::from(u8_at(page, 8)?);
    let mut pages = AtaPages::default();
    for &number in slice_at(page, 9, count)? {
        pages.insert(number);
    }
    Some(pages)
}

/// Page 07h (ACS-3 9.5.9): the Percentage Used Endurance Indicator at offset 08h, the share of the drive's rated
/// endurance used (0 to 255 %, above 100 once used past it), when supported and valid.
pub fn parse_ata_solid_state(page: &[u8], out: &mut AtaStatistics) {
    out.percentage_used = ata_statistic(page, 0x08).and_then(|v| u8::try_from(v & 0xFF).ok());
}

/// The statistics a drive gives through `read` (the Device Statistics page of a number): page 00h, then pages 01h,
/// 05h and 07h as [`Disk::ata_statistics`] says. `Err`, the first failure, only when no page was read.
fn ata_statistics_with(mut read: impl FnMut(u8) -> Result<Vec<u8>>) -> Result<AtaStatistics> {
    let listed = read(ATA_PAGE_LIST)
        .ok()
        .and_then(|page| parse_ata_page_list(&page));
    let mut out = AtaStatistics {
        listed,
        ..AtaStatistics::default()
    };
    let mut read_one = false;
    let mut failure = None;
    for (number, parse) in [
        (
            ATA_PAGE_GENERAL,
            parse_ata_general as fn(&[u8], &mut AtaStatistics),
        ),
        (ATA_PAGE_TEMPERATURE, parse_ata_temperature),
        (ATA_PAGE_SOLID_STATE, parse_ata_solid_state),
    ] {
        if listed.is_some_and(|l| !l.contains(number)) {
            continue;
        }
        match read(number) {
            Ok(page) if ata_page_is(&page, number) => {
                parse(&page, &mut out);
                read_one = true;
            }
            Ok(_) => {
                failure.get_or_insert(Error::Malformed {
                    api: "IOCTL_STORAGE_QUERY_PROPERTY",
                    what: "ATA statistics page header",
                });
            }
            Err(e) => {
                failure.get_or_insert(e);
            }
        }
    }
    match failure {
        Some(e) if !read_one => Err(e),
        _ => Ok(out),
    }
}

/// One SMART attribute of the READ DATA structure.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SmartAttribute {
    pub id: u8,
    pub current: u8,
    pub worst: u8,
    /// 48-bit raw value.
    pub raw: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PredictFailure {
    pub predict_failure: bool,
    pub attributes: Vec<SmartAttribute>,
}

/// `STORAGE_PREDICT_FAILURE`: `PredictFailure` then 512 vendor bytes holding the SMART READ DATA
/// structure (revision word, then 30 attributes of 12 bytes).
pub fn parse_predict_failure(b: &[u8]) -> Option<PredictFailure> {
    let data = slice_at(b, 4, LOG_PAGE_SIZE)?;
    let attributes = (0..30usize)
        .filter_map(|i| {
            let at = 2usize.checked_add(i.checked_mul(12)?)?;
            let id = u8_at(data, at)?;
            (id != 0).then_some(())?;
            Some(SmartAttribute {
                id,
                current: u8_at(data, at.checked_add(3)?)?,
                worst: u8_at(data, at.checked_add(4)?)?,
                raw: uint_le(data, at.checked_add(5)?, 6)?,
            })
        })
        .collect();
    Some(PredictFailure {
        predict_failure: u32_at(b, 0)? != 0,
        attributes,
    })
}

/// A physical drive opened with no access rights (queries only).
pub struct Disk {
    handle: OwnedHandle,
    pub index: u32,
}

impl Disk {
    /// Opens `\\.\PhysicalDriveN` with zero access; `ERROR_FILE_NOT_FOUND` (2) means no such disk.
    pub fn open(index: u32) -> Result<Self> {
        let path = wide_z(&format!("\\\\.\\PhysicalDrive{index}"));
        Ok(Self {
            handle: device::open(&path, device::Access::Query)?,
            index,
        })
    }

    /// One property into a reply of exactly `size` bytes (BC-2939).
    fn property(&self, property: i32, size: usize) -> Result<AlignedBuf> {
        let mut out = AlignedBuf::zeroed(size);
        device::ioctl(
            &self.handle,
            ControlCode::StorageQueryProperty,
            &property_query(property),
            &mut out,
            size,
        )?;
        Ok(out)
    }

    pub fn device_number(&self) -> Result<DeviceNumber> {
        let mut out = AlignedBuf::zeroed(DEVICE_NUMBER_SIZE);
        device::ioctl(
            &self.handle,
            ControlCode::StorageGetDeviceNumber,
            &[],
            &mut out,
            DEVICE_NUMBER_SIZE,
        )?;
        let b = out.bytes();
        Ok(DeviceNumber {
            device_type: u32_at(b, 0).ok_or(MALFORMED)?,
            number: u32_at(b, 4).ok_or(MALFORMED)?,
            partition: u32_at(b, 8).ok_or(MALFORMED)?,
        })
    }

    pub fn device_descriptor(&self) -> Result<DeviceDescriptor> {
        let out = self.property(StorageDeviceProperty, 4096)?;
        parse_device_descriptor(out.bytes()).ok_or(MALFORMED)
    }

    pub fn seek_penalty(&self) -> Result<bool> {
        let out = self.property(StorageDeviceSeekPenaltyProperty, SEEK_PENALTY_SIZE)?;
        Ok(u8_at(out.bytes(), 8).ok_or(MALFORMED)? != 0)
    }

    /// Device (`adapter == false`) or adapter temperature property.
    pub fn temperatures(&self, adapter: bool) -> Result<Temperatures> {
        let property = if adapter {
            StorageAdapterTemperatureProperty
        } else {
            StorageDeviceTemperatureProperty
        };
        let out = self.property(property, 1024)?;
        parse_temperatures(out.bytes()).ok_or(MALFORMED)
    }

    fn log_page(&self, query: Vec<u8>) -> Result<Vec<u8>> {
        let mut out = AlignedBuf::zeroed(query.len());
        device::ioctl(
            &self.handle,
            ControlCode::StorageQueryProperty,
            &query,
            &mut out,
            query.len(),
        )?;
        protocol_data(out.bytes())
            .map(<[u8]>::to_vec)
            .ok_or(MALFORMED)
    }

    pub fn nvme_health(&self) -> Result<NvmeHealth> {
        let page = self.log_page(protocol_query(
            ProtocolTypeNvme,
            NVMeDataTypeLogPage,
            NVME_LOG_HEALTH,
            0,
        ))?;
        parse_nvme_health(&page).ok_or(MALFORMED)
    }

    /// ATA Device Statistics (PG-03): page 00h first, then pages 01h, 05h and 07h, each only when page 00h lists
    /// it (all three when page 00h is not answered or is malformed) and each on its own, so a page the drive
    /// refuses or answers with another header costs only its own values ([`ata_statistics_with`]). At most four
    /// 512-byte log reads, all `IOCTL_STORAGE_QUERY_PROPERTY` with the ATA log-page query (read-only).
    pub fn ata_statistics(&self) -> Result<AtaStatistics> {
        ata_statistics_with(|number| {
            self.log_page(protocol_query(
                ProtocolTypeAta,
                AtaDataTypeLogPage,
                ATA_LOG_DEVICE_STATISTICS,
                u32::from(number),
            ))
        })
    }

    pub fn predict_failure(&self) -> Result<PredictFailure> {
        let mut out = AlignedBuf::zeroed(PREDICT_FAILURE_SIZE);
        device::ioctl(
            &self.handle,
            ControlCode::StoragePredictFailure,
            &[],
            &mut out,
            PREDICT_FAILURE_SIZE,
        )?;
        parse_predict_failure(out.bytes()).ok_or(MALFORMED)
    }

    /// `GetDevicePowerState`: false when the disk is spun down.
    pub fn powered_on(&self) -> Result<bool> {
        let mut on = 0;
        // SAFETY: the handle is open and `on` is a valid out pointer.
        let ok = unsafe { GetDevicePowerState(self.handle.as_raw_handle(), &mut on) };
        if ok == 0 {
            return Err(Error::last("GetDevicePowerState"));
        }
        Ok(on != 0)
    }
}

/// The serial number of a `STORAGE_DEVICE_DESCRIPTOR` (`SerialNumberOffset` at byte 24), trimmed of
/// whitespace; `None` when the device reports none (offset 0 or `0xFFFFFFFF`, empty or blank text).
pub fn parse_serial_number(b: &[u8]) -> Option<String> {
    let off = u32_at(b, 24)?;
    if off == 0 || off == u32::MAX {
        return None;
    }
    let text = cstr_at(b, off as usize, 256)?;
    let text = text.trim();
    (!text.is_empty()).then(|| text.to_owned())
}

impl Disk {
    /// The disk's serial number (an identifier: never log it), `None` when the device reports none.
    pub fn serial_number(&self) -> Result<Option<String>> {
        let out = self.property(StorageDeviceProperty, 4096)?;
        Ok(parse_serial_number(out.bytes()))
    }

    /// The device instance key of this disk ([`instance_key_from_interface`] of its `GUID_DEVINTERFACE_DISK`
    /// interface, found by device number), `None` when no interface has this disk's number. Stable across
    /// reboots and disk renumbering while the disk stays on the same port; an identifier, never logged.
    pub fn instance_key(&self) -> Result<Option<String>> {
        let number = self.device_number()?.number;
        for path in device::interface_paths(&GUID_DEVINTERFACE_DISK)? {
            let Ok(handle) = device::open(&path, device::Access::Query) else {
                continue;
            };
            let other = Disk {
                handle,
                index: self.index,
            };
            if other.device_number().ok().map(|n| n.number) == Some(number) {
                return Ok(instance_key_from_interface(&wide_until_nul(&path)));
            }
        }
        Ok(None)
    }
}

/// The device instance part of a device-interface path, lower case: `\\?\SCSI#Disk&Ven_X#4&1&0&000100#{class}`
/// gives `scsi#disk&ven_x#4&1&0&000100` (the instance id with `#` for `\`). `None` when the path has no
/// `#{class GUID}` suffix or an empty instance part.
pub fn instance_key_from_interface(path: &str) -> Option<String> {
    let rest = path
        .strip_prefix(r"\\?\")
        .or_else(|| path.strip_prefix(r"\\.\"))
        .unwrap_or(path);
    let (instance, class) = rest.rsplit_once("#{")?;
    if instance.is_empty() || !class.ends_with('}') {
        return None;
    }
    Some(instance.to_ascii_lowercase())
}

const MALFORMED: Error = Error::Malformed {
    api: "IOCTL_STORAGE_QUERY_PROPERTY",
    what: "reply out of bounds",
};

#[cfg(test)]
#[allow(
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    clippy::unwrap_used
)]
mod tests {
    use super::*;
    use perfy_testkit::prop::check;

    #[test]
    fn interface_paths_give_the_lower_case_instance_part() {
        let path = r"\\?\SCSI#Disk&Ven_NVMe&Prod_Example_SSD#5&1a&0&000000#{53f56307-b6bf-11d0-94f2-00a0c91efb8b}";
        assert_eq!(
            instance_key_from_interface(path).as_deref(),
            Some("scsi#disk&ven_nvme&prod_example_ssd#5&1a&0&000000")
        );
        assert_eq!(
            instance_key_from_interface(&path.to_ascii_lowercase()),
            instance_key_from_interface(path),
            "case does not matter"
        );
        for bad in [r"\\?\#{53f56307}", r"\\?\SCSI#Disk", "", "#{x"] {
            assert_eq!(instance_key_from_interface(bad), None, "{bad}");
        }
    }

    #[test]
    fn protocol_query_layout() {
        let q = protocol_query(ProtocolTypeNvme, NVMeDataTypeLogPage, 2, 0);
        assert_eq!(q.len(), 560);
        assert_eq!(u32_at(&q, 0), Some(50));
        assert_eq!(u32_at(&q, 8), Some(3));
        assert_eq!(u32_at(&q, 12), Some(2));
        assert_eq!(u32_at(&q, 16), Some(2));
        assert_eq!(u32_at(&q, 24), Some(40));
        assert_eq!(u32_at(&q, 28), Some(512));
        assert_eq!(property_query(7).len(), 12);
    }

    #[test]
    fn protocol_data_is_found_through_its_offset() {
        let mut reply = vec![0u8; 560];
        reply[24..28].copy_from_slice(&40u32.to_le_bytes());
        reply[28..32].copy_from_slice(&512u32.to_le_bytes());
        reply[48] = 0xAB;
        assert_eq!(protocol_data(&reply).unwrap()[0], 0xAB);
        reply[28..32].copy_from_slice(&600u32.to_le_bytes());
        assert_eq!(protocol_data(&reply), None);
    }

    #[test]
    fn device_descriptor_reads_text_but_never_the_serial() {
        let mut b = vec![0u8; 128];
        b[16..20].copy_from_slice(&64u32.to_le_bytes());
        b[24..28].copy_from_slice(&96u32.to_le_bytes()); // serial offset: ignored
        b[28..32].copy_from_slice(&17u32.to_le_bytes());
        b[64..74].copy_from_slice(b"Model 9   ");
        b[96..100].copy_from_slice(b"SN01");
        let d = parse_device_descriptor(&b).unwrap();
        assert_eq!(d.product, "Model 9");
        assert_eq!(d.vendor, "");
        assert_eq!(d.bus_type, 17);
        assert!(!format!("{d:?}").contains("SN01"));
    }

    #[test]
    fn serial_number_is_read_only_through_its_own_parser() {
        let mut b = vec![0u8; 128];
        b[24..28].copy_from_slice(&96u32.to_le_bytes());
        b[96..106].copy_from_slice(b"  SN01 .  ");
        assert_eq!(parse_serial_number(&b).as_deref(), Some("SN01 ."));
        b[96..106].copy_from_slice(b"          ");
        assert_eq!(parse_serial_number(&b), None, "blank");
        for off in [0u32, u32::MAX, 4096] {
            b[24..28].copy_from_slice(&off.to_le_bytes());
            assert_eq!(parse_serial_number(&b), None, "offset {off:#x}");
        }
    }

    #[test]
    fn temperatures_list_every_sensor() {
        let mut b = vec![0u8; 24 + 2 * 16];
        b[8..10].copy_from_slice(&88i16.to_le_bytes());
        b[10..12].copy_from_slice(&84i16.to_le_bytes());
        b[12..14].copy_from_slice(&2u16.to_le_bytes());
        b[40..42].copy_from_slice(&1u16.to_le_bytes());
        b[42..44].copy_from_slice(&41i16.to_le_bytes());
        let t = parse_temperatures(&b).unwrap();
        assert_eq!((t.critical, t.warning), (88, 84));
        assert_eq!(t.sensors[1].celsius, 41);
        b[12] = 3;
        assert_eq!(parse_temperatures(&b), None);
    }

    #[test]
    fn nvme_health_fields_are_at_spec_offsets() {
        let mut b = vec![0u8; 512];
        b[1..3].copy_from_slice(&310u16.to_le_bytes());
        b[5] = 3;
        b[128..136].copy_from_slice(&1234u64.to_le_bytes());
        b[202..204].copy_from_slice(&305u16.to_le_bytes());
        b[216..220].copy_from_slice(&9u32.to_le_bytes());
        let h = parse_nvme_health(&b).unwrap();
        assert_eq!(h.composite_kelvin, 310);
        assert_eq!(h.percentage_used, 3);
        assert_eq!(h.power_on_hours, 1234);
        assert_eq!(h.sensors_kelvin[1], 305);
        assert_eq!(h.thermal_transitions[0], 9);
        assert_eq!(parse_nvme_health(&b[..511]), None);
    }

    #[test]
    fn ata_statistics_need_supported_and_valid_bits() {
        let mut page = vec![0u8; 512];
        page[0] = 1;
        page[2] = 5;
        page[8..16].copy_from_slice(&(0xC000_0000_0000_0000u64 | 38).to_le_bytes());
        page[0x20..0x28].copy_from_slice(&(0x8000_0000_0000_0000u64 | 55).to_le_bytes());
        assert!(ata_page_is(&page, 5));
        let mut s = AtaStatistics::default();
        parse_ata_temperature(&page, &mut s);
        assert_eq!(s.current_celsius, Some(38));
        assert_eq!(s.highest_celsius, None, "supported but not valid");
        page[8] = 0xF6; // -10 degrees
        parse_ata_temperature(&page, &mut s);
        assert_eq!(s.current_celsius, Some(-10));
    }

    #[test]
    fn smart_attributes_skip_empty_slots() {
        let mut b = vec![0u8; 516];
        let data = &mut b[4..];
        data[2] = 199;
        data[5] = 100;
        data[7..9].copy_from_slice(&746u16.to_le_bytes());
        data[14] = 5;
        let p = parse_predict_failure(&b).unwrap();
        assert!(!p.predict_failure);
        assert_eq!(p.attributes.len(), 2);
        assert_eq!(p.attributes[0].id, 199);
        assert_eq!(p.attributes[0].raw, 746);
    }

    #[test]
    fn storage_parsers_survive_arbitrary_bytes() {
        check("storage-arbitrary", 3000, |rng, _| {
            let n = rng.below(700) as usize;
            let b = rng.bytes(n);
            let _ = parse_device_descriptor(&b);
            let _ = parse_serial_number(&b);
            let _ = parse_temperatures(&b);
            let _ = parse_nvme_health(&b);
            let _ = parse_predict_failure(&b);
            let _ = protocol_data(&b);
            let mut s = AtaStatistics::default();
            parse_ata_general(&b, &mut s);
            parse_ata_temperature(&b, &mut s);
            parse_ata_solid_state(&b, &mut s);
            let _ = parse_ata_page_list(&b);
            Ok(())
        });
    }

    #[test]
    fn slow_storage_campaign() {
        check("storage-campaign", 1_000_000, |rng, _| {
            let n = 1 + rng.below(1100) as usize;
            let b = rng.bytes(n);
            let _ = parse_device_descriptor(&b);
            let _ = parse_serial_number(&b);
            let _ = parse_temperatures(&b);
            let _ = protocol_data(&b);
            let _ = parse_predict_failure(&b);
            Ok(())
        });
    }

    /// PG-03: every `STORAGE_BUS_TYPE` of winioctl.h has its name; a value Windows adds later reads `other`.
    #[test]
    fn every_bus_type_has_its_name() {
        let names: Vec<&str> = (0..=21u32).map(bus_name).collect();
        assert_eq!(
            names,
            [
                "other",
                "scsi",
                "other",
                "ata",
                "other",
                "other",
                "other",
                "usb",
                "raid",
                "other",
                "sas",
                "sata",
                "sd",
                "mmc",
                "virtual",
                "file-backed",
                "spaces",
                "nvme",
                "other",
                "other",
                "other",
                "other"
            ]
        );
        for bus in [0x7F, 0x80, u32::MAX, 1 << 31] {
            assert_eq!(bus_name(bus), "other", "{bus:#x}");
        }
        let mut b = vec![0u8; 64];
        b[28..32].copy_from_slice(&11u32.to_le_bytes());
        assert_eq!(parse_device_descriptor(&b).unwrap().bus(), "sata");
    }

    /// A Device Statistics page with the header of page `number` (revision 1).
    fn ata_page(number: u8) -> Vec<u8> {
        let mut page = vec![0u8; LOG_PAGE_SIZE];
        page[0] = 1;
        page[2] = number;
        page
    }

    /// A statistic with its supported and valid bits.
    fn statistic(value: u64) -> [u8; 8] {
        (0xC000_0000_0000_0000u64 | value).to_le_bytes()
    }

    /// PG-03: page 00h lists its pages from byte 9 (count at byte 8); another page, a page without a revision and a
    /// count past the bytes read are refused.
    #[test]
    fn the_supported_page_list_is_read_from_page_0() {
        let mut page = ata_page(0);
        page[8] = 4;
        page[9..13].copy_from_slice(&[0x00, 0x01, 0x05, 0x07]);
        let pages = parse_ata_page_list(&page).unwrap();
        for (number, listed) in [
            (0, true),
            (1, true),
            (5, true),
            (7, true),
            (4, false),
            (0xFF, false),
        ] {
            assert_eq!(pages.contains(number), listed, "{number}");
        }
        page[8] = 255;
        page[9..264].fill(0xFF);
        assert!(parse_ata_page_list(&page).unwrap().contains(0xFF));
        assert!(
            parse_ata_page_list(&page[..200]).is_none(),
            "the list runs past the bytes"
        );
        page[2] = 1;
        assert!(parse_ata_page_list(&page).is_none(), "page 01h");
        let mut page = ata_page(0);
        page[0] = 0;
        assert!(parse_ata_page_list(&page).is_none(), "no revision");
        assert!(parse_ata_page_list(&[]).is_none());
    }

    /// PG-03: page 07h gives the Percentage Used Endurance Indicator at offset 08h when supported and valid, kept
    /// as read up to 255.
    #[test]
    fn the_endurance_indicator_is_read_from_page_7() {
        for (value, want) in [
            (37, Some(37)),
            (0, Some(0)),
            (100, Some(100)),
            (255, Some(255)),
        ] {
            let mut page = ata_page(7);
            page[8..16].copy_from_slice(&statistic(value));
            let mut s = AtaStatistics::default();
            parse_ata_solid_state(&page, &mut s);
            assert_eq!(s.percentage_used, want, "{value}");
        }
        let mut page = ata_page(7);
        page[8..16].copy_from_slice(&(0x8000_0000_0000_0000u64 | 37).to_le_bytes());
        let mut s = AtaStatistics::default();
        parse_ata_solid_state(&page, &mut s);
        assert_eq!(s.percentage_used, None, "supported but not valid");
        page[8..16].copy_from_slice(&37u64.to_le_bytes());
        parse_ata_solid_state(&page, &mut s);
        assert_eq!(s.percentage_used, None, "flags clear");
        page[8..16].copy_from_slice(&statistic(0x125));
        parse_ata_solid_state(&page, &mut s);
        assert_eq!(s.percentage_used, Some(0x25), "bits 7:0 only");
    }

    /// A fake drive for [`ata_statistics_with`]: the pages it answers (anything else fails), and the pages asked for.
    fn read_pages(
        answers: Vec<(u8, Result<Vec<u8>>)>,
        asked: &std::cell::RefCell<Vec<u8>>,
    ) -> impl FnMut(u8) -> Result<Vec<u8>> + '_ {
        move |number| {
            asked.borrow_mut().push(number);
            answers
                .iter()
                .find(|(n, _)| *n == number)
                .map(|(_, r)| r.clone())
                .unwrap_or(Err(Error::Unsupported {
                    api: "IOCTL_STORAGE_QUERY_PROPERTY",
                    what: "a page the test drive lacks",
                }))
        }
    }

    /// Pages 01h, 05h and 07h with one statistic each: 9 000 power-on hours, 38 degrees, 12 % used.
    fn statistics_pages() -> [(u8, Vec<u8>); 3] {
        let mut general = ata_page(1);
        general[0x10..0x18].copy_from_slice(&statistic(9_000));
        let mut temperature = ata_page(5);
        temperature[0x08..0x10].copy_from_slice(&statistic(38));
        let mut solid = ata_page(7);
        solid[0x08..0x10].copy_from_slice(&statistic(12));
        [(1, general), (5, temperature), (7, solid)]
    }

    /// PG-03: page 00h decides which of pages 01h, 05h and 07h are read; each is read on its own, so a page the drive
    /// refuses or answers with another header costs only its own values; without page 00h all three are asked for;
    /// with no page read the first failure is the error.
    #[test]
    fn each_statistics_page_is_read_on_its_own() {
        let [(_, general), (_, temperature), (_, solid)] = statistics_pages();
        let mut list = ata_page(0);
        list[8] = 3;
        list[9..12].copy_from_slice(&[0x00, 0x01, 0x05]);
        // An HDD: page 00h lists 01h and 05h, so page 07h is never asked for.
        let asked = std::cell::RefCell::new(Vec::new());
        let s = ata_statistics_with(read_pages(
            vec![
                (0, Ok(list.clone())),
                (1, Ok(general.clone())),
                (5, Ok(temperature.clone())),
            ],
            &asked,
        ))
        .unwrap();
        assert_eq!(*asked.borrow(), [0, 1, 5]);
        assert_eq!(
            (s.power_on_hours, s.current_celsius, s.percentage_used),
            (Some(9_000), Some(38), None)
        );
        assert!(s.listed.is_some_and(|l| l.contains(5) && !l.contains(7)));
        // Page 05h refused: page 01h's values stay.
        let asked = std::cell::RefCell::new(Vec::new());
        let s = ata_statistics_with(read_pages(
            vec![(0, Ok(list.clone())), (1, Ok(general.clone()))],
            &asked,
        ))
        .unwrap();
        assert_eq!((s.power_on_hours, s.current_celsius), (Some(9_000), None));
        // Page 01h answered with page 05h's header: refused alone.
        let asked = std::cell::RefCell::new(Vec::new());
        let s = ata_statistics_with(read_pages(
            vec![
                (0, Ok(list)),
                (1, Ok(temperature.clone())),
                (5, Ok(temperature.clone())),
            ],
            &asked,
        ))
        .unwrap();
        assert_eq!((s.power_on_hours, s.current_celsius), (None, Some(38)));
        // No page 00h: all three asked for; an SSD answers page 07h.
        let asked = std::cell::RefCell::new(Vec::new());
        let s = ata_statistics_with(read_pages(
            vec![(1, Ok(general)), (5, Ok(temperature)), (7, Ok(solid))],
            &asked,
        ))
        .unwrap();
        assert_eq!(*asked.borrow(), [0, 1, 5, 7]);
        assert_eq!(s.listed, None);
        assert_eq!(s.percentage_used, Some(12));
        // Nothing answered: the first failure.
        let asked = std::cell::RefCell::new(Vec::new());
        assert!(ata_statistics_with(read_pages(vec![], &asked)).is_err());
        assert_eq!(*asked.borrow(), [0, 1, 5, 7]);
        // Page 00h lists none of them: nothing more is read, and the drive has no statistics Perfy reads.
        let mut none = ata_page(0);
        none[8] = 1;
        let asked = std::cell::RefCell::new(Vec::new());
        let s = ata_statistics_with(read_pages(vec![(0, Ok(none))], &asked)).unwrap();
        assert_eq!(*asked.borrow(), [0]);
        assert_eq!(
            s,
            AtaStatistics {
                listed: s.listed,
                ..AtaStatistics::default()
            }
        );
    }

    /// Random pages for the ATA campaigns: page 00h lists random pages, every page is random bytes behind a header
    /// that is right or wrong.
    fn ata_properties(rng: &mut perfy_testkit::Rng) -> std::result::Result<(), String> {
        let mut pages = Vec::new();
        for number in [0u8, 1, 5, 7] {
            if rng.chance(0.2) {
                continue;
            }
            let len = rng.below(600) as usize;
            let mut page = rng.bytes(len);
            if page.len() > 2 && rng.chance(0.7) {
                page[0] = 1;
                page[2] = number;
            }
            pages.push((number, Ok(page)));
        }
        let asked = std::cell::RefCell::new(Vec::new());
        let result = ata_statistics_with(read_pages(pages, &asked));
        if asked.borrow().len() > 4 {
            return Err(format!("{} page reads", asked.borrow().len()));
        }
        if asked.borrow().first() != Some(&0) {
            return Err("page 00h was not asked first".to_owned());
        }
        if let Ok(s) = result
            && let Some(listed) = s.listed
            && asked.borrow().iter().skip(1).any(|&n| !listed.contains(n))
        {
            return Err(format!(
                "a page that page 00h does not list was read: {:?}",
                asked.borrow()
            ));
        }
        Ok(())
    }

    #[test]
    fn ata_statistics_survive_arbitrary_pages() {
        check("storage-ata-pages-arbitrary", 3000, |rng, _| {
            ata_properties(rng)
        });
    }

    /// PG-03: the page list parser's arbitrary-input campaign (10^6 cases).
    #[test]
    fn slow_ata_page_list_campaign() {
        check("storage-ata-page-list", 1_000_000, |rng, _| {
            let len = rng.below(600) as usize;
            let mut page = rng.bytes(len);
            if page.len() > 2 && rng.chance(0.5) {
                page[0] = 1;
                page[2] = 0;
            }
            let _ = parse_ata_page_list(&page);
            Ok(())
        });
    }

    /// PG-03: the solid-state page parser's arbitrary-input campaign (10^6 cases).
    #[test]
    fn slow_ata_solid_state_campaign() {
        check("storage-ata-solid-state", 1_000_000, |rng, _| {
            let len = rng.below(600) as usize;
            let page = rng.bytes(len);
            let mut s = AtaStatistics::default();
            parse_ata_solid_state(&page, &mut s);
            Ok(())
        });
    }

    /// PG-03: the whole statistics read over random pages (10^6 cases): at most four page reads, no panic.
    #[test]
    fn slow_ata_statistics_campaign() {
        check("storage-ata-statistics", 1_000_000, |rng, _| {
            ata_properties(rng)
        });
    }

    /// A hex dump of a raw page under `tests/fixtures/storage` (written by [`hw_capture_the_raw_health_pages`]).
    fn captured(name: &str) -> Vec<u8> {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures/storage")
            .join(name);
        perfy_testkit::golden::from_hex_dump(&std::fs::read_to_string(path).unwrap())
    }

    fn storage_golden(name: &str) -> std::path::PathBuf {
        std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/golden")
            .join(name)
    }

    /// M2, parsers on captures: the NVMe health page of this machine's system drive, read 2026-11-08 (the page holds
    /// no identifier: counters, temperatures and flags only), decodes to the values in its golden.
    #[test]
    fn a_captured_nvme_health_page_decodes() {
        let page = captured("nvme-health.hex");
        assert_eq!(page.len(), LOG_PAGE_SIZE);
        let h = parse_nvme_health(&page).unwrap();
        perfy_testkit::golden::assert_text(
            &storage_golden("storage-nvme-health.txt"),
            &format!("{h:#?}\n"),
        );
    }

    /// M2, parsers on captures: the ATA Device Statistics pages 00h, 01h and 05h of this machine's hard disk, read
    /// 2026-11-08 (no identifier), go through the same page walk as a live read; the drive lists no page 07h.
    #[test]
    fn captured_ata_statistics_pages_decode() {
        let s = ata_statistics_with(|number| match number {
            ATA_PAGE_LIST => Ok(captured("ata-stats-00.hex")),
            ATA_PAGE_GENERAL => Ok(captured("ata-stats-01.hex")),
            ATA_PAGE_TEMPERATURE => Ok(captured("ata-stats-05.hex")),
            _ => Err(MALFORMED),
        })
        .unwrap();
        perfy_testkit::golden::assert_text(
            &storage_golden("storage-ata-statistics.txt"),
            &format!("{s:#?}\n"),
        );
    }

    /// This machine (read-only, not elevated): reads the raw NVMe health page and the ATA Device Statistics pages of
    /// each internal drive; with `PERFY_CAPTURE_DIR` set, writes each as a hex dump there, the source of the
    /// fixtures above. A drive reported powered off is not woken.
    #[test]
    fn hw_capture_the_raw_health_pages() {
        let dir = std::env::var_os("PERFY_CAPTURE_DIR").map(std::path::PathBuf::from);
        let mut read = 0;
        for n in 0..64 {
            let Ok(disk) = Disk::open(n) else {
                continue;
            };
            let bus = disk.device_descriptor().unwrap().bus().to_owned();
            let mut pages = Vec::new();
            if bus == "nvme" {
                let query =
                    protocol_query(ProtocolTypeNvme, NVMeDataTypeLogPage, NVME_LOG_HEALTH, 0);
                pages.push((
                    format!("disk{n}-nvme-health"),
                    disk.log_page(query).unwrap(),
                ));
            } else if matches!(bus.as_str(), "sata" | "ata") && disk.powered_on() != Ok(false) {
                for p in [
                    ATA_PAGE_LIST,
                    ATA_PAGE_GENERAL,
                    ATA_PAGE_TEMPERATURE,
                    ATA_PAGE_SOLID_STATE,
                ] {
                    let query = protocol_query(
                        ProtocolTypeAta,
                        AtaDataTypeLogPage,
                        ATA_LOG_DEVICE_STATISTICS,
                        u32::from(p),
                    );
                    if let Ok(page) = disk.log_page(query) {
                        pages.push((format!("disk{n}-ata-stats-{p:02x}"), page));
                    }
                }
            }
            for (name, page) in pages {
                assert_eq!(page.len(), LOG_PAGE_SIZE, "{name}");
                read += 1;
                if let Some(d) = &dir {
                    std::fs::create_dir_all(d).unwrap();
                    let text = perfy_testkit::golden::hex_dump(&page);
                    std::fs::write(d.join(format!("{name}.hex")), text).unwrap();
                }
            }
        }
        assert!(read > 0, "no internal drive answered a health log read");
    }

    /// This machine's profile (`tests/machines/profile.rs`, read at run time); this crate reads only its disk buses.
    #[path = "../../../../../tests/machines/profile.rs"]
    mod machine_profile;

    /// The `bus` of each `[[disk]]` of this machine's profile, in order.
    fn profile_buses() -> Vec<String> {
        machine_profile::this_machine()
            .tables("disk")
            .filter_map(|t| t.get("bus"))
            .map(str::to_owned)
            .collect()
    }

    /// PG-03 on this machine (read-only, not elevated): the fixed drives' bus names are the profile's (`nvme`,
    /// `sata`; a USB drive may come and go); every SATA or ATA drive answers the statistics with values in their
    /// physical ranges, and one with a seek penalty (the profile's HDD) lists no page 07h and has no endurance
    /// value.
    #[test]
    fn hw_this_machines_drives_have_their_buses_and_statistics() {
        let mut buses = Vec::new();
        for n in 0..64 {
            let Ok(disk) = Disk::open(n) else {
                continue;
            };
            let d = disk.device_descriptor().unwrap();
            if d.bus() == "usb" {
                continue;
            }
            buses.push(d.bus().to_owned());
            if !matches!(d.bus(), "sata" | "ata") || disk.powered_on() == Ok(false) {
                continue;
            }
            let s = disk.ata_statistics().unwrap();
            let hours = s.power_on_hours.unwrap();
            assert!((1..200_000).contains(&hours), "disk {n}: {hours} h");
            let celsius = s.current_celsius.unwrap();
            assert!((1..=70).contains(&celsius), "disk {n}: {celsius} degrees");
            if disk.seek_penalty().unwrap() {
                assert!(
                    s.listed.is_some_and(|l| !l.contains(ATA_PAGE_SOLID_STATE)),
                    "disk {n}: {s:?}"
                );
                assert_eq!(s.percentage_used, None, "disk {n}");
            }
        }
        let mut expected = profile_buses();
        buses.sort();
        expected.sort();
        assert_eq!(buses, expected);
    }

    #[test]
    fn os_first_disk_answers_basic_queries_without_privileges() {
        let disk = (0..16)
            .find_map(|i| Disk::open(i).ok())
            .expect("a physical drive");
        let n = disk.device_number().unwrap();
        assert_eq!(n.number, disk.index);
        let d = disk.device_descriptor().unwrap();
        assert!(!d.product.is_empty());
        assert!(disk.seek_penalty().is_ok());
    }

    /// Every physical drive has a device instance key, and the keys differ (they identify disks without a
    /// serial number).
    #[test]
    fn os_every_disk_has_a_distinct_instance_key() {
        let keys: Vec<String> = (0..16)
            .filter_map(|i| Disk::open(i).ok())
            .map(|d| d.instance_key().unwrap().expect("an instance key"))
            .collect();
        assert!(!keys.is_empty());
        let distinct: std::collections::HashSet<_> = keys.iter().collect();
        assert_eq!(distinct.len(), keys.len());
    }
}
