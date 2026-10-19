//! Platform facts of the inventory (docs/design/sensors.md section 12) that the day-0 advice reads
//! (docs/design/advisor.md section 11): SMBIOS BIOS, system, chassis type, board, processor and memory devices; the running CPU
//! microcode revision; the Windows build, version and edition ([`os_version`]); the CPU identity and core groups; unknown energy-meter channels; the active power plan; the AMD 3D V-Cache service and driver; the VBS and HVCI state;
//! the kind of each GPU ([`gpu_kind`], used by `inventory::gpus`). A source that cannot be read gives a
//! `<source>.error` item; facts that only the user-session agent can read (Game Mode, BitLocker) are marked
//! `not_available.<key>` ([`agent_facts`]).
//!
//! Every value is external input. The SMBIOS fields are read by their specification offsets through the
//! bounded accessors of `perfy_win::smbios` (a field beyond a structure's formatted length is simply absent),
//! and only the fields listed here are read: serial numbers, asset tags, the system UUID (type 1) and the
//! board and chassis serials are never read, so they cannot reach a snapshot.

#![deny(
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    clippy::unwrap_used
)]

use super::{Facts, bytes_text};
use perfy_model::inventory::OemVendor;
use perfy_win::pe::{self, FileVersion};
use perfy_win::reg;
use perfy_win::scm::{self, ServiceConfig};
use perfy_win::smbios::{self, Structure, Table};
use std::io::Read as _;

/// Registry key of the first logical processor (`Update Revision`).
const CPU0_KEY: &str = r"HARDWARE\DESCRIPTION\System\CentralProcessor\0";

const KIB: u64 = 1 << 10;
const MIB: u64 = 1 << 20;

// --- SMBIOS -----------------------------------------------------------------------------------------------

/// SMBIOS structure types read here (DMTF DSP0134).
const BIOS: u8 = 0;
const SYSTEM: u8 = 1;
const BASEBOARD: u8 = 2;
const ENCLOSURE: u8 = 3;
const PROCESSOR: u8 = 4;
const MEMORY_DEVICE: u8 = 17;

/// Type 0 offsets: Vendor, BIOS Version, BIOS Release Date (strings).
const BIOS_VENDOR: usize = 0x04;
const BIOS_VERSION: usize = 0x05;
const BIOS_DATE: usize = 0x08;
/// Type 1 offsets: Manufacturer, Product Name and SKU Number (strings; SKU from SMBIOS 2.4). The serial
/// (0x07), the UUID (0x08) and the version, wake-up type and family are never read.
const SYSTEM_MANUFACTURER: usize = 0x04;
const SYSTEM_PRODUCT: usize = 0x05;
const SYSTEM_SKU: usize = 0x19;
/// Type 2 offsets: Manufacturer, Product (strings). The serial (0x07) and asset tag (0x08) are never read.
const BOARD_MANUFACTURER: usize = 0x04;
const BOARD_PRODUCT: usize = 0x05;
/// Type 3 offset of the chassis type (byte; bit 7 is the chassis lock flag). The manufacturer, version, serial
/// (0x07) and asset tag (0x08) strings are never read (LAP-05).
const ENCLOSURE_TYPE: usize = 0x05;
/// Type 4 offsets: Processor Version (string), Status (byte; bit 6 = socket populated).
const CPU_VERSION: usize = 0x10;
const CPU_STATUS: usize = 0x18;
const CPU_POPULATED: u8 = 0x40;
/// Type 17 offsets. The serial (0x18) and asset tag (0x19) are never read.
const MEM_SIZE: usize = 0x0C;
const MEM_LOCATOR: usize = 0x10;
const MEM_BANK: usize = 0x11;
const MEM_TYPE: usize = 0x12;
const MEM_SPEED: usize = 0x15;
const MEM_MANUFACTURER: usize = 0x17;
const MEM_PART: usize = 0x1A;
const MEM_EXTENDED_SIZE: usize = 0x1C;
const MEM_CONFIGURED_SPEED: usize = 0x20;
const MEM_CONFIGURED_VOLTAGE: usize = 0x26;
const MEM_EXTENDED_SPEED: usize = 0x54;
const MEM_EXTENDED_CONFIGURED_SPEED: usize = 0x58;

