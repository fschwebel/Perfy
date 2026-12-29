//! D12, D13 and D14 (cpu-support.md §7.2): each rule fires, passes, does not apply and lacks evidence on the inputs
//! that say so; absurd inputs never panic and never make a rule fire without its evidence.

#![allow(clippy::arithmetic_side_effects, clippy::indexing_slicing)]

use super::*;
use crate::advice::inputs::MemorySummary;
use perfy_model::inventory::{Item as InvItem, Snapshot};
use perfy_model::time::Timestamp;

/// 2026-10-04T12:00:00Z.
const NOW: i64 = 1_791_115_200;
const DAY: i64 = 86_400;

fn ts(days_ago: i64) -> Timestamp {
    Timestamp::from_secs(NOW - days_ago * DAY)
}

fn snap(pairs: &[(&str, &str)]) -> Snapshot {
    let items = pairs
        .iter()
        .map(|(k, v)| InvItem::new(k, v).expect("valid item"))
        .collect();
    Snapshot::new(ts(0), items).expect("snapshot")
}

fn with(base: &[(&'static str, &'static str)], extra: &[(&'static str, &'static str)]) -> Snapshot {
    let mut pairs: Vec<(&str, &str)> = base
        .iter()
        .filter(|(k, _)| !extra.iter().any(|(e, _)| e == k))
        .copied()
        .collect();
    pairs.extend(extra.iter().filter(|(_, v)| !v.is_empty()).copied());
    snap(&pairs)
}

fn no_problems(item: &Item) {
    for t in item.user_texts() {
        assert_eq!(
            super::super::words::problems(t),
            Vec::<String>::new(),
            "{t}"
        );
    }
}

/// The summary as `evaluate` gives it: with the certainty sentence of writing rule d (#42) last.
fn full(item: &Item) -> String {
    match item.certainty() {
        Some(c) => format!("{} {c}", item.summary),
        None => item.summary.clone(),
    }
}

// --- D12 --------------------------------------------------------------------------------------------------

/// An 8600G-class APU with 2 GiB reserved, a discrete card and two 16 GiB modules.
const APU_AND_CARD: &[(&str, &str)] = &[
    ("cpu.name", "AMD Ryzen 5 8600G w/ Radeon 760M Graphics"),
    ("gpu.0.kind", "integrated"),
    ("gpu.0.vram", "2 GiB"),
    ("gpu.1.kind", "discrete"),
    ("gpu.1.vram", "16 GiB"),
    ("memory.0.size", "16 GiB"),
    ("memory.1.size", "16 GiB"),
];

fn igpu(active_seconds: u64, mean_3d: f64) -> IgpuUse {
    IgpuUse {
        gpu: "0".to_owned(),
        from: ts(7),
        to: ts(0),
        active_seconds,
        mean_3d,
        mean_video: Some(0.0),
        mean_compute: Some(0.0),
        busy_days: 0,
    }
}

fn ram(bytes: u64) -> Telemetry {
    Telemetry {
        memory: Some(MemorySummary {
            from: ts(7),
            to: ts(0),
            seconds: 7 * DAY as u64,
            ram_bytes: bytes,
            commit_peak_bytes: 0,
            commit_limit_at_peak_bytes: 0,
            peak_days: 0,
            peak_days_not_checked: 0,
            peak_seconds_unreadable: 0,
            peak_holder: None,
            commit_high_seconds: 0,
            commit_high_not_checked: 0,
            stress: None,
            available_min_bytes: None,
            physical_pressure_seconds: 0,
            pagefile_usage_peak: None,
            detail: Default::default(),
        }),
        ..Telemetry::default()
    }
}

#[test]
fn d12_advises_giving_back_an_unused_reservation() {
    let s = snap(APU_AND_CARD);
    let t = ram(31_999_000_000);
    let item = d12(Inv(Some(&s)), &t, &[igpu(6 * 3600, 0.002)]);
    assert_eq!(item.state, State::Advised);
    assert_eq!(
        (item.severity, item.cost, item.confidence),
        (
            Severity::Info,
            Some(super::super::Cost::Free),
            Some(ConfidenceClass::Medium)
        )
    );
    assert_eq!(
        full(&item),
        "The integrated graphics reserve 2.0 GiB of the 32.0 GiB of RAM (Windows can use 29.8 GiB): this memory \
         is set aside at start-up, and the integrated graphics did almost no 3D, video or compute work in 7 days \
         (3D 0.2 %, video 0 %, compute 0 % of 6.0 h of active time). Confidence medium: the reservation is read \
         from the graphics driver and the use is measured, but whether a program or a screen needs the integrated \
         graphics later is not known."
    );
    // Item 383 (T2-34): the option's names on AMD and Intel boards, and the condition on turning them off only.
    assert_eq!(
        item.actions[0],
        "Set the integrated graphics memory option in the BIOS (often called UMA Frame Buffer Size on AMD boards, \
         DVMT Pre-Allocated on Intel boards) to its minimum. If no screen is connected to the board's video \
         outputs, you can turn the integrated graphics off instead."
    );
    // Item 410 (BC-3148): the ceiling says what kind of figure it is.
    assert_eq!(
        item.ceiling.as_deref(),
        Some(
            "Up to 2.0 GiB more RAM for Windows, an upper bound: the size of the reservation, read from the graphics \
             driver."
        )
    );
    no_problems(&item);
}

/// 221c: on a laptop processor the integrated graphics usually draw the built-in screen, also next to a discrete GPU:
/// D12 never advises turning them off there.
#[test]
fn d12_on_a_laptop_never_advises_turning_the_integrated_graphics_off() {
    let s = with(
        APU_AND_CARD,
        &[("cpu.name", "11th Gen Intel(R) Core(TM) i7-1165G7 @ 2.80GHz")],
    );
    let item = d12(
        Inv(Some(&s)),
        &ram(31_999_000_000),
        &[igpu(6 * 3600, 0.002)],
    );
    assert_eq!(item.state, State::Advised);
    assert_eq!(item.actions.len(), 1, "{:?}", item.actions);
    assert!(
        item.actions[0].contains("Do not turn the integrated graphics off"),
        "{}",
        item.actions[0]
    );
    assert!(!item.notes.iter().any(|n| n == IGPU_OFF_FALLBACK));
    no_problems(&item);
}

#[test]
fn d12_says_how_to_get_a_picture_back_when_it_advises_turning_the_graphics_off() {
    let s = snap(APU_AND_CARD);
    let advised = d12(
        Inv(Some(&s)),
        &Telemetry::default(),
        &[igpu(6 * 3600, 0.002)],
    );
    assert!(
        advised.actions[0].contains("turn the integrated graphics off"),
        "{:?}",
        advised.actions
    );
    assert!(
        advised.notes.iter().any(|n| n == IGPU_OFF_FALLBACK),
        "{:?}",
        advised.notes
    );
    let used = d12(
        Inv(Some(&s)),
        &Telemetry::default(),
        &[igpu(6 * 3600, 0.20)],
    );
    assert!(
        !used.notes.iter().any(|n| n == IGPU_OFF_FALLBACK),
        "nothing is advised, so nothing to undo: {:?}",
        used.notes
    );
}

#[test]
fn d12_is_information_when_the_integrated_graphics_are_used_or_alone() {
    let s = snap(APU_AND_CARD);
    let used = d12(
        Inv(Some(&s)),
        &Telemetry::default(),
        &[igpu(6 * 3600, 0.20)],
    );
    assert_eq!(used.state, State::Ok);
    // Item 383 (T2-32): next to a graphics card the text names the use found, not games on the integrated graphics.
    assert_eq!(
        used.summary,
        "The integrated graphics reserve 2.0 GiB of the 32.0 GiB of RAM and are in use: on average 3D 20 %, video \
         0 %, compute 0 % of 6.0 h of active time. Nothing to change."
    );
    let alone = with(APU_AND_CARD, &[("gpu.1.kind", ""), ("gpu.1.vram", "")]);
    let alone = d12(Inv(Some(&alone)), &Telemetry::default(), &[]);
    assert_eq!(
        alone.state,
        State::Ok,
        "the integrated graphics draw the screen"
    );
    assert!(
        alone.summary.starts_with(
            "The integrated graphics use 2.0 GiB of RAM reserved at start-up and borrow more as programs need it"
        ),
        "{}",
        alone.summary
    );
    assert!(alone.actions.is_empty());
    let small = with(APU_AND_CARD, &[("gpu.0.vram", "512 MiB")]);
    let small = d12(
        Inv(Some(&small)),
        &Telemetry::default(),
        &[igpu(6 * 3600, 0.0)],
    );
    assert_eq!(small.state, State::Ok);
    assert!(small.summary.contains("512 MiB"), "{}", small.summary);
    for i in [used, alone, small] {
        no_problems(&i);
    }
}

