//! The grouping rule (docs/design/cpu-support.md §5.1) on the synthetic layouts of §8.1: goldens of the entity
//! keys, groups, group facts (§5.2) and series descriptions per fixture, the raw-buffer round trip through the `perfy-win` parsers,
//! and property tests (logical-processor order, random hybrid layouts).

#![allow(
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    clippy::unwrap_used,
    clippy::expect_used
)]

use super::fixture::{Fixture, FixtureCore, NAMES};
use super::*;
use perfy_testkit::check;
use perfy_testkit::rng::Rng;
use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::path::PathBuf;

fn golden(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/golden")
        .join(format!("cpu-layout-{name}.txt"))
}

/// The text of a fixture's golden: groups, logical processors and series descriptions.
fn render(name: &str) -> String {
    let f = Fixture::load(name);
    let t = f.topology();
    let l = Layout::from_topology(&t).expect("layout");
    let mut out = String::new();
    writeln!(out, "# cpu-layout {name}: {}", f.name).unwrap();
    for g in l.ccds.iter().chain(&l.packages) {
        let cores: Vec<String> = g
            .cores
            .iter()
            .map(|&k| l.cores[k].index.to_string())
            .collect();
        writeln!(
            out,
            "group {} kind={} class={} cores={} lps={} core_ranks={}",
            g.entity,
            g.kind.fact().unwrap_or("package"),
            g.efficiency_class,
            g.cores.len(),
            g.lps.len(),
            cores.join(",")
        )
        .unwrap();
    }
    for i in 0..l.lps.len() {
        let lp = l.lps[i];
        writeln!(
            out,
            "lp {},{} {}",
            lp.group,
            lp.number,
            l.lp_entity(i).unwrap()
        )
        .unwrap();
    }
    let mut facts = crate::inventory::Facts::default();
    crate::inventory::platform::identity_items(&mut facts, &f.identity);
    crate::inventory::platform::layout_items(&mut facts, &l, &t);
    for item in facts.items() {
        writeln!(out, "fact {} = {}", item.key, item.value).unwrap();
    }
    let (series, _) = describe_layout(&l, [true; 2]).expect("series");
    for d in &series {
        writeln!(
            out,
            "series {} {} {} {:?} {:?} {}",
            d.key.metric.as_str(),
            d.key.entity,
            d.key.source.as_str(),
            d.unit,
            d.kind,
            d.resolution.lsb()
        )
        .unwrap();
    }
    // The energy-meter channels the vendor's driver is expected to report (AmdPPM measured here; Intel unverified,
    // tester check T1).
    let names: Vec<Vec<String>> = if f.identity.vendor == "GenuineIntel" {
        vec![
            ["PKG", "PP0", "PP1", "DRAM"]
                .iter()
                .map(|c| format!("RAPL_Package0_{c}"))
                .collect(),
        ]
    } else {
        let mut v = vec![vec!["RAPL_Package0_PKG".to_owned()]];
        v.extend((0..l.cores.len()).map(|k| vec![format!("RAPL_Package0_Core{k}_CORE")]));
        v
    };
    let plan = super::super::power::Plan::new(&l, &names).expect("power plan");
    for d in &plan.series {
        writeln!(
            out,
            "series {} {} {} {:?} {:?} {}",
            d.key.metric.as_str(),
            d.key.entity,
            d.key.source.as_str(),
            d.unit,
            d.kind,
            d.resolution.lsb()
        )
        .unwrap();
    }
    out
}

#[test]
fn every_fixture_layout_matches_its_golden() {
    for name in NAMES {
        perfy_testkit::golden::assert_text(&golden(name), &render(name));
    }
}

/// The `perfy-win` parsers read the raw buffers of every fixture back into the same topology and CPU sets.
#[test]
fn the_raw_buffers_of_every_fixture_parse_back() {
    for name in NAMES {
        let f = Fixture::load(name);
        let mut parsed = cpu::parse_topology(&f.topology_bytes()).expect("topology bytes");
        parsed.numa_nodes = f.topology().numa_nodes;
        assert_eq!(parsed, f.topology(), "{name}");
        assert_eq!(
            cpu::parse_cpu_sets(&f.cpu_set_bytes()).expect("cpu set bytes"),
            f.cpu_sets(),
            "{name}"
        );
    }
}

