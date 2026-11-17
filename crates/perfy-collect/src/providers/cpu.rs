//! CPU provider (docs/design/sensors.md sections 3.1 and 3.2): load and clocks from one persistent PDH query on
//! `Processor Information(*)` (English counter names, binary doubles), parked flags from CPU sets, entity keys
//! `cpu/pkgP/ccdC/coreK/lpN` from the topology.
//!
//! Stored granularity (sensors.md section 3.1): per logical processor `cpu.busy` and `cpu.parked`; per core
//! `cpu.freq.actual` (maximum of the SMT siblings) and `cpu.freq.effective`; per CCD and per package the means of
//! busy, utility, privileged, DPC, interrupt, performance and actual frequency; per package the performance limit
//! (minimum) and its flags (OR), when the system has those counters.
//!
//! Every PDH counter used here is a rate: the first sample after construction or resume is invalid with RESET
//! (bug class BC-02), never zero.
//!
//! The `Processor Information` instances are named `A,B`; on a machine with several processor groups or NUMA nodes
//! the pair may be (group, number in the group), (NUMA node, index in the node) or (NUMA node, number in the group),
//! which Windows does not document (PG-07). [`InstanceMap::choose`] takes the scheme under which the baseline's
//! names map every processor once; before, "0,64" was refused and a second node's "1,x" matched no processor.
//!
//! Busy comes from the raw `% Processor Time` data (idle time and timestamp, 100 ns): busy = 1 - Δidle / Δtime.
//! Idle time is accounted at timer-tick granularity (15.6 ms) and can exceed the elapsed time on a nearly idle
//! processor; PDH then marks the formatted item invalid (BC-23), which made idle processors SOURCE_ERROR. The
//! raw ratio is clamped to 0-1 and flagged CLAMPED instead. The factory performs the baseline collection, so the name-table cost of the
//! first query (about 130 ms) is not paid inside a tick.

use super::{Slots, desc, percent_to_unit_ratio, res, unavailable};
use crate::provider::{Cadence, FrameWriter, Provider, ProviderError, RuntimeEvent, TickCtx};
use perfy_model::frame::SampleFlags;
use perfy_model::identity::{EntityKey, SeriesDesc, SeriesKind};
use perfy_model::status::ReasonCode;
use perfy_model::units::Unit;
use perfy_win::{cpu, pdh};
use std::collections::{HashMap, HashSet};

/// Source name of every series of this provider.
pub const SOURCE: &str = "pdh-cpu";

/// The PDH counters, in reading order (`C_*` are their positions).
const COUNTERS: [&str; 7] = [
    "\\Processor Information(*)\\% Processor Time",
    "\\Processor Information(*)\\% Processor Utility",
    "\\Processor Information(*)\\% Privileged Time",
    "\\Processor Information(*)\\% DPC Time",
    "\\Processor Information(*)\\% Interrupt Time",
    "\\Processor Information(*)\\% Processor Performance",
    "\\Processor Information(*)\\Processor Frequency",
];
const C_TIME: usize = 0;
const C_UTILITY: usize = 1;
const C_PRIVILEGED: usize = 2;
const C_DPC: usize = 3;
const C_INTERRUPT: usize = 4;
const C_PERFORMANCE: usize = 5;
const C_FREQUENCY: usize = 6;

/// The performance-limit counters (cpu-support.md §4.1 and §4.3), optional: a system without them still gets every
/// other series. Recorded for Explain and tester reports only (check T4); no tag reads them yet.
const LIMIT_COUNTERS: [&str; 2] = [
    "\\Processor Information(*)\\% Performance Limit",
    "\\Processor Information(*)\\Performance Limit Flags",
];

/// Metrics stored per CCD and per package, in series order.
const GROUP_METRICS: [(&str, Unit, f64); 7] = [
    ("cpu.busy", Unit::Ratio, res::RATIO),
    ("cpu.utility", Unit::Ratio, res::RATIO),
    ("cpu.privileged", Unit::Ratio, res::RATIO),
    ("cpu.dpc", Unit::Ratio, res::RATIO),
    ("cpu.interrupt", Unit::Ratio, res::RATIO),
    ("cpu.performance", Unit::Ratio, res::RATIO),
    ("cpu.freq.actual", Unit::Hertz, res::CLOCK_HZ),
];

// ---------------------------------------------------------------------------------------------------------------
// Topology

/// One logical processor: its OS identity (group, number in group) and its place in the entity tree.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct LogicalProcessor {
    pub group: u16,
    pub number: u8,
    /// Global index, in (group, number) order: the `lpN` of the entity key.
    pub index: u16,
    /// Position in `Layout::cores`.
    pub core: usize,
    pub ccd: u16,
    pub package: u16,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct CoreInfo {
    /// Global core index, in order of the first logical processor: the `coreK` of the entity key.
    pub index: u16,
    pub ccd: u16,
    pub package: u16,
    /// Positions in `Layout::lps`.
    pub lps: Vec<usize>,
}

/// What a core group (`cpu/pkgP/ccdC`, cpu-support.md CS-D1) is; its fact value (`cpu.pkgP.ccdC.kind`, §5.2) is
/// [`GroupKind::fact`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum GroupKind {
    /// One die (or L3) of several in the package: an AMD CCD.
    Ccd,
    /// The only group of its package: a monolithic or single-CCD part, or Intel without E-cores.
    Cores,
    /// The cores of the highest EfficiencyClass of a partition with several classes (Intel P-cores).
    PCores,
    /// The cores of a lower class that share one level-2 cache (an Intel E-core cluster).
    ECluster,
    /// A package (not a core group; no fact).
    Package,
}

