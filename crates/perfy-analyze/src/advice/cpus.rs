//! The CPU facts table (cpu-support.md §7.5): one compiled-in row per processor model the advice names (desktop
//! parts, server parts seen on machines Perfy ran on, §1.1, and common Intel laptop parts, §1.2), found by the model
//! token of the inventory `cpu.name` ([`find`]).
//!
//! A row gives the vendor, the generation, the core counts, the CCD count and V-Cache layout, the L3 size, the
//! power figures (AMD TDP and PPT; Intel base and maximum turbo power, Tau and, for 13th and 14th generation, the
//! default profile of 2024), TjMax, Thermal Velocity Boost, the integrated graphics and the microcode group of rule
//! D1. `F` and `KF` Intel variants match their row without the integrated graphics. A model outside the table gets
//! no number from it: the rules then use their generic texts.
//!
//! Provenance (CS-D8): released product specifications do not change, so these facts never expire. Each row carries
//! its [`Provenance`]: the desktop rows are offline knowledge as of 2026-10-15, not checked at the vendor pages
//! ([`CAVEAT`]) until a facts review with network access; a server row names the listings it was checked against; the
//! laptop rows were checked at Intel's product pages ([`INTEL_MOBILE`]). The Intel default profiles and the microcode
//! fix follow the lower-bound rules of advisor.md §6.4 instead.
//!
//! A laptop row ([`Socket::Bga`], [`CpuSpec::mobile`]) is a processor soldered to its board, whose power limits the PC
//! maker sets for the machine's cooling: no rule compares its limits with an Intel figure (D14, X.power) or names a
//! desktop BIOS profile, a larger processor (BUILD.cpu) or a desktop cooler (X.cooling) for it.

use super::date::Date;
use super::facts::{Fact, MicrocodeFix};

/// The as-of date of the desktop rows.
pub const AS_OF: (i32, u8, u8) = (2026, 10, 15);
/// The source class of the desktop rows.
pub const SOURCE: &str = "AMD and Intel product specifications";
/// The caveat of the desktop rows until a facts review checks them at the vendor page.
pub const CAVEAT: &str = "offline knowledge, not checked at the vendor page";

/// Where a row's figures come from: the source class, the as-of date and the caveat its texts carry.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Provenance {
    pub source: &'static str,
    pub as_of: (i32, u8, u8),
    pub caveat: &'static str,
}

impl Provenance {
    /// "source, as of D; caveat".
    pub fn text(&self) -> String {
        let (y, m, d) = self.as_of;
        format!(
            "{}, as of {y:04}-{m:02}-{d:02}; {}",
            self.source, self.caveat
        )
    }
}

/// The provenance of the desktop rows.
pub const OFFLINE: Provenance = Provenance {
    source: SOURCE,
    as_of: AS_OF,
    caveat: CAVEAT,
};

/// The provenance of the laptop rows (221c, cpu-support.md §1.2): every figure read on the model's intel.com
/// specification page on 2026-11-11 (cores, threads, cache, TDP or processor base power, configurable TDP, maximum
/// turbo power where the page lists one, Tjunction, graphics).
pub const INTEL_MOBILE: Provenance = Provenance {
    source: "Intel product specification pages (intel.com)",
    as_of: (2026, 11, 11),
    caveat: "checked at Intel's product page; the PC maker sets the power limits of a laptop processor",
};

/// The Core i7-8550U row: its intel.com page files it under "Kaby Lake", the other 8th generation U parts under
/// "Kaby Lake R" (the same die); its other figures are the page's.
pub const INTEL_MOBILE_8550U: Provenance = Provenance {
    source: "Intel product specification pages (intel.com)",
    as_of: (2026, 11, 11),
    caveat: "checked at Intel's product page, which names its code name Kaby Lake, not Kaby Lake R; the PC maker \
             sets the power limits of a laptop processor",
};

/// The provenance of the Xeon Platinum 8259CL row (CPU-SUPPORT, 2026-11-09): a part Intel made for AWS, which
/// Intel's product pages do not list. Cores and threads from AWS's instance specifications (g4dn.metal: 48 cores over
/// two processors) and PassMark's listing; the base clock from the name Windows reads; the L3 from Linux
/// `/proc/cpuinfo` listings (36 608 KiB); the TDP 210 W from PassMark, HMC, PC-Builds and reseller listings, none
/// citing a source, against 165 W in one reseller's table (rechecked 2026-11-09); Intel's own 24-core Cascade Lake
/// parts bracket it (Platinum 8260, 2.4 GHz: 165 W; Platinum 8268, 2.9 GHz: 205 W).
pub const XEON_8259CL: Provenance = Provenance {
    source: "AWS instance specifications and PassMark and OpenBenchmarking listings",
    as_of: (2026, 11, 9),
    caveat: "a custom part that Intel's product pages do not list; the TDP is from listings that cite no source, one of which says 165 W",
};

/// Whether Intel's list of affected models and default power profiles were confirmed at a facts review (CS-D6).
/// Until then D14's finding stays Info, with "unverified" in its evidence. D1's Intel microcode finding does not
/// read this: it is a Warning since 250, at medium confidence.
pub const INTEL_FACTS_CONFIRMED: bool = false;