#[test]
fn d12_does_not_apply_without_integrated_graphics() {
    let s = snap(&[("gpu.0.kind", "discrete"), ("gpu.0.vram", "16 GiB")]);
    let item = d12(Inv(Some(&s)), &Telemetry::default(), &[]);
    assert_eq!(item.state, State::NotApplicable);
    no_problems(&item);
}

#[test]
fn d12_lacks_evidence_without_the_use_or_with_too_little_of_it() {
    let s = snap(APU_AND_CARD);
    let none = d12(Inv(Some(&s)), &Telemetry::default(), &[]);
    assert_eq!(none.state, State::InsufficientEvidence);
    assert!(
        none.missing.iter().any(|m| m.contains("gpu.util.3d")),
        "{:?}",
        none.missing
    );
    let short = d12(Inv(Some(&s)), &Telemetry::default(), &[igpu(1800, 0.0)]);
    assert_eq!(short.state, State::InsufficientEvidence);
    assert!(
        short.missing.iter().any(|m| m.contains("30 min so far")),
        "{:?}",
        short.missing
    );
    let other_gpu = IgpuUse {
        gpu: "1".to_owned(),
        ..igpu(6 * 3600, 0.0)
    };
    let wrong = d12(Inv(Some(&s)), &Telemetry::default(), &[other_gpu]);
    assert_eq!(
        wrong.state,
        State::InsufficientEvidence,
        "another adapter's use"
    );
    let no_kind = snap(&[("gpu.0.vram", "2 GiB")]);
    let no_kind = d12(Inv(Some(&no_kind)), &Telemetry::default(), &[]);
    assert_eq!(no_kind.state, State::InsufficientEvidence);
    assert_eq!(no_kind.missing, ["inventory gpu.0.kind"]);
    let empty = d12(Inv(None), &Telemetry::default(), &[]);
    assert_eq!(empty.state, State::InsufficientEvidence);
    for i in [none, short, wrong, no_kind, empty] {
        no_problems(&i);
    }
}

#[test]
fn d12_takes_no_absurd_use_or_memory_as_evidence() {
    let s = snap(APU_AND_CARD);
    for mean in [f64::NAN, f64::INFINITY, -0.5, 2.0] {
        let item = d12(Inv(Some(&s)), &ram(u64::MAX), &[igpu(u64::MAX, mean)]);
        assert_eq!(item.state, State::InsufficientEvidence, "{mean}");
    }
    let backwards = IgpuUse {
        from: ts(0),
        to: ts(7),
        ..igpu(6 * 3600, 0.0)
    };
    let item = d12(Inv(Some(&s)), &Telemetry::default(), &[backwards]);
    assert_eq!(item.state, State::InsufficientEvidence);
    let item = d12(Inv(Some(&s)), &ram(u64::MAX), &[igpu(6 * 3600, 0.0)]);
    assert!(
        !item.summary.contains("Windows can use"),
        "more than installed is no reading"
    );
}

/// 249 (AR-09): integrated graphics busy encoding or computing are in use although their 3D engine idles; so are
/// graphics used on several days. Only all three engines idle give the advice, at medium confidence.
#[test]
fn d12_counts_video_and_compute_use_and_recurring_use() {
    let s = snap(APU_AND_CARD);
    let t = Telemetry::default();
    let encoding = IgpuUse {
        mean_video: Some(0.2),
        ..igpu(6 * 3600, 0.002)
    };
    assert_eq!(d12(Inv(Some(&s)), &t, &[encoding]).state, State::Ok);
    let computing = IgpuUse {
        mean_compute: Some(0.05),
        ..igpu(6 * 3600, 0.002)
    };
    assert_eq!(d12(Inv(Some(&s)), &t, &[computing]).state, State::Ok);
    let recurring = IgpuUse {
        busy_days: 3,
        ..igpu(6 * 3600, 0.002)
    };
    let recurring = d12(Inv(Some(&s)), &t, &[recurring]);
    assert_eq!(recurring.state, State::Ok);
    assert!(
        recurring
            .summary
            .contains("3D, video or compute work on 3 of 7 days"),
        "{}",
        recurring.summary
    );
    let idle = d12(Inv(Some(&s)), &t, &[igpu(6 * 3600, 0.002)]);
    assert_eq!(idle.state, State::Advised);
    assert_eq!(idle.confidence, Some(ConfidenceClass::Medium));
    // Item 383 (T2-33): each engine's share, not the 3D share under three engines' names.
    assert!(
        idle.summary
            .contains("3D, video or compute work in 7 days (3D 0.2 %, video 0 %, compute 0 % of"),
        "{}",
        idle.summary
    );
    let unread = IgpuUse {
        mean_video: None,
        mean_compute: None,
        ..igpu(6 * 3600, 0.002)
    };
    let item = d12(Inv(Some(&s)), &t, &[unread]);
    assert_eq!(item.state, State::Advised);
    assert!(
        item.summary.contains(
            "3D work in 7 days (3D 0.2 % of 6.0 h of active time; video and compute not recorded)"
        ),
        "{}",
        item.summary
    );
    no_problems(&item);
}

// --- D13 --------------------------------------------------------------------------------------------------

const HYBRID: &[(&str, &str)] = &[
    ("cpu.name", "13th Gen Intel(R) Core(TM) i9-13900K"),
    ("cpu.vendor", "GenuineIntel"),
    ("cpu.hybrid", "yes"),
    ("power.plan", "Balanced"),
    ("power.plan_guid", "381b4222-f694-41f0-9685-ff5bb260df2e"),
    ("game_mode", "on"),
];

/// D13 without workload labels and without a power-source reading.
fn d13_inv(inv: Inv<'_>) -> Item {
    d13(inv, &Telemetry::default(), None)
}

fn with_games(game_seconds: u64) -> Telemetry {
    with_games_over(game_seconds, 30)
}

/// Labels on `labelled_days` UTC days with `game_seconds` of games.
fn with_games_over(game_seconds: u64, labelled_days: u32) -> Telemetry {
    Telemetry {
        workload_use: Some(crate::advice::inputs::WorkloadUse {
            game_seconds,
            labelled_days,
            labelled_seconds: u64::from(labelled_days) * 3600,
            ..Default::default()
        }),
        ..Telemetry::default()
    }
}

/// 367 (BC-2301): "no game ran" names the span the labels cover: the days with recorded use while they are fewer
/// than the 30-day window, the last 30 days once they cover it. Review of 367: those days are no age of the store (a
/// PC used on 8 days of the 30 has labels on 8 days), so the text does not say "recorded so far".
#[test]
fn d13_names_the_days_its_labels_cover() {
    let saver = with(
        HYBRID,
        &[("power.plan", "Power saver"), ("game_mode", "off")],
    );
    let young = d13(Inv(Some(&saver)), &with_games_over(0, 1), None);
    assert!(
        young
            .summary
            .contains("no game ran on the 1 day with recorded use in the last 30 days:"),
        "{}",
        young.summary
    );
    assert!(
        !full(&young).contains("no game ran in the last 30 days"),
        "{}",
        full(&young)
    );
    assert!(!full(&young).contains("so far"), "{}", full(&young));
    no_problems(&young);
    let month = d13(Inv(Some(&saver)), &with_games_over(0, 30), None);
    assert!(
        month.summary.contains("no game ran in the last 30 days:"),
        "{}",
        month.summary
    );
}

/// Labels on one day with `labelled_seconds` of use and no game.
fn with_labels_no_game(labelled_seconds: u64) -> Telemetry {
    Telemetry {
        workload_use: Some(crate::advice::inputs::WorkloadUse {
            labelled_days: 1,
            labelled_seconds,
            ..Default::default()
        }),
        ..Telemetry::default()
    }
}

/// 432 (BC-3236): "no game ran" is a claim about the labelled time. 69 s of labels show no game and say nothing of
/// whether games run on this PC: the settings are advised as without labels, with a note naming the time labelled.
/// The former code answered "no game ran on the 1 day with recorded use": Ok, nothing to change.
#[test]
fn d13_with_seconds_of_labels_does_not_conclude_that_no_game_ran() {
    let saver = with(
        HYBRID,
        &[("power.plan", "Power saver"), ("game_mode", "off")],
    );
    let item = d13(Inv(Some(&saver)), &with_labels_no_game(69), None);
    assert_eq!(item.state, State::Advised, "{}", item.summary);
    assert!(!item.summary.contains("no game ran"), "{}", item.summary);
    assert!(
        item.notes.iter().any(|n| n
            == "Perfy has labelled 1 min of use so far, too little to tell whether games run on this PC; these \
                settings matter for games."),
        "{:?}",
        item.notes
    );
    no_problems(&item);
}

