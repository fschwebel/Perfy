//! The checks of item 411 (G-04, G-05, G-12) and its follow-ups in the workload items (BC-3135, BC-3136, BC-3138):
//! each test states the behaviour and the cases it must not change. There is no NVIDIA card or Intel processor on the
//! development PC, so the NVIDIA and Intel inputs are synthetic: label rollups as the classifier stores them.

// Test fixtures use small constants, far from overflow.
#![allow(
    clippy::arithmetic_side_effects,
    clippy::indexing_slicing,
    clippy::unwrap_used
)]

use super::super::*;

/// 2026-10-04T12:00:00Z.
const NOW: i64 = 1_791_115_200;
const DAY: i64 = 86_400;
const AMD_CARD: &str = "1002:7550";
const NVIDIA_CARD: &str = "10DE:2684";

fn at(days_ago: i64) -> Timestamp {
    Timestamp::from_secs(NOW - days_ago * DAY)
}

/// A day of `w` with 3600 s, all of them LIMITED, the card `card` ON in `busy` of them, and `tags`.
fn gpu_day(w: Workload, n: i64, card: &str, busy: u64, tags: &[(Tag, u64)]) -> DayAggregate {
    DayAggregate {
        workload: w,
        day: Date::of(at(n)),
        seconds: 3600,
        confidence_sum: 0.85 * 3600.0,
        confidence_n: 3600,
        states: vec![(State::Limited, 3600)],
        dominant: Vec::new(),
        on: vec![(ResourceRef::new(ResourceKind::Gpu, card), busy)],
        tags: tags.to_vec(),
        overlaps: None,
    }
}

fn telemetry(days: Vec<DayAggregate>) -> WorkloadTelemetry {
    WorkloadTelemetry {
        days,
        versions: vec![19],
        gpu_power_limit_read: Some(true),
        ..WorkloadTelemetry::empty(at(7), at(0))
    }
}

fn inventory(items: &[(&str, &str)]) -> Snapshot {
    Snapshot::new(
        at(0),
        items
            .iter()
            .map(|(k, v)| perfy_model::inventory::Item::new(k, v).unwrap())
            .collect(),
    )
    .unwrap()
}

fn card_inventory(device: &str) -> Snapshot {
    inventory(&[
        ("gpu.count", "1"),
        ("gpu.0.device", device),
        ("gpu.0.kind", "discrete"),
        ("gpu.0.vram", "16 GiB"),
    ])
}

/// The advice of `t`, whose every text a user reads follows the writing rules (advisor.md §12.7).
fn run_with(
    t: &WorkloadTelemetry,
    inv: Option<&Snapshot>,
    day0: Option<&Advice>,
    limits: Option<&super::super::super::inputs::PowerLimitSummary>,
) -> WorkloadAdvice {
    let a = evaluate(&WorkloadInputs {
        now: at(0),
        telemetry: t,
        day0,
        inventory: inv,
        facts: &PlatformFacts::builtin(),
        history: None,
        power_limits: limits,
    });
    assert_eq!(a.wording_problems(), Vec::<String>::new());
    a
}

fn run(t: &WorkloadTelemetry, inv: Option<&Snapshot>) -> WorkloadAdvice {
    run_with(t, inv, None, None)
}

/// The item of `rule`, in a workload's section or among the cross-workload items.
fn find(a: &WorkloadAdvice, rule: RuleKey) -> Option<&TelemetryItem> {
    a.sections
        .iter()
        .flat_map(|s| s.items.iter())
        .chain(a.cross.iter())
        .find(|i| i.rule == rule)
}

/// `n` gaming days on `card`, busy 3000 s a day, with `tags` each day.
fn gaming(n: i64, card: &str, tags: &[(Tag, u64)]) -> WorkloadTelemetry {
    telemetry(
        (0..n)
            .map(|d| gpu_day(Workload::Game, d, card, 3000, tags))
            .collect(),
    )
}

// --- G-05: the graphics card's cooling ---------------------------------------------------------------------------