/// D14 (REL-F09): the K processors whose default PL1 Intel's documents, read on 2026-11-22, do not give, so D14
/// compares only their PL2 (with the maximum turbo power) and a missing limit. Read: the 12th generation datasheet
/// (Intel 655258, Volume 1, rev. 011 of 2025-05-30, "Package Turbo Specifications (S / HX - Processor Lines)"), which
/// lists for the 8+8 core 125 W line of the Core i9-12900K a recommended PL1 of 125 W with a 56 s time window and a
/// PL2 of 241 W, gives no minimum or maximum for either, and refers to the PKG_PWR_SKU register (614h) for the default
/// limits; Intel's product page of the i9-12900K (base power 125 W, maximum turbo power 241 W); Intel's Core Ultra
/// 200S launch briefing of October 2024 (base power 125 W; maximum turbo power 250 W for the 285K and 265K, 159 W for
/// the 245K; its tests run the 285K and 265K at PL1 = PL2 = 250 W). The Core Ultra 200S datasheet (Intel 832586) did
/// not download. Reviews give PL1 = PL2 = the maximum turbo power as Intel's default for these K processors
/// (TechPowerUp, Igor's Lab, Tom's Hardware, as cited in the reliability review of 2026-11-22), against the base power
/// D14 compared PL1 with.
pub const PL1_DEFAULT_UNDOCUMENTED: &[&str] = &["12900K", "245K", "265K", "285K"];

/// The vendor of a row.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CpuVendor {
    Amd,
    Intel,
}

/// Where the 3D V-Cache sits (cpu-support.md §7.5).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum VCache {
    None,
    /// One CCD, with V-Cache: every core has it.
    OnlyCcd,
    /// Two CCDs, V-Cache on one: Windows needs the CCD preference (rule D5).
    OneOfTwo,
    /// V-Cache on every CCD.
    EveryCcd,
}

/// The socket a row's processor fits (N3A-F04): BUILD.cpu names a processor with more cores only when the table
/// lists one for the same socket.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Socket {
    Am4,
    Am5,
    Lga1700,
    Lga1851,
    /// Intel Xeon Scalable, 1st and 2nd generation (Skylake-SP, Cascade Lake).
    Lga3647,
    /// A processor soldered to its board (Intel FCBGA1356, FCBGA1528, FCBGA1449, FCBGA1744: the laptop rows,
    /// cpu-support.md §1.2): it cannot be replaced, and the PC maker sets its power limits.
    Bga,
}

impl Socket {
    pub fn name(self) -> &'static str {
        match self {
            Socket::Am4 => "AM4",
            Socket::Am5 => "AM5",
            Socket::Lga1700 => "LGA1700",
            Socket::Lga1851 => "LGA1851",
            Socket::Lga3647 => "LGA3647",
            Socket::Bga => "BGA, soldered",
        }
    }

    /// Whether the socket takes server processors (cpu-support.md §1.1): their rows give figures for the texts,
    /// never a purchase, and a machine with one is often a virtual machine that sees only some of its cores.
    pub fn server(self) -> bool {
        match self {
            Socket::Lga3647 => true,
            Socket::Am4 | Socket::Am5 | Socket::Lga1700 | Socket::Lga1851 | Socket::Bga => false,
        }
    }

    /// Whether the processor is soldered to its board (cpu-support.md §1.2): a laptop (mobile) part, also found in
    /// mini PCs.
    pub fn soldered(self) -> bool {
        self == Socket::Bga
    }
}

/// The integrated graphics of a row.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Igpu {
    None,
    /// The 2-CU RDNA 2 graphics of every Zen 4 and Zen 5 desktop part.
    Rdna2TwoCu,
    Radeon760M,
    Radeon780M,
    Uhd730,
    Uhd770,
    /// Arc (Xe-LPG), 4 Xe-cores.
    Arc4Xe,
    /// Kaby Lake R laptop parts.
    Uhd620,
    /// Whiskey Lake laptop parts, as Intel's pages name it.
    Uhd8thGen,
    /// Comet Lake laptop parts, as Intel's pages name it.
    Uhd10thGen,
    /// Tiger Lake: Iris Xe with 80 or 96 execution units.
    IrisXe80,
    IrisXe96,
    /// Alder Lake and Raptor Lake U and P: "Iris Xe Graphics eligible", named UHD Graphics when the memory is not
    /// dual-channel (Intel's footnote), with 80 or 96 execution units.
    IrisXeEligible80,
    IrisXeEligible96,
}

impl Igpu {
    pub fn text(self) -> &'static str {
        match self {
            Igpu::None => "none",
            Igpu::Rdna2TwoCu => "Radeon graphics (2 compute units)",
            Igpu::Radeon760M => "Radeon 760M",
            Igpu::Radeon780M => "Radeon 780M",
            Igpu::Uhd730 => "UHD Graphics 730",
            Igpu::Uhd770 => "UHD Graphics 770",
            Igpu::Arc4Xe => "Arc graphics (4 Xe-cores)",
            Igpu::Uhd620 => "UHD Graphics 620",
            Igpu::Uhd8thGen => "UHD Graphics for 8th generation processors",
            Igpu::Uhd10thGen => "UHD Graphics for 10th generation processors",
            Igpu::IrisXe80 => "Iris Xe Graphics (80 execution units)",
            Igpu::IrisXe96 => "Iris Xe Graphics (96 execution units)",
            Igpu::IrisXeEligible80 => {
                "Iris Xe Graphics with dual-channel memory, else UHD Graphics (80 execution units)"
            }
            Igpu::IrisXeEligible96 => {
                "Iris Xe Graphics with dual-channel memory, else UHD Graphics (96 execution units)"
            }
        }
    }
}

/// The microcode group of rule D1: models that need a microcode revision at least as new as the group's fix.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum MicrocodeGroup {
    /// Intel 13th and 14th generation desktop processors with a base power of 65 W or more, which Intel's 2024
    /// microcode updates protect from a voltage increase that can make them unstable over time.
    RaptorLakeVmin,
}

impl MicrocodeGroup {
    pub const ALL: [MicrocodeGroup; 1] = [MicrocodeGroup::RaptorLakeVmin];