/// 432: the minimum is one hour of labelled use, on both sides; games seen are advised whatever the labelled time.
#[test]
fn d13_needs_an_hour_of_labels_to_say_no_game_ran() {
    let saver = with(
        HYBRID,
        &[("power.plan", "Power saver"), ("game_mode", "off")],
    );
    let below = d13(Inv(Some(&saver)), &with_labels_no_game(3599), None);
    assert_eq!(below.state, State::Advised, "{}", below.summary);
    let at = d13(Inv(Some(&saver)), &with_labels_no_game(3600), None);
    assert_eq!(at.state, State::Ok, "{}", at.summary);
    assert!(
        at.summary.contains("no game ran on the 1 day"),
        "{}",
        at.summary
    );
    let mut seen = with_labels_no_game(60);
    if let Some(u) = seen.workload_use.as_mut() {
        u.game_seconds = 60;
    }
    assert_eq!(d13(Inv(Some(&saver)), &seen, None).state, State::Advised);
}

/// 432: "ran on battery most of the time" needs an hour of recorded power source, on both sides.
#[test]
fn d13_says_the_laptop_ran_on_battery_only_over_an_hour_of_readings() {
    use crate::advice::inputs::AcPower;
    let laptop = with(
        HYBRID,
        &[
            ("power.plan", "Power saver"),
            ("power.plan_guid", ""),
            ("system.lid", "yes"),
        ],
    );
    let on_battery = |seconds: u64| AcPower {
        on_ac_seconds: 0,
        on_battery_seconds: seconds,
    };
    let few = d13(
        Inv(Some(&laptop)),
        &with_games(3600),
        Some(&on_battery(3599)),
    );
    assert_eq!(few.state, State::Advised, "{}", few.summary);
    let hour = d13(
        Inv(Some(&laptop)),
        &with_games(3600),
        Some(&on_battery(3600)),
    );
    assert_eq!(hour.state, State::Ok, "{}", hour.summary);
}

/// 249 (AR-06): the settings matter for games: with labels that show no game they are information, with a note of
/// the steps; with games they are advised.
#[test]
fn d13_advises_power_settings_only_when_games_ran() {
    let saver = with(
        HYBRID,
        &[("power.plan", "Power saver"), ("game_mode", "off")],
    );
    let none = d13(Inv(Some(&saver)), &with_games(0), None);
    assert_eq!(none.state, State::Ok, "{}", none.summary);
    assert!(none.summary.contains("no game ran"), "{}", none.summary);
    assert!(none.actions.is_empty());
    assert!(
        none.notes
            .iter()
            .any(|n| n.starts_with("If you play games"))
    );
    no_problems(&none);
    let played = d13(Inv(Some(&saver)), &with_games(3600), None);
    assert_eq!(played.state, State::Advised);
    assert_eq!(played.actions.len(), 2);
}

/// 249 (AR-06): on a laptop that runs on battery most of the time, Power saver saves the battery as designed: a note,
/// not advice; on AC power it stays advice.
#[test]
fn d13_on_a_laptop_on_battery_leaves_the_power_saver_plan_alone() {
    use crate::advice::inputs::AcPower;
    let laptop = with(
        HYBRID,
        &[
            ("power.plan", "Power saver"),
            ("power.plan_guid", ""),
            ("system.lid", "yes"),
        ],
    );
    let battery = AcPower {
        on_ac_seconds: 3600,
        on_battery_seconds: 20 * 3600,
    };
    let item = d13(Inv(Some(&laptop)), &with_games(3600), Some(&battery));
    assert_eq!(item.state, State::Ok, "{}", item.summary);
    // Item 383 (T2-36): the plan does not change with the power source, and it does not keep games on the P-cores.
    assert_eq!(
        item.summary,
        "Game Mode is on; the Power saver plan is active, and this laptop ran on battery most of the time, where it \
         saves the battery as designed (see the note for games). Nothing to change."
    );
    assert!(
        item.notes
            .iter()
            .any(|n| n.contains("ran on battery most of the time"))
    );
    no_problems(&item);
    let plugged = AcPower {
        on_ac_seconds: 20 * 3600,
        on_battery_seconds: 3600,
    };
    let item = d13(Inv(Some(&laptop)), &with_games(3600), Some(&plugged));
    assert_eq!(item.state, State::Advised);
    // The Best power efficiency mode on battery under the Balanced plan: named, not "can keep games on the P-cores".
    let mode = with(
        HYBRID,
        &[
            ("power.mode", "best_power_efficiency"),
            ("system.lid", "yes"),
        ],
    );
    let item = d13(Inv(Some(&mode)), &with_games(3600), Some(&battery));
    assert_eq!(item.state, State::Ok, "{}", item.summary);
    assert!(
        item.summary.starts_with(
            "Game Mode is on; the power mode is Best power efficiency, and this laptop ran on battery"
        ),
        "{}",
        item.summary
    );
    no_problems(&item);
}

#[test]
fn d13_advises_game_mode_and_a_plan_that_keep_games_on_the_p_cores() {
    let off = with(HYBRID, &[("game_mode", "off")]);
    let item = d13_inv(Inv(Some(&off)));
    assert_eq!(
        (item.state, item.severity),
        (State::Advised, Severity::Info)
    );
    assert_eq!(
        full(&item),
        "Game Mode is off on a processor with P-cores and E-cores: Microsoft says Game Mode helps keep a game's \
         frame rate steady, and it may help Windows keep the game's threads on the P-cores (unverified). Confidence \
         high: read from the Windows settings."
    );
    assert_eq!(
        item.actions,
        ["Turn Game Mode on in Settings, Gaming, Game Mode."]
    );
    let saver = with(
        HYBRID,
        &[
            ("power.plan", "Power saver"),
            ("power.plan_guid", "a1841308-3541-4fab-bc81-f71556f20b4a"),
            ("game_mode", "off"),
            ("power.mode", "best_power_efficiency"),
        ],
    );
    let item = d13_inv(Inv(Some(&saver)));
    assert_eq!(item.state, State::Advised);
    assert!(
        item.summary.starts_with(
            "Game Mode is off, the Power saver plan is active and the power mode is Best power efficiency on a \
             processor with P-cores and E-cores:"
        ),
        "{}",
        item.summary
    );
    assert_eq!(item.actions.len(), 3);
    no_problems(&item);
}

#[test]
fn d13_passes_with_game_mode_on_and_the_balanced_plan() {
    let item = d13_inv(Inv(Some(&snap(HYBRID))));
    assert_eq!(item.state, State::Ok);
    assert_eq!(
        item.summary,
        "Game Mode is on and the Balanced plan is active: Windows can keep games on the P-cores. Nothing to change."
    );
    no_problems(&item);
}

/// PG-05 (cpu-support.md §7.1, BC-1504): an AMD part with two core types (a Ryzen AI 9 HX 370 whose Zen 5 and Zen 5c
/// cores Windows reports in two efficiency classes) never reads "P-cores" or "E-cores"; the effect of the settings
/// on its two core types is known from Intel's hybrid parts only, so the conclusion is at Medium.
#[test]
fn d13_on_an_amd_part_with_two_core_types_uses_neutral_names() {
    let amd = [
        ("cpu.name", "AMD Ryzen AI 9 HX 370 w/ Radeon 890M"),
        ("cpu.vendor", "AuthenticAMD"),
        ("cpu.pkg0.ccd0.kind", "p_cores"),
        ("cpu.pkg0.ccd1.kind", "e_cluster"),
        ("power.plan", "Power saver"),
        ("game_mode", "off"),
    ];
    let item = d13_inv(Inv(Some(&snap(&amd))));
    assert_eq!(item.state, State::Advised);
    assert_eq!(item.confidence, Some(ConfidenceClass::Medium));
    assert_eq!(
        full(&item),
        "Game Mode is off and the Power saver plan is active on a processor with two types of core: Microsoft says \
         Game Mode helps keep a game's frame rate steady, and it may help Windows keep the game's threads on the \
         faster cores (unverified) and the Power saver plan sends more work to the slower cores and lowers the \
         clocks. \
         Confidence medium: the settings are read from Windows, but their effect on this processor's two core types \
         is known from Intel's hybrid processors only."
    );
    let ok = with(&amd, &[("power.plan", "Balanced"), ("game_mode", "on")]);
    let item = d13_inv(Inv(Some(&ok)));
    assert_eq!(item.state, State::Ok);
    assert!(
        item.summary
            .ends_with("Windows can keep games on the faster cores. Nothing to change."),
        "{}",
        item.summary
    );
    for text in [full(&item)].iter().chain(item.actions.iter()) {
        assert!(
            !text.contains("P-core") && !text.contains("E-core"),
            "{text}"
        );
    }
    no_problems(&item);
}

