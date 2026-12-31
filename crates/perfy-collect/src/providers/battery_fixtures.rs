//! Driver behaviours of laptops and UPSes (item 225), as the bytes Windows gives Perfy: the power manager's
//! `SYSTEM_BATTERY_STATE` (32 bytes) and, per battery interface, the replies of the battery class to the tag, the
//! `BatteryInformation` (36 bytes) and the two string queries, or the Win32 error of the query. They drive the real
//! decoders (`perfy_win::battery::parse_*`), the tag decision (`perfy_win::battery::tag_answer`), the refusal rule
//! (`perfy_win::battery::refused`), the reads (`read_infos`, `inventory::battery::read_slots`, which use
//! `read_listed` and `read_reopening`), the provider and the inventory facts; only the OS calls are replaced. The
//! development PC has no battery, so these replies are written from the documented layouts (poclass.h, winnt.h),
//! not captured.

use super::OpenBattery;
use perfy_win::Error;
use perfy_win::battery::{self, BatteryState, INFORMATION_SIZE, Info, STATE_SIZE};
use perfy_win::power::SystemStatus;
use std::cell::Cell;

/// `BATTERY_INFORMATION` capability bits (poclass.h, as windows-sys 0.61.2 declares them).
pub const SYSTEM_BATTERY: u32 = 0x8000_0000;
pub const IS_SHORT_TERM: u32 = 0x2000_0000;
/// `BATTERY_UNKNOWN_CAPACITY`, `BATTERY_UNKNOWN_RATE` and `BATTERY_UNKNOWN_TIME` (poclass.h).
pub const UNKNOWN_CAPACITY: u32 = 0xFFFF_FFFF;
pub const UNKNOWN_RATE: u32 = 0x8000_0000;
pub const UNKNOWN_TIME: u32 = 0xFFFF_FFFF;
/// Win32 codes of `DeviceIoControl` and `CreateFileW`: ERROR_FILE_NOT_FOUND, ERROR_ACCESS_DENIED,
/// ERROR_INVALID_FUNCTION (STATUS_INVALID_DEVICE_REQUEST), ERROR_NOT_SUPPORTED, ERROR_INVALID_PARAMETER,
/// ERROR_INSUFFICIENT_BUFFER (STATUS_BUFFER_TOO_SMALL), ERROR_NO_SUCH_DEVICE (STATUS_NO_SUCH_DEVICE: an empty slot,
/// or a tag that is no longer the battery's), ERROR_INVALID_USER_BUFFER (STATUS_INVALID_BUFFER_SIZE).
pub const FILE_NOT_FOUND: u32 = 2;
pub const ACCESS_DENIED: u32 = 5;
pub const INVALID_FUNCTION: u32 = 1;
pub const NOT_SUPPORTED: u32 = 50;
pub const INVALID_PARAMETER: u32 = 87;
pub const INSUFFICIENT_BUFFER: u32 = 122;
pub const NO_SUCH_DEVICE: u32 = 433;
pub const INVALID_USER_BUFFER: u32 = 1784;
/// The refusal codes a driver may give for a query it does not answer (`perfy_win::battery::refused`).
pub const REFUSALS: [u32; 5] = [
    INVALID_FUNCTION,
    NOT_SUPPORTED,
    INVALID_PARAMETER,
    INSUFFICIENT_BUFFER,
    INVALID_USER_BUFFER,
];

/// The reply of one query: its bytes, or the Win32 error code the call failed with.
pub type Reply = Result<Vec<u8>, u32>;

/// One battery interface. `tags[k]` is what the tag query of the k-th open answers (the last one repeats): a tag
/// (0 is `BATTERY_TAG_INVALID`) or an error code (433: no battery in the slot; another code: the open fails). A
/// query made after the k-th open finds the battery of `tags[k + 1]` in the slot: a list of two tags is a battery
/// swapped right after the first open, whose queries with the old tag fail with 433.
#[derive(Debug)]
pub struct Slot {
    pub tags: Vec<Result<u32, u32>>,
    pub information: Reply,
    pub name: Reply,
    pub maker: Reply,
    opens: Cell<usize>,
}

