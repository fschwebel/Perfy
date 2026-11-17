use super::*;
use perfy_model::time::{QpcInstant, Timestamp};
use perfy_win::cpu::{Cache, Core, GroupMask, Topology};
use std::collections::BTreeMap;

fn mask(bits: u64) -> Vec<GroupMask> {
    vec![GroupMask {
        group: 0,
        mask: bits,
    }]
}

/// 2 dies of 2 SMT cores each: core k = logical processors 2k and 2k+1, die 0 = 0-3, die 1 = 4-7.
fn topology() -> Topology {
    Topology {
        cores: (0..4)
            .map(|k| Core {
                smt: true,
                efficiency_class: 0,
                processors: mask(0b11 << (2 * k)),
            })
            .collect(),
        caches: Vec::new(),
        dies: vec![mask(0x0F), mask(0xF0)],
        packages: vec![mask(0xFF)],
        numa_nodes: Vec::new(),
    }
}

fn layout() -> Layout {
    Layout::from_topology(&topology()).unwrap()
}

fn item(instance: &str, value: f64) -> pdh::Sample {
    pdh::Sample {
        instance: instance.to_owned(),
        value,
        status: 0,
    }
}

fn ctx() -> TickCtx {
    TickCtx {
        tick: Timestamp::from_secs(1),
        qpc: QpcInstant(0),
        qpc_frequency: 10_000_000,
    }
}

/// Readings where every logical processor has the same raw values.
fn uniform(time: f64, perf: f64, mhz: f64) -> [Vec<Option<f64>>; 7] {
    let v = |x: f64| vec![Some(x); 8];
    [v(time), v(time), v(1.0), v(0.5), v(0.25), v(perf), v(mhz)]
}

fn derived(readings: &[Vec<Option<f64>>; 7]) -> (Layout, SeriesIndex, Slots) {
    let l = layout();
    let (series, index) = describe_layout(&l, [false; 2]).unwrap();
    let mut slots = Slots::new(series.len());
    derive(&l, &index, readings, &mut slots);
    (l, index, slots)
}

// --- topology -----------------------------------------------------------------------------------------------

#[test]
fn entity_keys_follow_dies_and_cores() {
    let l = layout();
    assert_eq!(l.lp_entity(5).unwrap().as_str(), "cpu/pkg0/ccd1/core2/lp5");
    assert_eq!(l.core_entity(1).unwrap().as_str(), "cpu/pkg0/ccd0/core1");
    let ccds: Vec<&str> = l.ccds.iter().map(|g| g.entity.as_str()).collect();
    assert_eq!(ccds, ["cpu/pkg0/ccd0", "cpu/pkg0/ccd1"]);
    assert_eq!(l.ccds[1].lps, [4, 5, 6, 7]);
    assert_eq!(l.ccds[1].cores, [2, 3]);
    assert_eq!(l.packages.len(), 1);
    assert_eq!(l.packages[0].lps.len(), 8);
}

#[test]
fn cores_listed_out_of_order_are_numbered_by_their_first_processor() {
    let mut t = topology();
    t.cores.reverse();
    assert_eq!(Layout::from_topology(&t).unwrap(), layout());
}

#[test]
fn l3_caches_stand_for_ccds_when_die_records_are_missing() {
    let mut t = topology();
    t.dies.clear();
    t.caches = [0x0F, 0xF0].into_iter().map(|bits| l3(bits, 32)).collect();
    assert_eq!(Layout::from_topology(&t).unwrap(), layout());
}

/// The L3 size of each group (`Layout::group_facts`).
fn l3_sizes(l: &Layout, t: &Topology) -> Vec<(EntityKey, Option<u64>)> {
    l.group_facts(t)
        .into_iter()
        .map(|g| (g.entity, g.l3_bytes))
        .collect()
}

fn l3(bits: u64, mib: u32) -> Cache {
    Cache {
        level: 3,
        cache_type: 0,
        size_bytes: mib << 20,
        line_size: 64,
        processors: mask(bits),
    }
}

/// X3D-PLACEMENT: each CCD gets the size of the L3 its processors share; the V-Cache die reports the larger one.
#[test]
fn each_ccd_gets_the_size_of_its_l3() {
    let mut t = topology();
    t.caches = vec![l3(0xF0, 32), l3(0x0F, 96)];
    // A level-2 cache and an instruction cache are not the L3.
    t.caches.push(Cache {
        level: 2,
        ..l3(0x03, 1)
    });
    t.caches.push(Cache {
        cache_type: 1,
        ..l3(0xF0, 512)
    });
    let l = Layout::from_topology(&t).unwrap();
    let sizes: Vec<(String, Option<u64>)> = l3_sizes(&l, &t)
        .into_iter()
        .map(|(e, s)| (e.as_str().to_owned(), s))
        .collect();
    assert_eq!(
        sizes,
        [
            ("cpu/pkg0/ccd0".to_owned(), Some(96 << 20)),
            ("cpu/pkg0/ccd1".to_owned(), Some(32 << 20))
        ]
    );
}

