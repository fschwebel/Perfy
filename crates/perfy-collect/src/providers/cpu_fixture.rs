//! Synthetic CPU layouts (docs/design/cpu-support.md §8.1): the text fixtures of `tests/fixtures/cpu/<name>.txt`
//! turned into `perfy_win::cpu::Topology` and CPU-set records, and into the raw `SYSTEM_LOGICAL_PROCESSOR_
//! INFORMATION_EX` and `SYSTEM_CPU_SET_INFORMATION` buffers, so the `perfy-win` parsers see the same layouts.
//!
//! Format, one item per line (`#` starts a comment):
//!
//! ```text
//! cpu vendor=GenuineIntel family=0x6 model=0xB7 stepping=0x1 name="Intel Core i9-13900K"
//! cache l2 id=0-7 kib=2048
//! cache l3 id=0 kib=36864
//! core lps=0,1 class=1 l2=0 l3=0 die=0 parked=0,0 sched=0,0
//! ```
//!
//! Logical processor `n` is processor `n % 64` of processor group `n / 64`. `id=a-b` declares one cache record per
//! id. A core's `die` is optional; die records are written only when every core names one. `parked` and `sched`
//! (per logical processor, in `lps` order) default to 0. Fixtures are test inputs: a malformed one panics.

#![allow(
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    clippy::unwrap_used,
    clippy::expect_used
)]

use perfy_win::cpu::{Cache, Core, CpuIdentity, CpuSet, GroupMask, Topology};
use std::collections::BTreeMap;
use std::path::PathBuf;