impl GroupKind {
    pub(crate) fn fact(self) -> Option<&'static str> {
        match self {
            GroupKind::Ccd => Some("ccd"),
            GroupKind::Cores => Some("cores"),
            GroupKind::PCores => Some("p_cores"),
            GroupKind::ECluster => Some("e_cluster"),
            GroupKind::Package => None,
        }
    }
}

/// A group of logical processors that gets aggregate series: a core group (`ccdC`) or a package.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Group {
    pub entity: EntityKey,
    pub lps: Vec<usize>,
    pub cores: Vec<usize>,
    pub kind: GroupKind,
    /// The EfficiencyClass of the group's cores (a package: the highest of its groups).
    pub efficiency_class: u8,
}

/// The entity tree of the CPU, from `GetLogicalProcessorInformationEx`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Layout {
    pub lps: Vec<LogicalProcessor>,
    pub cores: Vec<CoreInfo>,
    pub ccds: Vec<Group>,
    pub packages: Vec<Group>,
}

/// (group, number) of every bit set in the masks, sorted.
fn members(masks: &[cpu::GroupMask]) -> Vec<(u16, u8)> {
    let mut v: Vec<(u16, u8)> = masks
        .iter()
        .flat_map(|m| {
            (0u8..64)
                .filter(move |b| m.mask & (1u64 << b) != 0)
                .map(move |b| (m.group, b))
        })
        .collect();
    v.sort_unstable();
    v.dedup();
    v
}

/// Non-empty member sets sorted by their first member.
fn sorted_sets<'a>(sets: impl Iterator<Item = &'a [cpu::GroupMask]>) -> Vec<Vec<(u16, u8)>> {
    let mut v: Vec<Vec<(u16, u8)>> = sets.map(members).filter(|s| !s.is_empty()).collect();
    v.sort();
    v
}

