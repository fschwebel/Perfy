//! Classifier fixtures F16-F21 of docs/design/cpu-support.md §8.3 (analytics.md §13): the CPU support tags on the
//! i9-13900K and Ryzen 9 7950X layouts of §8.1, and the CS-F01 regression. ScenarioBuilder-style synthetic inputs:
//! the hardware is not on this machine (tester reports confirm them later, cpu-support.md §8.4).

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use common::cpu::*;
use common::traces::{all_core_second, main_thread_second};
use common::*;
use perfy_analyze::advice::cpus::CpuVendor;
use perfy_analyze::explain::explain;
use perfy_analyze::inventory::{CcdInfo, ClassifierConfig, CpuFacts, GroupKind, Inventory};
use perfy_analyze::label::Tag;
use perfy_analyze::pipeline::{TickLabel, classify};
use perfy_analyze::score::ResourceId;
use perfy_analyze::signals::{Missing, SecondInput, Source};
use perfy_analyze::workload::Workload;
use perfy_model::board::intel_msr::throttle;
use perfy_model::status::ReasonCode;
use perfy_model::time::Timestamp;

fn group(kind: GroupKind, class: u8, lps: u32) -> CcdInfo {
    CcdInfo {
        vcache: false,
        kind: Some(kind),
        efficiency_class: Some(class),
        lps,
    }
}

/// The i9-13900K of the §8.1 fixture: P-cores (16 logical processors) and four E-core clusters of 4.
fn i9_13900k() -> Inventory {
    let mut inv = Inventory::reference_machine();
    inv.ccds = vec![group(GroupKind::PCores, 1, 16)];
    inv.ccds
        .extend((0..4).map(|_| group(GroupKind::ECluster, 0, 4)));
    inv.cpu = CpuFacts {
        vendor: Some(CpuVendor::Intel),
        tjmax_c: Some(100.0),
    };
    inv
}

/// The Ryzen 9 7950X: two CCDs with the same L3, no V-Cache.
fn ryzen_7950x() -> Inventory {
    let mut inv = Inventory::reference_machine();
    inv.ccds = vec![group(GroupKind::Ccd, 0, 16), group(GroupKind::Ccd, 0, 16)];
    inv.cpu = CpuFacts {
        vendor: Some(CpuVendor::Amd),
        tjmax_c: Some(95.0),
    };
    inv
}

fn run_on(inputs: &[SecondInput], inv: &Inventory) -> Vec<TickLabel> {
    classify(inputs, inv, &ClassifierConfig::default()).0
}

fn at(labels: &[TickLabel], secs: i64) -> &TickLabel {
    labels
        .iter()
        .find(|l| l.t == Timestamp::from_secs(secs))
        .expect("label at this second")
}

/// The Explain line of `tag` at `secs`.
fn note(inputs: &[SecondInput], inv: &Inventory, secs: i64, tag: Tag) -> String {
    let e = explain(
        inputs,
        inv,
        &ClassifierConfig::default(),
        Timestamp::from_secs(secs),
    )
    .expect("second in range");
    e.tag_notes
        .iter()
        .find(|n| n.starts_with(tag.name()))
        .cloned()
        .unwrap_or_default()
}

// F16 — a game on the E-cores of a hybrid part, in the foreground, for 40 s and more.
#[test]
fn f16_a_game_on_the_e_cores_is_ecore_misplaced() {
    let inputs = f16();
    let inv = i9_13900k();
    let labels = run_on(&inputs, &inv);
    let l = at(&labels, 100);
    assert_eq!(l.workload, Some(Workload::Game));
    assert!(l.tags.contains(Tag::EcoreMisplaced), "{}", l.tags);
    assert!(!l.tags.contains(Tag::X3dMisplaced) && !l.tags.contains(Tag::CcdSplitGame));
    let n = note(&inputs, &inv, 100, Tag::EcoreMisplaced);
    assert!(
        n.contains("E-cores busy 0.65 >= 2 x P-cores 0.15") && n.contains("(inferred)"),
        "{n}"
    );
    // Without the group facts (a snapshot before them) the tag never fires.
    let mut old = inv.clone();
    for c in &mut old.ccds {
        c.efficiency_class = None;
    }
    assert!(
        run_on(&inputs, &old)
            .iter()
            .all(|l| !l.tags.contains(Tag::EcoreMisplaced))
    );
}

