//! The day-0 rules D1-D8 (advisor.md §3; D9 is in `slots`, D10 in `oemtool`, D11 in `ssd`, D12-D14 in `cpu_rules`)
//! over one inventory snapshot, summary telemetry and the platform facts. Each rule returns one item; a rule never fires without the evidence it cites.

use super::boards;
use super::cause::{Attribution, Quantity};
use super::cpus::{self, CpuMatch, CpuVendor, MicrocodeGroup, VCache};
use super::date::{Date, utc_text};
use super::facts::{CURRENT_DAYS, Fact, LaterFix, PlatformFacts};
use super::inputs::{
    ChangeEvent, DiskProtocol, FLAT_AT_LIMIT_RATIO, LinkKind, MemorySummary, NotRead,
    SOC_SUSTAINED_MINUTES, SOC_SUSTAINED_SECONDS, SocVoltageSummary, Telemetry,
};
use super::lookback::{ALERT_DAYS, MEMORY_DAYS, STABILITY_DAYS, WORKLOAD_DAYS};
use super::oem::{self, OemMatch, OemSystem, Vendor};
use super::part::{self, Profile};
use super::value::{self, gib_text, grouped};
use super::watch;
use super::words::duration;
use super::workload_rules::VM_AT_CAP_SECONDS;
use super::{Check, Evidence, Item, RuleId, Severity, Source, State, plural};
use crate::label::ConfidenceClass;
use perfy_model::inventory::Snapshot;
use perfy_model::time::Timestamp;

const MIB: u64 = 1 << 20;
const GIB: u64 = 1 << 30;

/// D3: without `gpu.<i>.kind`, the adapter with the most dedicated VRAM is taken as the discrete GPU when it
/// has at least this much (integrated adapters carve out less) [P].
pub const DISCRETE_VRAM_MIN: u64 = 4 * GIB;
/// D3: the legacy BAR size that means Resizable BAR is off.
pub const LEGACY_BAR: u64 = 256 * MIB;
/// D4: seconds with commit ≥ 90 % of the limit before the rule fires [P].
pub const COMMIT_HIGH_MIN_SECONDS: u64 = 60;
/// D4: seconds of memory data needed to conclude "no commit pressure" [P].
pub const COMMIT_COVERAGE_MIN_SECONDS: u64 = 3600;
/// D4: smallest initial size of a custom page file advised [P].
pub const PAGEFILE_MIN: u64 = 4 * GIB;
/// D4 (REL-F01): the share of the commit limit (the RAM plus the page file's initial size) at or below which the
/// advised initial size keeps the typical peak: below the 90 % that triggers D4, with a margin for the days above the
/// typical peak [P].
pub const PAGEFILE_TARGET_RATIO: f64 = 0.85;
/// D7: `wifi_degraded` episodes before wired advice [P].
pub const WIFI_DEGRADED_MIN_EPISODES: u32 = 3;
/// D7 (432, BC-3236): labelled active seconds before D7 says the link was not weak, or not weak often enough. The
/// weak-link episodes are tagged only on labelled seconds, so their absence says something only over the labelled
/// time. One hour is the least that can hold the shortest recurrence the rule advises on (one day with
/// [`super::inputs::EPISODE_DAY_SECONDS`] of weak link, or one episode of 10 min) and the coverage D4 and D12 ask
/// before they conclude that nothing is wrong [P].
pub const WIFI_LABELLED_MIN_SECONDS: u64 = 3600;
/// D6 (248, DEC-205): separate rises of the CRC error count before the cable check is advised; one rise is a note.
pub const D6_RISES: u32 = 2;
/// The Balanced power scheme (`SCHEME_BALANCED`).
pub(super) const BALANCED_GUID: &str = "381b4222-f694-41f0-9685-ff5bb260df2e";

/// Read access to the snapshot (absent: every key is missing).
#[derive(Clone, Copy)]
pub struct Inv<'a>(pub Option<&'a Snapshot>);

impl<'a> Inv<'a> {
    pub fn get(&self, key: &str) -> Option<&'a str> {
        self.0.and_then(|s| s.get(key))
    }

    /// The keys starting with `prefix`, in key order.
    pub fn keys_with_prefix(&self, prefix: &str) -> Vec<&'a str> {
        self.0.map_or_else(Vec::new, |s| {
            s.items()
                .iter()
                .filter(|i| i.key.starts_with(prefix))
                .map(|i| i.key.as_str())
                .collect()
        })
    }

    /// The index segments of `<prefix>.<index>.<name>` keys, as written, in numeric order.
    pub fn indices(&self, prefix: &str) -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        let Some(s) = self.0 else {
            return out;
        };
        let head = format!("{prefix}.");
        for item in s.items() {
            let Some(rest) = item.key.strip_prefix(&head) else {
                continue;
            };
            let Some((index, _)) = rest.split_once('.') else {
                continue;
            };
            if value::count(index).is_some() && !out.iter().any(|i| i == index) {
                out.push(index.to_owned());
            }
        }
        out.sort_by_key(|i| (value::count(i), i.clone()));
        out
    }
}

/// Collects the evidence of a key when it is present, and its name when it is missing.
pub(super) struct Gather<'a> {
    inv: Inv<'a>,
    pub(super) evidence: Vec<Evidence>,
    pub(super) missing: Vec<String>,
}

impl<'a> Gather<'a> {
    pub(super) fn new(inv: Inv<'a>) -> Gather<'a> {
        Gather {
            inv,
            evidence: Vec::new(),
            missing: Vec::new(),
        }
    }

    /// The value of `key`, recorded as evidence; recorded as missing when absent.
    /// The value of `key`, not recorded as evidence.
    pub(super) fn inv_get(&self, key: &str) -> Option<&'a str> {
        self.inv.get(key)
    }

    pub(super) fn need(&mut self, key: &str) -> Option<&'a str> {
        let v = self.inv.get(key);
        match v {
            Some(v) => self.evidence.push(Evidence::inventory(key, v)),
            None => self.missing.push(format!("inventory {key}")),
        }
        v
    }

    /// The value of `key`, recorded as evidence when present (not needed).
    pub(super) fn note(&mut self, key: &str) -> Option<&'a str> {
        let v = self.inv.get(key);
        if let Some(v) = v {
            self.evidence.push(Evidence::inventory(key, v));
        }
        v
    }

    pub(super) fn finish(self, mut item: Item) -> Item {
        // LC-06: a fact the user can change in Windows is only as current as the reading, so the item says when the
        // inventory was taken.
        let taken = self.inv.0.filter(|_| {
            self.evidence.iter().any(|e| {
                matches!(&e.source, Source::Inventory(k) if perfy_model::inventory::is_volatile(k))
            })
        });
        item.evidence.extend(self.evidence);
        if let Some(snapshot) = taken {
            item.evidence.push(Evidence::derived(
                "inventory taken",
                super::date::utc_minute_text(snapshot.taken_at),
            ));
        }
        item.missing.extend(self.missing);
        item
    }
}

/// The note of an item that concludes although some of its inputs were not read (H1-16, advisor.md §12.7): the inputs
/// stay in the missing-input list, which names their keys.
pub(super) const NOT_READ: &str = "Some details were not read (listed under Missing inputs); the advice above does not depend on them.";

fn confidence_of(caveats: bool) -> ConfidenceClass {
    if caveats {
        ConfidenceClass::Medium
    } else {
        ConfidenceClass::High
    }
}

/// The certainty reason of a comparison with the facts file (writing rule d, #42): what was read and compared, and
/// the caveat of a fact used when there is one (the Medium of [`confidence_of`]).
pub(super) fn facts_why(compared: &str, caveats: bool) -> String {
    if caveats {
        format!("{compared}; a fact used comes with a caveat (see its evidence line)")
    } else {
        compared.to_owned()
    }
}

/// D1's comparison, for its certainty reason.
const D1_COMPARED: &str = "the BIOS date is read from the firmware and the microcode from Windows, and both are \
     compared with the releases in the facts file";

/// D1's certainty reason from what was compared (382/T1-16): both, the BIOS alone (`micro_read`: the microcode was read,
/// but no fact covers it), or the microcode alone. Both callers compare at least one (an advised D1 has a BIOS or a
/// microcode behind a fact, a passed one a BIOS not older than the fact); item 387 (BC-3091): without either the
/// reason says so instead of "both are compared".
fn d1_compared(bios: bool, micro: bool, micro_read: bool) -> String {
    match (bios, micro) {
        (true, true) => D1_COMPARED.to_owned(),
        (false, false) => {
            "neither the BIOS nor the microcode could be compared with a release in the facts file".to_owned()
        }
        (true, false) => format!(
            "the BIOS date is read from the firmware and compared with the releases in the facts file; {}",
            if micro_read {
                "no microcode fact covers this processor"
            } else {
                "the microcode was not read"
            }
        ),
        (false, true) => "the microcode is read from Windows and compared with the first fixed revision in the facts \
                          file; the BIOS could not be compared with a known release"
            .to_owned(),
    }
}

/// The BIOS setting that turns on the processor's virtualization, by vendor (BC-3080): AMD's SVM Mode, Intel VT-x,
/// or both names when the vendor is not known.
pub(super) fn virtualization_setting(inv: Inv<'_>) -> &'static str {
    match cpu_vendor(inv) {
        Some(CpuVendor::Amd) => "SVM Mode",
        Some(CpuVendor::Intel) => "Intel VT-x",
        None => "SVM Mode (AMD) or Intel VT-x (Intel)",
    }
}

/// What needs the virtualization setting, in the names Windows Security uses (382/T1-17).
const NEEDS_VIRTUALIZATION: &str =
    "WSL2, virtualization-based security (VBS) and Memory integrity (HVCI)";
/// D2's readings, for its certainty reason.
const D2_READ: &str = "the speed the memory runs at is read from the firmware, and its rating from the modules' part numbers";
/// D4's readings, for its certainty reason.
const D4_READ: &str =
    "the commit charge and the available memory are read from Windows every second";
/// D4's diagnosis, for its certainty reason (245): the readings are measured, what they mean is inferred, so the
/// class is at most medium.
const D4_DIAGNOSIS: &str = "the commit charge, the commit limit and the available memory are measured every second; \
     what they mean for the page file is inferred";
/// D4's subject, named in plain words at the start of each summary (item 373): "commit" alone read as jargon.
const D4_CHARGE: &str = "the commit charge (the memory programs reserved)";
/// D6's readings, for its certainty reason.
const D6_READ: &str = "the link error counts are read from the drives, and the recording technology of each model \
     from the facts file";
/// D7's readings, for its certainty reason.
const D7_READ: &str = "the link type and its signal strength are read from Windows, and the weak-link episodes from \
     Perfy's records";
/// D8's readings, for its certainty reason, and the reason when some entries were not checked.
const D8_READ: &str = "the folder permissions are read from Windows";
const D8_PARTLY: &str =
    "the folder permissions are read from Windows, but some entries could not be checked";

/// The vendor of the processor: `cpu.vendor` when written (cpu-support.md §5.2; another vendor gives `None`), else
/// the words of `cpu.name`.
pub(super) fn cpu_vendor(inv: Inv<'_>) -> Option<CpuVendor> {
    match inv.get("cpu.vendor").map(str::trim) {
        Some("AuthenticAMD") => Some(CpuVendor::Amd),
        Some("GenuineIntel") => Some(CpuVendor::Intel),
        Some(_) => None,
        None => inv.get("cpu.name").and_then(cpus::name_vendor),
    }
}

/// The maker of a graphics processor, from the PCI vendor id of its `VVVV:DDDD` device id (#80, PG-10).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GpuVendor {
    Amd,
    Nvidia,
    Intel,
}

impl GpuVendor {
    /// The vendor of a PCI device id (`1002:7550`, any case, blanks around it allowed); `None` for another vendor
    /// or a text that is not a device id.
    pub fn of_device(device: &str) -> Option<GpuVendor> {
        let (vendor, _) = device.trim().split_once(':')?;
        if vendor.eq_ignore_ascii_case("1002") {
            Some(GpuVendor::Amd)
        } else if vendor.eq_ignore_ascii_case("10DE") {
            Some(GpuVendor::Nvidia)
        } else if vendor.eq_ignore_ascii_case("8086") {
            Some(GpuVendor::Intel)
        } else {
            None
        }
    }
}

/// The primary GPU's PCI device id, in the order of the window's GPU tile (`primary_gpu`, BC-330): a GPU of kind
/// `discrete` first, then the one with the most dedicated VRAM; ties: the lower index. Every GPU of the inventory is
/// ranked, with or without a device id, and the primary GPU without one gives `None` (N4-ANL-02, BC-1504): the id of
/// another GPU, the integrated one, would give its vendor to the discrete card. `None` without a GPU.
pub fn primary_gpu_device<'a>(inv: Inv<'a>) -> Option<&'a str> {
    let mut best: Option<((bool, u64), Option<&str>)> = None;
    for i in inv.indices("gpu") {
        let rank = (
            inv.get(&format!("gpu.{i}.kind")) == Some("discrete"),
            inv.get(&format!("gpu.{i}.vram"))
                .and_then(value::bytes)
                .unwrap_or(0),
        );
        if best.is_none_or(|(b, _)| rank > b) {
            best = Some((rank, inv.get(&format!("gpu.{i}.device"))));
        }
    }
    best.and_then(|(_, d)| d)
}

/// The vendor of the primary GPU ([`primary_gpu_device`]); `None` without one, when it has no device id, or for
/// another vendor.
pub fn gpu_vendor(inv: Inv<'_>) -> Option<GpuVendor> {
    primary_gpu_device(inv).and_then(GpuVendor::of_device)
}

/// Whether the texts name Resizable BAR "Smart Access Memory" (PG-10): AMD's name for it with an AMD processor and
/// an AMD graphics card, so only when the processor ([`cpu_vendor`]) and the primary GPU ([`gpu_vendor`]) are both
/// AMD; an NVIDIA or Intel card, a primary GPU without a device id or no GPU reads "Resizable BAR".
pub fn smart_access_memory(inv: Inv<'_>) -> bool {
    cpu_vendor(inv) == Some(CpuVendor::Amd) && gpu_vendor(inv) == Some(GpuVendor::Amd)
}

/// Whether the PC is a laptop (249, AR-07): the inventory's lid, battery and chassis facts ([`super::chassis::
/// is_laptop`]), or a laptop processor of the CPU facts table (soldered to its board).
pub fn is_laptop(inv: Inv<'_>) -> bool {
    super::chassis::is_laptop(|k| inv.get(k)) || cpu_row(inv).is_some_and(|m| m.spec.mobile())
}

/// Records why the PC is taken for a laptop: the lid, battery and chassis facts read, else the CPU facts row.
pub(super) fn note_laptop(g: &mut Gather<'_>, inv: Inv<'_>) {
    let mut any = false;
    for key in super::chassis::LAPTOP_KEYS {
        any |= g.note(key).is_some();
    }
    if !super::chassis::is_laptop(|k| inv.get(k))
        && let Some(m) = cpu_row(inv).filter(|m| m.spec.mobile())
    {
        g.evidence
            .push(Evidence::fact("CPU facts table", m.summary()));
    } else if !any {
        g.note("cpu.name");
    }
}

/// D2 and D3 on a laptop (249, AR-07): the step that comes first, since a laptop's firmware may not have the setting.
fn laptop_setting_step(setting: &str) -> String {
    format!(
        "This PC is a laptop: its firmware may not offer {setting}. Check the laptop maker's manual first; without \
         the setting there is nothing to change."
    )
}

/// The row of the CPU facts table for `cpu.name`; `None` when `cpu.vendor` names another vendor than the row's.
pub(super) fn cpu_row(inv: Inv<'_>) -> Option<CpuMatch> {
    let m = cpus::find(inv.get("cpu.name")?)?;
    match inv.get("cpu.vendor") {
        Some(_) if cpu_vendor(inv) != Some(m.spec.vendor) => None,
        _ => Some(m),
    }
}

/// The memory overclocking profile as the platform's BIOS names it (#113 D2-DOCP, BC-2881).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MemoryProfile {
    /// Intel, DDR4 and DDR5.
    Xmp,
    /// AMD AM4 with DDR4: the kit's XMP profile, which some boards call DOCP.
    XmpOrDocp,
    /// AMD AM5 with DDR5.
    Expo,
}

impl MemoryProfile {
    /// The name in a sentence ("re-enable XMP or DOCP").
    pub fn name(self) -> &'static str {
        match self {
            MemoryProfile::Xmp => "XMP",
            MemoryProfile::XmpOrDocp => "XMP or DOCP",
            MemoryProfile::Expo => "EXPO",
        }
    }

    /// D2's card title on this platform.
    pub fn title(self) -> &'static str {
        match self {
            MemoryProfile::Xmp => "Memory profile (XMP)",
            MemoryProfile::XmpOrDocp => "Memory profile (XMP or DOCP)",
            MemoryProfile::Expo => "Memory profile (EXPO)",
        }
    }
}

/// The memory profile of this platform, from the processor's vendor and the memory generation: XMP on Intel (DDR4
/// and DDR5); on AMD, EXPO with DDR5 (AM5) and XMP or DOCP with DDR4 (AM4). The generation is the first
/// `memory.<i>.type` that reads DDR4 or DDR5, else the socket of the CPU facts row. `None` when neither tells it:
/// the texts then say "the memory profile" and the card's title names no profile.
pub fn memory_profile(inv: Inv<'_>) -> Option<MemoryProfile> {
    match cpu_vendor(inv)? {
        CpuVendor::Intel => Some(MemoryProfile::Xmp),
        CpuVendor::Amd => {
            let generation = inv.indices("memory").into_iter().find_map(|i| {
                match inv
                    .get(&format!("memory.{i}.type"))?
                    .trim()
                    .to_ascii_uppercase()
                    .as_str()
                {
                    "DDR5" => Some(cpus::Socket::Am5),
                    "DDR4" => Some(cpus::Socket::Am4),
                    _ => None,
                }
            });
            match generation.or_else(|| cpu_row(inv).map(|m| m.spec.socket))? {
                cpus::Socket::Am5 => Some(MemoryProfile::Expo),
                cpus::Socket::Am4 => Some(MemoryProfile::XmpOrDocp),
                _ => None,
            }
        }
    }
}

// --- D1 BIOS update ---------------------------------------------------------------------------------------

pub fn d1(inv: Inv<'_>, facts: &PlatformFacts, today: Date) -> Item {
    let mut g = Gather::new(inv);
    g.note("bios.version");
    let date = g.need("bios.date").and_then(Date::parse);
    let board = g.need("board.product");
    let micro = g.need("cpu.microcode").and_then(value::hex);
    let mut notes = Vec::new();
    let mut caveats = false;
    if let Some(d) = date {
        // BC-3081: a BIOS dated after the day of the advice (a wrong clock or a wrong date) has no age.
        let days = today.days_since(d);
        g.evidence.push(Evidence::derived(
            "BIOS age",
            if days < 0 {
                format!("dated after {today}")
            } else {
                format!("{days} days on {today}")
            },
        ));
    } else if inv.get("bios.date").is_some() {
        g.missing.push("a parsable inventory bios.date".to_owned());
    }
    // BIOS and microcode facts are lower bounds (DEC-113): "at least this release existed on the as-of date".
    // An installed version below one is outdated whatever the fact's age; only "current" needs a fact at most
    // CURRENT_DAYS old. A Dell, HP or Lenovo system is matched by its system key in the OEM facts, any other
    // machine by its board product.
    let oem_match = oem::find(&facts.oem, |k| inv.get(k));
    let board_vendor = inv
        .get("board.manufacturer")
        .and_then(boards::Vendor::of_manufacturer);
    let fact = bios_fact(&mut g, oem_match, board, facts, today);
    let mut bios_unconfirmed = None;
    // 250 (AR-10): the installed BIOS is newer than the newest release in the facts: the fact is stale.
    let mut bios_stale = false;
    // 250 (AR-10), 382/T1-14: the fact that decides the verdict, with its age, for the summary: "1.A93 dated 2026-09-03,
    // the newest release for this board in the facts file (recorded on 2026-10-03, 1 day ago)".
    let mut newest = String::new();
    let bios_behind = match (date, fact) {
        (Some(d), Some(f)) => {
            caveats |= f.caveat;
            newest = format!(
                "{} dated {}, the newest release for this {} in the facts file ({})",
                f.version,
                f.date,
                f.subject,
                recorded(f.as_of, today)
            );
            let lower_bound = Evidence::fact(
                &format!("BIOS release known for this {}", f.subject),
                format!(
                    "at least {} dated {} existed on {}; a newer one may exist ({})",
                    f.version, f.date, f.as_of, f.source
                ),
            );
            if f.listed_installed {
                g.evidence.push(Evidence::derived(
                    "installed BIOS",
                    format!("bios.version shows the listed release {}", f.version),
                ));
            }
            if d < f.date && !f.listed_installed {
                g.evidence.push(lower_bound);
                Some(true)
            } else if d > f.date && !f.listed_installed {
                g.evidence.push(lower_bound);
                bios_stale = true;
                None
            } else if f.confirms_current {
                g.evidence.push(Evidence::fact(
                    &format!("newest BIOS for this {}", f.subject),
                    format!(
                        "{} dated {}, current as of {} ({})",
                        f.version, f.date, f.as_of, f.source
                    ),
                ));
                Some(false)
            } else {
                g.evidence.push(lower_bound);
                g.missing.push(format!(
                    "a BIOS fact for this {} at most {CURRENT_DAYS} days old (the facts file's is {} days old)",
                    f.subject,
                    today.days_since(f.as_of)
                ));
                bios_unconfirmed = Some(f.as_of);
                None
            }
        }
        _ => None,
    };
    // CS-C2, CS-D6: an Intel 13th or 14th generation desktop model is compared with Intel's 2024 fix (compiled in,
    // a lower bound like the facts file's AMD fixes, unverified until a facts review: Info, not Warning).
    let intel_group = intel_microcode_group(&mut g, inv, &mut notes);
    let mut intel_found = None;
    // 382/T1-15: the fix the running microcode was compared with, named in the summary; 382/T1-16: whether a fact was used.
    let mut fix_found = None;
    let mut fix_included = None;
    let mut micro_compared = false;
    let micro_behind = match (micro, intel_group) {
        (Some(m), Some(group)) => {
            let f = group.fix();
            micro_compared = true;
            caveats |= f.caveat.is_some();
            g.evidence.push(Evidence::fact(
                "first fixed microcode for this CPU",
                format!(
                    "0x{:08X}, {} ({})",
                    f.value.revision,
                    f.value.advisory,
                    f.lower_bound_provenance()
                ),
            ));
            if m < f.value.revision {
                intel_found = Some(format!(
                    "the processor runs microcode 0x{m:X}, older than 0x{:X}, the revision Intel released for 13th \
                     and 14th generation desktop processors to stop a voltage increase that can make them unstable \
                     over time",
                    f.value.revision
                ));
                Some(true)
            } else if f.confirms_current_on(today) {
                fix_included = Some(f.value.advisory.clone());
                Some(false)
            } else {
                notes.push(old_fix_note(&f.value.advisory, f.as_of, today));
                fix_included = Some(f.value.advisory.clone());
                None
            }
        }
        (Some(m), None) => match facts.microcode.iter().find(|f| f.value.comparable(m)) {
            Some(f) => {
                micro_compared = true;
                caveats |= f.caveat.is_some();
                g.evidence.push(Evidence::fact(
                    "first fixed microcode for this CPU",
                    format!(
                        "0x{:08X}, {} ({})",
                        f.value.revision,
                        f.value.advisory,
                        f.lower_bound_provenance()
                    ),
                ));
                let fix = fix_name(&f.value.advisory);
                if m < f.value.revision {
                    fix_found = Some(format!(
                        "the processor runs microcode 0x{m:X}, older than 0x{:X}, the first revision with {fix}",
                        f.value.revision
                    ));
                    Some(true)
                } else if let Some(later) = &f.value.later {
                    notes.push(later_fix_note(&fix, later));
                    fix_included = Some(fix);
                    None
                } else if f.confirms_current_on(today) {
                    fix_included = Some(fix);
                    Some(false)
                } else {
                    notes.push(old_fix_note(&fix, f.as_of, today));
                    fix_included = Some(fix);
                    None
                }
            }
            None => {
                // 250: the note says which models the fact covers: Intel's list includes the KS and the 65 W non-K
                // models, which Perfy's table does not compare. 382/T1-02: that check only for a 13th or 14th generation
                // desktop model; any other Intel processor is outside the fix.
                notes.push(if cpu_vendor(inv) != Some(CpuVendor::Intel) {
                    "No microcode fact covers this CPU's family, model and stepping.".to_owned()
                } else if inv
                    .get("cpu.name")
                    .is_some_and(cpus::raptor_lake_desktop_name)
                {
                    "No microcode fact covers this CPU: Intel's 2024 fix concerns 13th and 14th generation \
                     desktop processors with a base power of 65 W or more (K, KF, KS and non-K models); Perfy's \
                     table compares only its K and KF models (i5-13600K to i9-14900K), so check Intel's list if this \
                     processor is a KS or a 65 W non-K model."
                        .to_owned()
                } else {
                    "No microcode fact covers this CPU: Intel's 2024 fix concerns only 13th and 14th generation \
                     Core desktop processors with a base power of 65 W or more, and this processor is not one of \
                     them."
                        .to_owned()
                });
                None
            }
        },
        (None, _) => {
            if inv.get("cpu.microcode").is_some() {
                g.missing
                    .push("a parsable inventory cpu.microcode".to_owned());
            }
            None
        }
    };
    let micro_text = intel_found.or(fix_found);
    let mut item = Item::new(RuleId::D1, Check::DayZero, State::InsufficientEvidence, "");
    if bios_behind == Some(true) || micro_behind == Some(true) {
        let mut found = Vec::new();
        if bios_behind == Some(true) {
            found.push(format!("the BIOS is older than {newest}"));
        }
        if micro_behind == Some(true) {
            found.push(micro_text.clone().unwrap_or_else(|| {
                "the running microcode is below the first fixed revision".to_owned()
            }));
        }
        item.state = State::Advised;
        // 250: one rule for both vendors: a microcode below a fix (a security fix, or a stability fix for processors
        // that can be damaged) is a Warning; an unverified fact lowers the confidence, not the severity. A BIOS that is
        // only older than a release is Info.
        item.severity = if micro_behind == Some(true) {
            Severity::Warning
        } else {
            Severity::Info
        };
        // 249 (AR-07): the shared laptop test, on every vendor (an AMD laptop got the desktop steps before).
        let laptop = is_laptop(inv);
        if laptop {
            note_laptop(&mut g, inv);
        }
        item.confidence = Some(confidence_of(caveats));
        item.why = Some(facts_why(
            &d1_compared(!newest.is_empty(), micro_compared, micro.is_some()),
            caveats,
        ));
        // 382/T1-01: the installed BIOS is the newest release the facts file knows, or newer: a release with the fixed
        // microcode is not known to exist, so the summary asks for one once it is published (the steps stay: the
        // first one confirms the newest release at the vendor).
        let newest_installed = match (bios_behind, bios_stale) {
            (Some(false), _) => Some(format!("The installed BIOS is not older than {newest}")),
            (_, true) => Some(format!("The installed BIOS is newer than {newest}")),
            _ => None,
        };
        item.summary = match (newest_installed, &micro_text) {
            (Some(installed), Some(micro)) if micro_behind == Some(true) => format!(
                "{installed}, but {micro}: update the BIOS once a newer release is published."
            ),
            _ => format!("Update the BIOS: {}.", found.join(", and ")),
        };
        item.actions = vec![
            confirm_action(oem_match, board_vendor),
            // 250: flashes are often one-way.
            "Read the release notes before flashing: BIOS updates are often one-way (many boards refuse to go back \
             to an older version), and a release can reset or remove settings."
                .to_owned(),
        ];
        // 250: the BitLocker step only when a volume is protected; a conditional step when the state is not read.
        let bitlocker: Vec<&str> = inv
            .keys_with_prefix("bitlocker.")
            .into_iter()
            .filter_map(|k| inv.get(k))
            .collect();
        let suspend = "keep the BitLocker recovery key at hand and suspend BitLocker for one reboot \
                       (Suspend-BitLocker -MountPoint C: -RebootCount 1 in an administrator PowerShell)";
        if bitlocker.iter().any(|v| v.trim() == "on") {
            item.actions.push(format!("Before flashing, {suspend}."));
        } else if bitlocker.is_empty() || bitlocker.iter().any(|v| v.trim() == BITLOCKER_NOT_KNOWN)
        {
            item.actions.push(format!(
                "If BitLocker protects a drive, before flashing {suspend}."
            ));
        }
        if laptop {
            item.actions.push(
                "Connect the power adapter and keep the laptop on AC power for the whole update: a flash that loses \
                 power can leave the laptop unable to start, and many laptops refuse to flash on battery."
                    .to_owned(),
            );
        }
        // 382/T1-17 (BC-3080): the names of the processor's vendor, both when it is not known.
        let virtualization = virtualization_setting(inv);
        item.actions.extend([
            format!(
                "Flash the BIOS. The flash may reset the firmware TPM ({}): the Windows Hello PIN may need to be set \
                 up again.",
                match cpu_vendor(inv) {
                    Some(CpuVendor::Amd) => "AMD fTPM",
                    Some(CpuVendor::Intel) => "Intel PTT",
                    None => "AMD fTPM or Intel PTT",
                }
            ),
            if laptop {
                // 221c, 249: a laptop's BIOS has no memory profile, Re-Size BAR or fan-curve settings to restore.
                format!(
                    "The flash may load BIOS defaults: check that {virtualization} is still on; \
                     {NEEDS_VIRTUALIZATION} need it."
                )
            } else {
                // PG-10: the pointer names the card's title, "Smart Access Memory" only with an AMD graphics card.
                // 382/T1-17: "back on if they were on": the memory profile or Re-Size BAR may be advised, so never on.
                format!(
                    "The flash loads BIOS defaults: after it, turn {} (see Memory profile), Re-Size BAR (see {}) and \
                     {virtualization} back on if they were on, and restore the fan curves. {NEEDS_VIRTUALIZATION} \
                     need {virtualization}.",
                    // #113 (BC-2881): XMP on Intel, EXPO only on DDR5, XMP or DOCP on AM4.
                    memory_profile(inv).map_or("the memory profile", MemoryProfile::name),
                    if smart_access_memory(inv) {
                        "Smart Access Memory"
                    } else {
                        "Resizable BAR"
                    }
                )
            },
        ]);
        // 382/T1-19: what the post-BIOS check compares, with the names its card uses.
        notes.push(
            "After the reboot Perfy compares the microcode, VBS and HVCI, the Resizable BAR state, the memory speed \
             and the integrated graphics with their values before the flash, and says what the flash reset."
                .to_owned(),
        );
        if !g.missing.is_empty() {
            notes.push(NOT_READ.to_owned());
        }
    } else if bios_stale {
        // 250 (AR-10): a fact contradicted by the inventory is stale: never "current".
        item.summary = format!(
            "The installed BIOS is newer than {newest}: the fact is out of date, so Perfy cannot say whether a newer \
             release exists."
        );
        item.actions = vec![check_action(oem_match, board_vendor)];
    } else if bios_behind == Some(false) {
        item.state = State::Ok;
        item.confidence = Some(confidence_of(caveats));
        item.why = Some(facts_why(
            &d1_compared(true, micro_compared, micro.is_some()),
            caveats,
        ));
        item.summary = format!("The BIOS is not older than {newest}.");
        if !g.missing.is_empty() {
            notes.push(NOT_READ.to_owned());
        }
    } else if let Some(as_of) = bios_unconfirmed {
        item.summary = format!(
            "The BIOS is at least as new as the release known on {as_of}, but that fact is older than \
              {CURRENT_DAYS} days: Perfy cannot confirm it is current."
        );
        item.actions = vec![check_action(oem_match, board_vendor)];
    } else if let Some(fix) = fix_included {
        // 382/T1-03: the microcode passed; only the BIOS has nothing to be compared with. 724: a microcode that has the
        // fix but may miss a later one (the note says why) was called "cannot be compared".
        item.summary = if micro_behind == Some(false) {
            format!(
                "The microcode includes {fix}, but the BIOS cannot be compared with a known release."
            )
        } else {
            format!(
                "The microcode includes {fix}, but Perfy cannot say whether it has every later fix, and the BIOS \
                 cannot be compared with a known release."
            )
        };
    } else {
        item.summary = "The BIOS and microcode cannot be compared with known releases.".to_owned();
    }
    for key in inv.keys_with_prefix("bitlocker.") {
        g.note(key);
    }
    item.notes = notes;
    g.finish(item)
}