/// The ISO date of an SMBIOS BIOS release date (`mm/dd/yyyy`, SMBIOS 2.3 and later); `None` for any other
/// form (two-digit years included), so the raw text is kept instead.
pub fn iso_date(smbios: &str) -> Option<String> {
    let parts: Vec<&str> = smbios.trim().split('/').collect();
    let [m, d, y] = parts.as_slice() else {
        return None;
    };
    let num = |s: &str, len: usize| -> Option<u32> {
        (s.len() == len && s.bytes().all(|b| b.is_ascii_digit()))
            .then(|| s.parse().ok())
            .flatten()
    };
    let (m, d, y) = (num(m, 2)?, num(d, 2)?, num(y, 4)?);
    ((1..=12).contains(&m) && (1..=31).contains(&d)).then(|| format!("{y:04}-{m:02}-{d:02}"))
}

/// The name of an SMBIOS memory type (type 17 offset 0x12); `None` for types Perfy does not name.
pub fn memory_type(code: u8) -> Option<&'static str> {
    Some(match code {
        0x18 => "DDR3",
        0x1A => "DDR4",
        0x1B => "LPDDR",
        0x1C => "LPDDR2",
        0x1D => "LPDDR3",
        0x1E => "LPDDR4",
        0x22 => "DDR5",
        0x23 => "LPDDR5",
        _ => return None,
    })
}

/// The size of a memory device in bytes: `Some(0)` for an empty socket, `None` when unknown (0xFFFF) or
/// unreadable. Bit 15 of the size word means KiB units; 0x7FFF points to the extended size (MiB, bits 0-30).
pub fn memory_size(d: &Structure) -> Option<u64> {
    let size = d.word(MEM_SIZE)?;
    match size {
        0xFFFF => None,
        0x7FFF => d
            .dword(MEM_EXTENDED_SIZE)
            .map(|mib| u64::from(mib & 0x7FFF_FFFF).saturating_mul(MIB)),
        s if s & 0x8000 != 0 => Some(u64::from(s & 0x7FFF).saturating_mul(KIB)),
        s => Some(u64::from(s).saturating_mul(MIB)),
    }
}

/// A speed word in MT/s with its extended dword (SMBIOS 3.3): 0 is unknown, 0xFFFF points to the extended
/// field.
fn speed(d: &Structure, word: usize, extended: usize) -> Option<u32> {
    match d.word(word)? {
        0 => None,
        0xFFFF => d.dword(extended).filter(|&v| v != 0),
        v => Some(u32::from(v)),
    }
}

/// Whether a memory device holds a module: a size word other than 0 (0xFFFF, unknown size, counts).
fn is_populated(d: &Structure) -> bool {
    d.word(MEM_SIZE).is_some_and(|s| s != 0)
}

/// A non-empty string field.
fn text(s: &Structure, off: usize) -> Option<&str> {
    s.string(off).map(str::trim).filter(|t| !t.is_empty())
}

/// The DSP0134 name of an SMBIOS chassis type (type 3, offset 0x05; bit 7 is the chassis lock flag and is ignored):
/// the desktop and laptop forms Perfy's rules read by name (LAP-05, LAP-T14), `type 0xNN` for every other value.
pub fn chassis_name(byte: u8) -> String {
    match byte & 0x7F {
        0x03 => "desktop".to_owned(),
        0x09 => "laptop".to_owned(),
        0x0A => "notebook".to_owned(),
        0x0D => "all_in_one".to_owned(),
        0x1E => "tablet".to_owned(),
        0x1F => "convertible".to_owned(),
        0x20 => "detachable".to_owned(),
        0x23 => "mini_pc".to_owned(),
        other => format!("type 0x{other:02X}"),
    }
}