#[test]
fn a_ccd_without_an_l3_record_has_no_size() {
    let mut t = topology();
    t.caches = vec![l3(0x0F, 32)];
    let l = Layout::from_topology(&t).unwrap();
    let sizes: Vec<Option<u64>> = l3_sizes(&l, &t).iter().map(|(_, s)| *s).collect();
    assert_eq!(sizes, [Some(32 << 20), None]);
    assert!(
        l3_sizes(&layout(), &topology())
            .iter()
            .all(|(_, s)| s.is_none())
    );
}

#[test]
fn without_dies_or_l3_each_package_is_one_ccd() {
    let mut t = topology();
    t.dies.clear();
    let l = Layout::from_topology(&t).unwrap();
    assert_eq!(l.ccds.len(), 1);
    assert_eq!(l.lp_entity(7).unwrap().as_str(), "cpu/pkg0/ccd0/core3/lp7");
}

#[test]
fn ccds_are_numbered_within_their_package() {
    let mut t = topology();
    t.packages = vec![mask(0x0F), mask(0xF0)];
    let l = Layout::from_topology(&t).unwrap();
    assert_eq!(l.lp_entity(4).unwrap().as_str(), "cpu/pkg1/ccd0/core2/lp4");
    assert_eq!(l.packages.len(), 2);
}

#[test]
fn an_empty_or_overlapping_topology_is_rejected() {
    assert!(Layout::from_topology(&Topology::default()).is_err());
    let mut t = topology();
    t.cores[1].processors = mask(0b111);
    assert!(Layout::from_topology(&t).is_err());
}

#[test]
fn a_second_processor_group_continues_the_numbering() {
    let t = Topology {
        cores: vec![
            Core {
                smt: false,
                efficiency_class: 0,
                processors: mask(1),
            },
            Core {
                smt: false,
                efficiency_class: 0,
                processors: vec![GroupMask { group: 1, mask: 1 }],
            },
        ],
        ..Topology::default()
    };
    let l = Layout::from_topology(&t).unwrap();
    assert_eq!(l.lp_entity(1).unwrap().as_str(), "cpu/pkg0/ccd0/core1/lp1");
    assert_eq!(l.lookup().get(&(1, 0)), Some(&1));
}

// --- PDH instances --------------------------------------------------------------------------------------------

/// PG-07: a pair is any two numbers ("0,64" and "0,127" name processors of one node over two groups); signs, spaces,
/// other characters, a third part and a number beyond its type are refused.
#[test]
fn instance_names_are_parsed() {
    assert_eq!(parse_instance("0,5"), Instance::Pair(0, 5));
    assert_eq!(parse_instance("1,63"), Instance::Pair(1, 63));
    assert_eq!(parse_instance("0,64"), Instance::Pair(0, 64));
    assert_eq!(parse_instance("0,127"), Instance::Pair(0, 127));
    assert_eq!(parse_instance("0,_Total"), Instance::GroupTotal(0));
    assert_eq!(parse_instance("_Total"), Instance::Total);
    for other in [
        "",
        "0",
        "0,+1",
        "+0,1",
        "x,1",
        "0,1,2",
        "0,-1",
        " 0,1",
        "0, 1",
        ",1",
        "0,",
        "65536,0",
        "0,4294967296",
        "0,_total",
    ] {
        assert_eq!(parse_instance(other), Instance::Other, "{other:?}");
    }
}

/// Fault battery (AGENTS.md §15): no instance string makes the parser panic.
#[test]
fn any_instance_string_parses_without_a_panic() {
    perfy_testkit::check("cpu-instance-parse", 20_000, |rng, _| {
        let alphabet = b"0123456789,_Total+- x\xff";
        let len = rng.below(12) as usize;
        let bytes: Vec<u8> = (0..len)
            .map(|_| alphabet[rng.below(alphabet.len() as u64) as usize])
            .collect();
        let text = String::from_utf8_lossy(&bytes);
        let _ = parse_instance(&text);
        Ok(())
    });
}

#[test]
fn per_lp_keeps_valid_items_of_known_processors_only() {
    let l = layout();
    let mut bad = item("0,1", 50.0);
    bad.status = pdh::PDH_CSTATUS_INVALID_DATA;
    let samples = [
        item("0,0", 10.0),
        bad,
        item("0,_Total", 99.0),
        item("_Total", 99.0),
        item("0,9", 99.0),
        item("0,7", f64::NAN),
        item("0,6", 60.0),
    ];
    let samples: pdh::Samples = samples.into_iter().collect();
    let v = per_lp(&InstanceMap::by_group(&l), 8, &samples);
    assert_eq!(
        v,
        [Some(10.0), None, None, None, None, None, Some(60.0), None]
    );
}

// --- derivations ----------------------------------------------------------------------------------------------

#[test]
fn series_cover_processors_cores_and_groups_once() {
    let l = layout();
    let (series, index) = describe_layout(&l, [false; 2]).unwrap();
    // 8 × (busy, parked) + 4 × (actual, effective) + 3 groups × 7.
    assert_eq!(series.len(), 16 + 8 + 21);
    let mut keys: Vec<String> = series
        .iter()
        .map(|d| format!("{}@{}", d.key.metric.as_str(), d.key.entity))
        .collect();
    keys.sort();
    keys.dedup();
    assert_eq!(keys.len(), series.len());
    assert!(series.iter().all(|d| d.key.source.as_str() == SOURCE));
    let pdh: Vec<usize> = index.pdh_series().collect();
    assert_eq!(pdh.len(), series.len() - 8);
    assert!(index.lp_parked.iter().all(|p| !pdh.contains(p)));
}