/// The Intel microcode group of the processor (cpu-support.md §7.2 D1): its CPU facts row names one, and
/// `cpu.model`, when written, is one of the group's CPUID models. The row and the model are recorded as evidence;
/// a model outside the group is told in a note. `None` for every other processor (AMD among them, unchanged).
fn intel_microcode_group(
    g: &mut Gather<'_>,
    inv: Inv<'_>,
    notes: &mut Vec<String>,
) -> Option<MicrocodeGroup> {
    let m = cpu_row(inv)?;
    let group = m.spec.microcode?;
    g.note("cpu.vendor");
    g.evidence
        .push(Evidence::fact("CPU facts table", m.summary()));
    if let Some(model) = g.note("cpu.model") {
        match value::hex(model) {
            Some(v) if group.models().contains(&v) => {}
            Some(v) => {
                notes.push(format!(
                    "The processor's CPUID model 0x{v:X} is not one of the models of Intel's 2024 microcode fix: \
                     no microcode fact applies."
                ));
                return None;
            }
            None => g.missing.push("a parsable inventory cpu.model".to_owned()),
        }
    }
    Some(group)
}

/// The BIOS fact D1 compares the installed BIOS with: an OEM system's (DEC-113) or a board's.
struct BiosFact<'f> {
    /// "system" or "board", for the evidence and missing-input texts.
    subject: &'static str,
    version: &'f str,
    date: Date,
    as_of: Date,
    /// The fact's source and caveat.
    source: String,
    caveat: bool,
    /// The fact is at most CURRENT_DAYS old on the day of the advice.
    confirms_current: bool,
    /// The inventory `bios.version` is the listed release itself: a vendor's listed date can be later than the
    /// build date SMBIOS reports for the same release (ASUS release dates, OEM package dates).
    listed_installed: bool,
}

/// The BIOS fact for the inventory, with the OEM system named as evidence; `None`, with the missing fact
/// recorded, when there is none.
fn bios_fact<'f>(
    g: &mut Gather<'_>,
    oem_match: OemMatch<'f>,
    board: Option<&str>,
    facts: &'f PlatformFacts,
    today: Date,
) -> Option<BiosFact<'f>> {
    match oem_match {
        OemMatch::NotOem => {
            let b = board?;
            let manufacturer = g.note("board.manufacturer");
            let installed = g.inv_get("bios.version");
            let id = boards::BoardId {
                manufacturer,
                product: b,
                bios_version: installed,
            };
            let Some((f, via)) = boards::find_bios(&facts.bios, &id) else {
                g.missing.push(
                    "fact newest BIOS for this board (no fact for this board in the facts file)"
                        .to_owned(),
                );
                return None;
            };
            if let boards::Via::MsCodeAndLine { line } = via {
                g.evidence.push(Evidence::fact(
                    "board",
                    format!(
                        "matched by MS code and BIOS line {}.x to {} {}, as of {}",
                        char::from(line),
                        f.value.vendor.name(),
                        f.value.board,
                        f.as_of
                    ),
                ));
            }
            Some(BiosFact {
                subject: "board",
                version: &f.value.version,
                date: f.value.date,
                as_of: f.as_of,
                source: f.source_and_caveat(),
                caveat: f.caveat.is_some(),
                confirms_current: f.confirms_current_on(today),
                listed_installed: installed
                    .is_some_and(|v| f.value.vendor.is_listed_release(v, &f.value.version)),
            })
        }
        OemMatch::Unknown { vendor } => {
            note_oem_keys(g, vendor);
            g.missing.push(format!(
                "fact newest BIOS for this {} system (its {} is not in the facts file)",
                vendor.name(),
                vendor.key_source()
            ));
            None
        }
        OemMatch::Found(f) => {
            note_oem_keys(g, f.value.vendor);
            g.evidence
                .push(Evidence::fact("OEM system", oem_system_text(f)));
            let Some(bios) = &f.value.bios else {
                g.missing.push(format!(
                    "a single newest BIOS for this system (the {} catalog lists none for {})",
                    f.value.vendor.name(),
                    f.value.key
                ));
                return None;
            };
            let installed = g.inv_get("bios.version");
            Some(BiosFact {
                subject: "system",
                version: &bios.version,
                date: bios.date,
                as_of: f.as_of,
                source: f.source_and_caveat(),
                caveat: f.caveat.is_some(),
                confirms_current: f.confirms_current_on(today),
                listed_installed: installed.is_some_and(|v| f.value.is_installed(v)),
            })
        }
    }
}

/// Records the system manufacturer and the vendor's key as evidence (`board.product` is already recorded).
fn note_oem_keys(g: &mut Gather<'_>, vendor: Vendor) {
    g.note("system.manufacturer");
    if vendor.key_source() != "board.product" {
        g.note(vendor.key_source());
    }
}

/// "HP 8870: HP ZBook Fury 15 G8, as of 2026-10-06".
fn oem_system_text(f: &Fact<OemSystem>) -> String {
    format!(
        "{} {}: {}, as of {}",
        f.value.vendor.name(),
        f.value.key,
        f.value.model,
        f.as_of
    )
}

fn oem_vendor(m: OemMatch<'_>) -> Option<Vendor> {
    match m {
        OemMatch::NotOem => None,
        OemMatch::Unknown { vendor } => Some(vendor),
        OemMatch::Found(f) => Some(f.value.vendor),
    }
}

/// "recorded on 2026-10-03, 1 day ago": when a fact was recorded, with its age; no age when the fact is not older than
/// the day of the advice (382/T1-14, BC-3081: a fact recorded after that day read "-2 days old").
fn recorded(as_of: Date, today: Date) -> String {
    let days = today.days_since(as_of);
    if days > 0 {
        format!("recorded on {as_of}, {} ago", age_text(days))
    } else {
        format!("recorded on {as_of}")
    }
}

/// The note on a microcode that has `fix` when the fact is too old to say more.
fn old_fix_note(fix: &str, as_of: Date, today: Date) -> String {
    format!(
        "The microcode includes {fix}, but the microcode fact is {} days old: a later advisory may need a newer \
         revision.",
        today.days_since(as_of)
    )
}

/// 724: the note on a microcode that has `fix` when the vendor's `later` fix has no known revision: what is not known,
/// and where the reader finds it.
fn later_fix_note(fix: &str, later: &LaterFix) -> String {
    format!(
        "The microcode includes {fix}. AMD has since published another security fix, {}, and Perfy does not know which \
         microcode revision contains it, so it cannot say whether this processor has it. To check, open the support \
         page of your board or PC and read the release notes of its BIOS versions: a BIOS contains this fix when they \
         name {}.",
        later.advisory, later.firmware
    )
}

/// The fix a microcode fact names, in a sentence (382/T1-15): "AMD's security fix AMD-SB-7033 (EntrySign)" for an AMD
/// security bulletin, "AMD's security fixes AMD-SB-... and AMD-SB-..." for two, else "the fix <advisory>".
fn fix_name(advisory: &str) -> String {
    if advisory.starts_with("AMD-SB-") && advisory.contains(" and AMD-SB-") {
        format!("AMD's security fixes {advisory}")
    } else if advisory.starts_with("AMD-SB-") {
        format!("AMD's security fix {advisory}")
    } else {
        format!("the fix {advisory}")
    }
}

/// The first D1 action: where to confirm the newest BIOS. A Dell, HP or Lenovo system gets its vendor's tools and
/// support page also when the facts file does not list it or lists no single BIOS for it (item 425): the vendor
/// comes from the system manufacturer, not from the fact. A retail board names its maker's support page when
/// `board.manufacturer` identifies one of the board vendors (item 441).
fn confirm_action(m: OemMatch<'_>, board_vendor: Option<boards::Vendor>) -> String {
    match oem_vendor(m) {
        Some(v) => format!(
            "Confirm the newest BIOS for this system with {}, or on {}'s support page (Perfy has no network \
             access; the facts file can be outdated).",
            v.update_tool(),
            v.name()
        ),
        None => format!(
            "Confirm the newest BIOS for this board on {} (Perfy has no network access; the facts file can be \
             outdated).",
            support_page(board_vendor)
        ),
    }
}

/// The action when a current BIOS cannot be confirmed; the vendor as in [`confirm_action`].
fn check_action(m: OemMatch<'_>, board_vendor: Option<boards::Vendor>) -> String {
    match oem_vendor(m) {
        Some(v) => format!(
            "Check for a newer BIOS with {}, or on {}'s support page (Perfy has no network access).",
            v.update_tool(),
            v.name()
        ),
        None => format!(
            "Check {} for a newer BIOS (Perfy has no network access).",
            support_page(board_vendor)
        ),
    }
}

/// "ASUS's support page", or "the board vendor's support page" when the board's maker is not one of the board
/// vendors. The name is Perfy's own, never the SMBIOS text.
fn support_page(board_vendor: Option<boards::Vendor>) -> String {
    match board_vendor {
        Some(v) => format!("{}'s support page", v.name()),
        None => "the board vendor's support page".to_owned(),
    }
}

// --- D2 memory profile ------------------------------------------------------------------------------------

/// Whether a channel holds two of the `modules` installed modules (item 387, BC-3110): from the channels the modules
/// use ([`value::channel_population`]), so two modules on channel A are two per channel; else, on the two-channel
/// desktop platform Perfy assumes, more than two modules. D2 and the AI memory-profile gain read it alike.
pub(super) fn two_per_channel(inv: Inv<'_>, modules: usize) -> bool {
    value::channel_population(inv).map_or(modules > 2, |p| p.iter().any(|m| *m > 1))
}

/// D2 over the inventory; `telemetry` gives the SoC voltage summary, whether the System log is read (the stability
/// watch, H1-08) and whether local language models ran (H1-22).
pub fn d2(inv: Inv<'_>, facts: &PlatformFacts, today: Date, telemetry: &Telemetry) -> Item {
    let soc = telemetry.soc_voltage.as_ref();
    let intel = cpu_vendor(inv) == Some(CpuVendor::Intel);
    let log_read = telemetry.system_log.is_some();
    let llm = telemetry.workload_use.map(|u| u.ai_seconds > 0);
    let mut g = Gather::new(inv);
    let dimms: Vec<String> = inv
        .indices("memory")
        .into_iter()
        .filter(|i| {
            inv.get(&format!("memory.{i}.part_number")).is_some()
                || inv.get(&format!("memory.{i}.configured_speed")).is_some()
        })
        .collect();
    let mut item = Item::new(RuleId::D2, Check::DayZero, State::InsufficientEvidence, "");
    if dimms.is_empty() {
        g.missing
            .push("inventory memory.<i>.part_number".to_owned());
        g.missing
            .push("inventory memory.<i>.configured_speed".to_owned());
        item.summary = "No memory module is in the inventory.".to_owned();
        return g.finish(item);
    }
    let mut parts = Vec::new();
    let mut speeds = Vec::new();
    for i in &dimms {
        let pn_key = format!("memory.{i}.part_number");
        let pn = g.need(&pn_key);
        let size = g.note(&format!("memory.{i}.size")).and_then(value::bytes);
        let configured = g
            .need(&format!("memory.{i}.configured_speed"))
            .and_then(value::mts);
        g.note(&format!("memory.{i}.speed"));
        g.note(&format!("memory.{i}.configured_voltage"));
        if let Some(c) = configured {
            speeds.push(c);
        } else if inv.get(&format!("memory.{i}.configured_speed")).is_some() {
            g.missing
                .push(format!("a parsable inventory memory.{i}.configured_speed"));
        }
        let Some(pn) = pn else { continue };
        match part::decode(pn) {
            None => g.missing.push(format!(
                "the rated profile of {pn_key}: the part number is not in the decoder tables"
            )),
            Some(p) => {
                let gib = p.module_gb.map(|gb| u64::from(gb).saturating_mul(GIB));
                if let (Some(want), Some(have)) = (gib, size)
                    && want != have
                {
                    g.missing.push(format!(
                        "the rated profile of {pn_key}: the decoded module size ({} GB) differs from \
                         memory.{i}.size",
                        p.module_gb.unwrap_or_default()
                    ));
                    continue;
                }
                g.evidence.push(Evidence::derived(
                    &format!("decoded {pn_key}"),
                    p.to_string(),
                ));
                parts.push(p);
            }
        }
    }
    if !g.missing.is_empty() || parts.len() != dimms.len() || speeds.len() != dimms.len() {
        item.summary = "The rated memory profile or the configured speed is not known.".to_owned();
        return g.finish(item);
    }
    let rated = parts.iter().map(|p| p.rated_mts).min().unwrap_or_default();
    let configured = speeds.iter().copied().min().unwrap_or_default();
    let profile = parts.first().map_or(Profile::Unknown, |p| p.profile);
    let profile = if parts.iter().all(|p| p.profile == profile) {
        profile
    } else {
        Profile::Unknown
    };
    let mut notes = Vec::new();
    let n = dimms.len();
    // Item 387 (BC-3110): the modules per channel from the channels they use, as Memory slots reads them, so two
    // modules on channel A are two per channel; only when the locators do not tell is a two-channel desktop platform
    // assumed, where more than two modules means two per channel.
    let population = value::channel_population(inv);
    let two_per_channel = two_per_channel(inv, n);
    // 382/T1-22: "modules" in every text; not every channel holds two with three modules, and two modules on one
    // channel are "both on one channel".
    let per_channel = match population.as_deref() {
        Some([2]) => "both on one channel",
        Some(p) if p.iter().all(|m| *m > 1) => "two per channel",
        Some(_) => "two on one channel",
        None if n == 3 => "two on one channel",
        None => "two per channel",
    };
    // How the official speed's module count reads: "2 modules, both on one channel" where the count alone would be
    // read as one per channel.
    let modules = if two_per_channel {
        format!("{n} modules, {per_channel}")
    } else {
        format!("{n} modules")
    };
    let cpu = inv.get("cpu.name");
    let official = cpu.and_then(|name| {
        facts
            .memory
            .iter()
            .find(|f| f.valid_on(today) && name.contains(&f.value.cpu))
    });
    let official_mts = official.map(|f| {
        let mts = if two_per_channel {
            f.value.two_dimms_per_channel_mts
        } else {
            f.value.one_dimm_per_channel_mts
        };
        g.evidence.push(Evidence::fact(
            "official memory speed of this CPU",
            format!("{mts} MT/s with {modules} ({})", f.provenance()),
        ));
        mts
    });
    // With two modules per channel the rated profile is not advised: the target is the official speed, which
    // needs a fact.
    let target = match (two_per_channel, official_mts) {
        (false, _) => rated,
        (true, Some(o)) => rated.min(o),
        (true, None) => {
            g.missing.push(format!(
                "fact official memory speed of this CPU with {n} modules ({per_channel})"
            ));
            item.summary = format!(
                "With {n} modules, at least one channel holds two; the CPU's official speed for this configuration \
                 is not known."
            );
            return g.finish(item);
        }
    };
    if let Some(o) = official_mts
        && rated > o
    {
        notes.push(if two_per_channel {
            format!(
                "With {n} modules ({per_channel}) the CPU's official speed is {o} MT/s; Perfy does not advise the \
                 modules' rated {rated} MT/s on this configuration."
            )
        } else {
            format!(
                "{rated} MT/s is above the CPU's official {o} MT/s with {n} modules: running it is an overclock."
            )
        });
    }
    // Item 387: two modules that share a channel while the other is free run at the lower official speed; on one
    // channel each the official speed is the higher one (Memory slot population advises the move).
    if matches!(population.as_deref(), Some([2]))
        && let Some(f) = official
    {
        notes.push(format!(
            "With one module on each of two channels (see Memory slot population), the CPU's official speed is {} \
             MT/s.",
            f.value.one_dimm_per_channel_mts
        ));
    }
    if configured >= target || profile == Profile::Jedec {
        item.state = State::Ok;
        item.confidence = Some(ConfidenceClass::High);
        item.why = Some(D2_READ.to_owned());
        item.summary = if configured >= rated {
            format!(
                "Memory runs at {configured} MT/s, its rated speed ({}).",
                profile.name()
            )
        } else if configured > target {
            // 382/T1-05: above the official speed with two modules per channel, below the rating: never "the official
            // speed" (whether this stays a passed check is an open rule decision).
            format!(
                "Memory runs at {configured} MT/s, above the CPU's official {target} MT/s with {n} modules \
                 ({per_channel}) and below their rated {rated} MT/s ({}).",
                profile.name()
            )
        } else if configured == target {
            format!(
                "Memory runs at {configured} MT/s, the CPU's official speed with {modules} (rated {rated} MT/s, {}).",
                profile.name()
            )
        } else {
            // 382/T1-23: the cause of the lower speed is not read: a BIOS on Auto or a manual setting.
            format!(
                "Memory runs at {configured} MT/s, below the modules' JEDEC rating of {rated} MT/s; they have no \
                 overclocking profile to enable, and a BIOS on Auto usually runs such modules at the processor's \
                 official speed."
            )
        };
        item.notes = notes;
        return g.finish(item);
    }
    // The profile as the step names it, with its article (N3A-F09, BC-1660); a kit whose part number does not state
    // the kind gets the modules' rated profile, named XMP on an Intel board (CS-C6).
    // #113 (BC-2881): an AM4 board with DDR4 runs the kit's XMP profile, which some of its boards call DOCP.
    let am4 = memory_profile(inv) == Some(MemoryProfile::XmpOrDocp);
    let profile_text = match profile {
        Profile::Xmp | Profile::ExpoAndXmp | Profile::Unknown if am4 => {
            "the XMP profile (DOCP on some boards)".to_owned()
        }
        Profile::Expo | Profile::Xmp => format!("the {} profile", profile.name()),
        // CS-C6: a kit with both profiles uses XMP on an Intel board.
        Profile::ExpoAndXmp if intel => "the XMP profile".to_owned(),
        Profile::ExpoAndXmp => "the EXPO profile".to_owned(),
        _ if intel => "the modules' rated profile (XMP)".to_owned(),
        _ => "the modules' rated profile (EXPO or XMP)".to_owned(),
    };
    item.state = State::Advised;
    item.confidence = Some(if profile == Profile::Unknown {
        ConfidenceClass::Medium
    } else {
        ConfidenceClass::High
    });
    item.why = Some(if profile == Profile::Unknown {
        format!("{D2_READ}, which do not say which profile kind the kit has")
    } else {
        D2_READ.to_owned()
    });
    item.summary = format!(
        "Memory runs at {configured} MT/s; the modules are rated {rated} MT/s ({}).",
        profile.name()
    );
    // T1-06 (BC-3110): the bandwidth of the channels the modules use, as Memory slots reads them; two channels only
    // when the locators do not tell, and then said.
    let channels = value::memory_channels(inv);
    let bw = |mts: u32| {
        value::dram_bandwidth_on(mts, channels.unwrap_or(value::DRAM_CHANNELS_ASSUMED)) / 1e9
    };
    let gain = (f64::from(target) / f64::from(configured.max(1)) - 1.0) * 100.0;
    let (memory, assumed) = match channels {
        Some(1) => ("Single-channel memory".to_owned(), ""),
        Some(2) => ("Dual-channel memory".to_owned(), ""),
        Some(n) => (format!("Memory on {}", value::channels_text(n)), ""),
        None => ("Memory".to_owned(), " (two channels assumed)"),
    };
    // H1-22: local language models are named only for a user who runs them (or when the labels were not read).
    // T1-50: one statement per sentence.
    let who = match llm {
        Some(false) => {
            "Programs limited by memory bandwidth gain at most that; games and builds gain less."
        }
        _ => {
            "Programs limited by memory bandwidth gain at most that; local language models that run in system \
             memory come closest, and games and builds gain less."
        }
    };
    // Item 410 (BC-3148): the figure says its kind, as the workload ceilings do since item 405.
    item.ceiling = Some(format!(
        "{memory} moves at most {:.1} GB/s at {configured} MT/s and {:.1} GB/s at {target} MT/s{assumed}: up to \
         {gain:.0} % more, an upper bound from the memory's theoretical speed. {who}",
        bw(configured),
        bw(target)
    ));
    let rollback = match official_mts {
        Some(o) if o < target => format!("{o} MT/s or JEDEC (profile disabled)"),
        _ => "JEDEC (profile disabled)".to_owned(),
    };
    // 249 (AR-09): two different kits (other part numbers) carry two different profiles; enabling one runs the other
    // kit at settings it is not rated for, so the step sets the slower kit's speed by hand.
    let kits: std::collections::BTreeSet<String> = dimms
        .iter()
        .filter_map(|i| inv.get(&format!("memory.{i}.part_number")))
        .map(|p| p.trim().to_ascii_uppercase())
        .collect();
    let mixed = kits.len() > 1;
    // Item 450 (review 447, B-01): a kit whose only profile is EXPO, AMD's format, on an Intel board, most of
    // which offer XMP only: the step sets the kit's rated speed by hand, as for two kits.
    let expo_on_intel = intel && profile == Profile::Expo;
    if expo_on_intel {
        notes.push(
            "The kit's rated profile is EXPO, AMD's format, which most Intel boards do not offer (they offer \
             XMP), so the step sets its rated speed by hand. A board that lists the EXPO profile can enable it \
             instead."
                .to_owned(),
        );
    }
    if mixed {
        notes.push(format!(
            "The modules come from {} different kits (part numbers {}): their profiles differ, so enabling one \
             profile can run the other modules outside their rating.",
            kits.len(),
            kits.iter().cloned().collect::<Vec<_>>().join(", ")
        ));
    }
    let mut first = if target < rated {
        format!(
            "Set the memory speed to {target} MT/s in the BIOS, the CPU's official speed with {modules}. The first \
             boot may train memory for several minutes: do not power off."
        )
    } else if mixed || expo_on_intel {
        // 382/T1-24: the way back when the hand-set speed does not train or does not pass the stress test.
        format!(
            "Set the memory speed by hand to {target} MT/s in the BIOS ({}), with the timings and voltage on Auto, \
             rather than enabling {}. The first boot may train memory for several minutes: do not power off. If \
             the PC does not finish memory training or the stress test fails, set the memory speed back to Auto \
             (JEDEC).{}",
            if mixed {
                "the slower kit's rated speed"
            } else {
                "the kit's rated speed"
            },
            if mixed {
                "one kit's profile"
            } else {
                "a profile"
            },
            match official_mts {
                Some(o) if target > o => d2_warranty(inv, "this speed does"),
                Some(_) => String::new(),
                None => d2_warranty(
                    inv,
                    "a speed above the processor's official memory speed does"
                ),
            }
        )
    } else {
        // REL-F27 (BC-3140): a memory profile runs the memory beyond the processor's specification, as AMD's EXPO
        // and Intel's XMP pages say (X.power's PBO note has the same kind of sentence).
        format!(
            "Enable {profile_text} in the BIOS. The first boot may train memory for several minutes: do not power \
             off.{}",
            d2_warranty(inv, "a memory profile can do")
        )
    };
    // REL-F14 (BC-3138): once the SoC voltage item fired, the step that raises the memory speed again states the
    // limit, so that it does not undo that item's "set the memory to JEDEC" step blindly. Review 530-correctness-1:
    // with SoC voltage readings that could not be read, whether it fired is not known, so the step states the limit
    // too, without a reading.
    if is_am5(inv) {
        match soc_usable(soc).filter(|s| soc_alert_fired(s)) {
            Some(s) => first.push_str(&soc_limit_in_step(s)),
            None if soc_not_read(telemetry).is_some() => {
                first.push_str(&soc_limit_not_known_in_step())
            }
            None => {}
        }
    }
    item.actions = Vec::new();
    // 249 (AR-07): a laptop's firmware rarely has a memory profile or speed setting.
    if is_laptop(inv) {
        note_laptop(&mut g, inv);
        item.actions.push(laptop_setting_step(
            "a memory profile or memory speed setting",
        ));
        item.confidence = Some(ConfidenceClass::Medium);
        item.why = Some(format!(
            "{D2_READ}; whether this laptop's firmware offers the setting is not known"
        ));
    }
    item.actions.push(first);
    // UCLK and MEMCLK are AMD's clocks; an Intel memory controller has no such setting step here (CS-C6).
    if !intel {
        item.actions
            .push(memory_controller_step(memory_profile(inv), target));
    }
    item.actions.extend([
        "Run a dedicated memory stress test for several hours.".to_owned(),
        // H1-08 (BC-1013): the watch is promised only while Perfy reads the System log. D-09: both steps name the events
        // the watch counts (WHEA-Logger 17, a corrected error usually of a PCI Express link, is not one of them).
        if log_read {
            format!(
                "Perfy then watches the System log for {STABILITY_DAYS} days for {}; on any of them, roll back to \
                 {rollback}.",
                super::inputs::watched_events_text()
            )
        } else {
            format!(
                "Perfy cannot read the System log yet: for the next {STABILITY_DAYS} days, check Event Viewer \
                 (Windows Logs, System) for {} that appear after the change; on any of them, roll back to \
                 {rollback}.",
                super::inputs::watched_events_text()
            )
        },
    ]);
    // The SoC voltage is read through the Ryzen Master SDK; 382/T1-09 (BC-3080): its 1.30 V limit is AMD's AM5
    // guidance, and the SoC voltage item is shown on AM5 only. Item 530 (BC-977): the peak is that of the readings read
    // when some could not be read.
    if is_am5(inv) {
        notes.push(soc_note(soc, soc_not_read(telemetry)));
    }
    item.notes = notes;
    g.finish(item)
}