/// G-05 (S25): a card at its temperature limit is designed behaviour: information with the vendor's statement, no
/// step. AMD states that a 110 °C junction temperature is within specification, so no text calls it a fault.
#[test]
fn a_card_at_its_temperature_limit_is_information_with_the_vendors_statement() {
    let inv = card_inventory(AMD_CARD);
    let a = run(&gaming(4, AMD_CARD, &[(Tag::Thermal, 1500)]), Some(&inv));
    let i = find(&a, RuleKey::CrossGpuCooling).expect("X.gpucooling");
    assert_eq!(i.phase, Phase::Ok);
    assert!(i.actions.is_empty() && i.purchase.is_none(), "{i:?}");
    assert_eq!(i.title(), "Graphics card at its temperature limit");
    assert!(
        i.summary.starts_with(
            "The graphics card ran at its temperature limit in 50 % of the 3.3 h it was busy (by workload: gaming \
             100 %): at the limit it runs at the clock its cooling allows, which is how it is designed to work."
        ),
        "{}",
        i.summary
    );
    assert!(
        i.notes
            .iter()
            .any(|n| n
                .starts_with("AMD states that a junction (hotspot) temperature of up to 110 °C")),
        "{:?}",
        i.notes
    );
    let all = format!("{} {}", i.summary, i.notes.join(" "));
    assert!(
        !all.contains("fault ") || all.contains("not faulty"),
        "{all}"
    );
    // NVIDIA: the driver's statement instead.
    let inv = card_inventory(NVIDIA_CARD);
    let a = run(&gaming(4, NVIDIA_CARD, &[(Tag::Thermal, 1500)]), Some(&inv));
    let i = find(&a, RuleKey::CrossGpuCooling).expect("X.gpucooling");
    assert!(
        i.notes
            .iter()
            .any(|n| n.starts_with("NVIDIA's driver lowers the clock")),
        "{:?}",
        i.notes
    );
    assert!(i.notes.iter().all(|n| !n.contains("AMD")), "{:?}", i.notes);
}

/// G-05: a fan reading 0 while the card was at its temperature limit is a fault: advice with a card maker's steps
/// (ASUS FAQ 1056058: check that the fans turn, a 0 dB mode, then the maker's service; dust; airflow; default clocks).
/// One day is an early signal, without steps counted as advice.
#[test]
fn a_stopped_fan_at_the_limit_is_advice_with_a_card_makers_steps() {
    let inv = card_inventory(AMD_CARD);
    let tags = [(Tag::Thermal, 600), (Tag::GpuFanStopped, 120)];
    let a = run(&gaming(3, AMD_CARD, &tags), Some(&inv));
    let i = find(&a, RuleKey::CrossGpuCooling).expect("X.gpucooling");
    assert_eq!(i.phase, Phase::Advised);
    assert_eq!(
        i.title(),
        "Graphics card fan stopped at its temperature limit"
    );
    assert!(
        i.summary.starts_with(
            "For 6 min in all the card's fan reading was 0, a stopped fan, while the card was at its temperature limit"
        ),
        "{}",
        i.summary
    );
    assert!(
        i.actions
            .first()
            .is_some_and(|s| s.contains("fan stop mode (0 dB or Zero RPM")),
        "{:?}",
        i.actions
    );
    assert_eq!(i.actions.len(), 4, "{:?}", i.actions);
    assert!(
        i.summary.ends_with(
            "Confidence high: the graphics card reported it for 30 s or more on 3 days."
        )
    );
    // One day: an early signal.
    let a = run(
        &gaming(
            1,
            AMD_CARD,
            &[(Tag::Thermal, 600), (Tag::GpuFanStopped, 120)],
        ),
        Some(&inv),
    );
    let i = find(&a, RuleKey::CrossGpuCooling).expect("X.gpucooling");
    assert_eq!(i.phase, Phase::EarlySignal);
    // Below the fault's 60 s, the temperature-limit time alone (17 % of the busy time) gives nothing.
    let a = run(
        &gaming(
            1,
            AMD_CARD,
            &[(Tag::Thermal, 500), (Tag::GpuFanStopped, 50)],
        ),
        Some(&inv),
    );
    assert!(find(&a, RuleKey::CrossGpuCooling).is_none());
}

/// G-05: NVIDIA's HW Thermal Slowdown (the hardware cut the clocks by half or more for heat) is a fault: advice without
/// the fan step when no fan reading was 0.
#[test]
fn a_hw_thermal_slowdown_is_advice_without_the_fan_step() {
    let inv = card_inventory(NVIDIA_CARD);
    let tags = [(Tag::Thermal, 900), (Tag::GpuHwThermal, 90)];
    let a = run(&gaming(2, NVIDIA_CARD, &tags), Some(&inv));
    let i = find(&a, RuleKey::CrossGpuCooling).expect("X.gpucooling");
    assert_eq!(i.phase, Phase::Advised);
    assert_eq!(i.title(), "Graphics card slowed by overheating");
    assert!(
        i.summary
            .contains("the hardware cut the clock by half or more because the card was too hot"),
        "{}",
        i.summary
    );
    assert!(
        i.actions.iter().all(|s| !s.contains("fan stop")),
        "{:?}",
        i.actions
    );
    assert!(
        i.actions
            .iter()
            .any(|s| s.starts_with("Clean the dust from the graphics card's fans")),
        "{:?}",
        i.actions
    );
    assert!(
        i.evidence
            .iter()
            .any(|e| e.value == "HW Thermal Slowdown 3 min"),
        "{:?}",
        i.evidence
    );
}