impl Layout {
    /// Builds the entity tree with the grouping rule of cpu-support.md §5.1. Packages are numbered in order of
    /// their first logical processor and cores globally in the same order (the core rank). Each package is
    /// partitioned by die when die records cover every logical processor, else by unified L3 cache, else not at
    /// all; within a partition whose cores have several EfficiencyClass values, the highest class forms one group
    /// and each lower class one group per shared level-2 cache. Groups (`ccdC`) are numbered within their package
    /// in order of their lowest logical processor. On a part with one class this gives one group per die, as
    /// before.
    pub(crate) fn from_topology(t: &cpu::Topology) -> Result<Layout, String> {
        let cores = sorted_sets(t.cores.iter().map(|c| c.processors.as_slice()));
        let mut all: Vec<(u16, u8)> = cores.iter().flatten().copied().collect();
        all.sort_unstable();
        let total = all.len();
        all.dedup();
        if all.is_empty() {
            return Err("the topology lists no logical processor".to_owned());
        }
        if all.len() != total {
            return Err("a logical processor belongs to two cores".to_owned());
        }
        if all.len() > usize::from(u16::MAX) || cores.len() > usize::from(u16::MAX) {
            return Err("too many logical processors".to_owned());
        }
        let position: HashMap<(u16, u8), usize> =
            all.iter().enumerate().map(|(i, m)| (*m, i)).collect();

        let packages = sorted_sets(t.packages.iter().map(Vec::as_slice));
        let package_of = |m: &(u16, u8)| -> u16 {
            packages
                .iter()
                .position(|s| s.binary_search(m).is_ok())
                .and_then(|p| u16::try_from(p).ok())
                .unwrap_or(0)
        };
        // Step 1 (cpu-support.md §5.1): partitions by die when die records cover every processor, else by unified
        // L3, else none (one partition per package).
        let mut partitions = sorted_sets(t.dies.iter().map(Vec::as_slice));
        let covers = |sets: &[Vec<(u16, u8)>]| {
            all.iter()
                .all(|m| sets.iter().any(|s| s.binary_search(m).is_ok()))
        };
        if !covers(&partitions) {
            partitions = sorted_sets(
                t.caches
                    .iter()
                    .filter(|c| c.level == 3 && c.cache_type == 0)
                    .map(|c| c.processors.as_slice()),
            );
            if !covers(&partitions) {
                partitions = Vec::new();
            }
        }
        let l2s = sorted_sets(
            t.caches
                .iter()
                .filter(|c| c.level == 2 && c.cache_type == 0)
                .map(|c| c.processors.as_slice()),
        );
        let first_set = |sets: &[Vec<(u16, u8)>], m: &(u16, u8)| -> Option<usize> {
            sets.iter().position(|s| s.binary_search(m).is_ok())
        };
        // EfficiencyClass of each core record, by its first processor (the key of `cores`).
        let class_of: HashMap<(u16, u8), u8> = t
            .cores
            .iter()
            .filter_map(|c| Some((*members(&c.processors).first()?, c.efficiency_class)))
            .collect();

        // Steps 2 and 3: the group key of each core is (package, partition, class) and, for a lower class of a
        // partition with several classes, the level-2 cache its first processor shares; groups are numbered within
        // their package by their lowest logical processor. No decision uses the processor numbering (step 4).
        let placed: Vec<(u16, Option<usize>, u8, usize)> = cores
            .iter()
            .map(|members| {
                let m = members.first().copied().unwrap_or((0, 0));
                (
                    package_of(&m),
                    first_set(&partitions, &m),
                    class_of.get(&m).copied().unwrap_or(0),
                    position.get(&m).copied().unwrap_or(0),
                )
            })
            .collect();
        // Per (package, partition): the highest class and whether the classes differ.
        let mut top_class: HashMap<(u16, Option<usize>), (u8, bool)> = HashMap::new();
        for &(package, partition, class, _) in &placed {
            top_class
                .entry((package, partition))
                .and_modify(|(top, mixed)| {
                    *mixed |= *top != class;
                    *top = (*top).max(class);
                })
                .or_insert((class, false));
        }
        let mut partitions_per_package: HashMap<u16, usize> = HashMap::new();
        for (package, _) in top_class.keys() {
            let n = partitions_per_package.entry(*package).or_insert(0);
            *n = n.saturating_add(1);
        }
        type Key = (u16, Option<usize>, u8, Option<Option<usize>>);
        // (key, lowest logical processor, kind)
        let mut keys: Vec<(Key, usize, GroupKind)> = Vec::new();
        let mut core_key: Vec<Key> = Vec::with_capacity(cores.len());
        for (members, &(package, partition, class, first)) in cores.iter().zip(&placed) {
            let (top, mixed) = top_class
                .get(&(package, partition))
                .copied()
                .unwrap_or((class, false));
            let l2 =
                (mixed && class < top).then(|| members.first().and_then(|m| first_set(&l2s, m)));
            let key = (package, partition, class, l2);
            let kind = match (mixed, class == top) {
                (true, true) => GroupKind::PCores,
                (true, false) => GroupKind::ECluster,
                _ if partitions_per_package.get(&package).copied().unwrap_or(1) > 1 => {
                    GroupKind::Ccd
                }
                _ => GroupKind::Cores,
            };
            match keys.iter_mut().find(|(k, _, _)| *k == key) {
                Some((_, lowest, _)) => *lowest = (*lowest).min(first),
                None => keys.push((key, first, kind)),
            }
            core_key.push(key);
        }
        keys.sort_by_key(|(k, lowest, _)| (k.0, *lowest));
        // (key, number within the package, kind)
        let mut numbered: Vec<(Key, u16, GroupKind)> = Vec::with_capacity(keys.len());
        let mut per_package: HashMap<u16, u16> = HashMap::new();
        for &(key, _, kind) in &keys {
            let n = per_package.entry(key.0).or_insert(0);
            numbered.push((key, *n, kind));
            *n = n.saturating_add(1);
        }

        let mut lps: Vec<LogicalProcessor> = all
            .iter()
            .enumerate()
            .map(|(i, m)| LogicalProcessor {
                group: m.0,
                number: m.1,
                index: u16::try_from(i).unwrap_or(u16::MAX),
                core: 0,
                ccd: 0,
                package: package_of(m),
            })
            .collect();
        let mut core_infos = Vec::with_capacity(cores.len());
        for (k, members) in cores.iter().enumerate() {
            let lp_positions: Vec<usize> = members
                .iter()
                .filter_map(|m| position.get(m).copied())
                .collect();
            let (package, ccd) = core_key
                .get(k)
                .and_then(|key| numbered.iter().find(|g| g.0 == *key))
                .map_or((0, 0), |g| (g.0.0, g.1));
            for &i in &lp_positions {
                if let Some(lp) = lps.get_mut(i) {
                    lp.core = k;
                    lp.package = package;
                    lp.ccd = ccd;
                }
            }
            core_infos.push(CoreInfo {
                index: u16::try_from(k).unwrap_or(u16::MAX),
                ccd,
                package,
                lps: lp_positions,
            });
        }

        let ccds = numbered
            .iter()
            .map(|&(key, c, kind)| {
                let p = key.0;
                Group {
                    entity: EntityKey::cpu_ccd(p, c),
                    lps: (0..lps.len())
                        .filter(|&i| lps.get(i).is_some_and(|l| (l.package, l.ccd) == (p, c)))
                        .collect(),
                    cores: (0..core_infos.len())
                        .filter(|&k| {
                            core_infos
                                .get(k)
                                .is_some_and(|c2| (c2.package, c2.ccd) == (p, c))
                        })
                        .collect(),
                    kind,
                    efficiency_class: key.2,
                }
            })
            .collect();
        let mut package_keys: Vec<u16> = lps.iter().map(|l| l.package).collect();
        package_keys.sort_unstable();
        package_keys.dedup();
        let package_groups = package_keys
            .iter()
            .map(|&p| Group {
                entity: EntityKey::cpu_package(p),
                lps: (0..lps.len())
                    .filter(|&i| lps.get(i).is_some_and(|l| l.package == p))
                    .collect(),
                cores: (0..core_infos.len())
                    .filter(|&k| core_infos.get(k).is_some_and(|c2| c2.package == p))
                    .collect(),
                kind: GroupKind::Package,
                efficiency_class: numbered
                    .iter()
                    .filter(|g| g.0.0 == p)
                    .map(|g| g.0.2)
                    .max()
                    .unwrap_or(0),
            })
            .collect();
        lps.shrink_to_fit();
        Ok(Layout {
            lps,
            cores: core_infos,
            ccds,
            packages: package_groups,
        })
    }

    pub(crate) fn lp_entity(&self, i: usize) -> Option<EntityKey> {
        let lp = self.lps.get(i)?;
        let core = self.cores.get(lp.core)?;
        Some(EntityKey::cpu_logical(
            lp.package, lp.ccd, core.index, lp.index,
        ))
    }

    pub(crate) fn core_entity(&self, k: usize) -> Option<EntityKey> {
        let c = self.cores.get(k)?;
        Some(EntityKey::cpu_core(c.package, c.ccd, c.index))
    }

    /// Position in `lps` by (group, number in group).
    pub(crate) fn lookup(&self) -> HashMap<(u16, u8), usize> {
        self.lps
            .iter()
            .enumerate()
            .map(|(i, l)| ((l.group, l.number), i))
            .collect()
    }

