//! The CPU facts table (cpu-support.md §7.5): one compiled-in row per desktop processor model the advice names,
//! found by the model token of the inventory `cpu.name` ([`find`]).
//!
//! A row gives the vendor, the generation, the core counts, the CCD count and V-Cache layout, the L3 size, the
//! power figures (AMD TDP and PPT; Intel base and maximum turbo power, Tau and, for 13th and 14th generation, the
//! default profile of 2024), TjMax, Thermal Velocity Boost, the integrated graphics and the microcode group of rule
//! D1. `F` and `KF` Intel variants match their row without the integrated graphics. A model outside the table gets
//! no number from it: the rules then use their generic texts.
//!
//! Provenance (CS-D8): released product specifications do not change, so these facts never expire; every value is
//! offline knowledge as of 2026-10-15, not checked at the vendor pages ([`CAVEAT`]) until a facts review with network
//! access. The Intel default profiles and the microcode fix follow the lower-bound rules of advisor.md §6.4 instead.

use super::date::Date;
use super::facts::{Fact, MicrocodeFix};

/// The as-of date of every row.
pub const AS_OF: (i32, u8, u8) = (2026, 10, 15);
/// The source class of every row.
pub const SOURCE: &str = "AMD and Intel product specifications";
/// The caveat of every row until a facts review checks it at the vendor page.
pub const CAVEAT: &str = "offline knowledge, not checked at the vendor page";

/// Whether the Intel facts that make an item a Warning (the D1 list of affected models with the fixed microcode
/// revision, and the default power profiles that D14 compares with) were confirmed at a facts review (CS-D6). Until
/// then D1's Intel microcode finding and D14 stay Info, with "unverified" in their evidence.
pub const INTEL_FACTS_CONFIRMED: bool = false;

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
}

impl Socket {
    pub fn name(self) -> &'static str {
        match self {
            Socket::Am4 => "AM4",
            Socket::Am5 => "AM5",
            Socket::Lga1700 => "LGA1700",
            Socket::Lga1851 => "LGA1851",
        }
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
    /// The CPUID models (family 6) of the group's dies, as `cpu.model` writes them (cpu-support.md §3.1,
    /// *unverified*).
    pub fn models(self) -> &'static [u64] {
        match self {
            MicrocodeGroup::RaptorLakeVmin => &[0xB7, 0xBF],
        }
    }

    /// The first fixed revision, a lower bound (DEC-113): Intel's 0x12F of 2024, the latest of the revisions of
    /// that fix *(revision and list unverified, CS-D6)*.
    pub fn fix(self) -> Fact<MicrocodeFix> {
        let (y, m, d) = AS_OF;
        match self {
            MicrocodeGroup::RaptorLakeVmin => Fact::new(
                MicrocodeFix {
                    revision: 0x12F,
                    advisory: "Intel's fix of the voltage increase of 13th and 14th generation desktop processors \
                               (2024)"
                        .to_owned(),
                },
                Date::new(y, m, d).unwrap_or_else(|| Date::from_days(0)),
                "Intel statements of 2024",
                Some("unverified: the revision and the list of models are to be confirmed at a facts review"),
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
    /// The total L3, MiB.
    pub l3_mib: u16,
    pub power: Power,
    /// TjMax (AMD: the temperature up to which it boosts by design; Intel: the TCC activation temperature), °C.
    pub tjmax_c: Option<u8>,
    /// Thermal Velocity Boost (Intel i9): one or two clock bins less above 70 °C, by design.
    pub tvb: bool,
    pub igpu: Igpu,
    pub microcode: Option<MicrocodeGroup>,
}

impl CpuSpec {
    /// The highest power limit Intel's own figures give for the model: the default profile's larger limit, else
    /// the maximum turbo power. `None` on AMD.
    pub fn intel_limit_bound_w(&self) -> Option<u16> {
        match self.power {
            Power::Intel {
                turbo_w,
                default_profile_w,
                ..
            } => Some(default_profile_w.map_or(turbo_w, |(pl1, pl2)| pl1.max(pl2).max(turbo_w))),
            Power::Amd { .. } => None,
        }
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
    pub fn larger_on_socket(&self) -> impl Iterator<Item = &'static CpuSpec> {
        let (vendor, socket, cores) = (self.vendor, self.socket, self.cores());
        TABLE
            .iter()
            .filter(move |r| r.vendor == vendor && r.socket == socket && r.cores() > cores)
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
        };
        let tjmax = s
            .tjmax_c
            .map_or_else(String::new, |t| format!(", TjMax {t} °C"));
        format!(
            "{} ({}): {cores}{groups}, {} MiB L3, {power}{tjmax}, integrated graphics {} ({})",
            self.name(),
            s.generation,
            s.l3_mib,
            self.igpu().text(),
            provenance()
        )
    }
}

fn ccds_text(n: u8) -> String {
    match n {
        1 => "1 CCD".to_owned(),
        n => format!("{n} CCDs"),
    }
}

/// "source, as of D; caveat", the provenance of every row.
pub fn provenance() -> String {
    let (y, m, d) = AS_OF;
    format!("{SOURCE}, as of {y:04}-{m:02}-{d:02}; {CAVEAT}")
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
    l3_mib: u16,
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
        l3_mib,
        power,
        tjmax_c,
        tvb: false,
        igpu,
        microcode: None,
    }
}

#[allow(clippy::too_many_arguments)]
const fn intel_core(
    token: &'static str,
    name: &'static str,
    generation: &'static str,
    socket: Socket,
    (p_cores, e_cores, threads): (u8, u8, u8),
    l3_mib: u16,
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
        l3_mib,
        power,
        tjmax_c: Some(tjmax_c),
        tvb,
        igpu,
        microcode,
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
const VMIN: Option<MicrocodeGroup> = Some(MicrocodeGroup::RaptorLakeVmin);
const R2: Igpu = Igpu::Rdna2TwoCu;
const AM4: Socket = Socket::Am4;
const AM5: Socket = Socket::Am5;
const LGA1700: Socket = Socket::Lga1700;
const LGA1851: Socket = Socket::Lga1851;

/// The rows of cpu-support.md §7.5, plus the X3D models that rule D5 names (Zen 3 X3D, 7600X3D, 7900X3D, 9900X3D,
/// 9950X3D2), the i5-14600K of D1's group and the Ryzen 9 5950X, the AM4 processor with the most cores, so that
/// every socket's largest processor is in the table (N3A-F04: BUILD.cpu names more cores only from a row of the same
/// socket). Every value is *unverified* ([`CAVEAT`]); the 9950X3D row is the one of advisor.md §6.4.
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

/// The row of `cpu_name` (`AMD Ryzen 7 9800X3D 8-Core Processor`, `13th Gen Intel(R) Core(TM) i9-13900KF`,
/// `Intel(R) Core(TM) Ultra 9 285K`): the vendor named in the text, then a word equal to a row's token of that
/// vendor (Intel words without their `i3-` to `i9-` prefix, and with a trailing `F` for the variant without
/// integrated graphics). `None` for any other text; never a guess from a part of a word.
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
