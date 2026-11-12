//! The one CPU design of Now, History and Components (ui-review-2026-10-06.md §3.1): the topology parsed from the
//! entity keys `cpu/pkgP/ccdC/coreK/lpN`, the aggregates the UI computes (the busiest logical processor, "Busiest CPU";
//! means; the spread band across logical processors; effective clock mean and maximum, cores power and parked count
//! per CCD), and the labels and role colours every view uses.
//!
//! Load (`cpu.busy`, `% Processor Time`) is the one load metric at all levels (UIR-D3), so the package equals the mean
//! of its logical processors and every aggregate shares one scale. "Busiest CPU" always means the busiest logical
//! processor (hardware); "Busiest thread" always means `cpu.thread.max_busy` (a software thread). Every function is
//! pure; NaN values are ignored.

use crate::ui::palette;
use eframe::egui::{Color32, Visuals};
use perfy_wire::ui::Column;
use std::collections::{BTreeMap, BTreeSet};

/// "Busiest CPU": the busiest logical processor of a CCD or package (a "CPU n" of Task Manager). LC-14: it read
/// "Max CPU", next to a "Max" column of the 15-minute maximum.
pub const MAX_CPU: &str = "Busiest CPU";

/// "Busiest thread": `cpu.thread.max_busy` on `sys`, a software thread.
pub const BUSIEST_THREAD: &str = "Busiest thread";

/// The hover text of Utility, the secondary load value (UIR-D3).
pub const UTILITY_TOOLTIP: &str = "Utility counts work at the nominal clock and exceeds Load when the CPU boosts. \
                                   Task Manager shows Utility.";

/// A CPU entity, parsed from its key.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum CpuEntity {
    Package {
        package: u16,
    },
    Ccd {
        package: u16,
        ccd: u16,
    },
    Core {
        package: u16,
        ccd: u16,
        core: u16,
    },
    /// A logical processor; `lp` is its Windows number (Task Manager's "CPU 11").
    Logical {
        package: u16,
        ccd: u16,
        core: u16,
        lp: u16,
    },
}

/// Parses `cpu/pkgP`, `cpu/pkgP/ccdC`, `cpu/pkgP/ccdC/coreK` and `cpu/pkgP/ccdC/coreK/lpN`; `None` for any other key.
pub fn parse_entity(key: &str) -> Option<CpuEntity> {
    let mut parts = key.split('/');
    if parts.next()? != "cpu" {
        return None;
    }
    let parts: Vec<&str> = parts.collect();
    if parts.is_empty() || parts.len() > 4 {
        return None;
    }
    let mut numbers = [0u16; 4];
    for ((part, prefix), number) in parts
        .iter()
        .zip(["pkg", "ccd", "core", "lp"])
        .zip(numbers.iter_mut())
    {
        let digits = part.strip_prefix(prefix)?;
        if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        *number = digits.parse().ok()?;
    }
    let n = parts.len();
    let [package, ccd, core, lp] = numbers;
    match n {
        1 => Some(CpuEntity::Package { package }),
        2 => Some(CpuEntity::Ccd { package, ccd }),
        3 => Some(CpuEntity::Core { package, ccd, core }),
        4 => Some(CpuEntity::Logical {
            package,
            ccd,
            core,
            lp,
        }),
        _ => None,
    }
}

/// One logical processor in the topology.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Logical {
    pub package: u16,
    pub ccd: u16,
    pub core: u16,
    /// Windows number.
    pub lp: u16,
    /// Rank among its core's logical processors by Windows number (SMT 0, SMT 1).
    pub smt: u16,
}

/// One core with its logical processors' Windows numbers, ascending.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Core {
    pub core: u16,
    pub lps: Vec<u16>,
}

/// One CCD with its cores, ascending.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ccd {
    pub package: u16,
    pub ccd: u16,
    pub cores: Vec<Core>,
}

/// The CPU topology: CCDs in (package, CCD) order, cores and logical processors ascending.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Topology {
    pub ccds: Vec<Ccd>,
    /// The V-Cache CCD by the inventory's L3 facts (`vcache_ccd`), when known; set by the caller, not by `from_keys`.
    /// It is the label fallback when [`Topology::facts`] has no vendor (snapshots written before the group facts).
    pub vcache: Option<u16>,
    /// The inventory's CPU facts (cpu-support.md §5.2): group kinds, vendor, V-Cache marks; set by the caller, not by
    /// `from_keys`. Without them every label reads as it did before the facts existed.
    pub facts: CpuFacts,
}

