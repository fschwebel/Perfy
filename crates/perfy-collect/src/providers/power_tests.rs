use super::*;
use perfy_model::time::{QpcInstant, Timestamp};
use perfy_win::cpu::{Core, GroupMask, Topology};

fn mask(bits: u64) -> Vec<GroupMask> {
    vec![GroupMask {
        group: 0,
        mask: bits,
    }]
}

/// 2 dies of 2 SMT cores each: core k = logical processors 2k and 2k+1.
fn layout() -> Layout {
    Layout::from_topology(&Topology {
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
    })
    .unwrap()
}

/// The AmdPPM shape: the logical-processor-0 meter has the package and core 0; one meter per other core.
fn names() -> Vec<Vec<String>> {
    let mut v = vec![vec![
        "RAPL_Package0_PKG".to_owned(),
        "RAPL_Package0_Core0_CORE".to_owned(),
    ]];
    v.extend((1..4).map(|k| vec![format!("RAPL_Package0_Core{k}_CORE")]));
    v
}

fn plan() -> Plan {
    Plan::new(&layout(), &names()).unwrap()
}

fn m(energy_pwh: u64, time_100ns: u64) -> emi::Measurement {
    emi::Measurement {
        energy_pwh,
        time_100ns,
    }
}

fn ctx() -> TickCtx {
    TickCtx {
        tick: Timestamp::from_secs(1),
        qpc: QpcInstant(0),
        qpc_frequency: 10_000_000,
    }
}

fn index_of(p: &Plan, metric: &str, entity: &str) -> usize {
    p.series
        .iter()
        .position(|d| d.key.metric.as_str() == metric && d.key.entity.as_str() == entity)
        .unwrap_or_else(|| panic!("{metric}@{entity}"))
}

fn applied(p: &Plan, outcomes: &[Outcome]) -> FrameWriter {
    let mut slots = Slots::new(p.series.len());
    p.apply(outcomes, &mut slots);
    let mut w = FrameWriter::new();
    slots.write(&mut w, SampleFlags::SOURCE_ERROR);
    w
}

fn at(w: &FrameWriter, i: usize) -> (Option<f64>, SampleFlags) {
    let e = w.entries().iter().find(|e| e.0 == i).unwrap();
    (e.1, e.2)
}

fn valid(watts: f64) -> Outcome {
    Outcome::Valid {
        watts,
        joules: watts,
    }
}

// --- channel names and deltas ---------------------------------------------------------------------------------

#[test]
fn channel_names_are_parsed() {
    assert_eq!(parse_channel("RAPL_Package0_PKG"), ChannelKind::Package(0));
    assert_eq!(
        parse_channel("RAPL_Package0_Core15_CORE"),
        ChannelKind::Core {
            package: 0,
            core: 15
        }
    );
    for other in [
        "",
        "RAPL_Package_PKG",
        "RAPL_Package0_Core_CORE",
        "RAPL_Package0_Core3",
        "RAPL_Package+1_PKG",
        "Something else",
    ] {
        assert_eq!(parse_channel(other), ChannelKind::Other, "{other}");
    }
}

#[test]
fn a_step_converts_picowatt_hours_and_100ns_ticks() {
    // 10^10 pWh = 36 J over 10^7 × 100 ns = 1 s.
    let o = step(Some(m(5, 100)), m(10_000_000_005, 10_000_100));
    let Outcome::Valid { watts, joules } = o else {
        panic!("{o:?}")
    };
    assert!((watts - 36.0).abs() < 1e-9, "{watts}");
    assert!((joules - 36.0).abs() < 1e-9, "{joules}");
}

#[test]
fn the_first_reading_and_counter_resets_are_resets() {
    assert_eq!(step(None, m(10, 10)), Outcome::Reset);
    assert_eq!(
        step(Some(m(10, 10)), m(9, 20)),
        Outcome::Reset,
        "energy decreased"
    );
    assert_eq!(
        step(Some(m(10, 10)), m(20, 10)),
        Outcome::Reset,
        "no time elapsed"
    );
    assert_eq!(
        step(Some(m(10, 10)), m(20, 5)),
        Outcome::Reset,
        "time decreased"
    );
    assert_eq!(
        step(Some(m(10, 10)), m(10, 20)),
        Outcome::Valid {
            watts: 0.0,
            joules: 0.0
        },
        "idle is zero, not invalid"
    );
}

// --- plan ---------------------------------------------------------------------------------------------------

