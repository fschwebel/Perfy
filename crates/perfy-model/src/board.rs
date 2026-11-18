//! Decoders of the board and cooler sensor registers (M9.3, sensors.md §10 and §11): pure functions from the
//! register values a PawnIO module or the cooler's HID report returned to SI values. No hardware access here:
//! the broker's PawnIO helper reads the registers, the agent reads the cooler's reports, and both pass what they
//! read through these functions. A decoded value outside the physical range of its quantity is kept as read
//! (DEC-125: the collector stores it flagged IMPLAUSIBLE); only bytes that carry no reading (an open input, a
//! register or bus that does not answer, an invalid field) decode to `None`. Device detection judges a first
//! reading with [`plausible`] and the ranges of [`range`].
//!
//! - [`nct6687`]: the Nuvoton NCT6687D(-R) Super I/O behind its embedded controller's page, index and data ports
//!   (temperatures, input voltages, fan speeds and duties). The register map and the labels and factors of MSI's
//!   800-series boards are facts from public sources (LibreHardwareMonitor, MPL-2.0, and the Linux `nct6683` and
//!   out-of-tree `nct6687d` drivers, GPL-2.0; cited, no code taken), checked against HWiNFO on one board of that
//!   family (sensors.md §10.1).
//! - [`zen_thermal`]: Tctl and the per-CCD temperatures of AMD families 17h to 1Ah from their SMN registers
//!   (the register layout of Linux `k10temp`).
//! - [`intel_msr`]: the seven Intel MSRs read through the IntelMSR module (temperatures, throttle reasons, power
//!   limits, core VID; cpu-support.md §4.2), and Perfy's `cpu.throttle` mask.
//! - [`spd5118`]: the temperature sensor of a DDR5 SPD5118 hub (JEDEC JESD300-5; Linux `spd5118`).
//! - [`kraken`]: the status report of the NZXT Kraken coolers that share the Kraken 2023 layout (sensors.md §11;
//!   LibreHardwareMonitor's KrakenV3 logic, liquidctl and the Linux `nzxt-kraken3` driver). Perfy sends nothing to
//!   the cooler (DEC-105 Q6): there is no output-report encoder (SG5-F07, SG5-F21).

/// Physical ranges (inclusive) of the decoded quantities, for device detection ([`plausible`]); the decoders keep
/// a value outside them as read, never clamped.
pub mod range {
    /// Temperatures of motherboard thermistors, CPU dies and DIMMs, °C.
    pub const TEMPERATURE: (f32, f32) = (-55.0, 150.0);
    /// Monitored supply voltages after the board's dividers, V (+12 V is the largest).
    pub const VOLTAGE: (f32, f32) = (0.0, 20.0);
    /// Fan and pump speeds, revolutions per minute.
    pub const SPEED: (f32, f32) = (0.0, 30_000.0);
    /// Fan and pump duties, as a ratio.
    pub const DUTY: (f32, f32) = (0.0, 1.0);
}

/// Whether `value` is finite and within `(lo, hi)` (inclusive): what device detection asks of a first reading.
pub fn plausible(value: f32, (lo, hi): (f32, f32)) -> bool {
    value.is_finite() && (lo..=hi).contains(&value)
}

/// Nuvoton NCT6687D(-R) (sensors.md §10, LpcIO module).
pub mod nct6687 {
    use std::collections::BTreeMap;

    /// The configuration ports of the two Super I/O slots (index port; data at +1).
    pub const CONFIG_PORTS: [u16; 2] = [0x2E, 0x4E];
    /// The key that enters the Nuvoton configuration mode, written twice to the index port.
    pub const ENTER_KEY: u8 = 0x87;
    /// The key that leaves it.
    pub const EXIT_KEY: u8 = 0xAA;
    /// Configuration registers: chip ID (word at 0x20-0x21), logical device select, base address (word at 0x60).
    pub const CHIP_ID_REGISTER: u8 = 0x20;
    pub const DEVICE_SELECT_REGISTER: u8 = 0x07;
    pub const BASE_ADDRESS_REGISTER: u8 = 0x60;
    /// The hardware-monitor logical device.
    pub const MONITOR_DEVICE: u8 = 0x0B;
    /// The chip ID byte of the NCT6687D (the revision byte follows: 0x92 here, M0b).
    pub const CHIP_ID: u8 = 0xD5;
    /// Offsets of the embedded controller's ports from the monitor base address.
    pub const PAGE_PORT: u16 = 4;
    pub const INDEX_PORT: u16 = 5;
    pub const DATA_PORT: u16 = 6;
    /// The page register's idle value: the controller is free, and the value that releases it after a read.
    pub const PAGE_FREE: u8 = 0xFF;

    /// Whether the chip ID word (ID byte, then revision) is an NCT6687D.
    pub fn is_nct6687(id_word: u16) -> bool {
        id_word >> 8 == u16::from(CHIP_ID)
    }

    /// Whether `base` is a usable monitor base address: 8-byte aligned, above the fixed ISA range, not the PCI
    /// configuration ports, and not all ones.
    pub fn valid_base(base: u16) -> bool {
        base & 7 == 0 && base >= 0x100 && base != 0xFFF8 && !(0x0CF8..=0x0CFF).contains(&base)
    }

    /// One temperature input: its register (the integer °C, two's complement; the half degree in bit 7 of the
    /// next byte) and the board's name for it, `None` where no public source and no reference reading name it.
    #[derive(Debug, Clone, Copy, PartialEq)]
    pub struct Temperature {
        pub register: u16,
        pub label: Option<&'static str>,
    }

    /// One monitored voltage input: its register (millivolts / 16 in the first byte, the low 4 bits in the high
    /// nibble of the next), the board's divider factor and the board's name for it.
    #[derive(Debug, Clone, Copy, PartialEq)]
    pub struct VoltageInput {
        pub register: u16,
        pub factor: f32,
        pub label: Option<&'static str>,
    }

    /// One fan header: its speed register (rpm, big endian over two bytes), its duty register (0-255) when the
    /// duty can be read on page 1, and the header's name. A header's speed and duty share one entity
    /// (`chip/nct6687d-r.fan<i>`), so they are one row of the table, never two parallel lists (BC-276).
    #[derive(Debug, Clone, Copy, PartialEq)]
    pub struct Fan {
        pub register: u16,
        pub duty: Option<u16>,
        pub label: Option<&'static str>,
    }

    /// Which registers a board uses, with their factors and names in one table: an input's index in these lists
    /// is its number in the entity names (`chip/nct6687d-r.temp<i>`, sensors.md §15), so an input keeps its
    /// index when the table is corrected and new inputs are appended. A `None` entry is a number the profile does
    /// not read (an input removed from the table, or one whose register meaning differs on the profile's boards):
    /// it stays in the list so that the inputs after it keep their numbers (item 309, ING-01, ING-04).
    #[derive(Debug, Clone, Copy, PartialEq)]
    pub struct Profile {
        pub name: &'static str,
        /// The boards whose register layout the profile follows, for the helper's status (`MSI 800-series`).
        pub layout: &'static str,
        pub temperatures: &'static [Option<Temperature>],
        pub voltages: &'static [Option<VoltageInput>],
        pub fans: &'static [Option<Fan>],
    }