impl Topology {
    /// The topology of the core and logical-processor keys among `keys` (other keys are ignored).
    pub fn from_keys<'a>(keys: impl IntoIterator<Item = &'a str>) -> Topology {
        let mut tree: BTreeMap<(u16, u16), BTreeMap<u16, BTreeSet<u16>>> = BTreeMap::new();
        for key in keys {
            match parse_entity(key) {
                Some(CpuEntity::Core { package, ccd, core }) => {
                    tree.entry((package, ccd))
                        .or_default()
                        .entry(core)
                        .or_default();
                }
                Some(CpuEntity::Logical {
                    package,
                    ccd,
                    core,
                    lp,
                }) => {
                    tree.entry((package, ccd))
                        .or_default()
                        .entry(core)
                        .or_default()
                        .insert(lp);
                }
                _ => {}
            }
        }
        Topology {
            ccds: tree
                .into_iter()
                .map(|((package, ccd), cores)| Ccd {
                    package,
                    ccd,
                    cores: cores
                        .into_iter()
                        .map(|(core, lps)| Core {
                            core,
                            lps: lps.into_iter().collect(),
                        })
                        .collect(),
                })
                .collect(),
            vcache: None,
            facts: CpuFacts::default(),
        }
        .with_facts(CpuFacts::default(), None)
    }

    /// This topology with the inventory's CPU `facts` and the relative V-Cache CCD `vcache`; the facts learn the
    /// packages of the topology's keys too, so that a machine with several processors is known as one without an
    /// inventory (DEC-190).
    pub fn with_facts(mut self, facts: CpuFacts, vcache: Option<u16>) -> Topology {
        let packages: Vec<u16> = self.ccds.iter().map(|c| c.package).collect();
        self.facts = facts.with_packages(packages);
        self.vcache = vcache;
        self
    }

    /// The packages of the topology, ascending.
    pub fn packages(&self) -> Vec<u16> {
        let set: BTreeSet<u16> = self.ccds.iter().map(|c| c.package).collect();
        set.into_iter().collect()
    }

    /// Whether the machine has several processors (packages), by the topology or the facts (DEC-190).
    pub fn several_packages(&self) -> bool {
        self.facts.several_packages()
    }

    /// The number of the colour of group `ccd` of `package` ([`CpuRole::Ccd`]): its group number on a machine
    /// with one processor; on several, the groups of the earlier packages come first, so that no two groups of the
    /// machine share a colour (DEC-190).
    pub fn colour_number(&self, package: u16, ccd: u16) -> u16 {
        let before: u16 = self
            .packages()
            .into_iter()
            .filter(|p| *p < package)
            .map(|p| {
                self.ccds
                    .iter()
                    .filter(|c| c.package == p)
                    .map(|c| c.ccd.saturating_add(1))
                    .max()
                    .unwrap_or(0)
            })
            .fold(0u16, u16::saturating_add);
        ccd.saturating_add(before)
    }

    /// The number of logical processors of `package`.
    pub fn package_logical_count(&self, package: u16) -> usize {
        self.logical().filter(|l| l.package == package).count()
    }

    /// Logical processors in the order CCD > core > SMT (the rows of the History heat strip).
    pub fn logical(&self) -> impl Iterator<Item = Logical> + '_ {
        self.ccds.iter().flat_map(|c| {
            c.cores.iter().flat_map(move |k| {
                k.lps.iter().zip(0u16..).map(move |(&lp, smt)| Logical {
                    package: c.package,
                    ccd: c.ccd,
                    core: k.core,
                    lp,
                    smt,
                })
            })
        })
    }

    /// The logical processor numbered `lp`.
    pub fn find(&self, lp: u16) -> Option<Logical> {
        self.logical().find(|l| l.lp == lp)
    }

    /// Whether group `ccd` of `package` carries the V-Cache mark: by the L3 facts when the vendor is known
    /// ([`CpuFacts::is_vcache`]), else by the relative rule of [`Topology::vcache`] (package 0 only).
    pub fn is_vcache(&self, package: u16, ccd: u16) -> bool {
        self.facts.is_vcache(package, ccd, self.vcache)
    }

    /// The name of group `ccd` of `package` with the V-Cache mark ([`CpuFacts::group_label`]): "CCD 0", "P-cores",
    /// "E-cores 2", "All cores"; "All cores (P2)" on a machine with several processors (DEC-190).
    pub fn label(&self, package: u16, ccd: u16) -> String {
        self.facts.group_label(package, ccd, self.vcache)
    }

    /// [`Topology::label`] without the L3 size of a one-group V-Cache part ([`CpuFacts::short_group_label`]).
    pub fn short_label(&self, package: u16, ccd: u16) -> String {
        self.facts.short_group_label(package, ccd, self.vcache)
    }

    /// The kind of group `ccd` of `package`.
    pub fn kind(&self, package: u16, ccd: u16) -> GroupKind {
        self.facts.kind(package, ccd)
    }

    /// Whether the machine has one group, "All cores" (kind `cores`): no group level is shown. A machine with two
    /// processors has two groups (DEC-190).
    pub fn is_single_group(&self) -> bool {
        matches!(self.ccds.as_slice(), [c] if self.kind(c.package, c.ccd) == GroupKind::Cores)
    }

    /// Whether a table names the group of each core: not on a one-group CPU, nor when every processor has one group
    /// of all cores (the core names carry the processor's mark then, DEC-190).
    pub fn names_groups(&self) -> bool {
        let packages = self.packages();
        let one_each = !packages.is_empty()
            && packages.iter().all(|p| {
                let mut groups = self.ccds.iter().filter(|c| c.package == *p);
                match (groups.next(), groups.next()) {
                    (Some(c), None) => self.kind(c.package, c.ccd) == GroupKind::Cores,
                    _ => false,
                }
            });
        !one_each
    }

    /// The heading of the column of group names: "CCD" when the CPU has CCDs (or no facts say otherwise), else
    /// "Group".
    pub fn group_heading(&self) -> &'static str {
        let ccds = self
            .ccds
            .iter()
            .any(|c| self.kind(c.package, c.ccd) == GroupKind::Ccd);
        if ccds || self.ccds.is_empty() {
            "CCD"
        } else {
            "Group"
        }
    }

    /// What the groups are called in a sentence: "CCD" or "core group".
    pub fn group_noun(&self) -> &'static str {
        if self.group_heading() == "CCD" {
            "CCD"
        } else {
            "core group"
        }
    }

    /// The name of core `core` in group `ccd` of `package` ([`CpuFacts::core_label`]): "Core 5", "P-core 3",
    /// "E-core 12"; "Core 24 (P2)" on a machine with several processors (DEC-190).
    pub fn core_name(&self, package: u16, ccd: u16, core: u16) -> String {
        self.facts.core_label(package, ccd, core)
    }

    /// The position of `l` in words: the group (when the core name does not carry it), the core and the sibling
    /// ([`Position`]); the one source of the hover texts of every view.
    pub fn position(&self, l: &Logical) -> Position {
        let kind = self.kind(l.package, l.ccd);
        let siblings = self
            .ccds
            .iter()
            .filter(|c| (c.package, c.ccd) == (l.package, l.ccd))
            .flat_map(|c| &c.cores)
            .find(|k| k.core == l.core)
            .map_or(1, |k| k.lps.len());
        let thread = |l: &Logical| {
            // AMD's form always names the sibling ("SMT 0"); elsewhere a core with one thread has none to name.
            (self.facts.uses_smt(l.package, l.ccd) || siblings > 1)
                .then(|| format!("{} {}", self.facts.sibling_term(l.package, l.ccd), l.smt))
        };
        // The processor is named once, before the group (DEC-190): the group and core names carry no mark here.
        let processor = self.several_packages().then(|| processor_mark(l.package));
        let core = self.facts.core_name(l.package, l.ccd, l.core);
        let group = || Some(self.facts.group_name(l.package, l.ccd, self.vcache, true));
        match kind {
            GroupKind::Ccd => Position {
                processor,
                group: group(),
                core: format!("core {}", l.core),
                sibling: thread(l),
            },
            GroupKind::Cores => Position {
                processor,
                group: None,
                core: format!("core {}", l.core),
                sibling: thread(l),
            },
            GroupKind::PCores => Position {
                processor,
                group: None,
                core,
                sibling: thread(l),
            },
            GroupKind::ECluster => Position {
                processor,
                group: None,
                core,
                sibling: Some(format!(
                    "cluster {}",
                    self.facts.cluster_number(l.package, l.ccd).unwrap_or(1)
                )),
            },
            GroupKind::Unknown => Position {
                processor,
                group: group(),
                core: format!("core {}", l.core),
                sibling: thread(l),
            },
        }
    }

    /// The hover text of a logical processor: "CPU 11 · CCD 0 · core 5 · SMT 1" ([`Position::tooltip`]).
    pub fn tooltip(&self, l: &Logical) -> String {
        self.position(l).tooltip(l.lp)
    }

    pub fn core_count(&self) -> usize {
        self.ccds.iter().map(|c| c.cores.len()).sum()
    }

    pub fn logical_count(&self) -> usize {
        self.logical().count()
    }
}

/// The CPU vendor of `cpu.vendor`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Vendor {
    /// No `cpu.vendor` fact (a snapshot written before the group facts, or none yet): labels read as AMD's.
    #[default]
    Unknown,
    Amd,
    Intel,
    /// Any other vendor string.
    Other,
}

/// What a core group is (`cpu.pkgP.ccdC.kind`, cpu-support.md §5.2). The entity form stays `ccdC` (CS-D1).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GroupKind {
    /// One die of several on an AMD part: "CCD 0".
    Ccd,
    /// The only group of the CPU: "All cores".
    Cores,
    /// The performance cores of a hybrid Intel part: "P-cores".
    PCores,
    /// One cluster of efficiency cores: "E-cores 1".
    ECluster,
    /// A kind this version does not know, or a fact that contradicts the vendor: "Core group 2".
    Unknown,
}

/// The facts of one core group.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct GroupFacts {
    /// The text of `kind`, as read.
    kind: Option<String>,
    /// `l3_bytes`: `Some(None)` when the fact is present but unreadable.
    l3: Option<Option<u64>>,
}

/// An L3 of at least this size on an AMD CPU is 3D V-Cache (cpu-support.md §5.4; no other Ryzen CCD has more than
/// 32 MiB).
const VCACHE_MIN_L3: u64 = 64 << 20;

/// The inventory's CPU facts (cpu-support.md §5.2) as the labels need them. Every accessor has an answer without
/// facts: the labels of a CPU with several CCDs.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CpuFacts {
    vendor: Vendor,
    groups: BTreeMap<(u16, u16), GroupFacts>,
    /// The packages of the series keys ([`CpuFacts::with_packages`]), or of the group facts for the inventory rows
    /// ([`CpuFacts::with_fact_packages`]). A group fact alone does not make the window's machine one of several
    /// processors: a stale or absurd fact (`cpu.pkg65535.ccd0.kind`) changes no label of the live values.
    packages: BTreeSet<u16>,
}

/// The package, group and field of a group fact key, `cpu.pkgP.ccdC.<field>`.
pub fn group_key(key: &str) -> Option<(u16, u16, &str)> {
    let rest = key.strip_prefix("cpu.pkg")?;
    let (package, rest) = rest.split_once(".ccd")?;
    let (ccd, field) = rest.split_once('.')?;
    Some((package.parse().ok()?, ccd.parse().ok()?, field))
}

