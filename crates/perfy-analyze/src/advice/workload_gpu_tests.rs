// Test fixtures use small constants, far from overflow.
#![allow(
    clippy::arithmetic_side_effects,
    clippy::indexing_slicing,
    clippy::unwrap_used
)]

use super::*;
use perfy_model::inventory::Item as InvItem;

/// 2026-10-04T12:00:00Z.
const NOW: i64 = 1_791_115_200;
const DAY: i64 = 86_400;

fn gpu() -> ResourceRef {
    ResourceRef::new(ResourceKind::Gpu, "1002:7550")
}

/// `n` days of `w` of 3600 s each with one session each: the GPU limited 70 % of the seconds, the board power at its
/// limit in `power` of them and the hotspot at its limit in `thermal` of them (shares of the day's seconds).
fn week(w: Workload, n: i64, power: f64, thermal: f64) -> WorkloadTelemetry {
    let mut days = Vec::new();
    let mut sessions = Vec::new();
    for d in 0..n {
        let start = Timestamp::from_secs(NOW - d * DAY);
        days.push(DayAggregate {
            workload: w,
            day: Date::of(start),
            seconds: 3600,
            confidence_sum: 0.85 * 3600.0,
            confidence_n: 3600,
            states: vec![(State::Limited, 3600)],
            dominant: vec![(gpu(), 2520)],
            on: vec![(gpu(), 2520)],
            tags: vec![
                (Tag::Power, (3600.0 * power) as u64),
                (Tag::Thermal, (3600.0 * thermal) as u64),
            ],
            overlaps: None,
        });
        sessions.push(SessionSummary {
            workload: w,
            start,
            end: Timestamp::from_secs(NOW - d * DAY + 3600),
            seconds: 3600,
            limiters: Vec::new(),
            peaks: vec![(gpu(), 0.9)],
            means: Vec::new(),
            top: Vec::new(),
            fps_p50: None,
            fps_p1: None,
            game: None,
            fps_capped: None,
        });
    }
    WorkloadTelemetry {
        days,
        sessions,
        versions: vec![8],
        gpu_power_limit_read: Some(true),
        ..WorkloadTelemetry::empty(
            Timestamp::from_secs(NOW - 7 * DAY),
            Timestamp::from_secs(NOW),
        )
    }
}

/// An inventory whose only GPU is a discrete one with this PCI device id.
fn inventory(device: &str) -> Snapshot {
    let items = [
        ("gpu.count", "1"),
        ("gpu.0.device", device),
        ("gpu.0.kind", "discrete"),
        ("gpu.0.vram", "16188.5 MiB"),
    ]
    .iter()
    .map(|(k, v)| InvItem::new(k, v).unwrap())
    .collect();
    Snapshot::new(Timestamp::from_secs(NOW), items).unwrap()
}

fn run(t: &WorkloadTelemetry, inv: Option<&Snapshot>) -> WorkloadAdvice {
    evaluate(&WorkloadInputs {
        now: Timestamp::from_secs(NOW),
        telemetry: t,
        day0: None,
        inventory: inv,
        facts: &PlatformFacts::builtin(),
        history: None,
        power_limits: None,
    })
}

/// The items of `rule` in every section.
fn items(a: &WorkloadAdvice, rule: RuleKey) -> Vec<&TelemetryItem> {
    a.sections
        .iter()
        .flat_map(|s| s.items.iter())
        .filter(|i| i.rule == rule)
        .collect()
}

#[test]
fn a_game_week_at_the_power_limit_gives_one_information_item() {
    let inv = inventory("1002:7550");
    let a = run(&week(Workload::Game, 4, 0.34, 0.0), Some(&inv));
    let found = items(&a, RuleKey::GameGpuPower);
    let [item] = found.as_slice() else {
        panic!("one item: {found:?}");
    };
    assert_eq!(item.phase, Phase::Ok);
    assert!(item.actions.is_empty() && item.purchase.is_none());
    assert_eq!(item.cost(), None);
    assert_eq!(item.confidence, ConfidenceClass::High);
    assert!(
        item.summary.starts_with(
            "The graphics card held its board power at its limit in 34 % of 4.0 h of gaming over 4 days"
        ),
        "{}",
        item.summary
    );
    assert!(
        item.summary
            .ends_with(words::certainty(true, false, ConfidenceClass::High))
    );
    assert!(item.notes.iter().any(|n| n.contains("AMD Software")));
    assert!(items(&a, RuleKey::VrGpuPower).is_empty());
}

