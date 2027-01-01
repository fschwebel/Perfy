//! Platform facts (advisor.md §6.4): product and platform facts with an as-of date, a source and an expiry
//! (90 days unless stated otherwise). Perfy has no network access, so these facts are the only source of "newest BIOS", "fixed microcode",
//! official memory speeds and SMR drive models. An expired fact is not used: the rule that needs it reports
//! insufficient evidence and names the expired entry. BIOS releases and fixed microcode revisions are lower
//! bounds instead (DEC-113): they never expire as proof that an older installed version is outdated, and confirm
//! "current" only while at most [`CURRENT_DAYS`] old. The retail board facts (BIOS releases, slots and maximum
//! memory) come from the committed `data/boards.tsv` ([`super::boards`]), the OEM system facts from
//! `data/oem.tsv`.

use super::boards::{self, Vendor as BoardVendor};
use super::date::Date;
use super::oem::{self, OemSystem};
use super::oemtool::{self, ToolMinimum};

/// Days a fact stays valid after its as-of date, unless set otherwise with [`Fact::valid_for`].
pub const VALID_DAYS: i64 = 90;

/// Days a lower-bound fact (a BIOS release, a fixed microcode revision; DEC-113) can confirm that the installed
/// version is current. Such a fact says "a release at least this new existed on the as-of date": it never
/// expires as evidence that an older installed version is outdated.
pub const CURRENT_DAYS: i64 = 120;

/// 250: the validity of a fixed specification ([`Fact::fixed`]): no expiry.
pub const FIXED_DAYS: i64 = i64::MAX;

/// One fact with its provenance.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Fact<T> {
    pub value: T,
    pub as_of: Date,
    /// Source class (for example "AMD product page", "drive vendor manual").
    pub source: String,
    /// `Some("unverified")`, `Some("secondary sources")`, ...: shown with the fact and lowers the confidence.
    pub caveat: Option<String>,
    /// Days the fact stays valid after `as_of` ([`VALID_DAYS`] by default).
    pub valid_days: i64,
    /// The day the source was last read, when the fact is only as of the source's own, earlier date (BC-3995: a catalog
    /// that its vendor no longer updates); `None` when `as_of` is the day it was read.
    pub read_on: Option<Date>,
}

impl<T> Fact<T> {
    pub fn new(value: T, as_of: Date, source: &str, caveat: Option<&str>) -> Fact<T> {
        Fact {
            value,
            as_of,
            source: source.to_owned(),
            caveat: caveat.map(str::to_owned),
            valid_days: VALID_DAYS,
            read_on: None,
        }
    }

    /// The fact as of its source's own date, with the later `day` on which the source was read.
    pub fn read_on(mut self, day: Date) -> Fact<T> {
        self.read_on = Some(day);
        self
    }

    /// 724: whether the source was already more than [`CURRENT_DAYS`] old on the day it was read. Such a fact is a lower
    /// bound only: from that day on it shows that an older installed version is outdated, and never that a version is
    /// current ([`Fact::confirms_current_on`]), so it has no end to watch for.
    pub fn is_lower_bound_only(&self) -> bool {
        self.read_on
            .is_some_and(|day| !self.confirms_current_on(day))
    }

    /// The fact with another validity: `days` after its as-of date.
    pub fn valid_for(mut self, days: i64) -> Fact<T> {
        self.valid_days = days;
        self
    }

    /// 250 (AR-10): a fixed specification (a processor's official memory speed, a disk model's recording technology,
    /// a board's slot preference) does not change after the product's release, so it does not expire; a release fact
    /// (a newest BIOS) keeps its age rule.
    pub fn fixed(mut self) -> Fact<T> {
        self.valid_days = FIXED_DAYS;
        self
    }

    /// Whether the fact is a fixed specification ([`Fact::fixed`]).
    pub fn is_fixed(&self) -> bool {
        self.valid_days == FIXED_DAYS
    }

    /// The last day the fact may be used (the as-of date for a fixed specification, which [`Fact::valid_on`] does not
    /// read).
    pub fn expires(&self) -> Date {
        if self.is_fixed() {
            return self.as_of;
        }
        self.as_of.add_days(self.valid_days)
    }

