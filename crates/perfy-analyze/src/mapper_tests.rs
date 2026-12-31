use super::*;
use crate::inventory::Inventory;
use crate::synth;
use perfy_model::identity::{MetricName, SourceName};
use perfy_model::metrics;
use std::sync::Arc;

fn key(metric: &str, entity: EntityKey) -> SeriesKey {
    let form = EntityForm::of(&entity).expect("form");
    let source = metrics::rows(metric)
        .find(|r| r.entities.contains(&form))
        .expect("catalogued")
        .source;
    SeriesKey {
        metric: MetricName::new(metric).expect("name"),
        entity,
        source: SourceName::new(source).expect("source"),
    }
}

/// A layout over `keys`, with ids in order.
fn layout(keys: &[SeriesKey]) -> Layout {
    Layout::new(
        keys.iter()
            .enumerate()
            .map(|(i, k)| (SeriesId(i as u32), k)),
    )
}

fn id_of(keys: &[SeriesKey], metric: &str, entity: &EntityKey) -> SeriesId {
    SeriesId(
        keys.iter()
            .position(|k| k.metric.as_str() == metric && &k.entity == entity)
            .expect("series") as u32,
    )
}

fn row(pid: u64, image: &str, cpu_s: f64) -> ProcRowIn {
    ProcRowIn {
        pid,
        create_time: 1_000 + pid as i64,
        parent_pid: 4,
        image: image.into(),
        cpu_time: Some((cpu_s * 1e7) as i64),
        working_set: 100,
        private_bytes: 50,
        io_read: Some(4),
        io_write: Some(0),
        gpu: None,
        in_run: false,
        run_render: false,
    }
}

#[test]
fn every_metric_the_mapper_reads_is_in_the_catalogue() {
    for (metric, form) in READS {
        assert!(
            metrics::rows(metric).any(|r| r.entities.contains(form)),
            "{metric} on {} is not in perfy_model::metrics",
            form.label()
        );
    }
}

#[test]
fn the_read_list_and_the_field_table_agree() {
    for (metric, form) in READS {
        assert!(field(metric, *form).is_some(), "{metric} {}", form.label());
    }
    for spec in metrics::METRICS {
        for form in spec.entities {
            if field(spec.metric, *form).is_some() {
                assert!(
                    READS.contains(&(spec.metric, *form)),
                    "{} {} is mapped but not in READS",
                    spec.metric,
                    form.label()
                );
            }
        }
    }
}

#[test]
fn the_layout_does_not_depend_on_the_order_of_the_series() {
    let series = synth::reference_series();
    let mut reversed: Vec<SeriesKey> = series.iter().map(|d| d.key.clone()).collect();
    let forward = layout(&reversed);
    reversed.reverse();
    let backward = layout(&reversed);
    assert_eq!(forward.gpus, backward.gpus);
    assert_eq!(forward.disks, backward.disks);
    assert_eq!(forward.nets, backward.nets);
    assert_eq!(forward.ccds, backward.ccds);
    assert_eq!(forward.logical_processors(), 32);
    assert_eq!(forward.gpus, synth::gpu_entities().to_vec());
}

#[test]
fn busy_is_the_mean_over_unparked_processors_and_u_core_the_mean_of_the_busier_sibling() {
    let lps: Vec<EntityKey> = (0..4)
        .map(|lp| EntityKey::cpu_logical(0, 0, lp / 2, lp))
        .collect();
    let mut keys: Vec<SeriesKey> = lps.iter().map(|e| key("cpu.busy", e.clone())).collect();
    keys.extend(lps.iter().map(|e| key("cpu.parked", e.clone())));
    let mut m = Mapper::new(layout(&keys));
    // Core 0: LP 0 at 1.0, LP 1 at 0.0; core 1 parked (LP 2 at 0.04, LP 3 at 0.02).
    let busy = [1.0, 0.0, 0.04, 0.02];
    let parked = [0.0, 0.0, 1.0, 1.0];
    let samples: Vec<(SeriesId, Option<f64>)> = busy
        .iter()
        .chain(parked.iter())
        .enumerate()
        .map(|(i, v)| (SeriesId(i as u32), Some(*v)))
        .collect();
    let i = m.second(Timestamp::from_secs(10), &samples, None);
    assert_eq!(i.cpu.busy, Some(0.5));
    assert_eq!(i.cpu.busy_core, Some(1.0));
    assert_eq!(i.cpu.unparked, Some(2));
    assert_eq!(i.cpu.parked_max_busy, Some(0.04));
    assert_eq!(i.cpu.max_lp_busy, Some(1.0));
}

/// Two CCDs of two logical processors each, with their per-CCD busy series.
fn two_ccd_keys() -> Vec<SeriesKey> {
    let lps: Vec<EntityKey> = (0..4u16)
        .map(|lp| EntityKey::cpu_logical(0, lp / 2, lp / 2, lp))
        .collect();
    let mut keys: Vec<SeriesKey> = lps.iter().map(|e| key("cpu.busy", e.clone())).collect();
    keys.extend(lps.iter().map(|e| key("cpu.parked", e.clone())));
    keys.extend((0..2).map(|c| key("cpu.busy", EntityKey::cpu_ccd(0, c))));
    keys
}

/// TWO-SOCKET (#182, DEC-190): with two processors the classifier reads every logical processor of both (the
/// machine's load: one processor at 100 % and the other at 0 % is 50 %), counts both processors' logical processors
/// and cores, and keeps one group per processor, in package order. Its package-level readings (temperatures, limits,
/// clock) are the lowest package's (`Layout::package`).
#[test]
fn two_processors_give_the_machine_wide_load() {
    // Cores and logical processors numbered across the machine, as the collector numbers them.
    let lps: Vec<EntityKey> = (0..8u16)
        .map(|lp| EntityKey::cpu_logical(lp / 4, 0, lp / 2, lp))
        .collect();
    let mut keys: Vec<SeriesKey> = lps.iter().map(|e| key("cpu.busy", e.clone())).collect();
    keys.extend((0..2).map(|p| key("cpu.busy", EntityKey::cpu_ccd(p, 0))));
    let l = layout(&keys);
    assert_eq!(
        (
            l.logical_processors(),
            l.cores,
            l.ccds.clone(),
            l.package.clone()
        ),
        (
            8,
            4,
            vec![EntityKey::cpu_ccd(0, 0), EntityKey::cpu_ccd(1, 0)],
            None
        )
    );
    let mut m = Mapper::new(l);
    let samples: Vec<(SeriesId, Option<f64>)> = [1.0, 1.0, 1.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0]
        .into_iter()
        .enumerate()
        .map(|(i, v)| (SeriesId(i as u32), Some(v)))
        .collect();
    let cpu = m.second(Timestamp::from_secs(1), &samples, None).cpu;
    assert_eq!((cpu.busy, cpu.ccd_busy), (Some(0.5), vec![1.0, 0.0]));
}

/// The package-level metrics of #184 and #193, in the order of [`package_keys`].
const PACKAGE_METRICS: [&str; 15] = [
    "cpu.tctl",
    "cpu.htc.limit",
    "cpu.ppt",
    "cpu.ppt.limit",
    "cpu.temp.package",
    "cpu.temp.limit",
    "cpu.throttle",
    "cpu.pl1.limit",
    "cpu.pl2.limit",
    "cpu.pl1.time",
    "cpu.power.package",
    "cpu.freq.actual",
    "cpu.dpc",
    "cpu.interrupt",
    "cpu.busy",
];

/// Indexes in [`PACKAGE_METRICS`].
const TCTL: usize = 0;
const HTC: usize = 1;
const PPT: usize = 2;
const PPT_LIMIT: usize = 3;
const TEMP: usize = 4;
const TEMP_LIMIT: usize = 5;
const THROTTLE: usize = 6;
const PL1: usize = 7;
const POWER: usize = 10;
const FREQ: usize = 11;
const DPC: usize = 12;
const BUSY: usize = 14;

/// The readings of one package in [`PACKAGE_METRICS`] order.
type Readings = [Option<f64>; 15];

/// Every metric of [`PACKAGE_METRICS`] on each package of `packages`, in that order.
fn package_keys(packages: &[u16]) -> Vec<SeriesKey> {
    packages
        .iter()
        .flat_map(|p| {
            PACKAGE_METRICS
                .iter()
                .map(move |m| key(m, EntityKey::cpu_package(*p)))
        })
        .collect()
}

/// Every metric of [`PACKAGE_METRICS`] on packages 0 and 1, package 0's first.
fn two_package_keys() -> Vec<SeriesKey> {
    package_keys(&[0, 1])
}

/// The samples of one second: each package's readings, in [`package_keys`] order.
fn package_samples(readings: &[Readings]) -> Vec<(SeriesId, Option<f64>)> {
    readings
        .iter()
        .flatten()
        .enumerate()
        .map(|(i, v)| (SeriesId(i as u32), *v))
        .collect()
}

/// The samples of one second of [`two_package_keys`].
fn two_package_samples(first: Readings, second: Readings) -> Vec<(SeriesId, Option<f64>)> {
    package_samples(&[first, second])
}

/// The tags of the last of `seconds` identical seconds over `keys`, with the CPU_ALL gate open.
fn tags_of(
    keys: &[SeriesKey],
    readings: &[Readings],
    tjmax_c: Option<f64>,
    seconds: usize,
) -> crate::label::Tags {
    let l = layout(keys);
    let mut inv = l.inventory(&MachineFacts::default());
    inv.cpu.tjmax_c = tjmax_c;
    let mut m = Mapper::new(l);
    let mut state = crate::tags::TagState::new();
    let mut tags = crate::label::Tags::EMPTY;
    for s in 0..seconds {
        let input = m.second(
            Timestamp::from_secs(1 + s as i64),
            &package_samples(readings),
            None,
        );
        let ctx = crate::score::ScoreContext {
            inv: &inv,
            wan_bps: None,
            workload: None,
            frames: None,
            frames_applicable: false,
            vram: &[],
            render_gpu: None,
            model_gpu: None,
        };
        let capped = crate::label::CappedTest::default();
        let ti = crate::tags::TagInputs {
            input: &input,
            ctx: &ctx,
            top: None,
            cpu_all_smoothed: Some(1.0),
            capped: &capped,
            vram: &[],
            gpu_on: &[],
            net_on: &[],
        };
        tags = state.evaluate(&ti).0;
    }
    tags
}

/// A package at its limits: Tctl 94 °C at a 95 °C cHTC limit, PPT 199 W of 200 W, PL1 throttling, busy.
fn limited() -> Readings {
    let mut r: Readings = [None; 15];
    (r[TCTL], r[HTC], r[PPT], r[PPT_LIMIT]) = (Some(94.0), Some(95.0), Some(199.0), Some(200.0));
    r[THROTTLE] = Some(f64::from(perfy_model::board::intel_msr::throttle::PL1));
    (r[FREQ], r[BUSY]) = (Some(3.5e9), Some(1.0));
    r
}

/// A package far from its limits: Tctl 60 °C, PPT 90 W of 200 W, no throttling, busy.
fn relaxed() -> Readings {
    let mut r: Readings = [None; 15];
    (r[TCTL], r[HTC], r[PPT], r[PPT_LIMIT]) = (Some(60.0), Some(95.0), Some(90.0), Some(200.0));
    r[THROTTLE] = Some(0.0);
    (r[FREQ], r[BUSY]) = (Some(4.0e9), Some(1.0));
    r
}

/// The limit tags of [`limited`].
const LIMIT_TAGS: [crate::label::Tag; 3] = [
    crate::label::Tag::Pl1Limit,
    crate::label::Tag::PptLimit,
    crate::label::Tag::ThermalLimit,
];

/// #184, #193 (BC-2927): with several packages the classifier gets each package's own readings, and as the single
/// values the clock package's (the busiest with a clock reading), each value with its limit from that package only
/// (package 1 has no PL1: none, not package 0's); the throttle bits are the OR, DPC and interrupt time the highest.
#[test]
fn two_processors_give_each_packages_readings_and_the_clock_packages_values() {
    let l = layout(&two_package_keys());
    assert_eq!(
        l.packages,
        vec![EntityKey::cpu_package(0), EntityKey::cpu_package(1)]
    );
    assert_eq!(
        l.package,
        Some(EntityKey::cpu_package(0)),
        "labels stay on package 0"
    );
    let pl1 = f64::from(perfy_model::board::intel_msr::throttle::PL1);
    let mut first: Readings = [None; 15];
    (first[TEMP], first[TEMP_LIMIT], first[PL1], first[POWER]) =
        (Some(60.0), Some(100.0), Some(150.0), Some(100.0));
    (first[THROTTLE], first[FREQ], first[DPC], first[BUSY]) =
        (Some(0.0), Some(4.0e9), Some(0.01), Some(0.2));
    let mut second: Readings = [None; 15];
    (second[TEMP], second[TEMP_LIMIT], second[POWER]) = (Some(98.0), Some(100.0), Some(145.0));
    (second[THROTTLE], second[FREQ], second[DPC], second[BUSY]) =
        (Some(pl1), Some(3.5e9), Some(0.05), Some(0.9));
    let cpu = Mapper::new(l)
        .second(
            Timestamp::from_secs(1),
            &two_package_samples(first, second),
            None,
        )
        .cpu;
    let msr = cpu.msr.expect("msr");
    assert_eq!(
        (
            cpu.packages.iter().map(|p| p.package).collect::<Vec<_>>(),
            cpu.packages[1].pl1_w,
            cpu.packages[0].pl1_w,
            (
                msr.package_temp_c,
                msr.temp_limit_c,
                msr.pl1_w,
                msr.throttle
            ),
            (cpu.package_power_w, cpu.freq_mhz, cpu.dpc_time),
        ),
        (
            vec![0, 1],
            None,
            Some(150.0),
            (
                Some(98.0),
                Some(100.0),
                None,
                Some(perfy_model::board::intel_msr::throttle::PL1)
            ),
            (Some(145.0), Some(3500.0), Some(0.05)),
        )
    );
}

/// #193 (review Low 2): the package clock is the busiest package's: a nearly idle package's low clock (a load pinned
/// to the other processor) is not the clock of the run. Failed before the fix: the lowest clock, 1 200 MHz.
#[test]
fn the_package_clock_is_the_busiest_packages() {
    let mut busy: Readings = [None; 15];
    (busy[FREQ], busy[BUSY]) = (Some(4.0e9), Some(1.0));
    let mut idle: Readings = [None; 15];
    (idle[FREQ], idle[BUSY]) = (Some(1.2e9), Some(0.02));
    for (first, second) in [(busy, idle), (idle, busy)] {
        let cpu = Mapper::new(layout(&two_package_keys()))
            .second(
                Timestamp::from_secs(1),
                &two_package_samples(first, second),
                None,
            )
            .cpu;
        assert_eq!(cpu.freq_mhz, Some(4000.0));
    }
}

/// #184 (BC-2927): a limit that only the second processor hits is classified: PL1 throttling in its throttle bits,
/// its PPT at the limit and its Tctl at its cHTC limit. Failed before #184: no tag, package 0 was read alone.
#[test]
fn a_limit_hit_by_the_second_processor_only_is_classified() {
    let tags = tags_of(&two_package_keys(), &[relaxed(), limited()], None, 5);
    for tag in LIMIT_TAGS {
        assert!(tags.contains(tag), "{tag:?}: {tags}");
    }
    let tags = tags_of(&two_package_keys(), &[relaxed(), relaxed()], None, 5);
    for tag in LIMIT_TAGS {
        assert!(!tags.contains(tag), "{tag:?}: {tags}");
    }
}

/// #193 (review Medium 1): each package is judged against its own limit as the classifier takes it. A garbage cHTC
/// (1 °C) on package 1 does not hide package 0 at its limit (#184 chose package 1 for its largest headroom); a
/// package without a cHTC of its own is compared with the model's TjMax (#184 left it out); a negative or zero PPT
/// limit on package 1 does not hide package 0 at its PPT limit.
#[test]
fn a_garbage_or_missing_limit_on_one_package_does_not_hide_the_others() {
    let keys = two_package_keys();
    let mut garbage = relaxed();
    garbage[HTC] = Some(1.0);
    let tags = tags_of(&keys, &[limited(), garbage], None, 5);
    assert!(tags.contains(crate::label::Tag::ThermalLimit), "{tags}");
    let (mut cool, mut hot) = (relaxed(), limited());
    (cool[TCTL], hot[HTC]) = (Some(70.0), None);
    let tags = tags_of(&keys, &[cool, hot], Some(95.0), 5);
    assert!(tags.contains(crate::label::Tag::ThermalLimit), "{tags}");
    let tags = tags_of(&keys, &[cool, hot], None, 5);
    assert!(
        !tags.contains(crate::label::Tag::ThermalLimit),
        "no limit: {tags}"
    );
    for bad in [-200.0, 0.0] {
        let mut other = relaxed();
        other[PPT_LIMIT] = Some(bad);
        let tags = tags_of(&keys, &[limited(), other], None, 1);
        assert!(tags.contains(crate::label::Tag::PptLimit), "{bad}: {tags}");
    }
}

/// #193 (review Low 3): the measured PPT limit rule compares each package's power with its own PPT limit. Package 1
/// at 98 W of its 100 W is a power limit; #184 paired package 1's power with package 0's 1 000 W limit.
#[test]
fn the_power_limit_pairs_each_packages_power_with_its_own_ppt_limit() {
    let mut first: Readings = [None; 15];
    (first[POWER], first[PPT_LIMIT], first[FREQ], first[BUSY]) =
        (Some(150.0), Some(1000.0), Some(4.0e9), Some(1.0));
    let mut second: Readings = [None; 15];
    (second[POWER], second[PPT_LIMIT], second[FREQ], second[BUSY]) =
        (Some(98.0), Some(100.0), Some(4.0e9), Some(1.0));
    let tags = tags_of(&two_package_keys(), &[first, second], None, 1);
    assert!(
        tags.contains(crate::label::Tag::ProbablePowerLimit),
        "{tags}"
    );
    let tags = tags_of(&two_package_keys(), &[first, first], None, 1);
    assert!(
        !tags.contains(crate::label::Tag::ProbablePowerLimit),
        "{tags}"
    );
}

/// #193 (AGENTS.md §15, review Low 5): a value that is not a number or infinite on one package, for each combined
/// field, is no reading of that package: the mapper does not panic, the package's own reading is left out, and the
/// other package's limits are still classified.
#[test]
fn a_garbage_value_on_one_package_leaves_the_other_classified() {
    let keys = two_package_keys();
    for field in 0..PACKAGE_METRICS.len() {
        for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            let mut other = relaxed();
            other[field] = Some(bad);
            let cpu = Mapper::new(layout(&keys))
                .second(
                    Timestamp::from_secs(1),
                    &two_package_samples(limited(), other),
                    None,
                )
                .cpu;
            assert_eq!(
                cpu.packages.get(1).map(|p| p.package),
                Some(1),
                "{} {bad}",
                PACKAGE_METRICS[field]
            );
            assert!(
                cpu.dpc_time.is_none_or(f64::is_finite),
                "{} {bad}",
                PACKAGE_METRICS[field]
            );
            let tags = tags_of(&keys, &[limited(), other], None, 5);
            for tag in LIMIT_TAGS {
                assert!(
                    tags.contains(tag),
                    "{} {bad} {tag:?}: {tags}",
                    PACKAGE_METRICS[field]
                );
            }
        }
    }
}