/// Regression (BC-23): on a nearly idle processor the idle time, accounted at timer-tick granularity, exceeds
/// the elapsed time; PDH marked the formatted item invalid and busy became SOURCE_ERROR. From the raw data it is
/// a negative percentage, which `derive` clamps to 0 with the CLAMPED flag.
#[test]
fn busy_from_raw_data_survives_idle_time_beyond_the_interval() {
    // 1 s interval, 1.0156 s of idle time: -1.56 %.
    let v = busy_percent(Some((0, 0)), Some((10_156_250, 10_000_000))).unwrap();
    assert!((v + 1.5625).abs() < 1e-9, "{v}");
    let mut r = uniform(0.0, 100.0, 4300.0);
    r[C_TIME][0] = Some(v);
    let (_, index, slots) = derived(&r);
    let mut w = FrameWriter::new();
    slots.write(&mut w, SampleFlags::SOURCE_ERROR);
    assert_eq!(
        by_index(&w, index.lp_busy[0]),
        (Some(0.0), SampleFlags::CLAMPED)
    );
    // 25 % busy.
    assert_eq!(
        busy_percent(Some((1_000, 0)), Some((7_501_000, 10_000_000))),
        Some(25.0)
    );
}

#[test]
fn busy_from_raw_data_needs_a_baseline_and_time_moving_forward() {
    assert_eq!(busy_percent(None, Some((5, 10))), None, "first sample");
    assert_eq!(busy_percent(Some((5, 10)), None), None, "missing item");
    assert_eq!(
        busy_percent(Some((5, 10)), Some((6, 10))),
        None,
        "zero interval"
    );
    assert_eq!(
        busy_percent(Some((5, 10)), Some((6, 9))),
        None,
        "time went back"
    );
    assert_eq!(
        busy_percent(Some((50, 10)), Some((45, 20))),
        Some(150.0),
        "idle stepped back by less than the interval: clamped later"
    );
    assert_eq!(
        busy_percent(Some((50, 10)), Some((30, 20))),
        None,
        "idle went back by more than the interval: a reset"
    );
    assert_eq!(
        busy_percent(Some((i64::MIN, 0)), Some((i64::MAX, 10))),
        None,
        "overflow"
    );
}

#[test]
fn raw_readings_keep_valid_items_of_known_processors_only() {
    let l = layout();
    let raw = |instance: &str, status: u32| pdh::RawSample {
        instance: instance.to_owned(),
        first: 7,
        second: 9,
        status,
    };
    let v = raw_per_lp(
        &InstanceMap::by_group(&l),
        l.lps.len(),
        &pdh::RawSamples::from(vec![
            raw("0,0", 0),
            raw("0,1", pdh::PDH_CSTATUS_INVALID_DATA),
            raw("_Total", 0),
            raw("0,99", 0),
        ]),
    );
    assert_eq!(v[0], Some((7, 9)));
    assert_eq!(v[1], None);
    assert!(v[2..].iter().all(Option::is_none));
}

#[test]
fn busy_is_a_ratio_and_out_of_range_values_are_clamped() {
    let mut r = uniform(25.0, 100.0, 4300.0);
    r[C_TIME][3] = Some(100.4);
    let (_, index, slots) = derived(&r);
    assert_eq!(slots.value(index.lp_busy[0]), Some(0.25));
    let mut w = FrameWriter::new();
    slots.write(&mut w, SampleFlags::SOURCE_ERROR);
    let busy3 = w
        .entries()
        .iter()
        .find(|e| e.0 == index.lp_busy[3])
        .unwrap();
    assert_eq!(*busy3, (index.lp_busy[3], Some(1.0), SampleFlags::CLAMPED));
}

#[test]
fn actual_frequency_is_nominal_times_performance() {
    let mut r = uniform(50.0, 120.0, 4300.0);
    // Core 1: siblings at 120 % and 100 % performance; the core takes the faster one.
    r[C_PERFORMANCE][3] = Some(100.0);
    let (_, index, slots) = derived(&r);
    let core1 = slots.value(index.core_actual[1]).unwrap();
    assert!((core1 - 5160e6).abs() < 1.0, "{core1}");
    // Package mean: 7 processors at 5160 MHz and one at 4300 MHz.
    let pkg = slots.value(index.groups[2] + 6).unwrap();
    assert!((pkg - (7.0 * 5160e6 + 4300e6) / 8.0).abs() < 1.0, "{pkg}");
}

#[test]
fn effective_frequency_weighs_actual_by_busy() {
    let mut r = uniform(0.0, 100.0, 4000.0);
    r[C_TIME][0] = Some(25.0);
    r[C_TIME][1] = Some(50.0);
    let (_, index, slots) = derived(&r);
    assert_eq!(slots.value(index.core_effective[0]), Some(2000e6));
    assert_eq!(slots.value(index.core_effective[1]), Some(0.0));
}