/// The items of an SMBIOS table: `bios.{vendor,version,date}`, `system.{manufacturer,product}` and, on a Dell
/// system only, `system.sku` (the OEM system keys of the platform facts: a Dell system ID is the SKU, a Lenovo machine type the first four
/// characters of the product name), `system.chassis` (the type 3 chassis type, [`chassis_name`]),
/// `board.{manufacturer,product}` (an HP platform ID is the board product),
/// `cpu.name`,
/// `memory.slots`, `memory.count`, `memory.<i>.{locator,bank,type,size,speed,configured_speed,
/// configured_voltage,manufacturer,part_number}` for the populated devices in table order, and
/// `memory.slot.<j>.{locator,bank,populated}` for every memory device (advice D9 needs the empty sockets'
/// channels too). `bank` is the Bank Locator string (offset 0x11), for example `P0 CHANNEL A`.
pub fn smbios_items(facts: &mut Facts, table: &Table) {
    if let Some(b) = table.of_kind(BIOS).next() {
        if let Some(v) = text(b, BIOS_VENDOR) {
            facts.put("bios.vendor", v);
        }
        if let Some(v) = text(b, BIOS_VERSION) {
            facts.put("bios.version", v);
        }
        if let Some(v) = text(b, BIOS_DATE) {
            facts.put("bios.date", &iso_date(v).unwrap_or_else(|| v.to_owned()));
        }
    }
    if let Some(s) = table.of_kind(SYSTEM).next() {
        let manufacturer = text(s, SYSTEM_MANUFACTURER);
        for (key, off) in [
            ("system.manufacturer", SYSTEM_MANUFACTURER),
            ("system.product", SYSTEM_PRODUCT),
        ] {
            if let Some(v) = text(s, off) {
                facts.put(key, v);
            }
        }
        // The SKU is integrator-defined text: kept only on a Dell system, whose catalog key it is (R14-F03, data
        // minimisation).
        let dell = manufacturer.and_then(OemVendor::of_manufacturer) == Some(OemVendor::Dell);
        if let Some(v) = text(s, SYSTEM_SKU).filter(|_| dell) {
            facts.put("system.sku", v);
        }
    }
    // LAP-05: the chassis type only; no string of the type 3 structure is read.
    if let Some(t) = table
        .of_kind(ENCLOSURE)
        .next()
        .and_then(|e| e.byte(ENCLOSURE_TYPE))
    {
        facts.put("system.chassis", &chassis_name(t));
    }
    if let Some(b) = table.of_kind(BASEBOARD).next() {
        if let Some(v) = text(b, BOARD_MANUFACTURER) {
            facts.put("board.manufacturer", v);
        }
        if let Some(v) = text(b, BOARD_PRODUCT) {
            facts.put("board.product", v);
        }
    }
    let cpu = table
        .of_kind(PROCESSOR)
        .find(|c| c.byte(CPU_STATUS).is_some_and(|s| s & CPU_POPULATED != 0))
        .or_else(|| table.of_kind(PROCESSOR).next());
    if let Some(v) = cpu.and_then(|c| text(c, CPU_VERSION)) {
        facts.put("cpu.name", v);
    }
    let slots: Vec<&Structure> = table.of_kind(MEMORY_DEVICE).collect();
    let populated: Vec<&Structure> = slots.iter().copied().filter(|d| is_populated(d)).collect();
    if slots.is_empty() {
        return;
    }
    facts.put("memory.slots", &slots.len().to_string());
    facts.put("memory.count", &populated.len().to_string());
    for (j, d) in slots.iter().enumerate() {
        let k = |name: &str| format!("memory.slot.{j}.{name}");
        if let Some(v) = text(d, MEM_LOCATOR) {
            facts.put(&k("locator"), v);
        }
        if let Some(v) = text(d, MEM_BANK) {
            facts.put(&k("bank"), v);
        }
        facts.put(&k("populated"), if is_populated(d) { "yes" } else { "no" });
    }
    for (i, d) in populated.iter().enumerate() {
        let k = |name: &str| format!("memory.{i}.{name}");
        if let Some(v) = text(d, MEM_LOCATOR) {
            facts.put(&k("locator"), v);
        }
        if let Some(v) = text(d, MEM_BANK) {
            facts.put(&k("bank"), v);
        }
        if let Some(v) = d.byte(MEM_TYPE).and_then(memory_type) {
            facts.put(&k("type"), v);
        }
        if let Some(b) = memory_size(d).filter(|&b| b != 0) {
            facts.put(&k("size"), &bytes_text(b));
        }
        if let Some(v) = speed(d, MEM_SPEED, MEM_EXTENDED_SPEED) {
            facts.put(&k("speed"), &format!("{v} MT/s"));
        }
        if let Some(v) = speed(d, MEM_CONFIGURED_SPEED, MEM_EXTENDED_CONFIGURED_SPEED) {
            facts.put(&k("configured_speed"), &format!("{v} MT/s"));
        }
        if let Some(mv) = d.word(MEM_CONFIGURED_VOLTAGE).filter(|&v| v != 0) {
            facts.put(&k("configured_voltage"), &format!("{mv} mV"));
        }
        if let Some(v) = text(d, MEM_MANUFACTURER) {
            facts.put(&k("manufacturer"), v);
        }
        if let Some(v) = text(d, MEM_PART) {
            facts.put(&k("part_number"), v);
        }
    }
}