/// VR items stay at Medium at most, as every VR item (the property test of `tests/workload_advice.rs`). The power
/// limit is the driver's reading or the card model's prior, not an inference, so the summary does not say "inferred
/// from other readings" (N4-ANL-06); with clear readings it says the cap, not unclear readings, made it Medium (T5-22).
#[test]
fn a_vr_week_at_the_power_limit_gives_the_vr_item_at_medium_at_most() {
    let inv = inventory("1002:7550");
    let a = run(&week(Workload::Vr, 3, 0.5, 0.01), Some(&inv));
    let found = items(&a, RuleKey::VrGpuPower);
    let [item] = found.as_slice() else {
        panic!("one item: {found:?}");
    };
    assert_eq!(item.phase, Phase::Ok);
    assert_eq!(item.confidence, ConfidenceClass::Medium);
    // Item 387: the sentence names the cap's reason.
    assert!(
        item.summary.ends_with(&words::capped(VR_CAP_REASON)),
        "{}",
        item.summary
    );
    assert!(
        item.ceiling
            .as_deref()
            .is_some_and(|c| c.contains("frames per second in VR"))
    );
}

/// T5-22 (item 387): without the driver's power limit in the window, a game item with clear readings is rated fairly
/// sure at most because Perfy compared with the card model's typical limit, and its certainty sentence says so instead
/// of "items of this kind are rated fairly sure at most".
#[test]
fn a_game_item_on_the_card_models_typical_limit_names_that_reason() {
    let inv = inventory("1002:7550");
    let mut t = week(Workload::Game, 4, 0.34, 0.0);
    t.gpu_power_limit_read = None;
    let a = run(&t, Some(&inv));
    let found = items(&a, RuleKey::GameGpuPower);
    let [item] = found.as_slice() else {
        panic!("one item: {found:?}");
    };
    assert_eq!(item.confidence, ConfidenceClass::Medium);
    assert!(
        item.summary.ends_with(
            "Perfy is fairly sure at most: the power limit it compared with is the card model's typical value, not \
             the graphics driver's reading."
        ),
        "{}",
        item.summary
    );
}

/// DEC-203 (AR-03): below the evidence minimum the item stays information with confidence Low, as every information
/// item does: never an early signal, which weaker evidence would make more prominent.
#[test]
fn below_the_minimum_the_item_stays_information_with_confidence_low() {
    let inv = inventory("1002:7550");
    let a = run(&week(Workload::Game, 2, 0.5, 0.0), Some(&inv));
    let i = items(&a, RuleKey::GameGpuPower);
    let i = i.first().expect("information item");
    assert_eq!(
        (i.phase, i.confidence),
        (Phase::Ok, ConfidenceClass::Low),
        "{i:?}"
    );
    let met = run(&week(Workload::Game, 4, 0.5, 0.0), Some(&inv));
    let m = items(&met, RuleKey::GameGpuPower);
    let m = m.first().expect("information item");
    assert!(i.score < m.score, "{} {}", i.score, m.score);
}

#[test]
fn no_item_below_the_share_or_with_the_hotspot_limit() {
    let inv = inventory("1002:7550");
    let none = |t: WorkloadTelemetry| {
        let a = run(&t, Some(&inv));
        items(&a, RuleKey::GameGpuPower).is_empty() && items(&a, RuleKey::VrGpuPower).is_empty()
    };
    // A power share of 19 %.
    assert!(none(week(Workload::Game, 4, 0.19, 0.0)));
    // The hotspot limit in 10 % of the power seconds or more.
    assert!(none(week(Workload::Game, 4, 0.4, 0.04)));
    assert!(none(week(Workload::Game, 4, 0.4, 0.2)));
    // No GAME or VR section.
    assert!(none(week(Workload::Build, 12, 0.5, 0.0)));
    assert!(none(week(Workload::Ai, 4, 0.5, 0.0)));
    // Just below the hotspot bound, the item is there.
    assert!(!none(week(Workload::Game, 4, 0.4, 0.039)));
}

/// The item is information: not counted, no step asked, ranked after every item with a cost.
#[test]
fn the_item_is_not_counted_and_ranks_last() {
    let inv = inventory("1002:7550");
    let a = run(&week(Workload::Game, 4, 0.4, 0.0), Some(&inv));
    assert_eq!(a.without_step(), Vec::<String>::new());
    let game = a
        .sections
        .iter()
        .find(|s| s.workload == Workload::Game)
        .unwrap();
    let ids: Vec<&str> = game.items.iter().map(|i| i.rule.id()).collect();
    assert_eq!(ids.last(), Some(&"GAME.gpupower"), "{ids:?}");
    assert!(
        ids.contains(&"GAME.gpu"),
        "the GPU-bound item has the steps"
    );
    let counted = game.items.iter().filter(|i| i.phase != Phase::Ok).count();
    assert_eq!(counted, ids.len() - 1);
}

/// The week of [`week`] with its GPU resource named `device` (the card the rollups name).
fn week_on(w: Workload, n: i64, power: f64, thermal: f64, device: &str) -> WorkloadTelemetry {
    let mut t = week(w, n, power, thermal);
    let card = ResourceRef::new(ResourceKind::Gpu, device);
    for d in &mut t.days {
        for (r, _) in d.dominant.iter_mut().chain(d.on.iter_mut()) {
            *r = card.clone();
        }
    }
    for s in &mut t.sessions {
        for (r, _) in &mut s.peaks {
            *r = card.clone();
        }
    }
    t
}