/// D2's first step once the stability watch logged System-log errors after the last memory change (item 387): the
/// profile or speed step would repeat the configuration that logged them.
const D2_AFTER_WATCH_ALERT: &str = "The stability watch logged System-log errors after the last memory change: set the \
     memory speed by hand in the BIOS below the speed that logged them, with the timings and voltage on Auto, or keep \
     JEDEC (profile disabled). The first boot may train memory for several minutes: do not power off.";

/// Replaces the profile or speed step of an advised D2 once the stability watch alerted (item 387: the step said
/// "Enable the EXPO profile" while a note said to retry lower). The step is the first after the laptop step.
pub(super) fn d2_after_watch_alert(inv: Inv<'_>, item: &mut Item) {
    if item.rule != RuleId::D2 || item.check != Check::DayZero || item.state != State::Advised {
        return;
    }
    let at = usize::from(is_laptop(inv));
    if let Some(step) = item.actions.get_mut(at) {
        // REL-F14: the SoC voltage limit the replaced step stated stays with the step that replaces it.
        let soc = step
            .find(SOC_IN_STEP)
            .and_then(|i| step.get(i..))
            .unwrap_or_default()
            .to_owned();
        *step = format!("{D2_AFTER_WATCH_ALERT}{soc}");
    }
}

/// REL-F27 (BC-3140): the warranty sentence of a D2 step that runs the memory beyond the processor's specification
/// (`what`: "a memory profile can do", "this speed does"), as the vendors state it: AMD's EXPO page (footnote GD-106:
/// running AMD processors and memory outside AMD's published specifications, memory timing and voltage included,
/// voids the AMD product warranty, even when enabled via AMD hardware and software) and Intel's XMP page ("Altering
/// the frequency and/or voltage outside of Intel specifications may void the processor warranty"), both read
/// 2026-11-22. X.power's PBO note has the AMD sentence's model, without naming the page (an AM4 card never names
/// EXPO, #113).
fn d2_warranty(inv: Inv<'_>, what: &str) -> String {
    match cpu_vendor(inv) {
        Some(CpuVendor::Amd) => format!(
            " AMD's warranty does not cover a processor run beyond its specifications, which {what}, even through \
             AMD's own settings."
        ),
        Some(CpuVendor::Intel) => format!(
            " Intel's processor warranty may not cover a frequency or voltage set beyond Intel's specifications, which \
             {what}."
        ),
        None => format!(
            " The processor maker's warranty may not cover a processor run beyond its specifications, which {what}."
        ),
    }
}

/// REL-F14: the start of the sentence on the SoC voltage limit in D2's speed step ([`soc_limit_in_step`]).
const SOC_IN_STEP: &str = " Keep the SoC voltage at or below";

/// REL-F14 (BC-3138): whether the SoC voltage item gave its Warning in the window: a sustained excess (250, DEC-209),
/// also when the last day is back within the limit and the item has become information.
fn soc_alert_fired(soc: &SocVoltageSummary) -> bool {
    volts_above_limit(soc.peak_volts) && soc.sustained_minutes >= SOC_SUSTAINED_MINUTES
}

/// REL-F14: the sentence of D2's speed step once the SoC voltage item fired. That item's step sets the memory to JEDEC
/// or the official speed; D2's step raises it again, so it states the limit and how to keep it.
fn soc_limit_in_step(soc: &SocVoltageSummary) -> String {
    format!(
        "{SOC_IN_STEP} {SOC_LIMIT_V:.2} V, the limit of AMD's AM5 guidance: it reached {:.2} V on {} (see the SoC \
         voltage item), so after this change check it in the BIOS and lower it by hand if it is higher.",
        soc.peak_volts,
        Date::of(soc.peak_at)
    )
}

/// Review 530-correctness-1: the sentence of D2's speed step when SoC voltage readings could not be read and those
/// read show no sustained excess: whether the SoC voltage item would have fired is not known, so the step states the
/// limit as [`soc_limit_in_step`] does, without a reading ([`d2_after_watch_alert`] keeps it from [`SOC_IN_STEP`] on).
fn soc_limit_not_known_in_step() -> String {
    format!(
        "{SOC_IN_STEP} {SOC_LIMIT_V:.2} V, the limit of AMD's AM5 guidance: some of its readings could not be read \
         (see the SoC voltage item), so after this change check it in the BIOS and lower it by hand if it is higher."
    )
}

/// Item 530 (BC-977): the entry of the SoC voltage readings that could not be read, if any.
fn soc_not_read(telemetry: &Telemetry) -> Option<&NotRead> {
    telemetry.not_read_of(&["cpu.voltage.soc"], None)
}

/// D2's step on the memory controller clock of an AMD platform (382/T1-07): up to the speed at which the memory
/// controller usually runs at the memory clock (6000 MT/s on AM5, 3600 MT/s on AM4), a check of 1:1; above it, Auto,
/// since the BIOS runs it at half the memory clock (2:1) on purpose and forcing 1:1 may not start.
fn memory_controller_step(platform: Option<MemoryProfile>, target: u32) -> String {
    match platform {
        Some(MemoryProfile::Expo) if target > 6000 => format!(
            "At {target} MT/s, leave the memory controller clock (UCLK) on Auto: above 6000 MT/s many processors \
             cannot run it at the memory clock (1:1), and the BIOS then runs it at half the memory clock (2:1)."
        ),
        Some(MemoryProfile::Expo) => "Check in the BIOS that the memory controller runs at the memory clock (UCLK \
                                      equal to MEMCLK, 1:1); if it shows 2:1, set UCLK DIV1 MODE to UCLK equal to \
                                      MEMCLK."
            .to_owned(),
        Some(MemoryProfile::XmpOrDocp) if target > 3600 => format!(
            "At {target} MT/s, leave the memory controller and Infinity Fabric clocks on Auto: above 3600 MT/s many \
             AM4 processors cannot run them at the memory clock (1:1)."
        ),
        _ => "Check in the BIOS that the memory controller runs at the memory clock (UCLK equal to MEMCLK, 1:1)."
            .to_owned(),
    }
}

/// D2: the SoC voltage limit, in volts (advisor.md D2).
pub const SOC_LIMIT_V: f64 = 1.30;
/// A SoC voltage above this cannot be a reading (the store flags such samples IMPLAUSIBLE): a summary that
/// says so is treated as no data.
const SOC_PLAUSIBLE_MAX_V: f64 = 5.0;

/// The summary when it can be a reading: finite, above zero and not absurd (section 15: no input is trusted).
fn soc_usable(soc: Option<&SocVoltageSummary>) -> Option<&SocVoltageSummary> {
    soc.filter(|s| {
        s.peak_volts.is_finite() && s.peak_volts > 0.0 && s.peak_volts <= SOC_PLAUSIBLE_MAX_V
    })
}

/// Whether `volts` is above [`SOC_LIMIT_V`] (compared in millivolts: the series is scaled to 1 mV).
fn volts_above_limit(volts: f64) -> bool {
    (volts * 1000.0).round() > (SOC_LIMIT_V * 1000.0).round()
}

/// Where the SoC voltage stands against the limit (BC-590: the state follows the current values).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SocStatus {
    Within,
    /// The peak is the limit exactly.
    AtLimit,
    /// Above the limit in the window, and in the last day or with no sample in the last day.
    Above,
    /// Above the limit earlier in the window, within it over the last day.
    Back,
}

fn soc_status(soc: &SocVoltageSummary) -> SocStatus {
    if !volts_above_limit(soc.peak_volts) {
        if (soc.peak_volts * 1000.0).round() == (SOC_LIMIT_V * 1000.0).round() {
            return SocStatus::AtLimit;
        }
        return SocStatus::Within;
    }
    match soc.recent_peak_volts {
        Some(r) if r.is_finite() && !volts_above_limit(r) => SocStatus::Back,
        _ => SocStatus::Above,
    }
}

/// "30 days": the window the usable samples span, in whole days from one day; 432 (BC-3236): under a day, the span
/// itself ("75 s"), not a day that was not sampled.
fn soc_days_text(soc: &SocVoltageSummary) -> String {
    const DAY_US: i64 = 86_400_000_000;
    let span = soc.to.micros().saturating_sub(soc.from.micros());
    if span < DAY_US {
        return duration(u64::try_from(span / 1_000_000).unwrap_or(0).max(1));
    }
    let days = usize::try_from(span.saturating_add(DAY_US - 1) / DAY_US).unwrap_or(usize::MAX);
    plural(days.max(1), "day", "days")
}

/// "1.03 V over 30 days".
fn soc_peak_text(soc: &SocVoltageSummary) -> String {
    format!("{:.2} V over {}", soc.peak_volts, soc_days_text(soc))
}

/// "1.35 V on 2026-10-01 (highest over 30 days)".
fn soc_peak_when_text(soc: &SocVoltageSummary) -> String {
    format!(
        "{:.2} V on {} (highest over {})",
        soc.peak_volts,
        Date::of(soc.peak_at),
        soc_days_text(soc)
    )
}

/// The last-day clause of a peak that is back within the limit.
fn soc_recent_text(soc: &SocVoltageSummary) -> String {
    match soc.recent_peak_volts {
        Some(r) if r.is_finite() => format!(
            "the last {} h stayed at or below {SOC_LIMIT_V:.2} V (peak {r:.2} V)",
            super::inputs::SOC_RECENT_HOURS
        ),
        _ => format!(
            "no sample in the last {} h",
            super::inputs::SOC_RECENT_HOURS
        ),
    }
}

/// D2 note: the measured SoC voltage peak (BC-591), or that none is recorded yet. Item 530 (review
/// 530-correctness-1): with readings that could not be read (`unread`), the peak is that of the readings read, which
/// the note says; no "below" or "at the limit" is said then, since a reading not read may be above it.
fn soc_note(soc: Option<&SocVoltageSummary>, unread: Option<&NotRead>) -> String {
    let Some(soc) = soc_usable(soc) else {
        return match unread {
            Some(n) => format!(
                "The SoC voltage readings of {} could not be read (Ryzen Master SDK), so its peak is not known.",
                duration(n.seconds)
            ),
            None => "SoC voltage not recorded yet (Ryzen Master SDK).".to_owned(),
        };
    };
    let peak = soc_peak_text(soc);
    // A peak above the limit stays above it; the readings not read may only hold a higher one.
    let higher = unread.map_or_else(String::new, |n| {
        format!(
            " The SoC voltage readings of {} could not be read, so the peak may be higher.",
            duration(n.seconds)
        )
    });
    match (soc_status(soc), unread) {
        (SocStatus::Above, _) => format!(
            "SoC voltage peak {peak}, above the {SOC_LIMIT_V:.2} V limit (see the SoC voltage item).{higher}"
        ),
        (SocStatus::Back, _) => format!(
            "SoC voltage peak {}, above the {SOC_LIMIT_V:.2} V limit; {}.{higher}",
            soc_peak_when_text(soc),
            soc_recent_text(soc)
        ),
        (SocStatus::AtLimit | SocStatus::Within, Some(n)) => format!(
            "SoC voltage peak {peak} in the readings Perfy read, but the readings of {} could not be read, so whether \
             it stayed within the {SOC_LIMIT_V:.2} V limit is not known (see the SoC voltage item).",
            duration(n.seconds)
        ),
        (SocStatus::AtLimit, None) => {
            format!("SoC voltage peak {peak}, at the {SOC_LIMIT_V:.2} V limit.")
        }
        (SocStatus::Within, None) => {
            format!("SoC voltage peak {peak}, below the {SOC_LIMIT_V:.2} V limit.")
        }
    }
}

/// Review 530-correctness-1 (BC-977, BC-3443): the SoC voltage item when readings of the window could not be read
/// (`n`) and those read (`soc`, `None` without a usable one) show no sustained excess: whether the voltage stayed above
/// the limit for [`SOC_SUSTAINED_SECONDS`] s in a row in [`SOC_SUSTAINED_MINUTES`] separate minutes is not known, so
/// the item concludes nothing (never "a brief reading", nor no item as within the limit) and names the readings not
/// read.
fn soc_not_known(soc: Option<&SocVoltageSummary>, n: &NotRead) -> Item {
    let mut item = Item::new(
        RuleId::D2,
        Check::SocVoltage,
        State::InsufficientEvidence,
        "",
    );
    item.severity = Severity::Info;
    item.missing.push(n.missing());
    item.evidence.push(Evidence::fact(
        "AMD's SoC voltage guidance for AM5",
        "at most 1.30 V; AMD's statement of April 2023 and the AGESA 1.0.0.7b BIOS updates that enforce it \
         (secondary sources, unverified)",
    ));
    let unread = duration(n.seconds);
    let Some(soc) = soc else {
        item.summary = format!(
            "The SoC voltage readings of {unread} could not be read (Ryzen Master SDK), so whether it stayed within \
             the {SOC_LIMIT_V:.2} V limit of AMD's AM5 guidance is not known."
        );
        return item;
    };
    item.evidence.push(Evidence::telemetry(
        "cpu.voltage.soc",
        format!(
            "peak {:.2} V on {} (source rmsdk) in the readings read; {} s sampled, {} to {}; {unread} of readings \
             could not be read",
            soc.peak_volts,
            utc_text(soc.peak_at),
            soc.seconds,
            utc_text(soc.from),
            utc_text(soc.to)
        ),
    ));
    item.summary = if volts_above_limit(soc.peak_volts) {
        let runs = if soc.sustained_minutes == 0 {
            format!(
                "never for {SOC_SUSTAINED_SECONDS} s or more in a row in the readings Perfy read"
            )
        } else {
            format!(
                "for {SOC_SUSTAINED_SECONDS} s or more in a row in only {} of the readings Perfy read",
                plural(
                    usize::try_from(soc.sustained_minutes).unwrap_or(usize::MAX),
                    "minute",
                    "separate minutes"
                )
            )
        };
        format!(
            "The SoC voltage read {}, above the {SOC_LIMIT_V:.2} V limit, {runs}, but the readings of {unread} could \
             not be read, so whether it stayed above the limit that long in {SOC_SUSTAINED_MINUTES} separate minutes \
             is not known.",
            soc_peak_when_text(soc)
        )
    } else {
        format!(
            "The SoC voltage peaked at {} in the readings Perfy read, within the {SOC_LIMIT_V:.2} V limit, but the \
             readings of {unread} could not be read, so whether it went above the limit is not known.",
            soc_peak_when_text(soc)
        )
    };
    item
}

/// The D2 SoC voltage item: a Warning alert while the stored peak exceeds [`SOC_LIMIT_V`] and the last day does
/// not show it back within the limit, information when it is back (BC-590). `None` at or below the limit or
/// without data. Review 530-correctness-1: `unread`, the SoC voltage readings of the window that could not be read
/// (`Telemetry::not_read`). The readings read decide the alert they show (a sustained excess) and "back within the
/// limit" (the collector passes no recent peak when a block of the last day did not read); otherwise the item is
/// insufficient evidence ([`soc_not_known`]), also when the readings read are within the limit or none is usable.
pub fn soc_alert(
    inv: Inv<'_>,
    soc: Option<&SocVoltageSummary>,
    unread: Option<&NotRead>,
) -> Option<Item> {
    // 250 (DEC-209): AMD's 1.30 V guidance is for AM5 processors only.
    if !is_am5(inv) {
        return None;
    }
    let Some(soc) = soc_usable(soc) else {
        return unread.map(|n| soc_not_known(None, n));
    };
    let status = soc_status(soc);
    let sustained = soc.sustained_minutes >= SOC_SUSTAINED_MINUTES;
    let (state, severity) = match (status, unread) {
        (SocStatus::Above, _) if sustained => (State::Alert, Severity::Warning),
        (SocStatus::Back, _) => (State::Ok, Severity::Info),
        // Review 530-correctness-1: readings not read may hold the sustained excess the others do not show.
        (SocStatus::Above | SocStatus::Within | SocStatus::AtLimit, Some(n)) => {
            return Some(soc_not_known(Some(soc), n));
        }
        // DEC-209: a single sample above, or runs shorter than the sustained excess, is information.
        (SocStatus::Above, None) => (State::Ok, Severity::Info),
        (SocStatus::Within | SocStatus::AtLimit, None) => return None,
    };
    let mut item = Item::new(RuleId::D2, Check::SocVoltage, state, "");
    item.severity = severity;
    // Review 530-correctness-1: what the readings read show stands; those not read are named.
    if let Some(n) = unread {
        item.missing.push(n.missing());
        item.notes.push(format!(
            "The SoC voltage readings of {} could not be read: the peak and the minutes above the limit are those of \
             the other readings.",
            duration(n.seconds)
        ));
    }
    item.confidence = Some(if sustained {
        ConfidenceClass::High
    } else {
        ConfidenceClass::Medium
    });
    item.why = Some(if status == SocStatus::Back {
        // 382/T1-28: the reason of "Nothing to do" is the last day, not the earlier excess.
        format!(
            "the SoC voltage is read from the processor through the Ryzen Master SDK, and every reading of the last \
             {} h is within the limit",
            super::inputs::SOC_RECENT_HOURS
        )
    } else if sustained {
        "the SoC voltage is read from the processor through the Ryzen Master SDK, and it stayed above the limit"
            .to_owned()
    } else {
        "the SoC voltage is read from the processor through the Ryzen Master SDK, but a brief reading above the \
         limit can be a sensor spike"
            .to_owned()
    });
    item.evidence.push(Evidence::fact(
        "AMD's SoC voltage guidance for AM5",
        "at most 1.30 V; AMD's statement of April 2023 and the AGESA 1.0.0.7b BIOS updates that enforce it \
         (secondary sources, unverified)",
    ));
    item.evidence.push(Evidence::derived(
        "sustained excess",
        format!(
            "{} with {SOC_SUSTAINED_SECONDS} s or more in a row above 1.30 V plus the 1 mV resolution; the Warning \
             needs {SOC_SUSTAINED_MINUTES}",
            plural(
                usize::try_from(soc.sustained_minutes).unwrap_or(usize::MAX),
                "separate minute",
                "separate minutes"
            )
        ),
    ));
    item.evidence.push(Evidence::telemetry(
        "cpu.voltage.soc",
        format!(
            "peak {:.2} V on {} (source rmsdk); {} s sampled, {} to {}",
            soc.peak_volts,
            utc_text(soc.peak_at),
            soc.seconds,
            utc_text(soc.from),
            utc_text(soc.to)
        ),
    ));
    if status == SocStatus::Back {
        item.summary = format!(
            "The SoC voltage peaked at {}, above the {SOC_LIMIT_V:.2} V limit; {}. Nothing to do.",
            soc_peak_when_text(soc),
            soc_recent_text(soc)
        );
        return Some(item);
    }
    if !sustained {
        // 382/T1-27: the rule is 10 s in a row, in that many separate minutes; not 10 s in total.
        let runs = if soc.sustained_minutes == 0 {
            format!("but never for {SOC_SUSTAINED_SECONDS} s or more in a row")
        } else {
            format!(
                "but for {SOC_SUSTAINED_SECONDS} s or more in a row in only {}",
                plural(
                    usize::try_from(soc.sustained_minutes).unwrap_or(usize::MAX),
                    "minute",
                    "separate minutes"
                )
            )
        };
        item.summary = format!(
            "The SoC voltage read {}, above the {SOC_LIMIT_V:.2} V limit, {runs}: a brief reading. Perfy warns when \
             it stays above the limit that long in {SOC_SUSTAINED_MINUTES} separate minutes.",
            soc_peak_when_text(soc)
        );
        return Some(item);
    }
    // 382/T1-25: why the limit matters, after the measurement.
    item.summary = format!(
        "The SoC voltage peaked at {}, above the {SOC_LIMIT_V:.2} V limit of AMD's AM5 guidance, and stayed above it \
         for {SOC_SUSTAINED_SECONDS} s or more in a row in {}: AMD set this limit in 2023 after processors were \
         damaged at higher SoC voltages.",
        soc_peak_when_text(soc),
        plural(
            usize::try_from(soc.sustained_minutes).unwrap_or(usize::MAX),
            "separate minute",
            "separate minutes"
        )
    );
    // DEC-209: the BIOS update first (its AGESA caps the SoC voltage), a manual change only after it. 382/T1-26: the
    // update only when BIOS update advises one.
    item.actions = vec![
        "If BIOS update advises an update, do it first: AM5 BIOS releases since AGESA 1.0.0.7b keep the SoC voltage \
         at or below 1.30 V with a memory profile."
            .to_owned(),
        "If it still stays above 1.30 V, after the update when there was one, lower the SoC voltage in the BIOS, or \
         set the memory to JEDEC or the CPU's official speed."
            .to_owned(),
    ];
    Some(item)
}