/// The SMBIOS items of this machine, or `smbios.error`.
pub fn smbios(facts: &mut Facts) {
    match smbios::table() {
        Ok(t) => smbios_items(facts, &t),
        Err(e) => facts.put("smbios.error", &e.to_string()),
    }
}

// --- Windows version ---------------------------------------------------------------------------------------

/// Registry key of the Windows version values.
pub const CURRENT_VERSION_KEY: &str = r"SOFTWARE\Microsoft\Windows NT\CurrentVersion";
/// Longest Windows version fact kept, in bytes after escaping.
pub const OS_TEXT_BYTES: usize = 64;

/// The values [`os_items`] reads: from `HKLM\SOFTWARE\Microsoft\Windows NT\CurrentVersion` (`None`: missing or
/// unreadable) and `RtlGetVersion`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct OsValues {
    /// `CurrentBuildNumber` (REG_SZ).
    pub build_number: Option<String>,
    /// `UBR` (REG_DWORD, the update build revision); `None` when missing or of another type.
    pub ubr: Option<u32>,
    /// `DisplayVersion` (REG_SZ, for example `25H2`).
    pub display_version: Option<String>,
    /// `EditionID` (REG_SZ, for example `Professional`).
    pub edition: Option<String>,
    /// `RtlGetVersion`'s build number.
    pub rtl_build: Option<u32>,
}

/// The Windows version facts (PG-02 item 1, sensors.md section 12): `os.build` = `<CurrentBuildNumber>.<UBR>`, with
/// `RtlGetVersion`'s build when the registry's is missing, is not a number or differs (then without the UBR, which
/// belongs to the registry's build); `os.version` = `DisplayVersion`; `os.edition` = `EditionID`. `ProductName`
/// is never read (it reads "Windows 10" on Windows 11). The texts are escaped and cut to [`OS_TEXT_BYTES`] bytes
/// (`sanitize::text`); a value that is missing or blank gives no fact.
pub fn os_items(facts: &mut Facts, v: &OsValues) {
    let registry_build = v
        .build_number
        .as_deref()
        .map(str::trim)
        .filter(|b| !b.is_empty() && b.bytes().all(|c| c.is_ascii_digit()))
        .and_then(|b| b.parse::<u32>().ok());
    let build = match (registry_build, v.rtl_build) {
        (Some(r), Some(k)) if r != k => Some(k),
        (Some(r), _) => Some(r),
        (None, k) => k,
    };
    if let Some(b) = build {
        let text = match v.ubr.filter(|_| registry_build == Some(b)) {
            Some(u) => format!("{b}.{u}"),
            None => b.to_string(),
        };
        facts.put("os.build", &text);
    }
    for (key, value) in [
        ("os.version", &v.display_version),
        ("os.edition", &v.edition),
    ] {
        if let Some(t) = value.as_deref().map(str::trim).filter(|t| !t.is_empty()) {
            facts.put(key, &perfy_model::sanitize::text(t, OS_TEXT_BYTES));
        }
    }
}

/// The values of `key` (under `HKEY_LOCAL_MACHINE`) and `RtlGetVersion`'s build; a value that cannot be read is
/// `None` (a missing key gives no registry value, and the build comes from `RtlGetVersion`).
pub fn os_values(key: &str) -> OsValues {
    let string = |name: &str| {
        reg::hklm_strings(key, name)
            .ok()
            .flatten()
            .and_then(|v| v.into_iter().next())
    };
    OsValues {
        build_number: string("CurrentBuildNumber"),
        ubr: reg::hklm_dword(key, "UBR").ok().flatten(),
        display_version: string("DisplayVersion"),
        edition: string("EditionID"),
        rtl_build: perfy_win::nt::os_version().ok().map(|v| v.build),
    }
}

/// The Windows version facts of this PC.
pub fn os_version(facts: &mut Facts) {
    os_items(facts, &os_values(CURRENT_VERSION_KEY));
}

// --- Microcode --------------------------------------------------------------------------------------------

/// The running microcode revision from the `Update Revision` value of processor 0 (REG_BINARY, written by
/// the kernel at boot): 4 bytes are the little-endian revision (AMD, the MSR `PATCH_LEVEL` value, measured
/// here: `27 40 40 0B` = 0x0B404027); 8 bytes are a little-endian 64-bit value whose non-zero half is the
/// revision (Intel keeps it in the high half, as `IA32_BIOS_SIGN_ID`). `None` for any other length, for two
/// non-zero halves, and for 0 (no update reported).
pub fn microcode_revision(data: &[u8]) -> Option<u32> {
    let rev = match data.len() {
        4 => u32::from_le_bytes(data.try_into().ok()?),
        8 => {
            let v = u64::from_le_bytes(data.try_into().ok()?);
            let (lo, hi) = (v as u32, (v >> 32) as u32);
            match (lo, hi) {
                (0, h) => h,
                (l, 0) => l,
                _ => return None,
            }
        }
        _ => return None,
    };
    (rev != 0).then_some(rev)
}