/// The setting is named for the vendor of the card the item is about (BC-3150: the card of the gaming time's GPU
/// seconds, as its device line; the inventory's primary GPU only when the rollups name no card).
#[test]
fn the_setting_is_named_for_the_card_s_vendor() {
    let notes = |device: &str, inv: Option<&Snapshot>| {
        let a = run(&week_on(Workload::Game, 4, 0.4, 0.0, device), inv);
        items(&a, RuleKey::GameGpuPower)
            .first()
            .map(|i| i.notes.join(" "))
            .unwrap()
    };
    assert!(
        notes("1002:7550", Some(&inventory("1002:7550")))
            .contains("AMD Software (Performance, Tuning)")
    );
    // The rollups' card decides, whatever the inventory's primary GPU.
    assert!(notes("1002:7550", Some(&inventory("10DE:2684"))).contains("AMD Software"));
    assert!(notes("1002:7550", None).contains("AMD Software"));
    for (device, inv) in [
        ("10DE:2684", Some(inventory("1002:7550"))),
        ("8086:56A0", Some(inventory("1002:7550"))),
        ("garbage", Some(inventory("1002:7550"))),
        ("", Some(inventory("10DE:2684"))),
        ("", Some(inventory("garbage"))),
        ("", None),
    ] {
        let text = notes(device, inv.as_ref());
        assert!(
            text.contains("its vendor's tuning software"),
            "{device} {text}"
        );
        assert!(!text.contains("AMD"), "{device} {text}");
    }
    // A card the rollups do not name: the primary GPU's vendor.
    assert!(notes("", Some(&inventory("1002:7550"))).contains("AMD Software"));
    assert_eq!(GpuVendor::of_device("1002:7550"), Some(GpuVendor::Amd));
    assert_eq!(GpuVendor::of_device("10de:2684"), Some(GpuVendor::Nvidia));
    assert_eq!(GpuVendor::of_device(" 8086:56A0 "), Some(GpuVendor::Intel));
    for bad in ["", "1002", ":7550", "1002x:7550", "5143:0001", "\u{0}"] {
        assert_eq!(GpuVendor::of_device(bad), None, "{bad:?}");
    }
}

/// The texts give no value to type: `words::problems` passes them without an exception, and still refuses an
/// instruction with a power-limit value (#80, the words.rs review).
#[test]
fn the_texts_name_the_setting_without_a_value() {
    for device in ["1002:7550", "10DE:2684"] {
        let inv = inventory(device);
        for (w, n) in [(Workload::Game, 4), (Workload::Vr, 3)] {
            let a = run(&week(w, n, 0.4, 0.0), Some(&inv));
            assert_eq!(a.wording_problems(), Vec::<String>::new(), "{device} {w:?}");
            assert!(!items(&a, RuleKey::GameGpuPower).is_empty() || w == Workload::Vr);
        }
    }
    for refused in [
        "Raise the power limit slider to +10 %.",
        "Set the power limit to 330 W.",
    ] {
        assert!(
            words::problems(refused)
                .iter()
                .any(|p| p == "setting value power limit"),
            "{refused}"
        );
    }
}

/// AGENTS.md §15: absurd inputs give valid texts and no panic: tag seconds beyond the workload's seconds, a NaN
/// confidence, zero seconds, an inventory without a discrete GPU, a garbage device id.
#[test]
fn absurd_inputs_give_valid_texts() {
    let mut beyond = week(Workload::Game, 4, 3.0, 0.0);
    for d in &mut beyond.days {
        d.confidence_sum = f64::NAN;
    }
    let mut zero = week(Workload::Game, 4, 0.5, 0.0);
    for d in &mut zero.days {
        d.seconds = 0;
    }
    let integrated = {
        let items = [("gpu.0.device", "1002:13C0"), ("gpu.0.kind", "integrated")]
            .iter()
            .map(|(k, v)| InvItem::new(k, v).unwrap())
            .collect();
        Snapshot::new(Timestamp::from_secs(NOW), items).unwrap()
    };
    for t in [beyond, zero] {
        for inv in [
            None,
            Some(integrated.clone()),
            Some(inventory("zz:zz")),
            Some(inventory("1002:7550")),
        ] {
            let a = run(&t, inv.as_ref());
            assert_eq!(a.wording_problems(), Vec::<String>::new());
            for i in items(&a, RuleKey::GameGpuPower) {
                assert!(i.share <= 1.0, "{i:?}");
                assert!(i.summary.contains("100 %"), "{}", i.summary);
            }
        }
    }
}

/// The share of the board power limit is a threshold met at exactly [`GPU_POWER_SHARE`], not above it.
#[test]
fn the_board_power_share_is_met_at_its_threshold() {
    let inv = inventory("1002:7550");
    let at = run(&week(Workload::Game, 4, GPU_POWER_SHARE, 0.0), Some(&inv));
    assert_eq!(items(&at, RuleKey::GameGpuPower).len(), 1);
    let below = run(&week(Workload::Game, 4, 0.19, 0.0), Some(&inv));
    assert!(items(&below, RuleKey::GameGpuPower).is_empty());
}