    const fn t(register: u16, label: &'static str) -> Option<Temperature> {
        Some(Temperature {
            register,
            label: Some(label),
        })
    }

    const fn t_(register: u16) -> Option<Temperature> {
        Some(Temperature {
            register,
            label: None,
        })
    }

    const fn v(register: u16, factor: f32, label: &'static str) -> Option<VoltageInput> {
        Some(VoltageInput {
            register,
            factor,
            label: Some(label),
        })
    }

    const fn v_(register: u16) -> Option<VoltageInput> {
        Some(VoltageInput {
            register,
            factor: 1.0,
            label: None,
        })
    }

    const fn f(register: u16, duty: Option<u16>, label: &'static str) -> Option<Fan> {
        Some(Fan {
            register,
            duty,
            label: Some(label),
        })
    }

    /// An input number the profile does not read (see [`Profile`]).
    const fn gap<T>() -> Option<T> {
        None
    }

    /// The chipsets of MSI's 800-series boards, the family whose layout [`MSI`] follows: AMD AM5 X870E, X870,
    /// B850 and B840; Intel LGA1851 Z890, B860 and H810.
    pub const MSI_800_CHIPSETS: &[&str] =
        &["X870E", "X870", "B850", "B840", "Z890", "B860", "H810"];

    /// Whether the SMBIOS board product of an MSI board names an 800-series chipset ([`MSI_800_CHIPSETS`]) as a
    /// whole word, alone or with the form-factor letter M or I (`PRO B850M-A WIFI`, `MPG Z890I EDGE TI WIFI`), in
    /// any case: the boards whose input names follow the layout checked against HWiNFO (BC-287). The caller checks
    /// that the board is MSI's.
    pub fn msi_800_series(product: &str) -> bool {
        product
            .split(|c: char| !c.is_ascii_alphanumeric())
            .any(|word| {
                let word = word.to_ascii_uppercase();
                MSI_800_CHIPSETS.iter().any(|chipset| {
                    word.strip_prefix(chipset)
                        .is_some_and(|rest| matches!(rest, "" | "M" | "I"))
                })
            })
    }

    /// The MSI AM5 and LGA1851 800-series boards with the NCT6687D-R mapping (chip ID 0xD592), sensors.md §10.1.
    /// Checked against HWiNFO on one board of that family (staged batch 2026-10-06): the factor applies to the
    /// register's millivolts, and only +12 V (x12), +5 V (x5) and CPU VDDIO (x2) are divided; the Vcore, VREF,
    /// VTT and VBAT inputs sit at the registers the comparison found, which differ from LibreHardwareMonitor's
    /// names for the same registers. The system fans read at 0x15E down to 0x154 (LibreHardwareMonitor's
    /// NCT6687DR mapping and the `nct6687d` driver's `msi_alt1` list of 800-series boards); their duties are on EC
    /// page 0x0E, which Perfy does not select (DEC-107), so only CPU_FAN1 and PUMP_SYS1 have a duty. Inputs
    /// without a name read in the batch but are not shown by HWiNFO (temperatures 4-10 read 0; voltages 5-7 and
    /// 10), or were added to find HWiNFO's 3VSB and AVSB (voltages 14-15 at 0x132 and 0x134) *(unverified: the
    /// system-fan registers and the added inputs until the next staged batch)*. Not read (item 309, ING-01): the
    /// temperatures 11-15 at 0x116-0x11E, added to find HWiNFO's T15, and the voltage 13 at 0x13C, which read 0 in
    /// the batch of 2026-10-06 and in every stored sample from 2026-11-08 to 2026-11-16; voltage 13 stays a gap so
    /// that voltages 14 and 15 keep their numbers.
    pub const MSI: Profile = Profile {
        name: "nct6687d-r",
        layout: "MSI 800-series",
        temperatures: &[
            t(0x100, "CPU"),
            t(0x102, "System"),
            t(0x104, "VRM MOS"),
            t(0x106, "Chipset"),
            t_(0x108),
            t_(0x10A),
            t_(0x10C),
            t_(0x10E),
            t_(0x110),
            t_(0x112),
            t_(0x114),
        ],
        voltages: &[
            v(0x120, 12.0, "+12 V"),
            v(0x122, 5.0, "+5 V"),
            v(0x124, 1.0, "CPU SoC"),
            v(0x126, 2.0, "CPU VDDIO"),
            v(0x128, 1.0, "Vcore"),
            v_(0x12A),
            v_(0x12C),
            v_(0x12E),
            v(0x130, 1.0, "+3.3 V"),
            v(0x13A, 1.0, "VREF"),
            v_(0x13E),
            v(0x136, 1.0, "VTT"),
            v(0x138, 1.0, "VBAT"),
            gap(),
            v_(0x132),
            v_(0x134),
        ],
        fans: &[
            f(0x140, Some(0x160), "CPU_FAN1"),
            f(0x142, Some(0x161), "PUMP_SYS1"),
            f(0x15E, None, "SYS_FAN1"),
            f(0x15C, None, "SYS_FAN2"),
            f(0x15A, None, "SYS_FAN3"),
            f(0x158, None, "SYS_FAN4"),
            f(0x156, None, "SYS_FAN5"),
            f(0x154, None, "SYS_FAN6"),
        ],
    };

    /// Any other NCT6687D board (item 309, ING-04): only the inputs whose register meaning is the chip's, not the
    /// board's, under the numbers and names they have in [`MSI`], so that a series keeps its entity whatever the
    /// layout. Temperatures: the eleven channels of [`MSI`] (the chip gives each register's encoding; no divider).
    /// Voltages: +12 V at 0x120 (x12) and +5 V at 0x122 (x5), the chip-level factors LibreHardwareMonitor applies to
    /// every NCT6687D; the other channels carry the sources and dividers each board's firmware selects (its per-board
    /// corrections change their names and factors, sensors.md §10.1), so they are not read until a board's layout
    /// is checked. Fans: CPU_FAN1 and PUMP_SYS1 with their duties at 0x160 and 0x161, as on [`MSI`], and the system
    /// fans at 0x144-0x14E, LibreHardwareMonitor's generic NCT6687D mapping (the 800-series boards moved them to
    /// 0x154-0x15E); their duties are not read *(unverified: no such board in Perfy's data)*.
    pub const GENERIC: Profile = Profile {
        name: "nct6687d",
        layout: "generic",
        temperatures: MSI.temperatures,
        voltages: &[v(0x120, 12.0, "+12 V"), v(0x122, 5.0, "+5 V")],
        fans: &[
            f(0x140, Some(0x160), "CPU_FAN1"),
            f(0x142, Some(0x161), "PUMP_SYS1"),
            f(0x144, None, "SYS_FAN1"),
            f(0x146, None, "SYS_FAN2"),
            f(0x148, None, "SYS_FAN3"),
            f(0x14A, None, "SYS_FAN4"),
            f(0x14C, None, "SYS_FAN5"),
            f(0x14E, None, "SYS_FAN6"),
        ],
    };

