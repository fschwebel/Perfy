//! Energy Meter Interface (EMI): the RAPL package and core energy counters that AmdPPM exposes as
//! `GUID_DEVICE_ENERGY_METER` interfaces (docs/design/sensors.md section 3.3).
//!
//! Each interface is opened with `GENERIC_READ` (the device DACL grants Everyone read). Version 2
//! metadata lists the channels; a measurement returns one (AbsoluteEnergy in pWh, AbsoluteTime in
//! 100 ns) pair per channel.

#![deny(
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    clippy::unwrap_used
)]

use crate::bytes::{AlignedBuf, i32_at, u16_at, u32_at, u64_at, utf16_at, utf16z_at};
use crate::device::{self, ControlCode};
use crate::error::{Error, Result};
use std::os::windows::io::OwnedHandle;
use windows_sys::Win32::System::Power::{
    EMI_METADATA_SIZE, EMI_VERSION, EMI_VERSION_V1, EMI_VERSION_V2, GUID_DEVICE_ENERGY_METER,
};

/// Largest metadata accepted.
const MAX_METADATA: usize = 64 << 10;
/// Offset of `Channels` in `EMI_METADATA_V2`: HardwareOEM[16] + HardwareModel[16] (UTF-16),
/// HardwareRevision, ChannelCount.
const V2_CHANNELS_AT: usize = 68;
/// Offset of `ChannelName` in `EMI_CHANNEL_V2` (MeasurementUnit, ChannelNameSize).
const V2_NAME_AT: usize = 6;
/// Offset of `MeteredHardwareName` in `EMI_METADATA_V1`.
const V1_NAME_AT: usize = 72;
/// `EMI_VERSION` size (one USHORT).
const VERSION_SIZE: usize = 2;
/// `EMI_METADATA_SIZE` size (one ULONG).
const METADATA_SIZE_SIZE: usize = 4;
const _: () = assert!(size_of::<EMI_VERSION>() == VERSION_SIZE);
const _: () = assert!(size_of::<EMI_METADATA_SIZE>() == METADATA_SIZE_SIZE);
/// `EMI_CHANNEL_MEASUREMENT_DATA` size.
pub const MEASUREMENT_SIZE: usize = 16;

/// One channel of a meter, for example `RAPL_Package0_PKG` or `RAPL_Package0_Core3_CORE`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Channel {
    pub name: String,
    /// `EMI_MEASUREMENT_UNIT`: 0 = picowatt-hours.
    pub unit: i32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Metadata {
    pub oem: String,
    pub model: String,
    pub revision: u16,
    pub channels: Vec<Channel>,
}

/// One channel reading.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Measurement {
    /// Cumulative energy in picowatt-hours.
    pub energy_pwh: u64,
    /// Time of the reading in 100 ns units.
    pub time_100ns: u64,
}

impl Measurement {
    pub fn joules(&self) -> f64 {
        self.energy_pwh as f64 * 3.6e-9
    }
}

/// Average power in watts between two readings of the same channel; `None` on a counter reset or
/// when no time elapsed.
pub fn power_watts(a: Measurement, b: Measurement) -> Option<f64> {
    let de = b.energy_pwh.checked_sub(a.energy_pwh)?;
    let dt = b.time_100ns.checked_sub(a.time_100ns)?;
    if dt == 0 {
        return None;
    }
    // pWh -> J is 3.6e-9; 100 ns -> s is 1e-7.
    Some(de as f64 * 3.6e-9 / (dt as f64 * 1e-7))
}

const BAD_META: Error = Error::Malformed {
    api: "IOCTL_EMI_GET_METADATA",
    what: "metadata out of bounds",
};

pub fn parse_metadata_v2(b: &[u8]) -> Result<Metadata> {
    let oem = utf16z_at(b, 0, 16).ok_or(BAD_META)?;
    let model = utf16z_at(b, 32, 16).ok_or(BAD_META)?;
    let revision = u16_at(b, 64).ok_or(BAD_META)?;
    let count = u16_at(b, 66).ok_or(BAD_META)? as usize;
    let mut channels = Vec::with_capacity(count.min(64));
    let mut at = V2_CHANNELS_AT;
    for _ in 0..count {
        let unit = i32_at(b, at).ok_or(BAD_META)?;
        let name_size = u16_at(b, at.checked_add(4).ok_or(BAD_META)?).ok_or(BAD_META)? as usize;
        let name_at = at.checked_add(V2_NAME_AT).ok_or(BAD_META)?;
        let raw = utf16_at(b, name_at, name_size & !1).ok_or(BAD_META)?;
        let name = raw.trim_end_matches('\0').to_owned();
        channels.push(Channel { name, unit });
        at = name_at.checked_add(name_size).ok_or(BAD_META)?;
    }
    Ok(Metadata {
        oem,
        model,
        revision,
        channels,
    })
}

