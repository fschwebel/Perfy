//! The compile-time allow-list of PawnIO module calls (M9.5, security-architecture.md §6 and §7, gate item
//! SG5-03): [`Call`] is the only value the PawnIO helper can hand to a module, and each variant encodes to one
//! module function with inputs inside a fixed set. Nothing else reaches `pawnio_execute`: the helper's executor
//! takes a `Call`, never a function name or raw inputs.
//!
//! What each call does to the hardware (the port writes that select an index or a page for a read are listed, as
//! SG5 asks):
//!
//! | Call | Module function | Effect |
//! |---|---|---|
//! | [`Call::SelectSlot`] | LpcIO `ioctl_select_slot` | none (the module's port variable: 0x2E or 0x4E) |
//! | [`Call::ConfigKey`] | LpcIO `ioctl_pio_outb` | writes 0x87 (twice: enter) or 0xAA (exit) to the configuration index port |
//! | [`Call::ReadConfigWord`] | LpcIO `ioctl_superio_inw` | writes the register number (0x20, 0x21 or 0x60, 0x61) to the index port, reads the data port |
//! | [`Call::SelectMonitorDevice`] | LpcIO `ioctl_superio_outb` | writes 0x07 to the index port and 0x0B (the hardware-monitor device) to the data port |
//! | [`Call::FindBars`] | LpcIO `ioctl_find_bars` | module-internal: selects each logical device 0x00-0xFE (index 0x07, data = device) and reads its base registers 0x60-0x63, twice, to learn which ports later reads may use |
//! | [`Call::EcReadPage`], [`Call::EcReadData`] | LpcIO `ioctl_pio_inb` | reads the monitor's page register (base + 4) or data register (base + 6) |
//! | [`Call::EcPage`] | LpcIO `ioctl_pio_outb` | writes 0xFF (free) or 0x01 (monitor page 1) to the page register (base + 4) |
//! | [`Call::EcIndex`] | LpcIO `ioctl_pio_outb` | writes a register index to the index register (base + 5) |
//! | [`Call::ReadSmn`] | AMDFamily17 `ioctl_read_smn` | module-internal: reads PCI 00:00.0 ID, writes the SMN address to its index register (0x60), reads the data register (0x64) |
//! | [`Call::SmbusIdentity`] | SmbusPIIX4 `ioctl_identity` | reads PCI 00:14.0 IDs |
//! | [`Call::SmbusPortQuery`] | SmbusPIIX4 `ioctl_piix4_port_sel(-1)` | reads the FCH port selection (no change); module-internal: clears the host status if a previous transaction left it set |
//! | [`Call::SpdRead`] | SmbusPIIX4 `ioctl_smbus_xfer` (read only) | an SMBus read (byte or word data) of an SPD5118 register at 0x50-0x57: the controller's host registers are programmed, the device receives the register number as the read pointer; module-internal: enables I/O decoding of 00:14.0 for the call when the BIOS left it off, and restores it |
//! | [`Call::ReadMsr`] | IntelMSR `ioctl_read_msr` | none: `RDMSR` of one of seven constant addresses ([`IntelMsr`]: 0x198, 0x19C, 0x1A2, 0x1B1, 0x606, 0x610, 0x64F) on the calling thread's logical processor; no bus mutex (cpu-support.md §4.2) |
//!
//! Never called: LpcIO `ioctl_superio_outb` with another register, `ioctl_pio_outb` to the data register or any
//! other port; AMDFamily17 `ioctl_read_msr`, `ioctl_write_msr`; SmbusPIIX4 `ioctl_piix4_port_sel` with a port,
//! `ioctl_clock_freq`, `ioctl_set_sleep_mode`, any SMBus write (no SPD5118 page register write, DEC-105 Q3,
//! DEC-107); IntelMSR `ioctl_write_msr` and every other IntelMSR function (its write functions for six MSRs
//! included), `ioctl_read_msr` with any other address; RyzenSMU and every other module. The IntelMSR function
//! name and its input layout are *(unverified)* until the module's source is read at the diff review (T5); the
//! module has no pin yet, so the helper never loads it.