/// `cpu.microcode` as `0x` and eight upper-case hex digits (the AMD patch level that advice D1 compares
/// with the platform facts), or `microcode.error`.
pub fn microcode(facts: &mut Facts) {
    match reg::hklm_binary(CPU0_KEY, "Update Revision") {
        Ok(Some(data)) => match microcode_revision(&data) {
            Some(rev) => facts.put("cpu.microcode", &format!("0x{rev:08X}")),
            None => facts.put(
                "microcode.error",
                &format!("unrecognised Update Revision ({} bytes)", data.len()),
            ),
        },
        Ok(None) => facts.put("microcode.error", "no Update Revision value"),
        Err(e) => facts.put("microcode.error", &e.to_string()),
    }
}

// --- CPU identity and core groups -------------------------------------------------------------------------

/// A CPUID field as `0x` and upper-case hexadecimal digits without padding (`0x6`, `0xB7`, `0x1A`): the form of
/// `cpu.family`, `cpu.model` and `cpu.stepping` (cpu-support.md §5.2).
pub fn hex_fact(v: u32) -> String {
    format!("0x{v:X}")
}

/// The CPUID items: `cpu.vendor` (the vendor string as read, without NULs or surrounding blanks; absent when
/// nothing is left), `cpu.family`, `cpu.model` and `cpu.stepping` (display values, [`hex_fact`]).
pub fn identity_items(facts: &mut Facts, id: &perfy_win::cpu::CpuIdentity) {
    let vendor = id.vendor.replace('\0', "");
    let vendor = vendor.trim();
    if !vendor.is_empty() {
        facts.put("cpu.vendor", vendor);
    }
    facts.put("cpu.family", &hex_fact(id.family));
    facts.put("cpu.model", &hex_fact(id.model));
    facts.put("cpu.stepping", &hex_fact(id.stepping));
}

/// The items of the core groups (cpu-support.md §5.2), for each group entity `cpu/pkgP/ccdC` of the CPU
/// provider's layout: `cpu.pkgP.ccdC.kind` (`ccd`, `cores`, `p_cores`, `e_cluster`), `.efficiency_class`, `.cores`
/// and `.lps` (decimal), `.l2_bytes` (the level-2 cache of the group's first core: an E-core cluster's shared L2,
/// else one core's; absent when unknown or 0) and `.l3_bytes` (X3D-PLACEMENT, the largest L3 a processor of the
/// group shares; absent when unknown). Then `cpu.hybrid` (`yes` when the cores have more than one EfficiencyClass,
/// else `no`) and `cpu.smt` (`yes` when a core has two or more logical processors, else `no`). The analysis takes
/// the group with the strictly largest L3 as the V-Cache CCD (`perfy_analyze::inventory::vcache_ccd`); nothing here
/// assumes CCD0.
pub(crate) fn group_items(
    facts: &mut Facts,
    groups: &[crate::providers::cpu::GroupFacts],
    hybrid: bool,
    smt: bool,
) {
    for g in groups {
        let prefix = g.entity.as_str().replace('/', ".");
        let key = |name: &str| format!("{prefix}.{name}");
        if let Some(kind) = g.kind.fact() {
            facts.put(&key("kind"), kind);
        }
        facts.put(&key("efficiency_class"), &g.efficiency_class.to_string());
        facts.put(&key("cores"), &g.cores.to_string());
        facts.put(&key("lps"), &g.lps.to_string());
        if let Some(b) = g.l2_bytes.filter(|&b| b != 0) {
            facts.put(&key("l2_bytes"), &b.to_string());
        }
        if let Some(b) = g.l3_bytes {
            facts.put(&key("l3_bytes"), &b.to_string());
        }
    }
    let yes = |b: bool| if b { "yes" } else { "no" };
    facts.put("cpu.hybrid", yes(hybrid));
    facts.put("cpu.smt", yes(smt));
}

