//! Battery state and power capabilities from the power manager (`CallNtPowerInformation` levels
//! `SystemBatteryState` and `SystemPowerCapabilities`), and the static information of each battery from the
//! battery class driver (`IOCTL_BATTERY_QUERY_TAG` and `IOCTL_BATTERY_QUERY_INFORMATION` on the
//! `GUID_DEVICE_BATTERY` interfaces) (LAP-01; the AC line, charge percent and Energy saver come from
//! [`crate::power::system_status`]).
//!
//! Every OS buffer is decoded from bytes with the bounded readers of [`crate::bytes`] (conventions.md section
//! 2.4). windows-sys declares the BOOLEAN fields of `SYSTEM_BATTERY_STATE` and `SYSTEM_POWER_CAPABILITIES` as Rust
//! `bool`, so one of those structures filled by Windows with any byte other than 0 or 1 would be undefined
//! behaviour: the windows-sys types serve here only for the layout assertions below, and a BOOLEAN byte other than
//! 0 or 1 is refused (`Error::Malformed`).
//!
//! Read-only (DEC-107; docs/design/security-architecture.md section 7): battery handles are opened with
//! `GENERIC_READ` ([`device::Access::Read`]); the tag query waits 0 ms (a wait of -1 would wait for a battery
//! forever); a request names one of the three levels of the private `Level` type only: `BatteryInformation`,
//! `BatteryDeviceName` and `BatteryManufactureName`. The unique ID, the serial number and the manufacture date are
//! never asked for (AGENTS.md section 8), and `IOCTL_BATTERY_SET_INFORMATION` is not in the device allow-list.
//!
//! Sentinels (DEC-125): the accessors return `None` for the documented "unknown" values (`BATTERY_UNKNOWN_CAPACITY`,
//! `BATTERY_UNKNOWN_RATE`, `BATTERY_UNKNOWN_TIME`), for a capacity of 0 (*inferred*: drivers report 0 when the
//! firmware gives no value) and for a cycle count of 0 (documented: "If the battery does not support a cycle
//! counter, this member is zero", `BATTERY_INFORMATION`; N4-W2C-11); every other value is returned as read, so
//! implausible values reach the caller's range checks.

#![deny(
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    clippy::unwrap_used
)]

use crate::bytes::{AlignedBuf, slice_at, u8_at, u32_at, utf16z_at};
use crate::device::{self, ControlCode};
use crate::error::{CodeKind, Error, Result};
use std::os::windows::io::OwnedHandle;
use windows_sys::Win32::Foundation::{
    ERROR_INSUFFICIENT_BUFFER, ERROR_INVALID_FUNCTION, ERROR_INVALID_PARAMETER,
    ERROR_INVALID_USER_BUFFER, ERROR_NO_SUCH_DEVICE, ERROR_NOT_SUPPORTED,
};
use windows_sys::Win32::System::Power::{
    BATTERY_CAPACITY_RELATIVE, BATTERY_INFORMATION, BATTERY_IS_SHORT_TERM, BATTERY_SYSTEM_BATTERY,
    BATTERY_TAG_INVALID, BATTERY_UNKNOWN_CAPACITY, BATTERY_UNKNOWN_RATE, BATTERY_UNKNOWN_TIME,
    CallNtPowerInformation, GUID_DEVICE_BATTERY, POWER_INFORMATION_LEVEL, SYSTEM_BATTERY_STATE,
    SYSTEM_POWER_CAPABILITIES, SystemBatteryState, SystemPowerCapabilities,
};

/// Size of `SYSTEM_BATTERY_STATE` (winnt.h; measured 32 bytes, laptop.md section 3).
pub const STATE_SIZE: usize = 32;
/// Size of `SYSTEM_POWER_CAPABILITIES` (winnt.h; measured: a 75-byte buffer gives STATUS_BUFFER_TOO_SMALL).
pub const CAPABILITIES_SIZE: usize = 76;
/// Size of `BATTERY_INFORMATION` (poclass.h).
pub const INFORMATION_SIZE: usize = 36;
/// Size of the `IOCTL_BATTERY_QUERY_TAG` input (the wait, a ULONG in ms) and of its reply (the tag, a ULONG).
pub const TAG_SIZE: usize = 4;
const _: () = assert!(TAG_SIZE == size_of::<u32>());
/// Longest battery string read (`MAX_BATTERY_STRING_SIZE`, poclass.h), in UTF-16 code units.
pub const NAME_UNITS: usize = 128;

// The decoders below read these offsets; the windows-sys declarations (Microsoft's metadata) are the reference.
const _: () = assert!(size_of::<SYSTEM_BATTERY_STATE>() == STATE_SIZE);
const _: () = assert!(size_of::<SYSTEM_POWER_CAPABILITIES>() == CAPABILITIES_SIZE);
const _: () = assert!(size_of::<BATTERY_INFORMATION>() == INFORMATION_SIZE);
const _: () = assert!(core::mem::offset_of!(SYSTEM_BATTERY_STATE, AcOnLine) == 0);
const _: () = assert!(core::mem::offset_of!(SYSTEM_BATTERY_STATE, BatteryPresent) == 1);
const _: () = assert!(core::mem::offset_of!(SYSTEM_BATTERY_STATE, Charging) == 2);
const _: () = assert!(core::mem::offset_of!(SYSTEM_BATTERY_STATE, Discharging) == 3);
const _: () = assert!(core::mem::offset_of!(SYSTEM_BATTERY_STATE, MaxCapacity) == 8);
const _: () = assert!(core::mem::offset_of!(SYSTEM_BATTERY_STATE, RemainingCapacity) == 12);
const _: () = assert!(core::mem::offset_of!(SYSTEM_BATTERY_STATE, Rate) == 16);
const _: () = assert!(core::mem::offset_of!(SYSTEM_BATTERY_STATE, EstimatedTime) == 20);
const _: () = assert!(core::mem::offset_of!(SYSTEM_POWER_CAPABILITIES, LidPresent) == 2);
const _: () = assert!(core::mem::offset_of!(SYSTEM_POWER_CAPABILITIES, SystemS3) == 5);
const _: () = assert!(core::mem::offset_of!(SYSTEM_POWER_CAPABILITIES, UpsPresent) == 12);
const _: () = assert!(core::mem::offset_of!(SYSTEM_POWER_CAPABILITIES, AoAc) == 20);
const _: () =
    assert!(core::mem::offset_of!(SYSTEM_POWER_CAPABILITIES, SystemBatteriesPresent) == 30);
const _: () =
    assert!(core::mem::offset_of!(SYSTEM_POWER_CAPABILITIES, BatteriesAreShortTerm) == 31);