    /// The size of the largest unified cache of `level` that one of the logical processors `lps` (positions in
    /// `lps`) shares; `None` when the topology lists none.
    fn cache_bytes(&self, t: &cpu::Topology, level: u8, lps: &[usize]) -> Option<u64> {
        let caches: Vec<(Vec<(u16, u8)>, u64)> = t
            .caches
            .iter()
            .filter(|c| c.level == level && c.cache_type == 0)
            .map(|c| (members(&c.processors), u64::from(c.size_bytes)))
            .collect();
        lps.iter()
            .filter_map(|&i| self.lps.get(i))
            .flat_map(|lp| {
                caches
                    .iter()
                    .filter(move |(m, _)| m.binary_search(&(lp.group, lp.number)).is_ok())
                    .map(|(_, s)| *s)
            })
            .max()
    }

    /// The facts of each core group (cpu-support.md §5.2), in `ccds` order. The L3 is the largest unified level-3
    /// cache a logical processor of the group shares (X3D-PLACEMENT: the V-Cache CCD reports the larger one, 96 MiB
    /// against 32 MiB on a 9950X3D); the L2 is the one of the group's first core: the cluster's shared L2 for an
    /// E-core cluster, one core's own L2 otherwise. `None` when the topology lists no such cache.
    pub(crate) fn group_facts(&self, t: &cpu::Topology) -> Vec<GroupFacts> {
        self.ccds
            .iter()
            .map(|g| GroupFacts {
                entity: g.entity.clone(),
                kind: g.kind,
                efficiency_class: g.efficiency_class,
                cores: g.cores.len(),
                lps: g.lps.len(),
                l2_bytes: g
                    .cores
                    .first()
                    .and_then(|&k| self.cores.get(k))
                    .and_then(|c| self.cache_bytes(t, 2, &c.lps)),
                l3_bytes: self.cache_bytes(t, 3, &g.lps),
            })
            .collect()
    }

    /// Whether the cores have more than one EfficiencyClass (`cpu.hybrid`).
    pub(crate) fn hybrid(&self) -> bool {
        let mut classes = self.ccds.iter().map(|g| g.efficiency_class);
        let first = classes.next();
        classes.any(|c| Some(c) != first)
    }

    /// Whether a core has two or more logical processors (`cpu.smt`).
    pub(crate) fn smt(&self) -> bool {
        self.cores.iter().any(|c| c.lps.len() >= 2)
    }
}

/// The facts of one core group (`cpu.pkgP.ccdC.*`, cpu-support.md §5.2).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct GroupFacts {
    pub entity: EntityKey,
    pub kind: GroupKind,
    pub efficiency_class: u8,
    pub cores: usize,
    pub lps: usize,
    pub l2_bytes: Option<u64>,
    pub l3_bytes: Option<u64>,
}

// ---------------------------------------------------------------------------------------------------------------
// PDH instances and derivations

/// A `Processor Information` instance name: `A,B`, `A,_Total` or `_Total`. What `A` and `B` name depends on the
/// machine ([`Scheme`], PG-07): Windows documents neither the (processor group, number in the group) reading nor
/// the (NUMA node, ...) one for machines with several groups or nodes, and with one group and one node they agree.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Instance {
    Pair(u16, u32),
    GroupTotal(u16),
    Total,
    Other,
}

pub(crate) fn parse_instance(name: &str) -> Instance {
    if name == "_Total" {
        return Instance::Total;
    }
    let Some((a, b)) = name.split_once(',') else {
        return Instance::Other;
    };
    // Digits only: no sign, no space, no second comma.
    let digits = |s: &str| !s.is_empty() && s.bytes().all(|c| c.is_ascii_digit());
    if !digits(a) {
        return Instance::Other;
    }
    let Ok(first) = a.parse::<u16>() else {
        return Instance::Other;
    };
    if b == "_Total" {
        return Instance::GroupTotal(first);
    }
    if !digits(b) {
        return Instance::Other;
    }
    match b.parse::<u32>() {
        Ok(second) => Instance::Pair(first, second),
        Err(_) => Instance::Other,
    }
}

/// How the instance pairs `A,B` name the logical processors (PG-07).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Scheme {
    /// (processor group, number in the group): the reading of every machine with one group and one node.
    Group,
    /// (NUMA node, index of the processor among the node's processors in (group, number) order).
    NodeIndex,
    /// (NUMA node, number in the group).
    NodeNumber,
}

impl Scheme {
    /// The schemes in the order a tie is decided.
    const ALL: [Scheme; 3] = [Scheme::Group, Scheme::NodeIndex, Scheme::NodeNumber];
}

/// The positions in the layout of the processors the instance pairs name, under one [`Scheme`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct InstanceMap {
    pub scheme: Scheme,
    map: HashMap<(u16, u32), usize>,
}

impl InstanceMap {
    /// The pairs of `scheme` over `layout` (the NUMA nodes from `nodes`); a pair two processors would take (a scheme
    /// that does not fit the machine) names neither.
    fn of(scheme: Scheme, layout: &Layout, nodes: &[(u32, Vec<cpu::GroupMask>)]) -> InstanceMap {
        let position = layout.lookup();
        let mut pairs: Vec<((u16, u32), usize)> = Vec::new();
        match scheme {
            Scheme::Group => {
                for (i, lp) in layout.lps.iter().enumerate() {
                    pairs.push(((lp.group, u32::from(lp.number)), i));
                }
            }
            Scheme::NodeIndex | Scheme::NodeNumber => {
                for (node, masks) in nodes {
                    let Ok(node) = u16::try_from(*node) else {
                        continue;
                    };
                    for ((group, number), k) in members(masks).into_iter().zip(0u32..) {
                        let Some(&i) = position.get(&(group, number)) else {
                            continue;
                        };
                        let second = match scheme {
                            Scheme::NodeIndex => k,
                            _ => u32::from(number),
                        };
                        pairs.push(((node, second), i));
                    }
                }
            }
        }
        let mut map: HashMap<(u16, u32), usize> = HashMap::new();
        let mut twice: Vec<(u16, u32)> = Vec::new();
        for (pair, i) in pairs {
            if map.insert(pair, i).is_some_and(|j| j != i) {
                twice.push(pair);
            }
        }
        for pair in twice {
            map.remove(&pair);
        }
        InstanceMap { scheme, map }
    }