impl Slot {
    pub fn new(tags: &[Result<u32, u32>], information: Reply, name: Reply, maker: Reply) -> Slot {
        Slot {
            tags: tags.to_vec(),
            information,
            name,
            maker,
            opens: Cell::new(0),
        }
    }

    /// A battery that keeps its tag and answers every query.
    pub fn battery(tag: u32, information: Vec<u8>, name: &str, maker: &str) -> Slot {
        Slot::new(&[Ok(tag)], Ok(information), Ok(wide(name)), Ok(wide(maker)))
    }

    fn tag_at(&self, k: usize) -> Result<u32, u32> {
        let last = self.tags.len().saturating_sub(1);
        self.tags
            .get(k.min(last))
            .copied()
            .unwrap_or(Err(NO_SUCH_DEVICE))
    }

    /// How many times the interface was opened.
    pub fn opens(&self) -> usize {
        self.opens.get()
    }

    /// Opens the interface as `perfy_win::battery::Battery::open` does: the tag query's reply goes through
    /// `battery::tag_answer`.
    pub fn open(&self) -> Result<Option<Battery<'_>>, Error> {
        let k = self.opens.get();
        self.opens.set(k.saturating_add(1));
        let reply = match self.tag_at(k) {
            Err(ACCESS_DENIED) => return Err(Error::win32("CreateFileW", ACCESS_DENIED)),
            Err(code) => Err(Error::win32("DeviceIoControl", code)),
            Ok(tag) => Ok(tag.to_le_bytes().to_vec()),
        };
        Ok(
            battery::tag_answer(reply.as_deref().map_err(Clone::clone))?.map(|tag| Battery {
                slot: self,
                tag,
                opened: k,
            }),
        )
    }
}

/// An open battery of a [`Slot`].
#[derive(Debug)]
pub struct Battery<'a> {
    slot: &'a Slot,
    tag: u32,
    opened: usize,
}

impl Battery<'_> {
    /// The reply of a query: 433 when the slot no longer holds the battery of this tag.
    fn reply(&self, reply: &Reply) -> Result<Vec<u8>, Error> {
        if self.slot.tag_at(self.opened.saturating_add(1)) != Ok(self.tag) {
            return Err(Error::win32("DeviceIoControl", NO_SUCH_DEVICE));
        }
        reply
            .clone()
            .map_err(|code| Error::win32("DeviceIoControl", code))
    }
}

impl OpenBattery for Battery<'_> {
    fn information(&self) -> Result<Info, Error> {
        battery::parse_information(&self.reply(&self.slot.information)?)
    }

    fn device_name(&self) -> Result<String, Error> {
        Ok(battery::parse_name(&self.reply(&self.slot.name)?))
    }

    fn maker(&self) -> Result<String, Error> {
        Ok(battery::parse_name(&self.reply(&self.slot.maker)?))
    }
}

/// A battery string as the driver writes it: UTF-16LE, NUL-terminated, in a 256-byte reply.
pub fn wide(s: &str) -> Vec<u8> {
    let mut b: Vec<u8> = s.encode_utf16().flat_map(u16::to_le_bytes).collect();
    b.resize(battery::NAME_UNITS * 2, 0);
    b
}

/// A `BATTERY_INFORMATION` reply: capabilities, technology 1 (rechargeable), chemistry, design and full-charge
/// capacity, cycle count (the default alert levels and critical bias left 0).
pub fn information(
    capabilities: u32,
    chemistry: &[u8; 4],
    design: u32,
    full: u32,
    cycles: u32,
) -> Vec<u8> {
    let mut b = Vec::with_capacity(INFORMATION_SIZE);
    b.extend(capabilities.to_le_bytes());
    b.extend([1, 0, 0, 0]);
    b.extend(chemistry);
    b.extend(design.to_le_bytes());
    b.extend(full.to_le_bytes());
    b.extend([0u8; 12]);
    b.extend(cycles.to_le_bytes());
    b
}