/// G-05: the hotspot's distance to the edge temperature is stated, never judged: no vendor document gives a limit.
#[test]
fn the_hotspot_gap_is_stated_and_not_judged() {
    let inv = card_inventory(AMD_CARD);
    let tags = [(Tag::Thermal, 1500), (Tag::GpuHotGap, 1200)];
    let a = run(&gaming(4, AMD_CARD, &tags), Some(&inv));
    let i = find(&a, RuleKey::CrossGpuCooling).expect("X.gpucooling");
    assert_eq!(i.phase, Phase::Ok, "information");
    assert!(i.actions.is_empty());
    assert!(
        i.notes.iter().any(|n| n
            == "In 1.3 h of the time at the limit, the hotspot was 30 °C or more above the edge temperature. No \
                graphics card maker gives a limit for this difference, so Perfy does not judge it."),
        "{:?}",
        i.notes
    );
}

/// G-05: on a laptop the steps are the laptop's own cooling's (no card fan, no case).
#[test]
fn on_a_laptop_the_cooling_steps_are_the_laptops() {
    let inv = inventory(&[
        ("gpu.count", "1"),
        ("gpu.0.device", NVIDIA_CARD),
        ("gpu.0.kind", "discrete"),
        ("system.lid", "yes"),
    ]);
    let tags = [(Tag::Thermal, 900), (Tag::GpuHwThermal, 90)];
    let a = run(&gaming(2, NVIDIA_CARD, &tags), Some(&inv));
    let i = find(&a, RuleKey::CrossGpuCooling).expect("X.gpucooling");
    assert!(
        i.actions
            .iter()
            .all(|s| !s.contains("case") && !s.contains("overclocked")),
        "{:?}",
        i.actions
    );
    assert!(
        i.actions
            .iter()
            .any(|s| s.starts_with("Clean dust from the air vents")),
        "{:?}",
        i.actions
    );
}

/// G-05, AGENTS.md §15: no busy time, tag seconds beyond the day, a NaN confidence and an empty or garbage card give
/// valid texts and no panic; below the share there is no item.
#[test]
fn gpu_cooling_absurd_inputs_give_valid_texts() {
    assert!(
        find(
            &run(&gaming(4, AMD_CARD, &[(Tag::Thermal, 300)]), None),
            RuleKey::CrossGpuCooling
        )
        .is_none()
    );
    let mut huge = gaming(
        3,
        "zz",
        &[
            (Tag::Thermal, u64::MAX / 4),
            (Tag::GpuFanStopped, u64::MAX / 4),
        ],
    );
    for d in &mut huge.days {
        d.confidence_sum = f64::NAN;
        d.on.clear();
    }
    for t in [huge, gaming(3, "", &[(Tag::GpuHwThermal, 90)])] {
        for inv in [None, Some(card_inventory("garbage"))] {
            let a = run(&t, inv.as_ref());
            if let Some(i) = find(&a, RuleKey::CrossGpuCooling) {
                assert!(i.share <= 1.0, "{i:?}");
            }
        }
    }
}

// --- G-12: the PCIe link under load -------------------------------------------------------------------------------

/// G-12: the link below what the card and the system allow while the card was busy is advice with a board maker's
/// steps (ASUS FAQ 1055579: the BIOS link speed setting, lane sharing in the board's manual, seating the card); a
/// riser is a note only.
#[test]
fn a_link_below_its_capability_under_load_is_advice_with_a_board_makers_steps() {
    let inv = card_inventory(NVIDIA_CARD);
    let a = run(
        &gaming(3, NVIDIA_CARD, &[(Tag::PcieSlow, 2700)]),
        Some(&inv),
    );
    let i = find(&a, RuleKey::CrossPcie).expect("X.pcie");
    assert_eq!(i.phase, Phase::Advised);
    assert!(
        i.summary.starts_with(
            "In 90 % of the 2.5 h the graphics card was busy (by workload: gaming 100 %), its PCIe link ran below the \
             generation or the number of lanes that the card and the system allow"
        ),
        "{}",
        i.summary
    );
    assert_eq!(i.actions.len(), 3, "{:?}", i.actions);
    assert!(i.actions[0].starts_with("In the BIOS, check the PCIe link speed setting"));
    assert!(
        i.notes.iter().any(|n| n.starts_with("A riser cable")),
        "{:?}",
        i.notes
    );
    assert!(i.ceiling.is_none(), "no figure");
    // One day: an early signal; below the share: nothing.
    let a = run(
        &gaming(1, NVIDIA_CARD, &[(Tag::PcieSlow, 2700)]),
        Some(&inv),
    );
    assert_eq!(
        find(&a, RuleKey::CrossPcie).map(|i| i.phase),
        Some(Phase::EarlySignal)
    );
    let a = run(&gaming(3, NVIDIA_CARD, &[(Tag::PcieSlow, 500)]), Some(&inv));
    assert!(find(&a, RuleKey::CrossPcie).is_none());
}