#[test]
fn channels_map_to_package_and_core_entities() {
    let p = plan();
    // 5 channels × (power, energy) + 2 CCD sums + package sum + non-core.
    assert_eq!(p.series.len(), 14);
    assert_eq!(p.channels.len(), 5);
    index_of(&p, "cpu.power.package", "cpu/pkg0");
    index_of(&p, "cpu.power.core", "cpu/pkg0/ccd1/core2");
    let e = index_of(&p, "cpu.energy.core", "cpu/pkg0/ccd0/core1");
    assert_eq!(p.series[e].kind, SeriesKind::Delta);
    assert_eq!(p.series[e].unit, Unit::Joule);
    assert_eq!(p.series[e].counter_bits, Some(64));
    index_of(&p, "cpu.power.cores", "cpu/pkg0/ccd0");
    index_of(&p, "cpu.power.cores", "cpu/pkg0/ccd1");
    index_of(&p, "cpu.power.cores", "cpu/pkg0");
    index_of(&p, "cpu.power.noncore", "cpu/pkg0");
    assert!(p.series.iter().all(|d| d.key.source.as_str() == SOURCE));
}

#[test]
fn unknown_duplicate_and_out_of_range_channels_get_no_series() {
    let mut n = names();
    n.push(vec![
        "RAPL_Package0_Core9_CORE".to_owned(),
        "RAPL_Package1_PKG".to_owned(),
        "RAPL_Package0_Core1_CORE".to_owned(),
        "RAPL_Package0_PKG".to_owned(),
        "Other".to_owned(),
    ]);
    assert_eq!(Plan::new(&layout(), &n).unwrap(), plan());
}

#[test]
fn ccds_without_every_core_channel_get_no_sum() {
    let mut n = names();
    n.pop(); // core 3 (CCD 1) has no channel
    let p = Plan::new(&layout(), &n).unwrap();
    assert!(
        !p.series
            .iter()
            .any(|d| d.key.entity.as_str() == "cpu/pkg0/ccd1")
    );
    assert!(
        !p.series
            .iter()
            .any(|d| d.key.metric.as_str() == "cpu.power.noncore")
    );
}

#[test]
fn meters_without_rapl_channels_are_not_present() {
    let e = Plan::new(&layout(), &[vec!["Other".to_owned()]]).unwrap_err();
    assert!(matches!(
        e,
        ProviderError::Unavailable {
            reason: ReasonCode::NotPresent,
            ..
        }
    ));
}

// --- derived series -------------------------------------------------------------------------------------------

#[test]
fn sums_and_noncore_derive_from_the_channels() {
    let p = plan();
    // Channel order: package, core 0, core 1, core 2, core 3.
    let w = applied(
        &p,
        &[valid(60.0), valid(5.0), valid(6.0), valid(7.0), valid(8.0)],
    );
    assert_eq!(
        at(&w, index_of(&p, "cpu.power.cores", "cpu/pkg0/ccd0")).0,
        Some(11.0)
    );
    assert_eq!(
        at(&w, index_of(&p, "cpu.power.cores", "cpu/pkg0/ccd1")).0,
        Some(15.0)
    );
    assert_eq!(
        at(&w, index_of(&p, "cpu.power.cores", "cpu/pkg0")).0,
        Some(26.0)
    );
    assert_eq!(
        at(&w, index_of(&p, "cpu.power.noncore", "cpu/pkg0")).0,
        Some(34.0)
    );
    assert_eq!(
        at(&w, index_of(&p, "cpu.energy.package", "cpu/pkg0")).0,
        Some(60.0)
    );
    assert_eq!(w.entries().len(), p.series.len());
}

#[test]
fn a_reset_or_error_input_invalidates_only_its_derived_series() {
    let p = plan();
    let w = applied(
        &p,
        &[
            valid(60.0),
            valid(5.0),
            valid(6.0),
            Outcome::Reset,
            Outcome::Error,
        ],
    );
    let core2 = index_of(&p, "cpu.power.core", "cpu/pkg0/ccd1/core2");
    let core3 = index_of(&p, "cpu.energy.core", "cpu/pkg0/ccd1/core3");
    assert_eq!(at(&w, core2), (None, SampleFlags::RESET));
    assert_eq!(at(&w, core3), (None, SampleFlags::SOURCE_ERROR));
    assert_eq!(
        at(&w, index_of(&p, "cpu.power.cores", "cpu/pkg0/ccd1")),
        (None, SampleFlags::RESET)
    );
    assert_eq!(
        at(&w, index_of(&p, "cpu.power.cores", "cpu/pkg0/ccd0")).0,
        Some(11.0)
    );
    assert_eq!(
        at(&w, index_of(&p, "cpu.power.noncore", "cpu/pkg0")),
        (None, SampleFlags::RESET)
    );
}