    /// The CPUID models (family 6) of the group's dies, as `cpu.model` writes them (cpu-support.md §3.1,
    /// *unverified*).
    pub fn models(self) -> &'static [u64] {
        match self {
            MicrocodeGroup::RaptorLakeVmin => &[0xB7, 0xBF],
        }
    }

    /// The first fixed revision, a lower bound (DEC-113): Intel's 0x12F of May 2025, the latest revision of its fix
    /// of 2024 (724: Intel's announcement read again on 2027-01-01, nothing later) *(list unverified, CS-D6)*.
    pub fn fix(self) -> Fact<MicrocodeFix> {
        match self {
            MicrocodeGroup::RaptorLakeVmin => Fact::new(
                MicrocodeFix {
                    revision: 0x12F,
                    advisory: "Intel's fix of the voltage increase of 13th and 14th generation desktop processors \
                               (2024, latest revision of May 2025)"
                        .to_owned(),
                    later: None,
                },
                Date::new(2027, 1, 1).unwrap_or_else(|| Date::from_days(0)),
                "Intel's announcement of microcode 0x12F (community.intel.com, 2025-05-01)",
                Some("unverified: the list of models is to be confirmed at a facts review"),
            ),
        }
    }
}

/// The power figures of a row, in watts and seconds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Power {
    Amd {
        tdp_w: u16,
        /// The stock package power tracking limit; `None` when not known.
        ppt_w: Option<u16>,
    },
    Intel {
        /// Processor base power (PL1 by specification).
        base_w: u16,
        /// Maximum turbo power (PL2 by specification).
        turbo_w: u16,
        /// Tau, the PL1 time window by specification.
        tau_s: Option<u16>,
        /// Intel's default profile of 2024 for 13th and 14th generation (the highest profile below the "Extreme"
        /// one of the KS parts): (PL1, PL2).
        default_profile_w: Option<(u16, u16)>,
    },
    /// TDP-class figures only, no maximum turbo power, PPT or default profile, so no rule compares a power limit with
    /// them: a server processor (cpu-support.md §1.1), and an Intel laptop processor before the 12th generation
    /// (§1.2), whose page lists a TDP and a configurable TDP. (The name predates the laptop rows; the `perfy` crate
    /// matches on it.)
    Server {
        /// The TDP; `None` when the maker lists none (Tiger Lake UP3 lists a configurable TDP range only).
        tdp_w: Option<u16>,
        /// A laptop processor's configurable TDP-down and TDP-up, each `None` when not listed.
        ctdp_w: (Option<u16>, Option<u16>),
    },
}

/// One row of the table.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct CpuSpec {
    /// The model token as `cpu.name` writes it, upper case, without the `i5-` brand prefix (`9800X3D`, `13900K`,
    /// `285K`).
    pub token: &'static str,
    /// The model as the texts name it (`Ryzen 7 9800X3D`, `Core i9-13900K`, `Core Ultra 9 285K`).
    pub name: &'static str,
    pub vendor: CpuVendor,
    pub generation: &'static str,
    pub socket: Socket,
    pub p_cores: u8,
    /// E-cores (Intel hybrid parts); 0 elsewhere.
    pub e_cores: u8,
    pub threads: u8,
    /// CCDs on AMD (1 for a monolithic APU); 0 on Intel.
    pub ccds: u8,
    pub vcache: VCache,
    /// The total L3, KiB (35.75 MiB on the Xeon Platinum 8259CL).
    pub l3_kib: u32,
    pub power: Power,
    /// TjMax (AMD: the temperature up to which it boosts by design; Intel: the TCC activation temperature), °C.
    pub tjmax_c: Option<u8>,
    /// Thermal Velocity Boost (Intel i9): one or two clock bins less above 70 °C, by design.
    pub tvb: bool,
    pub igpu: Igpu,
    pub microcode: Option<MicrocodeGroup>,
    pub provenance: Provenance,
}

impl CpuSpec {
    /// The total L3 in whole MiB, rounded down.
    pub fn l3_mib(&self) -> u32 {
        self.l3_kib / 1024
    }

    /// The total L3 as the texts write it: "36 MiB", "35.75 MiB".
    pub fn l3_text(&self) -> String {
        let (mib, rest) = (self.l3_kib / 1024, self.l3_kib % 1024);
        if rest == 0 {
            format!("{mib} MiB")
        } else {
            let hundredths = rest.saturating_mul(100) / 1024;
            let digits = format!("{hundredths:02}");
            format!("{mib}.{} MiB", digits.trim_end_matches('0'))
        }
    }

    /// Whether the row is a server processor ([`Socket::server`]).
    pub fn server(&self) -> bool {
        self.socket.server()
    }

    /// Whether the row is a laptop (mobile) processor soldered to its board ([`Socket::soldered`]): the PC maker
    /// sets its power limits, and it cannot be replaced.
    pub fn mobile(&self) -> bool {
        self.socket.soldered()
    }

    /// The highest power limit Intel's own figures give for the model: the default profile's larger limit, else
    /// the maximum turbo power. `None` on AMD, and on a laptop row ([`CpuSpec::mobile`]): its limits are the PC
    /// maker's, never compared with Intel's figure.
    pub fn intel_limit_bound_w(&self) -> Option<u16> {
        if self.mobile() {
            return None;
        }
        match self.power {
            Power::Intel {
                turbo_w,
                default_profile_w,
                ..
            } => Some(default_profile_w.map_or(turbo_w, |(pl1, pl2)| pl1.max(pl2).max(turbo_w))),
            Power::Amd { .. } | Power::Server { .. } => None,
        }
    }