// F17 — the same game behind Perfy's own window (GAME-FOCUS): Windows lowers the game's priority on purpose.
#[test]
fn f17_the_same_game_behind_perfys_window_gives_nothing() {
    let inputs = f17();
    let labels = run_on(&inputs, &i9_13900k());
    let l = at(&labels, 100);
    assert_eq!(
        l.workload,
        Some(Workload::Game),
        "GAME-FOCUS keeps the game"
    );
    assert!(labels.iter().all(|l| !l.tags.contains(Tag::EcoreMisplaced)));
}

// F18 — a PL1 plateau from the broker's bits.
#[test]
fn f18_pl1_limiting_from_the_broker_bits_is_pl1_limit() {
    let inputs = f18();
    let inv = i9_13900k();
    let labels = run_on(&inputs, &inv);
    let l = at(&labels, 60);
    assert_eq!(l.dominant, Some(ResourceId::CPU_ALL));
    assert!(l.tags.contains(Tag::Pl1Limit), "{}", l.tags);
    assert!(!l.tags.contains(Tag::ProbablePowerLimit) && !l.tags.contains(Tag::Pl2Limit));
    let n = note(&inputs, &inv, 60, Tag::Pl1Limit);
    assert!(
        n.contains("the processor reported PL1 limiting in 5 of the last 5 samples"),
        "{n}"
    );
}

// F19 — a plateau without the broker: probable_power_limit (inferred); a Thermal Velocity Boost step (3 %) gives
// nothing.
#[test]
fn f19_a_plateau_without_the_broker_is_a_probable_power_limit_and_tvb_is_not() {
    let inv = i9_13900k();
    let inputs = f19();
    let labels = run_on(&inputs, &inv);
    assert!(
        at(&labels, 60).tags.contains(Tag::ProbablePowerLimit),
        "{}",
        at(&labels, 60).tags
    );
    assert!(note(&inputs, &inv, 60, Tag::ProbablePowerLimit).contains("(inferred)"));
    let tvb = f19_tvb();
    assert!(
        run_on(&tvb, &inv)
            .iter()
            .all(|l| !l.tags.contains(Tag::ProbablePowerLimit))
    );
}

/// Regression (CS-F01): an Intel all-core load at 240 W without limit data and with steady clocks gives no power tag;
/// the 200 W prior of the development machine set `probable_power_limit` on every such second.
#[test]
fn cs_f01_an_intel_load_at_240_w_with_steady_clocks_gives_no_power_tag() {
    let labels = run_on(&cs_f01(), &i9_13900k());
    let l = at(&labels, 60);
    assert_eq!(l.dominant, Some(ResourceId::CPU_ALL));
    for tag in [
        Tag::ProbablePowerLimit,
        Tag::PptLimit,
        Tag::Pl1Limit,
        Tag::Pl2Limit,
    ] {
        assert!(
            labels.iter().all(|l| !l.tags.contains(tag)),
            "{}",
            tag.name()
        );
    }
}