/// #193 (review Low 5): package numbers far apart (0 and 65 535) are two packages; a limit on the second is
/// classified and its number kept.
#[test]
fn sparse_package_numbers_are_two_packages() {
    let keys = package_keys(&[0, u16::MAX]);
    let l = layout(&keys);
    assert_eq!(
        l.packages,
        vec![EntityKey::cpu_package(0), EntityKey::cpu_package(u16::MAX)]
    );
    let cpu = Mapper::new(l)
        .second(
            Timestamp::from_secs(1),
            &package_samples(&[relaxed(), limited()]),
            None,
        )
        .cpu;
    assert_eq!(
        cpu.packages.iter().map(|p| p.package).collect::<Vec<_>>(),
        [0, u16::MAX]
    );
    let tags = tags_of(&keys, &[relaxed(), limited()], None, 5);
    for tag in LIMIT_TAGS {
        assert!(tags.contains(tag), "{tag:?}: {tags}");
    }
}

/// #193 (review Low 5): one package with values and no limits next to one with both: the first is compared with
/// the model's TjMax when the facts give one, and gives no thermal limit without; nothing panics.
#[test]
fn a_package_with_values_and_no_limits_is_compared_with_tjmax() {
    let keys = two_package_keys();
    let mut bare: Readings = [None; 15];
    (bare[TCTL], bare[POWER], bare[FREQ], bare[BUSY]) =
        (Some(94.0), Some(120.0), Some(4.0e9), Some(1.0));
    let tags = tags_of(&keys, &[bare, relaxed()], Some(95.0), 5);
    assert!(tags.contains(crate::label::Tag::ThermalLimit), "{tags}");
    let tags = tags_of(&keys, &[bare, relaxed()], None, 5);
    assert!(!tags.contains(crate::label::Tag::ThermalLimit), "{tags}");
}

/// X3D-PLACEMENT: a CCD is parked when every one of its logical processors is.
#[test]
fn a_ccd_is_parked_when_all_its_processors_are() {
    let keys = two_ccd_keys();
    let mut m = Mapper::new(layout(&keys));
    let second = |m: &mut Mapper, parked: [f64; 4]| {
        let values = [0.5, 0.4, 0.0, 0.0]
            .into_iter()
            .chain(parked)
            .chain([0.45, 0.0]);
        let samples: Vec<(SeriesId, Option<f64>)> = values
            .enumerate()
            .map(|(i, v)| (SeriesId(i as u32), Some(v)))
            .collect();
        m.second(Timestamp::from_secs(10), &samples, None).cpu
    };
    assert_eq!(
        second(&mut m, [0.0, 0.0, 1.0, 1.0]).ccd_parked,
        [false, true]
    );
    assert_eq!(
        second(&mut m, [0.0, 0.0, 1.0, 0.0]).ccd_parked,
        [false, false],
        "one unparked processor keeps the CCD unparked"
    );
    let busy_only: Vec<SeriesKey> = keys
        .iter()
        .filter(|k| k.metric.as_str() != "cpu.parked")
        .cloned()
        .collect();
    let mut m = Mapper::new(layout(&busy_only));
    let i = m.second(Timestamp::from_secs(10), &[(SeriesId(0), Some(0.5))], None);
    assert!(i.cpu.ccd_parked.is_empty(), "unknown without parked flags");
}

/// X3D-PLACEMENT: the V-Cache CCD is the one whose L3 fact is the strictly largest, whichever its number.
#[test]
fn the_v_cache_ccd_comes_from_the_l3_facts() {
    let l = layout(&two_ccd_keys());
    let facts = |sizes: &[(u16, u64)]| {
        let items: Vec<Item> = sizes
            .iter()
            .map(|(c, b)| Item::new(&format!("cpu.pkg0.ccd{c}.l3_bytes"), &b.to_string()).unwrap())
            .collect();
        MachineFacts::from_items(&items)
    };
    let vcache =
        |f: &MachineFacts| -> Vec<bool> { l.inventory(f).ccds.iter().map(|c| c.vcache).collect() };
    assert_eq!(
        vcache(&facts(&[(0, 32 << 20), (1, 96 << 20)])),
        [false, true]
    );
    assert_eq!(
        vcache(&facts(&[(0, 96 << 20), (1, 32 << 20)])),
        [true, false]
    );
    assert_eq!(
        vcache(&facts(&[(0, 32 << 20), (1, 32 << 20)])),
        [false, false],
        "symmetric"
    );
    assert_eq!(
        vcache(&facts(&[(0, 96 << 20)])),
        [false, false],
        "a size missing"
    );
    assert_eq!(vcache(&MachineFacts::default()), [false, false]);
}

/// PG-05: on a part with two core types (a Ryzen AI 9 HX 370: a Zen 5 CCX with 16 MiB of L3 and a Zen 5c CCX with
/// 8 MiB, the groups `p_cores` and `e_cluster` when Windows reports two efficiency classes) the larger L3 is no
/// V-Cache: only CCDs take part. CCDs keep the relative rule (this machine's 9950X3D), with or without kind facts.
#[test]
fn only_ccds_can_hold_the_v_cache() {
    let l = layout(&two_ccd_keys());
    let facts = |groups: &[(u16, u64, Option<&str>)]| {
        let mut items: Vec<Item> = Vec::new();
        for (c, bytes, kind) in groups {
            items
                .push(Item::new(&format!("cpu.pkg0.ccd{c}.l3_bytes"), &bytes.to_string()).unwrap());
            if let Some(k) = kind {
                items.push(Item::new(&format!("cpu.pkg0.ccd{c}.kind"), k).unwrap());
            }
        }
        MachineFacts::from_items(&items)
    };
    let vcache =
        |f: &MachineFacts| -> Vec<bool> { l.inventory(f).ccds.iter().map(|c| c.vcache).collect() };
    let hx370 = facts(&[
        (0, 16 << 20, Some("p_cores")),
        (1, 8 << 20, Some("e_cluster")),
    ]);
    assert_eq!(vcache(&hx370), [false, false], "two core types");
    let x3d = facts(&[(0, 96 << 20, Some("ccd")), (1, 32 << 20, Some("ccd"))]);
    assert_eq!(vcache(&x3d), [true, false]);
    let one_kind = facts(&[(0, 96 << 20, Some("ccd")), (1, 32 << 20, None)]);
    assert_eq!(
        vcache(&one_kind),
        [true, false],
        "a missing kind is no veto"
    );
    let unknown = facts(&[(0, 96 << 20, Some("quantum")), (1, 32 << 20, Some("ccd"))]);
    assert_eq!(
        vcache(&unknown),
        [true, false],
        "an unknown kind is no fact"
    );
    assert_eq!(
        crate::inventory::vcache_group(
            &[Some(96 << 20), Some(32 << 20)],
            &[Some(GroupKind::Cores), None]
        ),
        None
    );
}

#[test]
fn malformed_l3_facts_are_left_out() {
    let items: Vec<Item> = [
        ("cpu.pkg0.ccd01.l3_bytes", "1"),
        ("cpu.pkgx.ccd0.l3_bytes", "1"),
        ("cpu.pkg0.ccd0.l3_bytes", "-5"),
        ("cpu.pkg0.ccd1.l3_bytes", "0"),
        ("cpu.pkg0.ccd2.l3_bytes", "99999999999999999999999"),
        ("cpu.pkg0.ccd3.l3_bytes", "33554432"),
    ]
    .iter()
    .map(|(k, v)| Item::new(k, v).unwrap())
    .collect();
    assert_eq!(
        MachineFacts::from_items(&items).ccd_l3,
        [(EntityKey::cpu_ccd(0, 3), 32 << 20)]
    );
}

#[test]
fn without_parking_series_the_unparked_count_is_unknown() {
    let keys = vec![key("cpu.busy", EntityKey::cpu_logical(0, 0, 0, 0))];
    let mut m = Mapper::new(layout(&keys));
    let i = m.second(Timestamp::from_secs(1), &[(SeriesId(0), Some(0.3))], None);
    assert_eq!(i.cpu.unparked, None);
    assert_eq!(i.cpu.parked_max_busy, None);
    assert_eq!(i.cpu.busy, Some(0.3));
}

#[test]
fn a_missing_value_stays_missing() {
    let keys = vec![
        key("mem.total", EntityKey::memory()),
        key("mem.available", EntityKey::memory()),
    ];
    let mut m = Mapper::new(layout(&keys));
    let i = m.second(Timestamp::from_secs(1), &[(SeriesId(0), Some(64e9))], None);
    assert_eq!(i.mem.available, None);
    assert!(i.gpus.is_empty() && i.disks.is_empty() && i.nets.is_empty());
    assert_eq!(i.processes, None);
    let j = m.second(
        Timestamp::from_secs(2),
        &[(SeriesId(0), Some(64e9)), (SeriesId(1), Some(16e9))],
        None,
    );
    assert_eq!(j.mem.available, Some(0.25));
}

#[test]
fn compression_growth_needs_the_previous_second() {
    let keys = vec![key("mem.compressed", EntityKey::memory())];
    let mut m = Mapper::new(layout(&keys));
    let at = |m: &mut Mapper, s: i64, v: f64| {
        m.second(Timestamp::from_secs(s), &[(SeriesId(0), Some(v))], None)
            .mem
            .compression_growth_bytes_per_s
    };
    assert_eq!(at(&mut m, 1, 100e6), None);
    assert_eq!(at(&mut m, 2, 180e6), Some(80e6));
    assert_eq!(at(&mut m, 4, 200e6), None, "a gap restarts the growth");
}

#[test]
fn the_busiest_thread_goes_to_the_largest_row_that_can_own_it() {
    let keys = vec![
        key("cpu.thread.max_busy", EntityKey::system()),
        key("cpu.thread.saturated", EntityKey::system()),
    ];
    let mut m = Mapper::new(layout(&keys));
    let procs = ProcSecond {
        rows: vec![
            row(10, "a.exe", 0.5),
            row(11, "b.exe", 3.0),
            row(12, "c.exe", 1.2),
        ],
        other: OtherIn::default(),
        foreground: None,
    };
    let samples = [(SeriesId(0), Some(0.99)), (SeriesId(1), Some(3.0))];
    let i = m.second(Timestamp::from_secs(1), &samples, Some(&procs));
    let owners: Vec<(u32, u32)> = i
        .processes
        .as_deref()
        .expect("processes")
        .iter()
        .filter_map(|p| p.top_thread.map(|_| (p.key.pid, p.saturated_threads)))
        .collect();
    assert_eq!(owners, [(11, 3)]);
}

#[test]
fn without_stored_rows_the_thread_goes_to_a_placeholder_that_is_never_attributed() {
    let keys = vec![key("cpu.thread.max_busy", EntityKey::system())];
    let mut m = Mapper::new(layout(&keys));
    let i = m.second(Timestamp::from_secs(1), &[(SeriesId(0), Some(1.0))], None);
    let p = i.processes.expect("placeholder");
    assert_eq!(p.len(), 1);
    assert_eq!(p[0].key.pid, 0);
    assert_eq!(p[0].top_thread.map(|t| t.busy), Some(1.0));
    let top = crate::score::top_thread(&i_with(p), None).expect("top thread");
    assert!(top.w < 1.0, "a placeholder is background work");
}

fn i_with(p: Vec<ProcessSample>) -> SecondInput {
    let mut i = SecondInput::empty(Timestamp::from_secs(1));
    i.processes = Some(p);
    i
}

#[test]
fn parents_are_resolved_among_the_rows_of_the_second() {
    let mut child = row(20, "cl.exe", 1.0);
    child.parent_pid = 7;
    let mut old = row(7, "old.exe", 0.1);
    old.create_time = 10;
    let mut parent = row(7, "msbuild.exe", 0.1);
    parent.create_time = 900;
    let mut later = row(7, "late.exe", 0.1);
    later.create_time = 5_000;
    let procs = ProcSecond {
        rows: vec![child, old, later, parent],
        other: OtherIn::default(),
        foreground: None,
    };
    let mut m = Mapper::new(Layout::default());
    let i = m.second(Timestamp::from_secs(1), &[], Some(&procs));
    let list = i.processes.expect("processes");
    let cl = list.iter().find(|p| p.image == "cl.exe").expect("cl");
    assert_eq!(cl.parent.map(|k| k.create_time), Some(900));
}

#[test]
fn process_rows_and_the_other_bucket_convert_to_si() {
    let procs = ProcSecond {
        rows: vec![row(10, "a.exe", 2.5)],
        other: OtherIn {
            processes: 40,
            cpu_time: 5_000_000,
            private_bytes: 1024,
            io_bytes: 2,
        },
        foreground: None,
    };
    let mut m = Mapper::new(Layout::default());
    let i = m.second(Timestamp::from_secs(1), &[], Some(&procs));
    let p = &i.processes.clone().expect("processes")[0];
    assert_eq!(p.cpu, 2.5);
    assert_eq!(p.private_bytes, 50 << 20);
    assert_eq!(p.io_bytes_per_s, 4096.0);
    let o = i.other.expect("other");
    assert_eq!(
        (o.processes, o.cpu, o.private_bytes, o.io_bytes_per_s),
        (40, 0.5, 1 << 30, 2048.0)
    );
    assert_eq!(i.other_cpu(), 0.5);
}

#[test]
fn stored_rows_quantize_like_the_store() {
    let live = ProcessRow {
        pid: 9,
        create_time: 1,
        parent_pid: 4,
        image: Arc::from("x.exe"),
        cpu_time: Some(-5),
        working_set: (3 << 20) + (1 << 19),
        private_bytes: (2 << 20) + (1 << 19) - 1,
        io_read_bytes: Some(512),
        io_write_bytes: None,
        threads: 1,
        max_thread_busy: None,
        busiest_thread_id: None,
        saturated_threads: 0,
        gpu: None,
        session: None,
        in_run: false,
        run_render: false,
    };
    let r = stored_row(&live);
    assert_eq!(r.cpu_time, None, "a negative delta is not a delta");
    assert_eq!((r.working_set, r.private_bytes), (4, 2), "round half up");
    assert_eq!((r.io_read, r.io_write), (Some(1), None));
}

#[test]
fn samples_of_a_slow_source_apply_one_period_after_their_tick_and_accumulate_once() {
    let nvme = synth::disk_entities()[0].clone();
    let keys = vec![
        key("disk.throttle.time", nvme.clone()),
        key("disk.temp", nvme),
    ];
    let mut m = Mapper::new(layout(&keys));
    m.slow(
        Timestamp::from_secs(30),
        30_000_000,
        &[(SeriesId(0), Some(2.0)), (SeriesId(1), Some(70.0))],
    );
    let at = |m: &mut Mapper, s: i64| {
        m.second(Timestamp::from_secs(s), &[], None)
            .disks
            .first()
            .map(|d| (d.nvme_thermal_events, d.composite_c))
    };
    assert_eq!(at(&mut m, 59), None, "not before tick + period");
    assert_eq!(at(&mut m, 60), Some((Some(2), Some(70.0))));
    assert_eq!(at(&mut m, 61), Some((Some(2), Some(70.0))), "counted once");
    assert_eq!(at(&mut m, 120), None, "stale after three periods");
    m.slow(
        Timestamp::from_secs(120),
        30_000_000,
        &[(SeriesId(0), Some(1.0))],
    );
    assert_eq!(at(&mut m, 150), Some((Some(3), None)));
}

/// Regression: a newer slow sample that is not due yet must not hide the older one that still is (the slow
/// frame of tick T + P arrives before the second T + 2P that starts its window).
#[test]
fn a_newer_slow_sample_does_not_hide_one_that_is_still_due() {
    let nvme = synth::disk_entities()[0].clone();
    let keys = vec![key("disk.temp", nvme)];
    let mut m = Mapper::new(layout(&keys));
    let p = 30_000_000;
    m.slow(Timestamp::from_secs(30), p, &[(SeriesId(0), Some(60.0))]);
    m.slow(Timestamp::from_secs(60), p, &[(SeriesId(0), Some(61.0))]);
    let temp = |m: &mut Mapper, s: i64| {
        m.second(Timestamp::from_secs(s), &[], None)
            .disks
            .first()
            .and_then(|d| d.composite_c)
    };
    assert_eq!(temp(&mut m, 75), Some(60.0));
    assert_eq!(temp(&mut m, 90), Some(61.0));
}

#[test]
fn evicted_bytes_accumulate_from_the_stored_deltas() {
    let g = synth::gpu_entities()[0].clone();
    let keys = vec![key("gpu.vram.evicted", g)];
    let mut m = Mapper::new(layout(&keys));
    let total = |m: &mut Mapper, s: i64, d: f64| {
        m.second(Timestamp::from_secs(s), &[(SeriesId(0), Some(d))], None)
            .gpus[0]
            .evicted_bytes_total
    };
    assert_eq!(total(&mut m, 1, 0.0), Some(0));
    assert_eq!(total(&mut m, 2, 4096.0), Some(4096));
    assert_eq!(total(&mut m, 3, 0.0), Some(4096));
}

#[test]
fn disk_latency_is_weighted_by_operations() {
    let d = synth::disk_entities()[1].clone();
    let keys: Vec<SeriesKey> = [
        "disk.read.ops",
        "disk.write.ops",
        "disk.read.latency",
        "disk.write.latency",
        "disk.read.bytes",
        "disk.write.bytes",
    ]
    .iter()
    .map(|m| key(m, d.clone()))
    .collect();
    let mut m = Mapper::new(layout(&keys));
    let v = [30.0, 10.0, 0.002, 0.010, 30.0 * 4096.0, 10.0 * 65536.0];
    let samples: Vec<(SeriesId, Option<f64>)> = v
        .iter()
        .enumerate()
        .map(|(i, x)| {
            (
                id_of(&keys, keys[i].metric.as_str(), &keys[i].entity),
                Some(*x),
            )
        })
        .collect();
    let i = m.second(Timestamp::from_secs(1), &samples, None);
    let disk = i.disks[0];
    assert!((disk.latency_ms.expect("latency") - 4.0).abs() < 1e-9);
    assert!(
        (disk.avg_transfer_bytes.expect("size") - (30.0 * 4096.0 + 655_360.0) / 40.0).abs() < 1e-9
    );
    assert_eq!(disk.write_latency_ms, Some(10.0));
}

#[test]
fn gpu_devices_and_disk_models_come_from_the_entity_keys() {
    let g = EntityKey::gpu(r"PCI\VEN_1002&DEV_7550&SUBSYS_05721043&REV_C0\6&2f4a91c&0&00000001")
        .expect("key");
    assert_eq!(gpu_device(&g).as_deref(), Some("1002:7550"));
    let d = EntityKey::disk("WD_BLACK SN850X 4000GB", "S6/XYZ").expect("key");
    assert_eq!(disk_model(&d).as_deref(), Some("WD_BLACK SN850X 4000GB"));
    assert_eq!(gpu_device(&EntityKey::system()), None);
    assert_eq!(disk_model(&EntityKey::memory()), None);
}

#[test]
fn facts_are_read_from_the_inventory_snapshot() {
    let facts = MachineFacts::from_items(&synth::reference_facts());
    assert_eq!(facts.gpus.len(), 2);
    assert_eq!(facts.gpus[1].kind, Some(GpuKind::Integrated));
    assert_eq!(facts.gpus[0].dedicated_bytes, Some(16_974_905_344));
    assert_eq!(facts.disks[1].class, DiskClass::Hdd);
    let d = facts.displays[0].expect("display");
    assert_eq!((d.refresh_hz, d.vrr), (60.0, false));
    let bad = [
        Item::new("gpu.x.kind", "discrete").expect("item"),
        Item::new("gpu.0.kind", "quantum").expect("item"),
        Item::new("display.0.mode", "garbage").expect("item"),
    ];
    let f = MachineFacts::from_items(&bad);
    assert!(f.gpus.is_empty() && f.displays.is_empty(), "{f:?}");
}