use super::pins::Module;
use perfy_model::board::{intel_msr, nct6687, spd5118, zen_thermal};
use std::ffi::CStr;

/// The bus whose `Global\Access_*` mutex a call needs (security-architecture.md §6). IntelMSR calls need none
/// ([`Call::bus`] is `None`): an MSR read has no index or data register shared with other tools (DEC-107 ties the
/// mutexes to writes and to index-and-data protocols; cpu-support.md §4.2).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Bus {
    /// `Global\Access_ISABUS.HTP.Method`: the Super I/O ports.
    Isa,
    /// `Global\Access_PCI`: PCI configuration and SMN.
    Pci,
    /// `Global\Access_SMBUS.HTP.Method`: the SMBus.
    Smbus,
}

impl Bus {
    pub const ALL: [Bus; 3] = [Bus::Isa, Bus::Pci, Bus::Smbus];

    /// The module whose calls touch this bus (one module per bus): the tests' check of [`Call::module`], which
    /// production uses (its own arms, N3B-F05).
    #[cfg(test)]
    pub fn module(self) -> Module {
        match self {
            Bus::Isa => Module::LpcIo,
            Bus::Pci => Module::AmdFamily17,
            Bus::Smbus => Module::SmbusPiix4,
        }
    }

    /// The production mutex name.
    pub fn mutex_name(self) -> &'static str {
        match self {
            Bus::Isa => r"Global\Access_ISABUS.HTP.Method",
            Bus::Pci => r"Global\Access_PCI",
            Bus::Smbus => r"Global\Access_SMBUS.HTP.Method",
        }
    }
}

/// One of the two Super I/O configuration slots.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Slot {
    /// Ports 0x2E/0x2F.
    First,
    /// Ports 0x4E/0x4F.
    Second,
}

impl Slot {
    pub const ALL: [Slot; 2] = [Slot::First, Slot::Second];

    fn index(self) -> u64 {
        match self {
            Slot::First => 0,
            Slot::Second => 1,
        }
    }

    /// The configuration index port.
    pub fn port(self) -> u16 {
        match self {
            Slot::First => nct6687::CONFIG_PORTS[0],
            Slot::Second => nct6687::CONFIG_PORTS[1],
        }
    }
}

/// The two configuration-mode keys.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Key {
    Enter,
    Exit,
}

impl Key {
    fn value(self) -> u8 {
        match self {
            Key::Enter => nct6687::ENTER_KEY,
            Key::Exit => nct6687::EXIT_KEY,
        }
    }
}

/// The configuration words read: the chip ID and the monitor's base address.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConfigWord {
    ChipId,
    BaseAddress,
}

/// A verified monitor base address (8-byte aligned, outside the fixed and PCI ranges).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MonitorBase(u16);

impl MonitorBase {
    pub fn new(base: u16) -> Option<MonitorBase> {
        nct6687::valid_base(base).then_some(MonitorBase(base))
    }

    pub fn get(self) -> u16 {
        self.0
    }
}

/// A monitor register of page 1 (0x100-0x1FF), the only page Perfy reads.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MonitorRegister(u16);

impl MonitorRegister {
    pub fn new(register: u16) -> Option<MonitorRegister> {
        (0x100..=0x1FF)
            .contains(&register)
            .then_some(MonitorRegister(register))
    }

    #[cfg(test)]
    pub fn get(self) -> u16 {
        self.0
    }

    /// The index byte written to the index register.
    fn index(self) -> u8 {
        self.0.to_le_bytes()[0]
    }
}

/// The page register values written: free, or the monitor page 1 (registers 0x100-0x1FF).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Page {
    Free,
    Monitor,
}

impl Page {
    fn value(self) -> u8 {
        match self {
            Page::Free => nct6687::PAGE_FREE,
            Page::Monitor => 0x01,
        }
    }
}

/// An SMN register the helper reads: Tctl, or one CCD's temperature at the checked offset.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SmnRegister {
    Tctl,
    /// CCD `n` (< `zen_thermal::MAX_CCDS`) at the offset of Zen 5 desktop.
    Ccd(u8),
}