/// G-12: a laptop's graphics chip has no slot or card to check: information without steps.
#[test]
fn a_laptops_slow_link_is_information() {
    let inv = inventory(&[
        ("gpu.count", "1"),
        ("gpu.0.device", NVIDIA_CARD),
        ("gpu.0.kind", "discrete"),
        ("system.lid", "yes"),
    ]);
    let a = run(
        &gaming(3, NVIDIA_CARD, &[(Tag::PcieSlow, 2700)]),
        Some(&inv),
    );
    let i = find(&a, RuleKey::CrossPcie).expect("X.pcie");
    assert_eq!(i.phase, Phase::Ok);
    assert!(i.actions.is_empty(), "{:?}", i.actions);
}

// --- G-04: NVIDIA's power limit, and X.cooling without the processor's temperature -------------------------------

/// G-04: on an NVIDIA card the GPU tags come from the driver's clock-event reasons (SW Power Cap; SW or HW Thermal
/// Slowdown), so GAME.gpupower speaks of the card's temperature (NVML reads no hotspot) and names no AMD setting.
#[test]
fn game_gpupower_on_an_nvidia_card_names_its_temperature_not_a_hotspot() {
    let inv = card_inventory(NVIDIA_CARD);
    let mut t = gaming(4, NVIDIA_CARD, &[(Tag::Power, 1500)]);
    for d in &mut t.days {
        d.dominant
            .push((ResourceRef::new(ResourceKind::Gpu, NVIDIA_CARD), 2500));
    }
    let a = run(&t, Some(&inv));
    let i = find(&a, RuleKey::GameGpuPower).expect("GAME.gpupower");
    assert!(
        i.summary
            .contains("while its temperature was at its limit in less than 10 %"),
        "{}",
        i.summary
    );
    assert!(!i.summary.contains("hotspot"), "{}", i.summary);
    assert!(
        i.notes
            .iter()
            .any(|n| n.contains("its vendor's tuning software")),
        "{:?}",
        i.notes
    );
    // The driver's reasons are its own reading: no Medium cap for a model's typical limit.
    assert!(
        i.notes.iter().all(|n| !n.contains("typical limit")),
        "{:?}",
        i.notes
    );
    // AMD keeps its hotspot wording.
    let inv = card_inventory(AMD_CARD);
    let mut t = gaming(4, AMD_CARD, &[(Tag::Power, 1500)]);
    for d in &mut t.days {
        d.dominant
            .push((ResourceRef::new(ResourceKind::Gpu, AMD_CARD), 2500));
    }
    let a = run(&t, Some(&inv));
    let i = find(&a, RuleKey::GameGpuPower).expect("GAME.gpupower");
    assert!(
        i.summary
            .contains("while its hotspot temperature was at its limit"),
        "{}",
        i.summary
    );
}

/// Builds of `n` days with all cores ON 3000 s a day and `tags`.
fn builds(n: i64, tags: &[(Tag, u64)]) -> WorkloadTelemetry {
    let days = (0..n)
        .map(|d| DayAggregate {
            workload: Workload::Build,
            day: Date::of(at(d)),
            seconds: 3600,
            confidence_sum: 0.85 * 3600.0,
            confidence_n: 3600,
            states: vec![(State::Limited, 3600)],
            dominant: vec![(ResourceRef::new(ResourceKind::CpuAll, ""), 3000)],
            on: vec![(ResourceRef::new(ResourceKind::CpuAll, ""), 3000)],
            tags: tags.to_vec(),
            overlaps: None,
        })
        .collect();
    let mut t = telemetry(days);
    t.cpu_temperature_read = Some(false);
    t
}

fn intel() -> Snapshot {
    inventory(&[
        ("cpu.vendor", "GenuineIntel"),
        ("cpu.name", "13th Gen Intel(R) Core(TM) i9-13900K"),
    ])
}

/// G-04: on a PC that does not read the processor's temperature (most Intel PCs, without PawnIO), X.cooling stayed
/// silent while the all-core clock fell, which reads as "no problem". It is now insufficient evidence: it states the
/// loss that no power limit explains and names the reading it misses; no step, no purchase. Before, no item.
#[test]
fn x_cooling_without_the_processors_temperature_states_the_loss_and_names_the_reading() {
    let a = run(&builds(4, &[(Tag::ClockDeficit, 1500)]), Some(&intel()));
    let i = find(&a, RuleKey::CrossCooling).expect("X.cooling");
    assert_eq!(i.phase, Phase::InsufficientEvidence);
    assert_eq!(i.title(), "All-core clock lost, temperature not read");
    assert!(
        i.actions.is_empty() && i.purchase.is_none() && i.ceiling.is_none(),
        "{i:?}"
    );
    assert!(
        i.summary.starts_with(
            "In at least 50 % of the 3.3 h during which all its cores were busy (by workload: compiling 100 %), the \
             processor ran at least 10 % below the clock of the first seconds of the same runs"
        ),
        "{}",
        i.summary
    );
    assert!(
        i.missing.iter().any(|m| m.contains("through PawnIO")),
        "{:?}",
        i.missing
    );
    assert_eq!(i.confidence, ConfidenceClass::Low);
}