impl CpuFacts {
    /// The facts among the inventory `items` (key, value); other items are ignored.
    pub fn from_items<'a>(items: impl IntoIterator<Item = (&'a str, &'a str)>) -> CpuFacts {
        let mut facts = CpuFacts::default();
        for (key, value) in items {
            let value = value.trim();
            if key == "cpu.vendor" {
                facts.vendor = match value {
                    "AuthenticAMD" => Vendor::Amd,
                    "GenuineIntel" => Vendor::Intel,
                    "" => Vendor::Unknown,
                    _ => Vendor::Other,
                };
            } else if let Some((package, ccd, field)) = group_key(key) {
                let group = facts.groups.entry((package, ccd)).or_default();
                match field {
                    "kind" => group.kind = Some(value.to_owned()),
                    "l3_bytes" => group.l3 = Some(value.parse().ok()),
                    _ => {}
                }
            }
        }
        facts
    }

    pub fn vendor(&self) -> Vendor {
        self.vendor
    }

    /// These facts with the packages `packages` added (the packages of the series keys, which a machine without an
    /// inventory has too).
    pub fn with_packages(mut self, packages: impl IntoIterator<Item = u16>) -> CpuFacts {
        self.packages.extend(packages);
        self
    }

    /// These facts with the packages of their own group facts added: the inventory rows name the processor of each
    /// fact they show.
    pub fn with_fact_packages(self) -> CpuFacts {
        let packages: Vec<u16> = self.groups.keys().map(|(p, _)| *p).collect();
        self.with_packages(packages)
    }

    /// Whether the machine has several processors (packages): then every group and core name carries its
    /// processor's mark, "(P1)" (DEC-190).
    pub fn several_packages(&self) -> bool {
        self.packages.len() > 1
    }

    /// `label` with the mark of `package`'s processor, "All cores (P2)", on a machine with several processors.
    pub fn processor_marked(&self, package: u16, label: String) -> String {
        if self.several_packages() {
            format!("{label} ({})", processor_mark(package))
        } else {
            label
        }
    }

    /// The kind of group `ccd` of `package`: the fact when there is one (a `ccd` kind on an Intel part contradicts
    /// the vendor and reads as unknown, and so do `p_cores` and `e_cluster` on any other vendor: an AMD part with
    /// compact cores in two efficiency classes has no P-cores or E-cores to name, cpu-support.md §5.4 and §7.1,
    /// BC-2752), else `ccd` on AMD or without a vendor and `cores` elsewhere.
    pub fn kind(&self, package: u16, ccd: u16) -> GroupKind {
        let fact = self
            .groups
            .get(&(package, ccd))
            .and_then(|g| g.kind.as_deref());
        match (fact, self.vendor) {
            (Some("ccd"), Vendor::Intel) => GroupKind::Unknown,
            (Some("ccd"), _) => GroupKind::Ccd,
            (Some("cores"), _) => GroupKind::Cores,
            (Some("p_cores"), Vendor::Intel) => GroupKind::PCores,
            (Some("e_cluster"), Vendor::Intel) => GroupKind::ECluster,
            (Some(_), _) => GroupKind::Unknown,
            (None, Vendor::Amd | Vendor::Unknown) => GroupKind::Ccd,
            (None, Vendor::Intel | Vendor::Other) => GroupKind::Cores,
        }
    }

    /// The number of E-core cluster `ccd` among the clusters of `package`, from 1 in group order.
    pub fn cluster_number(&self, package: u16, ccd: u16) -> Option<usize> {
        let mut number = 0;
        for &(p, c) in self.groups.keys().filter(|(p, _)| *p == package) {
            if self.kind(p, c) == GroupKind::ECluster {
                number += 1;
                if c == ccd {
                    return Some(number);
                }
            }
        }
        None
    }

    /// Whether group `ccd` of `package` carries the V-Cache mark (cpu-support.md §5.4): on AMD an L3 of at least
    /// 64 MiB; without a vendor the relative rule (`relative`: the one CCD whose L3 is strictly the largest,
    /// package 0 only); never on another vendor.
    pub fn is_vcache(&self, package: u16, ccd: u16, relative: Option<u16>) -> bool {
        match self.vendor {
            Vendor::Amd => self
                .groups
                .get(&(package, ccd))
                .and_then(|g| g.l3)
                .flatten()
                .is_some_and(|bytes| bytes >= VCACHE_MIN_L3),
            Vendor::Unknown => package == 0 && relative == Some(ccd),
            Vendor::Intel | Vendor::Other => false,
        }
    }

    /// The name of group `ccd` of `package` (cpu-support.md §5.3): "CCD 0", "P-cores", "E-cores 2", "All cores",
    /// "Core group 3"; with the V-Cache mark "CCD 0 (V-Cache)", "All cores (V-Cache, 96 MiB L3)".
    pub fn group_label(&self, package: u16, ccd: u16, relative: Option<u16>) -> String {
        self.group_label_with(package, ccd, relative, true)
    }

    /// [`CpuFacts::group_label`] without the L3 size of a one-group V-Cache part, "All cores (V-Cache)": the narrow
    /// form of Now's group table (PG-08, BC-305).
    pub fn short_group_label(&self, package: u16, ccd: u16, relative: Option<u16>) -> String {
        self.group_label_with(package, ccd, relative, false)
    }

    fn group_label_with(
        &self,
        package: u16,
        ccd: u16,
        relative: Option<u16>,
        l3_size: bool,
    ) -> String {
        self.processor_marked(package, self.group_name(package, ccd, relative, l3_size))
    }

    /// The name of group `ccd` of `package` without the processor's mark (the group label of a machine with one
    /// processor); `l3_size` adds the L3 size of a one-group V-Cache part.
    pub fn group_name(
        &self,
        package: u16,
        ccd: u16,
        relative: Option<u16>,
        l3_size: bool,
    ) -> String {
        let mark = self.is_vcache(package, ccd, relative);
        match self.kind(package, ccd) {
            GroupKind::Ccd => ccd_label(ccd, mark),
            GroupKind::Cores if mark => {
                let l3 = self
                    .groups
                    .get(&(package, ccd))
                    .and_then(|g| g.l3)
                    .flatten()
                    .filter(|_| l3_size);
                match l3 {
                    Some(bytes) => format!("All cores (V-Cache, {} MiB L3)", bytes >> 20),
                    None => "All cores (V-Cache)".to_owned(),
                }
            }
            GroupKind::Cores => "All cores".to_owned(),
            GroupKind::PCores => marked("P-cores".to_owned(), mark),
            GroupKind::ECluster => marked(
                format!("E-cores {}", self.cluster_number(package, ccd).unwrap_or(1)),
                mark,
            ),
            GroupKind::Unknown => marked(format!("Core group {ccd}"), mark),
        }
    }

    /// The name of core `core` in group `ccd`: "Core 5" (AMD, and Intel without E-cores), "P-core 3", "E-core 12";
    /// "Core 24 (P2)" on a machine with several processors (DEC-190).
    pub fn core_label(&self, package: u16, ccd: u16, core: u16) -> String {
        self.processor_marked(package, self.core_name(package, ccd, core))
    }

    /// [`CpuFacts::core_label`] without the processor's mark.
    pub fn core_name(&self, package: u16, ccd: u16, core: u16) -> String {
        match self.kind(package, ccd) {
            GroupKind::PCores => format!("P-core {core}"),
            GroupKind::ECluster => format!("E-core {core}"),
            GroupKind::Ccd | GroupKind::Cores | GroupKind::Unknown => core_label(core),
        }
    }

    /// Whether the cores of the group speak of AMD's SMT: AMD and an unknown vendor, outside the hybrid groups.
    /// Intel and other vendors say "thread" (Intel's Hyper-Threading is named in the inventory text only).
    pub fn uses_smt(&self, package: u16, ccd: u16) -> bool {
        let hybrid = matches!(
            self.kind(package, ccd),
            GroupKind::PCores | GroupKind::ECluster
        );
        matches!(self.vendor, Vendor::Amd | Vendor::Unknown) && !hybrid
    }

    /// "SMT" or "thread".
    pub fn sibling_term(&self, package: u16, ccd: u16) -> &'static str {
        if self.uses_smt(package, ccd) {
            "SMT"
        } else {
            "thread"
        }
    }
}

/// `label` followed by " (V-Cache)" when marked.
fn marked(label: String, mark: bool) -> String {
    if mark {
        format!("{label} (V-Cache)")
    } else {
        label
    }
}

/// Where a logical processor sits, in words (cpu-support.md §5.3). `group` is absent when the core name carries it
/// ("P-core 2") or there is one group.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Position {
    /// The processor's mark, "P2", on a machine with several processors (DEC-190).
    pub processor: Option<String>,
    pub group: Option<String>,
    /// "core 5", "P-core 2", "E-core 12".
    pub core: String,
    /// "SMT 1", "thread 1", "cluster 2"; absent for a single thread outside AMD.
    pub sibling: Option<String>,
}

impl Position {
    /// "CPU 11 · CCD 0 · core 5 · SMT 1"; "CPU 50 · P2 · core 26 · thread 0" on a machine with several processors.
    pub fn tooltip(&self, lp: u16) -> String {
        let mut parts = vec![logical_label(lp)];
        parts.extend(self.processor.clone());
        parts.extend(self.group.clone());
        parts.push(self.core.clone());
        parts.extend(self.sibling.clone());
        parts.join(" \u{b7} ")
    }