/// The groups of a layout as sets of fixture cores (by their lowest processor), with their kind and class.
fn groups_by_core(f: &Fixture) -> Vec<(Vec<u32>, GroupKind, u8)> {
    let l = Layout::from_topology(&f.topology()).expect("layout");
    let mut out: Vec<(Vec<u32>, GroupKind, u8)> = l
        .ccds
        .iter()
        .map(|g| {
            let mut cores: Vec<u32> = g
                .cores
                .iter()
                .map(|&k| {
                    let lp = l.lps[l.cores[k].lps[0]];
                    u32::from(lp.group) * 64 + u32::from(lp.number)
                })
                .collect();
            cores.sort_unstable();
            (cores, g.kind, g.efficiency_class)
        })
        .collect();
    out.sort_by(|a, b| a.0.cmp(&b.0));
    out
}

/// A random permutation of the fixture's processor numbers.
fn shuffled(rng: &mut Rng, f: &Fixture) -> BTreeMap<u32, u32> {
    let all = f.all_lps();
    let mut to = all.clone();
    for i in (1..to.len()).rev() {
        let j = rng.below(i as u64 + 1) as usize;
        to.swap(i, j);
    }
    all.into_iter().zip(to).collect()
}

/// §8.1: any order of the logical processors gives the same groups (up to their numbering) with the same kind
/// and class per core: no decision depends on the numbering (§5.1 step 4).
#[test]
fn the_groups_do_not_depend_on_the_processor_order() {
    let fixtures: Vec<Fixture> = NAMES.iter().map(|n| Fixture::load(n)).collect();
    check("cpu-groups-lp-order", 400, |rng, _| {
        let f = &fixtures[rng.below(fixtures.len() as u64) as usize];
        let map = shuffled(rng, f);
        let renamed = f.renumbered(&map);
        // Each fixture core is named by its lowest processor, before and after the renaming.
        let rename_core = |n: &u32| -> u32 {
            let core = f
                .cores
                .iter()
                .find(|c| c.lps.iter().min() == Some(n))
                .unwrap();
            core.lps.iter().map(|lp| map[lp]).min().unwrap()
        };
        let mut expected: Vec<(Vec<u32>, GroupKind, u8)> = groups_by_core(f)
            .into_iter()
            .map(|(cores, kind, class)| {
                let mut c: Vec<u32> = cores.iter().map(rename_core).collect();
                c.sort_unstable();
                (c, kind, class)
            })
            .collect();
        expected.sort_by(|a, b| a.0.cmp(&b.0));
        let got = groups_by_core(&renamed);
        (got == expected)
            .then_some(())
            .ok_or_else(|| format!("{}: {got:?} != {expected:?}", f.name))
    });
}

fn fixture_core(lps: Vec<u32>, class: u8, l2: Option<u32>) -> FixtureCore {
    let n = lps.len();
    FixtureCore {
        lps,
        class,
        l2,
        l3: Some(0),
        die: Some(0),
        parked: vec![false; n],
        sched: vec![0; n],
    }
}

/// A random hybrid layout: 1-4 classes, 0-8 E-core clusters, Hyper-Threading on any subset, processors in any
/// order, sometimes without die or L2 records, sometimes past processor 64 (two processor groups).
fn random_layout(rng: &mut Rng) -> Fixture {
    let classes = 1 + rng.below(4) as u8;
    let clusters = rng.below(9) as u32;
    let p_cores = 1 + rng.below(12) as u32;
    let mut cores = Vec::new();
    let mut next = 0u32;
    for k in 0..p_cores {
        let n = if rng.chance(0.5) { 2 } else { 1 };
        let lps = (next..next + n).collect();
        next += n;
        cores.push(fixture_core(lps, classes - 1, rng.chance(0.9).then_some(k)));
    }
    for c in 0..clusters {
        let class = rng.below(u64::from(classes)) as u8;
        for _ in 0..1 + rng.below(4) {
            let l2 = rng.chance(0.9).then_some(100 + c);
            cores.push(fixture_core(vec![next], class, l2));
            next += 1;
        }
    }
    if rng.chance(0.3) {
        for c in &mut cores {
            c.die = None;
        }
    }
    let mut caches = BTreeMap::new();
    caches.insert((3, 0), 36 << 20);
    for c in &cores {
        if let Some(id) = c.l2 {
            caches.insert((2, id), 2 << 20);
        }
    }
    let f = Fixture {
        identity: cpu::CpuIdentity {
            vendor: "GenuineIntel".to_owned(),
            family: 6,
            model: 0xB7,
            stepping: 1,
        },
        name: "random".to_owned(),
        caches,
        cores,
    };
    let offset = if rng.chance(0.2) { 40 } else { 0 };
    let mut map = shuffled(rng, &f);
    for v in map.values_mut() {
        *v += offset;
    }
    f.renumbered(&map)
}

