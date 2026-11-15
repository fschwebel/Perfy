// Test fixtures use small constants, far from overflow.
#![allow(
    clippy::arithmetic_side_effects,
    clippy::indexing_slicing,
    clippy::unwrap_used
)]

//! 249 ADVICE-CONFIG: the workload rules read the configuration and the per-device data before advising. Each change
//! has the false-positive case that motivated it and its positive case.

use super::*;
use perfy_model::inventory::Item as InvItem;

/// 2026-10-04T12:00:00Z.
const NOW: i64 = 1_791_115_200;
const DAY: i64 = 86_400;

fn day(n: i64) -> Date {
    Date::of(Timestamp::from_secs(NOW - n * DAY))
}

fn gpu() -> ResourceRef {
    ResourceRef::new(ResourceKind::Gpu, "1002:7550")
}

fn cpu1t() -> ResourceRef {
    ResourceRef::new(ResourceKind::Cpu1T, "")
}

/// A day of `w` with `seconds`, all LIMITED, confidence 0.8.
fn agg(w: Workload, n: i64, seconds: u64) -> DayAggregate {
    DayAggregate {
        workload: w,
        day: day(n),
        seconds,
        confidence_sum: 0.8 * seconds as f64,
        confidence_n: seconds,
        states: vec![(State::Limited, seconds)],
        dominant: Vec::new(),
        on: Vec::new(),
        tags: Vec::new(),
    }
}

fn session(w: Workload, n: i64, seconds: u32, image: &str) -> SessionSummary {
    let start = Timestamp::from_secs(NOW - n * DAY);
    SessionSummary {
        workload: w,
        start,
        end: Timestamp::from_secs(NOW - n * DAY + i64::from(seconds)),
        seconds,
        limiters: Vec::new(),
        peaks: vec![(gpu(), 0.9)],
        means: Vec::new(),
        top: vec![(image.to_owned(), 0.6)],
        fps_p50: None,
        fps_p1: None,
    }
}

fn telemetry(days: Vec<DayAggregate>, sessions: Vec<SessionSummary>) -> WorkloadTelemetry {
    WorkloadTelemetry {
        days,
        sessions,
        versions: vec![1],
        ..WorkloadTelemetry::empty(
            Timestamp::from_secs(NOW - 30 * DAY),
            Timestamp::from_secs(NOW),
        )
    }
}

fn inventory(items: &[(&str, &str)]) -> Snapshot {
    let items = items
        .iter()
        .map(|(k, v)| InvItem::new(k, v).unwrap())
        .collect();
    Snapshot::new(Timestamp::from_secs(NOW), items).unwrap()
}