    /// The inputs both layouts read alike, for a board whose SMBIOS product cannot be read (security review of item
    /// 309, L2): [`GENERIC`]'s system fans at 0x144-0x14E read 0 on an 800-series board while its fans turn (they
    /// sit at 0x154-0x15E there), and [`MSI`]'s read whatever the other boards hold there, so without the product
    /// neither is read. The eleven temperatures, +12 V and +5 V, CPU_FAN1 and PUMP_SYS1 with their duties, under
    /// their numbers and names in [`MSI`] (32 registers).
    pub const COMMON: Profile = Profile {
        name: "nct6687d",
        layout: "common",
        temperatures: MSI.temperatures,
        voltages: GENERIC.voltages,
        fans: &[
            f(0x140, Some(0x160), "CPU_FAN1"),
            f(0x142, Some(0x161), "PUMP_SYS1"),
        ],
    };

    /// Whether an SMBIOS board product carries MSI's MS code, `(MS-7E49)` (upper case, white space ignored; the
    /// test of `perfy_analyze::advice::boards::ms_code`): the mark of an MSI board.
    pub fn has_ms_code(product: &str) -> bool {
        let key: String = product
            .chars()
            .filter(|c| !c.is_ascii_whitespace())
            .map(|c| c.to_ascii_uppercase())
            .collect();
        key.split_once("(MS-").is_some_and(|(_, rest)| {
            let code = rest.get(..4);
            rest.get(4..5) == Some(")")
                && code.is_some_and(|c| c.bytes().all(|b| b.is_ascii_alphanumeric()))
        })
    }

    /// Whether the SMBIOS board product is an MSI board ([`has_ms_code`]) of the 800-series family
    /// ([`msi_800_series`]): the boards read with [`MSI`], and whose input names the window gives as checked
    /// (BC-287).
    pub fn msi_800_board(product: &str) -> bool {
        has_ms_code(product) && msi_800_series(product)
    }