#[test]
fn group_means_cover_their_processors() {
    let mut r = uniform(10.0, 100.0, 4300.0);
    r[C_TIME][4..8].fill(Some(90.0));
    let (_, index, slots) = derived(&r);
    let ccd0 = index.groups[0];
    let ccd1 = index.groups[1];
    let pkg = index.groups[2];
    assert_eq!(slots.value(ccd0), Some(0.1));
    assert_eq!(slots.value(ccd1), Some(0.9));
    assert_eq!(slots.value(pkg), Some(0.5));
    assert_eq!(slots.value(pkg + 1), Some(0.1), "utility (unchanged)");
    assert_eq!(slots.value(pkg + 2), Some(0.01), "privileged");
    assert_eq!(slots.value(pkg + 3), Some(0.005), "dpc");
    assert_eq!(slots.value(pkg + 4), Some(0.0025), "interrupt");
    assert_eq!(slots.value(pkg + 5), Some(1.0), "performance");
}

/// A sample with its value rounded to 9 decimals (means of decimal fractions are not exact).
fn rounded(w: &FrameWriter, i: usize) -> (Option<f64>, SampleFlags) {
    let (v, f) = by_index(w, i);
    (v.map(|v| (v * 1e9).round() / 1e9), f)
}

/// Regression (BC-23): one missing processor used to invalidate its core, its CCD and the package. Core values
/// use the siblings that have a value and group values the processors that have one, flagged ESTIMATED.
#[test]
fn a_missing_processor_makes_its_core_and_groups_estimated() {
    let mut r = uniform(10.0, 100.0, 4300.0);
    r[C_TIME][5] = None;
    r[C_PERFORMANCE][5] = None;
    let (_, index, slots) = derived(&r);
    let mut w = FrameWriter::new();
    slots.write(&mut w, SampleFlags::SOURCE_ERROR);
    assert_eq!(
        rounded(&w, index.lp_busy[5]),
        (None, SampleFlags::SOURCE_ERROR)
    );
    assert_eq!(
        rounded(&w, index.core_effective[2]),
        (Some(430e6), SampleFlags::ESTIMATED)
    );
    assert_eq!(
        rounded(&w, index.core_actual[2]),
        (Some(4300e6), SampleFlags::ESTIMATED)
    );
    assert_eq!(
        rounded(&w, index.groups[1]),
        (Some(0.1), SampleFlags::ESTIMATED),
        "ccd1 busy"
    );
    assert_eq!(
        rounded(&w, index.groups[2]),
        (Some(0.1), SampleFlags::ESTIMATED),
        "package busy"
    );
    assert_eq!(
        rounded(&w, index.groups[2] + 5),
        (Some(1.0), SampleFlags::ESTIMATED),
        "performance"
    );
    assert_eq!(
        rounded(&w, index.groups[0]),
        (Some(0.1), SampleFlags::NONE),
        "ccd0 complete"
    );
    assert_eq!(
        rounded(&w, index.groups[2] + 1).1,
        SampleFlags::NONE,
        "utility complete"
    );
}

#[test]
fn groups_without_any_processor_value_are_invalid() {
    let mut r = uniform(10.0, 100.0, 4300.0);
    r[C_TIME].fill(None);
    let (_, index, slots) = derived(&r);
    assert_eq!(slots.value(index.groups[2]), None);
    assert_eq!(mean_available([None, None]), None);
    assert_eq!(max_available(std::iter::empty()), None);
    assert_eq!(
        mean_available([Some(1.0), Some(3.0)]),
        Some((2.0, SampleFlags::NONE))
    );
    assert_eq!(
        max_available([Some(1.0), None, Some(3.0)]),
        Some((3.0, SampleFlags::ESTIMATED))
    );
}

/// A processor whose performance or nominal frequency reads 0 was not measured: no actual frequency for it.
#[test]
fn a_zero_performance_reading_is_not_a_zero_frequency() {
    let mut r = uniform(10.0, 100.0, 4300.0);
    r[C_PERFORMANCE][2] = Some(0.0);
    r[C_PERFORMANCE][3] = Some(0.0);
    let (_, index, slots) = derived(&r);
    assert_eq!(slots.value(index.core_actual[1]), None);
    assert_eq!(slots.value(index.core_effective[1]), None);
}

#[test]
fn parked_flags_map_to_their_processor() {
    let l = layout();
    let (series, index) = describe_layout(&l, [false; 2]).unwrap();
    let set = |lp: u8, flags: u8| cpu::CpuSet {
        id: 256 + u32::from(lp),
        group: 0,
        logical_processor: lp,
        core: lp / 2,
        last_level_cache: lp / 4,
        numa_node: 0,
        efficiency_class: 0,
        flags,
        scheduling_class: 0,
    };
    let mut slots = Slots::new(series.len());
    parked(
        &l.lookup(),
        &index,
        &[set(0, 0b10), set(6, 0b11), set(40, 1)],
        &mut slots,
    );
    assert_eq!(slots.value(index.lp_parked[0]), Some(0.0));
    assert_eq!(slots.value(index.lp_parked[6]), Some(1.0));
    assert_eq!(slots.value(index.lp_parked[1]), None);
}