    /// The (group, number) reading, for a provider that has not seen the instance names yet.
    pub(crate) fn by_group(layout: &Layout) -> InstanceMap {
        InstanceMap::of(Scheme::Group, layout, &[])
    }

    /// The scheme the instance `names` follow: the first of [`Scheme::ALL`] under which every pair names a distinct
    /// processor and every processor is named; else the one under which the most pairs name distinct processors
    /// (ties in [`Scheme::ALL`] order). A processor no pair names gets no value, as before.
    pub(crate) fn choose<'a>(
        names: impl IntoIterator<Item = &'a str>,
        layout: &Layout,
        t: &cpu::Topology,
    ) -> InstanceMap {
        let pairs: Vec<(u16, u32)> = names
            .into_iter()
            .filter_map(|n| match parse_instance(n) {
                Instance::Pair(a, b) => Some((a, b)),
                _ => None,
            })
            .collect();
        let mut best: Option<(usize, InstanceMap)> = None;
        for scheme in Scheme::ALL {
            let m = InstanceMap::of(scheme, layout, &t.numa_nodes);
            let mut seen: HashSet<usize> = HashSet::new();
            for p in &pairs {
                if let Some(&i) = m.map.get(p) {
                    seen.insert(i);
                }
            }
            let mapped = seen.len();
            if mapped == pairs.len() && mapped == layout.lps.len() {
                return m;
            }
            if best.as_ref().is_none_or(|(n, _)| mapped > *n) {
                best = Some((mapped, m));
            }
        }
        best.map_or_else(|| InstanceMap::by_group(layout), |(_, m)| m)
    }

    /// The position in the layout of the processor the instance `name` names, if any.
    pub(crate) fn position(&self, name: &str) -> Option<usize> {
        match parse_instance(name) {
            Instance::Pair(a, b) => self.map.get(&(a, b)).copied(),
            _ => None,
        }
    }

    /// The processors this map names.
    #[cfg(test)]
    pub(crate) fn len(&self) -> usize {
        self.map.len()
    }
}

/// The values of one counter array per logical processor (layout order); `None` for an absent instance or an
/// item whose status is not valid.
pub(crate) fn per_lp(map: &InstanceMap, n: usize, samples: &pdh::Samples) -> Vec<Option<f64>> {
    let mut out = vec![None; n];
    for s in samples {
        if let Some(slot) = map.position(s.instance).and_then(|i| out.get_mut(i)) {
            *slot = (s.is_valid() && s.value.is_finite()).then_some(s.value);
        }
    }
    out
}

/// Raw `% Processor Time` reading of one logical processor: (idle time, timestamp), both in 100 ns units.
pub(crate) type RawTime = (i64, i64);

/// Raw readings per logical processor (layout order); `None` for an absent instance or a non-valid item.
pub(crate) fn raw_per_lp(
    map: &InstanceMap,
    n: usize,
    samples: &pdh::RawSamples,
) -> Vec<Option<RawTime>> {
    let mut out = vec![None; n];
    for s in samples {
        if let Some(slot) = map.position(s.instance).and_then(|i| out.get_mut(i)) {
            *slot = s.is_valid().then_some((s.value.first, s.value.second));
        }
    }
    out
}

/// Busy percentage between two raw readings, 100 × (1 − Δidle / Δtime), not clamped ([`derive`] clamps it
/// to 0-1 and flags CLAMPED). Idle time is accounted at timer-tick granularity: it exceeds the elapsed time on
/// a nearly idle processor and sometimes steps back (measured: 20 of 6,800 intervals of 150 ms to 1 s), so a
/// small decrease is a clamped 100 %, not an error. `None` without a baseline, with Δtime ≤ 0, or with a
/// decrease larger than the interval (a counter reset).
pub(crate) fn busy_percent(prev: Option<RawTime>, cur: Option<RawTime>) -> Option<f64> {
    let ((idle0, t0), (idle1, t1)) = (prev?, cur?);
    let d_time = t1.checked_sub(t0).filter(|&d| d > 0)?;
    let d_idle = idle1
        .checked_sub(idle0)
        .filter(|&d| d.checked_add(d_time).is_some_and(|s| s >= 0))?;
    Some(100.0 * (1.0 - d_idle as f64 / d_time as f64))
}

/// Positions of the series in `describe()`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SeriesIndex {
    pub lp_busy: Vec<usize>,
    pub lp_parked: Vec<usize>,
    pub core_actual: Vec<usize>,
    pub core_effective: Vec<usize>,
    /// First series of each CCD, then of each package; `GROUP_METRICS` follow in order.
    pub groups: Vec<usize>,
    /// `cpu.performance.limit` and `cpu.performance.limit.flags` per package (empty without their counter).
    pub limit: Vec<usize>,
    pub limit_flags: Vec<usize>,
}

impl SeriesIndex {
    /// Every series fed by PDH (all but the parked flags).
    fn pdh_series(&self) -> impl Iterator<Item = usize> + '_ {
        self.lp_busy
            .iter()
            .chain(&self.core_actual)
            .chain(&self.core_effective)
            .copied()
            .chain(
                self.groups
                    .iter()
                    .flat_map(|&g| (0..GROUP_METRICS.len()).map(move |m| g + m)),
            )
            .chain(self.limit.iter().chain(&self.limit_flags).copied())
    }
}