/// 250 (DEC-209): whether the processor may be an AM5 part: the CPU facts row's socket when the table has it, else not
/// known to be another platform (an Intel processor, or AMD with DDR4). The SoC voltage comes from the Ryzen Master
/// SDK, so an unknown processor is AMD; it is left out only when the inventory shows another platform.
fn is_am5(inv: Inv<'_>) -> bool {
    match cpu_row(inv) {
        Some(m) => m.spec.socket == cpus::Socket::Am5,
        None => !matches!(
            memory_profile(inv),
            Some(MemoryProfile::Xmp | MemoryProfile::XmpOrDocp)
        ),
    }
}

// --- D3 Resizable BAR -------------------------------------------------------------------------------------

/// The name Windows gives graphics adapter `i` (`gpu.<i>.name`), when written.
fn gpu_name<'a>(inv: Inv<'a>, i: &str) -> Option<&'a str> {
    inv.get(&format!("gpu.{i}.name"))
        .map(str::trim)
        .filter(|n| !n.is_empty())
}

/// Graphics adapter `i` as the texts name it (382/T1-31, 382/T1-32): its name, else "GPU <i>" with its PCI id.
fn gpu_label(inv: Inv<'_>, i: &str) -> String {
    match (gpu_name(inv, i), inv.get(&format!("gpu.{i}.device"))) {
        (Some(n), _) => n.to_owned(),
        (None, Some(d)) => format!("GPU {i} ({d})"),
        (None, None) => format!("GPU {i}"),
    }
}

/// A BAR or memory size: MiB below 1 GiB (`256 MiB`), else GiB with one decimal (`16.0 GiB`).
fn size_text(b: u64) -> String {
    if b < GIB {
        format!("{} MiB", b / MIB)
    } else {
        gib_text(b)
    }
}

/// The D3 sentence on BitLocker in the MBR2GPT step (382/T1-10): MBR2GPT converts a disk with BitLocker only while
/// protection is suspended, and BitLocker's protectors are made again after the switch to UEFI (Microsoft's MBR2GPT
/// documentation). Definite when `bitlocker.c` reads on, conditional when it is not read, none when it reads off.
fn mbr2gpt_bitlocker(inv: Inv<'_>) -> String {
    const STEPS: &str = "keep its recovery key at hand and suspend BitLocker before the conversion; after the switch \
                         to UEFI, delete its protectors and add them again to turn it back on (Microsoft's MBR2GPT \
                         documentation).";
    match inv.get("bitlocker.c").map(str::trim) {
        Some("on") => format!(" BitLocker protects the system drive: {STEPS}"),
        None | Some(BITLOCKER_NOT_KNOWN) => {
            format!(" If BitLocker protects the system drive, {STEPS}")
        }
        Some(_) => String::new(),
    }
}

/// Item 460: the inventory value of a volume whose BitLocker state the agent could not read (the collector's
/// `agent_hub::bitlocker_state`): the steps read it as not known, as a missing value, never as off.
const BITLOCKER_NOT_KNOWN: &str = "not known";

pub fn d3(inv: Inv<'_>, changes: &[ChangeEvent]) -> Item {
    let mut g = Gather::new(inv);
    let mut item = Item::new(RuleId::D3, Check::DayZero, State::InsufficientEvidence, "");
    let gpus = inv.indices("gpu");
    if gpus.is_empty() {
        g.missing.push("inventory gpu.<i>.bar_max".to_owned());
        g.missing.push("inventory gpu.<i>.resizable_bar".to_owned());
        item.summary = "No GPU is in the inventory.".to_owned();
        return g.finish(item);
    }
    let explicit = gpus
        .iter()
        .any(|i| inv.get(&format!("gpu.{i}.kind")).is_some());
    let vram = |i: &str| inv.get(&format!("gpu.{i}.vram")).and_then(value::bytes);
    let candidates: Vec<&String> = if explicit {
        gpus.iter()
            .filter(|i| inv.get(&format!("gpu.{i}.kind")) == Some("discrete"))
            .collect()
    } else {
        if gpus.iter().all(|i| vram(i).is_none()) {
            g.missing
                .push("inventory gpu.<i>.vram or gpu.<i>.kind".to_owned());
            item.summary = "The discrete GPU cannot be identified.".to_owned();
            return g.finish(item);
        }
        let best = gpus
            .iter()
            .filter_map(|i| vram(i).map(|v| (v, i)))
            .max_by(|a, b| a.0.cmp(&b.0).then_with(|| b.1.cmp(a.1)));
        best.filter(|(v, _)| *v >= DISCRETE_VRAM_MIN)
            .map(|(_, i)| i)
            .into_iter()
            .collect()
    };
    for i in &gpus {
        if !candidates.contains(&i) {
            // 382/T1-32: the adapter by its name; its index and PCI id stay in the evidence.
            g.note(&format!("gpu.{i}.device"));
            item.notes.push(format!(
                "The graphics adapter {} is not evaluated: {}.",
                gpu_label(inv, i),
                match (explicit, inv.get(&format!("gpu.{i}.kind"))) {
                    (true, Some("integrated")) => "Windows reports it as integrated graphics",
                    (true, _) => "Windows does not report it as a discrete card",
                    (false, _) =>
                        "it has less dedicated graphics memory, as integrated graphics do",
                }
            ));
        }
    }
    if candidates.is_empty() {
        for i in &gpus {
            g.note(&format!("gpu.{i}.vram"));
            g.note(&format!("gpu.{i}.kind"));
        }
        item.state = State::NotApplicable;
        item.confidence = Some(confidence_of(!explicit));
        item.why = Some(
            if explicit {
                "Windows reports the kind of each graphics adapter"
            } else {
                "the adapters are told apart by their memory size: Windows does not say which adapter is discrete"
            }
            .to_owned(),
        );
        item.summary = "No discrete GPU is in the inventory.".to_owned();
        return g.finish(item);
    }
    let mut off = Vec::new();
    let mut unknown = Vec::new();
    // N4-DSR-D-02: each change time is paired once for every GPU, not once per GPU.
    let own_changes =
        super::devices::Family::new("gpu", inv.0, changes).changes_by_device("resizable_bar");
    for i in &candidates {
        g.note(&format!("gpu.{i}.name"));
        g.note(&format!("gpu.{i}.device"));
        g.note(&format!("gpu.{i}.kind"));
        g.note(&format!("gpu.{i}.vram"));
        let rb_key = format!("gpu.{i}.resizable_bar");
        let rb = g.note(&rb_key);
        let bar = g.note(&format!("gpu.{i}.bar_max")).and_then(value::bytes);
        // The latest change of this GPU's own state (#85): at whatever index it sat then, and never the change that
        // another adapter's removal wrote at this index (BC-48: by time, whatever the input order).
        if let Some(c) = own_changes
            .get(i.as_str())
            .into_iter()
            .flatten()
            .copied()
            .max_by(|a, b| {
                a.at.cmp(&b.at)
                    .then_with(|| b.key.cmp(&a.key))
                    .then_with(|| b.old.cmp(&a.old))
                    .then_with(|| b.new.cmp(&a.new))
            })
        {
            g.evidence.push(Evidence {
                source: Source::Change {
                    key: c.key.clone(),
                    at: c.at,
                },
                value: format!(
                    "{} -> {}",
                    c.old.as_deref().unwrap_or("(absent)"),
                    c.new.as_deref().unwrap_or("(absent)")
                ),
            });
        }
        match (rb, bar) {
            (Some("on"), _) => {}
            (Some("off"), _) => off.push((*i).clone()),
            (_, Some(b)) if b == LEGACY_BAR => off.push((*i).clone()),
            _ => unknown.push(format!(
                "inventory {rb_key} (known on or off) or gpu.{i}.bar_max"
            )),
        }
    }
    item.confidence = Some(confidence_of(!explicit));
    item.why = Some(
        if explicit {
            "the BAR size is read from the card's resources, and Windows reports which adapter is discrete"
        } else {
            "the BAR size is read from the card's resources, but the discrete GPU is told apart by its memory size"
        }
        .to_owned(),
    );
    if !off.is_empty() {
        item.state = State::Advised;
        // PG-10: "Smart Access Memory" only with an AMD processor and, for each GPU named, an AMD card.
        let amd_cards = off.iter().all(|i| {
            inv.get(&format!("gpu.{i}.device"))
                .and_then(GpuVendor::of_device)
                == Some(GpuVendor::Amd)
        });
        let name = if cpu_vendor(inv) == Some(CpuVendor::Amd) && amd_cards {
            "Resizable BAR (Smart Access Memory)"
        } else {
            "Resizable BAR"
        };
        // 382/T1-31: the cards by their names, and what the BAR means in measured sizes when one card is named.
        let cards: Vec<String> = off
            .iter()
            .map(|i| match gpu_name(inv, i) {
                Some(n) => format!("the {n}"),
                None => gpu_label(inv, i),
            })
            .collect();
        let size = |key: String| inv.get(&key).and_then(value::bytes);
        item.summary = match (off.as_slice(), cards.as_slice()) {
            ([i], [card]) => match (
                size(format!("gpu.{i}.bar_max")),
                size(format!("gpu.{i}.vram")),
            ) {
                (Some(bar), Some(vram)) if bar < vram => format!(
                    "{name} is off on {card}: the processor reaches only {} of its {} of graphics memory at a time, \
                     through a window called the BAR.",
                    size_text(bar),
                    size_text(vram)
                ),
                _ => format!(
                    "{name} is off on {card}: the processor reaches its graphics memory only through a window called \
                     the BAR, smaller than that memory."
                ),
            },
            _ => format!(
                "{name} is off on {}: the processor reaches their graphics memory only through a window called the \
                 BAR, smaller than that memory.",
                super::devices::and_list(&cards)
            ),
        };
        g.note("bitlocker.c");
        // REL-F13 (BC-3137): Intel's Arc cards (a discrete GPU of PCI vendor 8086) need Resizable BAR on, so with one
        // of them D3 gives no step that turns it off again (the BIOS setting is one for every card).
        let arc = candidates.iter().any(|i| {
            inv.get(&format!("gpu.{i}.device"))
                .and_then(GpuVendor::of_device)
                == Some(GpuVendor::Intel)
        });
        item.actions = Vec::new();
        // 249 (AR-07): a laptop's firmware rarely has a Re-Size BAR setting.
        if is_laptop(inv) {
            note_laptop(&mut g, inv);
            item.actions
                .push(laptop_setting_step("a Re-Size BAR setting"));
            item.confidence = Some(ConfidenceClass::Medium);
            item.why = Some(
                "the BAR size is read from the card's resources; whether this laptop's firmware offers the setting \
                 is not known"
                    .to_owned(),
            );
        }
        // 249 (AR-06, AR-09): the card's support and the boot mode are preconditions Perfy does not read; the steps
        // check them first, warn what a legacy installation does, and say how to go back.
        item.actions.extend([
            "Check that the graphics card supports Resizable BAR (its maker's specification; most cards since 2020 \
             do, older ones often not, and some need a card firmware update): Windows does not report it, so Perfy \
             cannot tell."
                .to_owned(),
            format!(
                "Check that Windows starts in UEFI mode: System Information (msinfo32) must show BIOS Mode UEFI. \
                 Re-Size BAR needs CSM (legacy boot support) off, and a Windows installed in Legacy mode on an MBR \
                 disk no longer starts once CSM is off: convert the system disk first with MBR2GPT (mbr2gpt \
                 /validate /allowFullOS, then mbr2gpt /convert /allowFullOS in an administrator prompt, after a \
                 backup).{}",
                mbr2gpt_bitlocker(inv)
            ),
            "Enable Re-Size BAR (with Above 4G Decoding, CSM off) in the BIOS, after the BIOS update (see BIOS \
             update) when it is advised."
                .to_owned(),
            if arc {
                // Intel support 000091128 (Intel Arc Graphics, Desktop Quick Start Guide, reviewed 2025-12-02) and
                // 000092416 (reviewed 2024-12-03), read 2026-11-22: "Resizable BAR must be enabled for optimal
                // performance in all applications" with Arc A-Series and B-Series graphics.
                "Perfy checks the BAR size after the reboot. Leave Re-Size BAR on: Intel states that it must be on \
                 for optimal performance in all applications with its Arc graphics cards."
                    .to_owned()
            } else {
                "Perfy checks the BAR size after the reboot. If a game runs worse with it, turn Re-Size BAR off again \
                 in the BIOS."
                    .to_owned()
            },
        ]);
        item.evidence.push(Evidence::derived(
            "preconditions not read",
            "the card's Resizable BAR support and the boot mode (UEFI or Legacy) are not reported to Perfy",
        ));
        item.confidence = Some(ConfidenceClass::Medium);
        if item.why.as_deref().is_some_and(|w| !w.contains("laptop")) {
            item.why = Some(format!(
                "{}; whether the card supports it and Windows starts in UEFI mode is not read",
                item.why.as_deref().unwrap_or_default()
            ));
        }
        item.notes.push(
            "No ceiling is given: the gain depends on the game; Compare shows the measured before and after."
                .to_owned(),
        );
    } else if unknown.is_empty() {
        item.state = State::Ok;
        item.summary =
            "Resizable BAR is on: the BAR of the discrete GPU maps its whole VRAM.".to_owned();
    } else {
        g.missing.extend(unknown);
        item.summary = "The Resizable BAR state of the discrete GPU is not known.".to_owned();
    }
    if !explicit {
        item.notes.push(format!(
            "The discrete GPU is inferred as the adapter with the most dedicated VRAM (at least {} GiB): Windows \
             did not say which adapter is the discrete one.",
            DISCRETE_VRAM_MIN / GIB
        ));
    }
    g.finish(item)
}

// --- D4 commit pressure -----------------------------------------------------------------------------------

/// D4 (DEC-205): advice needs high commit on this many UTC days with [`COMMIT_HIGH_MIN_SECONDS`] each [P] ...
pub const D4_RECURRENCE_DAYS: usize = 3;
/// ... or one episode of high commit this long [P].
pub const D4_EPISODE_MIN_SECONDS: u64 = 30;
/// D4 with a page file Windows manages: advice needs commit at [`FLAT_AT_LIMIT_RATIO`] of an unchanged limit for this
/// many consecutive seconds [P] (Windows did not, or could not, enlarge the page file).
pub const FLAT_AT_LIMIT_SECONDS: u64 = 10;
/// "The RAM itself also ran short": available memory below 10 % of the RAM for this many seconds [P] ...
pub const RAM_SHORT_SECONDS: u64 = 60;
/// ... on this many UTC days [P].
pub const RAM_SHORT_DAYS: usize = 2;
/// D4's model step: local AI on this share of the labelled high seconds or more [P].
pub const D4_AI_LABEL_SHARE: f64 = 0.5;
/// The way to Windows' page file dialog, as D4's steps name it (item 373).
const PAGEFILE_DIALOG_PATH: &str =
    "Win+R, SystemPropertiesPerformance, Advanced, Virtual memory, Change";

/// D4's page file dialog for a custom size on drive `letter` (item 373; 382/T1-37: the optional step names it too;
/// D-10: the SSD the page file moves to).
fn pagefile_dialog(letter: &str) -> String {
    format!(
        "{PAGEFILE_DIALOG_PATH}: clear Automatically manage paging file size for all drives, select {letter}, Custom \
         size"
    )
}

/// A 7,200-rpm hard disk's rate for transfers of 4 KB, the size of one page (Microsoft's page file guidance, "How to
/// determine the appropriate page file size for 64-bit versions of Windows", 2026-02-12; D-10).
const HDD_PAGING_RATE: &str = "about 800 KB per second";

/// D-10: the drive letters ("D:") of `pagefile.files` (`C:\pagefile.sys; D:\pagefile.sys`), in the order listed,
/// each once.
fn pagefile_letters(inv: Inv<'_>) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for entry in inv.get("pagefile.files").unwrap_or_default().split(';') {
        let mut chars = entry.trim().chars();
        if let (Some(l), Some(':')) = (chars.next(), chars.next())
            && l.is_ascii_alphabetic()
        {
            let letter = format!("{}:", l.to_ascii_uppercase());
            if !out.contains(&letter) {
                out.push(letter);
            }
        }
    }
    out
}

/// D-10: the index of the disk whose `disk.<i>.volumes` lists drive `letter` ("D:").
fn disk_of_letter(inv: Inv<'_>, letter: &str) -> Option<String> {
    inv.indices("disk").into_iter().find(|i| {
        inv.get(&format!("disk.{i}.volumes"))
            .is_some_and(|v| v.split_whitespace().any(|l| l.eq_ignore_ascii_case(letter)))
    })
}

/// D-10: the page file's drives on a disk the inventory classes as a hard disk (`disk.<i>.class` `hdd`), with the
/// disk's index; a drive whose disk or class is not known is left out.
fn pagefile_on_hdd(inv: Inv<'_>) -> Vec<(String, String)> {
    pagefile_letters(inv)
        .into_iter()
        .filter_map(|l| {
            let i = disk_of_letter(inv, &l)?;
            (inv.get(&format!("disk.{i}.class")) == Some("hdd")).then_some((l, i))
        })
        .collect()
}

/// D-10: the page file's drives on a hard disk, as the texts name them: "D:, a hard disk" or "D: and E:, on a hard
/// disk" ("on hard disks" for several disks).
fn hdd_drives_text(hdd: &[(String, String)]) -> String {
    let letters: Vec<String> = hdd.iter().map(|(l, _)| l.clone()).collect();
    match letters.as_slice() {
        [one] => format!("{one}, a hard disk"),
        _ => format!("{}, on {}", and_list(&letters), hard_disks(hdd)),
    }
}

/// D-10: "a hard disk" when the drives `hdd` lie on one disk, else "hard disks".
fn hard_disks(hdd: &[(String, String)]) -> &'static str {
    let mut disks: Vec<&str> = hdd.iter().map(|(_, i)| i.as_str()).collect();
    disks.sort_unstable();
    disks.dedup();
    if disks.len() == 1 {
        "a hard disk"
    } else {
        "hard disks"
    }
}

/// D-10: why a page file on a hard disk is slow while the RAM is short: "The page file is on D:, a hard disk: ..." or
/// "The page files on D: and E: are on a hard disk: ...".
fn hdd_paging_note(hdd: &[(String, String)]) -> String {
    let subject = match hdd {
        [_] => format!("The page file is on {}", hdd_drives_text(hdd)),
        _ => {
            let letters: Vec<String> = hdd.iter().map(|(l, _)| l.clone()).collect();
            format!(
                "The page files on {} are on {}",
                and_list(&letters),
                hard_disks(hdd)
            )
        }
    };
    format!(
        "{subject}: while the RAM is short, Windows moves memory to the page file and reads it back 4 KB at a time \
         when a program needs it, and a 7,200-rpm hard disk handles {HDD_PAGING_RATE} of such transfers (Microsoft's \
         page file guidance), so programs wait for the disk."
    )
}

/// D-10: the step that moves the page file from the hard disk's drives `hdd` to the SSD's drive `to`. After the size
/// step (`after_size`), that step has already given `to` a page file, so this one turns off the others; otherwise
/// it carries their sizes, or, for a page file Windows manages (`system_managed`, REL-F01: no size step when no size
/// up to the RAM clears the pressure), gives `to` a page file Windows manages.
fn move_pagefile_step(
    hdd: &[(String, String)],
    to: &str,
    after_size: bool,
    system_managed: bool,
) -> String {
    let letters: Vec<String> = hdd.iter().map(|(l, _)| l.clone()).collect();
    let what = if hdd.len() == 1 {
        "the page file"
    } else {
        "the page files"
    };
    let off: Vec<String> = letters
        .iter()
        .map(|l| format!("select {l}, No paging file, Set"))
        .collect();
    let off = off.join("; ");
    if after_size {
        format!(
            "Move {what} from {}, to {to}, an SSD: once the step above has given {to} a page file, in the same \
             dialog ({PAGEFILE_DIALOG_PATH}) {off}, then OK, and restart. Free, and reversible in the same dialog.",
            hdd_drives_text(hdd)
        )
    } else if system_managed {
        format!(
            "Move {what} from {}, to {to}, an SSD: in the page file dialog ({PAGEFILE_DIALOG_PATH}) select {to}, \
             System managed size, Set; {off}; then OK, and restart. Free, and reversible in the same dialog.",
            hdd_drives_text(hdd)
        )
    } else {
        let sizes = match letters.as_slice() {
            [one] => format!("that {one} has now"),
            _ => format!("of {} added up", and_list(&letters)),
        };
        format!(
            "Move {what} from {}, to {to}, an SSD: in the page file dialog ({PAGEFILE_DIALOG_PATH}) select {to}, \
             Custom size, enter the initial and maximum sizes {sizes}, Set; {off}; then OK, and restart. Free, and \
             reversible in the same dialog.",
            hdd_drives_text(hdd)
        )
    }
}

/// D-10: a drive on an SSD (`disk.<i>.class` `ssd` or `nvme`) to move the page file to, with the disk's index: the
/// first letter of the Windows disk (`disk.<i>.system`) when it is an SSD, else of the first SSD with a letter; never
/// one of the hard disk's letters `away`.
fn ssd_drive(inv: Inv<'_>, away: &[(String, String)]) -> Option<(String, String)> {
    let mut ssds: Vec<String> = inv
        .indices("disk")
        .into_iter()
        .filter(|i| matches!(inv.get(&format!("disk.{i}.class")), Some("ssd" | "nvme")))
        .collect();
    ssds.sort_by_key(|i| inv.get(&format!("disk.{i}.system")) != Some("yes"));
    ssds.into_iter().find_map(|i| {
        let letter = inv
            .get(&format!("disk.{i}.volumes"))?
            .split_whitespace()
            .find(|l| !away.iter().any(|(a, _)| a.eq_ignore_ascii_case(l)))?
            .to_ascii_uppercase();
        Some((letter, i))
    })
}

/// D4's missing input while it concludes on pressure (245).
const EXHAUSTION_NOT_READ: &str = "System log: Resource-Exhaustion-Detector events (a program refused memory) are not \
     read, so whether anything failed is not known";

/// The words of D4's size step after its subject ("Give the page file on C: a custom size: initial at least ..."):
/// [`d4_sizes_page_file`] finds the step by them (REL-F01).
const SIZE_STEP: &str = "a custom size: initial at least";
/// The start of D4's note when no page file up to the size of the RAM keeps the typical peak at or below
/// [`PAGEFILE_TARGET_RATIO`] of the limit (REL-F01).
const NO_SIZE_CLEARS: &str = "No page file up to the size of the RAM";
/// The start of D4's note when the custom page file already has the size D4 would advise (REL-F01).
const SIZE_ALREADY_SET: &str = "The custom page file already has an initial size of at least";
/// D4's note above the cap of DEC-142.
const UNUSUAL_PEAK: &str = "The peak is unusual: a page file sized for it would be larger than the RAM, so no size is advised.";

/// Whether D4's item gives its page file size step (REL-F01): X.commit chains only to that step.
pub fn d4_sizes_page_file(item: &Item) -> bool {
    item.rule == RuleId::D4
        && item.check == Check::DayZero
        && item.actions.iter().any(|a| a.contains(SIZE_STEP))
}

/// Whether D4's item found that no page file size clears its finding (REL-F01): above the cap of DEC-142, no size up
/// to the RAM reaching [`PAGEFILE_TARGET_RATIO`], or the custom page file already that large. X.commit then gives
/// no page file step of its own.
pub fn d4_no_page_file_size(item: &Item) -> bool {
    item.rule == RuleId::D4
        && item.check == Check::DayZero
        && item.notes.iter().any(|n| {
            n.starts_with(NO_SIZE_CLEARS) || n.starts_with(SIZE_ALREADY_SET) || n == UNUSUAL_PEAK
        })
}

/// BC-3135 (item 411): whether D4's item shows a step that frees memory (a WSL memory cap, unloading models): the
/// steps X.memory's RAM purchase waits for. Its page file steps free none.
pub fn d4_frees_memory(item: &Item) -> bool {
    item.rule == RuleId::D4
        && item.check == Check::DayZero
        && item.state == State::Advised
        && item
            .actions
            .iter()
            .any(|a| a.contains(WSL_CAP_STEP) || a.contains(UNLOAD_STEP))
}

/// D4's WSL memory cap step and its model step, as [`d4_frees_memory`] finds them.
const WSL_CAP_STEP: &str = "To cap it, create that file";
const UNLOAD_STEP: &str = "unload the models you are not using";

/// BC-3135 (item 411): what the step of an advised D2 item does, for the items that chain to it (AI.membw).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum D2Step {
    /// It enables a memory profile.
    Profile,
    /// It sets a memory speed by hand (the processor's official speed with two modules on a channel, the slower
    /// kit's rated speed with two kits, or the kit's rated speed for an EXPO-only kit on Intel, item 450).
    Speed,
    /// The stability watch logged errors: it sets a speed below the one that logged them, or keeps JEDEC.
    AfterWatch,
}

/// The step of D2's item as [`D2Step`] (the first step after a laptop's); `None` when D2 is not advised or its step
/// is none of them.
pub fn d2_step(inv: Inv<'_>, item: &Item) -> Option<D2Step> {
    if item.rule != RuleId::D2 || item.check != Check::DayZero || item.state != State::Advised {
        return None;
    }
    let step = item.actions.get(usize::from(is_laptop(inv)))?;
    if step.starts_with(D2_AFTER_WATCH_ALERT) {
        Some(D2Step::AfterWatch)
    } else if step.starts_with("Set the memory speed") {
        Some(D2Step::Speed)
    } else if step.starts_with("Enable ") {
        Some(D2Step::Profile)
    } else {
        None
    }
}