/// §8.1: random hybrid layouts never fail and put every logical processor in exactly one group, every core in
/// the group of its processors, and number the groups 0, 1, 2, ... in the package.
#[test]
fn random_hybrid_layouts_put_every_processor_in_one_group() {
    check("cpu-groups-random-hybrid", 2000, |rng, _| {
        let f = random_layout(rng);
        let l = Layout::from_topology(&f.topology()).map_err(|e| format!("{e}: {f:?}"))?;
        let mut seen = vec![0u32; l.lps.len()];
        for g in &l.ccds {
            for &i in &g.lps {
                seen[i] += 1;
            }
            if g.cores.is_empty() {
                return Err(format!("empty group {}", g.entity));
            }
        }
        if seen.iter().any(|&n| n != 1) {
            return Err(format!("processors in {seen:?} groups"));
        }
        for (k, core) in l.cores.iter().enumerate() {
            for &i in &core.lps {
                if l.lps[i].ccd != core.ccd || l.lps[i].core != k {
                    return Err(format!("core {k} and its processor {i} disagree"));
                }
            }
        }
        let numbers: Vec<String> = l.ccds.iter().map(|g| g.entity.to_string()).collect();
        let expected: Vec<String> = (0..l.ccds.len())
            .map(|c| EntityKey::cpu_ccd(0, c as u16).to_string())
            .collect();
        (numbers == expected)
            .then_some(())
            .ok_or_else(|| format!("{numbers:?}"))
    });
}

// --- fault cases (§8.1) ---------------------------------------------------------------------------------------

fn kinds(l: &Layout) -> Vec<(String, GroupKind)> {
    l.ccds
        .iter()
        .map(|g| (g.entity.to_string(), g.kind))
        .collect()
}

#[test]
fn overlapping_die_records_still_give_one_group_per_processor() {
    let mut t = Fixture::load("ryzen-9-7950x").topology();
    // Die 0 also claims the first core of die 1.
    t.dies[0][0].mask |= 0b11 << 16;
    let l = Layout::from_topology(&t).unwrap();
    assert_eq!(l.ccds.len(), 2);
    assert_eq!(l.ccds.iter().map(|g| g.lps.len()).sum::<usize>(), 32);
    assert_eq!(
        l.ccds[0].lps.len(),
        18,
        "the first die containing a processor wins"
    );
}

#[test]
fn incomplete_die_records_fall_back_to_the_l3() {
    let mut t = Fixture::load("ryzen-9-7950x").topology();
    t.dies.truncate(1);
    let l = Layout::from_topology(&t).unwrap();
    assert_eq!(
        kinds(&l),
        [
            ("cpu/pkg0/ccd0".to_owned(), GroupKind::Ccd),
            ("cpu/pkg0/ccd1".to_owned(), GroupKind::Ccd)
        ]
    );
}

#[test]
fn a_processor_without_a_core_record_is_not_in_the_layout() {
    let mut t = Fixture::load("i9-13900k").topology();
    t.cores.pop();
    let l = Layout::from_topology(&t).unwrap();
    assert_eq!(l.lps.len(), 31);
    assert_eq!(l.ccds.len(), 5);
    assert_eq!(l.ccds[4].cores.len(), 3);
}