/// Series descriptions and their index, in a fixed order: per logical processor busy and parked, per core actual
/// and effective frequency, the group metrics of each CCD and each package, then per package the performance limit
/// and its flags for each of the two counters that `limits` says exist (appended last, so the other series keep
/// their positions).
pub(crate) fn describe_layout(
    layout: &Layout,
    limits: [bool; 2],
) -> Result<(Vec<SeriesDesc>, SeriesIndex), ProviderError> {
    let mut series = Vec::new();
    let mut index = SeriesIndex {
        lp_busy: Vec::new(),
        lp_parked: Vec::new(),
        core_actual: Vec::new(),
        core_effective: Vec::new(),
        groups: Vec::new(),
        limit: Vec::new(),
        limit_flags: Vec::new(),
    };
    let missing = || ProviderError::Unavailable {
        reason: ReasonCode::NotSupported,
        detail: "inconsistent CPU layout".to_owned(),
    };
    for i in 0..layout.lps.len() {
        let e = layout.lp_entity(i).ok_or_else(missing)?;
        index.lp_busy.push(series.len());
        series.push(desc(
            "cpu.busy",
            e.clone(),
            SOURCE,
            Unit::Ratio,
            SeriesKind::Gauge,
            res::RATIO,
        )?);
        index.lp_parked.push(series.len());
        series.push(desc(
            "cpu.parked",
            e,
            SOURCE,
            Unit::Count,
            SeriesKind::State,
            res::STATE,
        )?);
    }
    for k in 0..layout.cores.len() {
        let e = layout.core_entity(k).ok_or_else(missing)?;
        index.core_actual.push(series.len());
        series.push(desc(
            "cpu.freq.actual",
            e.clone(),
            SOURCE,
            Unit::Hertz,
            SeriesKind::Gauge,
            res::CLOCK_HZ,
        )?);
        index.core_effective.push(series.len());
        series.push(desc(
            "cpu.freq.effective",
            e,
            SOURCE,
            Unit::Hertz,
            SeriesKind::Gauge,
            res::CLOCK_HZ,
        )?);
    }
    for g in layout.ccds.iter().chain(&layout.packages) {
        index.groups.push(series.len());
        for (metric, unit, lsb) in GROUP_METRICS {
            series.push(desc(
                metric,
                g.entity.clone(),
                SOURCE,
                unit,
                SeriesKind::Gauge,
                lsb,
            )?);
        }
    }
    let [limit, flags] = limits;
    for g in &layout.packages {
        if limit {
            index.limit.push(series.len());
            series.push(desc(
                "cpu.performance.limit",
                g.entity.clone(),
                SOURCE,
                Unit::Ratio,
                SeriesKind::Gauge,
                res::RATIO,
            )?);
        }
        if flags {
            index.limit_flags.push(series.len());
            series.push(desc(
                "cpu.performance.limit.flags",
                g.entity.clone(),
                SOURCE,
                Unit::Count,
                SeriesKind::State,
                res::STATE,
            )?);
        }
    }
    Ok((series, index))
}

/// Fills the package limit series from `% Performance Limit` and `Performance Limit Flags` per logical processor
/// (layout order, raw PDH values; sensors.md section 3.1). The limit is the minimum over the package's processors,
/// as a ratio and not clamped (the runtime's plausibility check flags a value outside 0-105 %); the flags are the
/// OR over the processors of the values that are whole numbers in 0..=u32::MAX (any other value is nonsense and
/// counts as missing). Either is ESTIMATED when a processor has no value, and invalid when none has one.
pub(crate) fn derive_limits(
    layout: &Layout,
    index: &SeriesIndex,
    limit: &[Option<f64>],
    flags: &[Option<f64>],
    slots: &mut Slots,
) {
    for (g, &s) in layout.packages.iter().zip(&index.limit) {
        let min = max_available(
            g.lps
                .iter()
                .map(|&i| limit.get(i).copied().flatten().map(|v| -v)),
        );
        if let Some((v, f)) = min {
            slots.put_flagged(s, -v / 100.0, f);
        }
    }
    for (g, &s) in layout.packages.iter().zip(&index.limit_flags) {
        let (mut or, mut any, mut missing) = (0u32, false, false);
        for &i in &g.lps {
            match flags.get(i).copied().flatten().and_then(whole_u32) {
                Some(v) => {
                    or |= v;
                    any = true;
                }
                None => missing = true,
            }
        }
        if any {
            let f = if missing {
                SampleFlags::ESTIMATED
            } else {
                SampleFlags::NONE
            };
            slots.put_flagged(s, f64::from(or), f);
        }
    }
}

/// A finite whole number in 0..=u32::MAX.
fn whole_u32(v: f64) -> Option<u32> {
    (v.is_finite() && v.fract() == 0.0 && (0.0..=f64::from(u32::MAX)).contains(&v))
        .then_some(v as u32)
}