/// Item 482: every listed display's preferred mode and VRR flag are read, by index, as many as `display.count` says
/// (at most 16); display 0 also without a count, as before. A display without a mode that parses has none, and an
/// index the count does not cover, or that is not a canonical decimal, is left out.
#[test]
fn every_listed_displays_facts_are_read_by_index() {
    let items = |pairs: &[(&str, &str)]| -> Vec<Item> {
        let mut v: Vec<Item> = pairs
            .iter()
            .map(|(k, v)| Item::new(k, v).expect("item"))
            .collect();
        v.sort_by(|a, b| a.key.cmp(&b.key));
        v
    };
    let info = |refresh_hz, vrr| Some(DisplayInfo { refresh_hz, vrr });
    let two = MachineFacts::from_items(&items(&[
        ("display.count", "3"),
        ("display.0.mode", "2560x1440 60 Hz"),
        ("display.0.vrr", "not advertised"),
        ("display.1.mode", "2560x1440 143.98 Hz"),
        ("display.1.vrr", "48-144 Hz"),
        ("display.2.edid", "absent"),
        ("display.3.mode", "1920x1080 75 Hz"),
        ("display.01.mode", "1920x1080 75 Hz"),
    ]));
    assert_eq!(
        two.displays,
        [info(60.0, false), info(143.98, true), None],
        "display 3 is beyond the count"
    );
    let uncounted = MachineFacts::from_items(&items(&[
        ("display.0.mode", "1920x1080 60 Hz"),
        ("display.1.mode", "1920x1080 144 Hz"),
    ]));
    assert_eq!(uncounted.displays, [info(60.0, false)]);
    let many = MachineFacts::from_items(&items(&[
        ("display.count", "99"),
        ("display.15.mode", "1920x1080 60 Hz"),
        ("display.16.mode", "1920x1080 60 Hz"),
    ]));
    assert_eq!(many.displays.len(), MAX_DISPLAYS);
    assert_eq!(many.displays[15], info(60.0, false));
    for garbage in [
        "-1",
        "1e3",
        "two",
        "",
        "18446744073709551616",
        "+2",
        "02",
        " 2",
    ] {
        let f = MachineFacts::from_items(&items(&[("display.count", garbage)]));
        assert!(f.displays.is_empty(), "{garbage}: {f:?}");
        assert_eq!(listed_displays(garbage), None, "{garbage}");
    }
    // R483-F5: one reading of the count for the classifier, the collector and the advice.
    assert_eq!(listed_displays("0"), Some(0));
    assert_eq!(listed_displays("2"), Some(2));
    assert_eq!(listed_displays("99"), Some(MAX_DISPLAYS));
}

/// Items sorted by key, as a snapshot holds them.
fn sorted_items(pairs: impl IntoIterator<Item = (String, String)>) -> Vec<Item> {
    let mut items: Vec<Item> = pairs
        .into_iter()
        .map(|(k, v)| Item::new(&k, &v).expect("item"))
        .collect();
    items.sort_by(|a, b| a.key.cmp(&b.key));
    items
}

/// The items of `gpus` GPUs, `disks` disks and `groups` core groups, whose device ids, disk models and processor name
/// have `device`, `model` and `name` bytes.
fn device_items(
    (gpus, disks, groups): (u32, u32, u32),
    (device, model, name): (usize, usize, usize),
) -> Vec<Item> {
    let mut pairs: Vec<(String, String)> = Vec::new();
    for n in 0..gpus {
        let id = format!("10DE:{:04X}", n % 0x1_0000);
        pairs.push((format!("gpu.{n}.device"), format!("{id:0<device$}")));
        pairs.push((format!("gpu.{n}.kind"), "discrete".to_owned()));
    }
    for n in 0..disks {
        pairs.push((format!("disk.{n}.model"), format!("{n:x<model$}")));
        pairs.push((format!("disk.{n}.class"), "nvme".to_owned()));
    }
    for c in 0..groups {
        pairs.push((format!("cpu.pkg0.ccd{c}.l3_bytes"), "33554432".to_owned()));
        pairs.push((format!("cpu.pkg0.ccd{c}.kind"), "ccd".to_owned()));
    }
    pairs.push(("cpu.name".to_owned(), "n".repeat(name)));
    sorted_items(pairs)
}

/// The counts of a [`MachineFacts`]' lists: GPUs, disks, groups with an L3 size, groups with a kind.
type Counts = (usize, usize, usize, usize);

/// The lengths in bytes of the longest device id, disk model and processor name of a [`MachineFacts`].
type Longest = (usize, usize, usize);

/// The counts and the longest texts of `facts`.
fn extent(facts: &MachineFacts) -> (Counts, Longest) {
    (
        (
            facts.gpus.len(),
            facts.disks.len(),
            facts.ccd_l3.len(),
            facts.ccd_groups.len(),
        ),
        (
            facts.gpus.iter().map(|g| g.device.len()).max().unwrap_or(0),
            facts.disks.iter().map(|d| d.model.len()).max().unwrap_or(0),
            facts.cpu_name.as_ref().map_or(0, String::len),
        ),
    )
}

/// Item 517: up to their caps, the facts keep every device the collector lists (64 GPUs, 64 disks, 64 core groups)
/// and every text whole (a 16-byte device id, a 513-byte disk model, a processor name of the item's 1 024 bytes).
#[test]
fn the_facts_keep_every_device_and_text_up_to_their_caps() {
    let facts = MachineFacts::from_items(&device_items(
        (MAX_GPU_FACTS, MAX_DISK_FACTS, MAX_GROUP_FACTS as u32),
        (
            MAX_GPU_DEVICE,
            MAX_DISK_MODEL,
            perfy_model::inventory::MAX_VALUE,
        ),
    ));
    assert_eq!(
        extent(&facts),
        (
            (64, 64, 64, 64),
            (16, 513, perfy_model::inventory::MAX_VALUE)
        )
    );
}

/// Item 517: a snapshot at the item limits lists more GPUs, disks and core groups than the collector does, with texts
/// of the item's 1 024 bytes: the facts keep the GPUs and disks below index 64, the first 64 core groups of each list
/// and the texts cut to their caps, where they kept every device with its text whole.
#[test]
fn the_facts_of_a_snapshot_at_the_item_limits_keep_the_caps() {
    let max = perfy_model::inventory::MAX_VALUE;
    let snapshot = perfy_model::inventory::Snapshot::new(
        Timestamp::from_secs(0),
        device_items((900, 700, 400), (max, max, max)),
    )
    .expect("4 001 items, within the snapshot's limits");
    assert_eq!(
        extent(&MachineFacts::from_items(snapshot.items())),
        ((64, 64, 64, 64), (16, 513, max))
    );
}

/// Item 517: a text over its cap is cut at a character boundary, never inside a character: a device id with two-byte
/// characters from byte 9 keeps 15 of its bytes, a disk model with a three-byte character over byte 513 keeps 511.
#[test]
fn texts_over_their_cap_are_cut_at_a_character_boundary() {
    let device = format!("10de:2684{}", "é".repeat(5));
    let model = format!("{}€ end", "m".repeat(511));
    let facts = MachineFacts::from_items(&sorted_items([
        ("gpu.0.device".to_owned(), device),
        ("disk.0.model".to_owned(), model),
        ("disk.0.class".to_owned(), "ssd".to_owned()),
    ]));
    assert_eq!(
        (
            facts.gpus.first().map(|g| g.device.as_str()),
            facts.disks.first().map(|d| d.model.as_str())
        ),
        (Some("10DE:2684ééé"), Some("m".repeat(511).as_str()))
    );
}

/// Item 517: a device id longer than `VVVV:DDDD` matches no GPU, cut or not (a cut one keeps at least 13 bytes): the
/// GPU of the entity key gets no fact (discrete, the default) from it, and the fact of the exact id (integrated).
#[test]
fn a_device_id_cut_at_its_cap_matches_no_gpu() {
    let gpu = EntityKey::gpu(r"PCI\VEN_10DE&DEV_2684&SUBSYS_16F110DE&REV_A1\4&1a2b3c4d&0&0008")
        .expect("a GPU");
    let l = layout(&[key("gpu.util", gpu)]);
    let kind = |device: &str| {
        let facts = MachineFacts::from_items(&sorted_items([
            ("gpu.0.device".to_owned(), device.to_owned()),
            ("gpu.0.kind".to_owned(), "integrated".to_owned()),
        ]));
        l.inventory(&facts).gpus.first().map(|g| g.kind)
    };
    assert_eq!(
        (
            kind(&format!("10DE:2684{}", "0".repeat(40))),
            kind("10DE:2684")
        ),
        (Some(GpuKind::Discrete), Some(GpuKind::Integrated))
    );
}

/// Item 482: `session.display.index` gives the second's display as a whole index from 0 to 15; a sample without a
/// value (STALE) and any other stored value (AGENTS.md section 15: a fraction, a negative or larger number, NaN,
/// infinite) give none.
#[test]
fn the_display_index_maps_when_valid() {
    let keys = vec![key("session.display.index", EntityKey::system())];
    let id = id_of(&keys, "session.display.index", &EntityKey::system());
    let mut m = Mapper::new(layout(&keys));
    let mut s = 0;
    let mut at = |v: Option<f64>| {
        s += 1;
        m.second(Timestamp::from_secs(s), &[(id, v)], None)
            .session
            .display
    };
    assert_eq!(at(Some(1.0)), Some(1));
    assert_eq!(at(Some(0.0)), Some(0));
    assert_eq!(at(Some(15.0)), Some(15));
    assert_eq!(at(None), None, "a STALE sample");
    for garbage in [16.0, 255.0, -1.0, 0.5, f64::NAN, f64::INFINITY, f64::MAX] {
        assert_eq!(at(Some(garbage)), None, "{garbage}");
    }
}

#[test]
fn the_inventory_of_the_reference_series_and_facts_is_the_reference_machine_where_facts_exist() {
    let keys: Vec<SeriesKey> = synth::reference_series()
        .into_iter()
        .map(|d| d.key)
        .collect();
    let inv = layout(&keys).inventory(&MachineFacts::from_items(&synth::reference_facts()));
    let reference = Inventory::reference_machine();
    assert_eq!(inv.logical_processors, reference.logical_processors);
    assert_eq!(inv.ccds.len(), reference.ccds.len());
    assert_eq!(inv.displays, reference.displays);
    assert_eq!(inv.dgpu(), reference.dgpu());
    for (a, b) in inv.gpus.iter().zip(&reference.gpus) {
        assert_eq!(
            (a.kind, a.dedicated_bytes, a.hags),
            (b.kind, b.dedicated_bytes, b.hags)
        );
    }
    for (a, b) in inv.disks.iter().zip(&reference.disks) {
        assert_eq!(a.class, b.class);
    }
    for (a, b) in inv.nets.iter().zip(&reference.nets) {
        assert_eq!(a.kind, b.kind);
    }
    assert_eq!(inv.ccds, reference.ccds);
    assert_eq!(inv.cpu, reference.cpu);
}

/// cpu-support.md §5.2 and §6.1: group kinds, classes and logical processors, the vendor and the facts table's
/// TjMax reach the inventory; malformed values are left out, and a missing fact is a normal state.
#[test]
fn group_and_cpu_facts_reach_the_inventory() {
    let l = layout(&two_ccd_keys());
    let items: Vec<Item> = [
        ("cpu.vendor", "GenuineIntel"),
        ("cpu.name", "13th Gen Intel(R) Core(TM) i9-13900K"),
        ("cpu.pkg0.ccd0.kind", "p_cores"),
        ("cpu.pkg0.ccd0.efficiency_class", "1"),
        ("cpu.pkg0.ccd1.kind", "e_cluster"),
        ("cpu.pkg0.ccd1.efficiency_class", "007"),
        ("cpu.pkg0.ccd01.kind", "ccd"),
        ("cpu.pkg0.ccd2.kind", "quantum"),
    ]
    .iter()
    .map(|(k, v)| Item::new(k, v).unwrap())
    .collect();
    let inv = l.inventory(&MachineFacts::from_items(&items));
    let groups: Vec<(Option<GroupKind>, Option<u8>, u32)> = inv
        .ccds
        .iter()
        .map(|c| (c.kind, c.efficiency_class, c.lps))
        .collect();
    assert_eq!(
        groups,
        [
            (Some(GroupKind::PCores), Some(1), 2),
            (Some(GroupKind::ECluster), None, 2)
        ]
    );
    assert_eq!(inv.cpu.vendor, Some(CpuVendor::Intel));
    assert_eq!(inv.cpu.tjmax_c, Some(100.0));
    let none = l.inventory(&MachineFacts::default());
    assert!(
        none.ccds
            .iter()
            .all(|c| c.kind.is_none() && c.efficiency_class.is_none())
    );
    assert_eq!(none.cpu, CpuFacts::default());
    let by_name =
        MachineFacts::from_items(&[
            Item::new("cpu.name", "AMD Ryzen 9 9950X3D 16-Core Processor").unwrap(),
        ]);
    assert_eq!(by_name.cpu().vendor, Some(CpuVendor::Amd), "from the name");
    assert_eq!(by_name.cpu().tjmax_c, Some(95.0));
}

/// cpu-support.md §4.3: the broker's Intel package series reach `CpuSignals::msr`, the throttle mask only as a
/// whole number below 2^24 (N3B-F09); an Intel machine does not miss the Ryzen Master SDK.
#[test]
fn intel_package_series_reach_the_msr_signals() {
    let pkg = EntityKey::cpu_package(0);
    let keys: Vec<SeriesKey> = INTEL_READS
        .iter()
        .map(|m| key(m, pkg.clone()))
        .chain([key("cpu.busy", EntityKey::cpu_logical(0, 0, 0, 0))])
        .collect();
    let mut m = Mapper::new(layout(&keys));
    let values = [62.0, 100.0, 9.0, 125.0, 253.0, 56.0, 0.5];
    let samples: Vec<(SeriesId, Option<f64>)> = values
        .iter()
        .enumerate()
        .map(|(i, v)| (SeriesId(i as u32), Some(*v)))
        .collect();
    let i = m.second(Timestamp::from_secs(1), &samples, None);
    assert_eq!(
        i.cpu.msr,
        Some(MsrSignals {
            package_temp_c: Some(62.0),
            temp_limit_c: Some(100.0),
            throttle: Some(9),
            pl1_w: Some(125.0),
            pl2_w: Some(253.0),
            pl1_time_s: Some(56.0),
        })
    );
    // N3C-F10, item 116: Explain names neither limit source on an Intel machine whose IntelMSR reads give values.
    let intel = m.layout().inventory(&MachineFacts::from_items(&[Item::new(
        "cpu.vendor",
        "GenuineIntel",
    )
    .expect("item")]));
    assert!(
        !crate::explain::missing_sources(&i.unavailable, &intel)
            .iter()
            .any(|(s, _)| matches!(s, Source::RyzenMasterSdk | Source::IntelMsr)),
        "{:?}",
        i.unavailable
    );
    let bad = m.second(
        Timestamp::from_secs(2),
        &[(SeriesId(2), Some(9.5)), (SeriesId(6), Some(0.5))],
        None,
    );
    assert_eq!(bad.cpu.msr.and_then(|s| s.throttle), None, "not a mask");
    assert!(bad.cpu.msr.is_some());
    // Samples without a value (STALE): the PawnIO series are written once, so a series left out would be held from
    // second 1 (item 309, DEC-223).
    let mut stale: Vec<(SeriesId, Option<f64>)> = (0..6).map(|i| (SeriesId(i), None)).collect();
    stale.push((SeriesId(6), Some(0.5)));
    let none = m.second(Timestamp::from_secs(3), &stale, None);
    assert_eq!(none.cpu.msr, None);
}

/// cpu-support.md §6.1: the share of each group's logical processors that are unparked.
#[test]
fn each_group_has_its_unparked_share() {
    let keys = two_ccd_keys();
    let mut m = Mapper::new(layout(&keys));
    let values = [0.5, 0.4, 0.0, 0.0, 0.0, 1.0, 1.0, 1.0, 0.45, 0.0];
    let samples: Vec<(SeriesId, Option<f64>)> = values
        .into_iter()
        .enumerate()
        .map(|(i, v)| (SeriesId(i as u32), Some(v)))
        .collect();
    let i = m.second(Timestamp::from_secs(1), &samples, None);
    assert_eq!(i.cpu.ccd_unparked, [0.5, 0.0]);
    let busy_only: Vec<(SeriesId, Option<f64>)> = samples[..4].to_vec();
    let i = m.second(Timestamp::from_secs(2), &busy_only, None);
    assert!(
        i.cpu.ccd_unparked.is_empty(),
        "unknown without parked flags"
    );
}

#[test]
fn without_facts_an_nvme_health_series_makes_a_disk_flash() {
    let keys: Vec<SeriesKey> = synth::reference_series()
        .into_iter()
        .map(|d| d.key)
        .collect();
    let inv = layout(&keys).inventory(&MachineFacts::default());
    assert_eq!(inv.disks[0].class, DiskClass::Nvme);
    assert_eq!(inv.disks[1].class, DiskClass::Unknown);
    assert!(inv.gpus.iter().all(|g| g.kind == GpuKind::Discrete));
}

/// A drive whose descriptor ids hold a double space: its entity key collapses the run
/// (`perfy_model::identity::escape_part`), the inventory's `disk.0.model` keeps it.
fn double_space_flash_disk() -> (Layout, MachineFacts) {
    let entity = EntityKey::disk("Generic  Flash Disk", "S3R1AL-0001").expect("key");
    assert_eq!(
        disk_model(&entity).as_deref(),
        Some("Generic Flash Disk"),
        "the key collapses the run"
    );
    let facts = MachineFacts::from_items(&[
        Item::new("disk.0.model", "Generic  Flash Disk").expect("item"),
        Item::new("disk.0.class", "ssd").expect("item"),
    ]);
    (layout(&[key("disk.busy", entity)]), facts)
}

/// BC-2952 (item 308): the classifier's inventory finds the facts of a drive whose inventory model holds a double
/// space; compared whole with the key's model, the drive had none (class unknown).
#[test]
fn a_drives_facts_are_found_whatever_the_whitespace_runs_of_its_model() {
    let (layout, facts) = double_space_flash_disk();
    let inv = layout.inventory(&facts);
    assert_eq!(
        inv.disks.iter().map(|d| d.class).collect::<Vec<_>>(),
        [DiskClass::Nvme]
    );
}

/// Item 308: a disk model differs from its collapsed form (the form a key holds) for a run of spaces, an end space
/// and a non-breaking space (an inventory value holds no control character, so no tab); a model in collapsed form, a
/// disk without a class (no fact) and an inventory without disks do not count.
#[test]
fn a_disk_model_with_a_whitespace_run_is_told_from_the_collapsed_form() {
    let has_run = |model: &str, class: Option<&str>| {
        let mut items = vec![Item::new("disk.0.model", model).expect("item")];
        items.extend(class.map(|c| Item::new("disk.0.class", c).expect("item")));
        MachineFacts::from_items(&items).has_disk_model_with_whitespace_run()
    };
    assert_eq!(
        [
            has_run("Generic  Flash Disk", Some("ssd")),
            has_run("Generic Flash Disk ", Some("hdd")),
            has_run("Generic\u{a0}Flash Disk", Some("nvme")),
            has_run("Generic Flash Disk", Some("ssd")),
            has_run("Generic  Flash Disk", None),
            MachineFacts::default().has_disk_model_with_whitespace_run(),
        ],
        [true, true, true, false, false, false]
    );
}