    /// The profile of a board from its SMBIOS board product (item 309, ING-04): [`MSI`] on an MSI 800-series board
    /// ([`msi_800_board`]), [`COMMON`] when the product cannot be read (security review of item 309, L2) or names an
    /// 800-series chipset without an MS code (N2: it may be such a board under another product string, whose system
    /// fans [`GENERIC`] would read as 0 rpm at 0x144-0x14E), and [`GENERIC`] on any other board.
    pub fn profile_for(product: Option<&str>) -> &'static Profile {
        match product {
            Some(p) if msi_800_board(p) => &MSI,
            Some(p) if msi_800_series(p) => &COMMON,
            Some(_) => &GENERIC,
            None => &COMMON,
        }
    }

    /// One EC read of a Super I/O cycle ([`Profile::reads`]).
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub struct EcRead {
        pub register: u16,
        /// The second read of a two-byte input's high byte, after its low byte.
        pub again: bool,
    }

    /// The bytes of one cycle (`first`: each register's first read; `again`: the high bytes read again after
    /// their low byte) with every two-byte input left out whose high byte read differently the second time, or was
    /// not read again (item 309, ING-10): its two bytes may come from two different values, and the input is
    /// absent for the cycle. An input whose high byte read the same both times holds one value: a value that
    /// changed between the first two reads changed only in its low byte, and one that changed after them is the
    /// earlier value whole. Duty bytes (one byte each) are kept as read.
    pub fn untorn(
        profile: &Profile,
        first: &BTreeMap<u16, u8>,
        again: &BTreeMap<u16, u8>,
    ) -> BTreeMap<u16, u8> {
        let mut out = first.clone();
        for r in profile.pairs() {
            let agree = first.get(&r).is_some_and(|hi| again.get(&r) == Some(hi));
            if !agree {
                out.remove(&r);
                if let Some(lo) = r.checked_add(1) {
                    out.remove(&lo);
                }
            }
        }
        out
    }

    /// Most inputs of one kind a profile may name (the broker record carries at most 16 values per group).
    pub const MAX_INPUTS: usize = 16;

    impl Profile {
        /// Every EC register (one byte each) the profile reads, in ascending order without repeats: the helper's
        /// whole read list for one cycle.
        pub fn registers(&self) -> Vec<u16> {
            let pair = |r: u16| [r, r.saturating_add(1)];
            let mut out: Vec<u16> = self
                .pairs()
                .flat_map(pair)
                .chain(self.fans.iter().flatten().filter_map(|f| f.duty))
                .collect();
            out.sort_unstable();
            out.dedup();
            out
        }

        /// The EC reads of one cycle, in order (item 309, ING-10): each two-byte input's high byte, its low byte
        /// and its high byte again, the inputs in ascending register order, then the duty registers. The EC
        /// updates a value between two reads of the helper, so the two bytes of one input can come from two
        /// different values (a torn read: +12 V read 11.904 V between readings of 12.096 V on 2026-11-14, the high
        /// byte of 1 007 mV joined to the low byte of 1 008 mV); the second read of the high byte tells it
        /// ([`untorn`]).
        pub fn reads(&self) -> Vec<EcRead> {
            let mut pairs: Vec<u16> = self.pairs().collect();
            pairs.sort_unstable();
            pairs.dedup();
            let mut duties: Vec<u16> = self.fans.iter().flatten().filter_map(|f| f.duty).collect();
            duties.sort_unstable();
            duties.dedup();
            let read = |register, again| EcRead { register, again };
            pairs
                .into_iter()
                .flat_map(|r| {
                    [
                        read(r, false),
                        read(r.saturating_add(1), false),
                        read(r, true),
                    ]
                })
                .chain(duties.into_iter().map(|r| read(r, false)))
                .collect()
        }

        /// The first register of every two-byte input the profile reads (temperatures, voltages, fan speeds), in
        /// table order.
        pub fn pairs(&self) -> impl Iterator<Item = u16> + '_ {
            self.temperatures
                .iter()
                .flatten()
                .map(|t| t.register)
                .chain(self.voltages.iter().flatten().map(|v| v.register))
                .chain(self.fans.iter().flatten().map(|f| f.register))
        }

        /// Whether the profile is well formed: at most [`MAX_INPUTS`] inputs per kind, registers in the monitor
        /// page 1 (0x100-0x1FF), no register used by two inputs, finite positive dividers, names unique per kind.
        pub fn is_valid(&self) -> bool {
            let in_page = |r: u16| (0x100..=0x1FE).contains(&r);
            let mut bytes: Vec<u16> = self
                .pairs()
                .flat_map(|r| [r, r.saturating_add(1)])
                .chain(self.fans.iter().flatten().filter_map(|f| f.duty))
                .collect();
            let count = bytes.len();
            bytes.sort_unstable();
            bytes.dedup();
            let unique = |labels: Vec<&str>| {
                let mut sorted = labels.clone();
                sorted.sort_unstable();
                sorted.dedup();
                sorted.len() == labels.len()
            };
            [
                self.temperatures.len(),
                self.voltages.len(),
                self.fans.len(),
            ]
            .iter()
            .all(|&n| n <= MAX_INPUTS)
                && bytes.len() == count
                && self
                    .temperatures
                    .iter()
                    .flatten()
                    .all(|t| in_page(t.register))
                && self
                    .fans
                    .iter()
                    .flatten()
                    .all(|f| in_page(f.register) && f.duty.is_none_or(in_page))
                && self
                    .voltages
                    .iter()
                    .flatten()
                    .all(|v| in_page(v.register) && v.factor.is_finite() && v.factor > 0.0)
                && unique(
                    self.temperatures
                        .iter()
                        .flatten()
                        .filter_map(|t| t.label)
                        .collect(),
                )
                && unique(
                    self.voltages
                        .iter()
                        .flatten()
                        .filter_map(|v| v.label)
                        .collect(),
                )
                && unique(self.fans.iter().flatten().filter_map(|f| f.label).collect())
        }
    }

    /// The integer byte of an open (unconnected) temperature input: -128 °C.
    const OPEN_INPUT: u8 = 0x80;

    /// A temperature from its two bytes: `int` (°C, two's complement) and bit 7 of `frac` (+0.5 °C); `None` for
    /// an open input (-128 °C). Any other value is kept as read, inside the range or not (DEC-125).
    pub fn temperature(int: u8, frac: u8) -> Option<f32> {
        if int == OPEN_INPUT {
            return None;
        }
        let whole = f32::from(int.cast_signed());
        let half = if frac & 0x80 != 0 { 0.5 } else { 0.0 };
        Some(whole + half)
    }

    /// A voltage from its two bytes (16 mV per unit of `hi`, 1 mV per unit of `lo >> 4`) times `factor`, as read
    /// (DEC-125).
    pub fn voltage(hi: u8, lo: u8, factor: f32) -> f32 {
        let millivolts = u16::from(hi) * 16 + u16::from(lo >> 4);
        f32::from(millivolts) * 0.001 * factor
    }

    /// A fan speed from its two bytes, big endian rpm, as read (DEC-125).
    pub fn fan_speed(hi: u8, lo: u8) -> f32 {
        f32::from(u16::from_be_bytes([hi, lo]))
    }

    /// A fan duty from its byte (255 is 100 %).
    pub fn duty(raw: u8) -> f32 {
        f32::from(raw) / 255.0
    }

    /// The decoded inputs of one read cycle, in profile order (`fan_duties` in fan order, `None` for a header
    /// without a duty register); an input whose bytes were not read, that the profile does not read (a gap), or
    /// that carries no reading (an open temperature input, both bytes 0xFF, both bytes 0x00 on an input without a
    /// name) is `None`. A value outside its physical range is kept (DEC-125).
    #[derive(Debug, Clone, PartialEq, Default)]
    pub struct Readings {
        pub temperatures: Vec<Option<f32>>,
        pub voltages: Vec<Option<f32>>,
        pub fan_speeds: Vec<Option<f32>>,
        pub fan_duties: Vec<Option<f32>>,
    }

    /// Whether the bytes read of a register image are all 0xFF (at least one read): what a monitor whose I/O
    /// range stopped answering returns (a floating bus). Such an image is not a reading (SG5-F05).
    pub fn is_floating(profile: &Profile, byte: impl Fn(u16) -> Option<u8>) -> bool {
        let mut read = 0usize;
        let all_ones = profile
            .registers()
            .into_iter()
            .filter_map(&byte)
            .inspect(|_| read = read.saturating_add(1))
            .all(|b| b == 0xFF);
        all_ones && read > 0
    }

    /// The names of the ATX supply rails a profile may monitor (item 309, ING-05).
    pub const ATX_RAILS: [&str; 3] = ["+12 V", "+5 V", "+3.3 V"];

    /// Whether every ATX rail the profile names ([`ATX_RAILS`]: vin0, vin1 and vin8 on [`MSI`]) was read and
    /// decodes to 0 V, the profile naming at least one: such an image is not a reading (item 309, ING-05, the
    /// mirror of SG5-F05's all-ones rule), since a running board never has its ATX rails at 0 V. An EC that
    /// answers the page handshake while its monitor registers read 0x00 (while it restarts its monitor after a
    /// reset or a resume, for example) would give it, with 0 °C on every temperature and 0 rpm on every fan, all
    /// inside their ranges. One rail at 0 V beside rails that read is kept as read (DEC-125); an image in which a
    /// rail was not read (a cycle the EC cut short) is not judged.
    pub fn rails_at_zero(profile: &Profile, byte: impl Fn(u16) -> Option<u8>) -> bool {
        let rails: Vec<VoltageInput> = profile
            .voltages
            .iter()
            .flatten()
            .filter(|v| v.label.is_some_and(|l| ATX_RAILS.contains(&l)))
            .copied()
            .collect();
        // 0 mV: the high byte 0 and no millivolt in the high nibble of the low byte ([`voltage`]).
        !rails.is_empty()
            && rails.iter().all(|v| {
                let pair = byte(v.register).zip(v.register.checked_add(1).and_then(&byte));
                pair.is_some_and(|(hi, lo)| hi == 0 && lo >> 4 == 0)
            })
    }

    /// Decodes a register image (`byte(register)` gives a byte read in this cycle, `None` for one not read). A
    /// floating image ([`is_floating`]) decodes to no value at all: 0xFF would otherwise read as -0.5 °C,
    /// 4.095 V or 8.19 V and a 100 % duty, all plausible values (SG5-F05).
    ///
    /// A monitor can also stop answering part-way through a cycle (R3-F01): each two-byte input whose bytes both
    /// read 0xFF is absent, and when any did, so is each duty of 0xFF (it cannot be told from a floating byte;
    /// a duty below 0xFF was read while the monitor answered).
    ///
    /// A temperature or voltage input without a name whose bytes both read 0x00 is absent, not 0 °C or 0 V
    /// (item 309, ING-01): that is what an input with nothing connected reads (temperatures 4-15 and voltage 13 of
    /// the development board read so in every sample from 2026-11-08 to 2026-11-16), and an input without a name
    /// has no reading Perfy can check. A named input keeps a 0 (the ATX rails are judged on the whole image,
    /// [`rails_at_zero`]), and so does a fan header: 0 rpm is a stopped fan.
    pub fn decode(profile: &Profile, byte: impl Fn(u16) -> Option<u8>) -> Readings {
        if is_floating(profile, &byte) {
            return Readings {
                temperatures: vec![None; profile.temperatures.len()],
                voltages: vec![None; profile.voltages.len()],
                fan_speeds: vec![None; profile.fans.len()],
                fan_duties: vec![None; profile.fans.len()],
            };
        }
        let all_ones = |p: &(u8, u8)| *p == (0xFF, 0xFF);
        let raw = |r: u16| Some((byte(r)?, byte(r.checked_add(1)?)?));
        let pair = |r: u16| raw(r).filter(|p| !all_ones(p));
        // An input without a name reads 0x00 0x00 when nothing is connected to it.
        let named_or_read = |label: Option<&str>, p: &(u8, u8)| label.is_some() || *p != (0, 0);
        let floated = profile
            .pairs()
            .any(|r| raw(r).is_some_and(|p| all_ones(&p)));
        Readings {
            temperatures: profile
                .temperatures
                .iter()
                .map(|t| {
                    let t = (*t)?;
                    pair(t.register)
                        .filter(|p| named_or_read(t.label, p))
                        .and_then(|(a, b)| temperature(a, b))
                })
                .collect(),
            voltages: profile
                .voltages
                .iter()
                .map(|v| {
                    let v = (*v)?;
                    pair(v.register)
                        .filter(|p| named_or_read(v.label, p))
                        .map(|(a, b)| voltage(a, b, v.factor))
                })
                .collect(),
            fan_speeds: profile
                .fans
                .iter()
                .map(|f| pair((*f)?.register).map(|(a, b)| fan_speed(a, b)))
                .collect(),
            fan_duties: profile
                .fans
                .iter()
                .map(|f| {
                    byte((*f)?.duty?)
                        .filter(|&b| !(floated && b == 0xFF))
                        .map(duty)
                })
                .collect(),
        }
    }
}