const _: () = assert!(core::mem::offset_of!(BATTERY_INFORMATION, Capabilities) == 0);
const _: () = assert!(core::mem::offset_of!(BATTERY_INFORMATION, Technology) == 4);
const _: () = assert!(core::mem::offset_of!(BATTERY_INFORMATION, Chemistry) == 8);
const _: () = assert!(core::mem::offset_of!(BATTERY_INFORMATION, DesignedCapacity) == 12);
const _: () = assert!(core::mem::offset_of!(BATTERY_INFORMATION, FullChargedCapacity) == 16);
const _: () = assert!(core::mem::offset_of!(BATTERY_INFORMATION, CycleCount) == 32);

/// A BOOLEAN byte: 0 or 1, anything else refused (conventions.md section 2.4).
fn boolean(b: &[u8], off: usize, api: &'static str) -> Result<bool> {
    match u8_at(b, off) {
        Some(0) => Ok(false),
        Some(1) => Ok(true),
        Some(_) => Err(Error::Malformed {
            api,
            what: "a BOOLEAN byte other than 0 or 1",
        }),
        None => Err(Error::Malformed {
            api,
            what: "short buffer",
        }),
    }
}

/// A buffer of exactly `size` bytes (a structure the API writes whole; anything else is another layout).
fn exact(b: &[u8], size: usize, api: &'static str) -> Result<()> {
    if b.len() == size {
        Ok(())
    } else {
        Err(Error::Malformed {
            api,
            what: "the buffer is not the documented size",
        })
    }
}

fn dword(b: &[u8], off: usize, api: &'static str) -> Result<u32> {
    u32_at(b, off).ok_or(Error::Malformed {
        api,
        what: "short buffer",
    })
}

/// A capacity without its sentinels: 0 and `BATTERY_UNKNOWN_CAPACITY` give `None`.
fn capacity(v: u32) -> Option<u32> {
    (v != 0 && v != BATTERY_UNKNOWN_CAPACITY).then_some(v)
}

const STATE_API: &str = "CallNtPowerInformation(SystemBatteryState)";
const CAPABILITIES_API: &str = "CallNtPowerInformation(SystemPowerCapabilities)";
const INFORMATION_API: &str = "IOCTL_BATTERY_QUERY_INFORMATION(BatteryInformation)";

/// The composite state of the system batteries (`SYSTEM_BATTERY_STATE`), as the power manager reports it. Raw
/// fields; the accessors apply the sentinels and the sign rule.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BatteryState {
    /// `AcOnLine`: the PC runs on AC power.
    pub ac_on_line: bool,
    /// `BatteryPresent`: at least one system battery.
    pub present: bool,
    pub charging: bool,
    pub discharging: bool,
    /// `MaxCapacity` in mWh (which capacity it holds is unverified, laptop.md R3).
    pub max_capacity: u32,
    /// `RemainingCapacity`: no documented unit, mWh assumed (N4-W2C-05; a battery in relative units would give
    /// relative numbers here, *unverified*).
    pub remaining: u32,
    /// `Rate` in mW, as written: the documentation says to read the DWORD as a signed LONG.
    pub rate: u32,
    /// `EstimatedTime` in seconds.
    pub estimated_time: u32,
}

impl BatteryState {
    /// Remaining energy in mWh; `None` for 0 and `BATTERY_UNKNOWN_CAPACITY`.
    pub fn remaining_mwh(&self) -> Option<u32> {
        capacity(self.remaining)
    }

    /// `MaxCapacity` in mWh; `None` for 0 and `BATTERY_UNKNOWN_CAPACITY`.
    pub fn max_mwh(&self) -> Option<u32> {
        capacity(self.max_capacity)
    }

    /// Charge (+) or discharge (-) power in mW; `None` for `BATTERY_UNKNOWN_RATE`. Some batteries report only
    /// discharge rates (documented), so the sign follows the flags: charging gives +|rate|, discharging without
    /// charging gives -|rate|, neither gives the value as read (usually 0).
    pub fn rate_mw(&self) -> Option<i32> {
        if self.rate == BATTERY_UNKNOWN_RATE {
            return None;
        }
        let raw = self.rate.cast_signed();
        // `raw` is not i32::MIN (that is BATTERY_UNKNOWN_RATE), so its magnitude and the negation fit.
        let magnitude = raw.checked_abs()?;
        match (self.charging, self.discharging) {
            (true, _) => Some(magnitude),
            (false, true) => magnitude.checked_neg(),
            (false, false) => Some(raw),
        }
    }

    /// Estimated time left in seconds; `None` for `BATTERY_UNKNOWN_TIME`.
    pub fn estimated_s(&self) -> Option<u32> {
        (self.estimated_time != BATTERY_UNKNOWN_TIME).then_some(self.estimated_time)
    }
}

/// Decodes a `SYSTEM_BATTERY_STATE` buffer: exactly [`STATE_SIZE`] bytes; the four BOOLEAN flags 0 or 1.
pub fn parse_battery_state(b: &[u8]) -> Result<BatteryState> {
    exact(b, STATE_SIZE, STATE_API)?;
    Ok(BatteryState {
        ac_on_line: boolean(b, 0, STATE_API)?,
        present: boolean(b, 1, STATE_API)?,
        charging: boolean(b, 2, STATE_API)?,
        discharging: boolean(b, 3, STATE_API)?,
        max_capacity: dword(b, 8, STATE_API)?,
        remaining: dword(b, 12, STATE_API)?,
        rate: dword(b, 16, STATE_API)?,
        estimated_time: dword(b, 20, STATE_API)?,
    })
}

/// One `CallNtPowerInformation` query without input, into a buffer of exactly `size` bytes (the API reports no
/// written length; it writes the whole structure or fails).
fn power_information(
    level: POWER_INFORMATION_LEVEL,
    api: &'static str,
    size: usize,
) -> Result<AlignedBuf> {
    let mut buf = AlignedBuf::zeroed(size);
    let len = u32::try_from(size).map_err(|_| Error::TooLarge { api, needed: size })?;
    // SAFETY: no input buffer is passed (null, length 0); the output buffer is writable for `len` bytes (its
    // capacity is `size` rounded up to 8) and outlives this synchronous call.
    let status =
        unsafe { CallNtPowerInformation(level, std::ptr::null(), 0, buf.as_mut_ptr(), len) };
    if status != 0 {
        return Err(Error::nt(api, status));
    }
    buf.set_len(size);
    Ok(buf)
}

/// The composite battery state of the power manager (`SystemBatteryState`; no privilege documented).
pub fn battery_state() -> Result<BatteryState> {
    parse_battery_state(power_information(SystemBatteryState, STATE_API, STATE_SIZE)?.bytes())
}