/// The one CCD offset the allow-list knows (`zen_thermal::ccd_offset`).
pub const CCD_OFFSET: u32 = 0x308;

impl SmnRegister {
    /// CCD `n` at `offset`, when the offset is the allow-listed one and `n` is in range.
    pub fn ccd(offset: u32, n: usize) -> Option<SmnRegister> {
        (offset == CCD_OFFSET && n < zen_thermal::MAX_CCDS)
            .then(|| u8::try_from(n).ok())
            .flatten()
            .map(SmnRegister::Ccd)
    }

    pub fn address(self) -> u32 {
        match self {
            SmnRegister::Tctl => zen_thermal::TCTL_REGISTER,
            // A CCD number out of range reads Tctl: every address stays on the allow-list.
            SmnRegister::Ccd(n) => zen_thermal::ccd_register(CCD_OFFSET, usize::from(n))
                .unwrap_or(zen_thermal::TCTL_REGISTER),
        }
    }
}

/// An SPD5118 hub address (0x50-0x57).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SpdAddress(u8);

impl SpdAddress {
    #[cfg(test)]
    pub fn new(address: u8) -> Option<SpdAddress> {
        spd5118::ADDRESSES
            .contains(&address)
            .then_some(SpdAddress(address))
    }

    pub fn get(self) -> u8 {
        self.0
    }

    pub fn all() -> impl Iterator<Item = SpdAddress> {
        spd5118::ADDRESSES.map(SpdAddress)
    }
}

/// The SPD5118 registers read: the device type (word), the sensor configuration (byte), the temperature (word).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SpdRegister {
    DeviceType,
    SensorConfig,
    Temperature,
}

impl SpdRegister {
    fn number(self) -> u8 {
        match self {
            SpdRegister::DeviceType => spd5118::DEVICE_TYPE,
            SpdRegister::SensorConfig => spd5118::TS_CONFIG,
            SpdRegister::Temperature => spd5118::TEMPERATURE,
        }
    }

    /// The SMBus protocol: 2 (byte data) or 3 (word data).
    fn protocol(self) -> u64 {
        match self {
            SpdRegister::SensorConfig => 2,
            SpdRegister::DeviceType | SpdRegister::Temperature => 3,
        }
    }
}

/// The seven Intel MSRs Perfy reads (cpu-support.md §4.2), each one constant address: no variant takes a free
/// address, and nothing writes an MSR.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum IntelMsr {
    /// `IA32_THERM_STATUS` 0x19C (per core).
    ThermStatus,
    /// `IA32_PACKAGE_THERM_STATUS` 0x1B1.
    PackageThermStatus,
    /// `MSR_TEMPERATURE_TARGET` 0x1A2.
    TemperatureTarget,
    /// `IA32_PERF_STATUS` 0x198 (per core).
    PerfStatus,
    /// `MSR_RAPL_POWER_UNIT` 0x606.
    RaplPowerUnit,
    /// `MSR_PKG_POWER_LIMIT` 0x610.
    PkgPowerLimit,
    /// `MSR_CORE_PERF_LIMIT_REASONS` 0x64F.
    PerfLimitReasons,
}

impl IntelMsr {
    pub const ALL: [IntelMsr; 7] = [
        IntelMsr::ThermStatus,
        IntelMsr::PackageThermStatus,
        IntelMsr::TemperatureTarget,
        IntelMsr::PerfStatus,
        IntelMsr::RaplPowerUnit,
        IntelMsr::PkgPowerLimit,
        IntelMsr::PerfLimitReasons,
    ];

    /// The MSR address.
    pub fn address(self) -> u32 {
        match self {
            IntelMsr::ThermStatus => intel_msr::THERM_STATUS,
            IntelMsr::PackageThermStatus => intel_msr::PACKAGE_THERM_STATUS,
            IntelMsr::TemperatureTarget => intel_msr::TEMPERATURE_TARGET,
            IntelMsr::PerfStatus => intel_msr::PERF_STATUS,
            IntelMsr::RaplPowerUnit => intel_msr::RAPL_POWER_UNIT,
            IntelMsr::PkgPowerLimit => intel_msr::PKG_POWER_LIMIT,
            IntelMsr::PerfLimitReasons => intel_msr::PERF_LIMIT_REASONS,
        }
    }
}