// --- performance limit (cpu-support.md §4.3) ------------------------------------------------------------------

/// The package limit is the minimum over its processors as a ratio, the flags the OR of the whole values; a
/// missing processor makes both ESTIMATED, and a nonsense flag value (fraction, negative, NaN, beyond 32 bits)
/// counts as missing.
#[test]
fn the_package_limit_is_the_minimum_and_the_flags_the_or() {
    let l = layout();
    let (series, index) = describe_layout(&l, [true; 2]).unwrap();
    assert_eq!(
        series.len(),
        16 + 8 + 21 + 2,
        "appended after the group series"
    );
    assert_eq!(
        series[index.limit[0]].key.metric.as_str(),
        "cpu.performance.limit"
    );
    assert_eq!(series[index.limit_flags[0]].kind, SeriesKind::State);
    assert_eq!(series[index.limit[0]].key.entity.as_str(), "cpu/pkg0");
    let limit = [
        Some(100.0),
        Some(87.5),
        None,
        Some(100.0),
        Some(100.0),
        Some(100.0),
        Some(100.0),
        Some(100.0),
    ];
    let flags = [
        Some(0.0),
        Some(2.0),
        Some(4.0),
        Some(1.5),
        Some(-1.0),
        Some(f64::NAN),
        Some(1e12),
        Some(0.0),
    ];
    let mut slots = Slots::new(series.len());
    derive_limits(&l, &index, &limit, &flags, &mut slots);
    let mut w = FrameWriter::new();
    slots.write(&mut w, SampleFlags::SOURCE_ERROR);
    assert_eq!(
        by_index(&w, index.limit[0]),
        (Some(0.875), SampleFlags::ESTIMATED)
    );
    assert_eq!(
        by_index(&w, index.limit_flags[0]),
        (Some(6.0), SampleFlags::ESTIMATED)
    );
    let mut slots = Slots::new(series.len());
    derive_limits(&l, &index, &[Some(100.0); 8], &[Some(0.0); 8], &mut slots);
    let mut w = FrameWriter::new();
    slots.write(&mut w, SampleFlags::SOURCE_ERROR);
    assert_eq!(by_index(&w, index.limit[0]), (Some(1.0), SampleFlags::NONE));
    assert_eq!(
        by_index(&w, index.limit_flags[0]),
        (Some(0.0), SampleFlags::NONE)
    );
}

/// A counter the system lacks adds no series; values for no processor leave the series invalid.
#[test]
fn absent_limit_counters_add_no_series_and_no_values_are_invalid() {
    let l = layout();
    let (series, index) = describe_layout(&l, [false, true]).unwrap();
    assert_eq!(series.len(), 16 + 8 + 21 + 1);
    assert!(index.limit.is_empty());
    let mut slots = Slots::new(series.len());
    derive_limits(&l, &index, &[], &[None; 8], &mut slots);
    let mut w = FrameWriter::new();
    slots.write(&mut w, SampleFlags::SOURCE_ERROR);
    assert_eq!(
        by_index(&w, index.limit_flags[0]),
        (None, SampleFlags::SOURCE_ERROR)
    );
    assert!(
        index.pdh_series().any(|s| s == index.limit_flags[0]),
        "invalid with RESET on the first sample like every PDH series"
    );
}

/// Any Windows 11 PC: the limit series, when the counters exist, read a ratio within the plausible range and
/// whole flags on the second sample (this machine: 1 and 0, sensors.md section 3.1).
#[test]
fn os_the_performance_limit_series_read_plausible_values() {
    let mut p = CpuProvider::new().unwrap();
    let mut w = FrameWriter::new();
    p.sample(&ctx(), &mut w).unwrap();
    std::thread::sleep(std::time::Duration::from_millis(200));
    w.clear();
    p.sample(&ctx(), &mut w).unwrap();
    for &s in &p.index.limit {
        let v = by_index(&w, s).0.expect("limit");
        assert!((0.0..=1.05).contains(&v), "{v}");
    }
    for &s in &p.index.limit_flags {
        let v = by_index(&w, s).0.expect("flags");
        assert!(v >= 0.0 && v.fract() == 0.0, "{v}");
    }
}

// --- this PC ----------------------------------------------------------------------------------------------------

fn by_index(w: &FrameWriter, i: usize) -> (Option<f64>, SampleFlags) {
    let e = w.entries().iter().find(|e| e.0 == i).unwrap();
    (e.1, e.2)
}