    /// Whether the fact may be used on `today`.
    pub fn valid_on(&self, today: Date) -> bool {
        self.is_fixed() || today <= self.expires()
    }

    /// The last day on which a lower-bound fact confirms that an installed version is current
    /// ([`CURRENT_DAYS`] after its as-of date).
    pub fn confirms_current_until(&self) -> Date {
        self.as_of.add_days(CURRENT_DAYS)
    }

    /// Whether a lower-bound fact is young enough on `today` to confirm that an installed version at least as
    /// new is current.
    pub fn confirms_current_on(&self, today: Date) -> bool {
        today <= self.confirms_current_until()
    }

    /// "source, as of D", then ", read on R" for a source that states its own date, then "; caveat": the provenance of
    /// a lower-bound fact, which has no expiry.
    pub fn lower_bound_provenance(&self) -> String {
        let mut s = format!("{}, as of {}", self.source, self.as_of);
        if let Some(day) = self.read_on {
            s.push_str(&format!(", read on {day}"));
        }
        if let Some(c) = &self.caveat {
            s.push_str(&format!("; {c}"));
        }
        s
    }

    /// "source", then "; caveat": for a text that states the as-of date itself.
    pub fn source_and_caveat(&self) -> String {
        match &self.caveat {
            Some(c) => format!("{}; {c}", self.source),
            None => self.source.clone(),
        }
    }

    /// "source, as of D, valid until E" ("a fixed specification" in place of the expiry), then "; caveat".
    pub fn provenance(&self) -> String {
        let mut s = if self.is_fixed() {
            format!(
                "{}, as of {}, a fixed specification",
                self.source, self.as_of
            )
        } else {
            format!(
                "{}, as of {}, valid until {}",
                self.source,
                self.as_of,
                self.expires()
            )
        };
        if let Some(c) = &self.caveat {
            s.push_str(&format!("; {c}"));
        }
        s
    }
}

/// The newest non-beta BIOS release a board's vendor listed (a lower bound, DEC-113), found with
/// [`boards::find_bios`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BiosRelease {
    pub vendor: BoardVendor,
    /// The SMBIOS type 2 product as the vendor reports it (`MPG X870E CARBON WIFI (MS-7E49)`).
    pub board: String,
    /// As SMBIOS reports it (`1.A90`, `1681`).
    pub version: String,
    pub date: Date,
}

/// The first microcode revision with a fix (for example AMD-SB-7055). AMD patch levels encode the CPU family,
/// model and stepping above the low byte, so a revision is compared only with revisions sharing its upper
/// 24 bits.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MicrocodeFix {
    pub revision: u64,
    /// The advisory, or the newest one and an earlier one that the revision contains too ("A and B").
    pub advisory: String,
    /// A later fix of the vendor whose microcode revision is not known: no revision is then called current.
    pub later: Option<LaterFix>,
}

/// A fix that came after a [`MicrocodeFix`], known by its advisory and the BIOS code that contains it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LaterFix {
    /// The advisory with its month ("AMD-SB-7073 (August 2026)").
    pub advisory: String,
    /// The versions of the processor vendor's BIOS code that contain the fix, as BIOS release notes name them.
    pub firmware: String,
}

impl MicrocodeFix {
    /// Whether `running` is a revision of the same CPU family, model and stepping.
    pub fn comparable(&self, running: u64) -> bool {
        running >> 8 == self.revision >> 8
    }
}

/// The CPU's official memory speeds (MT/s) with one and two DIMMs per channel.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MemorySpec {
    /// Matched as a substring of the inventory `cpu.name`.
    pub cpu: String,
    pub one_dimm_per_channel_mts: u32,
    pub two_dimms_per_channel_mts: u32,
}

/// A hard-disk model known to use shingled magnetic recording.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SmrDrive {
    /// Model number; matches the reported model exactly or followed by `-` (ATA models carry a suffix).
    pub model: String,
    /// Rated workload, TB per year.
    pub rated_tb_per_year: Option<u32>,
}

impl SmrDrive {
    pub fn matches(&self, reported: &str) -> bool {
        let r = reported.trim().to_ascii_uppercase();
        let m = self.model.to_ascii_uppercase();
        r == m || r.strip_prefix(&m).is_some_and(|rest| rest.starts_with('-'))
    }
}