/// Every call the helper can make (the module documentation lists what each does).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Call {
    SelectSlot(Slot),
    ConfigKey(Slot, Key),
    ReadConfigWord(ConfigWord),
    SelectMonitorDevice,
    FindBars,
    EcReadPage(MonitorBase),
    EcReadData(MonitorBase),
    EcPage(MonitorBase, Page),
    EcIndex(MonitorBase, MonitorRegister),
    ReadSmn(SmnRegister),
    SmbusIdentity,
    SmbusPortQuery,
    SpdRead(SpdAddress, SpdRegister),
    /// One read-only MSR read (IntelMSR), on the calling thread's logical processor.
    ReadMsr(IntelMsr),
}

/// A call as the module receives it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Encoded {
    pub module: Module,
    pub function: &'static CStr,
    pub input: Vec<u64>,
    /// Output values the function writes.
    pub outputs: usize,
}

/// The module functions the allow-list uses, per module; nothing else is ever named (IntelMSR: `ioctl_read_msr`
/// only; AMDFamily17 never gets `ioctl_read_msr`).
pub const FUNCTIONS: [(Module, &CStr); 11] = [
    (Module::LpcIo, c"ioctl_select_slot"),
    (Module::LpcIo, c"ioctl_pio_outb"),
    (Module::LpcIo, c"ioctl_superio_inw"),
    (Module::LpcIo, c"ioctl_superio_outb"),
    (Module::LpcIo, c"ioctl_find_bars"),
    (Module::LpcIo, c"ioctl_pio_inb"),
    (Module::AmdFamily17, c"ioctl_read_smn"),
    (Module::SmbusPiix4, c"ioctl_identity"),
    (Module::SmbusPiix4, c"ioctl_piix4_port_sel"),
    (Module::SmbusPiix4, c"ioctl_smbus_xfer"),
    (Module::IntelMsr, c"ioctl_read_msr"),
];

/// Whether `function` of `module` is on the allow-list.
pub fn allowed(module: Module, function: &CStr) -> bool {
    FUNCTIONS.iter().any(|&(m, f)| m == module && f == function)
}

/// `-1` as the module's 64-bit cell ("no change").
const NO_CHANGE: u64 = u64::MAX;

impl Call {
    /// The bus whose mutex must be held while the call runs; `None` for an MSR read (no mutex, §4.2).
    pub fn bus(self) -> Option<Bus> {
        Some(match self {
            Call::SelectSlot(_)
            | Call::ConfigKey(..)
            | Call::ReadConfigWord(_)
            | Call::SelectMonitorDevice
            | Call::FindBars
            | Call::EcReadPage(_)
            | Call::EcReadData(_)
            | Call::EcPage(..)
            | Call::EcIndex(..) => Bus::Isa,
            Call::ReadSmn(_) => Bus::Pci,
            Call::SmbusIdentity | Call::SmbusPortQuery | Call::SpdRead(..) => Bus::Smbus,
            Call::ReadMsr(_) => return None,
        })
    }

    /// The module the call goes to: one explicit arm per variant, as in [`Call::encode`] (N3B-F05: a new variant
    /// without a bus is not sent to IntelMSR by default).
    pub fn module(self) -> Module {
        match self {
            Call::SelectSlot(_)
            | Call::ConfigKey(..)
            | Call::ReadConfigWord(_)
            | Call::SelectMonitorDevice
            | Call::FindBars
            | Call::EcReadPage(_)
            | Call::EcReadData(_)
            | Call::EcPage(..)
            | Call::EcIndex(..) => Module::LpcIo,
            Call::ReadSmn(_) => Module::AmdFamily17,
            Call::SmbusIdentity | Call::SmbusPortQuery | Call::SpdRead(..) => Module::SmbusPiix4,
            Call::ReadMsr(_) => Module::IntelMsr,
        }
    }