    /// D14 (249): Intel's figure for each limit, as (PL1, PL2, from the default profile): the 2024 default profile
    /// (Intel Default Settings) when the row has one, else the processor base power for PL1 and the maximum turbo
    /// power for PL2. `None` where [`CpuSpec::intel_limit_bound_w`] is.
    pub fn intel_figures_w(&self) -> Option<(u16, u16, bool)> {
        if self.mobile() {
            return None;
        }
        match self.power {
            Power::Intel {
                default_profile_w: Some((pl1, pl2)),
                ..
            } => Some((pl1, pl2, true)),
            Power::Intel {
                base_w, turbo_w, ..
            } => Some((base_w, turbo_w, false)),
            Power::Amd { .. } | Power::Server { .. } => None,
        }
    }

    /// D14 (REL-F09): whether Intel's documents give the model's default PL1, so that D14 may compare PL1 with
    /// [`CpuSpec::intel_figures_w`]'s PL1 figure ([`PL1_DEFAULT_UNDOCUMENTED`] lists the rows where they do not).
    pub fn intel_pl1_default_documented(&self) -> bool {
        !PL1_DEFAULT_UNDOCUMENTED.contains(&self.token)
    }

    /// Whether the row's processor mixes P-cores and E-cores.
    pub fn hybrid(&self) -> bool {
        self.e_cores > 0
    }

    /// Its cores, P-cores and E-cores together.
    pub fn cores(&self) -> u8 {
        self.p_cores.saturating_add(self.e_cores)
    }

    /// The rows of the same vendor and socket with more cores (N3A-F04): what BUILD.cpu may name as a purchase.
    /// None for a soldered processor: no other one fits its board.
    pub fn larger_on_socket(&self) -> impl Iterator<Item = &'static CpuSpec> {
        let (vendor, socket, cores) = (self.vendor, self.socket, self.cores());
        TABLE.iter().filter(move |r| {
            !socket.soldered() && r.vendor == vendor && r.socket == socket && r.cores() > cores
        })
    }
}

/// A row found for an inventory `cpu.name`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CpuMatch {
    pub spec: &'static CpuSpec,
    /// An Intel `F` or `KF` variant: the same processor without integrated graphics.
    pub without_igpu: bool,
}

impl CpuMatch {
    /// The model as the texts name it, with the variant's `F` (`Core i9-13900KF`).
    pub fn name(&self) -> String {
        if self.without_igpu {
            format!("{}F", self.spec.name)
        } else {
            self.spec.name.to_owned()
        }
    }

    pub fn igpu(&self) -> Igpu {
        if self.without_igpu {
            Igpu::None
        } else {
            self.spec.igpu
        }
    }

    /// The row's evidence value: name, generation, cores, L3, limits, TjMax and provenance, for an evidence line.
    pub fn summary(&self) -> String {
        let s = self.spec;
        let cores = if s.e_cores > 0 {
            format!(
                "{}P + {}E cores, {} threads",
                s.p_cores, s.e_cores, s.threads
            )
        } else {
            format!("{} cores, {} threads", s.p_cores, s.threads)
        };
        let groups = match (s.vendor, s.ccds, s.vcache) {
            (CpuVendor::Intel, ..) => String::new(),
            (_, n, VCache::None) => format!(", {}", ccds_text(n)),
            (_, n, VCache::OnlyCcd) => format!(", {}, V-Cache", ccds_text(n)),
            (_, n, VCache::OneOfTwo) => format!(", {}, V-Cache on one", ccds_text(n)),
            (_, n, VCache::EveryCcd) => format!(", {}, V-Cache on every CCD", ccds_text(n)),
        };
        let power = match s.power {
            Power::Amd { tdp_w, ppt_w } => match ppt_w {
                Some(p) => format!("TDP {tdp_w} W, PPT {p} W"),
                None => format!("TDP {tdp_w} W"),
            },
            Power::Intel {
                base_w,
                turbo_w,
                default_profile_w,
                ..
            } => {
                let mut t = format!("base power {base_w} W, maximum turbo power {turbo_w} W");
                if let Some((pl1, pl2)) = default_profile_w {
                    t.push_str(&format!(", default profile PL1 {pl1} W and PL2 {pl2} W"));
                }
                t
            }
            Power::Server { tdp_w, ctdp_w } => tdp_class_text(tdp_w, ctdp_w),
        };
        let tjmax = s
            .tjmax_c
            .map_or_else(String::new, |t| format!(", TjMax {t} °C"));
        format!(
            "{} ({}{}): {cores}{groups}, {} L3, {power}{tjmax}, integrated graphics {} ({})",
            self.name(),
            s.generation,
            if s.mobile() { ", mobile" } else { "" },
            s.l3_text(),
            self.igpu().text(),
            s.provenance.text()
        )
    }
}

/// "TDP 15 W, configurable TDP 10 to 25 W", "TDP 15 W, configurable TDP-down 10 W", "configurable TDP 12 to 28 W",
/// "TDP 210 W".
fn tdp_class_text(tdp_w: Option<u16>, ctdp_w: (Option<u16>, Option<u16>)) -> String {
    let ctdp = match ctdp_w {
        (Some(down), Some(up)) => Some(format!("configurable TDP {down} to {up} W")),
        (Some(down), None) => Some(format!("configurable TDP-down {down} W")),
        (None, Some(up)) => Some(format!("configurable TDP-up {up} W")),
        (None, None) => None,
    };
    match (tdp_w.map(|w| format!("TDP {w} W")), ctdp) {
        (Some(t), Some(c)) => format!("{t}, {c}"),
        (Some(t), None) => t,
        (None, Some(c)) => c,
        (None, None) => "no TDP listed".to_owned(),
    }
}

fn ccds_text(n: u8) -> String {
    match n {
        1 => "1 CCD".to_owned(),
        n => format!("{n} CCDs"),
    }
}

const fn amd(tdp_w: u16, ppt_w: u16) -> Power {
    Power::Amd {
        tdp_w,
        ppt_w: Some(ppt_w),
    }
}