/// What the power manager says about the platform (`SYSTEM_POWER_CAPABILITIES`, the fields Perfy reads).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Capabilities {
    /// `LidPresent`.
    pub lid: bool,
    /// `SystemS3`: sleep in S3.
    pub s3: bool,
    /// `AoAc`: Modern Standby (S0 low-power idle).
    pub modern_standby: bool,
    /// `SystemBatteriesPresent`.
    pub batteries_present: bool,
    /// `BatteriesAreShortTerm` (a UPS).
    pub short_term: bool,
    /// `UpsPresent`.
    pub ups_present: bool,
}

/// Decodes a `SYSTEM_POWER_CAPABILITIES` buffer: exactly [`CAPABILITIES_SIZE`] bytes; the BOOLEAN fields read
/// (offsets 2, 5, 12, 20, 30, 31) 0 or 1.
pub fn parse_capabilities(b: &[u8]) -> Result<Capabilities> {
    exact(b, CAPABILITIES_SIZE, CAPABILITIES_API)?;
    Ok(Capabilities {
        lid: boolean(b, 2, CAPABILITIES_API)?,
        s3: boolean(b, 5, CAPABILITIES_API)?,
        ups_present: boolean(b, 12, CAPABILITIES_API)?,
        modern_standby: boolean(b, 20, CAPABILITIES_API)?,
        batteries_present: boolean(b, 30, CAPABILITIES_API)?,
        short_term: boolean(b, 31, CAPABILITIES_API)?,
    })
}

/// The power capabilities of the platform (`SystemPowerCapabilities`; no privilege documented).
pub fn capabilities() -> Result<Capabilities> {
    parse_capabilities(
        power_information(SystemPowerCapabilities, CAPABILITIES_API, CAPABILITIES_SIZE)?.bytes(),
    )
}

/// Paths (NUL-terminated UTF-16) of the present battery interfaces (`GUID_DEVICE_BATTERY`); empty on a PC without
/// a battery or UPS.
pub fn interface_paths() -> Result<Vec<Vec<u16>>> {
    device::interface_paths(&GUID_DEVICE_BATTERY)
}

/// The static information of one battery (`BATTERY_INFORMATION`). Raw fields; the accessors apply the sentinels
/// and the units.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Info {
    /// `Capabilities` bits (`BATTERY_SYSTEM_BATTERY`, `BATTERY_CAPACITY_RELATIVE`, `BATTERY_IS_SHORT_TERM`, ...).
    pub capabilities: u32,
    /// `Technology`: 0 primary (not rechargeable), 1 rechargeable.
    pub technology: u8,
    /// `Chemistry`: four ASCII characters, not NUL-terminated (for example `LION`, `LiP `, `PbAc`).
    pub chemistry: [u8; 4],
    /// `DesignedCapacity`, in mWh unless [`Info::relative`].
    pub designed: u32,
    /// `FullChargedCapacity`, in the same units.
    pub full: u32,
    /// `CycleCount`.
    pub cycles: u32,
}

impl Info {
    /// `BATTERY_SYSTEM_BATTERY`: the battery powers the system (not a UPS of another device, not a peripheral).
    pub fn system(&self) -> bool {
        self.capabilities & BATTERY_SYSTEM_BATTERY != 0
    }

    /// `BATTERY_CAPACITY_RELATIVE`: capacities and rates are in relative units, not mWh (documented).
    pub fn relative(&self) -> bool {
        self.capabilities & BATTERY_CAPACITY_RELATIVE != 0
    }

    /// `BATTERY_IS_SHORT_TERM`: a UPS.
    pub fn short_term(&self) -> bool {
        self.capabilities & BATTERY_IS_SHORT_TERM != 0
    }

    /// `Some(true)` rechargeable, `Some(false)` primary, `None` for an undocumented technology value.
    pub fn rechargeable(&self) -> Option<bool> {
        match self.technology {
            0 => Some(false),
            1 => Some(true),
            _ => None,
        }
    }

    /// The chemistry as text: the bytes up to the first NUL, each one outside printable ASCII replaced by `?`,
    /// spaces trimmed (for example `LION`, `LiP`).
    pub fn chemistry_text(&self) -> String {
        let text: String = self
            .chemistry
            .iter()
            .take_while(|&&c| c != 0)
            .map(|&c| {
                if c == b' ' || c.is_ascii_graphic() {
                    char::from(c)
                } else {
                    '?'
                }
            })
            .collect();
        text.trim().to_owned()
    }

    /// Design capacity in the battery's units (mWh, or relative); `None` for 0 and `BATTERY_UNKNOWN_CAPACITY`.
    pub fn designed_capacity(&self) -> Option<u32> {
        capacity(self.designed)
    }

    /// Full-charge capacity in the battery's units; `None` for 0 and `BATTERY_UNKNOWN_CAPACITY`.
    pub fn full_capacity(&self) -> Option<u32> {
        capacity(self.full)
    }

    /// Design capacity in mWh; `None` for a battery in relative units and for the sentinels.
    pub fn designed_mwh(&self) -> Option<u32> {
        self.designed_capacity().filter(|_| !self.relative())
    }

    /// Full-charge capacity in mWh; `None` for a battery in relative units and for the sentinels.
    pub fn full_mwh(&self) -> Option<u32> {
        self.full_capacity().filter(|_| !self.relative())
    }

    /// Charge cycles; `None` for 0 (documented: "If the battery does not support a cycle counter, this member is
    /// zero", `BATTERY_INFORMATION`; N4-W2C-11).
    pub fn cycle_count(&self) -> Option<u32> {
        (self.cycles != 0).then_some(self.cycles)
    }
}

/// Decodes a `BATTERY_INFORMATION` buffer: exactly [`INFORMATION_SIZE`] bytes (capabilities at 0, technology at 4,
/// chemistry at 8 to 11, design capacity at 12, full-charge capacity at 16, cycle count at 32).
pub fn parse_information(b: &[u8]) -> Result<Info> {
    exact(b, INFORMATION_SIZE, INFORMATION_API)?;
    let chemistry: [u8; 4] =
        slice_at(b, 8, 4)
            .and_then(|c| c.try_into().ok())
            .ok_or(Error::Malformed {
                api: INFORMATION_API,
                what: "short buffer",
            })?;
    Ok(Info {
        capabilities: dword(b, 0, INFORMATION_API)?,
        technology: u8_at(b, 4).ok_or(Error::Malformed {
            api: INFORMATION_API,
            what: "short buffer",
        })?,
        chemistry,
        designed: dword(b, 12, INFORMATION_API)?,
        full: dword(b, 16, INFORMATION_API)?,
        cycles: dword(b, 32, INFORMATION_API)?,
    })
}