    /// The module function and its inputs.
    pub fn encode(self) -> Encoded {
        let (function, input, outputs): (&'static CStr, Vec<u64>, usize) = match self {
            Call::SelectSlot(s) => (c"ioctl_select_slot", vec![s.index()], 0),
            Call::ConfigKey(s, k) => (
                c"ioctl_pio_outb",
                vec![u64::from(s.port()), u64::from(k.value())],
                0,
            ),
            Call::ReadConfigWord(w) => {
                let reg = match w {
                    ConfigWord::ChipId => nct6687::CHIP_ID_REGISTER,
                    ConfigWord::BaseAddress => nct6687::BASE_ADDRESS_REGISTER,
                };
                (c"ioctl_superio_inw", vec![u64::from(reg)], 1)
            }
            Call::SelectMonitorDevice => (
                c"ioctl_superio_outb",
                vec![
                    u64::from(nct6687::DEVICE_SELECT_REGISTER),
                    u64::from(nct6687::MONITOR_DEVICE),
                ],
                0,
            ),
            Call::FindBars => (c"ioctl_find_bars", Vec::new(), 0),
            Call::EcReadPage(b) => (
                c"ioctl_pio_inb",
                vec![u64::from(b.get().saturating_add(nct6687::PAGE_PORT))],
                1,
            ),
            Call::EcReadData(b) => (
                c"ioctl_pio_inb",
                vec![u64::from(b.get().saturating_add(nct6687::DATA_PORT))],
                1,
            ),
            Call::EcPage(b, p) => (
                c"ioctl_pio_outb",
                vec![
                    u64::from(b.get().saturating_add(nct6687::PAGE_PORT)),
                    u64::from(p.value()),
                ],
                0,
            ),
            Call::EcIndex(b, r) => (
                c"ioctl_pio_outb",
                vec![
                    u64::from(b.get().saturating_add(nct6687::INDEX_PORT)),
                    u64::from(r.index()),
                ],
                0,
            ),
            Call::ReadSmn(r) => (c"ioctl_read_smn", vec![u64::from(r.address())], 1),
            Call::SmbusIdentity => (c"ioctl_identity", Vec::new(), 3),
            Call::SmbusPortQuery => (c"ioctl_piix4_port_sel", vec![NO_CHANGE], 1),
            Call::SpdRead(a, r) => (
                c"ioctl_smbus_xfer",
                // Address, read (1), register, protocol.
                vec![u64::from(a.get()), 1, u64::from(r.number()), r.protocol()],
                1,
            ),
            Call::ReadMsr(m) => (c"ioctl_read_msr", vec![u64::from(m.address())], 1),
        };
        Encoded {
            module: self.module(),
            function,
            input,
            outputs,
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::indexing_slicing)]
mod tests {
    use super::*;

    /// Every call the types can express, for the bases given.
    fn every_call(bases: &[MonitorBase]) -> Vec<Call> {
        let mut out = vec![
            Call::ReadConfigWord(ConfigWord::ChipId),
            Call::ReadConfigWord(ConfigWord::BaseAddress),
            Call::SelectMonitorDevice,
            Call::FindBars,
            Call::SmbusIdentity,
            Call::SmbusPortQuery,
            Call::ReadSmn(SmnRegister::Tctl),
        ];
        for slot in Slot::ALL {
            out.push(Call::SelectSlot(slot));
            out.push(Call::ConfigKey(slot, Key::Enter));
            out.push(Call::ConfigKey(slot, Key::Exit));
        }
        for &b in bases {
            out.extend([
                Call::EcReadPage(b),
                Call::EcReadData(b),
                Call::EcPage(b, Page::Free),
                Call::EcPage(b, Page::Monitor),
            ]);
            for r in 0x100..=0x1FF {
                out.push(Call::EcIndex(b, MonitorRegister::new(r).unwrap()));
            }
        }
        for n in 0..=u8::MAX {
            out.push(Call::ReadSmn(SmnRegister::Ccd(n)));
        }
        for a in SpdAddress::all() {
            for r in [
                SpdRegister::DeviceType,
                SpdRegister::SensorConfig,
                SpdRegister::Temperature,
            ] {
                out.push(Call::SpdRead(a, r));
            }
        }
        out.extend(IntelMsr::ALL.map(Call::ReadMsr));
        out
    }