// --- Intel channel names (cpu-support.md §4.1) ------------------------------------------------------------------

#[test]
fn pp0_pp1_and_dram_names_are_parsed_and_other_suffixes_are_unknown() {
    assert_eq!(parse_channel("RAPL_Package0_PP0"), ChannelKind::Cores(0));
    assert_eq!(parse_channel("RAPL_Package1_PP1"), ChannelKind::Graphics(1));
    // Item 221: the memory channel a Core i5-8250U laptop exposed.
    assert_eq!(parse_channel("RAPL_Package0_DRAM"), ChannelKind::Dram(0));
    for other in [
        "RAPL_Package0_PP2",
        "RAPL_Package_PP0",
        "RAPL_Package0_PSYS",
    ] {
        assert_eq!(parse_channel(other), ChannelKind::Other, "{other}");
    }
    let names = vec![
        vec![
            "RAPL_Package0_PKG".to_owned(),
            "RAPL_Package0_PP0".to_owned(),
            "RAPL_Package0_DRAM".to_owned(),
        ],
        vec![
            "RAPL_Package0_PSYS".to_owned(),
            "RAPL_Package0_DRAM".to_owned(),
            "RAPL_Package0_Core3_CORE".to_owned(),
        ],
    ];
    assert_eq!(unknown_channels(&names), ["RAPL_Package0_PSYS"]);
    assert!(
        unknown_channels(&self::names()).is_empty(),
        "AmdPPM names are all known"
    );
}

/// The i9-13900K layout of cpu-support.md §8.1.
fn intel_layout() -> Layout {
    let f = crate::providers::cpu::fixture::Fixture::load("i9-13900k");
    Layout::from_topology(&f.topology()).unwrap()
}

/// The Intel shape a Core i5-8250U laptop exposed (tester check T1, 2026-11-11): package, PP0, PP1 and DRAM.
fn intel_names() -> Vec<Vec<String>> {
    vec![vec![
        "RAPL_Package0_PKG".to_owned(),
        "RAPL_Package0_PP0".to_owned(),
        "RAPL_Package0_PP1".to_owned(),
        "RAPL_Package0_DRAM".to_owned(),
    ]]
}

/// §4.1: PP0 is the package's cores power, PP1 its graphics and DRAM its memory (item 221); no core group gets a
/// power value; non-core is the package minus PP0.
#[test]
fn intel_pp0_pp1_and_dram_give_package_cores_graphics_and_memory_power() {
    let p = Plan::new(&intel_layout(), &intel_names()).unwrap();
    let mut keys: Vec<String> = p
        .series
        .iter()
        .map(|d| format!("{}@{}", d.key.metric.as_str(), d.key.entity))
        .collect();
    keys.sort();
    assert_eq!(
        keys,
        [
            "cpu.energy.dram@cpu/pkg0",
            "cpu.energy.graphics@cpu/pkg0",
            "cpu.energy.package@cpu/pkg0",
            "cpu.power.cores@cpu/pkg0",
            "cpu.power.dram@cpu/pkg0",
            "cpu.power.graphics@cpu/pkg0",
            "cpu.power.noncore@cpu/pkg0",
            "cpu.power.package@cpu/pkg0",
        ]
    );
    let e = index_of(&p, "cpu.energy.graphics", "cpu/pkg0");
    assert_eq!(p.series[e].counter_bits, Some(64));
    // Channel order: package, PP1, DRAM, then PP0 (mapped once the core channels are known).
    let w = applied(&p, &[valid(100.0), valid(10.0), valid(3.0), valid(70.0)]);
    assert_eq!(
        at(&w, index_of(&p, "cpu.power.dram", "cpu/pkg0")).0,
        Some(3.0)
    );
    assert_eq!(
        at(&w, index_of(&p, "cpu.power.cores", "cpu/pkg0")).0,
        Some(70.0)
    );
    assert_eq!(
        at(&w, index_of(&p, "cpu.power.graphics", "cpu/pkg0")).0,
        Some(10.0)
    );
    assert_eq!(
        at(&w, index_of(&p, "cpu.power.noncore", "cpu/pkg0")).0,
        Some(30.0)
    );
    assert_eq!(w.entries().len(), p.series.len());
    let w = applied(
        &p,
        &[valid(100.0), Outcome::Error, valid(3.0), Outcome::Reset],
    );
    assert_eq!(
        at(&w, index_of(&p, "cpu.power.cores", "cpu/pkg0")),
        (None, SampleFlags::RESET)
    );
    assert_eq!(
        at(&w, index_of(&p, "cpu.power.noncore", "cpu/pkg0")),
        (None, SampleFlags::RESET)
    );
    assert_eq!(
        at(&w, index_of(&p, "cpu.energy.graphics", "cpu/pkg0")),
        (None, SampleFlags::SOURCE_ERROR)
    );
}