// F20 — a game across both CCDs of a 7950X: ccd_split_game, never x3d_misplaced.
#[test]
fn f20_a_game_across_both_ccds_of_a_7950x_is_ccd_split_game() {
    let inputs = f20();
    let inv = ryzen_7950x();
    let labels = run_on(&inputs, &inv);
    let l = at(&labels, 100);
    assert!(l.tags.contains(Tag::CcdSplitGame), "{}", l.tags);
    assert!(labels.iter().all(|l| !l.tags.contains(Tag::X3dMisplaced)));
    let n = note(&inputs, &inv, 100, Tag::CcdSplitGame);
    assert!(n.contains("CCD 0 0.40, CCD 1 0.35"), "{n}");
    // The 9950X3D (a V-Cache CCD) keeps x3d_misplaced and never splits.
    let reference = run_on(&inputs, &Inventory::reference_machine());
    assert!(
        reference
            .iter()
            .all(|l| !l.tags.contains(Tag::CcdSplitGame))
    );
}

// F21 — PROCHOT without the processor's thermal bit, at a light load.
#[test]
fn f21_prochot_without_thermal_throttling_is_prochot() {
    let inputs = f21();
    let labels = run_on(&inputs, &i9_13900k());
    let l = at(&labels, 30);
    assert!(l.tags.contains(Tag::Prochot), "{}", l.tags);
    assert!(!l.tags.contains(Tag::ThermalLimit));
}

/// N3C-F06 (BC-1502, the review's D3 case): a PL1-limited run at 125 W with the clock 16 % below its first 10 s.
/// One second without an MSR sample (stale or contended) set the inferred `probable_power_limit` beside
/// `pl1_limit`; the broker's limits now count for 5 s after their last sample. When its reads stop for good, the
/// plateau rule decides again.
#[test]
fn n3c_f06_one_missing_msr_second_sets_no_probable_power_limit() {
    let inputs = n3c_f06();
    let labels = run_on(&inputs, &i9_13900k());
    for s in [79, 80] {
        let tags = at(&labels, s).tags;
        assert!(
            tags.contains(Tag::Pl1Limit) && !tags.contains(Tag::ProbablePowerLimit),
            "{s} s: {tags}"
        );
    }
    let later = at(&labels, 130).tags;
    assert!(
        later.contains(Tag::ProbablePowerLimit) && !later.contains(Tag::Pl1Limit),
        "without the broker: {later}"
    );
}

/// The SDK case of the same class (BC-1502): one second without the SDK's PPT value during a plateau whose clock
/// fell sets no inferred power limit.
#[test]
fn one_missing_sdk_second_sets_no_probable_power_limit() {
    let inputs = trace(120, |t| {
        let mut i = all_core_second(t, true);
        i.cpu.freq_mhz = Some(if t < 10 { 5400.0 } else { 4700.0 });
        if t == 80 {
            i.cpu.sdk = None;
        }
        i
    });
    let labels = run_on(&inputs, &ryzen_7950x());
    assert!(
        labels
            .iter()
            .all(|l| !l.tags.contains(Tag::ProbablePowerLimit)),
        "{}",
        at(&labels, 80).tags
    );
}

/// N3C-F07 (BC-1503, the review's D4 case): the power bit without the limit reasons, with package power at
/// PL1 = PL2 = 125 W, set `pl1_limit` and `pl2_limit`, both explained as "reported" by the processor. One limit is
/// set now, and its line says it was inferred.
#[test]
fn n3c_f07_an_inferred_pl1_is_worded_as_inferred_and_pl1_equal_to_pl2_sets_one_tag() {
    let inputs = trace(60, |t| {
        let mut i = intel_all_core(t, Some(throttle::POWER), 125.0);
        if let Some(m) = i.cpu.msr.as_mut() {
            m.pl2_w = Some(125.0);
        }
        i
    });
    let inv = i9_13900k();
    let tags = at(&run_on(&inputs, &inv), 30).tags;
    assert!(
        tags.contains(Tag::Pl1Limit) && !tags.contains(Tag::Pl2Limit),
        "{tags}"
    );
    let n = note(&inputs, &inv, 30, Tag::Pl1Limit);
    assert!(
        n.contains(
            "the processor reported a power limit without naming it, with package power within 3 % of PL1 (PL1 \
             and PL2 are the same limit), in 5 of the last 5 samples (inferred) [P]"
        ),
        "{n}"
    );
    // PL2 at 253 W: package power at 250 W is PL2's, inferred as well.
    let pl2 = trace(60, |t| intel_all_core(t, Some(throttle::POWER), 250.0));
    let n = note(&pl2, &inv, 30, Tag::Pl2Limit);
    assert!(
        n.contains("with package power >= 0.97 x PL2, in 5 of the last 5 samples (inferred)"),
        "{n}"
    );
}