/// BC-2952 (item 308): the seconds of such a flash drive are scored with the flash formula: active time alone, at
/// 100 % with a queue and 1 ms of latency, does not saturate it. Without its facts it was scored with the hard-disk
/// formula, which reads that second as saturated.
#[test]
fn a_flash_drive_whose_model_holds_a_double_space_is_scored_as_flash() {
    let (layout, facts) = double_space_flash_disk();
    let inv = layout.inventory(&facts);
    let second = DiskSignals {
        disk: 0,
        busy: Some(1.0),
        queue: Some(1.5),
        latency_ms: Some(1.0),
        ..DiskSignals::default()
    };
    let ctx = crate::score::ScoreContext {
        inv: &inv,
        wan_bps: None,
        workload: None,
        frames: None,
        frames_applicable: false,
        vram: &[],
        render_gpu: None,
        model_gpu: None,
    };
    assert_eq!(crate::score::disk(&second, &ctx).s, Some(0.0));
}

#[test]
fn a_synthesized_second_maps_back_to_its_signals() {
    let series = synth::reference_series();
    let keys: Vec<SeriesKey> = series.iter().map(|d| d.key.clone()).collect();
    let mut m = Mapper::new(layout(&keys));
    let mut s = synth::Synth::new();
    let mut input = SecondInput::empty(Timestamp::from_secs(5));
    input.cpu.busy = Some(0.6);
    input.cpu.busy_core = Some(0.9);
    input.cpu.unparked = Some(32);
    input.cpu.parked_max_busy = Some(0.0);
    input.cpu.ready_threads = Some(12.0);
    input.mem.available = Some(0.25);
    input.mem.pages_input_per_s = Some(300.0);
    let values = s.values(&input);
    let samples: Vec<(SeriesId, Option<f64>)> = values
        .iter()
        .map(|(k, v)| (id_of(&keys, k.metric.as_str(), &k.entity), *v))
        .collect();
    let out = m.second(input.t, &samples, None);
    let close = |a: Option<f64>, b: Option<f64>| match (a, b) {
        (Some(a), Some(b)) => (a - b).abs() < 1e-9,
        (a, b) => a == b,
    };
    assert!(close(out.cpu.busy, Some(0.6)), "{:?}", out.cpu.busy);
    assert!(
        close(out.cpu.busy_core, Some(0.9)),
        "{:?}",
        out.cpu.busy_core
    );
    assert_eq!(out.cpu.unparked, Some(32));
    assert!(close(out.mem.available, Some(0.25)));
    assert!(close(out.mem.pages_input_per_s, Some(300.0)));
    assert!(close(out.cpu.ready_threads, Some(12.0)));
}

#[test]
fn stored_gpu_use_and_the_foreground_reach_the_classifier_input() {
    let mut game = row(30, "game.exe", 1.0);
    game.gpu = Some([625, 0, 0]);
    let mut browser = row(31, "msedge.exe", 0.1);
    browser.gpu = Some([0, 0, 50]);
    let procs = ProcSecond {
        rows: vec![game, browser, row(32, "idle.exe", 0.0)],
        other: OtherIn::default(),
        foreground: Some((30, 1_030)),
    };
    let mut m = Mapper::new(Layout::default());
    let i = m.second(Timestamp::from_secs(1), &[], Some(&procs));
    let fg = i.session.foreground.expect("the stored foreground");
    assert_eq!((fg.pid, fg.create_time), (30, 1_030));
    let p = i.process(fg).expect("its row");
    assert_eq!(
        p.gpu_on(0).util_3d,
        0.625,
        "any adapter the rules ask about"
    );
    assert_eq!(p.gpu_on(1).util_3d, 0.625);
    let b = i
        .processes
        .as_deref()
        .and_then(|l| l.iter().find(|p| p.image == "msedge.exe"))
        .expect("browser");
    assert_eq!(b.gpu_on(0).util_video_codec, 0.05);
    let idle = i
        .processes
        .as_deref()
        .and_then(|l| l.iter().find(|p| p.image == "idle.exe"))
        .expect("idle");
    assert!(idle.gpu.is_empty(), "no GPU data, no entry");
    // A foreground that names no row of the second is no foreground.
    let stray = ProcSecond {
        foreground: Some((30, 9)),
        ..procs
    };
    let i = m.second(Timestamp::from_secs(2), &[], Some(&stray));
    assert_eq!(i.session.foreground, None);
}

/// AI.1: the stored `gpu.proc.*` series give the GPU memory of the rows they name: the instance of the PID
/// created last, on the adapter of the series; a PID without a row gives nothing, and the engine use of the
/// row is kept.
#[test]
fn stored_gpu_process_memory_reaches_the_rows_it_names() {
    let [dgpu, igpu] = synth::gpu_entities();
    let keys = vec![
        key("gpu.proc.first.pid", dgpu.clone()),
        key("gpu.proc.first.local", dgpu.clone()),
        key("gpu.proc.first.non_local", dgpu.clone()),
        key("gpu.proc.second.pid", dgpu.clone()),
        key("gpu.proc.second.local", dgpu.clone()),
        key("gpu.proc.second.non_local", dgpu.clone()),
        key("gpu.proc.first.pid", igpu.clone()),
        key("gpu.proc.first.local", igpu.clone()),
        key("gpu.proc.first.non_local", igpu.clone()),
    ];
    let mut m = Mapper::new(layout(&keys));
    let samples = vec![
        (id_of(&keys, "gpu.proc.first.pid", &dgpu), Some(40.0)),
        (id_of(&keys, "gpu.proc.first.local", &dgpu), Some(15.1e9)),
        (id_of(&keys, "gpu.proc.first.non_local", &dgpu), Some(6.3e9)),
        (id_of(&keys, "gpu.proc.second.pid", &dgpu), Some(77.0)),
        (id_of(&keys, "gpu.proc.second.local", &dgpu), Some(1.0e9)),
        (id_of(&keys, "gpu.proc.second.non_local", &dgpu), None),
    ];
    let mut ollama = row(40, "ollama.exe", 2.0);
    ollama.gpu = Some([0, 900, 0]);
    let mut old = row(40, "ollama.exe", 0.0);
    old.create_time = 5;
    let procs = ProcSecond {
        rows: vec![old, ollama, row(41, "explorer.exe", 0.1)],
        other: OtherIn::default(),
        foreground: None,
    };
    let i = m.second(Timestamp::from_secs(1), &samples, Some(&procs));
    let list = i.processes.as_deref().expect("rows");
    let newest = list
        .iter()
        .find(|p| p.key.pid == 40 && p.key.create_time == 1_040)
        .expect("ollama");
    let g = newest.gpu_on(0);
    assert_eq!(
        (g.local_bytes, g.nonlocal_bytes),
        (15_100_000_000, 6_300_000_000)
    );
    assert_eq!(g.util_compute, 0.9, "the stored engine use stays");
    assert_eq!(newest.gpu_on(1).local_bytes, 0, "no iGPU memory");
    let older = list
        .iter()
        .find(|p| p.key.pid == 40 && p.key.create_time == 5)
        .expect("older instance");
    assert!(older.gpu_memory.is_empty(), "only the newest instance");
    assert!(
        list.iter().all(|p| p.key.pid != 77),
        "PID 77 has no row: nothing is attributed"
    );
    // A GPU with only per-process values is no adapter signal.
    assert!(i.gpus.is_empty());
}

/// AI.1: a fixture's per-process GPU memory survives the stored form (synthesized `gpu.proc.*` series and
/// rows), so the AI rules see the same placement online and offline.
#[test]
fn synthesized_gpu_process_memory_maps_back() {
    let series = synth::reference_series();
    let keys: Vec<SeriesKey> = series.iter().map(|d| d.key.clone()).collect();
    let mut m = Mapper::new(layout(&keys));
    let mut s = synth::Synth::new();
    let mut input = SecondInput::empty(Timestamp::from_secs(5));
    let holder = |pid: u32, image: &str, local: u64, nonlocal: u64| ProcessSample {
        key: crate::signals::ProcessKey {
            pid,
            create_time: 100 + i64::from(pid),
        },
        image: image.into(),
        cpu: 0.5,
        gpu: vec![ProcessGpu {
            adapter: 0,
            util_compute: 0.8,
            local_bytes: local,
            nonlocal_bytes: nonlocal,
            ..ProcessGpu::default()
        }],
        ..ProcessSample::default()
    };
    input.processes = Some(vec![
        holder(40, "ollama.exe", 15 << 30, 6 << 30),
        holder(41, "game.exe", 2 << 30, 0),
        holder(42, "msedge.exe", 1 << 30, 0),
    ]);
    let values = s.values(&input);
    let samples: Vec<(SeriesId, Option<f64>)> = values
        .iter()
        .map(|(k, v)| (id_of(&keys, k.metric.as_str(), &k.entity), *v))
        .collect();
    let rows = synth::process_tick(&input).map(|t| stored_second(&t));
    let out = m.second(input.t, &samples, rows.as_ref());
    let mem = |pid: u32| {
        out.processes
            .as_deref()
            .and_then(|l| l.iter().find(|p| p.key.pid == pid))
            .map(|p| (p.gpu_on(0).local_bytes, p.gpu_on(0).nonlocal_bytes))
    };
    assert_eq!(mem(40), Some((15 << 30, 6 << 30)));
    assert_eq!(mem(41), Some((2 << 30, 0)));
    assert_eq!(mem(42), Some((0, 0)), "a third holder is not stored");
}

#[test]
fn stored_seconds_keep_gpu_use_and_a_foreground_whose_row_is_kept() {
    let mut live = ProcessRow {
        pid: 9,
        create_time: 1,
        parent_pid: 4,
        image: Arc::from("game.exe"),
        cpu_time: Some(10),
        working_set: 0,
        private_bytes: 0,
        io_read_bytes: None,
        io_write_bytes: None,
        threads: 1,
        max_thread_busy: None,
        busiest_thread_id: None,
        saturated_threads: 0,
        gpu: Some(perfy_model::process::GpuUse {
            util_3d: 0.3005,
            util_compute: 1.2,
            util_video_codec: 0.0,
        }),
        session: None,
        in_run: false,
        run_render: false,
    };
    assert_eq!(
        stored_row(&live).gpu,
        Some([301, 1000, 0]),
        "0.1 %, half up, clamped"
    );
    let tick = ProcessTick {
        rows: vec![live.clone()],
        other: perfy_model::process::OtherBucket::default(),
        foreground: Some((9, 1)),
    };
    assert_eq!(stored_second(&tick).foreground, Some((9, 1)));
    // A row whose PID does not fit the store is folded into "other", and its foreground with it.
    live.pid = u64::MAX;
    let folded = ProcessTick {
        rows: vec![live],
        other: perfy_model::process::OtherBucket::default(),
        foreground: Some((u64::MAX, 1)),
    };
    assert_eq!(stored_second(&folded).foreground, None);
}

/// DEC-100 item 5: the agent's session facts and GPU values reach the input; the Game Mode setting is only a
/// fact when it is off, and ADLX VRAM in use stands in for a missing PDH dedicated usage.
#[test]
fn agent_session_and_gpu_values_reach_the_classifier_input() {
    let g = synth::gpu_entities()[0].clone();
    let keys = vec![
        key("session.game_mode", EntityKey::system()),
        key("session.interactive", EntityKey::system()),
        key("gpu.power.board", g.clone()),
        key("gpu.util.memory", g.clone()),
        key("gpu.vram.used", g.clone()),
        key("gpu.vram.dedicated", g),
    ];
    let mut m = Mapper::new(layout(&keys));
    let second = |m: &mut Mapper, s: i64, values: [Option<f64>; 6]| {
        let samples: Vec<(SeriesId, Option<f64>)> = values
            .iter()
            .enumerate()
            .map(|(i, v)| (SeriesId(i as u32), *v))
            .collect();
        m.second(Timestamp::from_secs(s), &samples, None)
    };
    let mib = 1_048_576.0;
    let on = second(
        &mut m,
        1,
        [
            Some(1.0),
            Some(1.0),
            Some(212.5),
            Some(0.42),
            Some(9000.0 * mib),
            None,
        ],
    );
    assert_eq!(
        on.session.game_mode, None,
        "the setting on says nothing about Game Mode being active"
    );
    assert_eq!(on.session.interactive, Some(true));
    let gpu = on.gpus[0];
    assert_eq!(gpu.board_power_w, Some(212.5));
    assert_eq!(gpu.mem_activity, Some(0.42));
    assert_eq!(gpu.local_bytes, Some(9000 * 1_048_576));
    assert!(
        !on.unavailable
            .iter()
            .any(|(s, _)| matches!(s, Source::Agent | Source::Adlx))
    );
    let off = second(
        &mut m,
        2,
        [
            Some(0.0),
            Some(0.0),
            None,
            Some(1.5),
            Some(9000.0 * mib),
            Some(8000.0 * mib),
        ],
    );
    assert_eq!(off.session.game_mode, Some(false));
    assert_eq!(off.session.interactive, Some(false));
    assert_eq!(off.gpus[0].board_power_w, None);
    assert_eq!(off.gpus[0].mem_activity, Some(1.0), "clamped to 0-1");
    assert_eq!(off.gpus[0].local_bytes, Some(8000 * 1_048_576), "PDH first");
    let none = second(&mut m, 3, [None; 6]);
    assert_eq!(none.session, SessionSignals::default());
}

/// AMD's GPU library entry of Explain's missing sources on a PC with the GPU `gpu`, whose agent session series give
/// `session` at second 1.
fn adlx_missing(gpu: &str, session: (Option<f64>, SampleFlags)) -> Option<(Source, Missing)> {
    let keys = vec![
        key("session.display.refresh", EntityKey::system()),
        key("gpu.util", EntityKey::gpu(gpu).expect("a GPU")),
    ];
    Mapper::new(layout(&keys))
        .map_flagged(
            Timestamp::from_secs(1),
            &[(SeriesId(0), session.0, session.1)],
        )
        .with(None)
        .unavailable
        .into_iter()
        .find(|(s, _)| *s == Source::Adlx)
}

/// Item 467 (review 447, B2-05): AMD's GPU library is missing only where an AMD GPU is: on an Intel-only PC with the
/// agent running, Explain named it missing "(the Perfy agent is not running in this session)"; with an AMD GPU and
/// the agent running, the library is what is missing, not the agent. Item 546 (116adlx-1, BC-3419): with the agent
/// running the stored data does not tell why the library has no series (the agent declares none for ADLX refused,
/// turned off or failing to open alike), so no reason is guessed; it read "not present".
#[test]
fn adlx_is_missing_only_on_a_pc_with_an_amd_gpu() {
    let running = (Some(60.0), SampleFlags::NONE);
    assert_eq!(
        (
            adlx_missing(r"PCI\VEN_8086&DEV_A780\3&1&0&0", running),
            adlx_missing(r"PCI\VEN_1002&DEV_7550\4&1&0&0", running)
        ),
        (None, Some((Source::Adlx, Missing::NotStored)))
    );
}

/// Item 546 (116adlx-4, BC-3461): whether the agent runs, for AMD's GPU library's reason, is read from its session
/// values over the [`SOURCE_WINDOW_US`] up to the second. The agent's last usable value is at second 1, then its
/// series carry SOURCE_ERROR (no agent in the session): at second 301 that value is 300 s old and still counts, so the
/// library gets no reason the stored data cannot tell; at 302 the agent was not running. The ADLX tests mapped one
/// second each, and passed with a rule that took the agent's last value at any age.
#[test]
fn adlx_is_named_for_the_agent_once_its_last_value_leaves_the_window() {
    let keys = vec![
        key("session.display.refresh", EntityKey::system()),
        key(
            "gpu.util",
            EntityKey::gpu(r"PCI\VEN_1002&DEV_7550\4&1&0&0").expect("a GPU"),
        ),
    ];
    let mut m = Mapper::new(layout(&keys));
    seconds(
        &mut m,
        1,
        1,
        &[(SeriesId(0), Some(60.0), SampleFlags::NONE)],
    );
    let error = [(SeriesId(0), None, SampleFlags::SOURCE_ERROR)];
    let adlx = |i: SecondInput| i.unavailable.into_iter().find(|(s, _)| *s == Source::Adlx);
    let at_301 = adlx(seconds(&mut m, 2, 301, &error));
    let at_302 = adlx(seconds(&mut m, 302, 302, &error));
    assert_eq!(
        (at_301, at_302),
        (
            Some((Source::Adlx, Missing::NotStored)),
            Some((
                Source::Adlx,
                Missing::Unavailable(ReasonCode::NoAgentInSession)
            ))
        )
    );
}

/// Item 546 (BC-3419): PresentMon without any series in the store is a capture that never started, and the stored
/// data does not tell why (the FrameTiming feature not installed, the launcher's refusal, a start that failed), so no
/// reason is guessed; it read "not present".
#[test]
fn presentmon_without_series_gets_no_reason_the_stored_data_cannot_tell() {
    let keys = vec![key("cpu.queue.ready", EntityKey::system())];
    let i = Mapper::new(layout(&keys)).second(Timestamp::from_secs(1), &[], None);
    assert_eq!(
        i.unavailable
            .into_iter()
            .find(|(s, _)| *s == Source::PresentMon),
        Some((Source::PresentMon, Missing::NotStored))
    );
}

/// PresentMon's entry of a second whose layout binds `cpu.queue.ready`, with `outside` noted as the series stored
/// outside the range ([`Layout::note_stored_outside`]).
fn presentmon_missing(outside: &[SeriesKey]) -> Option<(Source, Missing)> {
    let mut l = layout(&[key("cpu.queue.ready", EntityKey::system())]);
    l.note_stored_outside(outside);
    Mapper::new(l)
        .second(Timestamp::from_secs(1), &[], None)
        .unavailable
        .into_iter()
        .find(|(s, _)| *s == Source::PresentMon)
}

/// Item 546 (546-correctness-1, BC-3419): PresentMon's provider writes its frame series only while it has a frame
/// target, so a replay that binds the series with a sample in its range leaves them out from 300 s after the last
/// game; noted as stored outside the range, they keep PresentMon from being named, and a series of another source
/// does not. Explain named PresentMon "no reading of it is stored for this range" on every such second while the
/// capture ran without a target.
#[test]
fn presentmon_is_not_named_while_its_series_are_stored_outside_the_range() {
    assert_eq!(
        (
            presentmon_missing(&[key("frame.fps", EntityKey::system())]),
            presentmon_missing(&[key("cpu.thread.max_busy", EntityKey::system())])
        ),
        (None, Some((Source::PresentMon, Missing::NotStored)))
    );
}

/// Item 116 (BC-3419): the collector describes the agent's session series from its start, an agent in the session or
/// not, and writes them SOURCE_ERROR without one. AMD's GPU library, which only the agent reads, was named "not
/// present" there, as if the agent ran; it is named for the agent that is not running.
#[test]
fn adlx_is_missing_for_the_agent_when_no_agent_runs() {
    assert_eq!(
        adlx_missing(
            r"PCI\VEN_1002&DEV_7550\4&1&0&0",
            (None, SampleFlags::SOURCE_ERROR)
        ),
        Some((
            Source::Adlx,
            Missing::Unavailable(ReasonCode::NoAgentInSession)
        ))
    );
}