/// Core channels win over PP0: on a meter set with both, the AMD plan is unchanged.
#[test]
fn pp0_is_ignored_where_core_channels_exist() {
    let mut n = names();
    n.push(vec![
        "RAPL_Package0_PP0".to_owned(),
        "RAPL_Package0_PP0".to_owned(),
    ]);
    assert_eq!(Plan::new(&layout(), &n).unwrap(), plan());
}

/// PP1 alone is enough for the provider to run; PP0 or PP1 of a package the layout lacks gets no series.
#[test]
fn a_graphics_channel_alone_is_a_plan_and_foreign_packages_are_skipped() {
    let p = Plan::new(
        &intel_layout(),
        &[vec![
            "RAPL_Package0_PP1".to_owned(),
            "RAPL_Package3_PP0".to_owned(),
            "RAPL_Package3_PP1".to_owned(),
        ]],
    )
    .unwrap();
    assert_eq!(p.series.len(), 2);
    assert_eq!(p.channels.len(), 1);
    let e = Plan::new(&intel_layout(), &[vec!["RAPL_Package3_PP0".to_owned()]]).unwrap_err();
    assert!(matches!(
        e,
        ProviderError::Unavailable {
            reason: ReasonCode::NotPresent,
            ..
        }
    ));
}

// --- this PC ----------------------------------------------------------------------------------------------------

/// Any Windows 11 PC: either no RAPL energy meter (Unavailable, not an error) or two samples where the first is a
/// reset and the second gives finite, non-negative channel values.
#[test]
fn os_power_provider_samples_twice_with_an_invalid_first_sample() {
    let mut p = match PowerProvider::new() {
        Ok(p) => p,
        Err(ProviderError::Unavailable { reason, .. }) => {
            assert!(matches!(
                reason,
                ReasonCode::NotPresent | ReasonCode::NotSupported
            ));
            return;
        }
        Err(e) => panic!("{e}"),
    };
    let series = p.describe();
    let mut first = FrameWriter::new();
    p.sample(&ctx(), &mut first).unwrap();
    assert_eq!(first.entries().len(), series.len());
    for c in &p.plan.channels {
        assert_eq!(at(&first, c.power), (None, SampleFlags::RESET), "BC-02");
        if let Some(e) = c.energy {
            assert_eq!(at(&first, e), (None, SampleFlags::RESET));
        }
    }
    std::thread::sleep(std::time::Duration::from_millis(200));
    let mut second = FrameWriter::new();
    p.sample(&ctx(), &mut second).unwrap();
    assert_eq!(second.entries().len(), series.len());
    for c in &p.plan.channels {
        let w = at(&second, c.power)
            .0
            .expect("power valid on the second sample");
        let j = c
            .energy
            .map_or(Some(0.0), |e| at(&second, e).0)
            .expect("energy valid on the second sample");
        assert!(w >= 0.0 && j >= 0.0, "{w} W, {j} J");
    }
    p.on_event(&RuntimeEvent::Resume);
    let mut third = FrameWriter::new();
    p.sample(&ctx(), &mut third).unwrap();
    let c = &p.plan.channels[0];
    assert_eq!(at(&third, c.power), (None, SampleFlags::RESET));
}

/// This machine (Ryzen 9 9950X3D, AmdPPM): one package and 16 core channels; physical ranges. Prints the values
/// and the sample() duration (run with `--no-capture`).
#[test]
fn hw_power_channels_and_ranges() {
    let mut p = PowerProvider::new().unwrap();
    let kinds =
        |pred: fn(&ChannelKind) -> bool| p.plan.channels.iter().filter(|c| pred(&c.kind)).count();
    assert_eq!(kinds(|k| matches!(k, ChannelKind::Package(0))), 1);
    assert_eq!(kinds(|k| matches!(k, ChannelKind::Core { .. })), 16);
    assert_eq!(p.plan.series.len(), 17 * 2 + 2 + 2);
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
    let pkg = at(&w, index_of(&p.plan, "cpu.power.package", "cpu/pkg0"))
        .0
        .unwrap();
    assert!((3.0..=300.0).contains(&pkg), "{pkg} W");
    for c in &p.plan.channels {
        let v = at(&w, c.power).0.unwrap();
        assert!((0.0..=300.0).contains(&v), "{v} W");
    }
    let cores = at(&w, index_of(&p.plan, "cpu.power.cores", "cpu/pkg0"))
        .0
        .unwrap();
    let noncore = at(&w, index_of(&p.plan, "cpu.power.noncore", "cpu/pkg0"))
        .0
        .unwrap();
    times.sort();
    eprintln!(
        "package {pkg:.1} W, cores {cores:.1} W, non-core {noncore:.1} W; power sample(): median {:?}, max {:?}",
        times[times.len() / 2],
        times[times.len() - 1]
    );
}