/// D4's initial page file size in MiB (REL-F01): the size that keeps the typical peak `peak` at or below
/// [`PAGEFILE_TARGET_RATIO`] of the commit limit with `ram` bytes of RAM (peak / 0.85 − RAM), rounded up to whole
/// GiB, or to whole MiB where whole GiB would exceed the RAM, and at least [`PAGEFILE_MIN`] (at most the RAM). `Err`
/// with the cap, the RAM in whole MiB (at least 1 GiB), when the size needed exceeds it.
fn pagefile_initial_mib(peak: u64, ram: u64) -> Result<u64, u64> {
    let cap = (ram / MIB).max(1024);
    let needed = (peak as f64 / PAGEFILE_TARGET_RATIO - ram as f64).max(0.0);
    let whole_gib = ((needed / GIB as f64).ceil() as u64).saturating_mul(1024);
    let mib = if whole_gib <= cap {
        whole_gib
    } else {
        (needed / MIB as f64).ceil() as u64
    };
    if mib <= cap {
        Ok(mib.max((PAGEFILE_MIN / MIB).min(cap)))
    } else {
        Err(cap)
    }
}

/// A page file size in MiB as D4's texts give it in GiB: whole GiB as an integer ("29"), else with one decimal
/// ("61.3").
fn gib_of_mib(mib: u64) -> String {
    if mib.is_multiple_of(1024) {
        (mib / 1024).to_string()
    } else {
        format!("{:.1}", mib as f64 / 1024.0)
    }
}

/// D4's missing input when no label of the high-commit seconds is known (I3): the Inputs paragraph names why, a read
/// error of the labels or the days a block of them left out (item 575; review 575-correctness-1: "a read error"
/// named a cause the Inputs line did not show when days were left out). Review 611-tests-2: it no longer points to the
/// Inputs paragraph ("named in the inputs"), whose labels line is an optional line that the reply's cap of Inputs lines
/// cuts first; the days left out are D4's own evidence ([`d4_labels_left_out`]), and a read error's text is named only
/// in that optional line.
pub const D4_LABELS_MISSING: &str =
    "telemetry label.workload of the high-commit seconds (not read)";

/// D4's evidence line of the days whose workload labels were left out (items 575 and 559): "workload labels of the
/// high-commit seconds: 1 day left out (2026-10-05) because a block of its labels could not be read, so the workload
/// of that day's high-commit seconds is not known"; `None` without such a day.
fn d4_labels_left_out(m: &MemorySummary) -> Option<Evidence> {
    let days = &m.detail.labels_days_left_out;
    if days.is_empty() {
        return None;
    }
    let (whose, of) = if days.len() == 1 {
        ("its", "that day's")
    } else {
        ("their", "those days'")
    };
    Some(Evidence::telemetry(
        "label.workload",
        format!(
            "workload labels of the high-commit seconds: {} because a block of {whose} labels could not be read, so \
             the workload of {of} high-commit seconds is not known",
            super::words::days_left_out(days)
        ),
    ))
}

/// D4 commit pressure, its cause and its episodes first among the evidence (DEC-206), and Windows' own low virtual
/// memory warnings of the System log (G-01).
pub fn d4(inv: Inv<'_>, telemetry: &Telemetry) -> Item {
    let mut item = d4_item(inv, telemetry);
    if let Some(lines) = telemetry.memory.as_ref().and_then(d4_cause) {
        super::cause::put_first(&mut item.evidence, lines);
        // I3: the labels of the cause did not read.
        if telemetry
            .memory
            .as_ref()
            .is_some_and(|m| m.detail.labels_unread)
        {
            item.missing.push(D4_LABELS_MISSING.to_owned());
        }
        // Items 575 and 559 (BC-3494, BC-820): the days whose labels were left out, right after the cause they change,
        // so that the reply's cap of Inputs lines, which may cut the Inputs line that names them, does not hide them.
        if let Some(line) = telemetry.memory.as_ref().and_then(d4_labels_left_out) {
            let at = item.evidence.len().min(2);
            item.evidence.insert(at, line);
        }
    }
    // G-01 (REL-F10, item 409): what the System log says, as evidence and as a sentence of every concluded item that
    // does not already say it in its summary.
    if let Some(low) = d4_low_memory(telemetry) {
        item.evidence.push(Evidence {
            source: Source::SystemLog(low.tally.last.unwrap_or(low.to)),
            value: format!(
                "Resource-Exhaustion-Detector 2004: {}{} {}",
                if low.tally.exact { "" } else { "at least " },
                low.tally.count,
                super::date::days_text(low.from, low.to)
            ),
        });
        if item.state != State::InsufficientEvidence && !item.summary.contains(LOW_MEMORY_WORDS) {
            item.notes.push(format!("{}.", low.clause()));
        }
    }
    item
}

/// The words of D4's sentence about Windows' low virtual memory warnings ([`D4LowMemory::clause`]).
const LOW_MEMORY_WORDS: &str = "low virtual memory warning";

/// G-01 (item 409): the low virtual memory warnings of the System log over the window the collector passed
/// (`lookback::SYSTEM_LOG_DAYS`): Resource-Exhaustion-Detector 2004, "Windows successfully diagnosed a low virtual
/// memory condition", which Windows logs when "the system commit charge reaches a critical level" (Microsoft Learn,
/// archived, "Event ID 2004 — Resource Exhaustion Detector", 2010-02-02, read 2026-11-22). The same page calls it "a
/// normal condition" that needs no action, so D4 takes it as evidence that Windows ran short of virtual memory, never
/// as a trigger of its own.
struct D4LowMemory {
    tally: super::inputs::Tally,
    from: Timestamp,
    to: Timestamp,
}

impl D4LowMemory {
    /// "Windows logged a low virtual memory warning 3 times from 2026-10-23 to 2026-11-22, the last on 2026-11-20",
    /// "Windows logged no low virtual memory warning from ... to ..."; a log of one day names it once: "... 3 times on
    /// 2026-11-22".
    fn clause(&self) -> String {
        let span = super::date::days_text(self.from, self.to);
        match (self.tally.count, self.tally.last) {
            (0, _) | (_, None) => format!("Windows logged no {LOW_MEMORY_WORDS} {span}"),
            (n, Some(last)) => {
                let logged = format!(
                    "Windows logged a {LOW_MEMORY_WORDS} {}{} {span}",
                    if self.tally.exact { "" } else { "at least " },
                    times(n)
                );
                if super::date::one_day(self.from, self.to) {
                    logged
                } else {
                    format!("{logged}, the last on {}", super::date::Date::of(last))
                }
            }
        }
    }
}

/// Item 530: the commit charge and commit limit series of D4.
const D4_COMMIT_SERIES: [&str; 2] = ["mem.commit", "mem.commit.limit"];

/// Item 530: D4's entries of the commit charge and commit limit readings that could not be read.
fn d4_commit_not_read(telemetry: &Telemetry) -> Vec<&NotRead> {
    D4_COMMIT_SERIES
        .iter()
        .filter_map(|s| telemetry.not_read_of(&[s], None))
        .collect()
}

/// Review 530-tests-7: the series of `unread` named with their own time not read: "the commit charge (the memory
/// programs reserved) over 4.0 h", "the commit limit over 4.0 h", or both ("... over 4.0 h and of the commit limit
/// over 2.0 h"). Each series' time is the union of its own blocks; two series' times are not added, since their blocks
/// may cover the same seconds.
fn d4_unread_series(unread: &[&NotRead]) -> String {
    let parts: Vec<String> = unread
        .iter()
        .map(|n| {
            format!(
                "{} over {}",
                if n.metric == "mem.commit" {
                    D4_CHARGE
                } else {
                    "the commit limit"
                },
                duration(n.seconds)
            )
        })
        .collect();
    parts.join(" and of ")
}

/// Item 530 (BC-977): D4 when commit charge or commit limit readings of the window could not be read and those read do
/// not show the pressure and its recurrence: what the others would have shown is not known. The series not read are
/// named, each with its own time, and as missing inputs.
fn d4_not_read(mut g: Gather<'_>, mut item: Item, telemetry: &Telemetry) -> Item {
    let unread = d4_commit_not_read(telemetry);
    g.missing.extend(unread.iter().map(|n| n.missing()));
    item.state = State::InsufficientEvidence;
    item.severity = Severity::Info;
    item.confidence = None;
    item.why = None;
    item.actions.clear();
    item.notes.clear();
    item.summary = format!(
        "The readings of {} of the last {MEMORY_DAYS} days could not be read, so whether the charge stayed at 90 % of \
         the commit limit (the RAM plus the page file) or more, and how often, is not known.",
        d4_unread_series(&unread)
    );
    g.finish(item)
}

/// D4's low virtual memory warnings, or `None` while the System log is not read (or its window runs backwards).
fn d4_low_memory(telemetry: &Telemetry) -> Option<D4LowMemory> {
    let log = telemetry.system_log.as_ref().filter(|l| l.usable())?;
    let end = log.to.checked_add_micros(1).unwrap_or(log.to);
    Some(D4LowMemory {
        tally: log.tally(
            &[super::inputs::SystemEvent::LowVirtualMemory],
            log.from,
            end,
        ),
        from: log.from,
        to: log.to,
    })
}

fn d4_item(inv: Inv<'_>, telemetry: &Telemetry) -> Item {
    let mut g = Gather::new(inv);
    let mut item = Item::new(RuleId::D4, Check::DayZero, State::InsufficientEvidence, "");
    let Some(m) = telemetry.memory.as_ref() else {
        // Item 530 (BC-977): commit readings that could not be read are no memory telemetry that is not stored.
        if telemetry.not_read_of(&D4_COMMIT_SERIES, None).is_some() {
            return d4_not_read(g, item, telemetry);
        }
        g.missing
            .push("telemetry mem.commit, mem.commit.limit, mem.available, mem.total".to_owned());
        item.summary = "No memory telemetry is stored.".to_owned();
        return g.finish(item);
    };
    let ratio = m.commit_peak_bytes as f64 / m.commit_limit_at_peak_bytes.max(1) as f64;
    // DEC-142: the typical peak, the second-highest daily peak, not the single highest second.
    let basis = if m.peak_days > 1 {
        format!(
            "typical peak (second-highest of {} daily peaks)",
            m.peak_days
        )
    } else {
        "peak".to_owned()
    };
    g.evidence.push(Evidence::telemetry(
        "mem.commit",
        format!(
            "{basis} {} of a {} limit ({:.1} %); {} s at 90 % or more, {} to {}",
            gib_text(m.commit_peak_bytes),
            gib_text(m.commit_limit_at_peak_bytes),
            ratio * 100.0,
            m.commit_high_seconds,
            super::date::utc_text(m.from),
            super::date::utc_text(m.to)
        ),
    ));
    // Item 611 (review 611-robustness-1, BC-820): the seconds above a day's peak whose process rows did not read, next to
    // the peak they may lower; the Inputs line of the stress tools names them too, but the reply's cap of Inputs lines
    // cuts it first.
    if m.peak_seconds_unreadable > 0 {
        let n = m.peak_seconds_unreadable;
        g.evidence.push(Evidence::telemetry(
            "mem.commit",
            format!(
                "daily commit peaks: {n} of the days' highest {} left out because {} process rows could not be read \
                 to tell whether a stress tool ran, so the {} may be too low",
                if n == 1 { "second" } else { "seconds" },
                if n == 1 { "its" } else { "their" },
                if m.peak_days > 1 { "typical peak" } else { "peak" }
            ),
        ));
    }
    if let Some(s) = &m.stress {
        g.evidence.push(Evidence::telemetry(
            "mem.commit",
            format!(
                "seconds with a stress tool running are left out: commit reached {} while {} held {}; {} s at 90 % \
                 or more",
                gib_text(s.commit_bytes),
                s.tool.image,
                gib_text(s.tool.bytes),
                s.high_seconds
            ),
        ));
    }
    // Item 530 (BC-977): the series of D4 whose stored readings did not all read (a block that does not decode).
    let commit_not_read = telemetry.not_read_of(&D4_COMMIT_SERIES, None);
    let available_not_read = telemetry.not_read_of(&["mem.available"], None);
    let ram_not_read = telemetry.not_read_of(&["mem.total"], None);
    g.evidence.push(Evidence::telemetry(
        "mem.available",
        match m.available_min_bytes {
            // Review 530-tests-3: the RAM is that of an older reading when the newest could not be read.
            Some(a) if ram_not_read.is_some() => format!(
                "minimum {}; the newest reading of the RAM could not be read, so its share of the RAM is not known{}",
                gib_text(a),
                available_not_read.map_or_else(String::new, |n| format!(
                    "; {} of readings could not be read",
                    duration(n.seconds)
                ))
            ),
            Some(a) => format!(
                "minimum {} of {} RAM; {} s below 10 % of RAM{}",
                gib_text(a),
                gib_text(m.ram_bytes),
                m.physical_pressure_seconds,
                available_not_read.map_or_else(String::new, |n| format!(
                    "; {} of readings could not be read",
                    duration(n.seconds)
                ))
            ),
            None => "no usable sample: whether the RAM itself ran short is not known".to_owned(),
        },
    ));
    if let Some(p) = m.pagefile_usage_peak {
        g.evidence.push(Evidence::telemetry(
            "mem.pagefile.usage",
            format!("peak {:.1} %", p * 100.0),
        ));
    }
    // Item 530 (BC-977): commit or limit readings of the window that could not be read are left out, and they may have
    // been at 90 % of the limit or more: the typical peak, the high seconds, the days and episodes of the recurrence and
    // the run at an unchanged limit are lower bounds. They can show the pressure and its recurrence, never their
    // absence, so D4 concludes only the advised item, and from two daily peaks or more, as with a day not checked
    // (N4-DSR-F-02).
    if commit_not_read.is_some()
        && !(ratio >= 0.9 && m.commit_high_seconds >= COMMIT_HIGH_MIN_SECONDS && m.peak_days >= 2)
    {
        return d4_not_read(g, item, telemetry);
    }
    // N4-COL-01 (BC-2686): with the peak of a day not checked for a stress tool, the typical peak of the other days
    // is a lower bound: it can show that the pressure recurs, never that it does not. N4-DSR-F-02: only as the
    // second-highest of two or more checked days; one checked day's peak may be the one extreme day (BC-950), so it
    // shows neither.
    if m.peak_days_not_checked > 0
        && m.commit_high_seconds >= COMMIT_HIGH_MIN_SECONDS
        && (ratio < 0.9 || m.peak_days < 2)
    {
        let days = plural(m.peak_days_not_checked as usize, "day", "days");
        g.missing.push(format!(
            "process rows of the commit peaks of {days} (not read: the bound of process-row reads of one evaluation)"
        ));
        // 382/T1-41: the commit limit in plain words, and "stress test" as everywhere else.
        item.summary = format!(
            "{} was at 90 % of the commit limit (the RAM plus the page file) or more for {}, but the peaks of {days} \
             were not checked for a running stress test: whether this recurs is not known.",
            capitalise(D4_CHARGE),
            duration(m.commit_high_seconds)
        );
        return g.finish(item);
    }
    // N4-DSR-F-01 (BC-2730): the seconds that pressure needs do not rest on seconds whose hour no stress-tool check
    // covered.
    let checked_high = m
        .commit_high_seconds
        .saturating_sub(m.commit_high_not_checked);
    if ratio >= 0.9
        && m.commit_high_seconds >= COMMIT_HIGH_MIN_SECONDS
        && checked_high < COMMIT_HIGH_MIN_SECONDS
    {
        g.missing.push(format!(
            "process rows of {} s at 90 % of the limit or more (not read: the bounds of process-row reads of one \
             evaluation, or not readable)",
            m.commit_high_not_checked
        ));
        // Review F07 of 373: exact seconds here, as minutes rounded down hid what was checked ("1 min, but 1 min").
        item.summary = format!(
            "{} was at 90 % of the commit limit (the RAM plus the page file) or more for {} s, but {} s of that time \
             {} not checked for a running stress test: whether it stayed there for {COMMIT_HIGH_MIN_SECONDS} s \
             outside a stress test is not known.",
            capitalise(D4_CHARGE),
            m.commit_high_seconds,
            m.commit_high_not_checked,
            if m.commit_high_not_checked == 1 {
                "was"
            } else {
                "were"
            }
        );
        return g.finish(item);
    }
    // Pressure needs the seconds and a typical peak at 90 % of the limit: one extreme day is not recurring.
    let recurring = ratio >= 0.9;
    if m.commit_high_seconds < COMMIT_HIGH_MIN_SECONDS || !recurring {
        if let Some(s) = m.stress.as_ref().filter(|s| {
            s.high_seconds >= COMMIT_HIGH_MIN_SECONDS
                && m.commit_high_seconds < COMMIT_HIGH_MIN_SECONDS
        }) {
            // Only the stress test pressed commit: information, not a fix.
            item.state = State::Ok;
            item.confidence = Some(ConfidenceClass::High);
            item.why = Some(D4_READ.to_owned());
            item.summary = format!(
                "{} reached {} while {} held {}: a stress test, so no page file change is advised.",
                capitalise(D4_CHARGE),
                gib_text(s.commit_bytes),
                s.tool.image,
                gib_text(s.tool.bytes)
            );
        } else if m.commit_high_seconds >= COMMIT_HIGH_MIN_SECONDS {
            item.state = State::Ok;
            item.confidence = Some(ConfidenceClass::High);
            item.why = Some(D4_READ.to_owned());
            // 382/T1-34: the days at 90 % are counted, not inferred from the typical peak; no claim about the future.
            let days = match m.detail.high_days.iter().filter(|(_, n)| *n > 0).count() {
                0 => String::new(),
                1 => " on one day only".to_owned(),
                n => format!(" on {n} days"),
            };
            let basis = if m.peak_days > 1 {
                format!(
                    "its typical peak is {:.1} % of the limit (the second-highest of {} daily peaks)",
                    ratio * 100.0,
                    m.peak_days
                )
            } else {
                format!("its peak is {:.1} % of the limit", ratio * 100.0)
            };
            item.summary = format!(
                "{} was at 90 % of the commit limit or more for {}{days}, but {basis}: Perfy advises a change only \
                 when the typical peak reaches 90 %.",
                capitalise(D4_CHARGE),
                duration(m.commit_high_seconds),
            );
        } else if m.seconds >= COMMIT_COVERAGE_MIN_SECONDS {
            item.state = State::Ok;
            item.confidence = Some(ConfidenceClass::High);
            item.why = Some(D4_READ.to_owned());
            // 382/T1-33: the window of the measurement, and no "for 0 s".
            item.summary = if m.commit_high_seconds == 0 {
                format!(
                    "{} stayed below 90 % of the commit limit (the RAM plus the page file) over {} of memory data.",
                    capitalise(D4_CHARGE),
                    duration(m.seconds)
                )
            } else {
                format!(
                    "{} was at 90 % of the commit limit (the RAM plus the page file) or more for {} s over {} of \
                     memory data; advice needs {COMMIT_HIGH_MIN_SECONDS} s.",
                    capitalise(D4_CHARGE),
                    m.commit_high_seconds,
                    duration(m.seconds)
                )
            };
        } else {
            g.missing.push(format!(
                "telemetry: {} s of memory data (at least {COMMIT_COVERAGE_MIN_SECONDS} s)",
                m.seconds
            ));
            item.summary = "Too little memory telemetry to conclude.".to_owned();
        }
        return g.finish(item);
    }
    // Item 530 (BC-977): the newest reading of the RAM Windows sees could not be read, so the RAM of an older reading may
    // be one Windows no longer sees (LC-07). Review 530-tests-3: nothing that weighs the peak against the RAM is judged
    // then (the cap below, the sizes, whether the RAM ran short), while the recurrence and whether Windows manages the
    // page file, which the RAM does not decide, are; an item that would size the page file concludes nothing.
    let ram_known = ram_not_read.is_none();
    // DEC-142: the advised pagefile never exceeds the RAM. A peak whose 1.25 × (peak − RAM) exceeds the RAM is
    // unusual (a stress test the seed list does not know, or a leak): say so, name the holder, change nothing.
    // REL-F01: below that, a peak whose size needed exceeds the RAM gets the advised item without a size step.
    let deficit = m.commit_peak_bytes.saturating_sub(m.ram_bytes) as f64 * 1.25;
    if ram_known && (m.ram_bytes == 0 || deficit > m.ram_bytes as f64) {
        item.state = State::Ok;
        // 245: "a stress test or a leak" is a diagnosis, at most medium.
        item.confidence = Some(ConfidenceClass::Medium);
        item.why = Some(D4_DIAGNOSIS.to_owned());
        item.summary = match &m.peak_holder {
            Some(h) => format!(
                "{} reached {} while {} held {}: most likely a stress test or a memory leak, so no page file change \
                 is advised.",
                capitalise(D4_CHARGE),
                gib_text(m.commit_peak_bytes),
                h.image,
                gib_text(h.bytes)
            ),
            None => format!(
                "{} reached {} with {} of RAM: most likely a stress test or a memory leak, so no page file change is \
                 advised.",
                capitalise(D4_CHARGE),
                gib_text(m.commit_peak_bytes),
                gib_text(m.ram_bytes)
            ),
        };
        item.notes.push(UNUSUAL_PEAK.to_owned());
        return g.finish(item);
    }
    let d = &m.detail;
    let mode = g.need("pagefile.mode");
    let config = g.note("pagefile.config");
    let wsl = g.need("wsl.config");
    g.missing.clear();
    // G-01: missing only while the System log is not read.
    let low_memory = d4_low_memory(telemetry);
    if low_memory.is_none() {
        g.missing.push(EXHAUSTION_NOT_READ.to_owned());
    }
    if let Some(n) = ram_not_read {
        g.missing.push(n.missing());
    }
    // DEC-205: advice needs the pressure on 3 days with 60 s each, or one episode of 30 s.
    let days_high = d
        .high_days
        .iter()
        .filter(|(_, n)| *n >= COMMIT_HIGH_MIN_SECONDS)
        .count();
    let longest = d.episodes.longest().map_or(0, |e| e.1);
    let recurs = days_high >= D4_RECURRENCE_DAYS || longest >= D4_EPISODE_MIN_SECONDS;
    // DEC-204: a page file Windows manages and enlarges is designed behaviour; only a limit that stayed flat while
    // commit sat at it says that Windows did not, or could not, enlarge it.
    let system_managed = matches!(mode, Some("automatic" | "system managed"));
    let flat = d.flat_at_limit_seconds >= FLAT_AT_LIMIT_SECONDS;
    let advisable = !system_managed || flat;
    item.confidence = Some(ConfidenceClass::Medium);
    item.why = Some(D4_DIAGNOSIS.to_owned());
    let ram_gib = m.ram_bytes / GIB;
    // REL-F01: the initial size keeps the typical peak at or below 85 % of the commit limit, so that the step, once
    // followed, clears the 90 % trigger (1.25 × (peak − RAM) left it at 90 % or more whenever peak ≤ 1.8 × RAM).
    // `Err`: even a page file as large as the RAM would not, and no size is given.
    let sizing = pagefile_initial_mib(m.commit_peak_bytes, m.ram_bytes);
    let initial_mib = match sizing {
        Ok(mib) | Err(mib) => mib,
    };
    // DEC-204: never a maximum below the largest page file Windows used in the window (the highest limit of the high
    // seconds less the RAM, a lower bound of what Windows allows).
    let measured_mib = d
        .limit_high_max_bytes
        .saturating_sub(m.ram_bytes)
        .div_ceil(GIB)
        .saturating_mul(1024);
    let maximum_mib = initial_mib
        .saturating_mul(2)
        .min(ram_gib.saturating_mul(1024))
        .max(initial_mib)
        .max(measured_mib);
    // REL-F01: the typical peak's share of a limit with a page file as large as the RAM, for the note that no size
    // clears the pressure.
    let at_cap_pct = |cap_mib: u64| {
        m.commit_peak_bytes as f64 * 100.0
            / (m.ram_bytes as f64 + cap_mib as f64 * MIB as f64).max(1.0)
    };
    // 245: "the RAM ran short" needs 60 s below 10 % available on 2 days; less is a measured line, not a finding.
    // Review 530-tests-3: the seconds below 10 % of the RAM are counted against the RAM read, so neither is said while
    // the newest reading of the RAM is not known.
    let ram_short = ram_known
        && d.low_available_days
            .iter()
            .filter(|(_, n)| *n >= RAM_SHORT_SECONDS)
            .count()
            >= RAM_SHORT_DAYS;
    let low_line = (ram_known && !ram_short && d.low_available.count() > 0).then(|| {
        format!(
            "Available memory fell below 10 % of the RAM for {} in all, {}, longest {}: too little to say that the \
             RAM was short.",
            duration(d.low_available.total()),
            times(d.low_available.count()),
            duration(d.low_available.longest().map_or(0, |e| e.1))
        )
    });
    // LUI-61: the peak and the RAM in the summary, so the size below can be checked. Item 373: the charge and the
    // limit in plain words, once.
    let reached_limit = if ram_known {
        format!(
            "reached {:.1} % of the commit limit (peak {}; the limit is the {} of RAM plus the page file)",
            ratio * 100.0,
            gib_text(m.commit_peak_bytes),
            gib_text(m.ram_bytes)
        )
    } else {
        // Review 530-tests-3: no RAM figure from an older reading.
        format!(
            "reached {:.1} % of the commit limit (peak {}; the limit is the RAM plus the page file)",
            ratio * 100.0,
            gib_text(m.commit_peak_bytes)
        )
    };
    let reached = format!("{} {reached_limit}", capitalise(D4_CHARGE));
    let recurrence = format!(
        "the charge was at 90 % of the limit or more for {COMMIT_HIGH_MIN_SECONDS} s or more on {}; longest \
         episode {}",
        plural(days_high, "day", "days"),
        duration(longest)
    );
    let size = |mib: u64| format!("{} GiB ({} MiB)", gib_of_mib(mib), grouped(mib));
    // Item 530: with commit readings that could not be read, "not often enough" and "never stayed at the limit" are not
    // known.
    if !(advisable && recurs) && commit_not_read.is_some() {
        return d4_not_read(g, item, telemetry);
    }
    if !(advisable && recurs) {
        // Information (DEC-204, DEC-205): nothing to fix.
        item.state = State::Ok;
        item.severity = Severity::Info;
        item.summary = if advisable {
            format!(
                "{reached}, but not often enough for advice: {recurrence}. Perfy advises a change when this recurs \
                 on {D4_RECURRENCE_DAYS} days with {COMMIT_HIGH_MIN_SECONDS} s each or lasts \
                 {D4_EPISODE_MIN_SECONDS} s in one episode."
            )
        } else if d.limit_growths > 0 {
            // 382/T1-11: Perfy does not read whether a program was refused memory (the missing input says so). G-01:
            // with the System log read, what Windows' own warnings say instead.
            format!(
                "Windows enlarged the page file {} when {D4_CHARGE} reached the commit limit (the limit rose to {}), \
                 as it is designed to; {}.",
                times(u64::from(d.limit_growths)),
                gib_text(d.limit_high_max_bytes),
                low_memory.as_ref().map_or_else(
                    || "Perfy does not read whether a program was refused memory".to_owned(),
                    D4LowMemory::clause
                )
            )
        } else {
            format!(
                "{reached}. Windows manages the page file and could still enlarge it: the charge never stayed at \
                 {:.0} % of an unchanged limit for {FLAT_AT_LIMIT_SECONDS} s.",
                FLAT_AT_LIMIT_RATIO * 100.0
            )
        };
        // REL-F01 (BC-3134): a custom size is always advisable, so the optional size is one that clears the trigger
        // once set; when no size up to the RAM does, none is suggested. Review 530-tests-3: no size from the RAM of an
        // older reading.
        let sizes = ram_known && system_managed && !flat && d.limit_growths > 0;
        if sizes && sizing.is_err() {
            item.notes.push(format!(
                "No custom size is suggested: even a page file of {}, the size of the RAM, would leave the typical \
                 peak at {:.1} % of the commit limit, above the {:.0} % a custom size has to reach.",
                size(initial_mib),
                at_cap_pct(initial_mib),
                PAGEFILE_TARGET_RATIO * 100.0
            ));
        } else if sizes {
            // 382/T1-37: the largest page file used, computed; one statement per sentence; the dialog's path.
            item.actions.push(format!(
                "Optional: a custom page file size may avoid the short waits while Windows enlarges it. Give it an \
                 initial size of at least {} and a maximum of at least {}: Windows used up to about {} of page file \
                 here, and this maximum lets the limit grow as far again. {}, enter {} as the initial size and {} as \
                 the maximum (the dialog counts in MB), then Set, OK, and restart.",
                size(initial_mib),
                size(maximum_mib),
                gib_text(d.limit_high_max_bytes.saturating_sub(m.ram_bytes)),
                pagefile_dialog("C:"),
                initial_mib,
                maximum_mib
            ));
        }
        item.notes.extend(low_line);
        if ram_short {
            item.notes.push(format!(
                "The RAM was short (available memory below 10 % for {RAM_SHORT_SECONDS} s or more on at least \
                 {RAM_SHORT_DAYS} days): the Physical memory pressure item decides on more RAM."
            ));
        }
        return g.finish(item);
    }
    // Item 530 (BC-977), review 530-tests-3: the advice sizes the page file against the RAM, which is not known.
    if !ram_known {
        item.confidence = None;
        item.why = None;
        item.summary = format!(
            "{} was at 90 % of the commit limit (the RAM plus the page file) or more for {}, often enough for advice, \
             but the newest reading of the RAM Windows sees could not be read, so Perfy cannot compare the peak with \
             the RAM to size the page file.",
            capitalise(D4_CHARGE),
            duration(m.commit_high_seconds)
        );
        item.notes.push(format!("Recurrence: {recurrence}."));
        return g.finish(item);
    }
    item.state = State::Advised;
    item.severity = Severity::Warning;
    // Item 373: what the charge reached and what that means, then the page file, then the RAM.
    item.summary = format!(
        "Programs reserved almost all the memory Windows can promise them: the commit charge {reached_limit}. At the \
         limit, a program that asks for more memory is refused and may close or crash."
    );
    if system_managed {
        // Review F01 of 373: with a rise, "did not enlarge it" is false; review F01 of 376: the rises and the flat run
        // are not ordered in time, so both are stated without one.
        let enlarged = if d.limit_growths > 0 {
            format!(
                "Windows manages the page file and enlarged it {}; at other times",
                times(u64::from(d.limit_growths))
            )
        } else {
            "Windows manages the page file but did not enlarge it:".to_owned()
        };
        item.summary.push_str(&format!(
            " {enlarged} the limit stayed the same for {} while the charge was at {:.0} % of it or more.",
            duration(d.flat_at_limit_seconds),
            FLAT_AT_LIMIT_RATIO * 100.0
        ));
    }
    item.summary.push_str(&match m.available_min_bytes {
        _ if ram_short => format!(
            " The RAM was short too: available memory stayed below 10 % of it for {RAM_SHORT_SECONDS} s or more on \
             at least {RAM_SHORT_DAYS} days."
        ),
        // Item 530 (BC-977): the readings that could not be read may hold a lower minimum.
        Some(_) if available_not_read.is_some() => {
            " Some readings of the available memory could not be read, so whether the RAM was short too is not known."
                .to_owned()
        }
        Some(a) => format!(
            " At least {} of RAM stayed available: the commit limit ran short, not the RAM.",
            gib_text(a)
        ),
        None => " Available memory was not measured, so whether the RAM was short too is not known.".to_owned(),
    });
    item.notes.push(format!("Advised: {recurrence}."));
    item.notes.extend(low_line);
    if m.peak_days > 1 {
        item.notes.push(format!(
            "The typical peak is the second-highest of {} daily peaks, not the single highest second.",
            m.peak_days
        ));
    }
    // REL-F01: the custom page file's initial sizes added up, when it has a custom size.
    let custom_initial = config
        .filter(|_| mode == Some("custom"))
        .and_then(value::pagefile_sizes)
        .map(|entries| entries.iter().map(|e| e.1).fold(0u64, u64::saturating_add));
    // The size step is given when a size up to the RAM clears the trigger and the custom page file is smaller.
    let sized = sizing.is_ok() && custom_initial.is_none_or(|c| c < initial_mib);
    if m.peak_days_not_checked > 0 {
        item.notes.push(format!(
            "The peaks of {} were not checked for a running stress test (the bound of process-row reads of one \
             evaluation): {} comes from the other days and may be too {}.",
            plural(m.peak_days_not_checked as usize, "day", "days"),
            if sized { "the size" } else { "the typical peak" },
            if sized { "small" } else { "low" }
        ));
    }
    // Item 530 (BC-977): the readings that could not be read may hold a higher peak, or less available memory. Review
    // 530-tests-7: the series not read are named, each with its own time.
    if commit_not_read.is_some() {
        let unread = d4_commit_not_read(telemetry);
        item.notes.push(format!(
            "The readings of {} could not be read: {} comes from the other readings and may be too {}.",
            d4_unread_series(&unread),
            if sized { "the size" } else { "the typical peak" },
            if sized { "small" } else { "low" }
        ));
        g.missing.extend(unread.iter().map(|n| n.missing()));
    }
    if let Some(n) = available_not_read {
        g.missing.push(n.missing());
    }
    if let Some(s) = &m.stress {
        // 382/T1-12: the charge of the second and the tool's own share, told apart.
        item.notes.push(format!(
            "Seconds while a stress test ran were left out: the commit charge reached {} while {} held {}.",
            gib_text(s.commit_bytes),
            s.tool.image,
            gib_text(s.tool.bytes)
        ));
    }
    // D-10 (2026-11-22): with the RAM short too, Windows pages memory out, and a page file on a hard disk makes that
    // slow: the steps that free memory come first, a note says why, and a step moves the page file to an SSD when the
    // PC has one. A drive whose disk or class the inventory does not give is not taken for a hard disk.
    let hdd = if ram_short {
        pagefile_on_hdd(inv)
    } else {
        Vec::new()
    };
    let ssd = if hdd.is_empty() {
        None
    } else {
        ssd_drive(inv, &hdd)
    };
    if !hdd.is_empty() {
        g.note("pagefile.files");
        let mut disks: Vec<&str> = hdd.iter().map(|(_, i)| i.as_str()).collect();
        disks.extend(ssd.as_ref().map(|(_, i)| i.as_str()));
        disks.sort_by_key(|i| value::count(i));
        disks.dedup();
        for i in disks {
            g.note(&format!("disk.{i}.class"));
            g.note(&format!("disk.{i}.volumes"));
        }
        item.notes.push(hdd_paging_note(&hdd));
    }
    let size_letter = ssd.as_ref().map_or("C:", |(l, _)| l.as_str());
    let mut pagefile_steps = Vec::new();
    let target = PAGEFILE_TARGET_RATIO * 100.0;
    if sizing.is_err() {
        // REL-F01: the size step would leave the trigger met once followed; say so instead of giving it.
        item.notes.push(format!(
            "{NO_SIZE_CLEARS} keeps the typical peak at or below {target:.0} % of the commit limit: with a page file \
             of {}, the typical peak would still be at {:.1} %, so no size is given.",
            size(initial_mib),
            at_cap_pct(initial_mib)
        ));
    } else if !sized {
        // REL-F01: a custom page file of this size keeps the typical peak at 85 % of the limit or less once in use,
        // so a trigger still met says that it was not in use at that peak.
        item.notes.push(format!(
            "{SIZE_ALREADY_SET} {}, which keeps the typical peak at or below {target:.0} % of the commit limit. At \
             that peak the limit was {}, less than the RAM plus that size: the peak came before the page file had \
             this size, or Windows could not create it at this size. A larger page file would not clear this.",
            size(initial_mib),
            gib_text(m.commit_limit_at_peak_bytes)
        ));
    } else {
        // LUI-61: GiB to read, with the MiB value the Windows dialog takes (it labels it MB). Item 373: the dialog's
        // path and the numbers to type in the action; DEC-204's bound and its assumption in a note.
        // 382/T1-36: "turn it on on" was a doubled word in the branch no fixture reached. D-10: on the SSD the page file
        // moves to.
        pagefile_steps.push(format!(
            "{} {SIZE_STEP} {} GiB, maximum at least {} GiB. {}, enter {} as the initial size and {} as the maximum \
             (the dialog counts in MB), then Set, OK, and restart. Free, and reversible in the same dialog.",
            if mode == Some("none") {
                format!("The page file is off. Turn it on for {size_letter} with")
            } else {
                format!("Give the page file on {size_letter}")
            },
            gib_of_mib(initial_mib),
            gib_of_mib(maximum_mib),
            pagefile_dialog(size_letter),
            initial_mib,
            maximum_mib
        ));
        item.notes.push(format!(
            "The sizes: the initial size keeps the typical peak at or below {target:.0} % of the commit limit (the \
             RAM plus the page file): the typical peak divided by {PAGEFILE_TARGET_RATIO}, less the RAM, rounded up, \
             between {} GiB and the size of the RAM, assuming the peaks of the last {MEMORY_DAYS} days recur; the \
             maximum is twice the initial size, at most the size of the RAM, and never below the largest page file \
             Windows used here.",
            PAGEFILE_MIN / GIB
        ));
    }
    if let Some((to, _)) = &ssd {
        pagefile_steps.push(move_pagefile_step(&hdd, to, sized, system_managed));
    }
    // The steps that free memory: a WSL cap and unloading models (D-10: first when the page file is on a hard disk).
    let mut memory_steps = Vec::new();
    // H1-07, H1-22 (BC-1011): WSL is named only for a user who runs it (or, without labels, as a condition), and a
    // lower WSL cap is never advised while the VM already runs at its cap.
    let used = telemetry.workload_use;
    let at_cap = used.is_some_and(|u| u.vm_at_cap_seconds >= VM_AT_CAP_SECONDS);
    match wsl {
        // Item 387 (T4-09, BC-3118): the tag adds up every virtual machine's memory, at any time of the labels'
        // window, and the compiling item that names it exists only when it happened during builds; no title is
        // referred to. Item 410 (BC-3156): half of the RAM is WSL's cap only while .wslconfig sets no other, which
        // Perfy does not read, as BUILD.vmcap says since item 405.
        _ if at_cap => item.notes.push(format!(
            "Virtual machines held about half of the RAM together for {} in the last {WORKLOAD_DAYS} days: half of \
             the RAM is WSL's memory cap unless .wslconfig sets another, so no lower WSL cap is advised.",
            duration(used.map_or(0, |u| u.vm_at_cap_seconds))
        )),
        Some("absent") => match used.map(|u| u.vm_seconds > 0) {
            Some(false) => {}
            // 382/T1-39: the file caps WSL2 only, and only once WSL restarts.
            seen => memory_steps.push(format!(
                "{}: without a %USERPROFILE%\\.wslconfig file, WSL2 may take up to half of the RAM. To cap it, create \
                 that file with a [wsl2] section and a memory= line, then run wsl --shutdown.{}",
                if seen == Some(true) {
                    // Review F02 of 373: the VM seconds are those of the workload labels' window, not D4's 7 days.
                    format!("A WSL2 or Hyper-V virtual machine ran in the last {WORKLOAD_DAYS} days")
                } else {
                    "If you use WSL2".to_owned()
                },
                if seen == Some(true) {
                    " A Hyper-V virtual machine keeps the memory set in Hyper-V Manager."
                } else {
                    ""
                }
            )),
        },
        Some(v) if v.starts_with("sha256:") => item.notes.push(
            "A .wslconfig exists (Perfy reads only its hash): check that it sets a memory cap.".to_owned(),
        ),
        _ => item
            .notes
            .push("The .wslconfig state is not known for the interactive user.".to_owned()),
    }
    // DEC-206 (AR-01): the model step only when the cause names an inference runtime or local AI covers the high
    // seconds; any AI second in the window is not a cause.
    if let Some(why) = d4_ai(m) {
        memory_steps.push(format!(
            "{why}: unload the models you are not using ({}), as a model kept in graphics memory likely reserves \
             system memory too.",
            super::words::UNLOAD_MODELS
        ));
    }
    if hdd.is_empty() {
        item.actions.extend(pagefile_steps);
        item.actions.extend(memory_steps);
    } else {
        item.actions.extend(memory_steps);
        item.actions.extend(pagefile_steps);
    }
    if let Some(first) = item.actions.first_mut() {
        *first = capitalise(first);
    }
    // Item 410 (BC-3171): no step applies (no page file size up to the RAM clears the trigger, or the custom page
    // file already has that size, and neither a WSL cap nor unloading models applies): the reading is information,
    // with the reason said here, not an advised item without a step that `evaluate` shows with its generic note.
    if item.actions.is_empty() {
        item.state = State::Ok;
        item.severity = Severity::Info;
        item.summary.push_str(if sizing.is_err() {
            " Perfy gives no step for this: no page file up to the size of the RAM would clear it (see the notes)."
        } else {
            " Perfy gives no step for this: the custom page file already has the size that would clear it (see the \
             notes)."
        });
        if let Some(n) = item.notes.iter_mut().find(|n| n.starts_with("Advised: ")) {
            *n = format!("Recurrence: {recurrence}.");
        }
    }
    item.notes.push(if ram_short && item.actions.is_empty() {
        // Item 410: no free fix to wait for.
        "More RAM: the Physical memory pressure item decides.".to_owned()
    } else if ram_short {
        "More RAM: the Physical memory pressure item decides, once these free fixes are applied."
            .to_owned()
    } else if available_not_read.is_some() {
        "More RAM: no advice, since some readings of the available memory could not be read."
            .to_owned()
    } else if m.available_min_bytes.is_some() {
        "More RAM: not advised for this, since the RAM was not found short.".to_owned()
    } else {
        "More RAM: no advice, since available memory was not measured.".to_owned()
    });
    g.finish(item)
}