/// A battery string (device name, maker): UTF-16LE up to the first NUL, at most [`NAME_UNITS`] code units, never
/// past the end of `b` (lossy; an odd last byte is ignored).
pub fn parse_name(b: &[u8]) -> String {
    utf16z_at(b, 0, NAME_UNITS).unwrap_or_default()
}

/// The information levels Perfy asks for (`BATTERY_QUERY_INFORMATION_LEVEL`, poclass.h): a request can name only
/// these three, never `BatteryManufactureDate` (5), `BatteryUniqueID` (7) or `BatterySerialNumber` (8).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Level {
    Information = 0,
    DeviceName = 4,
    ManufactureName = 6,
}

impl Level {
    fn value(self) -> i32 {
        self as i32
    }
}

/// The `BATTERY_QUERY_INFORMATION` input of one request: tag, level, and `AtRate` 0 (used only by the estimated
/// time level, which Perfy does not ask for).
fn request(tag: u32, level: Level) -> [u8; 12] {
    let [t0, t1, t2, t3] = tag.to_le_bytes();
    let [l0, l1, l2, l3] = level.value().to_le_bytes();
    [t0, t1, t2, t3, l0, l1, l2, l3, 0, 0, 0, 0]
}

/// True for the answer of a tag query that means "no battery in this slot": the battery class completes the query
/// with STATUS_NO_SUCH_DEVICE when no battery is present at the end of the wait (0 here; *inferred* from its
/// documented behaviour), which Win32 reports as ERROR_NO_SUCH_DEVICE (433: `RtlNtStatusToDosError`, measured
/// 2026-11-01). Every other code is an error, ERROR_FILE_NOT_FOUND (2) included, which comes from
/// STATUS_NO_SUCH_FILE or STATUS_OBJECT_NAME_NOT_FOUND (N4-WIN-03, BC-2662).
fn is_no_battery(e: &Error) -> bool {
    matches!(e.code(), Some((CodeKind::Win32, ERROR_NO_SUCH_DEVICE)))
}

const TAG_API: &str = "IOCTL_BATTERY_QUERY_TAG";

/// The decision on the reply of a tag query (item 225; pure, so that fixtures of driver replies drive it): the tag,
/// `Ok(None)` for an empty slot (the query's ERROR_NO_SUCH_DEVICE, [`is_no_battery`], or the tag
/// `BATTERY_TAG_INVALID`), or the query's error; a reply shorter than a ULONG is `Malformed`.
pub fn tag_answer(reply: Result<&[u8]>) -> Result<Option<u32>> {
    let bytes = match reply {
        Ok(b) => b,
        Err(e) if is_no_battery(&e) => return Ok(None),
        Err(e) => return Err(e),
    };
    let tag = u32_at(bytes, 0).ok_or(Error::Malformed {
        api: TAG_API,
        what: "short reply",
    })?;
    Ok((tag != BATTERY_TAG_INVALID).then_some(tag))
}

/// True for the answer of a driver that does not give this information for this battery, and will not on the next
/// try (item 225, BC-2940): ERROR_INVALID_FUNCTION (1: STATUS_INVALID_DEVICE_REQUEST, STATUS_NOT_IMPLEMENTED),
/// ERROR_NOT_SUPPORTED (50), ERROR_INVALID_PARAMETER (87), ERROR_INSUFFICIENT_BUFFER (122: STATUS_BUFFER_TOO_SMALL),
/// ERROR_INVALID_USER_BUFFER (1784: STATUS_INVALID_BUFFER_SIZE, the answer of item 221), and a reply of another
/// layout (`Malformed`). The reads then leave that field unavailable and keep the battery and the other fields.
/// ERROR_NO_SUCH_DEVICE (a tag no longer valid: the battery was swapped or removed), ERROR_FILE_NOT_FOUND and the
/// other codes are not refusals: the read opens the interface again, or reports the error.
pub fn refused(e: &Error) -> bool {
    match e {
        Error::Malformed { .. } => true,
        _ => matches!(
            e.code(),
            Some((
                CodeKind::Win32,
                ERROR_INVALID_FUNCTION
                    | ERROR_NOT_SUPPORTED
                    | ERROR_INVALID_PARAMETER
                    | ERROR_INSUFFICIENT_BUFFER
                    | ERROR_INVALID_USER_BUFFER
            ))
        ),
    }
}

/// The size of the reply structure of `level`: `BATTERY_INFORMATION` or a battery string, exactly as the
/// driver expects it (item 221: 40 bytes for the 36-byte `BATTERY_INFORMATION` failed with 0x6F8 on a laptop).
const fn reply_len(level: Level) -> usize {
    match level {
        Level::Information => INFORMATION_SIZE,
        Level::DeviceName | Level::ManufactureName => NAME_UNITS * 2,
    }
}

/// One open battery: a `GENERIC_READ` handle on its interface and the tag of the battery in the slot.
pub struct Battery {
    handle: OwnedHandle,
    tag: u32,
}

impl Battery {
    /// Opens the battery interface `path` (NUL-terminated UTF-16) and reads the tag of its battery without waiting;
    /// `Ok(None)` when the slot holds no battery.
    pub fn open(path: &[u16]) -> Result<Option<Battery>> {
        let handle = device::open(path, device::Access::Read)?;
        let wait_ms = 0u32.to_le_bytes();
        let mut out = AlignedBuf::zeroed(TAG_SIZE);
        // BC-2939 (item 225): the tag is asked with its 4 bytes, not the buffer's 8.
        let asked = device::ioctl(
            &handle,
            ControlCode::BatteryQueryTag,
            &wait_ms,
            &mut out,
            TAG_SIZE,
        );
        Ok(tag_answer(asked.map(|_| out.bytes()))?.map(|tag| Battery { handle, tag }))
    }

    /// One information level into `out`: the driver gets exactly [`reply_len`] bytes (item 221, BC-2939).
    fn query(&self, level: Level, out: &mut AlignedBuf) -> Result<()> {
        let len = reply_len(level);
        device::ioctl(
            &self.handle,
            ControlCode::BatteryQueryInformation,
            &request(self.tag, level),
            out,
            len,
        )
        .map(|_| ())
    }

    /// The battery's static information (`BatteryInformation`).
    pub fn information(&self) -> Result<Info> {
        let mut out = AlignedBuf::zeroed(INFORMATION_SIZE);
        self.query(Level::Information, &mut out)?;
        parse_information(out.bytes())
    }

    /// The battery's device name (`BatteryDeviceName`), as the driver gives it (escape it before display).
    pub fn device_name(&self) -> Result<String> {
        let mut out = AlignedBuf::zeroed(NAME_UNITS.saturating_mul(2));
        self.query(Level::DeviceName, &mut out)?;
        Ok(parse_name(out.bytes()))
    }