/// AMD families 17h to 1Ah: the SMN thermal registers (sensors.md §10, AMDFamily17 module; Linux `k10temp`).
pub mod zen_thermal {
    /// `THM_TCON_CUR_TMP`: the reported temperature control value (Tctl).
    pub const TCTL_REGISTER: u32 = 0x0005_9800;
    /// Most CCD temperature registers read (k10temp reads up to 8 on these parts).
    pub const MAX_CCDS: usize = 8;
    /// Bit 11 of a CCD register: the reading is valid (the CCD exists and is powered).
    const CCD_VALID: u32 = 1 << 11;

    /// Tctl from `THM_TCON_CUR_TMP`: bits 31-21 in steps of 0.125 °C, minus 49 °C when the range-select bit 19
    /// is set or both temperature-select bits 17-16 are set. `None` for an all-ones register (the SMN read did
    /// not answer, SG5-F05) and for a register whose bits 31-21 are all 0 (item 309, ING-06: 0.000 °C, or
    /// -49 °C with the offset, is what a register that was not filled reads; the Ryzen Master helper drops a Tctl
    /// of 0 for the same metric, DEC-220); any other value is kept as read (DEC-125).
    pub fn tctl(reg: u32) -> Option<f32> {
        if reg == u32::MAX || reg >> 21 == 0 {
            return None;
        }
        let raw = f32::from(u16::try_from(reg >> 21).unwrap_or(u16::MAX)) * 0.125;
        let shifted = reg & (1 << 19) != 0 || reg & (3 << 16) == 3 << 16;
        Some(if shifted { raw - 49.0 } else { raw })
    }

    /// One layout of the CCD temperature registers: the CPUs it applies to, its offset from [`TCTL_REGISTER`], and
    /// whether Perfy has checked it on such a CPU (cpu-support.md §3.2).
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub struct CcdLayout {
        pub name: &'static str,
        pub family: u32,
        /// First and last model (inclusive).
        pub models: (u32, u32),
        pub offset: u32,
        /// Checked against another tool's readings on such a CPU. An unchecked layout is never read: the CPU gets
        /// Tctl only (`CcdLayoutNotChecked`) until a tester report (T8) checks it, the offset is checked at the
        /// source, and the allow-list admits it.
        pub checked: bool,
    }

    /// The known layouts, as recalled from Linux `k10temp` *(unverified: each row is checked at the source and
    /// against HWiNFO by a tester, T8, before its flag is set)*. Zen 5 desktop (family 1Ah models 40h-4Fh, Granite
    /// Ridge, this machine's 9950X3D) uses 0x308 as Zen 4 desktop *(the per-CCD readings are compared with Tctl at
    /// the staged batch)*. APUs, Zen 1 and Zen+ have no row: Tctl only.
    pub const CCD_LAYOUTS: [CcdLayout; 5] = [
        CcdLayout {
            name: "Zen 2 Threadripper 3000 (Castle Peak)",
            family: 0x17,
            models: (0x31, 0x31),
            offset: 0x154,
            checked: false,
        },
        CcdLayout {
            name: "Zen 2 desktop (Matisse)",
            family: 0x17,
            models: (0x71, 0x71),
            offset: 0x154,
            checked: false,
        },
        CcdLayout {
            name: "Zen 3 desktop (Vermeer)",
            family: 0x19,
            models: (0x21, 0x21),
            offset: 0x154,
            checked: false,
        },
        CcdLayout {
            name: "Zen 4 desktop (Raphael)",
            family: 0x19,
            models: (0x61, 0x61),
            offset: 0x308,
            checked: false,
        },
        CcdLayout {
            name: "Zen 5 desktop (Granite Ridge)",
            family: 0x1A,
            models: (0x40, 0x4F),
            offset: 0x308,
            checked: true,
        },
    ];

    /// The layout row of a CPU of `family` and `model`, checked or not; `None` for a CPU without one.
    pub fn ccd_layout(family: u32, model: u32) -> Option<CcdLayout> {
        CCD_LAYOUTS
            .iter()
            .find(|l| l.family == family && (l.models.0..=l.models.1).contains(&model))
            .copied()
    }

    /// The offset of the CCD temperature registers from [`TCTL_REGISTER`] for a CPU of `family` and `model`;
    /// `None` where Perfy has not checked the layout (only Tctl is read then).
    pub fn ccd_offset(family: u32, model: u32) -> Option<u32> {
        ccd_layout(family, model)
            .filter(|l| l.checked)
            .map(|l| l.offset)
    }

    /// The SMN address of CCD `ccd`'s temperature register (`ccd` < [`MAX_CCDS`]).
    pub fn ccd_register(offset: u32, ccd: usize) -> Option<u32> {
        let ccd = u32::try_from(ccd)
            .ok()
            .filter(|&c| (c as usize) < MAX_CCDS)?;
        TCTL_REGISTER.checked_add(offset)?.checked_add(ccd * 4)
    }

    /// A CCD temperature: bits 10-0 in steps of 0.125 °C minus 49 °C, when the valid bit 11 is set and the
    /// register is not all ones (the SMN read did not answer, SG5-F05); kept as read otherwise (DEC-125).
    pub fn ccd_temperature(reg: u32) -> Option<f32> {
        if reg & CCD_VALID == 0 || reg == u32::MAX {
            return None;
        }
        let raw = f32::from(u16::try_from(reg & 0x7FF).unwrap_or(u16::MAX)) * 0.125;
        Some(raw - 49.0)
    }
}