/// Fills the PDH-fed slots from per-logical-processor readings (`readings[C_*][lp]`, raw PDH percentages and
/// MHz). Derivations (sensors.md section 3.1): actual frequency = `Processor Frequency` × `% Processor
/// Performance` / 100; per core the maximum over the SMT siblings; effective frequency of a core = the maximum
/// over its siblings of actual × busy (a lower bound of the core's C0-weighted clock when both siblings run at
/// different times). An actual frequency needs a positive nominal frequency and performance (an item reading 0
/// was not measured). Core values are the maximum over the siblings that have a value, and group values the
/// mean over the processors that have one; either is flagged ESTIMATED when a processor is missing, and invalid
/// (SOURCE_ERROR) only when none has a value (BC-23: one bad processor used to invalidate its CCD and package).
pub(crate) fn derive(
    layout: &Layout,
    index: &SeriesIndex,
    readings: &[Vec<Option<f64>>; 7],
    slots: &mut Slots,
) {
    let at = |c: usize, i: usize| readings.get(c).and_then(|v| v.get(i)).copied().flatten();
    let n = layout.lps.len();
    let busy: Vec<Option<(f64, SampleFlags)>> = (0..n)
        .map(|i| at(C_TIME, i).map(percent_to_unit_ratio))
        .collect();
    let positive = |c: usize, i: usize| at(c, i).filter(|&v| v > 0.0);
    let actual_hz: Vec<Option<f64>> = (0..n)
        .map(|i| Some(positive(C_FREQUENCY, i)? * positive(C_PERFORMANCE, i)? / 100.0 * 1e6))
        .collect();
    for (i, &s) in index.lp_busy.iter().enumerate() {
        if let Some(Some((v, f))) = busy.get(i) {
            slots.put_flagged(s, *v, *f);
        }
    }
    for (k, core) in layout.cores.iter().enumerate() {
        let actual = max_available(
            core.lps
                .iter()
                .map(|&i| actual_hz.get(i).copied().flatten()),
        );
        let effective = max_available(core.lps.iter().map(|&i| {
            Some(actual_hz.get(i).copied().flatten()? * busy.get(i).copied().flatten()?.0)
        }));
        if let (Some((v, f)), Some(&s)) = (actual, index.core_actual.get(k)) {
            slots.put_flagged(s, v, f);
        }
        if let (Some((v, f)), Some(&s)) = (effective, index.core_effective.get(k)) {
            slots.put_flagged(s, v, f);
        }
    }
    for (g, &first) in layout
        .ccds
        .iter()
        .chain(&layout.packages)
        .zip(&index.groups)
    {
        let mean = |f: &dyn Fn(usize) -> Option<f64>| mean_available(g.lps.iter().map(|&i| f(i)));
        // Busy: mean of the clamped per-processor ratios.
        if let Some((v, f)) = mean(&|i| busy.get(i).copied().flatten().map(|b| b.0)) {
            slots.put_flagged(first, v, f);
        }
        let ratios = [C_UTILITY, C_PRIVILEGED, C_DPC, C_INTERRUPT, C_PERFORMANCE];
        for (m, c) in ratios.into_iter().enumerate() {
            if let Some((v, f)) = mean(&|i| at(c, i)) {
                slots.put_flagged(first + 1 + m, v / 100.0, f);
            }
        }
        if let Some((v, f)) = mean(&|i| actual_hz.get(i).copied().flatten()) {
            slots.put_flagged(first + 6, v, f);
        }
    }
}

/// Mean of the values present, flagged ESTIMATED when some are missing; `None` when none is present.
pub(crate) fn mean_available(
    values: impl IntoIterator<Item = Option<f64>>,
) -> Option<(f64, SampleFlags)> {
    let (mut sum, mut n, mut missing) = (0.0, 0u32, false);
    for v in values {
        match v {
            Some(v) => {
                sum += v;
                n += 1;
            }
            None => missing = true,
        }
    }
    let flags = if missing {
        SampleFlags::ESTIMATED
    } else {
        SampleFlags::NONE
    };
    (n > 0).then(|| (sum / f64::from(n), flags))
}

/// Maximum of the values present, flagged ESTIMATED when some are missing; `None` when none is present.
pub(crate) fn max_available(
    values: impl IntoIterator<Item = Option<f64>>,
) -> Option<(f64, SampleFlags)> {
    let (mut max, mut missing) = (None::<f64>, false);
    for v in values {
        match v {
            Some(v) => max = Some(max.map_or(v, |m| m.max(v))),
            None => missing = true,
        }
    }
    let flags = if missing {
        SampleFlags::ESTIMATED
    } else {
        SampleFlags::NONE
    };
    max.map(|m| (m, flags))
}

/// Parked flags (bit 0 of `AllFlags`) of the CPU sets, 1 = parked.
pub(crate) fn parked(
    lookup: &HashMap<(u16, u8), usize>,
    index: &SeriesIndex,
    sets: &[cpu::CpuSet],
    slots: &mut Slots,
) {
    for s in sets {
        if let Some(&series) = lookup
            .get(&(s.group, s.logical_processor))
            .and_then(|&i| index.lp_parked.get(i))
        {
            slots.put(series, if s.parked() { 1.0 } else { 0.0 });
        }
    }
}

// ---------------------------------------------------------------------------------------------------------------
// Provider

pub struct CpuProvider {
    query: pdh::Query,
    counters: Vec<pdh::CounterId>,
    /// The counters of `LIMIT_COUNTERS` that could be added.
    limit_counters: [Option<pdh::CounterId>; 2],
    layout: Layout,
    /// Position in the layout by (group, number): the CPU sets' key.
    lookup: HashMap<(u16, u8), usize>,
    /// Position in the layout by PDH instance name (PG-07), chosen from the names of the instances.
    instances: InstanceMap,
    /// The topology the instance scheme is chosen against, until it is chosen from real names.
    topology: Option<cpu::Topology>,
    series: Vec<SeriesDesc>,
    index: SeriesIndex,
    /// A collection since construction or resume exists, so the next rate values are valid.
    primed: bool,
    /// Raw `% Processor Time` of the previous collection, per logical processor.
    previous: Vec<Option<RawTime>>,
    /// The arrays read each tick, kept so that a read allocates nothing per instance (P-F16).
    raw: pdh::RawSamples,
    items: pdh::Samples,
}

/// The values per logical processor of counter `id` (layout order), read into `items`; every value `None` when the
/// counter is absent or its read fails.
fn read_per_lp(
    query: &pdh::Query,
    id: Option<pdh::CounterId>,
    items: &mut pdh::Samples,
    map: &InstanceMap,
    n: usize,
) -> Vec<Option<f64>> {
    match id.map(|id| query.read_array_into(id, items)) {
        Some(Ok(())) => per_lp(map, n, items),
        _ => vec![None; n],
    }
}