#[test]
fn d13_does_not_apply_to_one_core_type() {
    for pairs in [
        // This machine: no hybrid fact, AMD by its name and the facts table.
        &[
            ("cpu.name", "AMD Ryzen 9 9950X3D 16-Core Processor"),
            ("game_mode", "off"),
        ][..],
        &[
            ("cpu.name", "12th Gen Intel(R) Core(TM) i5-12400"),
            ("game_mode", "off"),
        ][..],
        &[("cpu.vendor", "AuthenticAMD"), ("game_mode", "off")][..],
        &[("cpu.hybrid", "no"), ("game_mode", "off")][..],
        &[("cpu.pkg0.ccd0.kind", "cores"), ("game_mode", "off")][..],
    ] {
        let item = d13_inv(Inv(Some(&snap(pairs))));
        assert_eq!(item.state, State::NotApplicable, "{pairs:?}");
        assert!(!item.summary.contains("P-core") && !item.summary.contains("E-core"));
        no_problems(&item);
    }
    // Item 383 (T2-37): an AMD processor outside the table may have two core types (Zen 4c, Zen 5c parts): one core
    // type is the usual case, not a reading, so medium, and no "desktop" claim.
    let amd = d13_inv(Inv(Some(&snap(&[
        ("cpu.vendor", "AuthenticAMD"),
        ("game_mode", "off"),
    ]))));
    assert_eq!(amd.confidence, Some(ConfidenceClass::Medium));
    assert_eq!(
        amd.why.as_deref(),
        Some(
            "the inventory has no core types for this AMD processor, and most AMD processors have one core type"
        )
    );
    let kinds = snap(&[
        ("cpu.pkg0.ccd0.kind", "p_cores"),
        ("cpu.pkg0.ccd1.kind", "e_cluster"),
        ("game_mode", "off"),
        ("power.plan", "Balanced"),
    ]);
    assert_eq!(
        d13_inv(Inv(Some(&kinds))).state,
        State::Advised,
        "hybrid by its group kinds"
    );
}

#[test]
fn d13_lacks_evidence_without_the_core_types_or_the_settings() {
    let unknown = snap(&[("cpu.name", "Some CPU"), ("game_mode", "off")]);
    let item = d13_inv(Inv(Some(&unknown)));
    assert_eq!(item.state, State::InsufficientEvidence);
    assert_eq!(item.missing, ["inventory cpu.hybrid"]);
    let no_game_mode = with(HYBRID, &[("game_mode", "")]);
    let item = d13_inv(Inv(Some(&no_game_mode)));
    assert_eq!(item.state, State::InsufficientEvidence);
    assert_eq!(item.missing, ["inventory game_mode"]);
    let odd = with(HYBRID, &[("cpu.hybrid", "maybe")]);
    assert_eq!(d13_inv(Inv(Some(&odd))).state, State::InsufficientEvidence);
    let saver_without_game_mode = with(HYBRID, &[("game_mode", ""), ("power.plan", "Power saver")]);
    let item = d13_inv(Inv(Some(&saver_without_game_mode)));
    assert_eq!(
        item.state,
        State::Advised,
        "the plan alone is enough to advise"
    );
    assert!(item.notes.iter().any(|n| n.contains("not read")));
    no_problems(&item);
}

// --- D14 --------------------------------------------------------------------------------------------------

const RAPTOR: &[(&str, &str)] = &[
    ("cpu.name", "13th Gen Intel(R) Core(TM) i9-13900K"),
    ("cpu.vendor", "GenuineIntel"),
];

fn limits(pl1: Option<f64>, pl2: Option<f64>) -> PowerLimitSummary {
    PowerLimitSummary {
        from: ts(7),
        to: ts(0),
        throttle_seconds: 600_000,
        pl1_w: pl1,
        pl2_w: pl2,
        tau_s: Some(56.0),
    }
}

#[test]
fn d14_says_when_the_board_sets_no_effective_limit() {
    let s = snap(RAPTOR);
    let item = d14(
        Inv(Some(&s)),
        &crate::advice::inputs::Telemetry::default(),
        Some(&limits(Some(4095.875), Some(4095.875))),
    );
    assert_eq!(
        (item.state, item.severity),
        (State::Advised, Severity::Info)
    );
    assert_eq!(item.cost, None, "information on BIOS settings");
    assert_eq!(
        full(&item),
        "The board sets PL1 and PL2 (the long- and short-duration power limits) to 4095 W, no effective power \
         limit; Intel Default Settings for the Core i9-13900K is 253 W for both (Intel's default profile, 2024): \
         without a limit the processor draws as much power as its cooling and temperature allow, and on this \
         generation Intel advises its default profile for stability. The limits are BIOS settings; Perfy does not \
         change them. Confidence medium: the limits are read from the processor; Intel's figures come from Perfy's \
         CPU table and have not been checked against Intel's product pages yet."
    );
    assert!(item.evidence.iter().any(|e| e.value.contains("unverified")));
    // ADVICE-ACTION: the advice has its BIOS step, without a value to type; 249: the profile at the figure, never
    // the Baseline profile below it.
    assert_eq!(item.actions.len(), 1, "{:?}", item.actions);
    assert!(item.actions[0].contains("select Intel Default Settings"));
    assert!(!item.actions[0].contains("Baseline"));
    no_problems(&item);
    let above = d14(
        Inv(Some(&s)),
        &crate::advice::inputs::Telemetry::default(),
        Some(&limits(Some(253.0), Some(320.0))),
    );
    assert_eq!(above.state, State::Advised);
    assert!(
        above
            .summary
            .starts_with(
                "The board sets PL1 (the long-duration power limit) to 253 W and PL2 (the short-duration power \
                 limit) to 320 W;"
            ),
        "{}",
        above.summary
    );
    no_problems(&above);
}

/// 221c (cpu-support.md §1.2): a laptop processor's limits are the PC maker's: D14 does not apply, with or without the
/// broker's reads, never compares them with Intel's figure and names no desktop BIOS profile.
#[test]
fn d14_does_not_apply_to_a_laptop_processor() {
    for name in [
        "Intel(R) Core(TM) i5-8250U CPU @ 1.60GHz",
        "12th Gen Intel(R) Core(TM) i7-1260P",
        "13th Gen Intel(R) Core(TM) i5-1335U",
    ] {
        let s = snap(&[("cpu.name", name), ("cpu.vendor", "GenuineIntel")]);
        for l in [
            None,
            Some(limits(Some(25.0), Some(44.0))),
            Some(limits(Some(4095.875), Some(4095.875))),
        ] {
            let item = d14(
                Inv(Some(&s)),
                &crate::advice::inputs::Telemetry::default(),
                l.as_ref(),
            );
            assert_eq!(item.state, State::NotApplicable, "{name} {l:?}");
            assert!(item.actions.is_empty(), "{name}: {:?}", item.actions);
            assert!(
                item.summary
                    .contains("is a laptop processor: the PC maker sets its power limits"),
                "{}",
                item.summary
            );
            assert!(
                !item.summary.contains("Intel's default for"),
                "{}",
                item.summary
            );
            assert!(
                item.evidence.iter().any(|e| e.value.contains(", mobile)")),
                "{:?}",
                item.evidence
            );
            no_problems(&item);
        }
    }
    let s = snap(&[
        ("cpu.name", "Intel(R) Core(TM) i5-8250U CPU @ 1.60GHz"),
        ("cpu.vendor", "GenuineIntel"),
    ]);
    let item = d14(
        Inv(Some(&s)),
        &crate::advice::inputs::Telemetry::default(),
        Some(&limits(Some(25.0), Some(44.0))),
    );
    assert!(
        item.summary.ends_with(
            "so this check does not apply. The PC maker sets PL1 (the long-duration power limit) to 25 W and PL2 \
             (the short-duration power limit) to 44 W on this machine."
        ),
        "{}",
        item.summary
    );
}

#[test]
fn d14_passes_within_intels_figure() {
    let s = snap(RAPTOR);
    let item = d14(
        Inv(Some(&s)),
        &crate::advice::inputs::Telemetry::default(),
        Some(&limits(Some(125.0), Some(253.0))),
    );
    assert_eq!(item.state, State::Ok);
    assert_eq!(
        full(&item),
        "The board sets PL1 (the long-duration power limit) to 125 W and PL2 (the short-duration power limit) to \
         253 W, within Intel Default Settings for the Core i9-13900K, 253 W for both (Intel's default profile, \
         2024): nothing to change. Confidence medium: the limits are read from the processor; Intel's figures come \
         from Perfy's CPU table and have not been checked against Intel's product pages yet."
    );
    let alder = snap(&[("cpu.name", "12th Gen Intel(R) Core(TM) i9-12900KF")]);
    let item = d14(
        Inv(Some(&alder)),
        &crate::advice::inputs::Telemetry::default(),
        Some(&limits(Some(125.0), Some(241.0))),
    );
    assert_eq!(
        item.state,
        State::Ok,
        "the base power and the maximum turbo power of a 12th generation part"
    );
    assert!(item.summary.contains("Core i9-12900KF"), "{}", item.summary);
    no_problems(&item);
}