/// Version 1 metadata describes a single channel.
pub fn parse_metadata_v1(b: &[u8]) -> Result<Metadata> {
    let unit = i32_at(b, 0).ok_or(BAD_META)?;
    let oem = utf16z_at(b, 4, 16).ok_or(BAD_META)?;
    let model = utf16z_at(b, 36, 16).ok_or(BAD_META)?;
    let revision = u16_at(b, 68).ok_or(BAD_META)?;
    let name_size = u16_at(b, 70).ok_or(BAD_META)? as usize;
    let name = utf16_at(b, V1_NAME_AT, name_size & !1)
        .ok_or(BAD_META)?
        .trim_end_matches('\0')
        .to_owned();
    Ok(Metadata {
        oem,
        model,
        revision,
        channels: vec![Channel { name, unit }],
    })
}

pub fn parse_measurements(b: &[u8], channels: usize) -> Result<Vec<Measurement>> {
    (0..channels)
        .map(|i| {
            let at = i.checked_mul(MEASUREMENT_SIZE)?;
            Some(Measurement {
                energy_pwh: u64_at(b, at)?,
                time_100ns: u64_at(b, at.checked_add(8)?)?,
            })
        })
        .collect::<Option<Vec<_>>>()
        .ok_or(Error::Malformed {
            api: "IOCTL_EMI_GET_MEASUREMENT",
            what: "fewer readings than channels",
        })
}

/// An open energy meter.
pub struct Meter {
    handle: OwnedHandle,
    pub version: u16,
    pub metadata: Metadata,
}

impl Meter {
    /// Opens the interface `path` (NUL-terminated UTF-16) and reads its version and metadata.
    pub fn open(path: &[u16]) -> Result<Self> {
        let handle = device::open(path, device::Access::Read)?;
        let mut buf = AlignedBuf::zeroed(8);
        // BC-2939 (item 225): each reply asked with its own size (`EMI_VERSION` 2 bytes, `EMI_METADATA_SIZE` 4,
        // the metadata its stated size, the measurements 16 bytes per channel), never the buffer's whole words.
        device::ioctl(
            &handle,
            ControlCode::EmiGetVersion,
            &[],
            &mut buf,
            VERSION_SIZE,
        )?;
        let version = u16_at(buf.bytes(), 0).ok_or(Error::Malformed {
            api: "IOCTL_EMI_GET_VERSION",
            what: "short reply",
        })?;
        device::ioctl(
            &handle,
            ControlCode::EmiGetMetadataSize,
            &[],
            &mut buf,
            METADATA_SIZE_SIZE,
        )?;
        let size = u32_at(buf.bytes(), 0).ok_or(Error::Malformed {
            api: "IOCTL_EMI_GET_METADATA_SIZE",
            what: "short reply",
        })? as usize;
        if size > MAX_METADATA {
            return Err(Error::TooLarge {
                api: "IOCTL_EMI_GET_METADATA",
                needed: size,
            });
        }
        let mut meta = AlignedBuf::zeroed(size.max(8));
        device::ioctl(&handle, ControlCode::EmiGetMetadata, &[], &mut meta, size)?;
        let metadata = match u32::from(version) {
            EMI_VERSION_V2 => parse_metadata_v2(meta.bytes())?,
            EMI_VERSION_V1 => parse_metadata_v1(meta.bytes())?,
            _ => {
                return Err(Error::Unsupported {
                    api: "IOCTL_EMI_GET_VERSION",
                    what: "EMI version",
                });
            }
        };
        Ok(Self {
            handle,
            version,
            metadata,
        })
    }

    /// One reading per channel, in metadata order.
    pub fn measure(&self) -> Result<Vec<Measurement>> {
        let n = self.metadata.channels.len();
        let len = n.saturating_mul(MEASUREMENT_SIZE).max(MEASUREMENT_SIZE);
        let mut buf = AlignedBuf::zeroed(len);
        device::ioctl(
            &self.handle,
            ControlCode::EmiGetMeasurement,
            &[],
            &mut buf,
            len,
        )?;
        parse_measurements(buf.bytes(), n)
    }
}