/// N3C-F08 (BC-1504, the review's D5 case): the 9950X3D reporting two efficiency classes, with a game on the CCD
/// without V-Cache, gave `x3d_misplaced` and `ecore_misplaced` in the same second. `ecore_misplaced` is for Intel
/// hybrid parts without a V-Cache CCD; an AMD part with two classes gets none either (no "E-cores" on AMD).
#[test]
fn n3c_f08_ecore_misplaced_is_for_intel_hybrids_without_v_cache() {
    let inputs = trace(120, |t| {
        let mut i = main_thread_second(t, true, false);
        i.cpu.ccd_busy = vec![0.15, 0.65];
        i.cpu.ccd_unparked = vec![1.0, 1.0];
        i
    });
    let mut x3d = Inventory::reference_machine();
    for (c, class) in x3d.ccds.iter_mut().zip([1, 0]) {
        c.efficiency_class = Some(class);
    }
    let tags = at(&run_on(&inputs, &x3d), 100).tags;
    assert!(
        tags.contains(Tag::X3dMisplaced) && !tags.contains(Tag::EcoreMisplaced),
        "{tags}"
    );
    let mut zen5c = ryzen_7950x();
    for (c, class) in zen5c.ccds.iter_mut().zip([1, 0]) {
        c.efficiency_class = Some(class);
    }
    assert!(
        run_on(&inputs, &zen5c)
            .iter()
            .all(|l| !l.tags.contains(Tag::EcoreMisplaced))
    );
}

/// N3C-F10 (BC-1504): an Intel machine without the broker misses the broker's IntelMSR reads, not the Ryzen Master
/// SDK; an AMD machine keeps the SDK. The mapper names both limit sources without series (item 116).
#[test]
fn n3c_f10_intel_without_the_broker_misses_the_msr_reads_not_the_sdk() {
    let inputs = trace(20, |t| {
        let mut i = intel_unlimited(t, 5500.0);
        i.unavailable = vec![
            (
                Source::RyzenMasterSdk,
                Missing::Unavailable(ReasonCode::BrokerNotRunning),
            ),
            (
                Source::IntelMsr,
                Missing::Unavailable(ReasonCode::BrokerNotRunning),
            ),
        ];
        i
    });
    let cfg = ClassifierConfig::default();
    let at10 = Timestamp::from_secs(10);
    let e = explain(&inputs, &i9_13900k(), &cfg, at10).expect("second in range");
    assert_eq!(
        e.missing_sources,
        [(
            Source::IntelMsr,
            Missing::Unavailable(ReasonCode::BrokerNotRunning)
        )]
    );
    assert!(
        e.render().contains(
            "missing source: Board sensors (PawnIO), Intel CPU temperatures, throttle reasons and power limits \
             (Perfy's hardware sensors service was not installed, or Perfy was not connected to it; Components says \
             its current state)"
        ),
        "{}",
        e.render()
    );
    let amd = explain(&inputs, &ryzen_7950x(), &cfg, at10).expect("second in range");
    assert_eq!(
        amd.missing_sources,
        [(
            Source::RyzenMasterSdk,
            Missing::Unavailable(ReasonCode::BrokerNotRunning)
        )]
    );
}