#[test]
fn efficiency_classes_above_3_are_ordered_like_any_other() {
    let mut t = Fixture::load("i9-13900k").topology();
    for c in &mut t.cores {
        c.efficiency_class = if c.efficiency_class == 1 { 200 } else { 7 };
    }
    let l = Layout::from_topology(&t).unwrap();
    assert_eq!(l.ccds[0].kind, GroupKind::PCores);
    assert_eq!(l.ccds[0].efficiency_class, 200);
    assert_eq!(l.ccds.len(), 5);
}

#[test]
fn zero_sized_or_missing_l2_records_keep_a_lower_class_together() {
    let mut t = Fixture::load("i9-13900k").topology();
    for c in &mut t.caches {
        c.size_bytes = 0;
    }
    assert_eq!(
        Layout::from_topology(&t).unwrap().ccds.len(),
        5,
        "sizes are not used for grouping"
    );
    t.caches.retain(|c| c.level != 2);
    let l = Layout::from_topology(&t).unwrap();
    assert_eq!(
        kinds(&l),
        [
            ("cpu/pkg0/ccd0".to_owned(), GroupKind::PCores),
            ("cpu/pkg0/ccd1".to_owned(), GroupKind::ECluster)
        ],
        "every E-core without an L2 record in one group"
    );
}

/// 64 and more logical processors in two processor groups: the numbering continues across the groups.
#[test]
fn a_layout_across_two_processor_groups_is_grouped_like_one() {
    let f = Fixture::load("i9-13900k");
    let map = f.all_lps().into_iter().map(|n| (n, n + 48)).collect();
    let moved = f.renumbered(&map);
    let l = Layout::from_topology(&moved.topology()).unwrap();
    assert_eq!(l.lps.len(), 32);
    assert_eq!((l.lps[16].group, l.lps[16].number), (1, 0));
    assert_eq!(groups_by_core(&moved).len(), 5);
    assert_eq!(
        l.lp_entity(31).unwrap().as_str(),
        "cpu/pkg0/ccd4/core23/lp31"
    );
}

/// This machine's layout is the 9950X3D fixture's: the same entity keys, groups and series as its golden.
#[test]
fn hw_this_machine_has_the_layout_of_the_reference_fixture() {
    let real = Layout::from_topology(&cpu::topology().unwrap()).unwrap();
    let fixture = Layout::from_topology(&Fixture::load("ryzen-9-9950x3d").topology()).unwrap();
    assert_eq!(real, fixture);
    assert_eq!(
        describe_layout(&real, [true; 2]).unwrap().0,
        describe_layout(&fixture, [true; 2]).unwrap().0
    );
}

/// N3B-F12: the public core entities are the layout's cores in rank order, and rank `k` is the core whose first
/// logical processor is the PawnIO helper's `k`-th (`perfy_win::affinity::core_first_lps`), on every fixture, so an
/// Intel per-core group's rank names the core this provider names.
#[test]
fn core_entities_follow_the_rank_of_the_pawnio_helper() {
    for name in NAMES {
        let t = Fixture::load(name).topology();
        let l = Layout::from_topology(&t).unwrap();
        let entities = core_entities(&t).unwrap();
        let firsts = perfy_win::affinity::core_first_lps(&t);
        assert_eq!(entities.len(), l.cores.len(), "{name}");
        assert_eq!(firsts.len(), l.cores.len(), "{name}");
        let lookup = l.lookup();
        for (k, lp) in firsts.iter().enumerate() {
            let position = lookup[&(lp.group, lp.number)];
            assert_eq!(l.lps[position].core, k, "{name}: rank {k}");
            assert_eq!(usize::from(l.cores[k].index), k, "{name}: rank {k}");
            assert_eq!(
                Some(entities[k].clone()),
                l.core_entity(k),
                "{name}: rank {k}"
            );
        }
    }
    let t = Fixture::load("i9-13900k").topology();
    let names: Vec<String> = core_entities(&t)
        .unwrap()
        .iter()
        .map(ToString::to_string)
        .collect();
    assert_eq!(names.len(), 24);
    assert_eq!(names[0], "cpu/pkg0/ccd0/core0");
    assert_eq!(names[8], "cpu/pkg0/ccd1/core8", "the first E-core");
    assert_eq!(names[23], "cpu/pkg0/ccd4/core23");
    assert!(core_entities(&cpu::Topology::default()).is_err());
}