    fn bases() -> Vec<MonitorBase> {
        [0x0A20u16, 0x0290, 0xFFF0]
            .iter()
            .map(|&b| MonitorBase::new(b).unwrap())
            .collect()
    }

    /// SG5-03: every expressible call names one of the ten allow-listed functions of its bus's module, and the
    /// write-capable functions carry only the writes of the module documentation: configuration keys to the
    /// configuration ports, free or page 1 to the page register, an index to the index register, the monitor
    /// device to the device-select register, and SMBus reads (never a write) of an SPD hub.
    #[test]
    fn every_call_is_an_allow_listed_function_with_allowed_inputs() {
        let smn_allowed: Vec<u64> = std::iter::once(zen_thermal::TCTL_REGISTER)
            .chain(
                (0..zen_thermal::MAX_CCDS)
                    .map(|i| zen_thermal::ccd_register(CCD_OFFSET, i).unwrap()),
            )
            .map(u64::from)
            .collect();
        let calls = every_call(&bases());
        assert!(calls.len() > 800, "{}", calls.len());
        for call in calls {
            let e = call.encode();
            assert!(allowed(e.module, e.function), "{call:?}");
            assert_eq!(e.module, call.module(), "{call:?}");
            if let Some(bus) = call.bus() {
                assert_eq!(e.module, bus.module(), "{call:?}");
            }
            // N3B-F05: the module's mutex is the call's (only an IntelMSR call has none).
            assert_eq!(call.module().bus(), call.bus(), "{call:?}");
            assert!(e.function.count_bytes() <= crate::pawnio::MAX_FUNCTION_NAME);
            assert!(e.outputs <= 3 && e.input.len() <= 4, "{call:?}");
            let name = e.function.to_str().unwrap();
            match (name, e.input.as_slice()) {
                ("ioctl_pio_outb", [port, value]) => {
                    let ok = match call {
                        Call::ConfigKey(..) => {
                            [0x2E, 0x4E].contains(port) && [0x87, 0xAA].contains(value)
                        }
                        Call::EcPage(b, _) => {
                            *port == u64::from(b.get() + 4) && [0xFF, 0x01].contains(value)
                        }
                        Call::EcIndex(b, _) => *port == u64::from(b.get() + 5) && *value <= 0xFF,
                        _ => false,
                    };
                    assert!(ok, "{call:?} writes {value:#x} to {port:#x}");
                }
                ("ioctl_superio_outb", input) => assert_eq!(input, [0x07, 0x0B]),
                ("ioctl_smbus_xfer", [addr, read, _, protocol]) => {
                    assert_eq!(*read, 1, "{call:?} is a read");
                    assert!(
                        (0x50..=0x57).contains(addr) && [2, 3].contains(protocol),
                        "{call:?}"
                    );
                }
                ("ioctl_piix4_port_sel", input) => assert_eq!(input, [u64::MAX], "query only"),
                ("ioctl_read_smn", [addr]) => assert!(smn_allowed.contains(addr), "{addr:#x}"),
                ("ioctl_read_msr", [addr]) => {
                    assert_eq!(e.module, Module::IntelMsr, "{call:?}");
                    assert_eq!(call.bus(), None, "an MSR read takes no bus mutex");
                    assert!(
                        [0x198, 0x19C, 0x1A2, 0x1B1, 0x606, 0x610, 0x64F].contains(addr),
                        "{addr:#x}"
                    );
                }
                ("ioctl_pio_inb", [port]) => assert!(
                    bases()
                        .iter()
                        .any(|b| [4, 6].map(|o| u64::from(b.get() + o)).contains(port)),
                    "{call:?}"
                ),
                ("ioctl_superio_inw", [reg]) => assert!([0x20, 0x60].contains(reg)),
                ("ioctl_select_slot", [slot]) => assert!(*slot <= 1),
                ("ioctl_find_bars" | "ioctl_identity", []) => {}
                (name, input) => panic!("{call:?}: {name} {input:?}"),
            }
        }
    }