/// REL-F09 (BC-3136): on the Core i9-12900K and the Core Ultra 5 245K, 7 265K and 9 285K, Intel's documents (read on
/// 2026-11-22, `cpus::PL1_DEFAULT_UNDOCUMENTED`) give no default PL1 (reviews give PL1 = PL2 = the maximum turbo power),
/// so a PL1 above the base power gives insufficient evidence and no step, while PL2 is still compared with the maximum
/// turbo power and a missing limit still advises. Replaces the test that asserted advice for a 12900K at 241/241 W,
/// the configuration reviews give as Intel's default (W6-F03); seen failing before the fix: Advised, "125 W for PL1
/// (base power)", and a step to the board's Intel default limits.
#[test]
fn d14_does_not_judge_pl1_where_intels_documents_give_no_default_pl1() {
    for (name, turbo) in [
        ("12th Gen Intel(R) Core(TM) i9-12900K", 241.0),
        ("Intel(R) Core(TM) Ultra 5 245K", 159.0),
        ("Intel(R) Core(TM) Ultra 7 265K", 250.0),
        ("Intel(R) Core(TM) Ultra 9 285K", 250.0),
    ] {
        let s = snap(&[("cpu.name", name), ("cpu.vendor", "GenuineIntel")]);
        let at_turbo = d14(
            Inv(Some(&s)),
            &crate::advice::inputs::Telemetry::default(),
            Some(&limits(Some(turbo), Some(turbo))),
        );
        assert_eq!(
            at_turbo.state,
            State::InsufficientEvidence,
            "{name}: {}",
            at_turbo.summary
        );
        assert!(
            at_turbo.actions.is_empty(),
            "{name}: {:?}",
            at_turbo.actions
        );
        assert!(
            at_turbo
                .missing
                .iter()
                .any(|m| m.starts_with("fact Intel's default PL1 for the Core")),
            "{name}: {:?}",
            at_turbo.missing
        );
        assert!(
            !at_turbo.summary.contains("base power"),
            "{name}: {}",
            at_turbo.summary
        );
        no_problems(&at_turbo);
        // PL2 above the maximum turbo power, or no effective limit: advised, the step names the PL2 figure only.
        for (pl1, pl2) in [(turbo, turbo + 50.0), (4095.875, 4095.875)] {
            let item = d14(
                Inv(Some(&s)),
                &crate::advice::inputs::Telemetry::default(),
                Some(&limits(Some(pl1), Some(pl2))),
            );
            assert_eq!(item.state, State::Advised, "{name} {pl2}: {}", item.summary);
            assert!(
                item.summary
                    .contains("its figure for PL2 (Intel's documents give no default PL1 for it)")
                    && !item.summary.contains("for PL1 (base power)"),
                "{}",
                item.summary
            );
            assert!(
                item.actions[0].contains("then check that PL2 is at most Intel's figure above"),
                "{:?}",
                item.actions
            );
            no_problems(&item);
        }
        let within = d14(
            Inv(Some(&s)),
            &crate::advice::inputs::Telemetry::default(),
            Some(&limits(Some(125.0), Some(turbo))),
        );
        assert_eq!(within.state, State::Ok, "{name}: {}", within.summary);
    }
    let alder = snap(&[("cpu.name", "12th Gen Intel(R) Core(TM) i9-12900K")]);
    let item = d14(
        Inv(Some(&alder)),
        &crate::advice::inputs::Telemetry::default(),
        Some(&limits(Some(241.0), Some(241.0))),
    );
    assert_eq!(
        item.summary,
        "The board sets PL1 and PL2 (the long- and short-duration power limits) to 241 W; Intel's documents give no \
         default PL1 for the Core i9-12900K to compare PL1 with, and PL2 is within its maximum turbo power, 241 W."
    );
    // A model whose PL1 figure no source disputes keeps the comparison: the Core i5-12400's base power, 65 W (Intel's
    // recommended PL1 for its 6+0 core 65 W line, with a 28 s time window).
    let locked = snap(&[("cpu.name", "12th Gen Intel(R) Core(TM) i5-12400")]);
    let item = d14(
        Inv(Some(&locked)),
        &crate::advice::inputs::Telemetry::default(),
        Some(&limits(Some(117.0), Some(117.0))),
    );
    assert_eq!(item.state, State::Advised, "{}", item.summary);
    assert!(
        item.summary
            .contains("65 W for PL1 (base power) and 117 W for PL2 (maximum turbo power)"),
        "{}",
        item.summary
    );
    no_problems(&item);
    // An unlimited board without a row of the table: medium, the register alone was read.
    let other = snap(&[("cpu.name", "Intel(R) Core(TM) i7-6700K CPU @ 4.00GHz")]);
    let item = d14(
        Inv(Some(&other)),
        &crate::advice::inputs::Telemetry::default(),
        Some(&limits(Some(4095.875), Some(4095.875))),
    );
    assert_eq!(item.state, State::Advised);
    assert_eq!(item.confidence, Some(ConfidenceClass::Medium));
    // Item 383 (T2-38): without a row the summary names no figure, so the step refers to none, and it names the way
    // back on boards without Intel Default Settings.
    assert!(!item.summary.contains("Intel's figure"), "{}", item.summary);
    assert_eq!(item.actions.len(), 1, "{:?}", item.actions);
    assert!(
        !item.actions[0].contains("above") && item.actions[0].contains("Multi-Core Enhancement"),
        "{}",
        item.actions[0]
    );
    no_problems(&item);
}

#[test]
fn d14_does_not_apply_to_amd_or_without_broker_data() {
    for (pairs, l) in [
        (
            &[("cpu.vendor", "AuthenticAMD")][..],
            Some(limits(Some(4095.0), None)),
        ),
        (
            &[("cpu.name", "AMD Ryzen 9 9950X3D 16-Core Processor")][..],
            None,
        ),
        (&[("cpu.vendor", "HygonGenuine")][..], None),
        (RAPTOR, None),
        (
            RAPTOR,
            Some(PowerLimitSummary {
                throttle_seconds: 0,
                ..limits(None, None)
            }),
        ),
    ] {
        let item = d14(
            Inv(Some(&snap(pairs))),
            &crate::advice::inputs::Telemetry::default(),
            l.as_ref(),
        );
        assert_eq!(item.state, State::NotApplicable, "{pairs:?} {l:?}");
        assert!(
            item.missing.is_empty(),
            "no insufficient-evidence card (CS-D7)"
        );
        no_problems(&item);
    }
}

#[test]
fn d14_lacks_evidence_without_the_vendor_the_limits_or_intels_figure() {
    let item = d14(
        Inv(Some(&snap(&[("bios.version", "1")]))),
        &crate::advice::inputs::Telemetry::default(),
        Some(&limits(Some(4095.0), None)),
    );
    assert_eq!(item.state, State::InsufficientEvidence);
    assert_eq!(item.missing, ["inventory cpu.vendor"]);
    let item = d14(
        Inv(Some(&snap(RAPTOR))),
        &crate::advice::inputs::Telemetry::default(),
        Some(&limits(None, Some(f64::NAN))),
    );
    assert_eq!(item.state, State::InsufficientEvidence, "no usable limit");
    let unknown = snap(&[
        ("cpu.vendor", "GenuineIntel"),
        ("cpu.name", "Intel(R) Core(TM) i9-13900KS"),
    ]);
    let item = d14(
        Inv(Some(&unknown)),
        &crate::advice::inputs::Telemetry::default(),
        Some(&limits(Some(320.0), Some(320.0))),
    );
    assert_eq!(
        item.state,
        State::InsufficientEvidence,
        "no figure to compare 320 W with"
    );
    assert!(item.missing.iter().any(|m| m.contains("CPU facts table")));
    let item = d14(
        Inv(Some(&unknown)),
        &crate::advice::inputs::Telemetry::default(),
        Some(&limits(Some(4095.0), Some(4095.0))),
    );
    assert_eq!(item.state, State::Advised, "no limit needs no figure");
    assert_eq!(
        item.confidence,
        Some(ConfidenceClass::Medium),
        "249: the register alone was read"
    );
    no_problems(&item);
}