/// The CPU items of a layout: [`group_items`] from the provider's groups.
pub(crate) fn layout_items(
    facts: &mut Facts,
    layout: &crate::providers::cpu::Layout,
    t: &perfy_win::cpu::Topology,
) {
    group_items(facts, &layout.group_facts(t), layout.hybrid(), layout.smt());
}

/// The CPU identity (CPUID, always readable) and the core groups from the CPU topology
/// (`GetLogicalProcessorInformationEx`, the entity tree of the CPU provider), or `l3.error` when the topology
/// cannot be read or has no processor (the identity items are still written).
pub fn cpu_topology(facts: &mut Facts) {
    identity_items(facts, &perfy_win::cpu::identity());
    let topology = match perfy_win::cpu::topology() {
        Ok(t) => t,
        Err(e) => return facts.put("l3.error", &e.to_string()),
    };
    match crate::providers::cpu::Layout::from_topology(&topology) {
        Ok(layout) => layout_items(facts, &layout, &topology),
        Err(e) => facts.put("l3.error", &e),
    }
}

// --- Energy meter channels -------------------------------------------------------------------------------

/// `emi.unknown_channels`: the energy-meter channel names the power provider does not know and stores nothing for
/// (`_DRAM`, `_PSYS`, another driver's naming; cpu-support.md §4.1 and §4.5), sorted and comma-separated; written
/// only when there is one, so that a tester report shows them.
pub fn emi_items(facts: &mut Facts, names: &[Vec<String>]) {
    let unknown = crate::providers::power::unknown_channels(names);
    if !unknown.is_empty() {
        facts.put("emi.unknown_channels", &unknown.join(","));
    }
}

/// The channel names of every energy meter that opens (`GUID_DEVICE_ENERGY_METER`, read-only metadata). Nothing is
/// written when there is no meter or none opens: the power provider reports that state.
pub fn emi(facts: &mut Facts) {
    let Ok(paths) = perfy_win::emi::meter_paths() else {
        return;
    };
    let names: Vec<Vec<String>> = paths
        .iter()
        .filter_map(|p| perfy_win::emi::Meter::open(p).ok())
        .map(|m| m.metadata.channels.iter().map(|c| c.name.clone()).collect())
        .collect();
    emi_items(facts, &names);
}

// --- Power plan -------------------------------------------------------------------------------------------

/// The power schemes Perfy names: the Windows schemes (`SCHEME_BALANCED`, `SCHEME_MIN`, `SCHEME_MAX`), the
/// Ultimate Performance template and AMD's Ryzen Balanced scheme from older chipset packages *(GUID from
/// community sources)*.
pub const SCHEMES: [(u128, &str); 5] = [
    (0x381b4222_f694_41f0_9685_ff5bb260df2e, "Balanced"),
    (0x8c5e7fda_e8bf_4a96_9a85_a6e23a8c635c, "High performance"),
    (0xa1841308_3541_4fab_bc81_f71556f20b4a, "Power saver"),
    (
        0xe9a42b02_d5df_448d_aa00_03f14749eb61,
        "Ultimate Performance",
    ),
    (0x9897998c_92de_4669_853f_b7cd3ecb2790, "AMD Ryzen Balanced"),
];

/// The items of the active scheme: `power.plan` is the name of a known scheme, else `custom`;
/// `power.plan_guid` is written for known schemes only (the GUID of a scheme created on this machine, for
/// example a copy of Ultimate Performance made with `powercfg -duplicatescheme`, is a random per-machine
/// identifier).
pub fn power_plan_items(facts: &mut Facts, scheme: u128) {
    match SCHEMES.iter().find(|(g, _)| *g == scheme) {
        Some((g, name)) => {
            facts.put("power.plan", name);
            facts.put("power.plan_guid", &perfy_win::power::guid_text(*g));
        }
        None => facts.put("power.plan", "custom"),
    }
}

/// The active power scheme, or `power.error`.
pub fn power_plan(facts: &mut Facts) {
    match perfy_win::power::active_scheme() {
        Ok(g) => power_plan_items(facts, g),
        Err(e) => facts.put("power.error", &e.to_string()),
    }
}

// --- AMD 3D V-Cache Performance Optimizer -----------------------------------------------------------------

/// The Win32 service and the kernel driver of the AMD 3D V-Cache Performance Optimizer (chipset package),
/// as measured on this machine; the SCM is asked for these two names only.
pub const X3D_SERVICE: &str = "amd3dvcacheSvc";
pub const X3D_DRIVER: &str = "amd3dvcache";
/// Largest driver image whose version resource is read.
const MAX_DRIVER_IMAGE: u64 = 16 << 20;