/// A `SYSTEM_BATTERY_STATE` reply: AcOnLine, BatteryPresent, Charging, Discharging, MaxCapacity,
/// RemainingCapacity, Rate, EstimatedTime (the alerts left 0).
pub fn state(flags: [bool; 4], max: u32, remaining: u32, rate: u32, time: u32) -> Vec<u8> {
    let mut b = Vec::with_capacity(STATE_SIZE);
    b.extend(flags.map(u8::from));
    b.extend([0u8; 4]);
    for v in [max, remaining, rate, time] {
        b.extend(v.to_le_bytes());
    }
    b.extend([0u8; 8]);
    b
}

/// One behaviour: the power status, the composite state's bytes and the battery interfaces.
#[derive(Debug)]
pub struct Behaviour {
    pub name: &'static str,
    pub status: SystemStatus,
    pub state: Vec<u8>,
    pub slots: Vec<Slot>,
}

impl Behaviour {
    /// The composite state, through its decoder.
    pub fn composite(&self) -> Result<BatteryState, Error> {
        battery::parse_battery_state(&self.state)
    }
}

fn status(ac_line: u8, battery_flag: u8, life_percent: u8) -> SystemStatus {
    SystemStatus {
        ac_line,
        battery_flag,
        life_percent,
        saver: 0,
    }
}

const ON_AC: [bool; 4] = [true, true, false, false];
const CHARGING: [bool; 4] = [true, true, true, false];
const DISCHARGING: [bool; 4] = [false, true, false, true];

/// A Li-ion laptop on battery: 80 %, 40.2 Wh left of 50.3 Wh, 12.5 W drawn, one battery of 57 Wh design, 412
/// cycles.
pub fn li_ion_laptop() -> Behaviour {
    Behaviour {
        name: "li-ion laptop",
        status: status(0, 1, 80),
        state: state(DISCHARGING, 50_310, 40_248, 12_500, 11_590),
        slots: vec![Slot::battery(
            0x11,
            information(SYSTEM_BATTERY, b"LION", 57_000, 50_310, 412),
            "Fixture 4-cell",
            "Cell maker",
        )],
    }
}

/// The same laptop whose driver refuses the two string queries (STATUS_INVALID_DEVICE_REQUEST); Perfy asks no
/// temperature or estimated time of the battery driver (the time comes from the power manager), so the strings are
/// the optional queries a driver can refuse besides the information.
pub fn names_refused() -> Behaviour {
    let mut b = li_ion_laptop();
    b.name = "names refused";
    b.slots = vec![Slot::new(
        &[Ok(0x12)],
        Ok(information(SYSTEM_BATTERY, b"LION", 57_000, 50_310, 412)),
        Err(INVALID_FUNCTION),
        Err(NOT_SUPPORTED),
    )];
    b
}

/// The laptop whose driver refuses `BatteryInformation` with `code` (one of [`REFUSALS`]; item 221 was
/// [`INVALID_USER_BUFFER`] for a 40-byte buffer); its strings answer.
pub fn information_refused(code: u32) -> Behaviour {
    let mut b = li_ion_laptop();
    b.name = "information refused";
    b.slots = vec![Slot::new(
        &[Ok(0x13)],
        Err(code),
        Ok(wide("Fixture 3-cell")),
        Ok(wide("Cell maker")),
    )];
    b
}

/// Every documented "unknown": the composite's remaining energy, rate, capacity and time, the charge (255 %), the
/// battery's design capacity (0), full-charge capacity (`BATTERY_UNKNOWN_CAPACITY`) and cycle count (0).
pub fn unknown_sentinels() -> Behaviour {
    Behaviour {
        name: "unknown sentinels",
        status: status(0, 1, 255),
        state: state(
            DISCHARGING,
            UNKNOWN_CAPACITY,
            UNKNOWN_CAPACITY,
            UNKNOWN_RATE,
            UNKNOWN_TIME,
        ),
        slots: vec![Slot::battery(
            0x14,
            information(SYSTEM_BATTERY, b"LiP ", 0, UNKNOWN_CAPACITY, 0),
            "Fixture pouch",
            "",
        )],
    }
}