/// "1 time", "3 times".
fn times(n: u64) -> String {
    format!("{n} {}", if n == 1 { "time" } else { "times" })
}

/// D4's cause (DEC-206): the process rows of the high seconds when some were read, else the stored COMMIT episodes;
/// the labels of the high seconds.
fn d4_attribution(m: &MemorySummary) -> (Attribution, &'static str) {
    let d = &m.detail;
    let mut a = Attribution::default();
    if d.holder_seconds > 0 {
        a.add_weighted(d.holder_seconds as f64, &d.holders);
        a.add_images(
            m.commit_high_seconds.saturating_sub(d.holder_seconds) as f64,
            &[],
        );
        for (w, n) in &d.labels {
            a.add_label(*w, *n as f64);
        }
        a.add_labels_not_read(d.labels_not_read as f64);
        return (a, "");
    }
    if !d.fallback.is_empty() {
        // I4: each episode cut to D4's window.
        for e in &d.fallback {
            if let Some((_, seconds)) = super::cause::within(e.start, e.end, (m.from, m.to)) {
                a.add(seconds as f64, &e.top, e.workload);
            }
        }
        return (
            a,
            "the stored commit episodes hold no program with 5 % or more of it",
        );
    }
    for (w, n) in &d.labels {
        a.add_label(*w, *n as f64);
    }
    a.add_labels_not_read(d.labels_not_read as f64);
    (
        a,
        "the process rows of these seconds were not read, and no commit episode is stored",
    )
}

/// D4's cause and when lines, when the window has high-commit seconds.
fn d4_cause(m: &MemorySummary) -> Option<[Evidence; 2]> {
    let when = m.detail.episodes.line()?;
    let (a, why_not) = d4_attribution(m);
    Some([
        Evidence::cause(a.line(Quantity::Commit, why_not)),
        Evidence::when(when),
    ])
}

/// Why D4 names local models: an inference runtime among the cause's images, or local AI on most labelled high
/// seconds; `None` otherwise.
fn d4_ai(m: &MemorySummary) -> Option<String> {
    let (a, _) = d4_attribution(m);
    if let Some((image, _)) = a
        .top()
        .into_iter()
        .find(|(i, _)| crate::workload::is_inference_runtime(i))
    {
        return Some(format!(
            "{image} held part of the commit charge while it was at 90 % of the limit or more"
        ));
    }
    a.labels()
        .into_iter()
        .find(|(w, s)| *w == Some(crate::workload::Workload::Ai) && *s >= D4_AI_LABEL_SHARE)
        .map(|(_, s)| {
            format!(
                "Local AI ran in {} of the seconds at 90 % of the limit or more",
                super::words::pct(s)
            )
        })
}

// --- D5 X3D configuration ---------------------------------------------------------------------------------

/// D5's title on a processor without V-Cache (CS-C6): the card names no V-Cache or X3D.
pub const NO_VCACHE_TITLE: &str = "Core placement for games";

/// D5: an L3 at least this large marks a V-Cache CCD; no CCD without V-Cache has more than 32 MiB (cpu-support.md
/// §5.4).
const VCACHE_L3_MIN: u64 = 64 * MIB;

/// D5's step when the agent reads the Xbox Game Bar as not installed (D-04, item 395). AMD's setup guide for the
/// 7950X3D and 7900X3D (community.amd.com, 2023, as reported by the press; the page no longer resolves) asks for Game
/// Mode and an installed, up-to-date Xbox Game Bar; why (game detection) rests on press reports.
pub const GAME_BAR_INSTALL_STEP: &str = "Install the Xbox Game Bar from the Microsoft Store: AMD's guidance for these \
                                          processors asks for it with Game Mode, and reports say the V-Cache driver \
                                          uses it to detect games.";

/// The inventory keys and sizes of the L3 per CCD of package 0; `None` when no size is written or one does not parse.
fn l3_per_ccd<'a>(inv: Inv<'a>) -> Option<(Vec<&'a str>, Vec<u64>)> {
    let keys: Vec<&str> = inv
        .keys_with_prefix("cpu.pkg0.ccd")
        .into_iter()
        .filter(|k| k.ends_with(".l3_bytes"))
        .collect();
    let mut sizes = Vec::new();
    for k in &keys {
        sizes.push(inv.get(k).and_then(value::count)?);
    }
    (!sizes.is_empty()).then_some((keys, sizes))
}

/// The L3 sizes that Windows reported, for D5's text when they show no V-Cache layout: "32 MiB of L3 on each core
/// chiplet (CCD)", "32 MiB of L3 on its only core chiplet (CCD)" or the sizes listed.
fn l3_read_text(sizes: &[u64]) -> String {
    let mib: Vec<u64> = sizes
        .iter()
        .map(|b| b.checked_div(MIB).unwrap_or(0))
        .collect();
    match mib.as_slice() {
        [one] => format!("{one} MiB of L3 on its only core chiplet (CCD)"),
        [first, rest @ ..] if rest.iter().all(|m| m == first) => {
            format!("{first} MiB of L3 on each core chiplet (CCD)")
        }
        _ => {
            let list: Vec<String> = mib.iter().map(|m| format!("{m} MiB")).collect();
            format!(
                "L3 sizes of {} on its core chiplets (CCDs)",
                list.join(", ")
            )
        }
    }
}

/// The V-Cache layout that the inventory's L3 size per CCD of package 0 (`cpu.pkg0.ccdC.l3_bytes`) shows, with the
/// sizes; `None` when the sizes are not written, do not parse, or show no V-Cache layout of one or two CCDs.
fn measured_vcache(g: &mut Gather<'_>, inv: Inv<'_>) -> Option<(VCache, Vec<u64>)> {
    let (keys, sizes) = l3_per_ccd(inv)?;
    let layout = match sizes.as_slice() {
        [one] if *one >= VCACHE_L3_MIN => VCache::OnlyCcd,
        [a, b] if a == b && *a >= VCACHE_L3_MIN => VCache::EveryCcd,
        [a, b] if a != b && *a.max(b) >= VCACHE_L3_MIN => VCache::OneOfTwo,
        _ => return None,
    };
    for k in keys {
        g.note(k);
    }
    Some((layout, sizes))
}