    /// "CPU 11 (CCD 0 core 5, SMT 1)"; "CPU 50 (P2 core 26, thread 0)" on a machine with several processors.
    pub fn cell_name(&self, lp: u16) -> String {
        let place = [
            self.processor.clone(),
            self.group.clone(),
            Some(self.core.clone()),
        ]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>()
        .join(" ");
        match &self.sibling {
            Some(sibling) => format!("{} ({place}, {sibling})", logical_label(lp)),
            None => format!("{} ({place})", logical_label(lp)),
        }
    }
}

impl Topology {
    /// A row-group label of the History heat strip, "CCD 0 · cores 0–7" ([`ccd_cores_label`] with this topology's
    /// group name): "P-cores · cores 0–7", "All cores · cores 0–15".
    pub fn group_cores_label(&self, ccd: &Ccd) -> String {
        let head = self.label(ccd.package, ccd.ccd);
        match (ccd.cores.first(), ccd.cores.last()) {
            (Some(a), Some(b)) if a.core != b.core => {
                format!("{head} \u{b7} cores {}\u{2013}{}", a.core, b.core)
            }
            (Some(a), _) => format!("{head} \u{b7} core {}", a.core),
            _ => head,
        }
    }
}

/// The finite values of `values`.
fn finite(values: impl IntoIterator<Item = f64>) -> impl Iterator<Item = f64> {
    values.into_iter().filter(|v| v.is_finite())
}

/// The mean of the finite `values` weighted by their logical processors (DEC-190: the machine's load from the
/// processors' loads); equal weights when any weight is 0; `None` without a value.
pub fn weighted_mean(values: &[(f64, usize)]) -> Option<f64> {
    let finite: Vec<(f64, usize)> = values
        .iter()
        .copied()
        .filter(|(v, _)| v.is_finite())
        .collect();
    if finite.iter().all(|(_, w)| *w > 0) {
        let total: f64 = finite.iter().map(|(_, w)| *w as f64).sum();
        let sum: f64 = finite.iter().map(|(v, w)| v * *w as f64).sum();
        (total > 0.0).then(|| sum / total)
    } else {
        mean(finite.iter().map(|(v, _)| *v))
    }
}

/// The mean; `None` without a value.
pub fn mean(values: impl IntoIterator<Item = f64>) -> Option<f64> {
    let (sum, n) = finite(values).fold((0.0, 0u32), |(s, n), v| (s + v, n + 1));
    (n > 0).then(|| sum / f64::from(n))
}

/// The mean and the maximum (effective clock per CCD); `None` without a value.
pub fn mean_max(values: impl IntoIterator<Item = f64>) -> Option<(f64, f64)> {
    let values: Vec<f64> = finite(values).collect();
    let max = values.iter().copied().reduce(f64::max)?;
    Some((mean(values)?, max))
}

/// The sum (cores power per CCD); `None` without a value.
pub fn sum(values: impl IntoIterator<Item = f64>) -> Option<f64> {
    finite(values).reduce(|a, b| a + b)
}

/// "Busiest CPU": the busiest logical processor of `(lp, load)` pairs and its load; on a tie the lowest number wins.
pub fn busiest(values: impl IntoIterator<Item = (u16, f64)>) -> Option<(u16, f64)> {
    values.into_iter().filter(|(_, v)| v.is_finite()).fold(
        None,
        |best: Option<(u16, f64)>, (lp, v)| match best {
            Some((b, bv)) if bv > v || (bv == v && b < lp) => Some((b, bv)),
            _ => Some((lp, v)),
        },
    )
}

/// The parked logical processors among `cpu.parked` values (1 = parked) and the number of values: "8/8 parked".
pub fn parked(values: impl IntoIterator<Item = f64>) -> (usize, usize) {
    finite(values).fold((0, 0), |(p, n), v| (p + usize::from(v >= 0.5), n + 1))
}

/// One column of the spread band: the column index and the range across logical processors.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SpreadColumn {
    pub index: u16,
    pub min: f32,
    pub max: f32,
}

/// The spread band of History: per column, the minimum of the logical processors' column minima to the maximum of
/// their column maxima, over the columns where at least one logical processor has data, by column index.
pub fn spread<'a>(envelopes: impl IntoIterator<Item = &'a [Column]>) -> Vec<SpreadColumn> {
    let mut band: BTreeMap<u16, (f32, f32)> = BTreeMap::new();
    for columns in envelopes {
        for c in columns
            .iter()
            .filter(|c| c.min.is_finite() && c.max.is_finite())
        {
            let e = band.entry(c.index).or_insert((c.min, c.max));
            *e = (e.0.min(c.min), e.1.max(c.max));
        }
    }
    band.into_iter()
        .map(|(index, (min, max))| SpreadColumn { index, min, max })
        .collect()
}

/// What a CPU line or swatch shows, for its role colour (§3.1).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CpuRole {
    /// A package's Load: neutral.
    Package,
    /// The busiest software thread: neutral (and dashed on charts).
    BusiestThread,
    /// CCD `ccd`: role colour `ccd` (CCD 0 the first, CCD 1 the second).
    Ccd(u16),
}

/// The colour of `role` in a theme: the package and the busiest thread in the theme's text colour, CCD `n` in
/// the theme's categorical colour `n` ([`palette::categorical`], UIR-29). The History CPU chart's lines and the Now CCD table's swatches both take it, so
/// a CCD has one colour on both pages. A CCD's colour follows its number, not its place in a list, because Now lists
/// every CCD of the topology and History only the charted ones.
pub fn role_colour(role: CpuRole, visuals: &Visuals) -> Color32 {
    match role {
        CpuRole::Package | CpuRole::BusiestThread => visuals.text_color(),
        CpuRole::Ccd(ccd) => palette::categorical(usize::from(ccd), visuals),
    }
}

/// "CCD 0", or "CCD 0 (V-Cache)" for the die the inventory identifies as the V-Cache die.
pub fn ccd_label(ccd: u16, vcache: bool) -> String {
    if vcache {
        format!("CCD {ccd} (V-Cache)")
    } else {
        format!("CCD {ccd}")
    }
}

/// The package and CCD of an L3 fact key, `cpu.pkgP.ccdC.l3_bytes`.
pub fn l3_key(key: &str) -> Option<(u16, u16)> {
    let rest = key.strip_prefix("cpu.pkg")?.strip_suffix(".l3_bytes")?;
    let (package, ccd) = rest.split_once(".ccd")?;
    Some((package.parse().ok()?, ccd.parse().ok()?))
}

/// The V-Cache CCD of package 0 by the inventory's L3 facts (`cpu.pkg0.ccdC.l3_bytes`, X3D-PLACEMENT): the CCD with
/// the strictly largest L3 ([`perfy_analyze::inventory::vcache_ccd`]); `None` with one CCD, symmetric sizes, a
/// missing or unreadable size, or no facts. Never assumed to be CCD 0.
pub fn vcache_ccd<'a>(items: impl IntoIterator<Item = (&'a str, &'a str)>) -> Option<u16> {
    let mut l3: Vec<(u16, Option<u64>)> = items
        .into_iter()
        .filter_map(|(key, value)| match l3_key(key)? {
            (0, ccd) => Some((ccd, value.trim().parse().ok())),
            _ => None,
        })
        .collect();
    l3.sort_by_key(|(ccd, _)| *ccd);
    l3.dedup_by_key(|(ccd, _)| *ccd);
    let sizes: Vec<Option<u64>> = l3.iter().map(|(_, size)| *size).collect();
    let at = perfy_analyze::inventory::vcache_ccd(&sizes)?;
    l3.get(at).map(|(ccd, _)| *ccd)
}

/// The reasons of Perfy's `cpu.throttle` bitmask, by bit (cpu-support.md §4.3).
const THROTTLE_REASONS: [&str; 9] = [
    "thermal limit",
    "PROCHOT",
    "power limit",
    "PL1",
    "PL2",
    "current limit",
    "VR thermal alert",
    "critical temperature",
    "turbo ratio limit (normal)",
];

/// The throttle reasons of a `cpu.throttle` value in words: "PL1, current limit"; "none" for 0; a dash for a value
/// that is no bitmask (NaN, infinite, negative, fractional or beyond 2^53); bits no reason names are counted
/// ("PL1, 2 unknown").
pub fn throttle_text(value: f64) -> String {
    const DASH: &str = "\u{2013}";
    if !value.is_finite() || value < 0.0 || value.fract() != 0.0 || value >= 9_007_199_254_740_992.0
    {
        return DASH.to_owned();
    }
    let mask = value as u64;
    if mask == 0 {
        return "none".to_owned();
    }
    let mut names: Vec<String> = THROTTLE_REASONS
        .iter()
        .enumerate()
        .filter(|(bit, _)| mask >> bit & 1 == 1)
        .map(|(_, name)| (*name).to_owned())
        .collect();
    let unknown = (mask >> THROTTLE_REASONS.len()).count_ones();
    if unknown > 0 {
        names.push(format!("{unknown} unknown"));
    }
    names.join(", ")
}