#[test]
fn absurd_inputs_never_panic_and_never_fire_without_evidence() {
    let values = [
        "",
        "yes",
        "no",
        "0",
        "-1",
        "NaN",
        "18446744073709551616 GiB",
        "2 GiB",
        "4095 W",
        "GenuineIntel",
        "AuthenticAMD",
        "integrated",
        "discrete",
        "on",
        "off",
        "Power saver",
        "\u{202e}",
    ];
    let keys = [
        "cpu.name",
        "cpu.vendor",
        "cpu.hybrid",
        "cpu.pkg0.ccd0.kind",
        "gpu.0.kind",
        "gpu.0.vram",
        "gpu.1.kind",
        "memory.0.size",
        "power.plan",
        "power.plan_guid",
        "power.mode",
        "game_mode",
    ];
    let floats = [
        0.0,
        -1.0,
        1e300,
        f64::NAN,
        f64::INFINITY,
        125.0,
        4095.875,
        0.5,
    ];
    perfy_testkit::prop::check("cpu-rules-absurd", 3_000, |rng, _| {
        let pick = |rng: &mut perfy_testkit::rng::Rng, n: usize| {
            usize::try_from(rng.below(n as u64)).unwrap_or(0)
        };
        let mut items = Vec::new();
        for k in keys {
            if rng.chance(0.6) {
                let v = values[pick(rng, values.len())];
                if let Ok(i) = InvItem::new(k, v) {
                    items.push(i);
                }
            }
        }
        let Ok(s) = Snapshot::new(ts(0), items) else {
            return Ok(());
        };
        let f = |rng: &mut perfy_testkit::rng::Rng| {
            rng.chance(0.7).then(|| floats[pick(rng, floats.len())])
        };
        let l = PowerLimitSummary {
            from: ts(rng.range_i64(-3, 9)),
            to: ts(rng.range_i64(-3, 9)),
            throttle_seconds: [0, 1, u64::MAX][pick(rng, 3)],
            pl1_w: f(rng),
            pl2_w: f(rng),
            tau_s: f(rng),
        };
        let u = IgpuUse {
            gpu: ["0", "1", "x"][pick(rng, 3)].to_owned(),
            from: ts(rng.range_i64(-3, 9)),
            to: ts(rng.range_i64(-3, 9)),
            active_seconds: [0, 3600, u64::MAX][pick(rng, 3)],
            mean_3d: f(rng).unwrap_or(0.0),
            mean_video: f(rng),
            mean_compute: f(rng),
            busy_days: [0, 1, u32::MAX][pick(rng, 3)],
        };
        let t = ram([0, 1, u64::MAX][pick(rng, 3)]);
        let inv = Inv(Some(&s));
        let items = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            [
                d12(inv, &t, std::slice::from_ref(&u)),
                d13(
                    inv,
                    &t,
                    Some(&crate::advice::inputs::AcPower {
                        on_ac_seconds: 1,
                        on_battery_seconds: u64::MAX,
                    }),
                ),
                d14(inv, &crate::advice::inputs::Telemetry::default(), Some(&l)),
            ]
        }))
        .map_err(|_| "a CPU rule panicked".to_owned())?;
        for item in items {
            if item.state.fires() && (item.evidence.is_empty() || item.confidence.is_none()) {
                return Err(format!("{} fires without evidence", item.name()));
            }
            for text in item.user_texts() {
                if !super::super::words::problems(text).is_empty() {
                    return Err(format!("{}: {text}", item.name()));
                }
            }
        }
        Ok(())
    });
}

/// #88 (DEC-184): D12 judges the integrated GPU's mean over its active (recorded) seconds, so a window widened by a
/// period without recording gives the same verdict.
#[test]
fn d12_gives_the_same_verdict_when_a_stopped_period_widens_its_window() {
    let s = snap(APU_AND_CARD);
    let t = ram(31_999_000_000);
    for (seconds, mean) in [(6 * 3600, 0.002), (6 * 3600, 0.4), (600, 0.002)] {
        let in_a_row = d12(Inv(Some(&s)), &t, &[igpu(seconds, mean)]);
        let mut wider = igpu(seconds, mean);
        wider.from = ts(30);
        let around_a_stop = d12(Inv(Some(&s)), &t, &[wider]);
        assert_eq!(
            (in_a_row.state, in_a_row.confidence, &in_a_row.actions),
            (
                around_a_stop.state,
                around_a_stop.confidence,
                &around_a_stop.actions
            ),
            "{seconds} s at {mean}"
        );
    }
}

/// D12 bounds: a 1 GiB reservation is worth the BIOS change and an hour of active time is enough use; RAM read as 0 B
/// is no figure; the text names video and compute work only when both were read.
#[test]
fn d12_holds_on_its_bounds() {
    let gib = with(APU_AND_CARD, &[("gpu.0.vram", "1 GiB")]);
    let item = d12(
        Inv(Some(&gib)),
        &Telemetry::default(),
        &[igpu(6 * 3600, 0.002)],
    );
    assert_eq!(item.state, State::Advised, "{}", item.summary);
    let s = snap(APU_AND_CARD);
    let hour = d12(Inv(Some(&s)), &Telemetry::default(), &[igpu(3600, 0.002)]);
    assert_eq!(hour.state, State::Advised, "{:?}", hour.missing);
    let zero = d12(Inv(Some(&s)), &ram(0), &[igpu(6 * 3600, 0.002)]);
    assert!(
        zero.evidence
            .iter()
            .all(|e| !e.value.contains("visible to Windows")),
        "{:?}",
        zero.evidence
    );
    let no_size = with(
        APU_AND_CARD,
        &[("memory.0.size", "0 B"), ("memory.1.size", "0 B")],
    );
    let no_size = d12(
        Inv(Some(&no_size)),
        &Telemetry::default(),
        &[igpu(6 * 3600, 0.002)],
    );
    assert!(
        no_size.summary.contains("2.0 GiB of RAM:"),
        "{}",
        no_size.summary
    );
    let video_only = IgpuUse {
        mean_compute: None,
        ..igpu(6 * 3600, 0.002)
    };
    let item = d12(Inv(Some(&s)), &Telemetry::default(), &[video_only]);
    assert!(
        item.summary.contains("did almost no 3D work"),
        "{}",
        item.summary
    );
}

/// Without a discrete GPU, an adapter of unknown kind leaves D12 without a verdict.
#[test]
fn d12_without_a_discrete_gpu_needs_the_kind_of_each_adapter() {
    let s = snap(&[
        ("cpu.name", "AMD Ryzen 5 8600G w/ Radeon 760M Graphics"),
        ("gpu.0.kind", "integrated"),
        ("gpu.0.vram", "2 GiB"),
        ("gpu.1.vram", "16 GiB"),
    ]);
    let item = d12(
        Inv(Some(&s)),
        &Telemetry::default(),
        &[igpu(6 * 3600, 0.002)],
    );
    assert_eq!(
        item.summary,
        "The kind of each GPU is not fully in the inventory."
    );
}

/// D13 on a laptop that ran on battery as long as on AC power: not mostly on battery, so the Power saver plan is
/// advised against; mostly on battery with the Balanced plan and the Balanced power mode, the plan is named; an
/// unparsable Game Mode value is said.
#[test]
fn d13_reads_the_power_source_the_mode_and_game_mode_as_they_are() {
    use crate::advice::inputs::AcPower;
    let saver = with(
        HYBRID,
        &[
            ("power.plan", "Power saver"),
            ("power.plan_guid", ""),
            ("system.lid", "yes"),
        ],
    );
    let even = AcPower {
        on_ac_seconds: 3600,
        on_battery_seconds: 3600,
    };
    let item = d13(Inv(Some(&saver)), &with_games(3600), Some(&even));
    assert_eq!(item.state, State::Advised, "{}", item.summary);
    let balanced = with(HYBRID, &[("power.mode", "balanced"), ("system.lid", "yes")]);
    let battery = AcPower {
        on_ac_seconds: 3600,
        on_battery_seconds: 20 * 3600,
    };
    let item = d13(Inv(Some(&balanced)), &with_games(3600), Some(&battery));
    assert!(
        item.summary
            .starts_with("Game Mode is on and the Balanced plan is active"),
        "{}",
        item.summary
    );
    let unparsable = with(HYBRID, &[("game_mode", "maybe"), ("power.plan", "")]);
    let item = d13_inv(Inv(Some(&unparsable)));
    assert!(
        item.missing
            .iter()
            .any(|m| m == "a parsable inventory game_mode (on or off)"),
        "{:?}",
        item.missing
    );
}

/// The PL1 and PL2 readings of a laptop processor: a value that is not a positive finite number is no reading, and
/// one limit read is named alone.
#[test]
fn d14_names_only_the_positive_limits_a_laptop_read() {
    let s = snap(&[
        ("cpu.name", "Intel(R) Core(TM) i5-8250U CPU @ 1.60GHz"),
        ("cpu.vendor", "GenuineIntel"),
    ]);
    for bad in [0.0, -5.0, f64::INFINITY] {
        for l in [limits(Some(bad), None), limits(None, Some(bad))] {
            let item = d14(
                Inv(Some(&s)),
                &crate::advice::inputs::Telemetry::default(),
                Some(&l),
            );
            assert!(
                !item.summary.contains("The PC maker sets"),
                "{bad}: {}",
                item.summary
            );
        }
    }
    let item = d14(
        Inv(Some(&s)),
        &crate::advice::inputs::Telemetry::default(),
        Some(&limits(Some(25.0), None)),
    );
    assert!(
        item.summary.ends_with(
            "The PC maker sets PL1 (the long-duration power limit) to 25 W on this machine."
        ),
        "{}",
        item.summary
    );
}