/// Intel model-specific registers read through the PawnIO IntelMSR module (cpu-support.md §4.2 and §4.3; Intel SDM
/// volumes 3B and 4, bit positions from offline knowledge *(unverified per model; tester check T5)*). Pure
/// decoders of the 64-bit values `ioctl_read_msr` returns: Perfy never writes an MSR, so the sticky log bits (which
/// only a write clears) are never used. A decoded value outside its physical range is kept as read (DEC-125); an
/// all-ones value (what a bus or a read that did not answer returns elsewhere, SG5-F05) is not a reading.
pub mod intel_msr {
    /// `IA32_PERF_STATUS` (per core): the core voltage (VID) in bits 47:32.
    pub const PERF_STATUS: u32 = 0x198;
    /// `IA32_THERM_STATUS` (per core): the digital readout and the live throttle bits.
    pub const THERM_STATUS: u32 = 0x19C;
    /// `MSR_TEMPERATURE_TARGET` (package): TjMax and the TCC activation offset.
    pub const TEMPERATURE_TARGET: u32 = 0x1A2;
    /// `IA32_PACKAGE_THERM_STATUS` (package).
    pub const PACKAGE_THERM_STATUS: u32 = 0x1B1;
    /// `MSR_RAPL_POWER_UNIT` (package): the units of [`PKG_POWER_LIMIT`].
    pub const RAPL_POWER_UNIT: u32 = 0x606;
    /// `MSR_PKG_POWER_LIMIT` (package): PL1, PL2, Tau and the lock bit.
    pub const PKG_POWER_LIMIT: u32 = 0x610;
    /// `MSR_CORE_PERF_LIMIT_REASONS` (package on client parts *(scope unverified)*).
    pub const PERF_LIMIT_REASONS: u32 = 0x64F;
    /// The seven addresses Perfy reads, the whole IntelMSR allow-list (cpu-support.md §4.4).
    pub const ADDRESSES: [u32; 7] = [
        PERF_STATUS,
        THERM_STATUS,
        TEMPERATURE_TARGET,
        PACKAGE_THERM_STATUS,
        RAPL_POWER_UNIT,
        PKG_POWER_LIMIT,
        PERF_LIMIT_REASONS,
    ];

    /// The family 6 models whose seven MSRs Perfy reads: Alder Lake 97h, 9Ah, Raptor Lake B7h, BAh, BFh, Arrow
    /// Lake C5h, C6h (cpu-support.md §4.2, *model numbers unverified*); any other Intel model gets the architectural
    /// MSRs only. The broker's `intel_msr::model_listed` holds the same list (a broker test checks that both
    /// agree); the window reads this one for its hardware support card (ui.md §3.8.1).
    pub const LISTED_MODELS: [u32; 7] = [0x97, 0x9A, 0xB7, 0xBA, 0xBF, 0xC5, 0xC6];

    /// Whether a CPU of `family` and `model` is one of [`LISTED_MODELS`].
    pub fn model_listed(family: u32, model: u32) -> bool {
        family == 6 && LISTED_MODELS.contains(&model)
    }

    /// Whether the broker holds a pin for PawnIO's IntelMSR module, so that its PawnIO helper loads it (CP2-08A):
    /// false until the CP.2 gate takes the pin from the official release file (cpu-support.md §4.4). The window
    /// reads it for its hardware support card, which cannot link the broker; the CP.2 pin commit sets it to true,
    /// and the broker test `the_window_knows_whether_intel_msr_is_pinned` keeps the two equal.
    pub const MODULE_PINNED: bool = false;

    fn bit(v: u64, n: u32) -> bool {
        (v >> n) & 1 == 1
    }

    /// The bits `lo..=hi` of `v`, shifted down (`hi` < 64, `lo` <= `hi`).
    fn field(v: u64, hi: u32, lo: u32) -> u64 {
        let width = hi.saturating_sub(lo).saturating_add(1);
        let mask = if width >= 64 {
            u64::MAX
        } else {
            (1u64 << width).saturating_sub(1)
        };
        v.checked_shr(lo).unwrap_or(0) & mask
    }