const fn intel(
    base_w: u16,
    turbo_w: u16,
    tau_s: u16,
    default_profile_w: Option<(u16, u16)>,
) -> Power {
    Power::Intel {
        base_w,
        turbo_w,
        tau_s: Some(tau_s),
        default_profile_w,
    }
}

#[allow(clippy::too_many_arguments)]
const fn ryzen(
    token: &'static str,
    name: &'static str,
    generation: &'static str,
    socket: Socket,
    cores: u8,
    ccds: u8,
    vcache: VCache,
    l3_mib: u32,
    power: Power,
    tjmax_c: Option<u8>,
    igpu: Igpu,
) -> CpuSpec {
    CpuSpec {
        token,
        name,
        vendor: CpuVendor::Amd,
        generation,
        socket,
        p_cores: cores,
        e_cores: 0,
        threads: cores.saturating_mul(2),
        ccds,
        vcache,
        l3_kib: l3_mib.saturating_mul(1024),
        power,
        tjmax_c,
        tvb: false,
        igpu,
        microcode: None,
        provenance: OFFLINE,
    }
}

#[allow(clippy::too_many_arguments)]
const fn intel_core(
    token: &'static str,
    name: &'static str,
    generation: &'static str,
    socket: Socket,
    (p_cores, e_cores, threads): (u8, u8, u8),
    l3_mib: u32,
    power: Power,
    tjmax_c: u8,
    tvb: bool,
    igpu: Igpu,
    microcode: Option<MicrocodeGroup>,
) -> CpuSpec {
    CpuSpec {
        token,
        name,
        vendor: CpuVendor::Intel,
        generation,
        socket,
        p_cores,
        e_cores,
        threads,
        ccds: 0,
        vcache: VCache::None,
        l3_kib: l3_mib.saturating_mul(1024),
        power,
        tjmax_c: Some(tjmax_c),
        tvb,
        igpu,
        microcode,
        provenance: OFFLINE,
    }
}

/// An Intel Xeon row (cpu-support.md §1.1): cores with Hyper-Threading, no E-cores, no integrated graphics, the TDP
/// only, and no TjMax (Intel's pages give a case temperature for Xeon parts, and nothing for a custom part), so the
/// classifier takes no thermal limit from the table.
#[allow(clippy::too_many_arguments)]
const fn xeon(
    token: &'static str,
    name: &'static str,
    generation: &'static str,
    socket: Socket,
    cores: u8,
    l3_kib: u32,
    tdp_w: u16,
    provenance: Provenance,
) -> CpuSpec {
    CpuSpec {
        token,
        name,
        vendor: CpuVendor::Intel,
        generation,
        socket,
        p_cores: cores,
        e_cores: 0,
        threads: cores.saturating_mul(2),
        ccds: 0,
        vcache: VCache::None,
        l3_kib,
        power: Power::Server {
            tdp_w: Some(tdp_w),
            ctdp_w: (None, None),
        },
        tjmax_c: None,
        tvb: false,
        igpu: Igpu::None,
        microcode: None,
        provenance,
    }
}

/// An Intel laptop row (cpu-support.md §1.2): soldered ([`Socket::Bga`]), TjMax 100 °C (every laptop row's page
/// lists a Tjunction of 100 °C), no Thermal Velocity Boost and no D1 microcode group (Intel's 2024 fix concerns
/// desktop processors).
#[allow(clippy::too_many_arguments)]
const fn intel_mobile(
    token: &'static str,
    name: &'static str,
    generation: &'static str,
    (p_cores, e_cores, threads): (u8, u8, u8),
    l3_mib: u32,
    power: Power,
    igpu: Igpu,
    provenance: Provenance,
) -> CpuSpec {
    CpuSpec {
        token,
        name,
        vendor: CpuVendor::Intel,
        generation,
        socket: Socket::Bga,
        p_cores,
        e_cores,
        threads,
        ccds: 0,
        vcache: VCache::None,
        l3_kib: l3_mib.saturating_mul(1024),
        power,
        tjmax_c: Some(100),
        tvb: false,
        igpu,
        microcode: None,
        provenance,
    }
}

/// A laptop processor's TDP with its configurable TDP-down and TDP-up (8th and 10th generation U).
const fn tdp(tdp_w: u16, down: Option<u16>, up: Option<u16>) -> Power {
    Power::Server {
        tdp_w: Some(tdp_w),
        ctdp_w: (down, up),
    }
}

/// A laptop processor's processor base power and maximum turbo power (12th and 13th generation U and P): Intel's
/// pages list no Tau and no default profile for them.
const fn base_turbo(base_w: u16, turbo_w: u16) -> Power {
    Power::Intel {
        base_w,
        turbo_w,
        tau_s: None,
        default_profile_w: None,
    }
}

const ZEN3: &str = "Zen 3";
const ZEN4: &str = "Zen 4";
const ZEN5: &str = "Zen 5";
const PHOENIX: &str = "Zen 4 APU";
const ADL: &str = "Alder Lake, 12th generation";
const RPL: &str = "Raptor Lake, 13th generation";
const RPL_R: &str = "Raptor Lake Refresh, 14th generation";
const ARL: &str = "Arrow Lake, Core Ultra 200S";
const CLX: &str = "Cascade Lake, 2nd generation Xeon Scalable";
const KBL_R: &str = "Kaby Lake R, 8th generation";
const WHL: &str = "Whiskey Lake, 8th generation";
const CML: &str = "Comet Lake, 10th generation";
const TGL: &str = "Tiger Lake, 11th generation";
/// 8th and 10th generation U: TDP 15 W, configurable TDP-down 10 W and TDP-up 25 W.
const U15: Power = tdp(15, Some(10), Some(25));
/// Tiger Lake UP3: Intel lists no TDP, only the configurable TDP-down 12 W and TDP-up 28 W.
const UP3: Power = Power::Server {
    tdp_w: None,
    ctdp_w: (Some(12), Some(28)),
};
const BGA_U: Power = base_turbo(15, 55);
const BGA_P: Power = base_turbo(28, 64);
const MOBILE: Provenance = INTEL_MOBILE;
const VMIN: Option<MicrocodeGroup> = Some(MicrocodeGroup::RaptorLakeVmin);
const R2: Igpu = Igpu::Rdna2TwoCu;
const AM4: Socket = Socket::Am4;
const AM5: Socket = Socket::Am5;
const LGA1700: Socket = Socket::Lga1700;
const LGA1851: Socket = Socket::Lga1851;