/// G-04: the cases that keep their behaviour: a temperature read (or not checked) gives no such item, and the seconds
/// at a power limit are not counted as an unexplained loss.
#[test]
fn x_cooling_without_a_temperature_keeps_the_other_cases() {
    for read in [Some(true), None] {
        let mut t = builds(4, &[(Tag::ClockDeficit, 1500)]);
        t.cpu_temperature_read = read;
        assert!(
            find(&run(&t, Some(&intel())), RuleKey::CrossCooling).is_none(),
            "{read:?}"
        );
    }
    // The inferred power limit (the plateau rule) covers the loss: X.power's, not this item's.
    let t = builds(
        4,
        &[(Tag::ClockDeficit, 1500), (Tag::ProbablePowerLimit, 1200)],
    );
    let a = run(&t, Some(&intel()));
    assert!(find(&a, RuleKey::CrossCooling).is_none());
    assert!(
        find(&a, RuleKey::CrossPower).is_some(),
        "X.power names the inferred limit"
    );
    // Absurd seconds: a valid text, the share at most 100 %.
    let a = run(&builds(3, &[(Tag::ClockDeficit, u64::MAX / 8)]), None);
    let i = find(&a, RuleKey::CrossCooling).expect("X.cooling");
    assert!(i.share <= 1.0, "{i:?}");
    assert!(
        i.missing.iter().any(|m| m.contains("PawnIO on Intel")),
        "{:?}",
        i.missing
    );
}

// --- BC-3136, BC-3138: X.power and D14 agree on PL1 ----------------------------------------------------------------

/// BC-3136, BC-3138: D14 holds the Core i5-12400's PL1 to its base power (65 W, Intel's recommended PL1 for its line);
/// X.power's ceiling named a higher PL1 "up to Intel's maximum turbo power" (117 W), so following it made D14 advise
/// the default limits again. X.power now names the base power for PL1, with PL1 at 117 W it describes no higher
/// limit, and D14 has nothing to change at the 65 W it describes (follow-the-advice). Before: "up to Intel's maximum
/// turbo power for the Core i5-12400".
#[test]
fn x_power_holds_pl1_to_the_figure_d14_compares_it_with() {
    let inv = inventory(&[("cpu.name", "12th Gen Intel(R) Core(TM) i5-12400")]);
    let limits = |pl1: f64| super::super::super::inputs::PowerLimitSummary {
        from: at(7),
        to: at(0),
        throttle_seconds: 3600,
        pl1_w: Some(pl1),
        pl2_w: Some(117.0),
        tau_s: Some(28.0),
    };
    let mut t = builds(4, &[(Tag::Pl1Limit, 1500)]);
    t.cpu_temperature_read = Some(true);
    let ceiling = |pl1: f64| {
        let l = limits(pl1);
        let a = run_with(&t, Some(&inv), None, Some(&l));
        let i = find(&a, RuleKey::CrossPower).expect("X.power").clone();
        (i.ceiling.unwrap_or_default(), i.notes.join(" "))
    };
    let (below, notes) = ceiling(55.0);
    assert_eq!(
        below,
        "A higher PL1, up to Intel's base power for the Core i5-12400 (65 W), its figure for PL1, would let long \
         all-core work run up to the clock of its first seconds, with more heat and power."
    );
    assert!(
        notes.contains("its base power (65 W) for PL1 and its maximum turbo power (117 W) for PL2"),
        "{notes}"
    );
    let (above, _) = ceiling(117.0);
    assert_eq!(
        above,
        "PL1 is already at or above Intel's base power for the Core i5-12400 (65 W), its figure for PL1: Perfy \
         describes no higher limit."
    );
    let d14 =
        |pl1: f64| super::super::super::cpu_rules::d14(Inv(Some(&inv)), Some(&limits(pl1))).state;
    assert_eq!(
        d14(117.0),
        Day0State::Advised,
        "the PL1 the former ceiling allowed"
    );
    assert_eq!(d14(65.0), Day0State::Ok, "the PL1 X.power describes");
    // A K row whose default PL1 Intel's documents do not give keeps the maximum turbo power (D14 does not judge it).
    let k = inventory(&[("cpu.name", "12th Gen Intel(R) Core(TM) i9-12900K")]);
    let l = limits(125.0);
    let a = run_with(&t, Some(&k), None, Some(&l));
    let c = find(&a, RuleKey::CrossPower)
        .and_then(|i| i.ceiling.clone())
        .unwrap_or_default();
    assert!(
        c.contains("up to Intel's maximum turbo power for the Core i9-12900K"),
        "{c}"
    );
}