/// This machine: latency of each meter's IOCTL_EMI_GET_MEASUREMENT (diagnostic; run with `--no-capture`).
#[test]
fn hw_emi_measurement_latency_per_meter() {
    let p = PowerProvider::new().unwrap();
    let mut worst = vec![std::time::Duration::ZERO; p.meters.len()];
    let mut total = Vec::new();
    for _ in 0..20 {
        let t_all = std::time::Instant::now();
        for (i, m) in p.meters.iter().enumerate() {
            let t0 = std::time::Instant::now();
            m.measure().unwrap();
            worst[i] = worst[i].max(t0.elapsed());
        }
        total.push(t_all.elapsed());
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    total.sort();
    let worst_ms: Vec<String> = worst
        .iter()
        .map(|d| format!("{:.1}", d.as_secs_f64() * 1e3))
        .collect();
    eprintln!(
        "EMI all meters: median {:?}, max {:?}; worst per meter (ms): {}",
        total[total.len() / 2],
        total[total.len() - 1],
        worst_ms.join(" ")
    );
}

/// This machine: whole-read latency with the meters read one after the other, and read concurrently from scoped
/// threads (figures with `--no-capture`). The provider's own lane (M2a, 4137140f) is what keeps these stalls off
/// the 20 ms fast lane; on it, the median read must stay within the LATE grace and the slowest under the hang
/// limit of a 1 s slow lane (twice its period, never less than the fast lane's limit).
#[test]
fn hw_emi_sequential_and_parallel_read_latency() {
    let p = PowerProvider::new().unwrap();
    let mut seq = Vec::new();
    let mut par = Vec::new();
    for _ in 0..40 {
        let t = std::time::Instant::now();
        for m in &p.meters {
            m.measure().unwrap();
        }
        seq.push(t.elapsed());
        std::thread::sleep(std::time::Duration::from_millis(50));
        let t = std::time::Instant::now();
        std::thread::scope(|s| {
            let handles: Vec<_> = p.meters.iter().map(|m| s.spawn(|| m.measure())).collect();
            for h in handles {
                h.join().unwrap().unwrap();
            }
        });
        par.push(t.elapsed());
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    seq.sort();
    par.sort();
    let q = |v: &[std::time::Duration], f: f64| {
        v[((v.len() - 1) as f64 * f) as usize].as_secs_f64() * 1e3
    };
    eprintln!(
        "EMI sequential ms: median {:.2}, p90 {:.2}, max {:.2}; parallel ms: median {:.2}, p90 {:.2}, max {:.2}",
        q(&seq, 0.5),
        q(&seq, 0.9),
        q(&seq, 1.0),
        q(&par, 0.5),
        q(&par, 0.9),
        q(&par, 1.0)
    );
    let limits = crate::runtime::RuntimeConfig::default();
    let grace_ms = limits.grace_us as f64 / 1e3;
    let hang_ms = limits.fast_hard_limit_us.max(2_000_000) as f64 / 1e3;
    assert!(
        q(&seq, 0.5) < grace_ms,
        "median EMI read {:.1} ms is past the LATE grace of {grace_ms} ms",
        q(&seq, 0.5)
    );
    assert!(
        q(&seq, 1.0) < hang_ms,
        "slowest EMI read {:.1} ms reaches the hang limit of {hang_ms} ms",
        q(&seq, 1.0)
    );
}

/// EMI reads stall for tens to hundreds of milliseconds under load (sensors.md section 3.3), over the 20 ms
/// fast-lane budget: the provider runs on a lane of its own, still at 1 s (group 1).
#[test]
fn os_the_power_provider_runs_on_its_own_one_second_lane() {
    let p = match PowerProvider::new() {
        Ok(p) => p,
        Err(ProviderError::Unavailable { .. }) => return,
        Err(e) => panic!("{e}"),
    };
    assert_eq!(
        p.cadence(),
        Cadence {
            period_us: 1_000_000,
            lane: Lane::Slow
        }
    );
}