pub fn d5(inv: Inv<'_>, changes: &[ChangeEvent], now: Timestamp) -> Item {
    let mut g = Gather::new(inv);
    let mut item = Item::new(RuleId::D5, Check::DayZero, State::InsufficientEvidence, "");
    let Some(cpu) = g.need("cpu.name") else {
        item.summary = "The processor model is not in the inventory.".to_owned();
        return g.finish(item);
    };
    let token = cpu
        .split_whitespace()
        .map(str::to_ascii_uppercase)
        .find(|t| t.contains("X3D"));
    let Some(token) = token else {
        // CS-C6 (cpu-support.md §7.1, §8.3): no word about V-Cache or X3D on a processor without it.
        item.state = State::NotApplicable;
        item.confidence = Some(ConfidenceClass::High);
        item.why = Some("the processor's model is read from the firmware".to_owned());
        item.family_title = Some(NO_VCACHE_TITLE);
        // 382/T1-42: which settings, without suggesting that core placement concerns AMD only (D13 on Intel hybrids).
        item.summary = "Nothing to set: the AMD driver and power plan settings that keep games on one core chiplet \
                        apply only to some AMD Ryzen 9 processors, and this processor is not one of them."
            .to_owned();
        return g.finish(item);
    };
    // CS-C2: the layout the inventory measured comes first, then the CPU facts table.
    let row = cpu_row(inv).filter(|m| m.spec.vcache != VCache::None);
    let measured = measured_vcache(&mut g, inv);
    let layout = measured
        .as_ref()
        .map(|(l, _)| *l)
        .or_else(|| row.map(|m| m.spec.vcache));
    if matches!(layout, Some(VCache::OnlyCcd | VCache::EveryCcd)) {
        let name = row.map_or_else(
            || "the processor".to_owned(),
            |m| format!("the {}", m.name()),
        );
        let per_ccd = measured.as_ref().map_or_else(
            || {
                row.and_then(|m| u64::from(m.spec.l3_mib()).checked_div(u64::from(m.spec.ccds)))
                    .map(|mib| (mib, false))
            },
            |(_, sizes)| {
                sizes
                    .first()
                    .and_then(|b| b.checked_div(MIB))
                    .map(|mib| (mib, true))
            },
        );
        let only = layout == Some(VCache::OnlyCcd);
        // 382/T1-43: "CCD" defined where it is used.
        let why = match per_ccd {
            Some((mib, true)) if only => {
                format!("its only core chiplet has {mib} MiB of L3, read from Windows")
            }
            Some((mib, true)) => {
                format!("each core chiplet has {mib} MiB of L3, read from Windows")
            }
            Some((mib, false)) if only => {
                format!("the processor's specification gives its only core chiplet {mib} MiB of L3")
            }
            Some((mib, false)) => {
                format!("the processor's specification gives each core chiplet {mib} MiB of L3")
            }
            None => "the processor's specification gives V-Cache to every core chiplet".to_owned(),
        };
        if let Some(m) = row {
            g.evidence
                .push(Evidence::fact("CPU facts table", m.summary()));
        }
        item.state = State::NotApplicable;
        item.confidence = Some(ConfidenceClass::High);
        item.summary = if only {
            format!(
                "V-Cache is on every core of {name}: Windows needs no core preference, so there is nothing to set."
            )
        } else {
            format!(
                "V-Cache is on both core chiplets (CCDs) of {name}: Windows needs no preference between them, so there \
                 is nothing to set."
            )
        };
        item.why = Some(why);
        return g.finish(item);
    }
    if layout != Some(VCache::OneOfTwo) {
        // 440: sizes that were read but show no V-Cache layout are said as read; "not reported" stays for sizes that
        // are absent or do not parse.
        if let Some((keys, sizes)) = l3_per_ccd(inv) {
            let read = l3_read_text(&sizes);
            let no_vcache = sizes.iter().all(|b| *b < VCACHE_L3_MIN);
            g.missing.push(format!(
                "the CCD layout of {token} (not in the CPU facts table; Windows reports {read}, which {})",
                if no_vcache {
                    "shows no V-Cache layout"
                } else {
                    "is not a layout Perfy knows"
                }
            ));
            for k in keys {
                g.note(k);
            }
            item.summary = format!(
                "This processor is not in Perfy's CPU table, and Windows reports {read}: {}, so which cores have \
                 V-Cache is not known.",
                if no_vcache {
                    "no core chiplet with 3D V-Cache"
                } else {
                    "a layout of core chiplets Perfy does not recognise"
                }
            );
            return g.finish(item);
        }
        g.missing.push(format!(
            "the CCD layout of {token} (not in the CPU facts table, and no L3 size per CCD in the inventory)"
        ));
        // 382/T1-48: both sources that could tell the layout, named.
        item.summary = "This processor is not in Perfy's CPU table, and Windows did not report the L3 cache size of \
                        each core chiplet: which cores have V-Cache is not known."
            .to_owned();
        return g.finish(item);
    }
    let plan = g.need("power.plan");
    let service = g.need("x3d.service");
    let driver = g.need("x3d.driver");
    let game_mode = g.need("game_mode");
    let service_start = g.note("x3d.service_start");
    let game_bar = g.note("game_bar");
    if !g.missing.is_empty() {
        item.summary = "The X3D configuration is not fully in the inventory.".to_owned();
        return g.finish(item);
    }
    let mut wrong = Vec::new();
    if !plan.is_some_and(|p| {
        p.eq_ignore_ascii_case("balanced") || p.eq_ignore_ascii_case(BALANCED_GUID)
    }) {
        // 250: the active plan is named (a custom copy of Balanced reads as another plan). 382/T1-44: `custom` is any plan
        // Perfy does not name, not a plan of that name.
        wrong.push(format!(
            "Select the Balanced power plan (the active plan is {}): the V-Cache driver parks the core chiplet \
             without V-Cache for games only with this plan.",
            match plan.map(str::trim) {
                Some(p) if p.eq_ignore_ascii_case("custom") => "a custom plan, not Balanced itself".to_owned(),
                Some(p) => format!("\"{p}\""),
                None => "not known".to_owned(),
            }
        ));
    }
    // 382/T1-13: a service that is not installed comes with the chipset package, which also installs the driver; a
    // disabled service cannot be started before its start type changes.
    let service_absent = service.is_some_and(|s| s.eq_ignore_ascii_case("absent"));
    if service_absent {
        wrong.push(
            "Install the AMD chipset driver package from AMD's support site: it installs the amd3dvcacheSvc service \
             and the AMD 3D V-Cache Performance Optimizer driver."
                .to_owned(),
        );
    } else if service != Some("running") {
        // LUI-45: the start type is in the inventory; an Automatic service only needs to be started.
        wrong.push(if service_start == Some("automatic") {
            "Start the amd3dvcacheSvc service (its start type is already Automatic).".to_owned()
        } else {
            "Set the amd3dvcacheSvc service to Automatic in Services (services.msc), then start it."
                .to_owned()
        });
    }
    if !service_absent && driver.is_none_or(|d| d.eq_ignore_ascii_case("absent")) {
        wrong.push(
            "Install the AMD 3D V-Cache Performance Optimizer driver (chipset package).".to_owned(),
        );
    }
    if game_mode != Some("on") {
        wrong.push("Turn Game Mode on (Settings, Gaming, Game Mode).".to_owned());
    }
    // D-04 (item 395): the agent reads whether the Xbox Game Bar is installed for the user; only `absent` gives a step.
    // `unknown` (the package query failed) and no key (no agent report yet) say nothing.
    if game_bar.map(str::trim) == Some("absent") {
        wrong.push(GAME_BAR_INSTALL_STEP.to_owned());
    }
    item.confidence = Some(ConfidenceClass::Medium);
    item.why = Some(
        "the settings are read from Windows, and the requirements come from community guidance; Perfy's facts hold \
         no AMD document for them"
            .to_owned(),
    );
    // 250: no claim that no AMD document exists: the facts list does not record such a search. 382/T1-46: the certainty
    // sentence says it; no note repeats it.
    if let Some((_, sizes)) = &measured {
        let mib: Vec<String> = sizes
            .iter()
            .map(|b| format!("{} MiB", b.checked_div(MIB).unwrap_or(0)))
            .collect();
        g.evidence.push(Evidence::derived(
            "L3 per CCD",
            format!("{} (read from Windows)", mib.join(", ")),
        ));
    }
    if wrong.is_empty() {
        item.state = State::Ok;
        // R399-F04: the passed card says whether the Xbox Game Bar was checked.
        let game_bar_present = game_bar.map(str::trim) == Some("present");
        let checked = if game_bar_present {
            "the Balanced power plan, the V-Cache service and driver, Game Mode and the Xbox Game Bar"
        } else {
            "the Balanced power plan, the V-Cache service and driver, and Game Mode"
        };
        item.summary = format!(
            "The {token} configuration that keeps games on the cores with V-Cache is in place: {checked}. With it, \
             Windows parks the other core chiplet (CCD) while a game runs."
        );
        match game_bar {
            _ if game_bar_present => {}
            Some(_) => item.notes.push(
                "Whether the Xbox Game Bar is installed is not known: Perfy's agent could not read it.".to_owned(),
            ),
            None => item.notes.push(
                "Whether the Xbox Game Bar is installed is not known yet: Perfy's agent reads it while you are \
                 signed in."
                    .to_owned(),
            ),
        }
        // D-05: the history lists only changes away from these settings.
        item.notes.push(format!(
            "If the power plan leaves Balanced, the V-Cache service stops running, its driver is removed or Game Mode \
             is turned off, this card shows the change for {ALERT_DAYS} days."
        ));
    } else {
        item.state = State::Advised;
        // 250: Info, not Warning: the requirements rest on community guidance.
        item.severity = Severity::Info;
        item.summary = format!(
            "The {token} configuration that keeps games on the cores with V-Cache is incomplete; with it, Windows \
             parks the other core chiplet (CCD) while a game runs."
        );
        item.actions = wrong;
    }
    // BC-590: the change history is inside this card; a change that was undone is information only.
    let history = watch::x3d_history(changes, now);
    watch::x3d_merge_history(&mut item, &history, |key| match key {
        "power.plan" => plan,
        "x3d.service" => service,
        "x3d.driver" => driver,
        "game_mode" => game_mode,
        _ => None,
    });
    g.finish(item)
}

// --- D6 SMR disk and SATA link ----------------------------------------------------------------------------

/// D6 (D-06, item 390): the rises of a disk's SATA link error count are counted over this many days before the
/// evaluation (`CounterSpan::rises`, counted by the collector), so that the advice ends at most this long after the
/// last rise once a cable change stopped them, and a rise after the change still counts.
pub const D6_RISE_DAYS: i64 = 30;

/// "A", "A and B", "A, B and C".
fn and_list(items: &[String]) -> String {
    match items {
        [] => String::new(),
        [one] => one.clone(),
        [init @ .., last] => format!("{} and {last}", init.join(", ")),
    }
}

/// Item 387 (T2-13): whether the inventory classes the drive `model` as an SSD (`disk.<i>.class` `ssd` or `nvme`, the
/// models compared word by word as D11 compares them): shingled recording concerns hard disks only.
fn inventory_ssd(inv: Inv<'_>, model: &str) -> bool {
    inv.indices("disk").iter().any(|i| {
        inv.get(&format!("disk.{i}.model"))
            .is_some_and(|m| crate::mapper::same_disk_model(m, model))
            && matches!(inv.get(&format!("disk.{i}.class")), Some("ssd" | "nvme"))
    })
}

/// D6 over the disk health telemetry; `inv` tells the SATA SSDs apart, which the SMR lookup leaves out.
pub fn d6(inv: Inv<'_>, telemetry: &Telemetry, facts: &PlatformFacts, today: Date) -> Item {
    let mut item = Item::new(RuleId::D6, Check::DayZero, State::InsufficientEvidence, "");
    if telemetry.disks.is_empty() {
        item.missing
            .push("telemetry disk health (disk.crc_errors and disk models)".to_owned());
        item.summary = "No disk health telemetry is stored.".to_owned();
        return item;
    }
    let mut disks: Vec<_> = telemetry.disks.iter().collect();
    disks.sort_by(|a, b| {
        (
            a.model.as_str(),
            a.protocol,
            a.crc_errors.map(|c| (c.first, c.last)),
        )
            .cmp(&(
                b.model.as_str(),
                b.protocol,
                b.crc_errors.map(|c| (c.first, c.last)),
            ))
    });
    // (model, text) of the disks whose count rose D6_RISES times or more.
    let mut rising: Vec<(String, String)> = Vec::new();
    // 248 (DEC-205, AR-04): a count that rose once is one event, a note with its date; advice needs a second rise.
    let mut rose_once = Vec::new();
    let mut historical = Vec::new();
    let mut smr = Vec::new();
    // Item 383 (T2-13): the SATA models the facts file does not list (a hard disk not known as SMR), and those whose
    // entry expired: the certainty reason names them instead of "the recording technology of each model". Item 387:
    // the SATA SSDs of the inventory are left out of the SMR lookup and named apart.
    let (mut unlisted, mut expired, mut ssds) = (Vec::new(), Vec::new(), Vec::new());
    let mut sata = 0usize;
    // Item 530 (BC-977): the disks whose count has readings that could not be read: those readings may hold rises, so
    // only a count that rose on D6_RISES occasions in the readings read is judged; no "rose once", "has not risen" or
    // "no SATA link error" is said of the others.
    let mut not_read: Vec<&NotRead> = Vec::new();
    for d in &disks {
        let unread = telemetry.not_read_of(&["disk.crc_errors"], Some(&d.model));
        if let Some(n) = unread
            && !d
                .crc_errors
                .is_some_and(|c| c.last > c.first && c.rises >= D6_RISES)
            && !not_read.contains(&n)
        {
            not_read.push(n);
        }
        if let Some(c) = d.crc_errors {
            item.evidence.push(Evidence::telemetry(
                &format!("disk.crc_errors of {}", d.model),
                format!(
                    "{} on {}, {} on {}",
                    c.first,
                    Date::of(c.first_at),
                    c.last,
                    Date::of(c.last_at)
                ),
            ));
            // D-06 (item 390): `rises` counts the rises of the last D6_RISE_DAYS days only, while `first` and `last`
            // span every kept reading; the texts therefore name the window and give the count reached, not the
            // `first` to `last` change, which can hold older rises.
            if c.last > c.first && c.rises >= D6_RISES {
                rising.push((
                    d.model.clone(),
                    format!(
                        "{} ({} separate rises, the last on {}, to {})",
                        d.model,
                        c.rises,
                        Date::of(c.last_rise_at.unwrap_or(c.last_at)),
                        c.last
                    ),
                ));
            } else if unread.is_some() {
                // Item 530: not judged (named below).
            } else if c.last > c.first && c.rises == 1 {
                rose_once.push(format!(
                    "The SATA link error count of {} rose once in the last {D6_RISE_DAYS} days, on {}, to {}.",
                    d.model,
                    Date::of(c.last_rise_at.unwrap_or(c.last_at)),
                    c.last
                ));
            } else if c.last > c.first {
                // D-06: the count rose while Perfy kept readings, but not in the last D6_RISE_DAYS days.
                historical.push(match c.last_rise_at {
                    Some(at) => format!(
                        "The SATA link error count of {} is {} and has not risen in the last {D6_RISE_DAYS} days; \
                         it last rose on {}.",
                        d.model,
                        c.last,
                        Date::of(at)
                    ),
                    None => format!(
                        "The SATA link error count of {} is {} and has not risen in the last {D6_RISE_DAYS} days.",
                        d.model, c.last
                    ),
                });
            } else if c.last > 0 {
                // Item 383 (T2-11): `first_at` is the oldest kept reading, not the date of the last change. Item 390:
                // the history choice keeps raw readings for 30 days by default, so it is Perfy's first reading only
                // while Perfy has recorded for less than that, or with "Keep everything". Review 530-correctness-3:
                // when the oldest kept readings could not be read, `first_at` is the oldest reading read, and the count
                // may have risen in those before it.
                historical.push(
                    match telemetry.oldest_not_read_of("disk.crc_errors", &d.model) {
                        Some(n) => {
                            item.missing.push(n.missing());
                            format!(
                                "The SATA link error count of {} is {}, unchanged since the oldest reading Perfy \
                                 could read, on {}: these errors happened before it (the older readings Perfy keeps \
                                 could not be read).",
                                d.model,
                                c.last,
                                Date::of(c.first_at)
                            )
                        }
                        None => format!(
                            "The SATA link error count of {} is {}, unchanged since the oldest reading Perfy keeps, \
                             on {}: these errors happened before it.",
                            d.model,
                            c.last,
                            Date::of(c.first_at)
                        ),
                    },
                );
            }
        }
        if d.protocol == DiskProtocol::Nvme {
            continue;
        }
        sata = sata.saturating_add(1);
        if inventory_ssd(inv, &d.model) {
            ssds.push(d.model.clone());
            continue;
        }
        match facts.smr.iter().find(|f| f.value.matches(&d.model)) {
            Some(f) if f.valid_on(today) => {
                item.evidence.push(Evidence::telemetry(
                    "disk model",
                    format!("{} (ATA)", d.model),
                ));
                item.evidence.push(Evidence::fact(
                    &format!("SMR drive {}", f.value.model),
                    match f.value.rated_tb_per_year {
                        Some(tb) => format!("rated workload < {tb} TB/year ({})", f.provenance()),
                        None => f.provenance(),
                    },
                ));
                smr.push(d.model.clone());
            }
            Some(f) => {
                expired.push(d.model.clone());
                item.notes.push(format!(
                    "The SMR fact for {} expired after {}.",
                    d.model,
                    f.expires()
                ));
            }
            None => unlisted.push(d.model.clone()),
        }
    }
    item.confidence = Some(ConfidenceClass::High);
    let ssd_text = (!ssds.is_empty()).then(|| {
        format!(
            "{} {} by the inventory, which shingled recording does not concern",
            and_list(&ssds),
            if ssds.len() == 1 {
                "is an SSD"
            } else {
                "are SSDs"
            }
        )
    });
    item.why = Some(if sata == 0 {
        "the disk health telemetry holds NVMe drives only, which have no SATA link and are not hard disks"
            .to_owned()
    } else if let (Some(s), true) = (&ssd_text, ssds.len() == sata) {
        format!("the link error counts are read from the drives; {s}")
    } else if unlisted.is_empty() && expired.is_empty() {
        match &ssd_text {
            Some(s) => format!(
                "the link error counts are read from the drives, and the recording technology of {} from the facts \
                 file; {s}",
                and_list(&smr)
            ),
            None => D6_READ.to_owned(),
        }
    } else {
        let mut w = "the link error counts are read from the drives".to_owned();
        if !smr.is_empty() {
            w.push_str(&format!(
                ", and the recording technology of {} from the facts file",
                and_list(&smr)
            ));
        }
        if !unlisted.is_empty() {
            w.push_str(&format!(
                "; {} {} not in the facts file's list of shingled (SMR) hard disks",
                and_list(&unlisted),
                if unlisted.len() == 1 { "is" } else { "are" }
            ));
        }
        if !expired.is_empty() {
            w.push_str(&format!(
                "; the facts file's entry for {} has expired",
                and_list(&expired)
            ));
        }
        if let Some(s) = &ssd_text {
            w.push_str("; ");
            w.push_str(s);
        }
        w
    });
    if !rising.is_empty() {
        item.state = State::Advised;
        item.severity = Severity::Warning;
        let listed: Vec<String> = rising.iter().map(|(_, t)| t.clone()).collect();
        item.summary = format!(
            "The SATA link error count (CRC errors: transfers damaged between the disk and the board, which are \
             then repeated) rose in the last {D6_RISE_DAYS} days: {}.",
            and_list(&listed)
        );
        // Item 383 (T2-14): the precondition of a cable change, as for moving memory modules (D9).
        for (model, _) in &rising {
            item.actions.push(format!(
                "Shut down and switch off the power supply, then reseat or replace the SATA data cable of {model}, \
                 and check its port on the board and the connector on the disk."
            ));
        }
        // D-06 (item 390, T2-10): only the rises of the last D6_RISE_DAYS days count, so the item ends after a
        // successful fix; D6 advises and never alerts, so the step promises no alert.
        item.actions.push(format!(
            "If the count rises again after the change, try another SATA port and another cable. Perfy counts the \
             rises of the last {D6_RISE_DAYS} days: once the count has not risen for {D6_RISE_DAYS} days, this item \
             is no longer advised."
        ));
    } else if !smr.is_empty() || !historical.is_empty() || !rose_once.is_empty() {
        item.state = State::Watching { until: None };
        let mut parts: Vec<String> = Vec::new();
        if !rose_once.is_empty() {
            let one = rose_once.len() == 1;
            parts.extend(rose_once);
            parts.push(format!(
                "One rise can come from a single electrical disturbance or a cable that was moved; Perfy advises a \
                 cable check if {} again within {D6_RISE_DAYS} days.",
                if one { "it rises" } else { "a count rises" }
            ));
        }
        if !smr.is_empty() {
            let one = smr.len() == 1;
            parts.push(format!(
                "{} {}: long writes to {} can slow down sharply. The workload items decide whether moving games or \
                 other files to a faster drive is advised (see Game data on a hard disk and Hard disk write \
                 slowdown).",
                and_list(&smr),
                if one {
                    "is a shingled (SMR) hard disk"
                } else {
                    "are shingled (SMR) hard disks"
                },
                if one { "it" } else { "them" }
            ));
        }
        if !historical.is_empty() {
            parts.extend(historical);
            parts.push(format!(
                "Perfy advises a cable check if the count rises on {D6_RISES} separate occasions within \
                 {D6_RISE_DAYS} days."
            ));
        }
        item.summary = parts.join(" ");
    } else if not_read.is_empty() {
        item.state = State::Ok;
        item.summary = "No known SMR hard disk and no SATA link error.".to_owned();
    }
    // Item 530 (BC-977): the counts with readings that could not be read are named, never judged.
    if !not_read.is_empty() {
        let models: Vec<String> = not_read.iter().map(|n| n.entity.clone()).collect();
        let sentence = format!(
            "The SATA link error count of {} has readings that could not be read, so whether it rose is not known.",
            and_list(&models)
        );
        if item.state == State::InsufficientEvidence {
            item.confidence = None;
            item.why = None;
            item.summary = sentence;
        } else {
            item.notes.push(sentence);
        }
        item.missing.extend(not_read.iter().map(|n| n.missing()));
    }
    item
}

fn capitalise(s: &str) -> String {
    let mut c = s.chars();
    match c.next() {
        Some(f) => f.to_uppercase().chain(c).collect(),
        None => String::new(),
    }
}

// --- D7 network link --------------------------------------------------------------------------------------

pub fn d7(telemetry: &Telemetry) -> Item {
    let mut item = Item::new(RuleId::D7, Check::DayZero, State::InsufficientEvidence, "");
    let Some(n) = telemetry.network else {
        item.missing
            .push("telemetry network (net.rx, net.tx, net.wifi.rssi, NET episodes)".to_owned());
        item.summary = "No network telemetry is stored.".to_owned();
        return item;
    };
    // Item 530 (BC-977): traffic readings that could not be read may change which link carried the most traffic (the
    // collector passes them only when they are another interface's than the one read with the most): no primary link,
    // in the evidence either.
    if let Some(unread) = telemetry.not_read_of(&["net.rx", "net.tx"], None) {
        item.missing.push(unread.missing());
        item.summary = "Some traffic readings of the network links over the last 24 h could not be read, so the link \
                        with the most traffic is not known."
            .to_owned();
        return item;
    }
    let window = format!(
        "{} to {}",
        super::date::utc_text(n.from),
        super::date::utc_text(n.to)
    );
    item.evidence.push(Evidence::telemetry(
        "net primary interface",
        format!(
            "{} ({window})",
            match n.primary {
                LinkKind::WiFi => "Wi-Fi",
                LinkKind::Ethernet => "Ethernet",
                LinkKind::Other => "other",
            }
        ),
    ));
    item.confidence = Some(ConfidenceClass::High);
    item.why = Some(D7_READ.to_owned());
    if n.primary != LinkKind::WiFi {
        item.state = State::NotApplicable;
        item.why = Some("the link type is read from Windows".to_owned());
        // Item 383 (T2-19): the primary interface is the one with the most traffic over the last 24 h.
        item.summary =
            "The network link with the most traffic in the last 24 h is not Wi-Fi.".to_owned();
        return item;
    }
    match n.wifi_rssi_median_dbm {
        Some(r) => item.evidence.push(Evidence::telemetry(
            "net.wifi.rssi",
            format!("median {r} dBm"),
        )),
        // Item 383 (BC-3091): an RSSI series without a value in the last 24 h gives no signal strength to cite.
        None => {
            item.why = Some(
                "the link type is read from Windows, and the weak-link episodes from Perfy's records".to_owned(),
            );
        }
    }
    let (Some(degraded), Some(wan_bound)) = (n.wifi_degraded_episodes, n.wan_bound_episodes) else {
        item.state = State::InsufficientEvidence;
        item.confidence = None;
        item.missing.push(
            "classifier NET episodes tagged wifi_degraded and wan_bound (stored from M6b)"
                .to_owned(),
        );
        item.summary = "The PC uses Wi-Fi, but Perfy has no stored record of network slowdowns yet, so the link \
                        cannot be judged."
            .to_owned();
        return item;
    };
    item.evidence.push(Evidence::telemetry(
        "NET episodes",
        format!("{degraded} wifi_degraded, {wan_bound} wan_bound"),
    ));
    // 248 (DEC-205, AR-02, AR-04): the window and the days of the weak-link episodes, and advice only when they recur.
    let days = n.wifi_degraded_days.unwrap_or_default();
    // 432 (BC-3236): the episodes are tagged on labelled seconds only, so each text below names the labelled time they
    // were found in, not the window that was read.
    let used = telemetry.workload_use.unwrap_or_default();
    let seen = labelled_text(used.labelled_seconds, used.labelled_days);
    if let Some((from, to)) = n.episodes_window {
        item.evidence.push(Evidence::telemetry(
            "NET episodes window",
            format!(
                "{} to {}, with {seen} in it",
                super::date::utc_text(from),
                super::date::utc_text(to)
            ),
        ));
    }
    if degraded > 0 {
        item.evidence
            .push(Evidence::telemetry("wifi_degraded episodes", days.text()));
    }
    let times = |n: u32| plural(usize::try_from(n).unwrap_or(usize::MAX), "time", "times");
    let advised = degraded >= WIFI_DEGRADED_MIN_EPISODES && days.recurs();
    if !advised && used.labelled_seconds < WIFI_LABELLED_MIN_SECONDS {
        // 432 (BC-3236): "never weak" and "not often enough" are claims about the labelled time: with less than
        // WIFI_LABELLED_MIN_SECONDS of it, the item waits.
        item.state = State::InsufficientEvidence;
        item.confidence = None;
        item.missing.push(super::words::waiting_for_data(
            &format!("{} s of labelled use", used.labelled_seconds),
            &format!("{WIFI_LABELLED_MIN_SECONDS} s"),
        ));
        item.summary = format!(
            "The PC uses Wi-Fi, but Perfy has {seen} so far, too little to tell whether the link is weak while the \
             network limits the PC."
        );
        return item;
    }
    // Item 383 (T2-18): the episodes fall at times in the stored labels, not over the whole window that was read.
    // A recurring weak link seen with no label at all (not a case the collector builds) names no labelled time.
    let over = if used.labelled_seconds == 0 {
        String::new()
    } else {
        format!(" in {seen}")
    };
    if advised {
        item.state = State::Advised;
        // Item 383 (T2-46): the threshold the episodes met is not repeated in an advised item.
        let measured = days.measured_text();
        item.summary = format!(
            "The Wi-Fi link was weak {}{over} while the network limited the PC (a signal below -67 dBm, or a link \
             speed under half its median of the last 7 days): transfers waited for the radio link. It recurred: \
             {measured}.",
            times(degraded)
        );
        item.actions = vec![
            "Use a wired Ethernet link to the router for the affected workloads.".to_owned(),
            // Item 383 (T2-16): the 6 GHz band carries less far than 5 GHz and 2.4 GHz, so it weakens a weak signal.
            "If a cable is not possible: reduce the distance and the walls between the PC and the access point \
             (move one of them, or add an access point or mesh node near the PC)."
                .to_owned(),
        ];
    } else if degraded > 0 {
        item.state = State::Ok;
        // Item 383 (T2-15): with Internet-limited episodes as well, the weak-link episodes are still named.
        item.summary = if wan_bound > 0 {
            format!(
                "The PC uses Wi-Fi. The Internet connection limited the network {}{over}, and the Wi-Fi link was \
                 weak {}, not often enough for advice: {}.",
                times(wan_bound),
                times(degraded),
                days.text()
            )
        } else {
            format!(
                "The PC uses Wi-Fi, and the link was weak at times{over}, but not often enough for advice: {}.",
                days.text()
            )
        };
    } else {
        item.state = State::Ok;
        item.summary = if wan_bound > 0 {
            format!(
                "The PC uses Wi-Fi; its network slowdowns{over} came from the Internet connection, not from the \
                 Wi-Fi link: no Ethernet advice."
            )
        } else {
            // Item 383 (T2-17): this branch has no weak-link episode at all.
            format!(
                "The PC uses Wi-Fi, and the link was never weak while the network limited the PC{over}: no advice \
                 from the link type alone."
            )
        };
    }
    item
}

/// 432 (BC-3236): the labelled time a verdict rests on, "36 h of labelled use on 4 days"; "no labelled use" without
/// any.
fn labelled_text(seconds: u64, days: u32) -> String {
    if seconds == 0 || days == 0 {
        return "no labelled use".to_owned();
    }
    format!(
        "{} of labelled use on {}",
        duration(seconds),
        plural(usize::try_from(days).unwrap_or(usize::MAX), "day", "days")
    )
}

// --- D8 machine security hygiene --------------------------------------------------------------------------