/// The names of the fixtures of cpu-support.md §8.1, plus this machine's layout (Ryzen 9 9950X3D, sensors.md §3.2).
pub(crate) const NAMES: [&str; 8] = [
    "i9-13900k",
    "i5-12400",
    "core-ultra-9-285k",
    "ryzen-7-7700x",
    "ryzen-9-7950x",
    "ryzen-7-9800x3d",
    "ryzen-5-8600g",
    "ryzen-9-9950x3d",
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct FixtureCore {
    pub lps: Vec<u32>,
    pub class: u8,
    pub l2: Option<u32>,
    pub l3: Option<u32>,
    pub die: Option<u32>,
    pub parked: Vec<bool>,
    pub sched: Vec<u8>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Fixture {
    pub identity: CpuIdentity,
    pub name: String,
    /// Level (2 or 3) and id to size in bytes.
    pub caches: BTreeMap<(u8, u32), u32>,
    pub cores: Vec<FixtureCore>,
}

fn fields(line: &str) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    let mut rest = line.trim();
    while !rest.is_empty() {
        let (key, after) = rest.split_once('=').expect("key=value");
        let (value, next) = if let Some(quoted) = after.strip_prefix('"') {
            let (v, n) = quoted.split_once('"').expect("closing quote");
            (v, n)
        } else {
            after.split_once(' ').unwrap_or((after, ""))
        };
        out.insert(key.trim().to_owned(), value.to_owned());
        rest = next.trim();
    }
    out
}

fn hex(v: &str) -> u32 {
    u32::from_str_radix(v.strip_prefix("0x").expect("0x prefix"), 16).expect("hex")
}

fn list<T: std::str::FromStr>(v: &str) -> Vec<T> {
    v.split(',')
        .map(|x| x.parse().ok().expect("list item"))
        .collect()
}

fn ids(v: &str) -> Vec<u32> {
    match v.split_once('-') {
        Some((a, b)) => (a.parse().expect("id")..=b.parse().expect("id")).collect(),
        None => vec![v.parse().expect("id")],
    }
}

impl Fixture {
    pub(crate) fn parse(text: &str) -> Fixture {
        let mut identity = None;
        let mut name = String::new();
        let mut caches = BTreeMap::new();
        let mut cores = Vec::new();
        for line in text.lines() {
            let line = line.split('#').next().unwrap_or("").trim();
            let Some((kind, rest)) = line.split_once(' ') else {
                assert!(line.is_empty(), "unknown line {line:?}");
                continue;
            };
            match kind {
                "cpu" => {
                    let f = fields(rest);
                    identity = Some(CpuIdentity {
                        vendor: f["vendor"].clone(),
                        family: hex(&f["family"]),
                        model: hex(&f["model"]),
                        stepping: hex(&f["stepping"]),
                    });
                    name = f["name"].clone();
                }
                "cache" => {
                    let (level, rest) = rest.split_once(' ').expect("cache level");
                    let level = match level {
                        "l2" => 2,
                        "l3" => 3,
                        other => panic!("cache level {other}"),
                    };
                    let f = fields(rest);
                    let kib: u32 = f["kib"].parse().expect("kib");
                    for id in ids(&f["id"]) {
                        caches.insert((level, id), kib * 1024);
                    }
                }
                "core" => {
                    let f = fields(rest);
                    let lps: Vec<u32> = list(&f["lps"]);
                    let n = lps.len();
                    let opt = |k: &str| f.get(k).map(|v| v.parse::<u32>().expect("number"));
                    cores.push(FixtureCore {
                        class: f["class"].parse().expect("class"),
                        l2: opt("l2"),
                        l3: opt("l3"),
                        die: opt("die"),
                        parked: f.get("parked").map_or(vec![false; n], |v| {
                            list::<u8>(v).iter().map(|&p| p != 0).collect()
                        }),
                        sched: f.get("sched").map_or(vec![0; n], |v| list(v)),
                        lps,
                    });
                }
                other => panic!("unknown line kind {other}"),
            }
        }
        Fixture {
            identity: identity.expect("cpu line"),
            name,
            caches,
            cores,
        }
    }

    pub(crate) fn path(name: &str) -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures/cpu")
            .join(format!("{name}.txt"))
    }

    pub(crate) fn load(name: &str) -> Fixture {
        let text = std::fs::read_to_string(Self::path(name)).expect("read fixture");
        Fixture::parse(&text)
    }

    /// Every logical processor of the fixture, sorted.
    pub(crate) fn all_lps(&self) -> Vec<u32> {
        let mut v: Vec<u32> = self.cores.iter().flat_map(|c| c.lps.clone()).collect();
        v.sort_unstable();
        v
    }

    /// The fixture with logical processor `n` renamed `map[n]` (a permutation of the processor numbers).
    pub(crate) fn renumbered(&self, map: &BTreeMap<u32, u32>) -> Fixture {
        let mut f = self.clone();
        for c in &mut f.cores {
            for lp in &mut c.lps {
                *lp = map[lp];
            }
        }
        f
    }

    pub(crate) fn topology(&self) -> Topology {
        let cores = self
            .cores
            .iter()
            .map(|c| Core {
                smt: c.lps.len() > 1,
                efficiency_class: c.class,
                processors: masks(&c.lps),
            })
            .collect();
        let mut caches = Vec::new();
        for (&(level, id), &size) in &self.caches {
            let lps: Vec<u32> = self
                .cores
                .iter()
                .filter(|c| if level == 2 { c.l2 } else { c.l3 } == Some(id))
                .flat_map(|c| c.lps.clone())
                .collect();
            if !lps.is_empty() {
                caches.push(Cache {
                    level,
                    cache_type: 0,
                    size_bytes: size,
                    line_size: 64,
                    processors: masks(&lps),
                });
            }
        }
        let dies = if self.cores.iter().all(|c| c.die.is_some()) {
            let mut by_die: BTreeMap<u32, Vec<u32>> = BTreeMap::new();
            for c in &self.cores {
                by_die.entry(c.die.unwrap_or(0)).or_default().extend(&c.lps);
            }
            by_die.values().map(|lps| masks(lps)).collect()
        } else {
            Vec::new()
        };
        Topology {
            cores,
            caches,
            dies,
            packages: vec![masks(&self.all_lps())],
            numa_nodes: vec![(0, masks(&self.all_lps()))],
        }
    }

    pub(crate) fn cpu_sets(&self) -> Vec<CpuSet> {
        let mut sets = Vec::new();
        for c in &self.cores {
            let first = c.lps.iter().min().copied().unwrap_or(0);
            for (i, &lp) in c.lps.iter().enumerate() {
                sets.push(CpuSet {
                    id: 256 + lp,
                    group: (lp / 64) as u16,
                    logical_processor: (lp % 64) as u8,
                    core: (first % 64) as u8,
                    last_level_cache: c.l3.unwrap_or(0) as u8,
                    numa_node: 0,
                    efficiency_class: c.class,
                    flags: u8::from(c.parked[i]),
                    scheduling_class: c.sched[i],
                });
            }
        }
        sets.sort_by_key(|s| s.id);
        sets
    }

    /// The `GetLogicalProcessorInformationEx` buffer of [`Fixture::topology`] (winnt.h x64 record layouts).
    pub(crate) fn topology_bytes(&self) -> Vec<u8> {
        let t = self.topology();
        let mut b = Vec::new();
        for c in &t.cores {
            b.extend(processor_record(
                0,
                u8::from(c.smt),
                c.efficiency_class,
                &c.processors,
            ));
        }
        for cache in &t.caches {
            b.extend(cache_record(cache));
        }
        for d in &t.dies {
            b.extend(processor_record(5, 0, 0, d));
        }
        for p in &t.packages {
            b.extend(processor_record(3, 0, 0, p));
        }
        b
    }

    /// The `GetSystemCpuSetInformation` buffer of [`Fixture::cpu_sets`].
    pub(crate) fn cpu_set_bytes(&self) -> Vec<u8> {
        let mut b = Vec::new();
        for s in self.cpu_sets() {
            let mut e = [0u8; 32];
            e[0..4].copy_from_slice(&32u32.to_le_bytes());
            e[8..12].copy_from_slice(&s.id.to_le_bytes());
            e[12..14].copy_from_slice(&s.group.to_le_bytes());
            e[14] = s.logical_processor;
            e[15] = s.core;
            e[16] = s.last_level_cache;
            e[17] = s.numa_node;
            e[18] = s.efficiency_class;
            e[19] = s.flags;
            e[20] = s.scheduling_class;
            b.extend_from_slice(&e);
        }
        b
    }
}