fn run_with(t: &WorkloadTelemetry, inv: Option<&Snapshot>) -> WorkloadAdvice {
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

fn find(a: &WorkloadAdvice, rule: RuleKey) -> Option<&TelemetryItem> {
    a.sections
        .iter()
        .flat_map(|s| s.items.iter())
        .chain(a.cross.iter())
        .find(|i| i.rule == rule)
}

/// Three days of gaming (one 3600 s session each, game.exe), each day changed by `f`.
fn games(f: impl Fn(&mut DayAggregate, &mut SessionSummary)) -> WorkloadTelemetry {
    let mut days = Vec::new();
    let mut sessions = Vec::new();
    for d in 0..3 {
        let mut a = agg(Workload::Game, d, 3600);
        let mut s = session(Workload::Game, d, 3600, "game.exe");
        f(&mut a, &mut s);
        days.push(a);
        sessions.push(s);
    }
    telemetry(days, sessions)
}

// --- GAME.ecores ----------------------------------------------------------------------------------------------

const HYBRID: &[(&str, &str)] = &[
    ("cpu.name", "13th Gen Intel(R) Core(TM) i9-13900K"),
    ("cpu.vendor", "GenuineIntel"),
    ("cpu.hybrid", "yes"),
    ("game_mode", "off"),
];

/// AR-09: the E-core tag on a game the GPU limited is no reason to act (the frames wait for the GPU, not for the
/// processor); with the processor limiting the frames the item is given, names the game and never says to keep the
/// game in the foreground (the tag counts foreground seconds already).
#[test]
fn game_ecores_needs_cpu_bound_frames_and_names_the_game() {
    let inv = inventory(HYBRID);
    let gpu_bound = games(|a, _| {
        a.tags.push((Tag::EcoreMisplaced, 900));
        a.dominant.push((gpu(), 3000));
    });
    assert!(find(&run_with(&gpu_bound, Some(&inv)), RuleKey::GameEcores).is_none());
    let cpu_bound = games(|a, s| {
        a.tags.push((Tag::EcoreMisplaced, 900));
        a.dominant.push((cpu1t(), 1200));
        s.limiters.push((cpu1t(), 1200));
    });
    let advice = run_with(&cpu_bound, Some(&inv));
    let item = find(&advice, RuleKey::GameEcores).expect("GAME.ecores");
    assert!(item.summary.contains("(game.exe)"), "{}", item.summary);
    let steps = item.actions.join(" ");
    assert!(!steps.contains("foreground"), "{steps}");
    assert!(steps.contains("Game Mode"), "{steps}");
}

// --- GAME.vsync -----------------------------------------------------------------------------------------------

/// AR-06: a 144 Hz VRR display with a game at 72 fps reads as frames held to every second refresh, yet the display
/// follows the frame rate: no item. Outside the range (a 60 Hz display without VRR) the item stays, with the step of
/// what limited the frames.
#[test]
fn game_vsync_is_quiet_inside_the_vrr_range_and_splits_its_step() {
    let vrr = inventory(&[
        ("display.0.mode", "2560x1440 144.00 Hz"),
        ("display.0.vrr", "48-144 Hz"),
    ]);
    let quantised = |fps: f64, cpu: bool| {
        games(move |a, s| {
            a.tags.push((Tag::VsyncQuantised, 1800));
            if cpu {
                a.dominant.push((cpu1t(), 2400));
            } else {
                a.dominant.push((gpu(), 2400));
            }
            s.fps_p50 = Some(fps);
        })
    };
    assert!(
        find(
            &run_with(&quantised(72.0, false), Some(&vrr)),
            RuleKey::GameVsync
        )
        .is_none()
    );
    let fixed = inventory(&[
        ("display.0.mode", "1920x1080 60.00 Hz"),
        ("display.0.vrr", "not advertised"),
    ]);
    let advice = run_with(&quantised(30.0, false), Some(&fixed));
    let item = find(&advice, RuleKey::GameVsync).expect("GAME.vsync");
    let steps = item.actions.join(" ");
    assert!(steps.contains("Lower the graphics settings"), "{steps}");
    assert!(!steps.contains("variable refresh"), "{steps}");
    let advice = run_with(&quantised(30.0, true), Some(&fixed));
    let steps = find(&advice, RuleKey::GameVsync)
        .expect("GAME.vsync")
        .actions
        .join(" ");
    assert!(steps.contains("graphics settings do not help"), "{steps}");
    assert!(!steps.contains("Lower the graphics settings"), "{steps}");
    // A VRR display below its range: turn VRR on first.
    let advice = run_with(&quantised(40.0, false), Some(&vrr));
    let item = find(&advice, RuleKey::GameVsync).expect("GAME.vsync");
    assert!(
        item.actions[0].contains("variable refresh"),
        "{:?}",
        item.actions
    );
}

// --- GAME.vram ------------------------------------------------------------------------------------------------

/// AR-09: the purchase used the AI classes (24/32/48 GB) for a game; a game that needs 13.8 GiB gets the 16 GB class.
/// Without `vram_full` seconds the summary says "under pressure", not "full".
#[test]
fn game_vram_uses_the_gaming_classes_and_says_under_pressure_without_full_seconds() {
    let vram = ResourceRef::new(ResourceKind::Vram, "1002:7550");
    let mut t = games(|a, _| {
        a.on.push((vram.clone(), 900));
        a.tags.push((Tag::Spill, 300));
    });
    let peak = 12 * GIB;
    t.game_vram = vec![GameVram {
        image: "game.exe".to_owned(),
        peaks: Peaks::of(&[
            (Timestamp::from_secs(NOW - DAY), peak),
            (Timestamp::from_secs(NOW - 2 * DAY), peak),
        ])
        .unwrap(),
    }];
    let inv = inventory(&[("gpu.0.kind", "discrete"), ("gpu.0.vram", "12 GiB")]);
    let advice = run_with(&t, Some(&inv));
    let item = find(&advice, RuleKey::GameVram).expect("GAME.vram");
    assert!(
        item.summary.contains("was under pressure"),
        "{}",
        item.summary
    );
    let purchase = item.purchase.as_ref().expect("purchase");
    assert!(
        purchase.text.contains("16 GB VRAM class"),
        "{}",
        purchase.text
    );
    // With full seconds, "was full".
    let mut full = t.clone();
    for d in &mut full.days {
        d.tags.push((Tag::VramFull, 600));
    }
    let advice = run_with(&full, Some(&inv));
    let item = find(&advice, RuleKey::GameVram).expect("GAME.vram");
    assert!(item.summary.contains("was full"), "{}", item.summary);
    assert_eq!(game_vram_class_gb(25.0 * GIB as f64), None);
}

// --- GAME.disk ------------------------------------------------------------------------------------------------

fn hard_disk() -> ResourceRef {
    ResourceRef::disk("WDC WD80EAAZ-00BXBB0", Some(Media::Hdd))
}

/// AR-09: stutter while loading with a hard disk somewhere in the PC gave "the hard disk limited the game in 0 %".
/// Without hard-disk seconds or the game's own reads on one, no item; with the game's reads on the hard disk, the item
/// says so without "0 %".
#[test]
fn game_disk_needs_the_hard_disk_to_limit_or_the_games_reads() {
    let stutter = games(|a, _| a.tags.push((Tag::StutterDisk, 120)));
    assert!(find(&run_with(&stutter, None), RuleKey::GameDisk).is_none());
    let mut reads = stutter.clone();
    reads.episodes = vec![EpisodeSummary {
        resource: hard_disk(),
        start: Timestamp::from_secs(NOW - DAY),
        end: Timestamp::from_secs(NOW - DAY + 120),
        sustained: false,
        tags: Tags::default(),
        workload: Some(Workload::Game),
        top: vec![("game.exe".to_owned(), 0.9)],
    }];
    let advice = run_with(&reads, None);
    let item = find(&advice, RuleKey::GameDisk).expect("GAME.disk");
    assert!(!item.summary.contains("0 %"), "{}", item.summary);
    assert!(
        item.summary.contains("read its data from a hard disk"),
        "{}",
        item.summary
    );
    let limited = games(|a, _| a.dominant.push((hard_disk(), 600)));
    let item = find(&run_with(&limited, None), RuleKey::GameDisk)
        .cloned()
        .expect("GAME.disk");
    assert!(
        item.summary.starts_with("The hard disk WDC WD80EAAZ"),
        "{}",
        item.summary
    );
}