/// The name of an SCM `dwCurrentState`.
pub fn service_state(state: u32) -> &'static str {
    match state {
        1 => "stopped",
        2 => "start pending",
        3 => "stop pending",
        4 => "running",
        5 => "continue pending",
        6 => "pause pending",
        7 => "paused",
        _ => "unknown",
    }
}

/// The name of an SCM `dwStartType`.
pub fn start_type(start: u32) -> &'static str {
    match start {
        0 => "boot",
        1 => "system",
        2 => "automatic",
        3 => "manual",
        4 => "disabled",
        _ => "unknown",
    }
}

/// The X3D items: `x3d.service` (state, or `absent`) with `x3d.service_start`, and `x3d.driver` (the
/// driver file version, `present` when it cannot be read, or `absent`) with `x3d.driver_state`.
pub fn x3d_items(
    facts: &mut Facts,
    service: Option<&ServiceConfig>,
    driver: Option<(&ServiceConfig, Option<FileVersion>)>,
) {
    match service {
        Some(s) => {
            facts.put("x3d.service", service_state(s.state));
            facts.put("x3d.service_start", start_type(s.start_type));
        }
        None => facts.put("x3d.service", "absent"),
    }
    match driver {
        Some((d, version)) => {
            facts.put(
                "x3d.driver",
                &version.map_or_else(|| "present".to_owned(), |v| v.to_string()),
            );
            facts.put("x3d.driver_state", service_state(d.state));
        }
        None => facts.put("x3d.driver", "absent"),
    }
}

/// The file version of a driver image from its SCM `ImagePath`, read through a bounded file read.
fn driver_version(image_path: &str) -> Option<FileVersion> {
    // The Windows folder from the OS, not the SystemRoot variable; the ImagePath comes from the registry,
    // so a network or relative path is never opened (BC-74).
    let root = perfy_win::oscheck::system_root().ok()?;
    let path = perfy_win::scm::driver_path(image_path, &root)?;
    perfy_win::netpath::check(&path).ok()?;
    match read_driver_image(path) {
        super::FileRead::Bytes(bytes) => pe::file_version(&bytes),
        _ => None,
    }
}

/// The bytes of the driver image at `path` (a local path), at most [`MAX_DRIVER_IMAGE`]: within the inventory's file
/// wait, so that an oplock a user takes on the readable image cannot hold the snapshot (R14-F01), and in a place of
/// the driver image reads (`DRIVER_IMAGE_READS`), so that a stuck read of another source cannot skip it (W2CR-F01).
/// Opened by path: inbox driver images have a second link (WinSxS), which `fsobj::open_file` refuses, and an
/// ImagePath folder only administrators can change is no reparse risk.
pub fn read_driver_image(path: String) -> super::FileRead {
    super::read_with_wait(&super::DRIVER_IMAGE_READS, super::FILE_WAIT, move || {
        let file = match std::fs::File::open(path) {
            Ok(file) => file,
            Err(e) => return super::open_failure(&e),
        };
        let mut bytes = Vec::new();
        match file
            .take(MAX_DRIVER_IMAGE.saturating_add(1))
            .read_to_end(&mut bytes)
        {
            Ok(_) if bytes.len() as u64 > MAX_DRIVER_IMAGE => super::FileRead::TooLarge,
            Ok(_) => super::FileRead::Bytes(bytes),
            Err(e) => super::FileRead::Refused(e.to_string()),
        }
    })
}

/// The X3D service and driver (read-only SCM queries of the two names), or `x3d.error`.
pub fn x3d(facts: &mut Facts) {
    let service = match scm::query_service(X3D_SERVICE) {
        Ok(s) => s,
        Err(e) => return facts.put("x3d.error", &e.to_string()),
    };
    let driver = match scm::query_service(X3D_DRIVER) {
        Ok(d) => d,
        Err(e) => return facts.put("x3d.error", &e.to_string()),
    };
    let version = driver.as_ref().and_then(|d| driver_version(&d.image_path));
    x3d_items(
        facts,
        service.as_ref(),
        driver.as_ref().map(|d| (d, version)),
    );
}

// --- VBS and HVCI -----------------------------------------------------------------------------------------

/// Registry configuration of virtualization-based security and of HVCI (memory integrity); read only.
const DEVICE_GUARD_KEY: &str = r"SYSTEM\CurrentControlSet\Control\DeviceGuard";
const HVCI_KEY: &str =
    r"SYSTEM\CurrentControlSet\Control\DeviceGuard\Scenarios\HypervisorEnforcedCodeIntegrity";