#[test]
fn without_agent_series_the_agent_and_adlx_are_listed_as_unavailable() {
    let keys = vec![key("cpu.queue.ready", EntityKey::system())];
    let i = Mapper::new(layout(&keys)).second(Timestamp::from_secs(1), &[], None);
    assert!(i.unavailable.contains(&(
        Source::Agent,
        Missing::Unavailable(ReasonCode::NoAgentInSession)
    )));
    assert!(i.unavailable.contains(&(
        Source::Adlx,
        Missing::Unavailable(ReasonCode::NoAgentInSession)
    )));
}

/// An AMD GPU (PCI vendor 1002).
const AMD_GPU: &str = r"PCI\VEN_1002&DEV_7550\4&1&0&0";
/// An NVIDIA GPU (PCI vendor 10DE).
const NVIDIA_GPU: &str = r"PCI\VEN_10DE&DEV_2684\4&2&0&0";

fn gpu(id: &str) -> EntityKey {
    EntityKey::gpu(id).expect("a GPU")
}

/// AMD's GPU library entry of Explain's missing sources in `i`.
fn adlx_entry(i: &SecondInput) -> Option<(Source, Missing)> {
    i.unavailable
        .iter()
        .copied()
        .find(|(s, _)| *s == Source::Adlx)
}

/// A usable sample of each series of `keys`: 60 for the first (a refresh rate where it is the agent's), 0.5 for the
/// others.
fn usable(keys: &[SeriesKey]) -> Vec<(SeriesId, Option<f64>, SampleFlags)> {
    (0..keys.len())
        .map(|i| {
            let value = if i == 0 { 60.0 } else { 0.5 };
            (SeriesId(i as u32), Some(value), SampleFlags::NONE)
        })
        .collect()
}

/// AMD's GPU library entry at second 1 of a PC whose agent reads (a usable session value) and whose AMD GPU has PDH's
/// `gpu.util`, beside the series `more`, each with a usable value.
fn adlx_beside(more: &[SeriesKey]) -> Option<(Source, Missing)> {
    let mut keys = vec![
        key("session.display.refresh", EntityKey::system()),
        key_from("gpu.util", gpu(AMD_GPU), "pdh"),
    ];
    keys.extend_from_slice(more);
    let samples = usable(&keys);
    adlx_entry(
        &Mapper::new(layout(&keys))
            .map_flagged(Timestamp::from_secs(1), &samples)
            .with(None),
    )
}

/// Item 547 (116adlx-2, BC-3465): on a PC with an AMD GPU beside an NVIDIA GPU, NVML's series of the NVIDIA GPU leave
/// AMD's GPU library without series named while the agent reads. Its presence was read from the hotspot temperature,
/// board power, VRAM use and memory controller load of any provider, and NVML writes the last three: each of them hid
/// the library.
#[test]
fn amd_gpu_library_without_series_is_named_beside_nvidia_gpu_series() {
    let nvidia = |metric: &str| adlx_beside(&[key_from(metric, gpu(NVIDIA_GPU), "nvml")]);
    let named = Some((Source::Adlx, Missing::NotStored));
    assert_eq!(
        [
            nvidia("gpu.power.board"),
            nvidia("gpu.vram.used"),
            nvidia("gpu.util.memory")
        ],
        [named; 3]
    );
}

/// Item 547 (116adlx-7, BC-3465): the agent declares for each GPU only the ADLX metrics that GPU supports. An AMD GPU
/// whose ADLX reads its edge temperature and load, and none of the hotspot temperature, board power, VRAM use and
/// memory controller load, has the library present; it was named "no reading of it is stored for this range" while it
/// read. One whose ADL alone reads (its memory controller load) has it present too: the agent reads ADL only for the
/// GPUs that ADLX declared.
#[test]
fn amd_gpu_library_reading_other_metrics_is_not_named() {
    let amd = gpu(AMD_GPU);
    assert_eq!(
        (
            adlx_beside(&[
                key_from("gpu.temp", amd.clone(), "adlx"),
                key_from("gpu.util", amd.clone(), "adlx"),
            ]),
            adlx_beside(&[key_from("gpu.util.memory", amd, "adl")])
        ),
        (None, None)
    );
}

/// An entity of the form `form`, a GPU being the one of PnP instance id `gpu_id`.
fn entity_of(form: EntityForm, gpu_id: &str) -> EntityKey {
    match form {
        CpuLogical => EntityKey::cpu_logical(0, 0, 0, 0),
        CpuCcd => EntityKey::cpu_ccd(0, 0),
        CpuPackage => EntityKey::cpu_package(0),
        Mem => EntityKey::memory(),
        Gpu => gpu(gpu_id),
        Disk => synth::disk_entities()[0].clone(),
        Net => synth::net_entities()[0].clone(),
        _ => EntityKey::system(),
    }
}

/// The sources the missing-source list names without series: those of a layout without any series.
fn listed_without_series() -> Vec<Source> {
    Mapper::new(layout(&[]))
        .second(Timestamp::from_secs(1), &[], None)
        .unavailable
        .into_iter()
        .map(|(s, _)| s)
        .collect()
}

/// Item 547 (BC-3465): each source that the missing-source list names without series (those of a layout without any)
/// is present from one series of its own, of any metric it writes, with a usable value, on a PC that has an AMD GPU.
/// AMD's GPU library counted present only from the hotspot temperature, board power, VRAM use and memory controller
/// load, so its edge temperature, load, limits and fan readings left it named while it read.
#[test]
fn a_source_listed_without_series_is_present_from_any_series_of_its_own() {
    let mut cases = Vec::new();
    let mut wrong = Vec::new();
    for source in listed_without_series() {
        for (metric, form) in READS {
            let f = field(metric, *form).expect("a field");
            for row in metrics::rows(metric)
                .filter(|r| r.entities.contains(form) && source_of(r.source, f) == Some(source))
            {
                let keys = vec![
                    key("cpu.queue.ready", EntityKey::system()),
                    key_from(metric, entity_of(*form, AMD_GPU), row.source),
                ];
                let samples = usable(&keys);
                let i = Mapper::new(layout(&keys))
                    .map_flagged(Timestamp::from_secs(1), &samples)
                    .with(None);
                cases.push(format!("{source:?} from {metric}"));
                if i.unavailable.iter().any(|(s, _)| *s == source) {
                    wrong.push(format!("{source:?} named beside its own {metric}"));
                }
            }
        }
    }
    assert_eq!(
        (wrong, cases.iter().any(|c| c.starts_with("Adlx"))),
        (Vec::<String>::new(), true),
        "{cases:?}"
    );
}

/// Item 547 (BC-3465): each source that the missing-source list names without series (those of a layout without any)
/// stays named beside a series, with a usable value, of a metric it writes from any other source of the catalogue, on
/// a PC that has an AMD GPU and whose agent reads. AMD's GPU library counted present from NVML's board power, VRAM use
/// and memory controller load. ADL counts for ADLX: the agent reads it only for the GPUs ADLX declared.
#[test]
fn no_series_of_another_source_counts_a_source_present() {
    let mut cases = Vec::new();
    let mut wrong = Vec::new();
    for source in listed_without_series() {
        let own = |s: Option<Source>| {
            s.is_some_and(|s| s == source || (source == Source::Adlx && s == Source::Adl))
        };
        for (metric, form) in READS {
            let f = field(metric, *form).expect("a field");
            let rows: Vec<&str> = metrics::rows(metric)
                .filter(|r| r.entities.contains(form))
                .map(|r| r.source)
                .collect();
            if !rows.iter().any(|r| own(source_of(r, f))) {
                continue;
            }
            for other in rows.into_iter().filter(|r| !own(source_of(r, f))) {
                let mut keys = vec![key_from("gpu.vram.dedicated", gpu(AMD_GPU), "pdh")];
                if source != Source::Agent {
                    keys.insert(0, key("session.display.refresh", EntityKey::system()));
                }
                keys.push(key_from(metric, entity_of(*form, NVIDIA_GPU), other));
                let samples = usable(&keys);
                let i = Mapper::new(layout(&keys))
                    .map_flagged(Timestamp::from_secs(1), &samples)
                    .with(None);
                cases.push(format!("{source:?} beside {metric} from {other}"));
                if !i
                    .unavailable
                    .iter()
                    .any(|(s, m)| *s == source && !matches!(m, Missing::NoReading(_)))
                {
                    wrong.push(format!("{source:?} present from {metric} of {other}"));
                }
            }
        }
    }
    assert_eq!(
        (wrong, cases.iter().any(|c| c.starts_with("Adlx"))),
        (Vec::<String>::new(), true),
        "{cases:?}"
    );
}

/// The series of `metric` on `entity` written by `source` (a catalogue row).
fn key_from(metric: &str, entity: EntityKey, source: &str) -> SeriesKey {
    assert!(
        metrics::spec(metric, source).is_some(),
        "{metric} from {source}"
    );
    SeriesKey {
        metric: MetricName::new(metric).expect("name"),
        entity,
        source: SourceName::new(source).expect("source"),
    }
}

/// The sources a second names from their samples (item 116): those with series that gave no usable value.
fn named(i: &SecondInput) -> Vec<(Source, Missing)> {
    i.unavailable
        .iter()
        .copied()
        .filter(|(_, m)| matches!(m, Missing::NoReading(_)))
        .collect()
}

/// Seconds `from..=to` of `samples` (series id, value, flags) through `m`; the input of the last one.
fn seconds(
    m: &mut Mapper,
    from: i64,
    to: i64,
    samples: &[(SeriesId, Option<f64>, SampleFlags)],
) -> SecondInput {
    let mut last = SecondInput::empty(Timestamp::from_secs(from));
    for s in from..=to {
        last = m.map_flagged(Timestamp::from_secs(s), samples).with(None);
    }
    last
}

/// Item 116 (BC-3419): PawnIO switched off writes SOURCE_ERROR every second for its Tctl while the Ryzen Master SDK
/// reads it. The source was counted present from its series, and Explain said "missing sources: none"; it is named
/// with what its samples carried, and the SDK, which gives a value, is not.
#[test]
fn a_source_that_sends_only_errors_is_missing_with_its_state() {
    let pkg = EntityKey::cpu_package(0);
    let keys = vec![
        key_from("cpu.tctl", pkg.clone(), "rmsdk"),
        key_from("cpu.tctl", pkg, "pawnio"),
    ];
    let mut m = Mapper::new(layout(&keys));
    let i = seconds(
        &mut m,
        1,
        10,
        &[
            (SeriesId(0), Some(61.5), SampleFlags::NONE),
            (SeriesId(1), None, SampleFlags::SOURCE_ERROR),
        ],
    );
    assert_eq!(
        named(&i),
        [(
            Source::AmdSmn,
            Missing::NoReading(SampleFlags::SOURCE_ERROR)
        )]
    );
}

/// The CPU's limit sources Explain names on a machine of `vendor` for second `i` (`explain::missing_sources`).
fn limit_sources(m: &Mapper, i: &SecondInput, vendor: &str) -> Vec<(Source, Missing)> {
    let facts = MachineFacts::from_items(&[Item::new("cpu.vendor", vendor).expect("item")]);
    crate::explain::missing_sources(&i.unavailable, &m.layout().inventory(&facts))
        .into_iter()
        .filter(|(s, _)| matches!(s, Source::RyzenMasterSdk | Source::IntelMsr))
        .collect()
}

/// Item 116 (BC-3419, N3C-F10): wherever the broker service is installed, running or not, the Ryzen Master SDK's
/// series exist on any CPU (its provider writes SOURCE_ERROR every second without the SDK or without a running broker),
/// and the IntelMSR reads have no series: this build's broker does not pin their module. Explain named no limit source
/// there: the SDK's series counted as present. An Intel machine misses the IntelMSR reads, which this build does not
/// include, with or without the broker's series (116-correctness-1: "not present", the broker taken as running from
/// the SDK's series); an AMD machine misses the SDK, with its samples' state, or not running without the broker.
#[test]
fn each_cpu_misses_the_limit_source_of_its_vendor() {
    let pkg = EntityKey::cpu_package(0);
    let keys = vec![
        key_from("cpu.tctl", pkg.clone(), "rmsdk"),
        key_from("cpu.ppt", pkg, "rmsdk"),
    ];
    let mut m = Mapper::new(layout(&keys));
    let broker = seconds(
        &mut m,
        1,
        5,
        &[
            (SeriesId(0), None, SampleFlags::SOURCE_ERROR),
            (SeriesId(1), None, SampleFlags::SOURCE_ERROR),
        ],
    );
    let none = Mapper::new(layout(&[key("cpu.queue.ready", EntityKey::system())]));
    let no_broker = none.clone().map(Timestamp::from_secs(1), &[]).with(None);
    let not_in_this_build = Missing::Unavailable(ReasonCode::BuiltWithoutFeature);
    assert_eq!(
        (
            limit_sources(&m, &broker, "GenuineIntel"),
            limit_sources(&m, &broker, "AuthenticAMD"),
            limit_sources(&none, &no_broker, "GenuineIntel"),
            limit_sources(&none, &no_broker, "AuthenticAMD"),
        ),
        (
            vec![(Source::IntelMsr, not_in_this_build)],
            vec![(
                Source::RyzenMasterSdk,
                Missing::NoReading(SampleFlags::SOURCE_ERROR)
            )],
            vec![(Source::IntelMsr, not_in_this_build)],
            vec![(
                Source::RyzenMasterSdk,
                Missing::Unavailable(ReasonCode::BrokerNotRunning)
            )],
        )
    );
}

/// Item 116 (116-correctness-1): the reason of a CPU limit source without series in a build whose broker pins PawnIO's
/// IntelMSR module. Without any series of the broker's sources the service is not installed: "not running". With them
/// a stopped broker and one that runs without the source store the same SOURCE_ERROR samples of the SDK, so the reason
/// says only that nothing of it is stored, never "not present". A build without the pin names the IntelMSR reads as
/// not part of it, whatever the broker's series.
#[test]
fn a_limit_source_without_series_gets_no_reason_the_stored_data_cannot_tell() {
    let reasons: Vec<Missing> = [
        (Source::IntelMsr, true, false),
        (Source::IntelMsr, true, true),
        (Source::RyzenMasterSdk, true, false),
        (Source::RyzenMasterSdk, false, true),
        (Source::IntelMsr, false, true),
    ]
    .into_iter()
    .map(|(source, pinned, broker)| absent_limit_source(source, pinned, broker))
    .collect();
    assert_eq!(
        reasons,
        [
            Missing::Unavailable(ReasonCode::BrokerNotRunning),
            Missing::NotStored,
            Missing::Unavailable(ReasonCode::BrokerNotRunning),
            Missing::NotStored,
            Missing::Unavailable(ReasonCode::BuiltWithoutFeature),
        ]
    );
}

/// Item 547: the Ryzen Master SDK without series is worded from the series of the broker's sources. Beside PawnIO's
/// Tctl, which the broker writes while it is installed, the stored data does not tell why the SDK has none; without any
/// series of the broker's sources, the service was not installed or the collector was not connected to it. Only
/// [`absent_limit_source`] was tested, not which series count as the broker's. Each series has a sample at the second,
/// as the broker writes PawnIO's Tctl every second (item 567: a series without a sample over the window counts for no
/// source).
#[test]
fn a_limit_source_without_series_is_worded_from_the_broker_sources_series() {
    let sdk = |keys: &[SeriesKey]| {
        Mapper::new(layout(keys))
            .map(Timestamp::from_secs(1), &[(SeriesId(0), Some(50.0))])
            .with(None)
            .unavailable
            .into_iter()
            .find(|(s, _)| *s == Source::RyzenMasterSdk)
    };
    assert_eq!(
        (
            sdk(&[key_from("cpu.tctl", EntityKey::cpu_package(0), "pawnio")]),
            sdk(&[key("cpu.queue.ready", EntityKey::system())])
        ),
        (
            Some((Source::RyzenMasterSdk, Missing::NotStored)),
            Some((
                Source::RyzenMasterSdk,
                Missing::Unavailable(ReasonCode::BrokerNotRunning)
            ))
        )
    );
}

/// Item 116: a source whose samples are all STALE (the agent's reports stopped) is named stale.
#[test]
fn a_stale_source_is_missing_as_stale() {
    let keys = vec![
        key("session.interactive", EntityKey::system()),
        key("cpu.queue.ready", EntityKey::system()),
    ];
    let mut m = Mapper::new(layout(&keys));
    let i = seconds(
        &mut m,
        1,
        10,
        &[
            (SeriesId(0), None, SampleFlags::STALE),
            (SeriesId(1), Some(2.0), SampleFlags::NONE),
        ],
    );
    assert_eq!(
        named(&i),
        [(Source::Agent, Missing::NoReading(SampleFlags::STALE))]
    );
}

/// Item 116: a healthy source is not named, also at a second whose sample is an error: one of its samples over the
/// window had a usable value.
#[test]
fn a_source_with_a_reading_in_the_window_is_not_missing() {
    let keys = vec![key_from("cpu.tctl", EntityKey::cpu_package(0), "pawnio")];
    let mut m = Mapper::new(layout(&keys));
    seconds(
        &mut m,
        1,
        9,
        &[(SeriesId(0), Some(55.0), SampleFlags::NONE)],
    );
    let i = seconds(
        &mut m,
        10,
        10,
        &[(SeriesId(0), None, SampleFlags::SOURCE_ERROR)],
    );
    assert_eq!(named(&i), Vec::new());
}

/// Item 116: the window is [`SOURCE_WINDOW_US`] (Explain's 300 s): a reading 300 s before the second still counts, one
/// 301 s before does not.
#[test]
fn a_source_is_missing_once_its_last_reading_is_older_than_the_window() {
    let keys = vec![key_from("cpu.tctl", EntityKey::cpu_package(0), "pawnio")];
    let mut m = Mapper::new(layout(&keys));
    seconds(
        &mut m,
        0,
        0,
        &[(SeriesId(0), Some(55.0), SampleFlags::NONE)],
    );
    let error = [(SeriesId(0), None, SampleFlags::SOURCE_ERROR)];
    let at_300 = seconds(&mut m, 1, 300, &error);
    let at_301 = seconds(&mut m, 301, 301, &error);
    assert_eq!(
        (named(&at_300).len(), named(&at_301).len()),
        (0, 1),
        "{:?}",
        named(&at_301)
    );
}

/// Item 546 (BC-3461): a fault names a source only while the flagged sample is within the [`SOURCE_WINDOW_US`] up to
/// the second, as a value counts only there: PresentMon's error at second 1, then no sample (its series left out of
/// the frames, as without a target), names it up to second 301 and no longer at 302. No test crossed this edge: with
/// the faults taken at any age, a source that failed once was named for as long as it then sent nothing.
#[test]
fn a_fault_older_than_the_window_names_no_source() {
    let keys = vec![key("frame.fps", EntityKey::system())];
    let mut m = Mapper::new(layout(&keys));
    seconds(
        &mut m,
        1,
        1,
        &[(SeriesId(0), None, SampleFlags::SOURCE_ERROR)],
    );
    let at_301 = seconds(&mut m, 2, 301, &[]);
    let at_302 = seconds(&mut m, 302, 302, &[]);
    assert_eq!(
        (named(&at_301), named(&at_302)),
        (
            vec![(
                Source::PresentMon,
                Missing::NoReading(SampleFlags::SOURCE_ERROR)
            )],
            vec![]
        )
    );
}