/// Two system batteries (an internal one and a removable one, as some business laptops have), charging at 30 W:
/// capacities summed, no single cycle count.
pub fn two_batteries() -> Behaviour {
    Behaviour {
        name: "two batteries",
        status: status(1, 8, 62),
        state: state(CHARGING, 85_100, 52_762, 30_000, UNKNOWN_TIME),
        slots: vec![
            Slot::battery(
                0x21,
                information(SYSTEM_BATTERY, b"LiP ", 24_100, 21_300, 160),
                "Fixture internal",
                "Cell maker",
            ),
            Slot::new(
                &[Err(NO_SUCH_DEVICE)],
                Err(NO_SUCH_DEVICE),
                Err(NO_SUCH_DEVICE),
                Err(NO_SUCH_DEVICE),
            ),
            Slot::battery(
                0x22,
                information(SYSTEM_BATTERY, b"LION", 72_000, 63_800, 95),
                "Fixture removable",
                "Other maker",
            ),
        ],
    }
}

/// A desktop on a UPS (a short-term system battery, lead-acid), with a wireless mouse's HID battery (no
/// `BATTERY_SYSTEM_BATTERY`), on AC and full.
pub fn ups_desktop() -> Behaviour {
    Behaviour {
        name: "ups desktop",
        status: status(1, 1, 100),
        state: state(ON_AC, 90_000, 90_000, 0, UNKNOWN_TIME),
        slots: vec![
            Slot::battery(
                0x31,
                information(SYSTEM_BATTERY | IS_SHORT_TERM, b"PbAc", 90_000, 90_000, 0),
                "Fixture UPS",
                "UPS maker",
            ),
            Slot::battery(
                0x32,
                information(0, b"NiMH", 2_400, 2_100, 0),
                "Fixture mouse",
                "Mouse maker",
            ),
        ],
    }
}

/// A battery swapped right after the open: the information query with the old tag fails with 433, the reopen reads
/// the new tag and the new battery's information.
pub fn swapped_battery() -> Behaviour {
    let mut b = li_ion_laptop();
    b.name = "swapped battery";
    b.slots = vec![Slot::new(
        &[Ok(0x41), Ok(0x42)],
        Ok(information(SYSTEM_BATTERY, b"LION", 45_000, 44_100, 3)),
        Ok(wide("Fixture spare")),
        Ok(wide("Cell maker")),
    )];
    b
}

/// A battery removed right after the open, the composite already without it: the query fails with 433 and the
/// reopen finds the slot empty (433 to the tag query).
pub fn removed_battery() -> Behaviour {
    Behaviour {
        name: "removed battery",
        status: status(1, 128, 255),
        state: state([true, false, false, false], 0, 0, 0, 0),
        slots: vec![Slot::new(
            &[Ok(0x51), Err(NO_SUCH_DEVICE)],
            Ok(information(SYSTEM_BATTERY, b"LION", 57_000, 50_310, 412)),
            Ok(wide("Fixture 4-cell")),
            Ok(wide("Cell maker")),
        )],
    }
}

/// A laptop whose battery interface the service cannot open (ERROR_ACCESS_DENIED; sensors.md §18, LAP-D10): only
/// the power manager answers.
pub fn open_refused() -> Behaviour {
    let mut b = li_ion_laptop();
    b.name = "open refused";
    b.slots = vec![Slot::new(
        &[Err(ACCESS_DENIED)],
        Err(ACCESS_DENIED),
        Err(ACCESS_DENIED),
        Err(ACCESS_DENIED),
    )];
    b
}

/// Every behaviour, the information refused with each refusal code.
pub fn all() -> Vec<Behaviour> {
    let mut all = vec![
        li_ion_laptop(),
        names_refused(),
        unknown_sentinels(),
        two_batteries(),
        ups_desktop(),
        swapped_battery(),
        removed_battery(),
        open_refused(),
    ];
    all.extend(REFUSALS.map(information_refused));
    all
}