    /// One core's `IA32_THERM_STATUS`, live bits only.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub struct ThermStatus {
        /// Bit 31: the readout is valid.
        pub valid: bool,
        /// Bits 22:16: degrees Celsius below TjMax.
        pub readout: u8,
        /// Bit 0: thermal monitor (TCC) active now.
        pub thermal: bool,
        /// Bit 2: PROCHOT# or FORCEPR# asserted now.
        pub prochot: bool,
        /// Bit 10: power limitation active now.
        pub power_limit: bool,
        /// Bit 12: current limit active now *(unverified on hybrid parts)*.
        pub current_limit: bool,
    }

    /// Decodes `IA32_THERM_STATUS`; `None` for an all-ones value.
    pub fn therm_status(v: u64) -> Option<ThermStatus> {
        (v != u64::MAX).then(|| ThermStatus {
            valid: bit(v, 31),
            readout: u8::try_from(field(v, 22, 16)).unwrap_or(u8::MAX),
            thermal: bit(v, 0),
            prochot: bit(v, 2),
            power_limit: bit(v, 10),
            current_limit: bit(v, 12),
        })
    }

    /// The package's `IA32_PACKAGE_THERM_STATUS`, live bits only (the readout has no valid bit).
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub struct PackageThermStatus {
        /// Bits 22:16: degrees Celsius below TjMax.
        pub readout: u8,
        /// Bit 0: package thermal monitor active now.
        pub thermal: bool,
        /// Bit 2: PROCHOT# asserted now.
        pub prochot: bool,
        /// Bit 4: critical temperature now.
        pub critical: bool,
        /// Bit 10: power limitation active now.
        pub power_limit: bool,
    }

    /// Decodes `IA32_PACKAGE_THERM_STATUS`; `None` for an all-ones value.
    pub fn package_therm_status(v: u64) -> Option<PackageThermStatus> {
        (v != u64::MAX).then(|| PackageThermStatus {
            readout: u8::try_from(field(v, 22, 16)).unwrap_or(u8::MAX),
            thermal: bit(v, 0),
            prochot: bit(v, 2),
            critical: bit(v, 4),
            power_limit: bit(v, 10),
        })
    }

    /// `MSR_TEMPERATURE_TARGET`.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub struct TemperatureTarget {
        /// Bits 23:16: TjMax (TCC activation temperature), °C.
        pub tjmax: u8,
        /// Bits 29:24: TCC activation offset, °C *(field width per model unverified)*.
        pub offset: u8,
    }

    impl TemperatureTarget {
        /// The temperature at which the processor starts to slow itself: TjMax minus the offset, °C (kept as read,
        /// negative or not, DEC-125).
        pub fn limit(self) -> f32 {
            f32::from(self.tjmax) - f32::from(self.offset)
        }

        /// A temperature `readout` degrees below TjMax, °C (the readouts of 0x19C and 0x1B1 count from TjMax, not
        /// from the offset limit).
        pub fn below(self, readout: u8) -> f32 {
            f32::from(self.tjmax) - f32::from(readout)
        }
    }

    /// Decodes `MSR_TEMPERATURE_TARGET`; `None` for an all-ones value or a TjMax of 0 (no target).
    pub fn temperature_target(v: u64) -> Option<TemperatureTarget> {
        let tjmax = u8::try_from(field(v, 23, 16)).unwrap_or(0);
        (v != u64::MAX && tjmax != 0).then(|| TemperatureTarget {
            tjmax,
            offset: u8::try_from(field(v, 29, 24)).unwrap_or(0),
        })
    }

    /// A core temperature from its status and the package's target: `None` when the readout is not valid.
    pub fn core_temperature(status: ThermStatus, target: TemperatureTarget) -> Option<f32> {
        status.valid.then(|| target.below(status.readout))
    }

    /// The core voltage (VID) of `IA32_PERF_STATUS`: bits 47:32 in units of 1/8192 V *(unverified on hybrid
    /// parts)*; `None` for an all-ones value.
    pub fn core_voltage(v: u64) -> Option<f32> {
        let raw = u16::try_from(field(v, 47, 32)).unwrap_or(u16::MAX);
        (v != u64::MAX).then(|| f32::from(raw) / 8192.0)
    }

    /// `MSR_RAPL_POWER_UNIT`: the power unit (1/2^n W, bits 3:0) and the time unit (1/2^n s, bits 19:16).
    #[derive(Debug, Clone, Copy, PartialEq)]
    pub struct PowerUnit {
        pub watts: f64,
        pub seconds: f64,
    }

    /// Decodes `MSR_RAPL_POWER_UNIT`; `None` for an all-ones value.
    pub fn power_unit(v: u64) -> Option<PowerUnit> {
        let exp = |hi, lo| i32::try_from(field(v, hi, lo)).unwrap_or(0);
        (v != u64::MAX).then(|| PowerUnit {
            watts: 0.5f64.powi(exp(3, 0)),
            seconds: 0.5f64.powi(exp(19, 16)),
        })
    }

    /// `MSR_PKG_POWER_LIMIT`, decoded with its units.
    #[derive(Debug, Clone, Copy, PartialEq)]
    pub struct PowerLimit {
        /// PL1 (bits 14:0) in watts, when enabled (bit 15).
        pub pl1_w: Option<f32>,
        /// PL1's time window Tau (bits 23:17: Y = 21:17, Z = 23:22; Tau = 2^Y × (1 + Z/4) × time unit), s.
        pub tau_s: f32,
        /// PL2 (bits 46:32) in watts, when enabled (bit 47).
        pub pl2_w: Option<f32>,
        /// Bit 63: the register is locked until the next reset (information).
        pub locked: bool,
    }

    /// Decodes `MSR_PKG_POWER_LIMIT` with the units of `MSR_RAPL_POWER_UNIT`; `None` for an all-ones value. A
    /// limit of 4095.875 W (the 15-bit maximum at 1/8 W) means no effective limit and is kept as read.
    pub fn pkg_power_limit(v: u64, unit: PowerUnit) -> Option<PowerLimit> {
        if v == u64::MAX {
            return None;
        }
        #[allow(clippy::cast_possible_truncation)]
        let watts = |hi, lo| (field(v, hi, lo) as f64 * unit.watts) as f32;
        let y = i32::try_from(field(v, 21, 17)).unwrap_or(0);
        let z = field(v, 23, 22) as f64;
        #[allow(clippy::cast_possible_truncation)]
        let tau_s = (2f64.powi(y) * (1.0 + z / 4.0) * unit.seconds) as f32;
        Some(PowerLimit {
            pl1_w: bit(v, 15).then(|| watts(14, 0)),
            tau_s,
            pl2_w: bit(v, 47).then(|| watts(46, 32)),
            locked: bit(v, 63),
        })
    }

    /// `MSR_CORE_PERF_LIMIT_REASONS`, live bits only (bits 16-31 are logs and are never used).
    #[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
    pub struct LimitReasons {
        /// Bit 0: PROCHOT.
        pub prochot: bool,
        /// Bit 1: thermal.
        pub thermal: bool,
        /// Bit 6: VR thermal alert.
        pub vr_thermal: bool,
        /// Bit 7: VR current (TDC).
        pub vr_current: bool,
        /// Bit 8: electrical design point.
        pub edp: bool,
        /// Bit 10: PL1.
        pub pl1: bool,
        /// Bit 11: PL2.
        pub pl2: bool,
        /// Bit 12: multi-core turbo ratio limit (normal behaviour, not throttling).
        pub turbo_ratio: bool,
    }

    /// Decodes `MSR_CORE_PERF_LIMIT_REASONS`; `None` for an all-ones value.
    pub fn limit_reasons(v: u64) -> Option<LimitReasons> {
        (v != u64::MAX).then(|| LimitReasons {
            prochot: bit(v, 0),
            thermal: bit(v, 1),
            vr_thermal: bit(v, 6),
            vr_current: bit(v, 7),
            edp: bit(v, 8),
            pl1: bit(v, 10),
            pl2: bit(v, 11),
            turbo_ratio: bit(v, 12),
        })
    }

    /// Perfy's `cpu.throttle` bits (cpu-support.md §4.3, append-only).
    pub mod throttle {
        /// The processor slows itself at TjMax.
        pub const THERMAL: u32 = 1 << 0;
        /// PROCHOT asserted from outside the processor (board, VRM).
        pub const PROCHOT: u32 = 1 << 1;
        /// A power limit, reason not named.
        pub const POWER: u32 = 1 << 2;
        pub const PL1: u32 = 1 << 3;
        pub const PL2: u32 = 1 << 4;
        /// A current or electrical limit.
        pub const CURRENT: u32 = 1 << 5;
        pub const VR_THERMAL: u32 = 1 << 6;
        pub const CRITICAL: u32 = 1 << 7;
        /// The multi-core turbo ratio limit (normal behaviour, not throttling).
        pub const TURBO_RATIO: u32 = 1 << 8;
        /// Every bit defined so far.
        pub const ALL: u32 = (1 << 9) - 1;
        /// 2^24: the masks the wire carries are integers below it, exact in the `f32` of `IntelPackage` index 2
        /// (cpu-support.md §4.3).
        pub const VALUE_LIMIT: f64 = 16_777_216.0;

        /// The mask of a decoded or stored `cpu.throttle` value: an exact integer from 0 to 2^24 - 1, else `None`
        /// (a fractional, negative, too large or non-finite value is not a mask, N3B-F09). Bits beyond [`ALL`] are
        /// kept as read: a consumer tests the bits it knows.
        pub fn from_value(v: f64) -> Option<u32> {
            if !(v.is_finite() && (0.0..VALUE_LIMIT).contains(&v) && v.fract() == 0.0) {
                return None;
            }
            // Checked above: an integer from 0 to 2^24 - 1, exact in u32.
            #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
            Some(v as u32)
        }
    }

    /// The `cpu.throttle` mask of one tick: a reason is set when any source of it reads 1 (the package status, any
    /// core's status, the limit reasons), as in the table of cpu-support.md §4.3.
    pub fn throttle_mask(
        package: Option<PackageThermStatus>,
        cores: &[ThermStatus],
        reasons: Option<LimitReasons>,
    ) -> u32 {
        use throttle::*;
        let mut m = 0u32;
        let mut set = |on: bool, b: u32| {
            if on {
                m |= b;
            }
        };
        if let Some(p) = package {
            set(p.thermal, THERMAL);
            set(p.prochot, PROCHOT);
            set(p.power_limit, POWER);
            set(p.critical, CRITICAL);
        }
        for c in cores {
            set(c.thermal, THERMAL);
            set(c.prochot, PROCHOT);
            set(c.power_limit, POWER);
            set(c.current_limit, CURRENT);
        }
        if let Some(r) = reasons {
            set(r.thermal, THERMAL);
            set(r.prochot, PROCHOT);
            set(r.pl1, PL1);
            set(r.pl2, PL2);
            set(r.vr_current || r.edp, CURRENT);
            set(r.vr_thermal, VR_THERMAL);
            set(r.turbo_ratio, TURBO_RATIO);
        }
        m
    }
}