/// "P2": the mark of `package`'s processor on a machine with several processors (DEC-190).
pub fn processor_mark(package: u16) -> String {
    format!("P{}", u32::from(package) + 1)
}

/// "Processor 2": the name of `package` on a machine with several processors (DEC-190).
pub fn processor_label(package: u16) -> String {
    format!("Processor {}", u32::from(package) + 1)
}

/// "Core 5".
pub fn core_label(core: u16) -> String {
    format!("Core {core}")
}

/// "CPU 11", in Windows numbering as in Task Manager.
pub fn logical_label(lp: u16) -> String {
    format!("CPU {lp}")
}

/// The hover text of a logical processor: "CPU 11 · CCD 0 · core 5 · SMT 1"; `vcache` marks its CCD as the
/// V-Cache die ("CCD 0 (V-Cache)").
pub fn logical_tooltip(l: &Logical, vcache: bool) -> String {
    format!(
        "CPU {} \u{b7} {} \u{b7} core {} \u{b7} SMT {}",
        l.lp,
        ccd_label(l.ccd, vcache),
        l.core,
        l.smt
    )
}

/// A row-group label of the History heat strip: "CCD 0 · cores 0–7"; `vcache` marks the V-Cache die.
pub fn ccd_cores_label(ccd: &Ccd, vcache: bool) -> String {
    let head = ccd_label(ccd.ccd, vcache);
    match (ccd.cores.first(), ccd.cores.last()) {
        (Some(a), Some(b)) if a.core != b.core => {
            format!("{head} \u{b7} cores {}\u{2013}{}", a.core, b.core)
        }
        (Some(a), _) => format!("{head} \u{b7} core {}", a.core),
        _ => head,
    }
}