/// The rows of cpu-support.md §7.5, plus the X3D models that rule D5 names (Zen 3 X3D, 7600X3D, 7900X3D, 9900X3D,
/// 9950X3D2), the i5-14600K of D1's group and the Ryzen 9 5950X, the AM4 processor with the most cores, so that
/// every socket's largest processor is in the table (N3A-F04: BUILD.cpu names more cores only from a row of the same
/// socket). Every desktop value is *unverified* ([`CAVEAT`]); the 9950X3D row is the one of advisor.md §6.4. The
/// server rows (cpu-support.md §1.1) follow the desktop ones, each with its own [`Provenance`], then the laptop rows
/// (§1.2), checked at Intel's pages.
#[rustfmt::skip]
pub const TABLE: &[CpuSpec] = &[
    ryzen("5600X3D", "Ryzen 5 5600X3D", ZEN3, AM4, 6, 1, VCache::OnlyCcd, 96, amd(105, 142), Some(90), Igpu::None),
    ryzen("5700X3D", "Ryzen 7 5700X3D", ZEN3, AM4, 8, 1, VCache::OnlyCcd, 96, amd(105, 142), Some(90), Igpu::None),
    ryzen("5800X3D", "Ryzen 7 5800X3D", ZEN3, AM4, 8, 1, VCache::OnlyCcd, 96, amd(105, 142), Some(90), Igpu::None),
    ryzen("5950X", "Ryzen 9 5950X", ZEN3, AM4, 16, 2, VCache::None, 64, amd(105, 142), Some(90), Igpu::None),
    ryzen("7600X", "Ryzen 5 7600X", ZEN4, AM5, 6, 1, VCache::None, 32, amd(105, 142), Some(95), R2),
    ryzen("7700X", "Ryzen 7 7700X", ZEN4, AM5, 8, 1, VCache::None, 32, amd(105, 142), Some(95), R2),
    ryzen("7900X", "Ryzen 9 7900X", ZEN4, AM5, 12, 2, VCache::None, 64, amd(170, 230), Some(95), R2),
    ryzen("7950X", "Ryzen 9 7950X", ZEN4, AM5, 16, 2, VCache::None, 64, amd(170, 230), Some(95), R2),
    ryzen("7600X3D", "Ryzen 5 7600X3D", ZEN4, AM5, 6, 1, VCache::OnlyCcd, 96, amd(65, 88), Some(89), R2),
    ryzen("7800X3D", "Ryzen 7 7800X3D", ZEN4, AM5, 8, 1, VCache::OnlyCcd, 96, amd(120, 162), Some(89), R2),
    ryzen("7900X3D", "Ryzen 9 7900X3D", ZEN4, AM5, 12, 2, VCache::OneOfTwo, 128, amd(120, 162), Some(89), R2),
    ryzen("7950X3D", "Ryzen 9 7950X3D", ZEN4, AM5, 16, 2, VCache::OneOfTwo, 128, amd(120, 162), Some(89), R2),
    ryzen("9600X", "Ryzen 5 9600X", ZEN5, AM5, 6, 1, VCache::None, 32, amd(65, 88), Some(95), R2),
    ryzen("9700X", "Ryzen 7 9700X", ZEN5, AM5, 8, 1, VCache::None, 32, amd(65, 88), Some(95), R2),
    ryzen("9900X", "Ryzen 9 9900X", ZEN5, AM5, 12, 2, VCache::None, 64, amd(120, 162), Some(95), R2),
    ryzen("9950X", "Ryzen 9 9950X", ZEN5, AM5, 16, 2, VCache::None, 64, amd(170, 230), Some(95), R2),
    ryzen("9800X3D", "Ryzen 7 9800X3D", ZEN5, AM5, 8, 1, VCache::OnlyCcd, 96, amd(120, 162), Some(95), R2),
    ryzen("9900X3D", "Ryzen 9 9900X3D", ZEN5, AM5, 12, 2, VCache::OneOfTwo, 128, amd(120, 162), Some(95), R2),
    ryzen("9950X3D", "Ryzen 9 9950X3D", ZEN5, AM5, 16, 2, VCache::OneOfTwo, 128, amd(170, 200), Some(95), R2),
    ryzen(
        "9950X3D2",
        "Ryzen 9 9950X3D2",
        ZEN5,
        AM5,
        16,
        2,
        VCache::EveryCcd,
        192,
        Power::Amd {
            tdp_w: 200,
            ppt_w: None,
        },
        None,
        R2,
    ),
    ryzen("8600G", "Ryzen 5 8600G", PHOENIX, AM5, 6, 1, VCache::None, 16, amd(65, 88), Some(95), Igpu::Radeon760M),
    ryzen("8700G", "Ryzen 7 8700G", PHOENIX, AM5, 8, 1, VCache::None, 16, amd(65, 88), Some(95), Igpu::Radeon780M),
    intel_core("12400", "Core i5-12400", ADL, LGA1700, (6, 0, 12), 18, intel(65, 117, 28, None), 100, false, Igpu::Uhd730, None),
    intel_core("12900K", "Core i9-12900K", ADL, LGA1700, (8, 8, 24), 30, intel(125, 241, 56, None), 100, false, Igpu::Uhd770, None),
    intel_core("13600K", "Core i5-13600K", RPL, LGA1700, (6, 8, 20), 24, intel(125, 181, 56, Some((181, 181))), 100, false, Igpu::Uhd770, VMIN),
    intel_core("14600K", "Core i5-14600K", RPL_R, LGA1700, (6, 8, 20), 24, intel(125, 181, 56, Some((181, 181))), 100, false, Igpu::Uhd770, VMIN),
    intel_core("13700K", "Core i7-13700K", RPL, LGA1700, (8, 8, 24), 30, intel(125, 253, 56, Some((253, 253))), 100, false, Igpu::Uhd770, VMIN),
    intel_core("14700K", "Core i7-14700K", RPL_R, LGA1700, (8, 12, 28), 33, intel(125, 253, 56, Some((253, 253))), 100, false, Igpu::Uhd770, VMIN),
    intel_core("13900K", "Core i9-13900K", RPL, LGA1700, (8, 16, 32), 36, intel(125, 253, 56, Some((253, 253))), 100, true, Igpu::Uhd770, VMIN),
    intel_core("14900K", "Core i9-14900K", RPL_R, LGA1700, (8, 16, 32), 36, intel(125, 253, 56, Some((253, 253))), 100, true, Igpu::Uhd770, VMIN),
    intel_core("245K", "Core Ultra 5 245K", ARL, LGA1851, (6, 8, 14), 24, intel(125, 159, 56, None), 105, false, Igpu::Arc4Xe, None),
    intel_core("265K", "Core Ultra 7 265K", ARL, LGA1851, (8, 12, 20), 30, intel(125, 250, 56, None), 105, false, Igpu::Arc4Xe, None),
    intel_core("285K", "Core Ultra 9 285K", ARL, LGA1851, (8, 16, 24), 36, intel(125, 250, 56, None), 105, false, Igpu::Arc4Xe, None),
    // The AWS g4dn processor (the T4 session, #170): 24 cores, 48 threads, 2.5 GHz base and 3.5 GHz turbo (clocks
    // not stored), 35.75 MiB L3 (the L3 of a 26-core die), TDP 210 W; CPUID family 6 model 55h, as Skylake-SP.
    xeon("8259CL", "Xeon Platinum 8259CL", CLX, Socket::Lga3647, 24, 36_608, 210, XEON_8259CL),
    // Intel laptop processors (cpu-support.md §1.2), each checked at its intel.com specification page on 2026-11-11.
    // 8th generation U (Kaby Lake R); the i3-8130U lists a configurable TDP-down only.
    intel_mobile("8130U", "Core i3-8130U", KBL_R, (2, 0, 4), 4, tdp(15, Some(10), None), Igpu::Uhd620, MOBILE),
    intel_mobile("8250U", "Core i5-8250U", KBL_R, (4, 0, 8), 6, U15, Igpu::Uhd620, MOBILE),
    intel_mobile("8350U", "Core i5-8350U", KBL_R, (4, 0, 8), 6, U15, Igpu::Uhd620, MOBILE),
    intel_mobile("8550U", "Core i7-8550U", KBL_R, (4, 0, 8), 8, U15, Igpu::Uhd620, INTEL_MOBILE_8550U),
    intel_mobile("8650U", "Core i7-8650U", KBL_R, (4, 0, 8), 8, U15, Igpu::Uhd620, MOBILE),
    // 8th generation U (Whiskey Lake).
    intel_mobile("8265U", "Core i5-8265U", WHL, (4, 0, 8), 6, U15, Igpu::Uhd8thGen, MOBILE),
    intel_mobile("8365U", "Core i5-8365U", WHL, (4, 0, 8), 6, U15, Igpu::Uhd8thGen, MOBILE),
    intel_mobile("8565U", "Core i7-8565U", WHL, (4, 0, 8), 8, U15, Igpu::Uhd8thGen, MOBILE),
    intel_mobile("8665U", "Core i7-8665U", WHL, (4, 0, 8), 8, U15, Igpu::Uhd8thGen, MOBILE),
    // 10th generation U (Comet Lake).
    intel_mobile("10210U", "Core i5-10210U", CML, (4, 0, 8), 6, U15, Igpu::Uhd10thGen, MOBILE),
    intel_mobile("10310U", "Core i5-10310U", CML, (4, 0, 8), 6, U15, Igpu::Uhd10thGen, MOBILE),
    intel_mobile("10510U", "Core i7-10510U", CML, (4, 0, 8), 8, U15, Igpu::Uhd10thGen, MOBILE),
    intel_mobile("10610U", "Core i7-10610U", CML, (4, 0, 8), 8, U15, Igpu::Uhd10thGen, MOBILE),
    // 11th generation UP3 (Tiger Lake).
    intel_mobile("1135G7", "Core i5-1135G7", TGL, (4, 0, 8), 8, UP3, Igpu::IrisXe80, MOBILE),
    intel_mobile("1145G7", "Core i5-1145G7", TGL, (4, 0, 8), 8, UP3, Igpu::IrisXe80, MOBILE),
    intel_mobile("1165G7", "Core i7-1165G7", TGL, (4, 0, 8), 12, UP3, Igpu::IrisXe96, MOBILE),
    intel_mobile("1185G7", "Core i7-1185G7", TGL, (4, 0, 8), 12, UP3, Igpu::IrisXe96, MOBILE),
    // 12th generation U and P (Alder Lake): processor base power and maximum turbo power.
    intel_mobile("1235U", "Core i5-1235U", ADL, (2, 8, 12), 12, BGA_U, Igpu::IrisXeEligible80, MOBILE),
    intel_mobile("1245U", "Core i5-1245U", ADL, (2, 8, 12), 12, BGA_U, Igpu::IrisXeEligible80, MOBILE),
    intel_mobile("1255U", "Core i7-1255U", ADL, (2, 8, 12), 12, BGA_U, Igpu::IrisXeEligible96, MOBILE),
    intel_mobile("1265U", "Core i7-1265U", ADL, (2, 8, 12), 12, BGA_U, Igpu::IrisXeEligible96, MOBILE),
    intel_mobile("1240P", "Core i5-1240P", ADL, (4, 8, 16), 12, BGA_P, Igpu::IrisXeEligible80, MOBILE),
    intel_mobile("1260P", "Core i7-1260P", ADL, (4, 8, 16), 18, BGA_P, Igpu::IrisXeEligible96, MOBILE),
    // 13th generation U and P (Raptor Lake): not in D1's microcode group (Intel's 2024 fix concerns desktop parts).
    intel_mobile("1335U", "Core i5-1335U", RPL, (2, 8, 12), 12, BGA_U, Igpu::IrisXeEligible80, MOBILE),
    intel_mobile("1345U", "Core i5-1345U", RPL, (2, 8, 12), 12, BGA_U, Igpu::IrisXeEligible80, MOBILE),
    intel_mobile("1355U", "Core i7-1355U", RPL, (2, 8, 12), 12, BGA_U, Igpu::IrisXeEligible96, MOBILE),
    intel_mobile("1365U", "Core i7-1365U", RPL, (2, 8, 12), 12, BGA_U, Igpu::IrisXeEligible96, MOBILE),
    intel_mobile("1340P", "Core i5-1340P", RPL, (4, 8, 16), 12, BGA_P, Igpu::IrisXeEligible80, MOBILE),
    intel_mobile("1360P", "Core i7-1360P", RPL, (4, 8, 16), 18, BGA_P, Igpu::IrisXeEligible96, MOBILE),
];