/// The broker's records count with throttle seconds alone or with one limit alone; a limit or Tau read as 0 is no
/// reading.
#[test]
fn d14_reads_whatever_the_broker_recorded_and_no_zero() {
    let s = snap(RAPTOR);
    let item = d14(
        Inv(Some(&s)),
        &crate::advice::inputs::Telemetry::default(),
        Some(&limits(None, None)),
    );
    assert_eq!(
        item.summary,
        "The processor's power limits were not read: its power-limit register gave no value."
    );
    let pl1_only = PowerLimitSummary {
        throttle_seconds: 0,
        ..limits(Some(125.0), None)
    };
    let item = d14(
        Inv(Some(&s)),
        &crate::advice::inputs::Telemetry::default(),
        Some(&pl1_only),
    );
    assert!(
        item.summary.starts_with("The board sets PL1"),
        "{}",
        item.summary
    );
    let zero_pl1 = d14(
        Inv(Some(&s)),
        &crate::advice::inputs::Telemetry::default(),
        Some(&limits(Some(0.0), Some(253.0))),
    );
    assert!(
        zero_pl1
            .missing
            .iter()
            .any(|m| m == "telemetry cpu.pl1.limit")
    );
    let zero_pl2 = d14(
        Inv(Some(&s)),
        &crate::advice::inputs::Telemetry::default(),
        Some(&limits(Some(253.0), Some(0.0))),
    );
    assert!(
        zero_pl2
            .missing
            .iter()
            .any(|m| m == "telemetry cpu.pl2.limit")
    );
    let zero_tau = PowerLimitSummary {
        tau_s: Some(0.0),
        ..limits(Some(125.0), Some(253.0))
    };
    let item = d14(
        Inv(Some(&s)),
        &crate::advice::inputs::Telemetry::default(),
        Some(&zero_tau),
    );
    assert!(
        item.notes.iter().all(|n| !n.contains("Tau")),
        "{:?}",
        item.notes
    );
}

/// D14 bounds: a limit within the 0.5 W tolerance of Intel's figure is within it; one limit at 4095 W is no effective
/// limit; outside the 13th and 14th generations the severity needs no facts review and the step follows the
/// figures.
#[test]
fn d14_holds_on_its_bounds() {
    let s = snap(RAPTOR);
    let at_tolerance = d14(
        Inv(Some(&s)),
        &crate::advice::inputs::Telemetry::default(),
        Some(&limits(Some(253.5), Some(253.5))),
    );
    assert_eq!(at_tolerance.state, State::Ok, "{}", at_tolerance.summary);
    let one_unlimited = d14(
        Inv(Some(&s)),
        &crate::advice::inputs::Telemetry::default(),
        Some(&limits(Some(125.0), Some(4095.875))),
    );
    assert!(
        one_unlimited
            .summary
            .contains("without a limit the processor draws as much power"),
        "{}",
        one_unlimited.summary
    );
    let alder = snap(&[
        ("cpu.name", "12th Gen Intel(R) Core(TM) i5-12400"),
        ("cpu.vendor", "GenuineIntel"),
    ]);
    let item = d14(
        Inv(Some(&alder)),
        &crate::advice::inputs::Telemetry::default(),
        Some(&limits(Some(100.0), Some(150.0))),
    );
    assert_eq!(item.state, State::Advised, "{}", item.summary);
    assert!(
        item.actions
            .first()
            .is_some_and(|a| a.contains("which follow Intel's figures above")),
        "{:?}",
        item.actions
    );
    assert!(
        item.evidence
            .iter()
            .all(|e| !e.value.starts_with("Info until a facts review")),
        "{:?}",
        item.evidence
    );
}

/// Item 530 (BC-977): readings of the integrated GPU's use (or of the labels of the seconds in use) that could not be
/// read may hold the use the others do not show: D12 gives no "almost no work" advice from the others, while use the
/// readings read show stays information. Before, the same summary was advised.
#[test]
fn d12_advises_nothing_from_use_readings_not_read() {
    let s = snap(APU_AND_CARD);
    let mut t = ram(31_999_000_000);
    for (metric, entity) in [("gpu.util.3d", "gpu.0"), ("label.state", "sys")] {
        t.not_read = vec![crate::advice::inputs::NotRead {
            metric: metric.to_owned(),
            entity: entity.to_owned(),
            seconds: 86_400,
            cause: format!(
                "{metric}: the block of 2026-10-03T00:00:00Z does not decode (bad checksum)"
            ),
            oldest: false,
        }];
        let item = d12(Inv(Some(&s)), &t, &[igpu(6 * 3600, 0.002)]);
        assert_eq!(
            item.state,
            State::InsufficientEvidence,
            "{metric}: {}",
            item.summary
        );
        assert!(
            item.actions.is_empty() && item.confidence.is_none(),
            "{metric}"
        );
        assert!(
            item.summary
                .contains("some readings of their use could not be read, so Perfy cannot tell whether they are needed"),
            "{}",
            item.summary
        );
        assert!(
            item.missing.iter().any(|m| m.starts_with(&format!(
                "telemetry {metric}: 24 h of readings could not be read"
            ))),
            "{:?}",
            item.missing
        );
        assert_eq!(
            d12(Inv(Some(&s)), &t, &[igpu(6 * 3600, 0.3)]).state,
            State::Ok,
            "{metric}: the use read stays"
        );
    }
    // Another GPU's readings change nothing.
    t.not_read = vec![crate::advice::inputs::NotRead {
        metric: "gpu.util.3d".to_owned(),
        entity: "gpu.1".to_owned(),
        seconds: 86_400,
        cause: "gpu.util.3d: the block of 2026-10-03T00:00:00Z does not decode (bad checksum)"
            .to_owned(),
        oldest: false,
    }];
    assert_eq!(
        d12(Inv(Some(&s)), &t, &[igpu(6 * 3600, 0.002)]).state,
        State::Advised
    );
}

/// Item 530: an entry of `Telemetry::not_read` for `metric` of `entity`, of a day.
fn unread_day(metric: &str, entity: &str) -> crate::advice::inputs::NotRead {
    crate::advice::inputs::NotRead {
        metric: metric.to_owned(),
        entity: entity.to_owned(),
        seconds: 86_400,
        cause: format!(
            "{metric}: the block of 2026-10-03T00:00:00Z does not decode (bad checksum)"
        ),
        oldest: false,
    }
}

/// Review 530-tests-6 (BC-3443): with readings of the integrated GPU's use that could not be read, D12 does not say
/// that their use is not recorded yet, nor that too little active time was recorded, when those readings are what is
/// missing (every 3D reading of the window in blocks that do not decode leaves no use at all).
#[test]
fn d12_names_use_readings_not_read_instead_of_use_not_recorded() {
    let s = snap(APU_AND_CARD);
    let mut t = ram(31_999_000_000);
    let none = d12(Inv(Some(&s)), &t, &[]);
    assert!(
        none.summary.contains("not recorded yet"),
        "{}",
        none.summary
    );
    let short = d12(Inv(Some(&s)), &t, &[igpu(1800, 0.002)]);
    assert!(short.summary.contains("too little"), "{}", short.summary);
    t.not_read = vec![unread_day("gpu.util.3d", "gpu.0")];
    for (what, use_read) in [("no use", Vec::new()), ("30 min", vec![igpu(1800, 0.002)])] {
        let item = d12(Inv(Some(&s)), &t, &use_read);
        assert_eq!(item.state, State::InsufficientEvidence, "{what}");
        assert!(
            item.summary
                .contains("some readings of their use could not be read")
                && !item.summary.contains("not recorded yet")
                && !item.summary.contains("too little"),
            "{what}: {}",
            item.summary
        );
        assert!(
            item.missing
                .iter()
                .any(|m| m.starts_with("telemetry gpu.util.3d: 24 h of readings could not be read")),
            "{what}: {:?}",
            item.missing
        );
    }
}