/// The heading of the collapsed per-core table: "Per-core details (16 cores, 32 logical processors)".
pub fn per_core_heading(t: &Topology) -> String {
    format!(
        "Per-core details ({} cores, {} logical processors)",
        t.core_count(),
        t.logical_count()
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    /// §3.1: the package and the busiest thread are neutral (the theme's text colour) and CCD 0 and CCD 1 take role
    /// colours 1 and 2, in both themes.
    #[test]
    fn role_colours_are_neutral_for_the_package_and_by_number_for_ccds() {
        for visuals in [Visuals::dark(), Visuals::light()] {
            assert_eq!(
                role_colour(CpuRole::Package, &visuals),
                visuals.text_color()
            );
            assert_eq!(
                role_colour(CpuRole::BusiestThread, &visuals),
                visuals.text_color()
            );
            assert_eq!(
                role_colour(CpuRole::Ccd(0), &visuals),
                palette::categorical(0, &visuals)
            );
            assert_eq!(
                role_colour(CpuRole::Ccd(1), &visuals),
                palette::categorical(1, &visuals)
            );
        }
        assert_ne!(
            role_colour(CpuRole::Package, &Visuals::dark()),
            role_colour(CpuRole::Package, &Visuals::light())
        );
    }
    use perfy_model::identity::EntityKey;
    use perfy_testkit::check;

    /// The topology of the machine of the gallery: 2 CCDs of 8 cores, 2 SMT siblings each, numbered as Windows
    /// numbers them (CPU 0 and 1 on core 0).
    fn keys_2x8x2() -> Vec<String> {
        let mut keys = Vec::new();
        for ccd in 0..2u16 {
            for k in 0..8u16 {
                let core = ccd * 8 + k;
                keys.push(EntityKey::cpu_core(0, ccd, core).as_str().to_owned());
                for smt in 0..2u16 {
                    let key = EntityKey::cpu_logical(0, ccd, core, core * 2 + smt);
                    keys.push(key.as_str().to_owned());
                }
            }
        }
        keys
    }

    #[test]
    fn every_level_of_cpu_key_parses() {
        assert_eq!(
            parse_entity("cpu/pkg0"),
            Some(CpuEntity::Package { package: 0 })
        );
        assert_eq!(
            parse_entity("cpu/pkg0/ccd1"),
            Some(CpuEntity::Ccd { package: 0, ccd: 1 })
        );
        assert_eq!(
            parse_entity("cpu/pkg0/ccd1/core9"),
            Some(CpuEntity::Core {
                package: 0,
                ccd: 1,
                core: 9
            })
        );
        assert_eq!(
            parse_entity("cpu/pkg0/ccd1/core9/lp19"),
            Some(CpuEntity::Logical {
                package: 0,
                ccd: 1,
                core: 9,
                lp: 19
            })
        );
    }

    #[test]
    fn other_keys_are_not_cpu_entities() {
        for key in [
            "sys",
            "cpu",
            "cpu/",
            "gpu/pkg0",
            "cpu/ccd0",
            "cpu/pkg",
            "cpu/pkgx",
            "cpu/pkg-1",
            "cpu/pkg0/core1",
            "cpu/pkg0/ccd0/core1/lp2/x",
            "cpu/pkg70000",
        ] {
            assert_eq!(parse_entity(key), None, "{key}");
        }
    }

    #[test]
    fn keys_from_the_model_constructors_round_trip() {
        check("cpu-view-key-round-trip", 500, |rng, _| {
            let n = |rng: &mut perfy_testkit::rng::Rng| rng.below(u64::from(u16::MAX) + 1) as u16;
            let (package, ccd, core, lp) = (n(rng), n(rng), n(rng), n(rng));
            let key = EntityKey::cpu_logical(package, ccd, core, lp);
            let parsed = parse_entity(key.as_str());
            let expected = CpuEntity::Logical {
                package,
                ccd,
                core,
                lp,
            };
            if parsed == Some(expected) {
                Ok(())
            } else {
                Err(format!("{} parsed as {parsed:?}", key.as_str()))
            }
        });
    }

    #[test]
    fn the_topology_orders_ccd_core_then_smt() {
        let keys = keys_2x8x2();
        let t = Topology::from_keys(keys.iter().rev().map(String::as_str));
        assert_eq!(
            (t.ccds.len(), t.core_count(), t.logical_count()),
            (2, 16, 32)
        );
        let order: Vec<u16> = t.logical().map(|l| l.lp).collect();
        assert_eq!(order, (0..32).collect::<Vec<u16>>());
        let cpu11 = t.find(11).expect("CPU 11");
        assert_eq!((cpu11.ccd, cpu11.core, cpu11.smt), (0, 5, 1));
        assert_eq!(
            logical_tooltip(&cpu11, false),
            "CPU 11 · CCD 0 · core 5 · SMT 1"
        );
        assert_eq!(
            logical_tooltip(&cpu11, true),
            "CPU 11 · CCD 0 (V-Cache) · core 5 · SMT 1"
        );
        assert_eq!(
            ccd_cores_label(&t.ccds[1], false),
            "CCD 1 · cores 8\u{2013}15"
        );
        assert_eq!(
            ccd_cores_label(&t.ccds[0], true),
            "CCD 0 (V-Cache) · cores 0\u{2013}7"
        );
        assert_eq!(
            per_core_heading(&t),
            "Per-core details (16 cores, 32 logical processors)"
        );
    }

    /// Any order of any subset of keys gives the same topology, sorted, with SMT ranks 0..n per core.
    #[test]
    fn the_topology_does_not_depend_on_key_order() {
        let all = keys_2x8x2();
        check("cpu-view-topology-order", 300, |rng, _| {
            let mut keys: Vec<&str> = all
                .iter()
                .map(String::as_str)
                .filter(|_| rng.chance(0.7))
                .collect();
            let sorted = Topology::from_keys(keys.iter().copied());
            for i in (1..keys.len()).rev() {
                keys.swap(i, rng.below(i as u64 + 1) as usize);
            }
            keys.push("sys");
            keys.push("cpu/pkg0/ccd0");
            let shuffled = Topology::from_keys(keys.iter().copied());
            if shuffled != sorted {
                return Err("the order of the keys changed the topology".to_owned());
            }
            let lps: Vec<Logical> = shuffled.logical().collect();
            let ordered = lps.windows(2).all(|w| {
                (w[0].package, w[0].ccd, w[0].core, w[0].lp)
                    < (w[1].package, w[1].ccd, w[1].core, w[1].lp)
            });
            let ranks = shuffled.ccds.iter().flat_map(|c| &c.cores).all(|k| {
                lps.iter()
                    .filter(|l| l.core == k.core)
                    .map(|l| l.smt)
                    .eq(0..k.lps.len() as u16)
            });
            if ordered && ranks {
                Ok(())
            } else {
                Err(format!("order {ordered}, SMT ranks {ranks}"))
            }
        });
    }

    /// Loads in 0-100 %, with an occasional NaN that every aggregate ignores.
    fn loads(rng: &mut perfy_testkit::rng::Rng) -> Vec<(u16, f64)> {
        let n = rng.below(40) as u16;
        (0..n)
            .map(|lp| {
                let v = if rng.chance(0.05) {
                    f64::NAN
                } else {
                    // Coarse values so that ties occur.
                    (rng.below(21) * 5) as f64
                };
                (lp, v)
            })
            .collect()
    }

    #[test]
    fn max_cpu_is_the_busiest_logical_processor_lowest_number_first() {
        check("cpu-view-busiest", 1000, |rng, _| {
            let values = loads(rng);
            let valid: Vec<(u16, f64)> = values
                .iter()
                .copied()
                .filter(|(_, v)| v.is_finite())
                .collect();
            let got = busiest(values.iter().copied());
            let expected = valid.iter().map(|(_, v)| *v).reduce(f64::max).map(|m| {
                (
                    valid.iter().find(|(_, v)| *v == m).map_or(0, |(lp, _)| *lp),
                    m,
                )
            });
            if got == expected {
                Ok(())
            } else {
                Err(format!("{values:?}: {got:?}, expected {expected:?}"))
            }
        });
    }

    #[test]
    fn means_lie_between_the_extremes_and_sums_add_up() {
        check("cpu-view-mean", 1000, |rng, _| {
            let values: Vec<f64> = loads(rng).into_iter().map(|(_, v)| v).collect();
            let valid: Vec<f64> = values.iter().copied().filter(|v| v.is_finite()).collect();
            let m = mean(values.iter().copied());
            let mm = mean_max(values.iter().copied());
            let s = sum(values.iter().copied());
            if valid.is_empty() {
                return if m.is_none() && mm.is_none() && s.is_none() {
                    Ok(())
                } else {
                    Err(format!("{values:?}: values from nothing"))
                };
            }
            let (lo, hi) = valid
                .iter()
                .fold((f64::INFINITY, f64::NEG_INFINITY), |(a, b), v| {
                    (a.min(*v), b.max(*v))
                });
            let total: f64 = valid.iter().sum();
            let m = m.ok_or("no mean")?;
            let ok = (lo..=hi).contains(&m)
                && (m - total / valid.len() as f64).abs() < 1e-9
                && mm == Some((m, hi))
                && s.is_some_and(|s| (s - total).abs() < 1e-9);
            if ok {
                Ok(())
            } else {
                Err(format!("{values:?}: mean {m}, mean_max {mm:?}, sum {s:?}"))
            }
        });
    }

    #[test]
    fn parked_counts_the_parked_flags() {
        assert_eq!(parked([1.0; 8]), (8, 8));
        assert_eq!(parked([0.0, 1.0, f64::NAN, 0.0]), (1, 3));
        assert_eq!(parked([]), (0, 0));
    }

    /// The band equals, per column, the minimum and maximum of the logical-processor envelopes (UIR-13).
    #[test]
    fn the_spread_band_spans_every_logical_processor() {
        check("cpu-view-spread", 500, |rng, _| {
            let mut envelopes: Vec<Vec<Column>> = Vec::new();
            for _ in 0..rng.below(8) {
                let mut columns = Vec::new();
                for index in 0..64u16 {
                    if !rng.chance(0.6) {
                        continue;
                    }
                    let a = rng.unit_f64() as f32 * 100.0;
                    let b = rng.unit_f64() as f32 * 100.0;
                    columns.push(Column {
                        index,
                        first: a,
                        min: a.min(b),
                        max: a.max(b),
                        last: b,
                    });
                }
                envelopes.push(columns);
            }
            let band = spread(envelopes.iter().map(Vec::as_slice));
            let indexes: BTreeSet<u16> = envelopes.iter().flatten().map(|c| c.index).collect();
            if band.iter().map(|c| c.index).collect::<BTreeSet<u16>>() != indexes
                || !band.is_sorted_by(|a, b| a.index < b.index)
            {
                return Err("the band's columns are not the columns with data".to_owned());
            }
            for col in &band {
                let here: Vec<&Column> = envelopes
                    .iter()
                    .flatten()
                    .filter(|c| c.index == col.index)
                    .collect();
                let lo = here.iter().map(|c| c.min).fold(f32::INFINITY, f32::min);
                let hi = here.iter().map(|c| c.max).fold(f32::NEG_INFINITY, f32::max);
                if (col.min, col.max) != (lo, hi) {
                    return Err(format!(
                        "column {}: {col:?}, expected {lo}..{hi}",
                        col.index
                    ));
                }
            }
            Ok(())
        });
    }

    const MIB: u64 = 1 << 20;

    fn facts(items: &[(&str, &str)]) -> CpuFacts {
        CpuFacts::from_items(items.iter().copied())
    }

    /// Group facts of `kinds` (kind, L3 MiB) for groups 0.. of package 0.
    fn group_facts(vendor: &str, kinds: &[(&str, u64)]) -> CpuFacts {
        let mut items = vec![("cpu.vendor".to_owned(), vendor.to_owned())];
        for (n, (kind, l3)) in kinds.iter().enumerate() {
            items.push((format!("cpu.pkg0.ccd{n}.kind"), (*kind).to_owned()));
            items.push((format!("cpu.pkg0.ccd{n}.l3_bytes"), (l3 * MIB).to_string()));
        }
        CpuFacts::from_items(items.iter().map(|(k, v)| (k.as_str(), v.as_str())))
    }

    /// The keys of a hybrid 8P (2 threads each) + 16E part with 4 clusters, as the collector names them.
    fn keys_13900k() -> Vec<String> {
        let mut keys = Vec::new();
        for core in 0..8u16 {
            keys.push(EntityKey::cpu_core(0, 0, core).as_str().to_owned());
            for t in 0..2u16 {
                let key = EntityKey::cpu_logical(0, 0, core, core * 2 + t);
                keys.push(key.as_str().to_owned());
            }
        }
        for e in 0..16u16 {
            let (group, core) = (1 + e / 4, 8 + e);
            keys.push(EntityKey::cpu_core(0, group, core).as_str().to_owned());
            let key = EntityKey::cpu_logical(0, group, core, 16 + e);
            keys.push(key.as_str().to_owned());
        }
        keys
    }

    fn topology_13900k() -> Topology {
        let keys = keys_13900k();
        let mut t = Topology::from_keys(keys.iter().map(String::as_str));
        t.facts = group_facts(
            "GenuineIntel",
            &[
                ("p_cores", 36),
                ("e_cluster", 36),
                ("e_cluster", 36),
                ("e_cluster", 36),
                ("e_cluster", 36),
            ],
        );
        t
    }

    /// Without facts, and with facts that name no vendor, the labels are the ones of a CPU with CCDs.
    #[test]
    fn without_facts_every_group_is_a_ccd() {
        let none = CpuFacts::default();
        assert_eq!(none.kind(0, 0), GroupKind::Ccd);
        assert_eq!(none.group_label(0, 1, None), "CCD 1");
        assert_eq!(none.group_label(0, 0, Some(0)), "CCD 0 (V-Cache)");
        assert_eq!(
            none.group_label(1, 0, Some(0)),
            "CCD 0",
            "the rule is for package 0"
        );
        assert_eq!(none.core_label(0, 0, 5), "Core 5");
        let t = Topology::from_keys(keys_2x8x2().iter().map(String::as_str));
        let cpu11 = t.find(11).expect("CPU 11");
        assert_eq!(t.tooltip(&cpu11), "CPU 11 · CCD 0 · core 5 · SMT 1");
        assert_eq!(t.group_heading(), "CCD");
        assert!(!t.is_single_group());
    }

    /// cpu-support.md §5.3: the kinds of the 13900K name its groups, cores and logical processors; "CCD" and "SMT"
    /// appear nowhere.
    #[test]
    fn the_kind_facts_name_the_groups_of_a_hybrid_intel_part() {
        let t = topology_13900k();
        let labels: Vec<String> = (0..5).map(|g| t.label(0, g)).collect();
        assert_eq!(
            labels,
            [
                "P-cores",
                "E-cores 1",
                "E-cores 2",
                "E-cores 3",
                "E-cores 4"
            ]
        );
        assert_eq!(t.core_name(0, 0, 3), "P-core 3");
        assert_eq!(t.core_name(0, 3, 12), "E-core 12");
        let (cpu5, cpu20) = (t.find(5).expect("CPU 5"), t.find(20).expect("CPU 20"));
        assert_eq!(t.tooltip(&cpu5), "CPU 5 · P-core 2 · thread 1");
        assert_eq!(t.tooltip(&cpu20), "CPU 20 · E-core 12 · cluster 2");
        assert_eq!(
            t.position(&cpu20).cell_name(20),
            "CPU 20 (E-core 12, cluster 2)"
        );
        assert_eq!(t.group_heading(), "Group");
        assert_eq!(t.group_noun(), "core group");
        let all: Vec<String> = t
            .logical()
            .map(|l| t.tooltip(&l))
            .chain((0..5).map(|g| t.label(0, g)))
            .chain(t.ccds.iter().map(|c| t.group_cores_label(c)))
            .collect();
        assert!(
            all.iter().all(|s| !s.contains("CCD") && !s.contains("SMT")),
            "{all:?}"
        );
        assert_eq!(t.group_cores_label(&t.ccds[0]), "P-cores · cores 0–7");
    }

    /// The keys of a Ryzen AI 9 HX 370 as Windows can report it: 4 Zen 5 cores (2 threads each) in the higher
    /// efficiency class, 8 Zen 5c cores (2 threads each) in the lower one.
    fn keys_hx370() -> Vec<String> {
        let mut keys = Vec::new();
        for core in 0..12u16 {
            let group = if core < 4 { 0 } else { 1 };
            keys.push(EntityKey::cpu_core(0, group, core).as_str().to_owned());
            for t in 0..2u16 {
                let key = EntityKey::cpu_logical(0, group, core, core * 2 + t);
                keys.push(key.as_str().to_owned());
            }
        }
        keys
    }

    /// BC-2752 (cpu-support.md §5.4, §7.1): an AMD part with compact cores in two efficiency classes gets the
    /// collector's `p_cores` and `e_cluster` kinds, but has no P-cores or E-cores: its groups read "Core group N",
    /// its cores "Core K" and its siblings "SMT"; they read "P-cores", "E-cores 1", "P-core 3" and "thread".
    #[test]
    fn an_amd_part_with_two_core_types_names_neutral_core_groups() {
        let keys = keys_hx370();
        let mut t = Topology::from_keys(keys.iter().map(String::as_str));
        t.facts = group_facts("AuthenticAMD", &[("p_cores", 16), ("e_cluster", 8)]);
        let labels: Vec<String> = (0..2).map(|g| t.label(0, g)).collect();
        assert_eq!(labels, ["Core group 0", "Core group 1"]);
        assert_eq!(t.core_name(0, 0, 3), "Core 3");
        assert_eq!(t.core_name(0, 1, 7), "Core 7");
        let cpu15 = t.find(15).expect("CPU 15");
        assert_eq!(t.tooltip(&cpu15), "CPU 15 · Core group 1 · core 7 · SMT 1");
        let all: Vec<String> = t
            .logical()
            .map(|l| t.tooltip(&l))
            .chain((0..2).map(|g| t.label(0, g)))
            .chain(t.ccds.iter().map(|c| t.group_cores_label(c)))
            .collect();
        assert!(
            all.iter()
                .all(|s| !s.contains("P-core") && !s.contains("E-core") && !s.contains("thread")),
            "{all:?}"
        );
        // The same kinds on Intel keep Intel's names.
        let mut intel = Topology::from_keys(keys.iter().map(String::as_str));
        intel.facts = group_facts("GenuineIntel", &[("p_cores", 16), ("e_cluster", 8)]);
        assert_eq!(intel.label(0, 0), "P-cores");
        assert_eq!(intel.label(0, 1), "E-cores 1");
    }

    /// One group: "All cores", no group level, the V-Cache fact in the name; Intel threads read "thread".
    #[test]
    fn one_group_reads_all_cores() {
        let keys: Vec<String> = keys_13900k()
            .into_iter()
            .filter(|k| k.starts_with("cpu/pkg0/ccd0/"))
            .collect();
        let mut t = Topology::from_keys(keys.iter().map(String::as_str));
        let cpu11 = t.find(11).expect("CPU 11");
        t.facts = group_facts("AuthenticAMD", &[("cores", 96)]);
        assert!(t.is_single_group());
        assert_eq!(t.label(0, 0), "All cores (V-Cache, 96 MiB L3)");
        assert_eq!(t.tooltip(&cpu11), "CPU 11 · core 5 · SMT 1");
        t.facts = group_facts("AuthenticAMD", &[("cores", 16)]);
        assert_eq!(t.label(0, 0), "All cores");
        t.facts = group_facts("GenuineIntel", &[("cores", 18)]);
        assert_eq!(t.label(0, 0), "All cores");
        assert_eq!(t.tooltip(&cpu11), "CPU 11 · core 5 · thread 1");
        assert_eq!(t.core_name(0, 0, 5), "Core 5");
        assert_eq!(t.group_cores_label(&t.ccds[0]), "All cores · cores 0–7");
    }

    /// The keys of two processors of 4 cores with 2 threads each, numbered as the collector numbers them: cores and
    /// logical processors across the machine (core 4 and CPU 8 are the first of package 1).
    fn keys_two_packages() -> Vec<String> {
        let mut keys = Vec::new();
        for core in 0..8u16 {
            let package = core / 4;
            keys.push(EntityKey::cpu_core(package, 0, core).as_str().to_owned());
            for t in 0..2u16 {
                let key = EntityKey::cpu_logical(package, 0, core, core * 2 + t);
                keys.push(key.as_str().to_owned());
            }
        }
        keys
    }

    /// The facts of `keys_two_packages` as the collector writes them: one group of all cores per package.
    fn two_package_facts() -> CpuFacts {
        CpuFacts::from_items([
            ("cpu.vendor", "GenuineIntel"),
            ("cpu.pkg0.ccd0.kind", "cores"),
            ("cpu.pkg1.ccd0.kind", "cores"),
        ])
    }

    /// DEC-190: on two processors every group and core name carries its processor's mark, the hover names the
    /// processor once, the group colours differ, and no table names the one group of each processor.
    #[test]
    fn two_processors_mark_every_group_and_core() {
        let keys = keys_two_packages();
        let t = Topology::from_keys(keys.iter().map(String::as_str))
            .with_facts(two_package_facts(), None);
        assert!(t.several_packages());
        assert_eq!(
            [t.label(0, 0), t.label(1, 0)],
            ["All cores (P1)", "All cores (P2)"]
        );
        assert_eq!(
            [t.core_name(0, 0, 3), t.core_name(1, 0, 4)],
            ["Core 3 (P1)", "Core 4 (P2)"]
        );
        let cpu9 = t.find(9).expect("CPU 9");
        assert_eq!(t.tooltip(&cpu9), "CPU 9 · P2 · core 4 · thread 1");
        assert_eq!(
            t.position(&cpu9).cell_name(9),
            "CPU 9 (P2 core 4, thread 1)"
        );
        assert_eq!([t.colour_number(0, 0), t.colour_number(1, 0)], [0, 1]);
        assert!(!t.is_single_group() && !t.names_groups());
        assert_eq!(
            [t.package_logical_count(0), t.package_logical_count(1)],
            [8, 8]
        );
    }

    /// DEC-190: the series keys alone make a machine of two processors (no inventory yet); a group fact alone does
    /// not (AGENTS.md §15: a stale or absurd fact changes no label), and one processor keeps every name unmarked.
    #[test]
    fn the_keys_alone_tell_two_processors_and_one_stays_unmarked() {
        let keys = keys_two_packages();
        let t = Topology::from_keys(keys.iter().map(String::as_str));
        assert_eq!(t.core_name(1, 0, 4), "Core 4 (P2)");
        let one: Vec<&str> = keys
            .iter()
            .map(String::as_str)
            .filter(|k| k.starts_with("cpu/pkg0/"))
            .collect();
        let t = Topology::from_keys(one).with_facts(two_package_facts(), None);
        assert!(
            !t.several_packages(),
            "a fact of package 1 without its series"
        );
        let alone = Topology::from_keys(keys_2x8x2().iter().map(String::as_str)).with_facts(
            group_facts("AuthenticAMD", &[("ccd", 32), ("ccd", 32)]),
            None,
        );
        assert!(!alone.several_packages());
        assert_eq!(alone.label(0, 1), "CCD 1");
        assert_eq!(alone.core_name(0, 1, 9), "Core 9");
        assert_eq!(alone.colour_number(0, 1), 1);
        let cpu11 = alone.find(11).expect("CPU 11");
        assert_eq!(alone.tooltip(&cpu11), "CPU 11 · CCD 0 · core 5 · SMT 1");
    }

    /// PG-08: the short label of Now's narrow group table leaves out the L3 size of a one-group V-Cache part only.
    #[test]
    fn the_short_label_leaves_out_the_l3_size_only() {
        let keys: Vec<String> = keys_13900k()
            .into_iter()
            .filter(|k| k.starts_with("cpu/pkg0/ccd0/"))
            .collect();
        let mut t = Topology::from_keys(keys.iter().map(String::as_str));
        t.facts = group_facts("AuthenticAMD", &[("cores", 96)]);
        let one = (t.label(0, 0), t.short_label(0, 0));
        t.facts = group_facts("AuthenticAMD", &[("ccd", 96), ("ccd", 32)]);
        let ccd = (t.label(0, 0), t.short_label(0, 0));
        t.facts = group_facts("GenuineIntel", &[("p_cores", 36)]);
        let intel = (t.label(0, 0), t.short_label(0, 0));
        assert_eq!(
            [one, ccd, intel],
            [
                (
                    "All cores (V-Cache, 96 MiB L3)".to_owned(),
                    "All cores (V-Cache)".to_owned()
                ),
                ("CCD 0 (V-Cache)".to_owned(), "CCD 0 (V-Cache)".to_owned()),
                ("P-cores".to_owned(), "P-cores".to_owned()),
            ]
        );
    }

    /// A missing kind reads as `ccd` on AMD (or without a vendor) and as `cores` elsewhere; a `ccd` kind on an
    /// Intel part and a kind nobody knows are a "Core group".
    #[test]
    fn a_missing_or_contradicting_kind_has_an_answer() {
        let kindless = |vendor: &'static str| {
            facts(&[("cpu.vendor", vendor), ("cpu.pkg0.ccd0.l3_bytes", "1")])
        };
        assert_eq!(kindless("AuthenticAMD").kind(0, 0), GroupKind::Ccd);
        assert_eq!(kindless("GenuineIntel").kind(0, 0), GroupKind::Cores);
        assert_eq!(kindless("HygonGenuine").kind(0, 0), GroupKind::Cores);
        assert_eq!(kindless("").kind(0, 0), GroupKind::Ccd);
        let odd = group_facts("GenuineIntel", &[("ccd", 36), ("quantum", 36), ("", 36)]);
        for (group, label) in ["Core group 0", "Core group 1", "Core group 2"]
            .into_iter()
            .enumerate()
        {
            assert_eq!(odd.group_label(0, group as u16, None), label);
        }
        assert_eq!(odd.core_label(0, 1, 7), "Core 7");
        let hygon = group_facts("HygonGenuine", &[("ccd", 16)]);
        assert_eq!(hygon.group_label(0, 0, None), "CCD 0");
    }

    /// cpu-support.md §5.4: on AMD a group with at least 64 MiB of L3 is marked, each one; no other vendor is, and
    /// without a vendor the relative rule stays.
    #[test]
    fn v_cache_marks_follow_the_l3_on_amd_only() {
        let pair = |f: &CpuFacts| (f.group_label(0, 0, None), f.group_label(0, 1, None));
        let owned = |a: &str, b: &str| (a.to_owned(), b.to_owned());
        let x3d = group_facts("AuthenticAMD", &[("ccd", 96), ("ccd", 32)]);
        assert_eq!(pair(&x3d), owned("CCD 0 (V-Cache)", "CCD 1"));
        let swapped = group_facts("AuthenticAMD", &[("ccd", 32), ("ccd", 96)]);
        assert_eq!(pair(&swapped), owned("CCD 0", "CCD 1 (V-Cache)"));
        let both = group_facts("AuthenticAMD", &[("ccd", 96), ("ccd", 96)]);
        assert_eq!(pair(&both), owned("CCD 0 (V-Cache)", "CCD 1 (V-Cache)"));
        let plain = group_facts("AuthenticAMD", &[("ccd", 32), ("ccd", 32)]);
        assert_eq!(
            plain.group_label(0, 0, Some(0)),
            "CCD 0",
            "no relative rule"
        );
        let apu = group_facts("AuthenticAMD", &[("cores", 16)]);
        assert_eq!(apu.group_label(0, 0, None), "All cores");
        let intel = group_facts("GenuineIntel", &[("p_cores", 96), ("e_cluster", 96)]);
        assert_eq!(pair(&intel), owned("P-cores", "E-cores 1"));
        assert_eq!(intel.group_label(0, 0, Some(0)), "P-cores");
        // Without a vendor: the relative rule, as before the facts existed.
        let legacy = facts(&[
            ("cpu.pkg0.ccd0.l3_bytes", "100663296"),
            ("cpu.pkg0.ccd1.l3_bytes", "33554432"),
        ]);
        assert_eq!(legacy.group_label(0, 0, Some(0)), "CCD 0 (V-Cache)");
        assert_eq!(legacy.group_label(0, 0, None), "CCD 0");
        // Unreadable or absurd sizes: no mark, no panic.
        for l3 in ["garbage", "", "-1", "1e9", "99999999999999999999999"] {
            let f = facts(&[
                ("cpu.vendor", "AuthenticAMD"),
                ("cpu.pkg0.ccd0.kind", "cores"),
                ("cpu.pkg0.ccd0.l3_bytes", l3),
            ]);
            assert_eq!(f.group_label(0, 0, None), "All cores", "{l3}");
        }
        let huge = facts(&[
            ("cpu.vendor", "AuthenticAMD"),
            ("cpu.pkg0.ccd0.kind", "cores"),
            ("cpu.pkg0.ccd0.l3_bytes", "18446744073709551615"),
        ]);
        assert!(
            huge.group_label(0, 0, None)
                .starts_with("All cores (V-Cache")
        );
    }

    #[test]
    fn throttle_reasons_read_in_words() {
        assert_eq!(throttle_text(0.0), "none");
        assert_eq!(throttle_text(8.0), "PL1");
        assert_eq!(throttle_text(40.0), "PL1, current limit");
        assert_eq!(throttle_text(2.0), "PROCHOT");
        assert_eq!(throttle_text(1024.0), "1 unknown");
        for absurd in [f64::NAN, f64::INFINITY, -1.0, 0.5, 1e300] {
            assert_eq!(throttle_text(absurd), "–", "{absurd}");
        }
    }

    #[test]
    fn labels_use_the_shared_terms() {
        assert_eq!(ccd_label(0, true), "CCD 0 (V-Cache)");
        // The V-Cache CCD comes from the L3 facts, on either position, and only when one CCD has the larger L3.
        let facts = |a: &'static str, b: &'static str| {
            [
                ("cpu.pkg0.ccd0.l3_bytes", a),
                ("cpu.pkg0.ccd1.l3_bytes", b),
                ("cpu.name", "AMD Ryzen 9 9950X3D 16-Core Processor"),
            ]
        };
        assert_eq!(vcache_ccd(facts("100663296", "33554432")), Some(0));
        assert_eq!(vcache_ccd(facts("33554432", "100663296")), Some(1));
        assert_eq!(vcache_ccd(facts("33554432", "33554432")), None, "symmetric");
        assert_eq!(vcache_ccd(facts("100663296", "garbage")), None);
        assert_eq!(vcache_ccd([("cpu.pkg0.ccd0.l3_bytes", "100663296")]), None);
        assert_eq!(vcache_ccd([]), None);
        assert_eq!(l3_key("cpu.pkg1.ccd3.l3_bytes"), Some((1, 3)));
        assert_eq!(l3_key("cpu.pkg0.ccd0.l2_bytes"), None);
        assert_eq!(ccd_label(1, false), "CCD 1");
        assert_eq!(core_label(5), "Core 5");
        assert_eq!(logical_label(11), "CPU 11");
        assert_ne!(MAX_CPU, BUSIEST_THREAD);
        assert!(UTILITY_TOOLTIP.ends_with("Task Manager shows Utility."));
    }
}