/// Item 116 (N3C-F10): wherever the broker service is installed, running or not, the Ryzen Master SDK's series exist
/// on any CPU, and on an Intel CPU give only errors; the IntelMSR reads have no series, as this build does not include
/// them (their module has no pin). An Intel machine misses the IntelMSR reads and never the SDK; an AMD machine misses
/// the SDK, from its samples, and never the IntelMSR reads for having no series.
#[test]
fn with_the_broker_a_cpu_misses_the_limit_source_of_its_vendor() {
    let sdk = (
        Source::RyzenMasterSdk,
        Missing::NoReading(perfy_model::frame::SampleFlags::SOURCE_ERROR),
    );
    let msr = (
        Source::IntelMsr,
        Missing::Unavailable(ReasonCode::BuiltWithoutFeature),
    );
    let inputs = trace(20, |t| {
        let mut i = intel_unlimited(t, 5500.0);
        i.unavailable = vec![sdk, msr];
        i
    });
    let cfg = ClassifierConfig::default();
    let at10 = Timestamp::from_secs(10);
    let intel = explain(&inputs, &i9_13900k(), &cfg, at10).expect("second in range");
    let amd = explain(&inputs, &ryzen_7950x(), &cfg, at10).expect("second in range");
    assert_eq!(
        (intel.missing_sources, amd.missing_sources),
        (vec![msr], vec![sdk])
    );
}

/// F16's rule needs each of its conditions: the E-cores at least .40 busy and twice the P-cores, the P-cores at most
/// .30 busy and at least half unparked, every group read, and the game's frames.
#[test]
fn the_e_core_tag_needs_each_of_its_conditions() {
    let inv = i9_13900k();
    let at_100 = |f: &dyn Fn(&mut SecondInput)| {
        let inputs = trace(120, |t| {
            let mut i = ecore_game(t);
            f(&mut i);
            i
        });
        let l = at(&run_on(&inputs, &inv), 100).clone();
        (l.workload, l.tags.contains(Tag::EcoreMisplaced))
    };
    let game = Some(Workload::Game);
    assert_eq!(at_100(&|_| {}), (game, true));
    let busy = |p: f64, e: f64| move |i: &mut SecondInput| i.cpu.ccd_busy = vec![p, e, e, e, e];
    assert_eq!(
        at_100(&busy(0.25, 0.45)),
        (game, false),
        "E-cores below 2 x P"
    );
    assert_eq!(
        at_100(&busy(0.10, 0.30)),
        (game, false),
        "E-cores below .40"
    );
    assert_eq!(
        at_100(&busy(0.35, 0.80)),
        (game, false),
        "P-cores above .30"
    );
    assert_eq!(
        at_100(&|i| i.cpu.ccd_unparked = vec![1.0; 4]),
        (game, false),
        "a group without its unparked share"
    );
    // A game (Game Mode on) without PresentMon's frames.
    let no_frames = |i: &mut SecondInput| {
        i.frames = None;
        i.session.game_mode = Some(true);
    };
    assert_eq!(at_100(&no_frames), (game, false), "no frames");
}

/// F20's rule: an AMD part with two CCDs or more, each at least .25 busy and the least busy at least half the
/// busiest.
#[test]
fn ccd_split_game_needs_two_balanced_ccds_of_an_amd_part() {
    let split = |inv: &Inventory, busy: &[f64]| {
        let inputs = trace(120, |t| {
            let mut i = main_thread_second(t, true, false);
            i.cpu.ccd_busy = busy.to_vec();
            i
        });
        at(&run_on(&inputs, inv), 100)
            .tags
            .contains(Tag::CcdSplitGame)
    };
    let amd = ryzen_7950x();
    assert!(split(&amd, &[0.40, 0.35]));
    assert!(!split(&amd, &[0.80, 0.30]), "unbalanced");
    let mut one = amd.clone();
    one.ccds.truncate(1);
    assert!(!split(&one, &[0.40]), "one CCD");
    let mut intel = amd.clone();
    intel.cpu.vendor = Some(CpuVendor::Intel);
    assert!(!split(&intel, &[0.40, 0.35]), "not an AMD part");
}