impl CpuProvider {
    pub fn new() -> Result<CpuProvider, ProviderError> {
        let topology = cpu::topology().map_err(|e| unavailable("CPU topology", &e))?;
        let layout =
            Layout::from_topology(&topology).map_err(|detail| ProviderError::Unavailable {
                reason: ReasonCode::NotSupported,
                detail,
            })?;
        let mut query = pdh::Query::open().map_err(|e| unavailable("PdhOpenQueryW", &e))?;
        let counters = COUNTERS
            .iter()
            .map(|path| query.add_english(path))
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| unavailable("Processor Information counters", &e))?;
        let limit_counters = LIMIT_COUNTERS.map(|path| query.add_english(path).ok());
        // Baseline collection (BC-02); the first sample() is still invalid because its interval is not a tick.
        query
            .collect()
            .map_err(|e| unavailable("PdhCollectQueryData", &e))?;
        let (series, index) = describe_layout(&layout, limit_counters.map(|c| c.is_some()))?;
        let lookup = layout.lookup();
        let previous = vec![None; layout.lps.len()];
        let mut p = CpuProvider {
            query,
            counters,
            limit_counters,
            instances: InstanceMap::by_group(&layout),
            layout,
            lookup,
            topology: Some(topology),
            series,
            index,
            primed: false,
            previous,
            raw: pdh::RawSamples::new(),
            items: pdh::Samples::new(),
        };
        // PG-07: the scheme of the baseline's instance names; without them, at the first collection that has them.
        let mut samples = pdh::RawSamples::new();
        let read = p
            .counters
            .get(C_TIME)
            .map(|c| p.query.read_raw_array_into(*c, &mut samples));
        if let Some(Ok(())) = read {
            p.choose_instances(&samples);
        }
        Ok(p)
    }

    /// Chooses the instance scheme from the names of a `% Processor Time` array, once.
    fn choose_instances(&mut self, samples: &pdh::RawSamples) {
        if samples.is_empty() {
            return;
        }
        if let Some(t) = self.topology.take() {
            self.instances =
                InstanceMap::choose(samples.iter().map(|s| s.instance), &self.layout, &t);
        }
    }
}

impl Provider for CpuProvider {
    fn source(&self) -> &str {
        SOURCE
    }

    fn describe(&self) -> Vec<SeriesDesc> {
        self.series.clone()
    }

    fn cadence(&self) -> Cadence {
        Cadence::FAST_1S
    }

    fn sample(&mut self, _ctx: &TickCtx, out: &mut FrameWriter) -> Result<(), ProviderError> {
        self.query
            .collect()
            .map_err(|e| ProviderError::Transient(e.to_string()))?;
        let mut slots = Slots::new(self.series.len());
        let n = self.layout.lps.len();
        let mut samples = std::mem::take(&mut self.raw);
        let raw = match self
            .counters
            .get(C_TIME)
            .map(|c| self.query.read_raw_array_into(*c, &mut samples))
        {
            Some(Ok(())) => {
                self.choose_instances(&samples);
                raw_per_lp(&self.instances, n, &samples)
            }
            _ => vec![None; n],
        };
        self.raw = samples;
        let previous = std::mem::replace(&mut self.previous, raw);
        if self.primed {
            let items = &mut self.items;
            let read = |c: usize| -> Vec<Option<f64>> {
                if c == C_TIME {
                    return previous
                        .iter()
                        .zip(&self.previous)
                        .map(|(&p, &q)| busy_percent(p, q))
                        .collect();
                }
                let id = self.counters.get(c).copied();
                read_per_lp(&self.query, id, items, &self.instances, n)
            };
            let readings: [Vec<Option<f64>>; 7] = std::array::from_fn(read);
            derive(&self.layout, &self.index, &readings, &mut slots);
            let [limit, flags] = self.limit_counters;
            let items = &mut self.items;
            let limit = read_per_lp(&self.query, limit, items, &self.instances, n);
            let flags = read_per_lp(&self.query, flags, items, &self.instances, n);
            derive_limits(&self.layout, &self.index, &limit, &flags, &mut slots);
        } else {
            for s in self.index.pdh_series() {
                slots.invalid(s, SampleFlags::RESET);
            }
            self.primed = true;
        }
        if let Ok(sets) = cpu::cpu_sets() {
            parked(&self.lookup, &self.index, &sets, &mut slots);
        }
        slots.write(out, SampleFlags::SOURCE_ERROR);
        Ok(())
    }

    fn on_event(&mut self, event: &RuntimeEvent) {
        if matches!(event, RuntimeEvent::Resume) {
            self.primed = false;
        }
    }
}

/// `crate::provider::Factory` for the CPU provider.
pub fn factory() -> Result<Box<dyn Provider>, ProviderError> {
    Ok(Box::new(CpuProvider::new()?))
}

/// The core entities `cpu/pkgP/ccdC/coreK` of `t` in core-rank order, as this provider names the cores: rank `k`
/// is the core with the `k`-th lowest first logical processor (cpu-support.md §5.1), the rank of the PawnIO
/// helper's Intel per-core groups (`perfy_win::affinity::core_first_lps`), so the collector maps those groups to
/// the same cores (N3B-F12). An error when the topology gives no layout.
pub fn core_entities(t: &cpu::Topology) -> Result<Vec<EntityKey>, String> {
    let layout = Layout::from_topology(t)?;
    Ok(layout
        .cores
        .iter()
        .map(|c| EntityKey::cpu_core(c.package, c.ccd, c.index))
        .collect())
}

#[cfg(test)]
#[path = "cpu_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "cpu_fixture.rs"]
pub(crate) mod fixture;

#[cfg(test)]
#[path = "cpu_layout_tests.rs"]
mod layout_tests;