/// The verdict on one PATH folder, from the collector's `path.<nnn>.acl` text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PathVerdict {
    AdminOnly,
    /// A non-administrator account or group can write (the D8 problem).
    Writable(String),
    /// Only service SIDs (`S-1-5-80-...`) can write: information, not a D8 problem.
    ServiceOnly(String),
    Missing,
    Unreadable(String),
    /// A network path (UNC or network drive) the collector never opens (BC-74).
    Network,
    /// A device or relative path the collector never opens (BC-74), with its text.
    NotLocal(String),
    Unknown(String),
}

pub fn path_verdict(acl: &str) -> PathVerdict {
    if acl == "admin-only" {
        return PathVerdict::AdminOnly;
    }
    if acl == "missing" {
        return PathVerdict::Missing;
    }
    if let Some(who) = acl.strip_prefix("writable by service accounts only: ") {
        return PathVerdict::ServiceOnly(who.to_owned());
    }
    if let Some(who) = acl.strip_prefix("writable by non-admins: ") {
        // Collectors before the service-SID distinction wrote service SIDs here too.
        return if who.starts_with("S-1-5-80-") {
            PathVerdict::ServiceOnly(who.to_owned())
        } else {
            PathVerdict::Writable(who.to_owned())
        };
    }
    if let Some(why) = acl.strip_prefix("unreadable: ") {
        return PathVerdict::Unreadable(why.to_owned());
    }
    if acl == "network path: not checked" {
        return PathVerdict::Network;
    }
    if acl == "device path: not checked" || acl == "relative path: not checked" {
        return PathVerdict::NotLocal(acl.to_owned());
    }
    PathVerdict::Unknown(acl.to_owned())
}

/// Who may create a missing PATH folder, from the collector's `path.<nnn>.parent_acl` text (the ACL of the
/// folder's nearest existing parent, DEC-85).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ParentVerdict {
    /// Only administrators may create a subfolder in the parent.
    AdminOnly,
    /// A non-administrator account or group may (a D8 Warning).
    Creatable(String),
    /// Only service SIDs besides administrators may: information.
    ServiceOnly(String),
    /// Not checked, with the reason.
    NotChecked(String),
}

pub fn parent_verdict(acl: &str) -> ParentVerdict {
    if acl == "admin-only" {
        return ParentVerdict::AdminOnly;
    }
    if let Some(who) = acl.strip_prefix("creatable by non-admins: ") {
        return ParentVerdict::Creatable(who.to_owned());
    }
    if let Some(who) = acl.strip_prefix("creatable by service accounts only: ") {
        return ParentVerdict::ServiceOnly(who.to_owned());
    }
    if let Some(why) = acl.strip_prefix("unreadable: ") {
        return ParentVerdict::NotChecked(format!(
            "the ACL of its nearest existing parent could not be read ({why})"
        ));
    }
    if acl == "no existing parent folder" {
        return ParentVerdict::NotChecked(
            "no parent folder exists (a drive or share that is not present, or a relative entry)"
                .to_owned(),
        );
    }
    ParentVerdict::NotChecked(format!("unrecognised parent ACL text \"{acl}\""))
}

/// The well-known SID of a trustee as the collector names it (`perfy_collect::inventory::trustee`), or a SID it wrote
/// as such; `None` for a name without one ("a local or domain account").
fn trustee_sid(name: &str) -> Option<String> {
    let n = name.trim();
    let sid = match n {
        "Everyone" => "S-1-1-0",
        "Authenticated Users" => "S-1-5-11",
        "Users" => "S-1-5-32-545",
        "Guests" => "S-1-5-32-546",
        "Interactive" => "S-1-5-4",
        "Creator Owner" => "S-1-3-0",
        "All Application Packages" => "S-1-15-2-1",
        s if s.starts_with("S-1-")
            && s.chars()
                .all(|c| c.is_ascii_digit() || c == '-' || c == 'S') =>
        {
            s
        }
        _ => return None,
    };
    Some(sid.to_owned())
}

/// The trustee of the collector's finding `who` without its access mask: "Authenticated Users (0x001301BF)" gives
/// "Authenticated Users", "owner Users" stays.
fn trustee_of(who: &str) -> &str {
    who.split(" (0x").next().unwrap_or(who).trim()
}

/// The groups that hold every signed-in user.
fn everyone_group(name: &str) -> bool {
    matches!(
        name,
        "Everyone" | "Authenticated Users" | "Users" | "Interactive"
    )
}

/// The inventory's trustee text of a SID that may identify someone (`perfy-collect` `inventory::OTHER_ACCOUNT`,
/// follow-up of review R447: a virtual machine's or a logon session's SID): no SID to remove by, so D8 gives the
/// folder's Security tab, as for a local or domain account.
pub const OTHER_ACCOUNT: &str = "an account Perfy does not name";

/// Item 383 (T2-02): who can place files in a folder with the finding `who`, for the summary: the trustee is often
/// one account, not any user. `whose` names the folder whose owner it is ("the folder's").
fn who_can(who: &str, whose: &str) -> String {
    let t = trustee_of(who);
    if everyone_group(t) || t == "NULL DACL" {
        return "any signed-in user".to_owned();
    }
    match t {
        "Guests" => "guest accounts".to_owned(),
        "All Application Packages" => "Store apps".to_owned(),
        "a local or domain account" => "one local or domain account".to_owned(),
        OTHER_ACCOUNT => "one account Perfy does not name".to_owned(),
        _ => match t.strip_prefix("owner ") {
            Some(o) if everyone_group(o) => "any signed-in user".to_owned(),
            Some(_) => format!("{whose} owner, an account other than an administrator"),
            None => "accounts other than administrators".to_owned(),
        },
    }
}

/// The trustee of `who` as a step names it: "Authenticated Users", "its owner (Users)".
fn trustee_name(who: &str) -> String {
    let t = trustee_of(who);
    match t {
        "NULL DACL" => "everyone (it has no access list)".to_owned(),
        "no owner" => "accounts other than administrators (it has no owner)".to_owned(),
        _ => t
            .strip_prefix("owner ")
            .map_or_else(|| t.to_owned(), |o| format!("its owner ({o})")),
    }
}

/// D8: where the machine PATH is edited.
const PATH_EDITOR: &str = "Settings, System, About, Advanced system settings, Environment Variables, then Path under \
     System variables";

/// Item 383 (T2-07): where the machine PATH is edited, the first time a D8 step names it; nothing after.
fn path_editor_once(told: &mut bool) -> String {
    if std::mem::replace(told, true) {
        String::new()
    } else {
        format!(" ({PATH_EDITOR})")
    }
}

/// The icacls grant that leaves write access to SYSTEM and Administrators only (well-known SIDs, so that no localised
/// name is needed).
const ADMIN_ONLY_GRANT: &str = "/inheritance:r /grant:r \"*S-1-5-18:(OI)(CI)F\" \"*S-1-5-32-544:(OI)(CI)F\" \
     \"*S-1-5-32-545:(OI)(CI)RX\"";

/// Item 383 (T2-01, BC-3090): a PATH folder as the icacls steps write it: the folder without its trailing backslash,
/// the folder quoted, and its parent (where `/restore` runs, since `/save` names the folder relative to it). A drive
/// root is written unquoted (`C:\`): in a quoted argument a backslash right before the closing quote escapes the
/// quote (the MSVCRT and `CommandLineToArgvW` rules), so `"C:\"` and `"C:\Tools\"` break the command line. `None`
/// for a drive root itself, a path that is not an absolute drive path, and one that holds a quote: no icacls steps.
fn icacls_forms(dir: &str) -> Option<(String, String, String)> {
    let folder = dir.trim().trim_end_matches('\\');
    let mut chars = folder.chars();
    let drive = matches!(
        (chars.next(), chars.next(), chars.next()),
        (Some(l), Some(':'), Some('\\')) if l.is_ascii_alphabetic()
    );
    if !drive || folder.contains('"') {
        return None;
    }
    let (parent, _) = folder.rsplit_once('\\')?;
    let parent = parent.trim_end_matches('\\');
    let parent = if parent.ends_with(':') {
        format!("{parent}\\")
    } else {
        format!("\"{parent}\"")
    };
    Some((folder.to_owned(), format!("\"{folder}\""), parent))
}

/// Item 383 (T2-05): the backup file of a folder's permissions, named after the folder and the inventory's date, so
/// that the backup of one folder never replaces that of another, nor an earlier one of the same folder (icacls
/// `/save` replaces an existing file without asking). Letters and digits of the path, other runs as `-`, at most the
/// last 80 characters, then the date (`1` without one).
fn acl_backup(folder: &str, taken: Option<Date>) -> String {
    let mut slug = String::new();
    for c in folder.chars() {
        if c.is_ascii_alphanumeric() {
            slug.push(c);
        } else if !slug.is_empty() && !slug.ends_with('-') {
            slug.push('-');
        }
    }
    let slug = slug.trim_end_matches('-');
    let skip = slug.chars().count().saturating_sub(80);
    let tail: String = slug.chars().skip(skip).collect();
    format!(
        "%USERPROFILE%\\perfy-path-acl-{}-{}.txt",
        tail.trim_start_matches('-'),
        taken.map_or_else(|| "1".to_owned(), |d| d.to_string())
    )
}

/// Item 383 (T2-06): a folder of a user profile is written `C:\Users\<user>\...` (`redact_profile`): the commands
/// that name it must get the real folder name.
fn profile_note(path: &str) -> &'static str {
    if path.contains("<user>") {
        " In each command, replace <user> with the name of your folder in C:\\Users."
    } else {
        ""
    }
}

/// D8 (249, AR-09): the steps that take the write permission of non-administrators off the PATH folder `dir`, given
/// the collector's finding `who` ("Authenticated Users (0x001301BF)", "owner Users", "NULL DACL"): back up the folder's
/// permissions, replace them with full control for SYSTEM and Administrators and read for Users (no inheritance from
/// the parent, which is how a folder in a drive root gets Modify for Authenticated Users), and the undo. The commands
/// are icacls, which ships with Windows, quoted by [`icacls_forms`]; `None` when that gives no form (a drive root).
/// `taken` is the inventory's date, for the backup file's name.
fn path_acl_steps(dir: &str, who: &str, taken: Option<Date>) -> Option<Vec<String>> {
    let (folder, quoted, parent) = icacls_forms(dir)?;
    let backup = acl_backup(&folder, taken);
    let mut steps = vec![
        format!(
            "Back up the permissions of {folder} in a Command Prompt run as administrator: icacls {quoted} /save \
             \"{backup}\".{}",
            profile_note(&folder)
        ),
        // Item 383 (T2-45): /inheritance:r drops every inherited entry, not only the write permission.
        format!(
            "Stop the folder inheriting permissions from its parent, and give SYSTEM and Administrators full \
             control and Users read and run: icacls {quoted} {ADMIN_ONLY_GRANT}. This removes every entry inherited \
             from the parent, including any read access of Store apps; programs that update themselves in this \
             folder then need administrator rights to do so."
        ),
    ];
    let trustee = trustee_of(who);
    let owner = trustee.starts_with("owner ") || trustee == "no owner";
    if owner {
        steps.push(format!(
            "Give the folder to the Administrators group, since its owner can change its permissions again: icacls \
             {quoted} /setowner \"*S-1-5-32-544\"."
        ));
    } else if let Some(sid) = trustee_sid(trustee)
        .filter(|s| !matches!(s.as_str(), "S-1-5-18" | "S-1-5-32-544" | "S-1-5-32-545"))
    {
        steps.push(format!(
            "Remove the entry that let {trustee} write, if it was set on the folder itself: icacls {quoted} \
             /remove:g \"*{sid}\"."
        ));
    } else if trustee == "a local or domain account" || trustee == OTHER_ACCOUNT {
        steps.push(format!(
            "Remove the account that may write from the folder's Properties, Security tab: Perfy does not name \
             accounts ({folder})."
        ));
    }
    // Item 383 (T2-04): icacls /save keeps no owner, so the undo restores the entries only.
    steps.push(format!(
        "To undo, restore the saved permissions: icacls {parent} /restore \"{backup}\".{}",
        if owner {
            " The previous owner is not saved: the folder stays owned by the Administrators group."
        } else {
            ""
        }
    ));
    Some(steps)
}

/// Item 383 (T2-07): the commands that create the missing PATH folder `dir` with write access for administrators
/// only. The first missing folder below its nearest existing parent `parent` gets the permissions, so that the
/// folders under it inherit them; `None` when the two paths give no such folder or no command form.
fn create_admin_only(dir: &str, parent: &str) -> Option<String> {
    let (folder, quoted, _) = icacls_forms(dir)?;
    let parent = parent.trim().trim_end_matches('\\');
    let head = folder.get(..parent.len())?;
    if parent.is_empty() || !head.eq_ignore_ascii_case(parent) {
        return None;
    }
    let first = folder
        .get(parent.len()..)?
        .strip_prefix('\\')?
        .split('\\')
        .next()
        .filter(|s| !s.is_empty())?;
    let (_, top, _) = icacls_forms(&format!("{parent}\\{first}"))?;
    Some(if top == quoted {
        format!("mkdir {quoted} && icacls {quoted} {ADMIN_ONLY_GRANT}")
    } else {
        format!("mkdir {top} && icacls {top} {ADMIN_ONLY_GRANT} && mkdir {quoted}")
    })
}

pub fn d8(inv: Inv<'_>) -> Item {
    let mut g = Gather::new(inv);
    let mut item = Item::new(RuleId::D8, Check::DayZero, State::InsufficientEvidence, "");
    if g.note("path.error").is_some() {
        g.missing
            .push("inventory path.<nnn>.acl (the PATH could not be read)".to_owned());
        item.summary = "The machine PATH could not be checked.".to_owned();
        return g.finish(item);
    }
    let entries = inv.indices("path");
    if entries.is_empty() {
        g.missing.push("inventory path.<nnn>.acl".to_owned());
        // Item 383 (T2-09): the title changed from "hygiene" (249); the summary names what is checked.
        item.summary =
            "The permissions of the machine PATH folders are not in the inventory.".to_owned();
        return g.finish(item);
    }
    g.note("path.entries");
    let (mut writable, mut service, mut missing) = (Vec::new(), Vec::new(), Vec::new());
    // Missing folders a non-administrator can create: (folder, nearest existing parent, who).
    let mut creatable: Vec<(String, Option<String>, String)> = Vec::new();
    let mut service_create = Vec::new();
    let mut unchecked = 0usize;
    // Item 383 (T2-03): the folders whose permissions could not be read (no ACL, unreadable or unknown text).
    let mut unreadable = 0usize;
    // Entries the collector never opens (BC-74): network paths, and device or relative paths.
    let (mut network, mut not_local) = (Vec::new(), Vec::new());
    for n in &entries {
        let dir_key = format!("path.{n}.dir");
        let acl_key = format!("path.{n}.acl");
        let Some(acl) = inv.get(&acl_key) else {
            unreadable = unreadable.saturating_add(1);
            g.missing.push(format!(
                "the ACL of {}",
                inv.get(&dir_key).unwrap_or("a PATH folder")
            ));
            continue;
        };
        let verdict = path_verdict(acl);
        if verdict == PathVerdict::AdminOnly {
            continue;
        }
        g.note(&dir_key);
        g.evidence.push(Evidence::inventory(&acl_key, acl));
        let dir = inv
            .get(&dir_key)
            .unwrap_or("(folder not recorded)")
            .to_owned();
        match verdict {
            PathVerdict::Writable(who) => writable.push((dir, who)),
            PathVerdict::ServiceOnly(_) => service.push(dir),
            PathVerdict::Missing => {
                let parent = g.note(&format!("path.{n}.parent"));
                let parent_key = format!("path.{n}.parent_acl");
                let check = match g.note(&parent_key) {
                    Some(acl) => parent_verdict(acl),
                    None => ParentVerdict::NotChecked(
                        "the permissions of its parent folder are not in the inventory (not read by this version \
                         of Perfy's service)"
                            .to_owned(),
                    ),
                };
                match check {
                    ParentVerdict::Creatable(who) => {
                        creatable.push((dir, parent.map(str::to_owned), who));
                    }
                    ParentVerdict::AdminOnly => missing.push(dir),
                    ParentVerdict::ServiceOnly(who) => {
                        service_create.push(format!("{dir} ({who})"));
                        missing.push(dir);
                    }
                    ParentVerdict::NotChecked(why) => {
                        unchecked = unchecked.saturating_add(1);
                        g.missing.push(format!(
                            "whether a non-administrator can create {dir}: {why}"
                        ));
                        missing.push(dir);
                    }
                }
            }
            PathVerdict::Network => {
                g.missing.push(format!(
                    "the ACL of {dir}: a network path, which Perfy never opens"
                ));
                network.push(dir);
            }
            PathVerdict::NotLocal(text) => {
                g.missing.push(format!(
                    "the ACL of {dir}: {text} (a device or relative path, which Perfy never opens)"
                ));
                not_local.push(dir);
            }
            PathVerdict::Unreadable(_) | PathVerdict::Unknown(_) => {
                unreadable = unreadable.saturating_add(1);
                g.missing.push(format!("a readable ACL for {dir}"));
            }
            PathVerdict::AdminOnly => {}
        }
    }
    item.confidence = Some(ConfidenceClass::High);
    item.why = Some(D8_READ.to_owned());
    // Item 383 (T2-08): a service account that can write a PATH folder is not a user account; the claim that holds.
    if !service.is_empty() {
        let one = service.len() == 1;
        item.notes.push(format!(
            "{} ({}): no user account can place files there, only {} own code; information only.",
            if one {
                "1 PATH folder can be written only by a service account".to_owned()
            } else {
                format!(
                    "{} PATH folders can be written only by service accounts",
                    service.len()
                )
            },
            service.join("; "),
            if one {
                "that service's"
            } else {
                "those services'"
            }
        ));
    }
    if !service_create.is_empty() {
        let one = service_create.len() == 1;
        item.notes.push(format!(
            "{} only by administrators and service accounts ({}): no user account can create {}, only {} own \
             code; information only.",
            plural(
                service_create.len(),
                "missing PATH folder can be created",
                "missing PATH folders can be created"
            ),
            service_create.join("; "),
            if one { "it" } else { "them" },
            if one {
                "that service's"
            } else {
                "those services'"
            }
        ));
    }
    item.notes.push(
        "Not checked by Perfy yet: loaded hardware-utility drivers with known security flaws (for example MSI's \
         NTIOLib, Gigabyte's gdrv, ASUS's AsIO, ASRock's AsrDrv) and the Windows Installer policies."
            .to_owned(),
    );
    let mut told = false;
    if !writable.is_empty() || !creatable.is_empty() {
        item.state = State::Advised;
        item.severity = Severity::Warning;
        let mut found = Vec::new();
        if !writable.is_empty() {
            found.push(plural(
                writable.len(),
                "machine PATH folder is writable by non-administrators",
                "machine PATH folders are writable by non-administrators",
            ));
        }
        if !creatable.is_empty() {
            found.push(plural(
                creatable.len(),
                "machine PATH folder does not exist and a non-administrator can create it",
                "machine PATH folders do not exist and a non-administrator can create them",
            ));
        }
        let mut who: Vec<String> = Vec::new();
        for w in writable
            .iter()
            .map(|(_, w)| who_can(w, "the folder's"))
            .chain(
                creatable
                    .iter()
                    .map(|(_, _, w)| who_can(w, "the parent folder's")),
            )
        {
            if !who.contains(&w) {
                who.push(w);
            }
        }
        let anyone = "any signed-in user".to_owned();
        let who = if who.contains(&anyone) {
            anyone
        } else {
            who.join(" or ")
        };
        item.summary = format!(
            "{}, so {who} can place DLLs there that a SYSTEM or service process may load.",
            found.join("; ")
        );
        // 249 (AR-09): a fix the user can run (icacls ships with Windows), with its backup, its undo and its side
        // effect; never the development script fix-path-acl.ps1, which the package does not ship.
        let mut fixable = false;
        let taken = inv.0.map(|s| Date::of(s.taken_at));
        for (dir, who) in &writable {
            match path_acl_steps(dir, who, taken) {
                Some(steps) => {
                    fixable = true;
                    item.actions.extend(steps);
                }
                // Item 383 (T2-01): a drive root gets no permission change, only the removal of the entry.
                None => {
                    let t = dir.trim().trim_end_matches('\\');
                    let root = t.len() == 2 && t.ends_with(':');
                    item.actions.push(format!(
                        "Remove {dir} from the machine PATH{}: {}",
                        path_editor_once(&mut told),
                        if root {
                            "it is the root of a drive, and changing the permissions of a drive root affects \
                             every folder on the drive."
                        } else {
                            "Perfy cannot write the permission commands for this path."
                        }
                    ));
                }
            }
        }
        if fixable {
            item.actions.push(format!(
                "Or, if nothing needs the folder, remove it from the machine PATH{} instead of changing its \
                 permissions. Perfy checks the permissions again at its next inventory.",
                path_editor_once(&mut told)
            ));
        }
        for (dir, parent, who) in &creatable {
            let create = parent
                .as_deref()
                .and_then(|p| create_admin_only(dir, p))
                .map_or_else(
                    || {
                        " If a program needs the folder, create it as an administrator and give write access to \
                         administrators only."
                            .to_owned()
                    },
                    |commands| {
                        format!(
                            " If a program needs the folder, create it in a Command Prompt run as administrator \
                             with write access for administrators only, since a folder created there may inherit \
                             the write permission of other users: {commands}.{}",
                            profile_note(dir)
                        )
                    },
                );
            item.actions.push(format!(
                "Remove {dir} from the machine PATH{}: the folder does not exist, and {} lets {} create it.{create}",
                path_editor_once(&mut told),
                parent.as_deref().unwrap_or("its nearest existing parent"),
                trustee_name(who),
            ));
        }
    } else if !missing.is_empty() || !network.is_empty() || !not_local.is_empty() {
        item.state = State::Advised;
        if unchecked > 0 || !network.is_empty() || !not_local.is_empty() {
            item.confidence = Some(ConfidenceClass::Medium);
            item.why = Some(D8_PARTLY.to_owned());
        }
        let mut found = Vec::new();
        if !missing.is_empty() {
            let them = if missing.len() == 1 { "it" } else { "them" };
            let tail = if unchecked == 0 {
                format!("only administrators can create {them}")
            } else if unchecked == missing.len() {
                format!("whether a non-administrator can create {them} was not checked")
            } else {
                format!(
                    "only administrators can create {} of them; for {unchecked}, whether a \
                     non-administrator can was not checked",
                    missing.len().saturating_sub(unchecked)
                )
            };
            found.push(format!(
                "{}; {tail}",
                plural(
                    missing.len(),
                    "machine PATH folder does not exist",
                    "machine PATH folders do not exist"
                )
            ));
        }
        if !network.is_empty() {
            found.push(plural(
                network.len(),
                "machine PATH folder is on the network and was not checked",
                "machine PATH folders are on the network and were not checked",
            ));
        }
        if !not_local.is_empty() {
            found.push(plural(
                not_local.len(),
                "machine PATH entry is not an absolute drive path and was not checked",
                "machine PATH entries are not absolute drive paths and were not checked",
            ));
        }
        if unreadable > 0 {
            found.push(plural(
                unreadable,
                "machine PATH folder could not be checked (its permissions could not be read)",
                "machine PATH folders could not be checked (their permissions could not be read)",
            ));
        }
        item.summary = format!("{}.", found.join("; "));
        // 249 (AR-09): a missing folder that only administrators can create is no risk: information with a note.
        if unchecked == 0 && network.is_empty() && not_local.is_empty() {
            if unreadable == 0 {
                item.state = State::Ok;
                item.summary
                    .push_str(" Nobody else can place files there: nothing to fix.");
            } else {
                // Item 383 (T2-03): a folder whose permissions could not be read leaves the check open, as without
                // the missing folders ("Some machine PATH folders could not be checked.").
                item.state = State::InsufficientEvidence;
                item.confidence = None;
                item.why = None;
            }
        }
    } else if g.missing.is_empty() {
        item.state = State::Ok;
        item.summary = if service.is_empty() {
            "Every machine PATH folder is writable by administrators only.".to_owned()
        } else {
            format!(
                "No machine PATH folder is writable by a non-administrator user; {} writable by service \
                 accounts only.",
                plural(service.len(), "is", "are")
            )
        };
    } else {
        item.summary = "Some machine PATH folders could not be checked.".to_owned();
    }
    if !missing.is_empty() {
        let text = format!(
            "Remove the machine PATH entries of folders that do not exist ({}){}, or, if a program needs them, \
             create them as an administrator with write access for administrators only.",
            missing.join("; "),
            path_editor_once(&mut told)
        );
        if item.state.fires() {
            item.actions.push(text);
        } else {
            item.notes.push(format!("Optional tidying: {text}"));
        }
    }
    if !network.is_empty() {
        item.actions.push(format!(
            "Remove the network folders ({}) from the machine PATH{}: whoever controls the share can place DLLs \
             there that a SYSTEM or service process may load, and Perfy never opens network paths to check them.",
            network.join("; "),
            path_editor_once(&mut told)
        ));
    }
    if !not_local.is_empty() {
        item.actions.push(format!(
            "Replace the machine PATH entries that are not absolute drive paths ({}) with absolute folders, or \
             remove them{}: a relative entry resolves against each process's current folder.",
            not_local.join("; "),
            path_editor_once(&mut told)
        ));
    }
    if item.state.fires() && !g.missing.is_empty() {
        // D8's unread inputs are sentences naming the folders, not keys: they stay a note (H1-16).
        item.notes
            .push(format!("Not checked: {}.", g.missing.join("; ")));
        g.missing.clear();
    }
    g.finish(item)
}

#[cfg(test)]
#[path = "rules_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "rules_oem_tests.rs"]
mod oem_tests;

#[cfg(test)]
#[path = "rules_cpu_tests.rs"]
mod cpu_tests;

#[cfg(test)]
#[path = "rules_config_tests.rs"]
mod config_tests;

#[cfg(test)]
#[path = "rules_facts_tests.rs"]
mod facts_tests;

/// 250: "1 day", "14 days": the age of a fact.
fn age_text(days: i64) -> String {
    if days == 1 {
        "1 day".to_owned()
    } else {
        format!("{days} days")
    }
}