/// The slots a board's manual prefers for two memory modules (advice D9), named by their SMBIOS device
/// locators. On AM5 daisy-chain boards the second slot of each channel (A2, B2: the farther one from the
/// CPU) is the usual preference for one module per channel; an entry exists only for a board whose
/// preference has a source.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SlotPreference {
    /// Matched case-insensitively as a substring of the inventory `board.product`.
    pub board: String,
    /// The two device locators, for example `DIMMA2` and `DIMMB2`.
    pub two_modules: [String; 2],
}

impl SlotPreference {
    pub fn matches(&self, product: &str) -> bool {
        !self.board.trim().is_empty()
            && product
                .to_ascii_uppercase()
                .contains(&self.board.trim().to_ascii_uppercase())
    }
}

/// A discrete GPU's memory specification (advisor.md §6.3, §6.4: the AI bandwidth ceilings), matched by the
/// inventory `gpu.<i>.device` (`vendor:device` in hexadecimal).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GpuSpec {
    /// `1002:7550`; compared case-insensitively.
    pub device: String,
    /// The product class, shown only while the fact is valid.
    pub name: String,
    pub vram_bytes: u64,
    /// VRAM bandwidth, GB/s.
    pub vram_bandwidth_gbps: u32,
}

impl GpuSpec {
    pub fn matches(&self, device: &str) -> bool {
        device.trim().eq_ignore_ascii_case(self.device.trim())
    }
}

/// Where a CPU stands in its socket's line-up (advisor.md §6.2 BUILD). It changes with every launch, so it expires.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CpuPosition {
    /// Matched as a substring of the inventory `cpu.name`.
    pub cpu: String,
    /// One sentence on the higher parts of the same socket, with product names (shown only while valid).
    pub line_up: String,
    /// One sentence on the socket's support horizon.
    pub socket: String,
}

/// A board's memory capacity (advisor.md §6.4), found with [`boards::find_memory`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BoardMemory {
    pub vendor: BoardVendor,
    /// The SMBIOS type 2 product as the vendor reports it.
    pub board: String,
    /// `DDR4` or `DDR5`.
    pub memory: Option<String>,
    pub slots: Option<u32>,
    /// Largest supported total as the vendor states it ("256GB"), GiB.
    pub max_gib: Option<u32>,
}

/// Every fact the day-0 and telemetry rules can use.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PlatformFacts {
    /// Retail boards with their newest BIOS release (`data/boards.tsv`), lower bounds like `microcode`.
    pub bios: Vec<Fact<BiosRelease>>,
    pub microcode: Vec<Fact<MicrocodeFix>>,
    pub memory: Vec<Fact<MemorySpec>>,
    pub smr: Vec<Fact<SmrDrive>>,
    pub slots: Vec<Fact<SlotPreference>>,
    pub gpus: Vec<Fact<GpuSpec>>,
    pub cpus: Vec<Fact<CpuPosition>>,
    /// Retail boards with their slot count or maximum memory (`data/boards.tsv`), valid
    /// [`boards::CAPACITY_DAYS`].
    pub boards: Vec<Fact<BoardMemory>>,
    /// Dell, HP and Lenovo systems with their newest catalog BIOS (DEC-113, `data/oem.tsv`).
    pub oem: Vec<Fact<OemSystem>>,
    /// The first fixed versions of the OEM update tools (D10, DEC-113), lower bounds like `bios`.
    pub tools: Vec<Fact<ToolMinimum>>,
}

impl PlatformFacts {
    /// No facts at all.
    pub fn none() -> PlatformFacts {
        PlatformFacts::default()
    }