    /// The battery's maker (`BatteryManufactureName`), as the driver gives it (escape it before display).
    pub fn maker(&self) -> Result<String> {
        let mut out = AlignedBuf::zeroed(NAME_UNITS.saturating_mul(2));
        self.query(Level::ManufactureName, &mut out)?;
        Ok(parse_name(out.bytes()))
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

    /// Item 221: each information level is asked with its structure's exact size, never the buffer's capacity
    /// rounded to whole words (36, not 40, for `BATTERY_INFORMATION`).
    #[test]
    fn each_level_asks_for_its_exact_reply_size() {
        assert_eq!(reply_len(Level::Information), 36);
        assert_eq!(
            AlignedBuf::zeroed(reply_len(Level::Information)).capacity(),
            40
        );
        assert_eq!(reply_len(Level::DeviceName), 256);
        assert_eq!(reply_len(Level::ManufactureName), 256);
        // Item 225: the tag query too (a ULONG in, a ULONG out), never the 8 bytes of its buffer.
        assert_eq!(TAG_SIZE, size_of::<u32>());
        assert_eq!(AlignedBuf::zeroed(TAG_SIZE).capacity(), 8);
    }
    use windows_sys::Win32::System::Power::{
        BatteryDeviceName, BatteryInformation, BatteryManufactureDate, BatteryManufactureName,
        BatterySerialNumber, BatteryUniqueID,
    };

    /// A `SYSTEM_BATTERY_STATE` buffer: the four flags, then MaxCapacity, RemainingCapacity, Rate and
    /// EstimatedTime at 8, 12, 16 and 20.
    fn state(flags: [u8; 4], max: u32, remaining: u32, rate: u32, time: u32) -> Vec<u8> {
        let mut b = vec![0u8; STATE_SIZE];
        b[..4].copy_from_slice(&flags);
        b[8..12].copy_from_slice(&max.to_le_bytes());
        b[12..16].copy_from_slice(&remaining.to_le_bytes());
        b[16..20].copy_from_slice(&rate.to_le_bytes());
        b[20..24].copy_from_slice(&time.to_le_bytes());
        b
    }

    /// The `SYSTEM_POWER_CAPABILITIES` this desktop returned on 2026-10-31 (laptop.md section 3): power and sleep
    /// buttons, S3, S4, S5, a hibernation file; no lid, no UPS, no Modern Standby, no system battery.
    fn desktop_capabilities() -> Vec<u8> {
        let mut b = vec![0u8; CAPABILITIES_SIZE];
        for at in [0, 1, 5, 6, 7, 8] {
            b[at] = 1;
        }
        b
    }

    fn information(
        capabilities: u32,
        chemistry: &[u8; 4],
        designed: u32,
        full: u32,
        cycles: u32,
    ) -> Vec<u8> {
        let mut b = vec![0u8; INFORMATION_SIZE];
        b[..4].copy_from_slice(&capabilities.to_le_bytes());
        b[4] = 1;
        b[8..12].copy_from_slice(chemistry);
        b[12..16].copy_from_slice(&designed.to_le_bytes());
        b[16..20].copy_from_slice(&full.to_le_bytes());
        b[32..36].copy_from_slice(&cycles.to_le_bytes());
        b
    }

    fn wide(s: &str) -> Vec<u8> {
        s.encode_utf16().flat_map(u16::to_le_bytes).collect()
    }

    #[test]
    fn the_desktop_battery_state_has_ac_power_and_no_battery() {
        // Measured on this desktop (laptop.md section 3): AcOnLine 1, everything else 0.
        let s = parse_battery_state(&state([1, 0, 0, 0], 0, 0, 0, 0)).unwrap();
        assert!(s.ac_on_line && !s.present && !s.charging && !s.discharging);
        assert_eq!(s.remaining_mwh(), None, "0 is not a reading");
        assert_eq!(s.max_mwh(), None);
        assert_eq!(s.rate_mw(), Some(0));
    }

    #[test]
    fn a_discharging_battery_reports_a_negative_rate_whatever_the_sign_it_was_given() {
        for raw in [23_400u32, (-23_400i32).cast_unsigned()] {
            let s = parse_battery_state(&state([0, 1, 0, 1], 56_000, 40_100, raw, 6_100)).unwrap();
            assert_eq!(s.rate_mw(), Some(-23_400), "{raw:#x}");
            assert_eq!(s.remaining_mwh(), Some(40_100));
            assert_eq!(s.estimated_s(), Some(6_100));
        }
    }

    #[test]
    fn a_charging_battery_reports_a_positive_rate() {
        for raw in [45_000u32, (-45_000i32).cast_unsigned()] {
            let s =
                parse_battery_state(&state([1, 1, 1, 0], 56_000, 20_000, raw, u32::MAX)).unwrap();
            assert_eq!(s.rate_mw(), Some(45_000), "{raw:#x}");
            assert_eq!(s.estimated_s(), None, "BATTERY_UNKNOWN_TIME");
        }
        let both = parse_battery_state(&state([1, 1, 1, 1], 1, 1, 7, 0)).unwrap();
        assert_eq!(both.rate_mw(), Some(7), "charging wins over discharging");
    }

    #[test]
    fn a_full_battery_on_ac_keeps_the_rate_as_read() {
        let s = parse_battery_state(&state([1, 1, 0, 0], 56_000, 56_000, 0, u32::MAX)).unwrap();
        assert_eq!(s.rate_mw(), Some(0));
        let odd =
            parse_battery_state(&state([1, 1, 0, 0], 1, 1, (-5i32).cast_unsigned(), 0)).unwrap();
        assert_eq!(odd.rate_mw(), Some(-5), "neither flag: the value as read");
    }

    #[test]
    fn battery_state_sentinels_are_absent_and_extremes_are_kept() {
        let unknown = parse_battery_state(&state(
            [0, 1, 0, 1],
            BATTERY_UNKNOWN_CAPACITY,
            BATTERY_UNKNOWN_CAPACITY,
            BATTERY_UNKNOWN_RATE,
            BATTERY_UNKNOWN_TIME,
        ))
        .unwrap();
        assert_eq!(unknown.remaining_mwh(), None);
        assert_eq!(unknown.max_mwh(), None);
        assert_eq!(unknown.rate_mw(), None);
        assert_eq!(unknown.estimated_s(), None);
        // Garbage that is not a sentinel reaches the caller's range checks: +-(2^31 - 1).
        let max = i32::MAX.cast_unsigned();
        let s = parse_battery_state(&state([0, 1, 0, 1], 1, 1, max, 0)).unwrap();
        assert_eq!(s.rate_mw(), Some(-i32::MAX));
        let s = parse_battery_state(&state([0, 1, 1, 0], 1, 1, (-i32::MAX).cast_unsigned(), 0))
            .unwrap();
        assert_eq!(s.rate_mw(), Some(i32::MAX));
        assert_eq!(s.estimated_s(), Some(0));
    }

    #[test]
    fn battery_state_booleans_other_than_0_and_1_are_refused() {
        for at in 0..4 {
            for bad in [2u8, 255] {
                let mut flags = [0u8; 4];
                flags[at] = bad;
                let e = parse_battery_state(&state(flags, 0, 0, 0, 0)).unwrap_err();
                assert!(matches!(e, Error::Malformed { .. }), "byte {at} = {bad}");
            }
        }
        // The spare bytes 4 to 7 and the alerts are not read.
        let mut b = state([1, 0, 0, 0], 0, 0, 0, 0);
        b[4..8].copy_from_slice(&[9, 9, 9, 9]);
        b[24..32].fill(0xEE);
        assert!(parse_battery_state(&b).is_ok());
    }

    #[test]
    fn battery_state_buffers_of_another_size_are_refused() {
        let b = state([1, 0, 0, 0], 0, 0, 0, 0);
        for len in [0, 1, 4, 24, 31] {
            assert!(parse_battery_state(&b[..len]).is_err(), "{len} bytes");
        }
        let mut long = b.clone();
        long.push(0);
        assert!(parse_battery_state(&long).is_err(), "trailing byte");
    }

    #[test]
    fn the_desktop_capabilities_have_s3_and_no_lid_battery_or_modern_standby() {
        let c = parse_capabilities(&desktop_capabilities()).unwrap();
        assert_eq!(
            c,
            Capabilities {
                lid: false,
                s3: true,
                modern_standby: false,
                batteries_present: false,
                short_term: false,
                ups_present: false,
            }
        );
    }

    #[test]
    fn a_laptop_and_a_ups_set_their_capability_bytes() {
        let mut laptop = desktop_capabilities();
        laptop[2] = 1; // LidPresent
        laptop[5] = 0; // no S3
        laptop[20] = 1; // AoAc
        laptop[30] = 1; // SystemBatteriesPresent
        let c = parse_capabilities(&laptop).unwrap();
        assert!(c.lid && !c.s3 && c.modern_standby && c.batteries_present && !c.short_term);
        let mut ups = desktop_capabilities();
        ups[12] = 1; // UpsPresent
        ups[30] = 1;
        ups[31] = 1; // BatteriesAreShortTerm
        let c = parse_capabilities(&ups).unwrap();
        assert!(c.ups_present && c.batteries_present && c.short_term && !c.lid);
    }

    #[test]
    fn capability_booleans_other_than_0_and_1_are_refused_and_other_sizes_too() {
        for at in [2usize, 5, 12, 20, 30, 31] {
            let mut b = desktop_capabilities();
            b[at] = 2;
            assert!(parse_capabilities(&b).is_err(), "byte {at}");
        }
        let mut unread = desktop_capabilities();
        unread[15] = 0xC8; // ProcessorMinThrottle, a BYTE that is not read
        unread[40..76].fill(0xFF); // the reporting scales and the wake states
        assert!(parse_capabilities(&unread).is_ok());
        let b = desktop_capabilities();
        assert!(parse_capabilities(&b[..75]).is_err());
        assert!(parse_capabilities(&[b.as_slice(), &[0]].concat()).is_err());
    }

    #[test]
    fn a_system_battery_in_mwh_gives_its_capacities_and_cycles() {
        let i = parse_information(&information(
            BATTERY_SYSTEM_BATTERY,
            b"LION",
            56_000,
            51_230,
            312,
        ))
        .unwrap();
        assert!(i.system() && !i.relative() && !i.short_term());
        assert_eq!(i.rechargeable(), Some(true));
        assert_eq!(i.chemistry_text(), "LION");
        assert_eq!(i.designed_mwh(), Some(56_000));
        assert_eq!(i.full_mwh(), Some(51_230));
        assert_eq!(i.cycle_count(), Some(312));
    }

    #[test]
    fn a_battery_in_relative_units_gives_no_mwh() {
        let caps = BATTERY_SYSTEM_BATTERY | BATTERY_CAPACITY_RELATIVE;
        let i = parse_information(&information(caps, b"LiP ", 100, 93, 0)).unwrap();
        assert!(i.relative());
        assert_eq!(i.designed_mwh(), None);
        assert_eq!(i.full_mwh(), None);
        assert_eq!(
            i.designed_capacity(),
            Some(100),
            "the number in its own units"
        );
        assert_eq!(i.full_capacity(), Some(93));
        assert_eq!(i.chemistry_text(), "LiP");
        assert_eq!(i.cycle_count(), None, "0 is not a count");
    }

    #[test]
    fn a_ups_is_a_short_term_battery_and_garbage_is_kept_for_the_range_checks() {
        let caps = BATTERY_SYSTEM_BATTERY | BATTERY_IS_SHORT_TERM;
        let i =
            parse_information(&information(caps, b"PbAc", 0, BATTERY_UNKNOWN_CAPACITY, 7)).unwrap();
        assert!(i.short_term() && i.system());
        assert_eq!(i.designed_mwh(), None, "0 is not a capacity");
        assert_eq!(i.full_mwh(), None, "BATTERY_UNKNOWN_CAPACITY");
        // Full-charge capacity three times the design capacity: implausible, returned as read.
        let g = parse_information(&information(
            BATTERY_SYSTEM_BATTERY,
            b"\x01\xFFab",
            10_000,
            30_000,
            u32::MAX,
        ))
        .unwrap();
        assert_eq!(g.full_mwh(), Some(30_000));
        assert_eq!(g.cycle_count(), Some(u32::MAX));
        assert_eq!(g.chemistry_text(), "??ab");
        let peripheral = parse_information(&information(0, b"LION", 1, 1, 1)).unwrap();
        assert!(!peripheral.system());
        let mut primary = information(BATTERY_SYSTEM_BATTERY, b"\0\0\0\0", 1, 1, 1);
        primary[4] = 0;
        let p = parse_information(&primary).unwrap();
        assert_eq!(p.rechargeable(), Some(false));
        assert_eq!(p.chemistry_text(), "");
        primary[4] = 9;
        assert_eq!(parse_information(&primary).unwrap().rechargeable(), None);
    }

    #[test]
    fn battery_information_of_another_size_is_refused() {
        let b = information(BATTERY_SYSTEM_BATTERY, b"LION", 1, 1, 1);
        for len in [0, 4, 12, 32, 35] {
            assert!(parse_information(&b[..len]).is_err(), "{len} bytes");
        }
        assert!(parse_information(&[b.as_slice(), &[0, 0, 0, 0]].concat()).is_err());
    }

    #[test]
    fn battery_names_stop_at_the_first_nul_and_at_128_units() {
        let mut b = wide("Test Battery 1");
        b.extend([0, 0]);
        b.extend(wide("ignored"));
        assert_eq!(parse_name(&b), "Test Battery 1");
        assert_eq!(parse_name(&wide(&"x".repeat(200))), "x".repeat(NAME_UNITS));
        assert_eq!(parse_name(&[]), "");
        assert_eq!(parse_name(&[0x41]), "", "an odd last byte is ignored");
        assert_eq!(parse_name(&[0x41, 0, 0x42]), "A");
        assert_eq!(
            parse_name(&[0x00, 0xD8, 0x41, 0x00]),
            "\u{FFFD}A",
            "unpaired surrogate"
        );
    }

    /// The request type can name the three levels Perfy reads only; their values are the header's.
    #[test]
    fn requests_name_only_the_information_device_name_and_maker_levels() {
        assert_eq!(Level::Information.value(), BatteryInformation);
        assert_eq!(Level::DeviceName.value(), BatteryDeviceName);
        assert_eq!(Level::ManufactureName.value(), BatteryManufactureName);
        for level in [
            Level::Information,
            Level::DeviceName,
            Level::ManufactureName,
        ] {
            for private in [BatteryManufactureDate, BatteryUniqueID, BatterySerialNumber] {
                assert_ne!(level.value(), private, "{level:?}");
            }
        }
        let r = request(0x0102_0304, Level::DeviceName);
        assert_eq!(r, [4, 3, 2, 1, 4, 0, 0, 0, 0, 0, 0, 0]);
    }

    /// N4-WIN-03 (BC-2662): only ERROR_NO_SUCH_DEVICE means an empty slot; ERROR_FILE_NOT_FOUND and the other
    /// device errors stay errors of `Battery::open`.
    #[test]
    fn only_the_no_battery_answers_of_a_tag_query_mean_an_empty_slot() {
        assert!(is_no_battery(&Error::win32("DeviceIoControl", 433)));
        for (code, what) in [
            (
                2,
                "file not found: STATUS_NO_SUCH_FILE, not the empty-slot answer",
            ),
            (5, "access denied"),
            (1, "invalid function"),
            (55, "STATUS_DEVICE_DOES_NOT_EXIST"),
            (1617, "STATUS_DEVICE_REMOVED"),
        ] {
            assert!(
                !is_no_battery(&Error::win32("DeviceIoControl", code)),
                "{code}: {what}"
            );
        }
        assert!(!is_no_battery(&Error::nt("DeviceIoControl", 433)));
        assert!(!is_no_battery(&Error::nt("DeviceIoControl", 2)));
    }

    /// Item 225: a tag query's reply gives the tag, an empty slot for ERROR_NO_SUCH_DEVICE and `BATTERY_TAG_INVALID`,
    /// and an error for the other codes and a short reply.
    #[test]
    fn a_tag_reply_gives_the_tag_an_empty_slot_or_an_error() {
        assert_eq!(tag_answer(Ok(&[0x2A, 0, 0, 0])), Ok(Some(42)));
        assert_eq!(
            tag_answer(Ok(&[0, 0, 0, 0])),
            Ok(None),
            "BATTERY_TAG_INVALID"
        );
        assert_eq!(
            tag_answer(Err(Error::win32("DeviceIoControl", 433))),
            Ok(None)
        );
        for code in [2, 5, 1, 1617] {
            assert!(
                tag_answer(Err(Error::win32("DeviceIoControl", code))).is_err(),
                "{code}"
            );
        }
        assert!(matches!(
            tag_answer(Ok(&[1, 2, 3])),
            Err(Error::Malformed { .. })
        ));
    }

    /// Item 225 (BC-2940): the refusals of a query the driver does not answer for this battery; a stale tag, a
    /// missing file, access denied, a general failure and a timeout are not refusals.
    #[test]
    fn only_a_drivers_refusals_make_a_field_unavailable() {
        for code in [1, 50, 87, 122, 1784] {
            assert!(refused(&Error::win32("DeviceIoControl", code)), "{code}");
        }
        assert!(refused(&Error::Malformed {
            api: INFORMATION_API,
            what: "the buffer is not the documented size"
        }));
        for code in [2, 5, 31, 433, 1167, 1617] {
            assert!(!refused(&Error::win32("DeviceIoControl", code)), "{code}");
        }
        assert!(!refused(&Error::nt(
            "DeviceIoControl",
            0xC000_0010_u32.cast_signed()
        )));
        assert!(!refused(&Error::Timeout {
            api: "DeviceIoControl"
        }));
    }

    /// Item 225: the statuses a driver refuses a query with reach Win32 as the codes `refused` knows (measured on
    /// this PC through ntdll's table).
    #[test]
    fn os_the_refusal_statuses_map_to_the_refusal_codes() {
        use windows_sys::Win32::Foundation::{
            RtlNtStatusToDosError, STATUS_BUFFER_TOO_SMALL, STATUS_INVALID_BUFFER_SIZE,
            STATUS_INVALID_DEVICE_REQUEST, STATUS_INVALID_PARAMETER, STATUS_NOT_IMPLEMENTED,
            STATUS_NOT_SUPPORTED,
        };
        for status in [
            STATUS_INVALID_DEVICE_REQUEST,
            STATUS_NOT_IMPLEMENTED,
            STATUS_NOT_SUPPORTED,
            STATUS_INVALID_PARAMETER,
            STATUS_BUFFER_TOO_SMALL,
            STATUS_INVALID_BUFFER_SIZE,
        ] {
            // SAFETY: a lookup of a status code in ntdll's table; no pointer and no precondition.
            let code = unsafe { RtlNtStatusToDosError(status) };
            assert!(
                refused(&Error::win32("DeviceIoControl", code)),
                "{status:#x}: {code}"
            );
        }
    }

    /// N4-WIN-03 (BC-2662): the mapping `is_no_battery` relies on. The battery class answers an empty slot with
    /// STATUS_NO_SUCH_DEVICE, which Win32 reports as ERROR_NO_SUCH_DEVICE; ERROR_FILE_NOT_FOUND comes from other
    /// statuses (measured 2026-11-01). A build that maps them otherwise fails here first.
    #[test]
    fn os_windows_reports_the_battery_classs_no_device_status_as_error_433() {
        use windows_sys::Win32::Foundation::{
            RtlNtStatusToDosError, STATUS_NO_SUCH_DEVICE, STATUS_NO_SUCH_FILE,
            STATUS_OBJECT_NAME_NOT_FOUND,
        };
        // SAFETY: a lookup of a status code in ntdll's table; no pointer and no precondition.
        let empty = unsafe { RtlNtStatusToDosError(STATUS_NO_SUCH_DEVICE) };
        assert_eq!(empty, ERROR_NO_SUCH_DEVICE);
        assert!(is_no_battery(&Error::win32("DeviceIoControl", empty)));
        for status in [STATUS_NO_SUCH_FILE, STATUS_OBJECT_NAME_NOT_FOUND] {
            // SAFETY: as above.
            let code = unsafe { RtlNtStatusToDosError(status) };
            assert_eq!(code, 2, "{status:#x}");
            assert!(!is_no_battery(&Error::win32("DeviceIoControl", code)));
        }
    }

    #[test]
    fn decoders_never_panic_on_arbitrary_bytes() {
        check("battery-buffers-arbitrary", 20_000, |rng, _| {
            let n = rng.below(96) as usize;
            let b = rng.bytes(n);
            let _ = parse_battery_state(&b);
            let _ = parse_capabilities(&b);
            let _ = parse_information(&b);
            let _ = parse_name(&b);
            Ok(())
        });
    }

    /// Each decoder on its documented size with random bytes: no panic, and every accessor answers.
    #[test]
    fn decoders_of_the_documented_sizes_never_panic() {
        check("battery-buffers-sized", 20_000, |rng, _| {
            if let Ok(s) = parse_battery_state(&rng.bytes(STATE_SIZE)) {
                let _ = (s.rate_mw(), s.remaining_mwh(), s.max_mwh(), s.estimated_s());
            }
            let _ = parse_capabilities(&rng.bytes(CAPABILITIES_SIZE));
            let i = parse_information(&rng.bytes(INFORMATION_SIZE)).map_err(|e| e.to_string())?;
            let _ = (
                i.chemistry_text(),
                i.designed_mwh(),
                i.full_mwh(),
                i.cycle_count(),
                i.rechargeable(),
            );
            Ok(())
        });
    }

    #[test]
    fn slow_battery_state_campaign() {
        check("battery-state-campaign", 1_000_000, |rng, _| {
            let mut b = state([0, 1, 0, 1], 56_000, 30_000, 20_000, 3_600);
            let at = rng.below(b.len() as u64 + 1) as usize;
            if at == b.len() {
                b.truncate(rng.below(STATE_SIZE as u64) as usize);
            } else {
                b[at] = rng.below(256) as u8;
            }
            if let Ok(s) = parse_battery_state(&b) {
                let _ = (s.rate_mw(), s.remaining_mwh(), s.estimated_s());
            }
            Ok(())
        });
    }

    #[test]
    fn slow_power_capabilities_campaign() {
        check("power-capabilities-campaign", 1_000_000, |rng, _| {
            let mut b = desktop_capabilities();
            let at = rng.below(b.len() as u64 + 1) as usize;
            if at == b.len() {
                b.truncate(rng.below(CAPABILITIES_SIZE as u64) as usize);
            } else {
                b[at] = rng.below(256) as u8;
            }
            let _ = parse_capabilities(&b);
            Ok(())
        });
    }

    #[test]
    fn slow_battery_information_and_name_campaign() {
        check("battery-information-campaign", 1_000_000, |rng, _| {
            let mut b = information(BATTERY_SYSTEM_BATTERY, b"LION", 56_000, 50_000, 300);
            let at = rng.below(b.len() as u64) as usize;
            b[at] = rng.below(256) as u8;
            if let Ok(i) = parse_information(&b) {
                let _ = (i.chemistry_text(), i.designed_mwh(), i.full_mwh());
            }
            let n = rng.below(300) as usize;
            let _ = parse_name(&rng.bytes(n));
            Ok(())
        });
    }

    /// Fault (AGENTS.md section 15): a failing power-manager call is an error with its NTSTATUS, not a panic; here
    /// a 75-byte buffer for the 76-byte capabilities (STATUS_BUFFER_TOO_SMALL, measured on 2026-10-31).
    #[test]
    fn os_a_power_manager_call_that_fails_reports_its_status() {
        let e = power_information(
            SystemPowerCapabilities,
            CAPABILITIES_API,
            CAPABILITIES_SIZE - 1,
        )
        .map(|b| b.bytes().len())
        .unwrap_err();
        assert_eq!(e.code(), Some((CodeKind::NtStatus, 0xC000_0023)), "{e}");
    }

    /// Fault: a battery path that does not exist fails at open, it never panics.
    #[test]
    fn os_a_missing_battery_interface_fails_to_open() {
        let path = crate::bytes::wide_z(r"\\?\perfy-test-no-such-battery");
        assert!(Battery::open(&path).is_err());
        assert!(Battery::open(&[0x41]).is_err(), "not NUL-terminated");
    }

    #[test]
    fn os_the_power_manager_answers_without_privileges() {
        assert!(battery_state().is_ok());
        assert!(capabilities().is_ok());
    }

    /// Valid on any Windows 11 PC: the interface list is readable (possibly empty), and each listed interface
    /// opens with a battery, opens empty, or fails with an error; the reads of an open battery answer or fail.
    #[test]
    fn os_every_battery_interface_opens_or_fails_without_panicking() {
        for path in interface_paths().unwrap() {
            assert_eq!(path.last(), Some(&0));
            if let Ok(Some(b)) = Battery::open(&path) {
                if let Ok(i) = b.information() {
                    let _ = (i.system(), i.designed_mwh(), i.chemistry_text());
                }
                let _ = b.device_name();
                let _ = b.maker();
            }
        }
    }

    /// This desktop (no battery, no UPS): the power manager reports no battery and the
    /// battery class lists no interface.
    #[test]
    fn hw_this_desktop_reports_no_battery() {
        let status = crate::power::system_status().unwrap();
        assert!(status.no_system_battery(), "{status:?}");
        assert_eq!(status.ac(), Some(true));
        assert_eq!(status.percent(), None);
        let s = battery_state().unwrap();
        assert!(
            s.ac_on_line && !s.present && !s.charging && !s.discharging,
            "{s:?}"
        );
        assert!(interface_paths().unwrap().is_empty());
    }

    /// This desktop sleeps in S3 and hibernates; it has no lid and no Modern Standby (sensors.md section 14).
    #[test]
    fn hw_this_desktop_sleeps_in_s3_without_modern_standby() {
        let c = capabilities().unwrap();
        assert!(c.s3 && !c.modern_standby && !c.lid, "{c:?}");
        assert!(
            !c.batteries_present && !c.ups_present && !c.short_term,
            "{c:?}"
        );
    }
}