// --- BC-3135: chains name the step the other item shows -----------------------------------------------------------

fn day0(items: Vec<super::super::super::Item>) -> Advice {
    Advice::new(Date::of(at(0)), None, items)
}

fn shown(
    rule: RuleId,
    state: Day0State,
    actions: &[&str],
    after: &[RuleId],
) -> super::super::super::Item {
    let mut i = super::super::super::Item::new(rule, Check::DayZero, state, "fixture");
    i.actions = actions.iter().map(|a| (*a).to_owned()).collect();
    i.after = after.to_vec();
    i
}

/// D2's steps and D4's, as rules.rs words them (`rules::d2_step` and `rules::d4_frees_memory` read them; their tests in
/// rules_tests.rs build the real items).
const D2_PROFILE: &str = "Enable the EXPO profile in the BIOS. The first boot may train memory for several minutes: do not power off.";
const D2_SPEED: &str = "Set the memory speed to 3600 MT/s in the BIOS, the CPU's official speed with four modules. \
     The first boot may train memory for several minutes: do not power off.";
const D2_WATCH: &str = "The stability watch logged System-log errors after the last memory change: set the memory \
     speed by hand in the BIOS below the speed that logged them, with the timings and voltage on Auto, or keep JEDEC \
     (profile disabled). The first boot may train memory for several minutes: do not power off.";
const D4_SIZE: &str =
    "Give the page file on C: a custom size: initial at least 8 GiB, maximum at least 16 GiB.";
const D4_WSL: &str = "If you use WSL2: without a %USERPROFILE%\\.wslconfig file, WSL2 may take up to half of the RAM. \
     To cap it, create that file with a [wsl2] section and a memory= line, then run wsl --shutdown.";

/// Six days of memory shortage in AI use (X.memory advised, its RAM purchase due).
fn memory_short() -> WorkloadTelemetry {
    let days = (0..6)
        .map(|d| DayAggregate {
            workload: Workload::Ai,
            day: Date::of(at(d)),
            seconds: 3600,
            confidence_sum: 0.85 * 3600.0,
            confidence_n: 3600,
            states: vec![(State::Limited, 3600)],
            dominant: Vec::new(),
            on: vec![(ResourceRef::new(ResourceKind::Mem, ""), 900)],
            tags: Vec::new(),
            overlaps: None,
        })
        .collect();
    let mut t = telemetry(days);
    t.memory_need = Peaks::of(&[(at(1), 40 << 30), (at(2), 36 << 30)]);
    t
}

/// BC-3135: X.memory's step and its RAM purchase waited behind the Commit pressure check by its state, while that check
/// can be advised with only a page file step, which frees no memory. They now wait only for a step that frees memory.
/// Before: the purchase was queued behind "Commit pressure" with the page file step alone.
#[test]
fn x_memory_waits_for_the_commit_check_only_when_it_shows_a_step_that_frees_memory() {
    let inv = inventory(&[
        ("memory.slots", "4"),
        ("memory.count", "2"),
        ("memory.0.type", "DDR5"),
        ("memory.0.size", "16 GiB"),
        ("memory.1.type", "DDR5"),
        ("memory.1.size", "16 GiB"),
    ]);
    let size_only = day0(vec![shown(RuleId::D4, Day0State::Advised, &[D4_SIZE], &[])]);
    let a = run_with(&memory_short(), Some(&inv), Some(&size_only), None);
    let m = find(&a, RuleKey::CrossMemory).expect("X.memory");
    assert!(m.after.is_empty(), "{:?}", m.after);
    assert!(
        m.actions.iter().all(|s| !s.contains("Commit pressure")),
        "{:?}",
        m.actions
    );
    assert_eq!(
        m.purchase.as_ref().map(|p| p.status.clone()),
        Some(PurchaseStatus::AfterFreeFixes)
    );
    let wsl = day0(vec![shown(
        RuleId::D4,
        Day0State::Advised,
        &[D4_SIZE, D4_WSL],
        &[],
    )]);
    let a = run_with(&memory_short(), Some(&inv), Some(&wsl), None);
    let m = find(&a, RuleKey::CrossMemory).expect("X.memory");
    assert_eq!(m.after, ["D4"]);
    assert!(matches!(
        m.purchase.as_ref().map(|p| &p.status),
        Some(PurchaseStatus::Queued { .. })
    ));
}