/// Item 116: the state is every fault the source's samples carried over the window (here an error, then stale samples:
/// the helper failed, then stopped sending).
#[test]
fn the_state_names_every_fault_of_the_window() {
    let keys = vec![key("session.interactive", EntityKey::system())];
    let mut m = Mapper::new(layout(&keys));
    seconds(
        &mut m,
        1,
        1,
        &[(SeriesId(0), None, SampleFlags::SOURCE_ERROR)],
    );
    let i = seconds(&mut m, 2, 5, &[(SeriesId(0), None, SampleFlags::STALE)]);
    assert_eq!(
        named(&i),
        [(
            Source::Agent,
            Missing::NoReading(SampleFlags::SOURCE_ERROR.with(SampleFlags::STALE))
        )]
    );
}

/// Item 116, DEC-125: a value flagged IMPLAUSIBLE is not used, and a source with only such values is named with that
/// flag.
#[test]
fn a_source_with_only_implausible_values_is_missing() {
    let keys = vec![key("cpu.queue.ready", EntityKey::system())];
    let mut m = Mapper::new(layout(&keys));
    let i = seconds(
        &mut m,
        1,
        3,
        &[(SeriesId(0), Some(4.0), SampleFlags::IMPLAUSIBLE)],
    );
    assert_eq!(
        (i.cpu.ready_threads, named(&i)),
        (
            None,
            vec![(
                Source::ProcessSnapshot,
                Missing::NoReading(SampleFlags::IMPLAUSIBLE)
            )]
        )
    );
}

/// Item 116: a source is named only from its samples' flags. Series without any sample (PresentMon without a target,
/// a carried reading) name nothing, and neither do samples whose flags are not given ([`Mapper::map`]).
#[test]
fn a_source_without_flagged_samples_is_not_named() {
    let keys = vec![
        key("frame.fps", EntityKey::system()),
        key("session.interactive", EntityKey::system()),
    ];
    let mut m = Mapper::new(layout(&keys));
    let mut last = SecondInput::empty(Timestamp::from_secs(0));
    for s in 1..=10 {
        last = m
            .map(Timestamp::from_secs(s), &[(SeriesId(1), None)])
            .with(None);
    }
    assert_eq!(named(&last), Vec::new());
}

/// Item 116: a slower group's sample counts at the seconds it is used: NVMe health with only errors over the window is
/// named, and one value among them keeps it present.
#[test]
fn a_slow_source_with_only_errors_is_missing() {
    let keys = vec![key("disk.temp", synth::disk_entities()[0].clone())];
    let period = 30 * SECOND_US;
    let read = |m: &mut Mapper, value: Option<f64>, flags: SampleFlags| {
        for tick in (0..300).step_by(30) {
            m.slow_flagged(
                Timestamp::from_secs(tick),
                period,
                &[(SeriesId(0), value, flags)],
            );
        }
        named(&m.map_flagged(Timestamp::from_secs(299), &[]).with(None))
    };
    let failing = read(
        &mut Mapper::new(layout(&keys)),
        None,
        SampleFlags::SOURCE_ERROR,
    );
    let reading = read(
        &mut Mapper::new(layout(&keys)),
        Some(41.0),
        SampleFlags::NONE,
    );
    assert_eq!(
        (failing, reading),
        (
            vec![(
                Source::NvmeSmart,
                Missing::NoReading(SampleFlags::SOURCE_ERROR)
            )],
            vec![]
        )
    );
}

/// Item 116: every source of a metric the mapper reads has a name in Explain's list ([`source_of`]); a source added
/// to the catalogue for such a metric fails here until it has one.
#[test]
fn every_source_of_a_read_metric_is_named() {
    let unnamed: Vec<String> = READS
        .iter()
        .flat_map(|(metric, form)| {
            let f = field(metric, *form).expect("a field");
            metrics::rows(metric)
                .filter(move |r| r.entities.contains(form) && source_of(r.source, f).is_none())
                .map(move |r| format!("{metric} on {} from {}", form.label(), r.source))
        })
        .collect();
    assert_eq!(unnamed, Vec::<String>::new());
}

/// Item 116 (116-robustness-3): each named source stands for one provider of the catalogue's implemented rows of the
/// metrics the mapper reads. PDH's GPU counters and its disk counters, two providers under the source name `pdh`, were
/// one source, whose working half's values hid the other half's failure. A provider added under a named source fails
/// here until the source is split ([`source_of`]).
#[test]
fn each_named_source_has_one_provider() {
    let mut providers: BTreeMap<Source, BTreeSet<&str>> = BTreeMap::new();
    for (metric, form) in READS {
        let f = field(metric, *form).expect("a field");
        for r in metrics::rows(metric).filter(|r| {
            r.entities.contains(form) && matches!(r.status, metrics::Status::Implemented(_))
        }) {
            if let Some(source) = source_of(r.source, f) {
                providers.entry(source).or_default().insert(r.provider);
            }
        }
    }
    let shared: Vec<String> = providers
        .iter()
        .filter(|(_, p)| p.len() > 1)
        .map(|(source, p)| format!("{} from {p:?}", source.name()))
        .collect();
    assert_eq!(shared, Vec::<String>::new());
}

/// Item 546 (BC-3459): each source Explain names from a series is named by the About, Sources row of the series'
/// catalogue source: that source is its id ([`Source::id`]), the one table of source names
/// (`perfy_model::source_names`, which the window reads too) has a row for it, and Explain's name starts with the row's
/// name. Explain had names of its own, and 18 of its 19 named no row ("PDH GPU counters" for the row "GPU and disk
/// counters"). A catalogue source added or renamed fails here until its row and its source agree.
#[test]
fn each_named_source_is_named_by_the_row_of_its_catalogue_source() {
    let wrong: Vec<String> = READS
        .iter()
        .flat_map(|(metric, form)| {
            let f = field(metric, *form).expect("a field");
            metrics::rows(metric)
                .filter(move |r| r.entities.contains(form))
                .filter_map(move |r| {
                    let source = source_of(r.source, f)?;
                    let row = perfy_model::source_names::lookup(r.source).name;
                    let name = source.name();
                    (source.id() != r.source || row.is_empty() || !name.starts_with(row)).then(
                        || {
                            format!(
                                "{metric} from {}: {source:?} of {}, named {name:?}",
                                r.source,
                                source.id()
                            )
                        },
                    )
                })
        })
        .collect();
    assert_eq!(wrong, Vec::<String>::new());
}

/// Item 546: [`Source::ALL`], from which the window's test of the names takes Explain's sources, holds exactly the
/// sources the mapper names (those of the series it reads, and those it lists without series), in declaration order.
#[test]
fn every_source_the_mapper_names_is_listed() {
    let mut named: BTreeSet<Source> = BTreeSet::new();
    for (metric, form) in READS {
        let f = field(metric, *form).expect("a field");
        named.extend(
            metrics::rows(metric)
                .filter(|r| r.entities.contains(form))
                .filter_map(|r| source_of(r.source, f)),
        );
    }
    let empty = Mapper::new(layout(&[])).second(Timestamp::from_secs(1), &[], None);
    named.extend(empty.unavailable.iter().map(|(s, _)| *s));
    let in_order = (0..).zip(Source::ALL).all(|(i, s)| s as usize == i);
    assert_eq!(
        (named, in_order),
        (Source::ALL.into_iter().collect::<BTreeSet<Source>>(), true)
    );
}

/// Item 546: a row of About, Sources that holds two of Explain's sources (one catalogue source that two providers
/// write) names each by its part ("Board sensors (PawnIO), CPU temperature (Tctl)"), and only such a row has parts, so
/// no two sources of the trace are named alike.
#[test]
fn a_part_names_each_source_of_a_shared_row() {
    let wrong: Vec<Source> = Source::ALL
        .into_iter()
        .filter(|s| {
            let shared = Source::ALL.iter().any(|o| o != s && o.id() == s.id());
            s.part().is_some() != shared
        })
        .collect();
    let names: BTreeSet<String> = Source::ALL.into_iter().map(Source::name).collect();
    assert_eq!((wrong, names.len()), (Vec::new(), Source::ALL.len()));
}

/// Item 116 (116-robustness-3): PDH's GPU provider failing every second while its disk counters read is named, and so
/// is the converse; as one source, the working provider's values hid the other's failure ("missing sources: none").
#[test]
fn a_failing_pdh_provider_is_named_beside_the_working_one() {
    let keys = vec![
        key_from("gpu.util", synth::gpu_entities()[0].clone(), "pdh"),
        key_from("disk.busy", synth::disk_entities()[0].clone(), "pdh"),
    ];
    let error = (None, SampleFlags::SOURCE_ERROR);
    let value = (Some(0.5), SampleFlags::NONE);
    let run = |gpu: (Option<f64>, SampleFlags), disk: (Option<f64>, SampleFlags)| {
        let mut m = Mapper::new(layout(&keys));
        named(&seconds(
            &mut m,
            1,
            10,
            &[(SeriesId(0), gpu.0, gpu.1), (SeriesId(1), disk.0, disk.1)],
        ))
    };
    let fault = Missing::NoReading(SampleFlags::SOURCE_ERROR);
    assert_eq!(
        (run(error, value), run(value, error)),
        (
            vec![(Source::PdhGpu, fault)],
            vec![(Source::PdhDisk, fault)]
        )
    );
}

/// Seconds `0..to` of one SATA drive whose SMART reads, every 600 s from second 0, give `read(tick)`, each slow frame
/// fed before the seconds from its tick on as the recompute feeds them: per second, whether the classifier's input
/// holds a temperature of the drive and whether SATA SMART is named missing.
fn sata_seconds(to: i64, read: impl Fn(i64) -> (Option<f64>, SampleFlags)) -> Vec<(bool, bool)> {
    let keys = vec![key_from(
        "disk.temp",
        synth::disk_entities()[0].clone(),
        "ata",
    )];
    let mut m = Mapper::new(layout(&keys));
    let period = 600 * SECOND_US;
    (0..to)
        .map(|t| {
            if t % 600 == 0 {
                let (value, flags) = read(t);
                m.slow_flagged(
                    Timestamp::from_secs(t),
                    period,
                    &[(SeriesId(0), value, flags)],
                );
            }
            let i = m.map_flagged(Timestamp::from_secs(t), &[]).with(None);
            (
                i.disks.first().is_some_and(|d| d.composite_c.is_some()),
                named(&i).iter().any(|(s, _)| *s == Source::AtaSmart),
            )
        })
        .collect()
}

/// The seconds of [`sata_seconds`] whose SATA SMART is named missing.
fn named_seconds(seconds: &[(bool, bool)]) -> Vec<i64> {
    (0..)
        .zip(seconds)
        .filter(|(_, (_, missing))| *missing)
        .map(|(t, _)| t)
        .collect()
}

/// Item 116 (116-correctness-2): SATA SMART reads every 600 s, longer than the 300 s window, and the classifier uses a
/// read from 600 s to 1800 s after it (the newest one first). A drive whose every read fails is named at each second a
/// failed read is in use, from the first one's use on; its reads counted at their tick named it in 903 of the 1800
/// seconds from 600 s to 2399 s.
#[test]
fn a_slow_source_whose_every_read_fails_is_named_while_its_reads_are_in_use() {
    let seconds = sata_seconds(3000, |_| (None, SampleFlags::SOURCE_ERROR));
    assert_eq!(named_seconds(&seconds), (600..3000).collect::<Vec<i64>>());
}

/// Item 116 (116-correctness-2): one failed SATA SMART read, at 1200 s, between readings. The classifier uses it from
/// 1800 s to 2399 s; the drive is named once no reading it used is left in the 300 s window, from 2100 s to 2399 s, and
/// never while a reading is in use. Counted at its tick, the failed read named the drive from 1200 s to 1500 s, while
/// the input still held the reading of 600 s, and not from 1800 s on, while the input had none.
#[test]
fn a_slow_source_is_named_only_when_no_reading_of_it_was_used_in_the_window() {
    let seconds = sata_seconds(3600, |tick| {
        if tick == 1200 {
            (None, SampleFlags::SOURCE_ERROR)
        } else {
            (Some(41.0), SampleFlags::NONE)
        }
    });
    assert_eq!(named_seconds(&seconds), (2100..2400).collect::<Vec<i64>>());
}

/// Item 116 (116-correctness-3): a second recorded without being mapped ([`Mapper::note_flagged`]: the recompute's
/// seconds of a process block that does not decode) counts for its sources: its reading keeps the source from being
/// named for the 300 s after it, as a mapped second's does.
#[test]
fn a_second_noted_without_mapping_counts_for_its_sources() {
    let keys = vec![key_from("cpu.tctl", EntityKey::cpu_package(0), "pawnio")];
    let mut m = Mapper::new(layout(&keys));
    for s in 1..=100 {
        m.note_flagged(
            Timestamp::from_secs(s),
            &[(SeriesId(0), Some(55.0), SampleFlags::NONE)],
        );
    }
    let error = [(SeriesId(0), None, SampleFlags::SOURCE_ERROR)];
    let at_400 = seconds(&mut m, 101, 400, &error);
    let at_401 = seconds(&mut m, 401, 401, &error);
    assert_eq!(
        (named(&at_400), named(&at_401)),
        (
            vec![],
            vec![(
                Source::AmdSmn,
                Missing::NoReading(SampleFlags::SOURCE_ERROR)
            )]
        )
    );
}

/// Item 528 (528-robustness-4, BC-3421): a second whose stored samples of a series could not be read
/// ([`Mapper::note_unread`]) leaves the series' source unknown: it is not named missing for the 300 s after it, even
/// with only errors read around it, and is named again once that second leaves the window.
#[test]
fn a_second_whose_samples_were_not_read_names_no_source_for_the_window() {
    let keys = vec![key_from("cpu.tctl", EntityKey::cpu_package(0), "pawnio")];
    let mut m = Mapper::new(layout(&keys));
    let error = [(SeriesId(0), None, SampleFlags::SOURCE_ERROR)];
    seconds(&mut m, 1, 50, &error);
    for s in 51..=100 {
        m.note_unread(Timestamp::from_secs(s), &[SeriesId(0)]);
    }
    let at_400 = seconds(&mut m, 101, 400, &error);
    let at_401 = seconds(&mut m, 401, 401, &error);
    assert_eq!(
        (named(&at_400), named(&at_401)),
        (
            vec![],
            vec![(
                Source::AmdSmn,
                Missing::NoReading(SampleFlags::SOURCE_ERROR)
            )]
        )
    );
}

/// Item 116: the mapper keeps one entry per source of the bound series, whatever the number of series and seconds,
/// and names each failing source once (the reference machine's series, 1000 s of errors).
#[test]
fn the_mapper_keeps_one_entry_per_source() {
    let keys: Vec<SeriesKey> = synth::reference_series()
        .into_iter()
        .map(|d| d.key)
        .collect();
    let mut m = Mapper::new(layout(&keys));
    let errors: Vec<(SeriesId, Option<f64>, SampleFlags)> = (0..keys.len())
        .map(|i| (SeriesId(i as u32), None, SampleFlags::SOURCE_ERROR))
        .collect();
    let last = seconds(&mut m, 0, 999, &errors);
    // The agent's session series written SOURCE_ERROR alone are worded as the agent not running (item 569).
    let no_agent = Missing::Unavailable(ReasonCode::NoAgentInSession);
    let failing: Vec<Source> = last
        .unavailable
        .iter()
        .filter(|(s, m)| {
            matches!(m, Missing::NoReading(_)) || (*s == Source::Agent && *m == no_agent)
        })
        .map(|(s, _)| *s)
        .collect();
    let sources: BTreeSet<Source> = keys
        .iter()
        .filter_map(|k| {
            let f = field(k.metric.as_str(), EntityForm::of(&k.entity)?)?;
            source_of(k.source.as_str(), f)
        })
        .collect();
    assert_eq!(
        (m.seen.len(), failing.len()),
        (sources.len(), sources.len()),
        "{sources:?}"
    );
}

/// #79 (GP-01, GP-04; BC-2515): on the live path (stored series, `Mapper::inventory`) a 1002:7550 card at
/// the XT's 304 W plateau gets the `power` tag from the per-model prior without any limit series, the measured limit
/// replaces the prior (a +10 % slider: 334 W, so 303 W no longer tags), and a hotspot at its 110 °C limit gets
/// `thermal`. An unknown model has no prior and no tag; a garbage measured limit falls back to the prior.
#[test]
fn the_live_path_tags_a_gpu_at_its_power_or_hotspot_limit() {
    use crate::label::Tag;
    let g = synth::gpu_entities()[0].clone();
    let keys = vec![
        key("gpu.power.board", g.clone()),
        key("gpu.temp.hotspot", g.clone()),
        key("gpu.power.limit", g.clone()),
        key("gpu.temp.hotspot.limit", g.clone()),
        key("gpu.util", g),
    ];
    let l = layout(&keys);
    let inv = l.inventory(&MachineFacts::from_items(&synth::reference_facts()));
    assert_eq!(inv.gpus[0].power_cap_w, 304.0, "1002:7550 prior");
    assert_eq!(inv.gpus[0].hotspot_limit_c, Some(110.0));
    assert_eq!(inv.gpus.len(), 1);
    let other = gpu_device(&synth::gpu_entities()[1]).expect("device");
    assert_eq!(
        crate::inventory::gpu_prior(&other),
        None,
        "{other} has no prior"
    );
    assert!(crate::inventory::gpu_prior("1002:7550").is_some());
    // An unknown model, in either case of its hex letters.
    assert_eq!(crate::inventory::gpu_prior("10DE:2B85"), None);
    assert_eq!(crate::inventory::gpu_prior("10de:2b85"), None);
    let tags = |values: [Option<f64>; 5], inv: &Inventory| {
        let mut m = Mapper::new(l.clone());
        let samples: Vec<(SeriesId, Option<f64>)> = values
            .iter()
            .enumerate()
            .map(|(i, v)| (SeriesId(i as u32), *v))
            .collect();
        let input = m.second(Timestamp::from_secs(1), &samples, None);
        let ctx = crate::score::ScoreContext {
            inv,
            wan_bps: None,
            workload: None,
            frames: None,
            frames_applicable: false,
            vram: &[],
            render_gpu: inv.dgpu(),
            model_gpu: inv.dgpu(),
        };
        let capped = crate::label::CappedTest::default();
        let ti = crate::tags::TagInputs {
            input: &input,
            ctx: &ctx,
            top: None,
            cpu_all_smoothed: None,
            capped: &capped,
            vram: &[],
            gpu_on: &[],
            net_on: &[],
        };
        crate::tags::TagState::new().evaluate(&ti).0
    };
    let busy = Some(0.99);
    // Prior only (no agent limit series, or seconds stored before #79).
    let t = tags([Some(303.0), Some(80.0), None, None, busy], &inv);
    assert!(t.contains(Tag::Power) && !t.contains(Tag::Thermal), "{t}");
    // The measured limit replaces the prior: at +10 % (334 W) 303 W is below .97 x 334 W.
    let t = tags([Some(303.0), Some(80.0), Some(334.0), None, busy], &inv);
    assert!(!t.contains(Tag::Power), "{t}");
    // A garbage measured limit (NaN, 0, absurd) falls back to the prior instead of hiding or forcing the tag.
    for bad in [f64::NAN, 0.0, -5.0, 1e9] {
        let t = tags([Some(303.0), Some(80.0), Some(bad), None, busy], &inv);
        assert!(t.contains(Tag::Power), "{bad}: {t}");
    }
    // ... and below .97 x the prior, a zero or sub-watt measured limit gives no tag (N4-GPUCAP-03): the prior
    // decides, so the lower bound of GPU_POWER_CAP_W is what keeps such a value from forcing the tag.
    for bad in [0.0, 0.5, -5.0] {
        let t = tags([Some(200.0), Some(80.0), Some(bad), None, busy], &inv);
        assert!(!t.contains(Tag::Power), "{bad}: {t}");
    }
    // Hotspot at its limit: measured, then the prior; a garbage measured limit falls back to the prior.
    for limit in [Some(110.0), None, Some(0.0), Some(f64::INFINITY)] {
        let t = tags([Some(150.0), Some(108.0), None, limit, busy], &inv);
        assert!(
            t.contains(Tag::Thermal) && !t.contains(Tag::Power),
            "{limit:?}: {t}"
        );
    }
    // An unknown model: no prior, so neither tag from board power or hotspot alone.
    let mut unknown = inv.clone();
    unknown.gpus[0].power_cap_w = 0.0;
    unknown.gpus[0].hotspot_limit_c = None;
    let t = tags([Some(303.0), Some(108.0), None, None, busy], &unknown);
    assert!(!t.contains(Tag::Power) && !t.contains(Tag::Thermal), "{t}");
    // ... but the agent's measured limits still work there.
    let t = tags(
        [Some(303.0), Some(108.0), Some(304.0), Some(110.0), busy],
        &unknown,
    );
    assert!(t.contains(Tag::Power) && t.contains(Tag::Thermal), "{t}");
    // Limits alone are no reading of the adapter.
    let mut m = Mapper::new(l.clone());
    let i = m.second(
        Timestamp::from_secs(1),
        &[(SeriesId(2), Some(304.0)), (SeriesId(3), Some(110.0))],
        None,
    );
    assert!(i.gpus.is_empty(), "{:?}", i.gpus);
}