    /// The facts of advisor.md §3 and §6.4. The specifications (memory speed, SMR models, the D9 slot preference, a
    /// graphics card's memory) are fixed and do not expire; the microcode fix is a lower bound only (724: its
    /// source is of 2025-11-13, and a later fix has no known revision); the CPU line-up, as of 2026-12-31, is valid
    /// until 2027-03-31 and has to be checked again before that. The graphics card and CPU
    /// line-up facts serve the telemetry rules (§6). The retail board facts (BIOS releases and capacities) come from
    /// the committed `data/boards.tsv`, the OEM system facts from `data/oem.tsv` (tests check that both parse whole).
    pub fn builtin() -> PlatformFacts {
        let as_of = Date::new(2026, 10, 3).unwrap_or_else(|| Date::from_days(0));
        let slots_as_of = Date::new(2026, 10, 4).unwrap_or_else(|| Date::from_days(0));
        let line_up_as_of = Date::new(2026, 12, 31).unwrap_or_else(|| Date::from_days(0));
        let (bios, boards) = boards::facts(&boards::parse(boards::BOARDS_TSV).unwrap_or_default());
        PlatformFacts {
            bios,
            microcode: vec![amd_zen5_desktop_fix()],
            memory: vec![Fact::new(
                MemorySpec {
                    cpu: "9950X3D".to_owned(),
                    one_dimm_per_channel_mts: 5600,
                    two_dimms_per_channel_mts: 3600,
                },
                as_of,
                "AMD product page",
                None,
            )
            .fixed()],
            smr: smr_drives(as_of),
            slots: slot_preferences(slots_as_of),
            gpus: vec![Fact::new(
                GpuSpec {
                    device: "1002:7550".to_owned(),
                    name: "Radeon RX 9070 (reference)".to_owned(),
                    vram_bytes: 17_179_869_184, // 16 GiB
                    vram_bandwidth_gbps: 640,
                },
                as_of,
                "AMD product page; ADLX IADLXGPU3 VRAMBandwidth",
                None,
            )
            .fixed()],
            cpus: vec![Fact::new(
                CpuPosition {
                    cpu: "9950X3D".to_owned(),
                    line_up: "No AM5 processor has more cores than the 9950X3D; the 9950X3D2 (192 MB L3, 200 W, \
                              launched 2026-04-22) has the same cores and memory specification and is a sidegrade."
                        .to_owned(),
                    socket: "AMD supports AM5 through 2029.".to_owned(),
                },
                line_up_as_of,
                "AMD product pages; AMD (Computex 2026); press",
                None,
            )],
            boards,
            oem: oem::parse(oem::OEM_TSV).unwrap_or_default(),
            tools: oemtool::builtin_minimums(),
        }
    }
}

/// The microcode of the Ryzen 9000 desktop processors (family 1Ah, model 44h, stepping 0) with the newest fix whose
/// revision is known. Revisions are cumulative: this one also contains AMD-SB-7033, first fixed in 0x0B404032. The
/// as-of date is the source's own (BC-3995), and AMD-SB-7073 came later, so the fact never confirms "current".
fn amd_zen5_desktop_fix() -> Fact<MicrocodeFix> {
    let day = |y, m, d| Date::new(y, m, d).unwrap_or_else(|| Date::from_days(0));
    Fact::new(
        MicrocodeFix {
            revision: 0x0B40_4035,
            advisory: "AMD-SB-7055 (RDSEED) and AMD-SB-7033 (EntrySign)".to_owned(),
            later: Some(LaterFix {
                advisory: "AMD-SB-7073 (August 2026)".to_owned(),
                firmware: "AMD AGESA ComboAM5PI 1.2.0.3l, 1.3.0.1d or a later version".to_owned(),
            }),
        },
        day(2025, 11, 13),
        "Linux kernel patch of an AMD engineer, \"x86/CPU/AMD: Add additional fixed RDSEED microcode revisions\"",
        Some(
            "AMD-SB-7073 and its AGESA versions are from search-engine excerpts of the bulletin, because amd.com did \
             not answer",
        ),
    )
    .read_on(day(2027, 1, 1))
}

/// The desktop hard disks their vendors list as SMR (device-managed shingled recording), as of `as_of`, named as
/// ATA IDENTIFY reports them (Western Digital models start with `WDC `). The rated workload is stated only where
/// a product manual was read.
fn smr_drives(as_of: Date) -> Vec<Fact<SmrDrive>> {
    let seagate = |model: &str, rated: Option<u32>, source: &str| {
        Fact::new(
            SmrDrive {
                model: model.to_owned(),
                rated_tb_per_year: rated,
            },
            as_of,
            source,
            None,
        )
        .fixed()
    };
    let wd = |model: &str| {
        Fact::new(
            SmrDrive {
                model: model.to_owned(),
                rated_tb_per_year: None,
            },
            as_of,
            "Western Digital SMR disclosure (2020)",
            None,
        )
        .fixed()
    };
    vec![
        seagate("ST8000DM004", Some(55), "Seagate manual"),
        seagate("ST4000DM004", None, "Seagate SMR disclosure (2020)"),
        seagate("ST2000DM008", None, "Seagate SMR disclosure (2020)"),
        wd("WDC WD20EZAZ"),
        wd("WDC WD60EZAZ"),
        wd("WDC WD20EFAX"),
        wd("WDC WD30EFAX"),
        wd("WDC WD40EFAX"),
        wd("WDC WD60EFAX"),
    ]
}