    /// cpu-support.md §4.4 (SG5-03 extended): IntelMSR calls name only `ioctl_read_msr`, each with one of the seven
    /// addresses, one input and one output, and every address is reachable; no expressible call names
    /// `ioctl_write_msr` or any other MSR function, and AMDFamily17 never gets an MSR function.
    #[test]
    fn intel_msr_calls_are_reads_of_the_seven_addresses_only() {
        let calls = every_call(&bases());
        let msr: Vec<Encoded> = calls
            .iter()
            .map(|c| c.encode())
            .filter(|e| e.module == Module::IntelMsr)
            .collect();
        assert_eq!(msr.len(), 7);
        let mut addresses: Vec<u64> = Vec::new();
        for e in &msr {
            assert_eq!(e.function, c"ioctl_read_msr");
            assert_eq!((e.input.len(), e.outputs), (1, 1));
            addresses.push(e.input[0]);
        }
        addresses.sort_unstable();
        assert_eq!(addresses, [0x198, 0x19C, 0x1A2, 0x1B1, 0x606, 0x610, 0x64F]);
        for call in calls {
            let e = call.encode();
            let name = e.function.to_str().unwrap();
            assert!(!name.contains("write"), "{call:?} names {name}");
            assert!(
                !name.contains("msr") || e.module == Module::IntelMsr,
                "{call:?}: {name} outside IntelMSR"
            );
        }
        let names: Vec<&str> = FUNCTIONS.iter().map(|(_, f)| f.to_str().unwrap()).collect();
        assert!(!names.iter().any(|n| n.contains("write")), "{names:?}");
        assert!(allowed(Module::IntelMsr, c"ioctl_read_msr"));
        assert!(!allowed(Module::IntelMsr, c"ioctl_write_msr"));
        assert!(!allowed(Module::AmdFamily17, c"ioctl_read_msr"));
        assert!(!allowed(Module::AmdFamily17, c"ioctl_write_msr"));
        assert!(Bus::ALL.iter().all(|b| b.module() != Module::IntelMsr));
    }

    /// The source of the allow-list holds no MSR write: the enum of MSRs has only constant addresses, and no
    /// function name containing `write` appears outside comments (a source scan, so that a new variant cannot add
    /// one without changing this test).
    #[test]
    fn the_allow_list_source_names_no_write_function() {
        let src = include_str!("pawnio_calls.rs");
        let code: String = src
            .lines()
            .map(|l| l.split("//").next().unwrap_or(""))
            .filter(|l| !l.contains("assert"))
            .collect::<Vec<_>>()
            .join(
                "
",
            );
        assert!(
            !code.contains("c\"ioctl_write"),
            "a write function in the allow-list"
        );
        assert!(code.contains("c\"ioctl_read_msr\""));
    }

    /// Constructors refuse what the allow-list does not hold.
    #[test]
    fn checked_values_refuse_what_is_not_allow_listed() {
        assert!(MonitorBase::new(0x2E).is_none());
        assert!(MonitorBase::new(0x0CF8).is_none());
        assert!(MonitorRegister::new(0x200).is_none());
        assert!(MonitorRegister::new(0xFF).is_none());
        assert!(SpdAddress::new(0x58).is_none());
        assert!(
            SmnRegister::ccd(0x154, 0).is_none(),
            "another family's offset"
        );
        assert!(SmnRegister::ccd(CCD_OFFSET, zen_thermal::MAX_CCDS).is_none());
        assert_eq!(SmnRegister::Ccd(200).address(), zen_thermal::TCTL_REGISTER);
    }

    /// Each bus belongs to one module and names its production mutex.
    #[test]
    fn each_bus_has_its_module_and_mutex() {
        assert_eq!(Bus::Isa.module(), Module::LpcIo);
        assert_eq!(Bus::Pci.module(), Module::AmdFamily17);
        assert_eq!(Bus::Smbus.module(), Module::SmbusPiix4);
        for bus in Bus::ALL {
            assert!(perfy_win::busmutex::valid_name(bus.mutex_name()));
            assert!(bus.mutex_name().starts_with(r"Global\Access_"));
        }
    }
}