/// DDR5 SPD5118 hub temperature sensor (sensors.md §10, SmbusPIIX4 module; JESD300-5, Linux `spd5118`).
pub mod spd5118 {
    /// The SMBus addresses of the SPD hubs (one per DIMM slot).
    pub const ADDRESSES: std::ops::RangeInclusive<u8> = 0x50..=0x57;
    /// MR0-MR1: device type (0x51 then 0x18), read as one word.
    pub const DEVICE_TYPE: u8 = 0x00;
    /// MR26: temperature sensor configuration; bit 0 set disables the sensor.
    pub const TS_CONFIG: u8 = 0x1A;
    /// MR49-MR50: the temperature, read as one word (MR49 is the low byte).
    pub const TEMPERATURE: u8 = 0x31;

    /// Whether the word read at [`DEVICE_TYPE`] (low byte MR0) names an SPD5118 hub.
    pub fn is_spd5118(word: u16) -> bool {
        word.to_le_bytes() == [0x51, 0x18]
    }

    /// Whether the sensor is enabled (bit 0 of MR26 clear). Perfy never enables it: that would be a write.
    pub fn sensor_enabled(ts_config: u8) -> bool {
        ts_config & 1 == 0
    }

    /// The temperature from the word read at [`TEMPERATURE`]: bits 12-2 as an 11-bit two's complement number of
    /// 0.25 °C steps, kept as read (DEC-125). An all-ones word (what a bus that does not answer returns) is not a
    /// reading: it would decode to -0.25 °C (SG5-F05); nor is a word of 0x0000 (item 309, ING-06: 0.00 °C, what a
    /// transfer that returned no data reads; a DIMM in a running PC is never at 0 °C).
    pub fn temperature(word: u16) -> Option<f32> {
        if word == u16::MAX || word == 0 {
            return None;
        }
        let raw = (word >> 2) & 0x7FF;
        let signed = if raw & 0x400 != 0 {
            i32::from(raw) - 0x800
        } else {
            i32::from(raw)
        };
        i16::try_from(signed).map(|t| f32::from(t) * 0.25).ok()
    }
}

/// NZXT Kraken coolers with the Kraken 2023 status report (USB HID vendor 1E71; sensors.md §11).
pub mod kraken {
    /// NZXT's USB vendor ID.
    pub const VENDOR_ID: u16 = 0x1E71;

    /// The models Perfy reads, by USB product ID, with their names: those whose status report has the layout
    /// [`status`] decodes (liquidctl `kraken3.py`, Linux `nzxt-kraken3`). The Kraken 2023 (0x300E) was measured
    /// sending its status report without a request; the sources say that the others send it in answer to the
    /// status request `0x74 0x01`, which Perfy never sends, so they are *(unverified)*: the agent reports such a
    /// cooler as present with no status report. The X53/X63/X73 (0x2007, 0x2014) are not listed: they send their
    /// status only after an initialisation command.
    pub const MODELS: &[(u16, &str)] = &[
        (0x300E, "NZXT Kraken 2023"),
        (0x300C, "NZXT Kraken 2023 Elite"),
        (0x3012, "NZXT Kraken 2024 Elite RGB"),
        (0x3014, "NZXT Kraken 2024 Plus"),
        (0x3008, "NZXT Kraken Z53/Z63/Z73"),
    ];

    /// The name of the model with USB product ID `product_id`; `None` for a product Perfy does not read.
    pub fn model(product_id: u16) -> Option<&'static str> {
        MODELS
            .iter()
            .find(|(id, _)| *id == product_id)
            .map(|(_, name)| *name)
    }

    /// The model a status detail of the cooler source starts with (`NZXT Kraken 2024 Elite RGB: ...`), the longest
    /// name that fits; `None` when it names none.
    pub fn model_in(detail: &str) -> Option<&'static str> {
        MODELS
            .iter()
            .map(|(_, name)| *name)
            .filter(|name| {
                detail
                    .strip_prefix(name)
                    .is_some_and(|rest| rest.is_empty() || rest.starts_with(':'))
            })
            .max_by_key(|name| name.len())
    }

    /// One status report, decoded.
    #[derive(Debug, Clone, Copy, PartialEq, Default)]
    pub struct Status {
        /// Coolant temperature, °C.
        pub coolant: Option<f32>,
        /// Pump speed, rpm, and duty (ratio).
        pub pump_speed: Option<f32>,
        pub pump_duty: Option<f32>,
        /// Fan speed, rpm, and duty (ratio).
        pub fan_speed: Option<f32>,
        pub fan_duty: Option<f32>,
    }

    /// The first two bytes of a status report: `0x75 0x01` (the answer to the status request `0x74 0x01` in
    /// LibreHardwareMonitor's KrakenV3 logic, which Perfy never sends) or `0x75 0x02`, which the Kraken 2023 sends
    /// unsolicited about every 300 ms (measured, read passively: Windows passes the report ID 0x75 as
    /// the first byte). Every model of [`MODELS`] has the same layout.
    pub const STATUS_HEADERS: [[u8; 2]; 2] = [[0x75, 0x01], [0x75, 0x02]];

    /// Decodes a status report as Windows passes it (the report ID 0x75 first): one of [`STATUS_HEADERS`];
    /// coolant °C in bytes 15 (whole) and 16 (tenths), pump rpm in 17-18 (little endian), pump duty % in 19, fan rpm
    /// in 23-24, fan duty % in 25. `None` for any other message; a field the report does not carry, or a coolant
    /// whose tenths byte is not 0-9 (the cooler reports 0xFF 0xFF for a missing probe), a speed of 0xFFFF and a
    /// duty of 0xFF (the all-ones "no reading" of a header without a fan, BC-08; D32, DEC-137) are absent. Every
    /// other field is kept as read, inside its range or not (DEC-125). A report with a coolant of 0.0 °C and a
    /// pump at 0 rpm is refused whole, as a report that is not a status (item 309, ING-06): a pump that really
    /// stopped still has coolant above 0 °C, so both at 0 is a report whose fields were not filled.
    pub fn status(report: &[u8]) -> Option<Status> {
        let head = report.get(..2)?;
        if !STATUS_HEADERS.iter().any(|h| h == head) {
            return None;
        }
        let b = |i: usize| report.get(i).copied();
        let word = |i: usize| {
            Some(u16::from_le_bytes([b(i)?, b(i.checked_add(1)?)?])).filter(|&w| w != u16::MAX)
        };
        let percent = |i: usize| b(i).filter(|&p| p != u8::MAX).map(|p| f32::from(p) / 100.0);
        let coolant = match (b(15), b(16)) {
            (Some(whole), Some(tenths)) if tenths <= 9 => {
                Some(f32::from(whole) + f32::from(tenths) / 10.0)
            }
            _ => None,
        };
        let pump_speed = word(17);
        // A coolant of 0.0 °C: whole 0, tenths 0.
        if (b(15), b(16)) == (Some(0), Some(0)) && pump_speed == Some(0) {
            return None;
        }
        Some(Status {
            coolant,
            pump_speed: pump_speed.map(f32::from),
            pump_duty: percent(19),
            fan_speed: word(23).map(f32::from),
            fan_duty: percent(25),
        })
    }
}

#[cfg(test)]
#[path = "board_tests.rs"]
mod tests;