#[test]
fn os_cpu_provider_samples_twice_with_an_invalid_first_rate_sample() {
    let mut p = CpuProvider::new().unwrap();
    let series = p.describe();
    let sets = cpu::cpu_sets().unwrap();
    assert_eq!(p.layout.lps.len(), sets.len(), "one series set per CPU set");

    let mut first = FrameWriter::new();
    p.sample(&ctx(), &mut first).unwrap();
    assert_eq!(first.entries().len(), series.len());
    for &s in &p.index.lp_busy {
        assert_eq!(by_index(&first, s), (None, SampleFlags::RESET), "BC-02");
    }

    std::thread::sleep(std::time::Duration::from_millis(200));
    let mut second = FrameWriter::new();
    p.sample(&ctx(), &mut second).unwrap();
    assert_eq!(second.entries().len(), series.len());
    let mut seen: Vec<usize> = second.entries().iter().map(|e| e.0).collect();
    seen.sort_unstable();
    assert_eq!(seen, (0..series.len()).collect::<Vec<_>>());
    for &s in &p.index.lp_busy {
        let (v, _) = by_index(&second, s);
        let v = v.expect("busy valid on the second sample");
        assert!((0.0..=1.0).contains(&v), "{v}");
    }
    for &s in &p.index.lp_parked {
        let v = by_index(&second, s).0.expect("parked flag");
        assert!(v == 0.0 || v == 1.0);
    }
    // A core whose processors did not run in the interval has no actual frequency (BC-23); the others do.
    let actual: Vec<f64> = p
        .index
        .core_actual
        .iter()
        .filter_map(|&s| by_index(&second, s).0)
        .collect();
    assert!(!actual.is_empty(), "some core ran");
    assert!(actual.iter().all(|&v| v > 0.0), "{actual:?}");
    let pkg = *p.index.groups.last().unwrap();
    let busy = by_index(&second, pkg).0.expect("package busy");
    assert!((0.0..=1.0).contains(&busy));
}

#[test]
fn os_resume_makes_the_next_rate_sample_invalid() {
    let mut p = CpuProvider::new().unwrap();
    let mut w = FrameWriter::new();
    p.sample(&ctx(), &mut w).unwrap();
    std::thread::sleep(std::time::Duration::from_millis(100));
    p.on_event(&RuntimeEvent::Resume);
    w.clear();
    p.sample(&ctx(), &mut w).unwrap();
    assert_eq!(by_index(&w, p.index.lp_busy[0]), (None, SampleFlags::RESET));
}

/// This machine (Ryzen 9 9950X3D): 32 logical processors, 16 cores, 2 CCDs; clocks within physical range.
/// Prints the sample() duration (run with `--no-capture`).
/// PG-07: one processor group and one NUMA node, so the instances are read by group and name all 32 processors.
#[test]
fn hw_cpu_layout_and_clock_ranges() {
    let mut p = CpuProvider::new().unwrap();
    assert_eq!(p.instances.scheme, Scheme::Group);
    assert_eq!(p.instances.len(), 32);
    assert_eq!(p.layout.lps.len(), 32);
    assert_eq!(p.layout.cores.len(), 16);
    assert_eq!(p.layout.ccds.len(), 2);
    assert!(p.layout.cores.iter().all(|c| c.lps.len() == 2));
    assert_eq!(
        p.layout.lp_entity(17).unwrap().as_str(),
        "cpu/pkg0/ccd1/core8/lp17"
    );
    let mut w = FrameWriter::new();
    p.sample(&ctx(), &mut w).unwrap();
    let mut times = Vec::new();
    for _ in 0..10 {
        std::thread::sleep(std::time::Duration::from_millis(250));
        w.clear();
        let t0 = std::time::Instant::now();
        p.sample(&ctx(), &mut w).unwrap();
        times.push(t0.elapsed());
    }
    for &s in &p.index.core_actual {
        let hz = by_index(&w, s).0.unwrap();
        assert!((400e6..=6.5e9).contains(&hz), "{hz}");
    }
    let pkg = *p.index.groups.last().unwrap();
    eprintln!(
        "package busy {:?}, actual clock {:?} Hz",
        by_index(&w, pkg).0,
        by_index(&w, pkg + 6).0
    );
    times.sort();
    eprintln!(
        "cpu sample(): median {:?}, max {:?}",
        times[times.len() / 2],
        times[times.len() - 1]
    );
}

// --- PDH instance schemes (PG-07) -------------------------------------------------------------------------------

/// A topology of single-thread cores: `sizes[g]` logical processors in processor group `g`, the NUMA node of each
/// one given by `node` from its position in (group, number) order. The fixtures of PG-07 (several groups, several
/// NUMA nodes) come from it.
fn grouped(sizes: &[u8], node: impl Fn(usize) -> u32) -> Topology {
    let mut cores = Vec::new();
    let mut nodes: BTreeMap<u32, BTreeMap<u16, u64>> = BTreeMap::new();
    let mut k = 0usize;
    for (g, &size) in sizes.iter().enumerate() {
        let group = u16::try_from(g).unwrap();
        for n in 0..size {
            cores.push(Core {
                smt: false,
                efficiency_class: 0,
                processors: vec![GroupMask {
                    group,
                    mask: 1u64 << n,
                }],
            });
            *nodes.entry(node(k)).or_default().entry(group).or_default() |= 1u64 << n;
            k += 1;
        }
    }
    Topology {
        cores,
        numa_nodes: nodes
            .into_iter()
            .map(|(id, masks)| {
                (
                    id,
                    masks
                        .into_iter()
                        .map(|(group, mask)| GroupMask { group, mask })
                        .collect(),
                )
            })
            .collect(),
        ..Topology::default()
    }
}