/// Group masks of global logical-processor numbers, by processor group.
pub(crate) fn masks(lps: &[u32]) -> Vec<GroupMask> {
    let mut by_group: BTreeMap<u16, u64> = BTreeMap::new();
    for &lp in lps {
        *by_group.entry((lp / 64) as u16).or_default() |= 1u64 << (lp % 64);
    }
    by_group
        .into_iter()
        .map(|(group, mask)| GroupMask { group, mask })
        .collect()
}

fn put_masks(r: &mut [u8], count_at: usize, masks: &[GroupMask]) {
    r[count_at..count_at + 2].copy_from_slice(&(masks.len() as u16).to_le_bytes());
    for (i, m) in masks.iter().enumerate() {
        let at = count_at + 2 + i * 16;
        r[at..at + 8].copy_from_slice(&m.mask.to_le_bytes());
        r[at + 8..at + 10].copy_from_slice(&m.group.to_le_bytes());
    }
}

/// `PROCESSOR_RELATIONSHIP`: Flags 8, EfficiencyClass 9, GroupCount 30, GroupMask 32.
fn processor_record(kind: u32, flags: u8, class: u8, masks: &[GroupMask]) -> Vec<u8> {
    let size = 32 + masks.len() * 16;
    let mut r = vec![0u8; size];
    r[0..4].copy_from_slice(&kind.to_le_bytes());
    r[4..8].copy_from_slice(&(size as u32).to_le_bytes());
    r[8] = flags;
    r[9] = class;
    put_masks(&mut r, 30, masks);
    r
}

/// `CACHE_RELATIONSHIP`: Level 8, LineSize 10, CacheSize 12, Type 16, GroupCount 38, GroupMask 40.
fn cache_record(c: &Cache) -> Vec<u8> {
    let size = 40 + c.processors.len() * 16;
    let mut r = vec![0u8; size];
    r[0..4].copy_from_slice(&2u32.to_le_bytes());
    r[4..8].copy_from_slice(&(size as u32).to_le_bytes());
    r[8] = c.level;
    r[10..12].copy_from_slice(&c.line_size.to_le_bytes());
    r[12..16].copy_from_slice(&c.size_bytes.to_le_bytes());
    r[16..20].copy_from_slice(&c.cache_type.to_le_bytes());
    put_masks(&mut r, 38, &c.processors);
    r
}