/// The vendor `cpu.name` names: the word `AMD` or `Ryzen` for AMD, `Intel` for Intel (not `Core`: AMD names say
/// `16-Core Processor`); `None` for neither or both.
pub fn name_vendor(cpu_name: &str) -> Option<CpuVendor> {
    let upper = cpu_name.to_ascii_uppercase();
    let words: Vec<&str> = upper
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|w| !w.is_empty())
        .collect();
    let has = |w: &str| words.contains(&w);
    match (has("AMD") || has("RYZEN"), has("INTEL")) {
        (true, false) => Some(CpuVendor::Amd),
        (false, true) => Some(CpuVendor::Intel),
        _ => None,
    }
}

/// Whether `cpu_name` names a 13th or 14th generation Core i5, i7 or i9 desktop model of 65 W or more by its model
/// number (`i7-13700`, `i5-14400F`, `i9-14900KS`): five digits starting 13 or 14, then no suffix or F, K, KF or KS.
/// The laptop (H, HX, P, U) and 35 W (T) models are left out, as are the i3 models (60 W), so that D1 tells only
/// these processors to check Intel's list of its 2024 microcode fix (382/T1-02).
pub fn raptor_lake_desktop_name(cpu_name: &str) -> bool {
    cpu_name.to_ascii_uppercase().split_whitespace().any(|raw| {
        let word = raw.trim_matches(|c: char| !c.is_ascii_alphanumeric() && c != '-');
        let Some(model) = ["I5-", "I7-", "I9-"]
            .iter()
            .find_map(|p| word.strip_prefix(p))
        else {
            return false;
        };
        let digits = model.bytes().take_while(u8::is_ascii_digit).count();
        model
            .split_at_checked(digits)
            .is_some_and(|(number, suffix)| {
                digits == 5
                    && (number.starts_with("13") || number.starts_with("14"))
                    && matches!(suffix, "" | "F" | "K" | "KF" | "KS")
            })
    })
}