/// The instance names `"A,B"` of `pairs`.
fn names(pairs: impl IntoIterator<Item = (u32, u32)>) -> Vec<String> {
    pairs.into_iter().map(|(a, b)| format!("{a},{b}")).collect()
}

/// The layout positions `map` gives `names`, in order.
fn positions(map: &InstanceMap, names: &[String]) -> Vec<Option<usize>> {
    names.iter().map(|n| map.position(n)).collect()
}

/// One group and one NUMA node (this machine's case): every scheme gives the same names; the group reading is kept.
#[test]
fn one_group_and_one_node_keep_the_group_reading() {
    let t = grouped(&[32], |_| 0);
    let l = Layout::from_topology(&t).unwrap();
    let all = names((0..32).map(|n| (0, n)));
    let m = InstanceMap::choose(all.iter().map(String::as_str), &l, &t);
    assert_eq!(m.scheme, Scheme::Group);
    assert_eq!(positions(&m, &all), (0..32).map(Some).collect::<Vec<_>>());
}

/// PG-07: two processor groups of 64 and one NUMA node, the instances named by group ("0,0" to "1,63"): every
/// processor of the second group gets its values (before, "1,x" mapped, but see the next test for "0,64").
#[test]
fn two_groups_named_by_group_map_every_processor() {
    let t = grouped(&[64, 64], |_| 0);
    let l = Layout::from_topology(&t).unwrap();
    let all = names((0..2).flat_map(|g| (0..64).map(move |n| (g, n))));
    let m = InstanceMap::choose(all.iter().map(String::as_str), &l, &t);
    assert_eq!(m.scheme, Scheme::Group);
    assert_eq!(positions(&m, &all), (0..128).map(Some).collect::<Vec<_>>());
}

/// Regression (PG-07, BC-2685): one NUMA node over two groups of 64, the instances named "0,0" to "0,127" (node,
/// index in the node): the processors from 64 on map to the second group; before, "0,64" was refused and those 64
/// processors had no `cpu.busy`.
#[test]
fn one_node_over_two_groups_named_by_node_index_maps_the_second_group() {
    let t = grouped(&[64, 64], |_| 0);
    let l = Layout::from_topology(&t).unwrap();
    let all = names((0..128).map(|k| (0, k)));
    let m = InstanceMap::choose(all.iter().map(String::as_str), &l, &t);
    assert_eq!(m.scheme, Scheme::NodeIndex);
    assert_eq!(m.position("0,64"), l.lookup().get(&(1, 0)).copied());
    assert_eq!(positions(&m, &all), (0..128).map(Some).collect::<Vec<_>>());
}

/// Regression (PG-07, BC-2685): two NUMA nodes of 16 in one group, the instances named by node and index in the
/// node ("1,0" to "1,15" for the second node): the second node's processors get their values; before, "1,x" named
/// a group that does not exist and those 16 processors had none.
#[test]
fn two_nodes_in_one_group_named_by_node_index() {
    let t = grouped(&[32], |k| u32::from(k >= 16));
    let l = Layout::from_topology(&t).unwrap();
    let all = names((0..2).flat_map(|node| (0..16).map(move |k| (node, k))));
    let m = InstanceMap::choose(all.iter().map(String::as_str), &l, &t);
    assert_eq!(m.scheme, Scheme::NodeIndex);
    assert_eq!(m.position("1,0"), Some(16));
    assert_eq!(positions(&m, &all), (0..32).map(Some).collect::<Vec<_>>());
}

/// PG-07: the same two nodes named by node and number in the group ("1,16" to "1,31").
#[test]
fn two_nodes_in_one_group_named_by_node_and_number() {
    let t = grouped(&[32], |k| u32::from(k >= 16));
    let l = Layout::from_topology(&t).unwrap();
    let all = names((0..32).map(|n| (u32::from(n >= 16), n)));
    let m = InstanceMap::choose(all.iter().map(String::as_str), &l, &t);
    assert_eq!(m.scheme, Scheme::NodeNumber);
    assert_eq!(positions(&m, &all), (0..32).map(Some).collect::<Vec<_>>());
}

/// PG-07: two balanced groups of 56 with one NUMA node each (a 112-processor part): the readings agree, every
/// processor maps once.
#[test]
fn two_balanced_groups_of_56_map_every_processor() {
    let t = grouped(&[56, 56], |k| u32::from(k >= 56));
    let l = Layout::from_topology(&t).unwrap();
    let all = names((0..2).flat_map(|g| (0..56).map(move |n| (g, n))));
    let m = InstanceMap::choose(all.iter().map(String::as_str), &l, &t);
    assert_eq!(positions(&m, &all), (0..112).map(Some).collect::<Vec<_>>());
}