#[test]
fn synthesized_session_facts_and_gpu_values_map_back() {
    let series = synth::reference_series();
    let keys: Vec<SeriesKey> = series.iter().map(|d| d.key.clone()).collect();
    let mut m = Mapper::new(layout(&keys));
    let mut s = synth::Synth::new();
    for (game_mode, expected) in [(Some(false), Some(false)), (Some(true), None), (None, None)] {
        let mut input = SecondInput::empty(Timestamp::from_secs(7));
        input.session.game_mode = game_mode;
        input.session.interactive = Some(true);
        input.gpus = vec![GpuSignals {
            adapter: 0,
            board_power_w: Some(180.0),
            mem_activity: Some(0.66),
            ..GpuSignals::default()
        }];
        let samples: Vec<(SeriesId, Option<f64>)> = s
            .values(&input)
            .iter()
            .map(|(k, v)| (id_of(&keys, k.metric.as_str(), &k.entity), *v))
            .collect();
        let out = m.second(input.t, &samples, None);
        assert_eq!(out.session.game_mode, expected, "{game_mode:?}");
        assert_eq!(out.session.interactive, Some(true));
        let g = out.gpus.iter().find(|g| g.adapter == 0).expect("dGPU");
        assert_eq!(g.board_power_w, Some(180.0));
        assert_eq!(g.mem_activity, Some(0.66));
    }
}

/// DEC-99 item 4: a stored row in a `perfy run` tree is labelled BUILD, and the label makes the second BUILD
/// through the workload rule even for a process outside the compiler seed list.
#[test]
fn rows_of_a_perfy_run_tree_are_labelled_build() {
    let mut m = Mapper::new(layout(&[]));
    let mut tool = row(40, "mytool.exe", 4.0);
    tool.in_run = true;
    let procs = ProcSecond {
        rows: vec![tool, row(41, "chrome.exe", 1.0)],
        ..ProcSecond::default()
    };
    let i = m.second(Timestamp::from_secs(3), &[], Some(&procs));
    let labels: Vec<(u32, Option<crate::workload::Workload>)> = i
        .processes
        .as_deref()
        .unwrap_or_default()
        .iter()
        .map(|p| (p.key.pid, p.label))
        .collect();
    assert_eq!(
        labels,
        [(40, Some(crate::workload::Workload::Build)), (41, None)]
    );
}

/// DEC-172: a stored row of a `perfy run --workload render` tree is labelled RENDER; the flag without the run flag
/// labels nothing.
#[test]
fn rows_of_a_render_run_are_labelled_render() {
    let mut m = Mapper::new(layout(&[]));
    let mut tool = row(40, "myrenderer.exe", 4.0);
    tool.in_run = true;
    tool.run_render = true;
    let mut stray = row(42, "other.exe", 1.0);
    stray.run_render = true;
    let procs = ProcSecond {
        rows: vec![tool, row(41, "chrome.exe", 1.0), stray],
        ..ProcSecond::default()
    };
    let i = m.second(Timestamp::from_secs(3), &[], Some(&procs));
    let labels: Vec<(u32, Option<crate::workload::Workload>)> = i
        .processes
        .as_deref()
        .unwrap_or_default()
        .iter()
        .map(|p| (p.key.pid, p.label))
        .collect();
    assert_eq!(
        labels,
        [
            (40, Some(crate::workload::Workload::Render)),
            (41, None),
            (42, None)
        ]
    );
}
/// SG4-F24: a stored frame second with an implausible fps or a negative p99 does not reach the classifier as
/// such: the fps falls back to the median's, the p99 is absent (as the other frame times).
#[test]
fn implausible_frame_values_are_left_out() {
    let mut v = Values::new(&Layout::default());
    v.cpu[0][CpuField::FrameP50 as usize] = Some(0.01);
    v.cpu[0][CpuField::FrameP99 as usize] = Some(-0.5);
    v.cpu[0][CpuField::FrameFps as usize] = Some(1e9);
    let f = frames(&v).expect("a frame second");
    assert_eq!(f.frame_p99_ms, None);
    assert_eq!(f.fps, Some(100.0));
}

/// R3-F02: the fallback rate from the median frame time is bounded like a stored rate: a median of 10 µs would
/// give 100 000 fps, above `MAX_FRAME_FPS`, so the second has no rate.
#[test]
fn the_fallback_frame_rate_is_bounded() {
    let mut v = Values::new(&Layout::default());
    v.cpu[0][CpuField::FrameP50 as usize] = Some(1e-5);
    assert_eq!(frames(&v).expect("a frame second").fps, None);
}

/// #83: `gpu.util` arrives from several sources and one can miss the load (PDH reads 0.008 under a Vulkan
/// compute load that ADLX reads as 0.97): the highest reading of the second is the adapter's overall
/// utilisation, whichever order the samples are fed in (offline = online).
#[test]
fn the_overall_gpu_utilisation_is_the_highest_of_its_sources() {
    let gpu = synth::gpu_entities()[0].clone();
    let util = |source: &str| SeriesKey {
        metric: MetricName::new("gpu.util").expect("name"),
        entity: gpu.clone(),
        source: SourceName::new(source).expect("source"),
    };
    let keys = vec![util("pdh"), util("adlx")];
    for samples in [
        vec![(SeriesId(0), Some(0.008)), (SeriesId(1), Some(0.97))],
        vec![(SeriesId(1), Some(0.97)), (SeriesId(0), Some(0.008))],
    ] {
        let mut m = Mapper::new(layout(&keys));
        let input = m.second(Timestamp::from_secs(0), &samples, None);
        let g = input.gpus.first().expect("one adapter");
        assert_eq!(g.util, Some(0.97));
        assert_eq!(g.util_vendor, Some(0.97));
        assert_eq!(g.busy(), Some(0.97));
        assert_eq!(g.load(), Some(0.97));
    }
}

/// REL-F05: the vendor libraries' `gpu.util` (ADLX, NVML) is kept apart from PDH's, whose overall value is the busiest
/// engine of any class: with the engine classes of a hardware encode (Video Codec .98, 3D .03) the load `g` is the
/// vendor library's .06, not PDH's .98, which stays the overall value. Before the fix every source fed one value and
/// `g` was .98.
#[test]
fn the_vendor_librarys_overall_reading_is_kept_apart_from_pdhs() {
    let gpu = synth::gpu_entities()[0].clone();
    let key = |metric: &str, source: &str| SeriesKey {
        metric: MetricName::new(metric).expect("name"),
        entity: gpu.clone(),
        source: SourceName::new(source).expect("source"),
    };
    for vendor in ["adlx", "nvml"] {
        let keys = vec![
            key("gpu.util.3d", "pdh"),
            key("gpu.util.compute", "pdh"),
            key("gpu.util.copy", "pdh"),
            key("gpu.util.video_codec", "pdh"),
            key("gpu.util.other", "pdh"),
            key("gpu.util", "pdh"),
            key("gpu.util", vendor),
        ];
        let samples: Vec<(SeriesId, Option<f64>)> = [0.03, 0.0, 0.01, 0.98, 0.0, 0.98, 0.06]
            .into_iter()
            .enumerate()
            .map(|(i, v)| (SeriesId(i as u32), Some(v)))
            .collect();
        let mut m = Mapper::new(layout(&keys));
        let input = m.second(Timestamp::from_secs(0), &samples, None);
        let g = input.gpus.first().expect("one adapter");
        assert_eq!(g.util, Some(0.98), "{vendor}");
        assert_eq!(g.util_vendor, Some(0.06), "{vendor}");
        assert_eq!(g.load(), Some(0.06), "{vendor}");
        assert_eq!(
            g.busy(),
            Some(0.98),
            "{vendor}: the idle gate sees the encoder"
        );
    }
    // PDH's overall value alone (no engine class, no vendor library) is `g`.
    let keys = vec![key("gpu.util", "pdh")];
    let mut m = Mapper::new(layout(&keys));
    let input = m.second(Timestamp::from_secs(0), &[(SeriesId(0), Some(0.9))], None);
    let g = input.gpus.first().expect("one adapter");
    assert_eq!(
        (g.util, g.util_vendor, g.load()),
        (Some(0.9), None, Some(0.9))
    );
}

/// TCTL (BC-2740): `cpu.tctl` arrives from rmsdk and pawnio on the same package. A source without a value in a
/// second (pawnio off: SOURCE_ERROR; a contended cycle) does not erase the other source's reading, in either
/// feed order. Failed before the fix: `None` when the pawnio sample came later.
#[test]
fn a_source_without_a_value_does_not_erase_another_sources_tctl() {
    let pkg = EntityKey::cpu_package(0);
    let tctl = |source: &str| SeriesKey {
        metric: MetricName::new("cpu.tctl").expect("name"),
        entity: pkg.clone(),
        source: SourceName::new(source).expect("source"),
    };
    let keys = vec![tctl("rmsdk"), tctl("pawnio")];
    for samples in [
        vec![(SeriesId(0), Some(88.5)), (SeriesId(1), None)],
        vec![(SeriesId(1), None), (SeriesId(0), Some(88.5))],
        vec![(SeriesId(0), Some(88.5)), (SeriesId(1), Some(f64::NAN))],
    ] {
        let mut m = Mapper::new(layout(&keys));
        let input = m.second(Timestamp::from_secs(0), &samples, None);
        assert_eq!(
            input.cpu.sdk.and_then(|s| s.tctl_c),
            Some(88.5),
            "{samples:?}"
        );
    }
}

/// The same rule for another field fed by two sources (`disk.temp` from nvme and ata): a missing reading never
/// erases a present one of the same second.
#[test]
fn a_second_source_without_a_value_does_not_erase_a_disk_temperature() {
    let disk = synth::disk_entities()[0].clone();
    let temp = |source: &str| SeriesKey {
        metric: MetricName::new("disk.temp").expect("name"),
        entity: disk.clone(),
        source: SourceName::new(source).expect("source"),
    };
    let keys = vec![temp("nvme"), temp("ata")];
    let mut m = Mapper::new(layout(&keys));
    let input = m.second(
        Timestamp::from_secs(0),
        &[(SeriesId(0), Some(41.0)), (SeriesId(1), None)],
        None,
    );
    assert_eq!(input.disks.first().and_then(|d| d.composite_c), Some(41.0));
}

/// FPS-F01: when rmsdk and pawnio both have a `cpu.tctl` in a second, the Ryzen Master SDK's counts, whatever the
/// series IDs (registration order) and the feed order; pawnio's counts when the SDK has none. Failed before the fix:
/// 91.0 (pawnio's) when the pawnio series came later.
#[test]
fn the_sdk_tctl_counts_over_pawnio_in_the_same_second_in_any_order() {
    let pkg = EntityKey::cpu_package(0);
    let tctl = |source: &str| SeriesKey {
        metric: MetricName::new("cpu.tctl").expect("name"),
        entity: pkg.clone(),
        source: SourceName::new(source).expect("source"),
    };
    for keys in [
        vec![tctl("rmsdk"), tctl("pawnio")],
        vec![tctl("pawnio"), tctl("rmsdk")],
    ] {
        let id = |source: &str| {
            SeriesId(
                keys.iter()
                    .position(|k| k.source.as_str() == source)
                    .expect("series") as u32,
            )
        };
        let (sdk, pawnio) = (id("rmsdk"), id("pawnio"));
        for (samples, expected) in [
            (vec![(sdk, Some(88.5)), (pawnio, Some(91.0))], Some(88.5)),
            (vec![(pawnio, Some(91.0)), (sdk, Some(88.5))], Some(88.5)),
            (vec![(sdk, None), (pawnio, Some(91.0))], Some(91.0)),
            (vec![(pawnio, Some(91.0)), (sdk, None)], Some(91.0)),
            (
                vec![(pawnio, Some(91.0)), (sdk, Some(f64::NAN))],
                Some(91.0),
            ),
        ] {
            let mut m = Mapper::new(layout(&keys));
            let input = m.second(Timestamp::from_secs(0), &samples, None);
            assert_eq!(
                input.cpu.sdk.and_then(|s| s.tctl_c),
                expected,
                "{keys:?} {samples:?}"
            );
        }
    }
}

// --- item 309 (M1 of its security review, DEC-223): a written-once reading held for its carry -------------------

/// The series of one package for the hold tests: `cpu.tctl`, `cpu.htc.limit`, `cpu.ppt` and `cpu.ppt.limit` of the
/// Ryzen Master SDK (written once), and the package clock (written each second).
fn sdk_keys() -> Vec<SeriesKey> {
    let pkg = EntityKey::cpu_package(0);
    let sdk = |metric: &str| SeriesKey {
        metric: MetricName::new(metric).expect("name"),
        entity: pkg.clone(),
        source: SourceName::new("rmsdk").expect("source"),
    };
    vec![
        sdk("cpu.tctl"),
        sdk("cpu.htc.limit"),
        sdk("cpu.ppt"),
        sdk("cpu.ppt.limit"),
        key("cpu.freq.actual", pkg.clone()),
    ]
}

/// One second of [`sdk_keys`] at a package's limits (Tctl 94 °C at a 95 °C cHTC limit, PPT 199 W of 200 W, 4 GHz), or
/// with the SDK's series left out (`sdk` false: a second without a sample of them, the helper skipped its read on a
/// busy bus).
fn sdk_second(sdk: bool) -> Vec<(SeriesId, Option<f64>)> {
    let mut s = vec![(SeriesId(4), Some(4.0e9))];
    if sdk {
        s.extend([
            (SeriesId(0), Some(94.0)),
            (SeriesId(1), Some(95.0)),
            (SeriesId(2), Some(199.0)),
            (SeriesId(3), Some(200.0)),
        ]);
    }
    s
}

/// Item 309 (M1, DEC-223): a series of a written-once source left out of a second keeps its last value for its carry
/// (two seconds), as when its provider wrote the value again; a third second without it is not held; a sample without
/// a value (STALE) ends the hold; a series written each second is never held. Before, a second without the SDK's
/// sample had no SDK signals at all.
#[test]
fn a_written_once_series_left_out_of_a_second_is_held_for_its_carry() {
    let mut m = Mapper::new(layout(&sdk_keys()));
    let at = Timestamp::from_secs;
    let ppt = |m: &mut Mapper, s: i64, samples: &[(SeriesId, Option<f64>)]| {
        m.second(at(s), samples, None)
            .cpu
            .sdk
            .and_then(|x| x.ppt_w.zip(x.ppt_limit_w))
    };
    assert_eq!(ppt(&mut m, 1, &sdk_second(true)), Some((199.0, 200.0)));
    assert_eq!(ppt(&mut m, 2, &sdk_second(false)), Some((199.0, 200.0)));
    assert_eq!(ppt(&mut m, 3, &sdk_second(false)), Some((199.0, 200.0)));
    assert_eq!(ppt(&mut m, 4, &sdk_second(false)), None, "past the carry");
    assert_eq!(ppt(&mut m, 5, &sdk_second(true)), Some((199.0, 200.0)));
    let stale = [
        (SeriesId(4), Some(4.0e9)),
        (SeriesId(0), None),
        (SeriesId(1), None),
        (SeriesId(2), None),
        (SeriesId(3), None),
    ];
    assert_eq!(ppt(&mut m, 6, &stale), None, "STALE is no hold");
    assert_eq!(ppt(&mut m, 7, &sdk_second(false)), None, "nor after it");
    let clock = |m: &mut Mapper, s: i64, samples: &[(SeriesId, Option<f64>)]| {
        m.second(at(s), samples, None).cpu.freq_mhz
    };
    let mut m = Mapper::new(layout(&sdk_keys()));
    assert_eq!(clock(&mut m, 1, &sdk_second(true)), Some(4000.0));
    assert_eq!(clock(&mut m, 2, &[]), None, "written each second: not held");
}

/// Item 571 (BC-3454): a written-once series whose stored samples of the next second do not decode is not held there
/// once the recompute drops its hold ([`Mapper::drop_held`]): the value of the second before would be one the store
/// does not hold for it. The series written each second keep their values.
#[test]
fn a_dropped_hold_gives_the_next_second_no_value_of_the_series() {
    let mut m = Mapper::new(layout(&sdk_keys()));
    let at = Timestamp::from_secs;
    m.second(at(1), &sdk_second(true), None);
    m.drop_held(&[SeriesId(2), SeriesId(3)]);
    let next = m.second(at(2), &sdk_second(false), None);
    let sdk = next.cpu.sdk.unwrap_or_default();
    assert_eq!(
        (sdk.ppt_w, sdk.ppt_limit_w, sdk.tctl_c, next.cpu.freq_mhz),
        (None, None, Some(94.0), Some(4000.0))
    );
}

/// Item 571 (BC-3454): a slower group's sample that could not be read leaves its series without a value at the seconds
/// that would use it, also where the sample before it is still in its window (it does not hold its value through), and
/// is listed there; a newer sample read is used from its own window on.
#[test]
fn an_unread_slow_sample_hides_the_older_one_where_it_would_be_used() {
    let nvme = synth::disk_entities()[0].clone();
    let keys = vec![key("disk.temp", nvme)];
    let mut m = Mapper::new(layout(&keys));
    let p = 30_000_000;
    m.slow(Timestamp::from_secs(30), p, &[(SeriesId(0), Some(60.0))]);
    m.slow_unread(Timestamp::from_secs(60), p, &[SeriesId(0)]);
    m.slow(Timestamp::from_secs(90), p, &[(SeriesId(0), Some(62.0))]);
    let mut temp = |s: i64| {
        let t = Timestamp::from_secs(s);
        let unread = m.unread_due(t).len();
        let value = m
            .second(t, &[], None)
            .disks
            .first()
            .and_then(|d| d.composite_c);
        (value, unread)
    };
    assert_eq!(
        [temp(75), temp(90), temp(119), temp(120)],
        [(Some(60.0), 0), (None, 1), (None, 1), (Some(62.0), 0)]
    );
}