/// The row of `cpu_name` (`AMD Ryzen 7 9800X3D 8-Core Processor`, `13th Gen Intel(R) Core(TM) i9-13900KF`,
/// `Intel(R) Core(TM) Ultra 9 285K`, `Intel(R) Xeon(R) Platinum 8259CL CPU @ 2.50GHz`): the vendor named in the
/// text, then a word equal to a row's token of that vendor (Intel words without their `i3-` to `i9-` prefix, and with
/// a trailing `F` for the desktop variant without integrated graphics; a Xeon's `F` names another part, so a server
/// row never takes it, and no laptop part has an `F` variant). `None` for any other text; never a guess from a part
/// of a word.
pub fn find(cpu_name: &str) -> Option<CpuMatch> {
    let vendor = name_vendor(cpu_name)?;
    let upper = cpu_name.to_ascii_uppercase();
    for raw in upper.split_whitespace() {
        let word = raw.trim_matches(|c: char| !c.is_ascii_alphanumeric());
        let word = match vendor {
            CpuVendor::Intel => ["I3-", "I5-", "I7-", "I9-"]
                .iter()
                .find_map(|p| word.strip_prefix(p))
                .unwrap_or(word),
            CpuVendor::Amd => word,
        };
        let row = |t: &str| TABLE.iter().find(|r| r.vendor == vendor && r.token == t);
        if let Some(spec) = row(word) {
            return Some(CpuMatch {
                spec,
                without_igpu: false,
            });
        }
        if vendor == CpuVendor::Intel
            && let Some(base) = word.strip_suffix('F')
            && let Some(spec) = row(base)
            && !spec.server()
            && !spec.mobile()
        {
            return Some(CpuMatch {
                spec,
                without_igpu: true,
            });
        }
    }
    None
}

#[cfg(test)]
#[path = "cpus_tests.rs"]
mod tests;