/// The running state comes from the code-integrity options of the kernel (`SystemCodeIntegrityInformation`,
/// no WMI: BC-28); the configuration (`Some(true)`: enabled in the registry, `Some(false)`: not, `None`:
/// unreadable) only tells "configured, not running" from "off".
///
/// `vbs.state`: `running` when Isolated User Mode (the secure kernel) runs, else `configured, not running`,
/// `off`, or `not running` when the configuration is unreadable. `hvci.state`: `audit` in audit mode,
/// `running` when kernel-mode code integrity is hypervisor-enforced, else as for VBS.
pub fn vbs_items(
    facts: &mut Facts,
    options: u32,
    vbs_configured: Option<bool>,
    hvci_configured: Option<bool>,
) {
    use perfy_win::nt::code_integrity as ci;
    let idle = |configured: Option<bool>| match configured {
        Some(true) => "configured, not running",
        Some(false) => "off",
        None => "not running",
    };
    let vbs_config = match (vbs_configured, hvci_configured) {
        (Some(true), _) | (_, Some(true)) => Some(true),
        (Some(false), Some(false)) => Some(false),
        _ => None,
    };
    facts.put(
        "vbs.state",
        if options & ci::HVCI_IUM_ENABLED != 0 {
            "running"
        } else {
            idle(vbs_config)
        },
    );
    facts.put(
        "hvci.state",
        if options & ci::HVCI_KMCI_AUDITMODE_ENABLED != 0 {
            "audit"
        } else if options & ci::HVCI_KMCI_ENABLED != 0 {
            "running"
        } else {
            idle(hvci_configured)
        },
    );
}

/// A registry flag: a non-zero DWORD is `true`, a missing value `false`, an unreadable one `None`.
fn flag(key: &str, value: &str) -> Option<bool> {
    reg::hklm_dword(key, value)
        .ok()
        .map(|v| v.is_some_and(|v| v != 0))
}

/// The VBS and HVCI state, or `vbs.error`.
pub fn vbs(facts: &mut Facts) {
    match perfy_win::nt::code_integrity_options() {
        Ok(options) => vbs_items(
            facts,
            options,
            flag(DEVICE_GUARD_KEY, "EnableVirtualizationBasedSecurity"),
            flag(HVCI_KEY, "Enabled"),
        ),
        Err(e) => facts.put("vbs.error", &e.to_string()),
    }
}

// --- Facts of the agent -----------------------------------------------------------------------------------

/// Facts the collector cannot read and the agent (M4a, user session) will: the key family and the reason.
/// The collector writes `not_available.<family>` rather than a value, so that a rule never reads a
/// placeholder as a state (advice D5 would take any `game_mode` other than `on` as "off").
pub const AGENT_FACTS: [(&str, &str); 2] = [
    ("game_mode", "per-user setting, read by the agent"),
    (
        "bitlocker",
        "shell property System.Volume.BitLockerProtection, read by the agent",
    ),
];

/// The `not_available.<family>` items of [`AGENT_FACTS`].
pub fn agent_facts(facts: &mut Facts) {
    for (family, why) in AGENT_FACTS {
        facts.put(&format!("not_available.{family}"), why);
    }
}

// --- GPU kind ---------------------------------------------------------------------------------------------

/// `gpu.<i>.kind`: `integrated` or `discrete` from the adapter type's hybrid flags when the system is a
/// hybrid (switchable graphics) one; otherwise from the segment groups: a UMA adapter has no non-local
/// memory budget (`integrated`), a discrete adapter reaches system memory through a non-local group
/// (`discrete`). Desktop systems set no hybrid flag (measured here: 0x230B on the discrete GPU, 0x2303 on
/// the integrated one). `unknown` when neither query answers.
pub fn gpu_kind(adapter_type: Option<u32>, non_local: Option<u64>) -> &'static str {
    use perfy_win::d3dkmt::adapter_type as at;
    match (adapter_type, non_local) {
        (Some(t), _) if t & at::HYBRID_INTEGRATED != 0 => "integrated",
        (Some(t), _) if t & at::HYBRID_DISCRETE != 0 => "discrete",
        (_, Some(0)) => "integrated",
        (_, Some(_)) => "discrete",
        (_, None) => "unknown",
    }
}

#[cfg(test)]
#[path = "inventory_platform_tests.rs"]
mod tests;