/// AI sessions with system memory limiting 40 % of their time (AI.membw) on a kit at 4800 MT/s rated 6000.
fn membw() -> (WorkloadTelemetry, Snapshot) {
    let days: Vec<DayAggregate> = (0..4)
        .map(|d| DayAggregate {
            workload: Workload::Ai,
            day: Date::of(at(d)),
            seconds: 3600,
            confidence_sum: 0.85 * 3600.0,
            confidence_n: 3600,
            states: vec![(State::Limited, 3600)],
            dominant: vec![(ResourceRef::new(ResourceKind::MemBw, ""), 1440)],
            on: vec![(ResourceRef::new(ResourceKind::MemBw, ""), 1440)],
            tags: Vec::new(),
            overlaps: None,
        })
        .collect();
    let sessions = (0..4)
        .map(|d| SessionSummary {
            workload: Workload::Ai,
            start: at(d),
            end: Timestamp::from_secs(NOW - d * DAY + 3600),
            seconds: 3600,
            limiters: Vec::new(),
            peaks: Vec::new(),
            means: Vec::new(),
            top: Vec::new(),
            fps_p50: None,
            fps_p1: None,
            game: None,
            fps_capped: None,
        })
        .collect();
    let mut t = telemetry(days);
    t.sessions = sessions;
    let inv = inventory(&[
        ("memory.0.bank", "P0 CHANNEL A"),
        ("memory.0.configured_speed", "4800 MT/s"),
        ("memory.0.part_number", "CMK32GX5M2B6000Z30"),
        ("memory.1.bank", "P0 CHANNEL B"),
        ("memory.1.configured_speed", "4800 MT/s"),
        ("memory.1.part_number", "CMK32GX5M2B6000Z30"),
        ("memory.count", "2"),
    ]);
    (t, inv)
}

/// BC-3135: AI.membw said "enable the memory profile" whatever Memory profile showed, which can set a speed by hand or,
/// after the stability watch's alert, a lower one; and it named the BIOS update by its state alone. It now names the
/// step Memory profile shows, and the BIOS update when Memory profile waits for it. Before: "Then enable the memory
/// profile ..." in each case.
#[test]
fn ai_membw_names_the_step_memory_profile_shows() {
    let (t, inv) = membw();
    let step = |items: Vec<super::super::super::Item>| {
        let d = day0(items);
        let a = run_with(&t, Some(&inv), Some(&d), None);
        let i = find(&a, RuleKey::AiMemBw).expect("AI.membw").clone();
        let then = i
            .actions
            .iter()
            .find(|s| s.starts_with("Then "))
            .cloned()
            .unwrap_or_default();
        (then, i.ceiling.unwrap_or_default())
    };
    let (then, ceiling) = step(vec![shown(
        RuleId::D2,
        Day0State::Advised,
        &[D2_PROFILE],
        &[],
    )]);
    // #113: no profile named without the processor in the inventory.
    assert_eq!(then, "Then enable the memory profile (see Memory profile).");
    assert!(
        ceiling.starts_with("With the memory profile (memory from 4800 to 6000 MT/s"),
        "{ceiling}"
    );
    let (then, ceiling) = step(vec![shown(
        RuleId::D2,
        Day0State::Advised,
        &[D2_SPEED],
        &[],
    )]);
    assert_eq!(
        then,
        "Then set the memory speed that Memory profile gives (see Memory profile)."
    );
    assert!(
        ceiling.starts_with("With the memory speed of Memory profile"),
        "{ceiling}"
    );
    let (then, ceiling) = step(vec![shown(
        RuleId::D2,
        Day0State::Advised,
        &[D2_WATCH],
        &[],
    )]);
    assert_eq!(
        then,
        "Then follow the step of Memory profile (see Memory profile)."
    );
    assert!(
        !ceiling.starts_with("With the memory"),
        "no gain after the watch's alert: {ceiling}"
    );
    // BIOS update advised, but Memory profile does not wait for it: not named.
    let (then, _) = step(vec![
        shown(RuleId::D1, Day0State::Advised, &["Update the BIOS."], &[]),
        shown(RuleId::D2, Day0State::Advised, &[D2_PROFILE], &[]),
    ]);
    assert!(!then.contains("BIOS"), "{then}");
    let (then, _) = step(vec![
        shown(RuleId::D1, Day0State::Advised, &["Update the BIOS."], &[]),
        shown(RuleId::D2, Day0State::Advised, &[D2_PROFILE], &[RuleId::D1]),
    ]);
    assert!(then.ends_with(", after the BIOS update."), "{then}");
}