/// Review 530-robustness-2 (BC-977, BC-3442): the power source's seconds that could not be read may all have been on
/// AC power, so D13 says that the laptop ran on battery most of the time only when the battery seconds read outnumber
/// the AC seconds read plus them; otherwise the power source is not known, as when it is not recorded, and the item
/// names it. Before, 20 h on AC power in a block that does not decode left 2 h on battery read, and D13 said "Nothing
/// to change" for the Power saver plan.
#[test]
fn d13_takes_no_power_source_for_battery_from_readings_not_read() {
    use crate::advice::inputs::AcPower;
    let laptop = with(
        HYBRID,
        &[
            ("power.plan", "Power saver"),
            ("power.plan_guid", ""),
            ("system.lid", "yes"),
        ],
    );
    let read = AcPower {
        on_ac_seconds: 0,
        on_battery_seconds: 2 * 3600,
    };
    let games = with_games(3600);
    let intact = d13(Inv(Some(&laptop)), &games, Some(&read));
    assert_eq!(intact.state, State::Ok, "{}", intact.summary);
    assert!(
        intact.summary.contains("ran on battery most of the time"),
        "{}",
        intact.summary
    );
    let mut unread = games.clone();
    unread.not_read = vec![unread_day(
        "power.ac",
        crate::advice::inputs::AC_WINDOW_ENTITY,
    )];
    let item = d13(Inv(Some(&laptop)), &unread, Some(&read));
    assert_eq!(item.state, State::Advised, "{}", item.summary);
    assert!(
        !item.summary.contains("ran on battery") && item.summary.contains("Power saver plan"),
        "{}",
        item.summary
    );
    assert!(
        item.missing
            .iter()
            .any(|m| m.starts_with("telemetry power.ac: 24 h of readings could not be read")),
        "{:?}",
        item.missing
    );
    // Battery seconds read that outnumber the AC seconds read and those not read: on battery most of the time.
    let long = AcPower {
        on_ac_seconds: 0,
        on_battery_seconds: 2 * 86_400,
    };
    let item = d13(Inv(Some(&laptop)), &unread, Some(&long));
    assert!(
        item.summary.contains("ran on battery most of the time"),
        "{}",
        item.summary
    );
}

/// Item 645 (BC-3881): D18's read of the newest `power.ac` readings (the last 24 h) and D13's read over its 7 days are
/// two entries of one metric, D18's first in the list. D13 adds the seconds of its own read to the AC seconds: with
/// 2 days on battery read, 4 h not read in D18's window and 7 days not read in D13's, the AC time that may be hidden
/// outnumbers the battery time read, so D13 does not conclude that the laptop ran on battery. Before, it took D18's
/// 4 h, the first entry, and concluded that it did.
#[test]
fn d13_adds_the_seconds_not_read_of_its_own_window_not_of_the_first_power_ac_entry() {
    use crate::advice::inputs::{AC_WINDOW_ENTITY, AcPower, POWER_STATE_ENTITY};
    let laptop = with(
        HYBRID,
        &[
            ("power.plan", "Power saver"),
            ("power.plan_guid", ""),
            ("system.lid", "yes"),
        ],
    );
    let read = AcPower {
        on_ac_seconds: 0,
        on_battery_seconds: 2 * 86_400,
    };
    let entry = |entity: &str, seconds: u64| {
        let mut n = unread_day("power.ac", entity);
        n.seconds = seconds;
        n
    };
    let mut both = with_games(3600);
    both.not_read = vec![
        entry(POWER_STATE_ENTITY, 4 * 3600),
        entry(AC_WINDOW_ENTITY, 7 * 86_400),
    ];
    let item = d13(Inv(Some(&laptop)), &both, Some(&read));
    assert!(!item.summary.contains("ran on battery"), "{}", item.summary);
    assert_eq!(item.state, State::Advised, "{}", item.summary);
    assert!(
        item.missing
            .iter()
            .any(|m| m.starts_with("telemetry power.ac: 168 h of readings could not be read")),
        "{:?}",
        item.missing
    );
    // D18's entry alone is not D13's: its window is shorter and its seconds are not in the read D13 counts.
    let mut only_d18 = with_games(3600);
    only_d18.not_read = vec![entry(POWER_STATE_ENTITY, 7 * 86_400)];
    let item = d13(Inv(Some(&laptop)), &only_d18, Some(&read));
    assert!(
        item.summary.contains("ran on battery most of the time"),
        "{}",
        item.summary
    );
}

/// Review 530-correctness-2 (BC-977, BC-3443): a limit whose newest reading could not be read is passed as `None`, and
/// D14 never takes it for a limit that the register did not give: the limits read that fire stay advised, and
/// otherwise D14 concludes nothing, never "nothing to change", "gave no value" or "recorded none". Before, PL1 not read
/// and PL2 within Intel's figure gave "nothing to change" while PL1 could be 4095 W.
#[test]
fn d14_checks_no_limit_whose_newest_reading_was_not_read() {
    let s = snap(RAPTOR);
    let none = Telemetry::default();
    let pl1 = Telemetry {
        not_read: vec![unread_day("cpu.pl1.limit", "cpu/pkg0")],
        ..Telemetry::default()
    };
    // PL2 within Intel's figure, PL1 not read.
    let within = limits(None, Some(253.0));
    assert_eq!(d14(Inv(Some(&s)), &none, Some(&within)).state, State::Ok);
    let item = d14(Inv(Some(&s)), &pl1, Some(&within));
    assert_eq!(
        (item.state, item.confidence),
        (State::InsufficientEvidence, None),
        "{}",
        item.summary
    );
    assert!(
        item.summary.ends_with(
            "but the newest reading of PL1 (the long-duration power limit) could not be read, so it is not checked."
        ) && !item.summary.contains("nothing to change"),
        "{}",
        item.summary
    );
    assert!(
        item.missing
            .iter()
            .any(|m| m.starts_with("telemetry cpu.pl1.limit: 24 h of readings could not be read")),
        "{:?}",
        item.missing
    );
    no_problems(&item);
    // PL2 read above Intel's figure: still advised, with the reading not read named.
    let item = d14(Inv(Some(&s)), &pl1, Some(&limits(None, Some(4095.875))));
    assert_eq!(item.state, State::Advised, "{}", item.summary);
    assert!(
        item.missing
            .iter()
            .any(|m| m.starts_with("telemetry cpu.pl1.limit: 24 h")),
        "{:?}",
        item.missing
    );
    // Neither limit read: not "the register gave no value".
    let mut both = pl1.clone();
    both.not_read.push(unread_day("cpu.pl2.limit", "cpu/pkg0"));
    let item = d14(Inv(Some(&s)), &both, Some(&limits(None, None)));
    assert_eq!(item.state, State::InsufficientEvidence);
    assert_eq!(
        item.summary,
        "The newest readings of the processor's power limits could not be read, so they are not checked."
    );
    // Nothing read in the window: not "PawnIO recorded none", which stays for a store without any reading.
    let nothing = PowerLimitSummary {
        throttle_seconds: 0,
        ..limits(None, None)
    };
    assert_eq!(
        d14(Inv(Some(&s)), &none, Some(&nothing)).state,
        State::NotApplicable
    );
    let mut mask = both.clone();
    mask.not_read.push(unread_day("cpu.throttle", "cpu/pkg0"));
    let item = d14(Inv(Some(&s)), &mask, Some(&nothing));
    assert_eq!(item.state, State::InsufficientEvidence, "{}", item.summary);
    assert!(!item.summary.contains("recorded none"), "{}", item.summary);
    assert_eq!(
        item.missing
            .iter()
            .filter(|m| m.contains("could not be read"))
            .count(),
        3,
        "{:?}",
        item.missing
    );
}

/// Item 558 (BC-3443): a read of the CPU telemetry that failed whole passes no graphics use and no power limit; D12
/// says that their use could not be read, never that it is not recorded yet, and D14 says that the power limits could
/// not be read, never that PawnIO recorded none.
#[test]
fn d12_and_d14_say_a_failed_read_could_not_be_read_not_that_nothing_is_recorded() {
    use crate::advice::inputs::NotRead;
    let failed = |metrics: &[&str]| Telemetry {
        not_read: metrics
            .iter()
            .map(|m| NotRead::read_error(m, "", "read: disk I/O error"))
            .collect(),
        ..ram(31_999_000_000)
    };
    let s = snap(APU_AND_CARD);
    let item = d12(Inv(Some(&s)), &failed(&["gpu.util.3d"]), &[]);
    assert_eq!(item.state, State::InsufficientEvidence, "{}", item.summary);
    assert!(
        item.summary
            .contains("some readings of their use could not be read")
            && !item.summary.contains("not recorded yet"),
        "{}",
        item.summary
    );
    assert!(
        item.missing
            .iter()
            .any(|m| m == "telemetry gpu.util.3d: could not be read (read: disk I/O error)"),
        "{:?}",
        item.missing
    );
    no_problems(&item);
    let s = snap(RAPTOR);
    let item = d14(Inv(Some(&s)), &failed(&D14_SERIES), None);
    assert_eq!(item.state, State::InsufficientEvidence, "{}", item.summary);
    assert_eq!(
        item.summary,
        "Readings of the processor's power-limit registers could not be read, so the power limits are not checked."
    );
    assert_eq!(item.missing.len(), 4, "{:?}", item.missing);
    no_problems(&item);
}