/// Item 571 (BC-3454): a slow source whose only samples in the window could not be read is not named as without series
/// ([`Mapper::slow_unread`] counts as [`Mapper::note_unread`]); with the samples simply absent, it is.
#[test]
fn a_slow_source_whose_samples_could_not_be_read_is_not_named_as_without_series() {
    let keys = vec![key("session.display.refresh", EntityKey::system())];
    let agent_at_20 = |unread: bool| {
        let mut m = Mapper::new(layout(&keys));
        if unread {
            m.slow_unread(Timestamp::from_secs(0), 10 * SECOND_US, &[SeriesId(0)]);
        }
        agent_entry(&seconds(&mut m, 10, 20, &[]))
    };
    assert_eq!(
        (agent_at_20(true), agent_at_20(false).is_some()),
        (None, true)
    );
}

/// The tags of each of `seconds`, with the CPU_ALL gate open.
fn tags_per_second(
    keys: &[SeriesKey],
    seconds: &[Vec<(SeriesId, Option<f64>)>],
) -> Vec<crate::label::Tags> {
    let l = layout(keys);
    let inv = l.inventory(&MachineFacts::default());
    let mut m = Mapper::new(l);
    let mut state = crate::tags::TagState::new();
    seconds
        .iter()
        .enumerate()
        .map(|(s, samples)| {
            let input = m.second(Timestamp::from_secs(1 + s as i64), samples, None);
            let ctx = crate::score::ScoreContext {
                inv: &inv,
                wan_bps: None,
                workload: None,
                frames: None,
                frames_applicable: false,
                vram: &[],
                render_gpu: None,
                model_gpu: None,
            };
            let capped = crate::label::CappedTest::default();
            let ti = crate::tags::TagInputs {
                input: &input,
                ctx: &ctx,
                top: None,
                cpu_all_smoothed: Some(1.0),
                capped: &capped,
                vram: &[],
                gpu_on: &[],
                net_on: &[],
            };
            state.evaluate(&ti).0
        })
        .collect()
}

/// Item 309 (M1): a contended second (the SDK's sample left out, about one tick in nine on the development PC,
/// BC-351) keeps the PPT tag, which needs the value and its limit in the same second, and the thermal run, which
/// needs three seconds in a row at the cHTC limit: the run reaches its third second at the contended one. Before the
/// hold, the contended second had no PPT tag and reset the run.
#[test]
fn a_contended_second_keeps_the_ppt_tag_and_the_thermal_run() {
    use crate::label::Tag;
    let tags = tags_per_second(
        &sdk_keys(),
        &[
            sdk_second(true),
            sdk_second(true),
            sdk_second(false),
            sdk_second(true),
        ],
    );
    let contended = &tags[2];
    assert!(contended.contains(Tag::PptLimit), "{contended}");
    assert!(contended.contains(Tag::ThermalLimit), "{contended}");
    assert!(tags[3].contains(Tag::ThermalLimit), "{}", tags[3]);
}

/// Items 309 and 322 (DEC-223, DEC-224): the held readings add no lag under the centred S~. A run at the package's
/// limits whose SDK sample is left out of every third second (the contended seconds) gets, second by second, the
/// labels of the same run written every second: state, scores, ON-mask and tags, the PPT and thermal tags included.
#[test]
fn held_readings_label_each_second_as_readings_written_every_second() {
    let l = layout(&sdk_keys());
    let inv = l.inventory(&MachineFacts::default());
    let inputs = |contended: bool| -> Vec<SecondInput> {
        let mut m = Mapper::new(l.clone());
        (0..30)
            .map(|s| {
                let sdk = !(contended && s % 3 == 2);
                let mut i = m.second(Timestamp::from_secs(1 + s), &sdk_second(sdk), None);
                i.cpu.busy = Some(1.0);
                i.cpu.busy_core = Some(1.0);
                i.mem.available = Some(0.5);
                i
            })
            .collect()
    };
    let cfg = crate::inventory::ClassifierConfig::default();
    let (held, _) = crate::pipeline::classify(&inputs(true), &inv, &cfg);
    let (written, _) = crate::pipeline::classify(&inputs(false), &inv, &cfg);
    assert_eq!(held, written);
    assert!(
        held.iter()
            .all(|l| l.tags.contains(crate::label::Tag::PptLimit))
    );
}

/// RD-08 (item 408): `session.display.refresh` gives the second's refresh rate; a sample without a value (STALE: no
/// report, a refused or older report) gives none, and a stored value outside `REFRESH_RANGE` is no rate
/// (AGENTS.md section 15: zero, negative, below 1 Hz, NaN, infinite, huge).
#[test]
fn the_running_refresh_rate_maps_when_plausible() {
    let keys = vec![
        key("session.interactive", EntityKey::system()),
        key("session.display.refresh", EntityKey::system()),
    ];
    let id = id_of(&keys, "session.display.refresh", &EntityKey::system());
    let mut m = Mapper::new(layout(&keys));
    let at = |m: &mut Mapper, s: i64, v: Option<f64>| {
        m.second(Timestamp::from_secs(s), &[(id, v)], None)
            .session
            .refresh_hz
    };
    assert_eq!(at(&mut m, 1, Some(143.98)), Some(143.98));
    assert_eq!(at(&mut m, 2, None), None, "a STALE sample");
    let mut s = 3;
    for garbage in [0.0, -60.0, 0.5, f64::NAN, f64::INFINITY, 1e5, f64::MAX] {
        assert_eq!(at(&mut m, s, Some(garbage)), None, "{garbage}");
        s += 1;
    }
    assert_eq!(at(&mut m, s, Some(60.0)), Some(60.0));
    // The agent is not listed as missing with only this series.
    let i = m.second(Timestamp::from_secs(s + 1), &[], None);
    assert!(
        !i.unavailable.iter().any(|(src, _)| *src == Source::Agent),
        "{:?}",
        i.unavailable
    );
}

/// Item 411 (G-04, G-05, G-12): an NVIDIA card's clock-event reasons (`gpu.clock.reasons`) are the driver's throttle
/// status: SW Power Cap (0x4) the power limit, SW or HW Thermal Slowdown (0x20, 0x40) the temperature limit, HW Thermal
/// Slowdown alone the hardware's cut for heat; HW Slowdown (0x8) and the power brake (0x80) name no cause Perfy reads.
/// A value that is no mask is no reading. On a model without a prior, the reasons alone give the `power` and `thermal`
/// tags, which an NVIDIA card never had. The edge temperature, the fan and the link reach the signals; a reading of
/// them alone is no reading of the adapter.
#[test]
fn nvidias_clock_event_reasons_are_the_drivers_throttle_status() {
    use crate::label::Tag;
    let g = synth::gpu_entities()[0].clone();
    let keys = vec![
        key("gpu.util", g.clone()),
        key("gpu.clock.reasons", g.clone()),
        key("gpu.temp", g.clone()),
        key("gpu.fan.speed", g.clone()),
        key("gpu.pcie.gen", g.clone()),
        key("gpu.pcie.width", g.clone()),
        key("gpu.pcie.gen.max", g.clone()),
        key("gpu.pcie.width.max", g),
    ];
    let l = layout(&keys);
    let mut inv = l.inventory(&MachineFacts::from_items(&synth::reference_facts()));
    inv.gpus[0].power_cap_w = 0.0;
    inv.gpus[0].hotspot_limit_c = None;
    let second = |reasons: Option<f64>| {
        let mut m = Mapper::new(l.clone());
        let values = [
            Some(0.97),
            reasons,
            Some(71.0),
            Some(1450.0),
            Some(3.0),
            Some(16.0),
            Some(4.0),
            Some(16.0),
        ];
        let samples: Vec<(SeriesId, Option<f64>)> = values
            .iter()
            .enumerate()
            .map(|(i, v)| (SeriesId(i as u32), *v))
            .collect();
        m.second(Timestamp::from_secs(1), &samples, None)
    };
    let status = |reasons: Option<f64>| {
        let i = second(reasons);
        let g = i.gpus[0];
        (g.power_throttle, g.thermal_throttle, g.hw_thermal_slowdown)
    };
    assert_eq!(status(Some(4.0)), (Some(true), Some(false), Some(false)));
    assert_eq!(status(Some(32.0)), (Some(false), Some(true), Some(false)));
    assert_eq!(status(Some(64.0)), (Some(false), Some(true), Some(true)));
    assert_eq!(
        status(Some(f64::from(0x8 | 0x80 | 0x1))),
        (Some(false), Some(false), Some(false))
    );
    for bad in [
        None,
        Some(f64::NAN),
        Some(-1.0),
        Some(1.5),
        Some(8_589_934_592.0),
    ] {
        assert_eq!(status(bad), (None, None, None), "{bad:?}");
    }
    let i = second(Some(4.0));
    let g = i.gpus[0];
    assert_eq!(
        (
            g.edge_c,
            g.fan_rpm,
            g.pcie_gen,
            g.pcie_width,
            g.pcie_gen_max,
            g.pcie_width_max
        ),
        (
            Some(71.0),
            Some(1450.0),
            Some(3.0),
            Some(16.0),
            Some(4.0),
            Some(16.0)
        )
    );
    let tags = |reasons: f64| {
        let input = second(Some(reasons));
        let ctx = crate::score::ScoreContext {
            inv: &inv,
            wan_bps: None,
            workload: None,
            frames: None,
            frames_applicable: false,
            vram: &[],
            render_gpu: inv.dgpu(),
            model_gpu: inv.dgpu(),
        };
        let capped = crate::label::CappedTest::default();
        let ti = crate::tags::TagInputs {
            input: &input,
            ctx: &ctx,
            top: None,
            cpu_all_smoothed: None,
            capped: &capped,
            vram: &[],
            gpu_on: &[0],
            net_on: &[],
        };
        crate::tags::TagState::new().evaluate(&ti).0
    };
    let t = tags(4.0);
    assert!(t.contains(Tag::Power) && !t.contains(Tag::Thermal), "{t}");
    assert!(
        t.contains(Tag::PcieSlow),
        "generation 3 of 4 while busy: {t}"
    );
    let t = tags(64.0);
    assert!(
        t.contains(Tag::Thermal) && t.contains(Tag::GpuHwThermal),
        "{t}"
    );
    // The cooling and link readings alone are no reading of the adapter.
    let mut m = Mapper::new(l.clone());
    let i = m.second(
        Timestamp::from_secs(1),
        &[
            (SeriesId(1), Some(4.0)),
            (SeriesId(2), Some(71.0)),
            (SeriesId(6), Some(4.0)),
        ],
        None,
    );
    assert!(i.gpus.is_empty(), "{:?}", i.gpus);
}

/// The agent's entry of Explain's missing sources in `i`.
fn agent_entry(i: &SecondInput) -> Option<(Source, Missing)> {
    i.unavailable
        .iter()
        .copied()
        .find(|(s, _)| *s == Source::Agent)
}

/// Item 567 (BC-3470): the agent's session series have no sample from second 11 to 400 and one again from 401. Explain
/// asked after the return binds them (their stored span meets the range), and the agent counted present at every
/// second of the gap, while the same second explained during the gap named it. A second more than 300 s after its last
/// sample names it.
#[test]
fn a_source_back_after_a_gap_is_named_for_a_second_inside_the_gap() {
    let keys = vec![key("session.display.refresh", EntityKey::system())];
    let mut m = Mapper::new(layout(&keys));
    let reading = [(SeriesId(0), Some(60.0), SampleFlags::NONE)];
    seconds(&mut m, 1, 10, &reading);
    let in_gap = agent_entry(&seconds(&mut m, 11, 400, &[]));
    let back = agent_entry(&seconds(&mut m, 401, 401, &reading));
    assert_eq!(
        (in_gap, back),
        (
            Some((
                Source::Agent,
                Missing::Unavailable(ReasonCode::NoAgentInSession)
            )),
            None
        )
    );
}

/// Item 567 (BC-3470): ADLX refused from second 11 on while the agent reads, then allowed again: its series, bound for
/// the range, counted AMD's GPU library present over the gap. At a second more than 300 s after its last sample the
/// library is named as without series (the stored data does not tell why while the agent reads).
#[test]
fn amd_gpu_library_back_after_a_gap_is_named_for_a_second_inside_the_gap() {
    let keys = vec![
        key("session.display.refresh", EntityKey::system()),
        key_from("gpu.util", gpu(AMD_GPU), "adlx"),
    ];
    let mut m = Mapper::new(layout(&keys));
    seconds(&mut m, 1, 10, &usable(&keys));
    let agent = [(SeriesId(0), Some(60.0), SampleFlags::NONE)];
    let in_gap = adlx_entry(&seconds(&mut m, 11, 400, &agent));
    assert_eq!(in_gap, Some((Source::Adlx, Missing::NotStored)));
}

/// Item 567 (BC-3470): a source whose samples over the window carry only flags has series there: the Ryzen Master SDK's
/// series written SOURCE_ERROR (the broker runs without the SDK, as the collector writes them) name it from its flags,
/// not as a source without series. Guards the rule against counting usable values only.
#[test]
fn a_source_with_only_flagged_samples_in_the_window_has_series() {
    let keys = vec![key_from("cpu.tctl", EntityKey::cpu_package(0), "rmsdk")];
    let mut m = Mapper::new(layout(&keys));
    let i = seconds(
        &mut m,
        1,
        400,
        &[(SeriesId(0), None, SampleFlags::SOURCE_ERROR)],
    );
    assert_eq!(
        named(&i),
        [(
            Source::RyzenMasterSdk,
            Missing::NoReading(SampleFlags::SOURCE_ERROR)
        )]
    );
}

/// The agent's entry for a second 400 whose session series carried `flags` and no value.
fn agent_entry_flagged(flags: SampleFlags) -> Option<(Source, Missing)> {
    let keys = vec![key("session.display.refresh", EntityKey::system())];
    let mut m = Mapper::new(layout(&keys));
    agent_entry(&seconds(&mut m, 1, 400, &[(SeriesId(0), None, flags)]))
}

/// Item 569 (BC-3482): the agent's session series written SOURCE_ERROR only (no agent in the session shown on the
/// computer's own screen, as the collector writes them) give the agent the words of the AMD GPU library's line, which
/// names that cause; they read "was not available or reported errors" beside it.
#[test]
fn an_agent_with_only_error_samples_is_worded_as_not_running() {
    assert_eq!(
        agent_entry_flagged(SampleFlags::SOURCE_ERROR),
        Some((
            Source::Agent,
            Missing::Unavailable(ReasonCode::NoAgentInSession)
        ))
    );
}

/// Item 569 (BC-3482): an agent that ran (stale reports) keeps the flags' words, alone or with the error of its
/// leaving, and so does one whose values were implausible: only SOURCE_ERROR alone says there was no agent.
#[test]
fn an_agent_that_ran_keeps_the_words_of_its_flags() {
    let stale_then_gone = SampleFlags::SOURCE_ERROR.with(SampleFlags::STALE);
    let implausible = SampleFlags::SOURCE_ERROR.with(SampleFlags::IMPLAUSIBLE);
    assert_eq!(
        [
            agent_entry_flagged(SampleFlags::STALE),
            agent_entry_flagged(stale_then_gone),
            agent_entry_flagged(implausible),
        ],
        [
            Some((Source::Agent, Missing::NoReading(SampleFlags::STALE))),
            Some((Source::Agent, Missing::NoReading(stale_then_gone))),
            Some((Source::Agent, Missing::NoReading(implausible))),
        ]
    );
}

/// Item 567 (BC-3470): the window is `[t - 300 s, t]`: a sample at exactly 300 s before the second gives the source
/// series there, one 301 s before does not, and one after the second does not either (a first sample after the
/// explained second, whose series the recompute binds as its span meets the range).
#[test]
fn a_sample_counts_for_presence_from_300_s_before_the_second_up_to_it() {
    let keys = vec![key("session.display.refresh", EntityKey::system())];
    let reading = [(SeriesId(0), Some(60.0), SampleFlags::NONE)];
    let mut m = Mapper::new(layout(&keys));
    seconds(&mut m, 0, 0, &reading);
    let at_300 = agent_entry(&seconds(&mut m, 1, 300, &[]));
    let at_301 = agent_entry(&seconds(&mut m, 301, 301, &[]));
    let mut later = Mapper::new(layout(&keys));
    let before_first = agent_entry(&seconds(&mut later, 1, 1, &[]));
    seconds(&mut later, 2, 2, &reading);
    let absent = Some((
        Source::Agent,
        Missing::Unavailable(ReasonCode::NoAgentInSession),
    ));
    assert_eq!((at_300, at_301, before_first), (None, absent, absent));
}

/// Item 567: PresentMon keeps its store-wide rule. Its provider writes nothing while its capture has no frame target,
/// so its series bound for the range with no sample over the window still count, and PresentMon is not named.
#[test]
fn presentmon_without_a_sample_in_the_window_is_not_named() {
    let keys = vec![
        key("frame.fps", EntityKey::system()),
        key("cpu.queue.ready", EntityKey::system()),
    ];
    let mut m = Mapper::new(layout(&keys));
    seconds(
        &mut m,
        1,
        1,
        &[(SeriesId(0), Some(144.0), SampleFlags::NONE)],
    );
    let i = seconds(
        &mut m,
        2,
        1000,
        &[(SeriesId(1), Some(1.0), SampleFlags::NONE)],
    );
    assert_eq!(
        i.unavailable
            .into_iter()
            .find(|(s, _)| *s == Source::PresentMon),
        None
    );
}

/// Item 567 (BC-3470, with item 528's BC-3421): a source whose samples over the window could not be read may have had
/// one there, so it is not named as without series. The agent's last value is 399 s before the second, and its stored
/// samples of second 200 do not decode.
#[test]
fn a_source_whose_samples_in_the_window_were_not_read_is_not_named_as_without_series() {
    let keys = vec![key("session.display.refresh", EntityKey::system())];
    let mut m = Mapper::new(layout(&keys));
    seconds(
        &mut m,
        1,
        1,
        &[(SeriesId(0), Some(60.0), SampleFlags::NONE)],
    );
    m.note_unread(Timestamp::from_secs(200), &[SeriesId(0)]);
    assert_eq!(agent_entry(&seconds(&mut m, 2, 400, &[])), None);
}

/// Item 567 (BC-3470): a slower group's period without a sample of a series (stored as an invalid sample without a
/// flag) gives its source no series at the seconds it is in use, while one with a value does.
#[test]
fn a_slow_period_without_a_sample_gives_its_source_no_series() {
    let keys = vec![key("session.display.refresh", EntityKey::system())];
    let agent_at_20 = |sample: (SeriesId, Option<f64>, SampleFlags)| {
        let mut m = Mapper::new(layout(&keys));
        m.slow_flagged(Timestamp::from_secs(0), 10 * SECOND_US, &[sample]);
        agent_entry(&seconds(&mut m, 10, 20, &[]))
    };
    assert_eq!(
        (
            agent_at_20((SeriesId(0), None, SampleFlags::NONE)),
            agent_at_20((SeriesId(0), Some(60.0), SampleFlags::NONE))
        ),
        (
            Some((
                Source::Agent,
                Missing::Unavailable(ReasonCode::NoAgentInSession)
            )),
            None
        )
    );
}