/// BC-3135: GAME.cpu1t gave "Restore the X3D configuration ..." whenever X3D configuration was not ok, also while it
/// had no conclusion (no step to restore) and naming four parts it may not show. Now: while it is advised, its steps;
/// without a conclusion, the check of the four parts.
#[test]
fn game_cpu1t_names_what_x3d_configuration_shows() {
    use crate::advice::workload_history::{GameListedSeconds, StoredHistory, X3dPlacement};
    let days: Vec<DayAggregate> = (0..4)
        .map(|d| DayAggregate {
            workload: Workload::Game,
            day: Date::of(at(d)),
            seconds: 3 * 3600,
            confidence_sum: 0.85 * 3.0 * 3600.0,
            confidence_n: 3 * 3600,
            states: vec![(State::Limited, 3 * 3600)],
            dominant: vec![(ResourceRef::new(ResourceKind::Cpu1T, ""), 3600)],
            on: Vec::new(),
            tags: vec![(Tag::X3dMisplaced, 600)],
            overlaps: None,
        })
        .collect();
    let mut t = telemetry(days);
    t.sessions = (0..4)
        .map(|d| SessionSummary {
            workload: Workload::Game,
            start: at(d),
            end: Timestamp::from_secs(NOW - d * DAY + 3 * 3600),
            seconds: 3 * 3600,
            limiters: Vec::new(),
            peaks: Vec::new(),
            means: Vec::new(),
            top: vec![("game.exe".to_owned(), 0.9)],
            fps_p50: None,
            fps_p1: None,
            game: Some("game.exe".to_owned()),
            fps_capped: None,
        })
        .collect();
    let history = StoredHistory {
        vram_peaks: Vec::new(),
        x3d: Some(X3dPlacement {
            other_ccd: "CCD1".to_owned(),
            seconds: 9000,
            parked_seconds: 900,
        }),
        game_listed: Some(vec![GameListedSeconds {
            image: "game.exe".to_owned(),
            listed: 8000,
            not_listed: 0,
        }]),
    };
    let steps = |state: Day0State| {
        let d = day0(vec![shown(
            RuleId::D5,
            state,
            &["Turn Game Mode on (Settings, Gaming, Game Mode)."],
            &[],
        )]);
        let a = evaluate(&WorkloadInputs {
            now: at(0),
            telemetry: &t,
            day0: Some(&d),
            inventory: None,
            facts: &PlatformFacts::builtin(),
            history: Some(&history),
            power_limits: None,
        });
        assert_eq!(a.wording_problems(), Vec::<String>::new());
        find(&a, RuleKey::GameCpu1t)
            .expect("GAME.cpu1t")
            .actions
            .clone()
    };
    assert!(steps(Day0State::Advised).contains(&D5_STEP.to_owned()));
    let unknown = steps(Day0State::InsufficientEvidence);
    assert!(unknown.contains(&D5_CHECK.to_owned()), "{unknown:?}");
    assert!(!unknown.contains(&D5_STEP.to_owned()), "{unknown:?}");
    assert!(
        steps(Day0State::Ok)
            .iter()
            .all(|s| *s != D5_STEP && *s != D5_CHECK),
        "the configuration is in place"
    );
}

/// BC-3135: X.network waited for Network link and pointed to it whatever that check showed; it now does only while the
/// check advises the wired link. Before: `after` held Network link with the check not applicable (a wired PC) or ok.
#[test]
fn x_network_waits_for_network_link_only_while_it_advises_the_wired_link() {
    let mut t = telemetry(
        (0..4)
            .map(|d| gpu_day(Workload::Other, d, AMD_CARD, 0, &[]))
            .collect(),
    );
    let mut tags = Tags::EMPTY;
    tags.insert(Tag::WifiDegraded);
    t.episodes = (0..4)
        .map(|d| EpisodeSummary {
            resource: ResourceRef::new(ResourceKind::Net, "Wi-Fi"),
            start: at(d),
            end: Timestamp::from_secs(NOW - d * DAY + 120),
            sustained: true,
            tags,
            workload: Some(Workload::Other),
            top: Vec::new(),
        })
        .collect();
    let network = |state: Day0State| {
        let d = day0(vec![shown(RuleId::D7, state, &[], &[])]);
        let a = run_with(&t, None, Some(&d), None);
        find(&a, RuleKey::CrossNetwork).expect("X.network").clone()
    };
    let advised = network(Day0State::Advised);
    assert_eq!(advised.after, ["D7"]);
    assert!(
        advised
            .actions
            .iter()
            .any(|s| s.ends_with("(see Network link)."))
    );
    for state in [
        Day0State::Ok,
        Day0State::NotApplicable,
        Day0State::InsufficientEvidence,
    ] {
        let i = network(state);
        assert!(i.after.is_empty(), "{state:?}: {:?}", i.after);
        assert!(
            i.actions.iter().all(|s| !s.contains("Network link")),
            "{state:?}"
        );
        assert!(
            i.actions
                .iter()
                .any(|s| s.starts_with("Then, if the link stays weak"))
        );
    }
}