/// Garbage (AGENTS.md §15): duplicate names, missing names, more names than processors, numbers above u32, totals
/// only, an empty list, a topology without NUMA records: a partial map (or today's reading), never a panic, and a
/// name never maps to a position outside the layout.
#[test]
fn garbage_instance_names_give_a_partial_map() {
    let t = grouped(&[8], |_| 0);
    let l = Layout::from_topology(&t).unwrap();
    let lists: [&[&str]; 6] = [
        &["0,0", "0,0", "0,1"],
        &["0,3"],
        &[
            "0,0", "0,1", "0,2", "0,3", "0,4", "0,5", "0,6", "0,7", "0,8", "0,9", "7,7",
        ],
        &["0,4294967296", "65536,0", "-1,0", "0,+1", "0,1,2", ","],
        &["_Total", "0,_Total"],
        &[],
    ];
    for list in lists {
        let m = InstanceMap::choose(list.iter().copied(), &l, &t);
        for name in list {
            assert!(m.position(name).is_none_or(|i| i < l.lps.len()), "{name}");
        }
    }
    let bare = Topology {
        numa_nodes: Vec::new(),
        ..grouped(&[8], |_| 0)
    };
    let m = InstanceMap::choose(["0,0", "0,1"], &l, &bare);
    assert_eq!(m.scheme, Scheme::Group);
    assert_eq!(m.position("0,1"), Some(1));
}

/// PG-07, property: on random topologies (1 to 3 groups of 1 to 64 processors, 1 to 4 NUMA nodes as contiguous runs
/// of the (group, number) order, cores listed in any order) and the names of a random scheme, the chosen map gives
/// every name the processor the scheme names and maps each processor once. As Windows forms groups, a node that
/// spans groups holds them whole (a node splits only when it is larger than a group); a topology where a node
/// holds part of a group and part of another is not generated, since there two schemes can name every processor
/// differently (found by this test: groups of 43 and 8, nodes of 8 and 43).
#[test]
fn the_chosen_map_recovers_the_scheme_of_the_names() {
    perfy_testkit::check("cpu-instance-schemes", 3000, |rng, _| {
        let groups = 1 + rng.below(3) as usize;
        let sizes: Vec<u8> = (0..groups).map(|_| 1 + rng.below(64) as u8).collect();
        let total: usize = sizes.iter().map(|s| usize::from(*s)).sum();
        let node_count = (1 + rng.below(4) as usize).min(total);
        let mut cuts: Vec<usize> = (1..total).collect();
        let mut chosen: Vec<usize> = Vec::new();
        while chosen.len() + 1 < node_count {
            let i = rng.below(cuts.len() as u64) as usize;
            chosen.push(cuts.swap_remove(i));
        }
        chosen.sort_unstable();
        let node_of = |k: usize| chosen.iter().filter(|c| **c <= k).count() as u32;
        let mut t = grouped(&sizes, node_of);
        let n = t.cores.len();
        for i in (1..n).rev() {
            let j = rng.below(i as u64 + 1) as usize;
            t.cores.swap(i, j);
        }
        let l = Layout::from_topology(&t).map_err(|e| e.to_string())?;
        // (group, number) in order, with the node of each.
        let lps: Vec<(u16, u8, u32)> = sizes
            .iter()
            .enumerate()
            .flat_map(|(g, &s)| (0..s).map(move |num| (g as u16, num)))
            .enumerate()
            .map(|(k, (g, num))| (g, num, node_of(k)))
            .collect();
        let mut groups_of: BTreeMap<u32, std::collections::BTreeSet<u16>> = BTreeMap::new();
        for &(g, _, node) in &lps {
            groups_of.entry(node).or_default().insert(g);
        }
        let whole = groups_of.iter().all(|(node, gs)| {
            gs.len() == 1 || lps.iter().all(|&(g, _, n)| !gs.contains(&g) || n == *node)
        });
        if !whole {
            return Ok(());
        }
        let scheme = match rng.below(3) {
            0 => Scheme::Group,
            1 => Scheme::NodeIndex,
            _ => Scheme::NodeNumber,
        };
        let mut index_in_node: BTreeMap<u32, u32> = BTreeMap::new();
        let pairs: Vec<((u32, u32), (u16, u8))> = lps
            .iter()
            .map(|&(g, num, node)| {
                let k = index_in_node.entry(node).or_default();
                let pair = match scheme {
                    Scheme::Group => (u32::from(g), u32::from(num)),
                    Scheme::NodeIndex => (node, *k),
                    Scheme::NodeNumber => (node, u32::from(num)),
                };
                *k += 1;
                (pair, (g, num))
            })
            .collect();
        let mut distinct: Vec<(u32, u32)> = pairs.iter().map(|(p, _)| *p).collect();
        distinct.sort_unstable();
        distinct.dedup();
        if distinct.len() != pairs.len() {
            return Ok(()); // this scheme cannot name this machine (a node with two processors of one number)
        }
        let all = names(pairs.iter().map(|(p, _)| *p));
        let m = InstanceMap::choose(all.iter().map(String::as_str), &l, &t);
        let lookup = l.lookup();
        let mut seen = std::collections::BTreeSet::new();
        for (name, (_, lp)) in all.iter().zip(&pairs) {
            let want = lookup.get(lp).copied();
            let got = m.position(name);
            if got != want {
                return Err(format!(
                    "{scheme:?} {sizes:?} nodes {chosen:?}: {name} gave {got:?}, want {want:?} ({:?})",
                    m.scheme
                ));
            }
            if !seen.insert(got) {
                return Err(format!("{name} maps a processor twice"));
            }
        }
        Ok(())
    });
}