/// Paths of every energy-meter interface.
pub fn meter_paths() -> Result<Vec<Vec<u16>>> {
    device::interface_paths(&GUID_DEVICE_ENERGY_METER)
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

    fn wide(s: &str) -> Vec<u8> {
        s.encode_utf16().flat_map(u16::to_le_bytes).collect()
    }

    fn v2(channels: &[&str]) -> Vec<u8> {
        let mut b = vec![0u8; V2_CHANNELS_AT];
        b[..6].copy_from_slice(&wide("AMD"));
        b[66..68].copy_from_slice(&(channels.len() as u16).to_le_bytes());
        for name in channels {
            let mut n = wide(name);
            n.extend([0, 0]);
            b.extend(0i32.to_le_bytes());
            b.extend((n.len() as u16).to_le_bytes());
            b.extend(n);
        }
        b
    }

    #[test]
    fn v2_channels_are_chained_by_name_size() {
        let m = parse_metadata_v2(&v2(&["RAPL_Package0_PKG", "RAPL_Package0_Core0_CORE"])).unwrap();
        assert_eq!(m.oem, "AMD");
        assert_eq!(m.channels.len(), 2);
        assert_eq!(m.channels[1].name, "RAPL_Package0_Core0_CORE");
    }

    #[test]
    fn v2_with_too_many_channels_is_rejected() {
        let mut b = v2(&["A"]);
        b[66] = 2;
        assert!(parse_metadata_v2(&b).is_err());
    }

    #[test]
    fn power_is_energy_over_time_and_resets_give_none() {
        // 1 Wh = 1e12 pWh over 1 h (3.6e10 * 100 ns) is 1 W.
        let a = Measurement {
            energy_pwh: 0,
            time_100ns: 0,
        };
        let b = Measurement {
            energy_pwh: 1_000_000_000_000,
            time_100ns: 36_000_000_000,
        };
        assert!((power_watts(a, b).unwrap() - 1.0).abs() < 1e-9);
        assert_eq!(power_watts(b, a), None);
        assert!((b.joules() - 3600.0).abs() < 1e-6);
    }

    #[test]
    fn measurements_need_one_pair_per_channel() {
        let mut b = Vec::new();
        b.extend(5u64.to_le_bytes());
        b.extend(7u64.to_le_bytes());
        assert_eq!(parse_measurements(&b, 1).unwrap()[0].time_100ns, 7);
        assert!(parse_measurements(&b, 2).is_err());
    }

    #[test]
    fn metadata_survives_arbitrary_bytes() {
        check("emi-metadata-arbitrary", 3000, |rng, _| {
            let n = rng.below(400) as usize;
            let b = rng.bytes(n);
            let _ = parse_metadata_v2(&b);
            let _ = parse_metadata_v1(&b);
            Ok(())
        });
    }

    #[test]
    fn slow_emi_metadata_campaign() {
        check("emi-metadata-campaign", 1_000_000, |rng, _| {
            let mut b = v2(&["RAPL_Package0_PKG", "X"]);
            let at = rng.below(b.len() as u64) as usize;
            b[at] = rng.below(256) as u8;
            let _ = parse_metadata_v2(&b);
            Ok(())
        });
    }

    /// This machine (Ryzen 9 9950X3D): 16 meters, the package channel on one of them.
    #[test]
    fn hw_emi_package_channel_is_readable() {
        let meters: Vec<Meter> = meter_paths()
            .unwrap()
            .iter()
            .map(|p| Meter::open(p).unwrap())
            .collect();
        assert_eq!(meters.len(), 16);
        let pkg = meters
            .iter()
            .find(|m| {
                m.metadata
                    .channels
                    .iter()
                    .any(|c| c.name == "RAPL_Package0_PKG")
            })
            .expect("package channel");
        assert_eq!(pkg.measure().unwrap().len(), pkg.metadata.channels.len());
    }

    #[test]
    fn os_meter_enumeration_does_not_fail() {
        // Not every PC has energy meters; the enumeration itself must succeed.
        let paths = meter_paths().unwrap();
        assert!(paths.iter().all(|p| p.last() == Some(&0)));
    }
}