/// The D9 slot preference of MSI AM5 boards with four DDR5 slots, as of `as_of`: DIMMA2 and DIMMB2.
fn slot_preferences(as_of: Date) -> Vec<Fact<SlotPreference>> {
    [
        "MAG B850 TOMAHAWK WIFI",
        "MAG X870 TOMAHAWK WIFI",
        "MAG X870E TOMAHAWK WIFI",
        "MPG X870E CARBON WIFI",
        "PRO X870-P WIFI",
    ]
    .into_iter()
    .map(|board| {
        Fact::new(
            SlotPreference {
                board: board.to_owned(),
                two_modules: ["DIMMA2".to_owned(), "DIMMB2".to_owned()],
            },
            as_of,
            "MSI AM5 user guide, DDR5 DIMM slots: \"Always insert memory modules in the DIMMA2 slot first\"",
            Some(
                "partially verified: DIMMA2 first is the text of an MSI AM5 user guide (read 2026-10-04), not \
                 checked in every listed board's guide; the DIMMB2 pairing for two modules is in the guide's slot \
                 table image, not machine-read",
            ),
        )
        .fixed()
    })
    .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn facts_expire_ninety_days_after_their_as_of_date() {
        let facts = PlatformFacts::builtin();
        let f = facts.cpus.first().expect("fact");
        assert_eq!(f.as_of.to_string(), "2026-12-31");
        assert_eq!(f.expires().to_string(), "2027-03-31");
        assert!(f.valid_on(Date::new(2027, 3, 31).expect("valid")));
        assert!(!f.valid_on(Date::new(2027, 4, 1).expect("valid")));
        // 250 (AR-10): a fixed specification (an SMR model) does not expire.
        let smr = facts
            .smr
            .iter()
            .find(|f| f.value.model == "WDC WD60EZAZ")
            .expect("fact");
        assert!(smr.valid_on(Date::new(2030, 1, 1).expect("valid")));
        assert_eq!(
            smr.provenance(),
            "Western Digital SMR disclosure (2020), as of 2026-10-03, a fixed specification"
        );
    }

    #[test]
    fn a_lower_bound_fact_confirms_current_for_120_days_and_has_no_expiry_in_its_provenance() {
        let as_of = Date::new(2026, 10, 3).expect("valid");
        let f = Fact::new((), as_of, "a bulletin", Some("an excerpt"));
        assert!(f.confirms_current_on(as_of.add_days(120)));
        assert!(!f.confirms_current_on(as_of.add_days(121)));
        assert_eq!(
            f.lower_bound_provenance(),
            "a bulletin, as of 2026-10-03; an excerpt"
        );
    }

    /// 724 (BC-3995): a source that was already older than 120 days on the day it was read confirms nothing as current.
    #[test]
    fn a_source_read_more_than_120_days_after_its_own_date_is_a_lower_bound_only() {
        let as_of = Date::new(2026, 6, 12).expect("valid");
        let f = || Fact::new((), as_of, "a catalog", None);
        assert!(!f().is_lower_bound_only(), "read on its as-of date");
        assert!(!f().read_on(as_of.add_days(120)).is_lower_bound_only());
        let old = f().read_on(as_of.add_days(121));
        assert!(old.is_lower_bound_only());
        assert_eq!(
            old.lower_bound_provenance(),
            "a catalog, as of 2026-06-12, read on 2026-10-11"
        );
    }

    /// 724 (BC-3997): the revision is the one of the newest fix with a known revision, and it does not stand for the
    /// later fix without one.
    #[test]
    fn the_built_in_amd_microcode_fix_names_both_advisories_and_the_later_one() {
        let facts = PlatformFacts::builtin();
        let f = facts.microcode.first().expect("fact");
        assert_eq!(f.value.revision, 0x0B40_4035);
        assert!(
            f.value.advisory.contains("AMD-SB-7055") && f.value.advisory.contains("AMD-SB-7033")
        );
        let later = f.value.later.as_ref().expect("a later fix");
        assert!(later.advisory.starts_with("AMD-SB-7073"));
        assert!(f.is_lower_bound_only());
    }

    #[test]
    fn board_facts_come_from_the_database_with_their_vendor_source_and_validity() {
        let facts = PlatformFacts::builtin();
        let bios = facts
            .bios
            .iter()
            .find(|f| f.value.board == "MPG X870E CARBON WIFI (MS-7E49)")
            .expect("the reference board");
        let memory = facts
            .boards
            .iter()
            .find(|f| f.value.board == "MPG X870E CARBON WIFI (MS-7E49)")
            .expect("the reference board");
        assert!(bios.source.starts_with("official MSI "), "{}", bios.source);
        assert_eq!(bios.caveat, None);
        assert_eq!(bios.expires(), bios.as_of.add_days(CURRENT_DAYS));
        assert_eq!(
            memory.expires(),
            memory.as_of.add_days(boards::CAPACITY_DAYS)
        );
        assert!(
            facts.bios.len() > 500 && facts.boards.len() > 500,
            "{} BIOS facts, {} capacity facts",
            facts.bios.len(),
            facts.boards.len()
        );
    }

    #[test]
    fn smr_models_match_with_or_without_the_ata_suffix() {
        let facts = PlatformFacts::builtin();
        let smr = |reported: &str| facts.smr.iter().any(|f| f.value.matches(reported));
        assert!(smr("WDC WD60EZAZ"));
        assert!(smr(" wdc wd60ezaz-00SF3B0 "));
        assert!(!smr("WDC WD60EZAZ5"));
        assert!(!smr("WDC WD60EFRX-68L0BN1"), "a CMR WD Red");
        assert!(!smr("WDC WD80EAAZ-00BXBB0"), "a CMR WD Blue");
    }

    #[test]
    fn the_slot_preference_is_scoped_to_its_board_and_marked_partially_verified() {
        let facts = PlatformFacts::builtin();
        let matching = |product: &str| {
            facts
                .slots
                .iter()
                .filter(|f| f.value.matches(product))
                .count()
        };
        assert_eq!(matching("MPG X870E CARBON WIFI (MS-7E49)"), 1);
        assert_eq!(matching("MPG X870E CARBON MAX WIFI (MS-7E49)"), 0);
        assert_eq!(matching("MAG B850 TOMAHAWK MAX WIFI (MS-7E62)"), 0);
        assert_eq!(matching("PRO X870E-P WIFI(MS-7E70)"), 0);
        assert!(facts.slots.len() > 1);
        for f in &facts.slots {
            assert_eq!(f.value.two_modules, ["DIMMA2", "DIMMB2"]);
            assert!(
                f.caveat
                    .as_deref()
                    .is_some_and(|c| c.starts_with("partially verified"))
            );
            assert!(f.is_fixed(), "250: a fixed specification");
        }
    }

    #[test]
    fn gpu_facts_match_their_inventory_strings() {
        let facts = PlatformFacts::builtin();
        let gpu = &facts.gpus.first().expect("fact").value;
        assert!(gpu.matches("1002:7550"));
        assert!(gpu.matches(" 1002:7550 "));
        assert!(!gpu.matches("1002:13C0"), "the integrated GPU");
    }

    #[test]
    fn a_graphics_cards_memory_specification_does_not_expire() {
        // 709: the bandwidth of the video memory was dropped from the advice 90 days after its as-of date.
        let facts = PlatformFacts::builtin();
        assert!(!facts.gpus.is_empty());
        for f in &facts.gpus {
            assert!(f.is_fixed(), "{}", f.value.name);
            assert!(f.valid_on(Date::new(2030, 1, 1).expect("valid")));
        }
    }

    #[test]
    fn microcode_is_compared_within_one_family_model_and_stepping() {
        let facts = PlatformFacts::builtin();
        let fix = &facts.microcode.first().expect("fact").value;
        assert!(fix.comparable(0x0B40_4027));
        assert!(!fix.comparable(0x0A60_1209));
    }
}
