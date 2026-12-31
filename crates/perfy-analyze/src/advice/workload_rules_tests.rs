// Test fixtures use small constants, far from overflow.
#![allow(
    clippy::arithmetic_side_effects,
    clippy::indexing_slicing,
    clippy::unwrap_used
)]

use super::*;
use crate::advice::{Check, Item};

/// 2026-10-04T12:00:00Z.
const NOW: i64 = 1_791_115_200;
const DAY: i64 = 86_400;

fn day(n: i64) -> Date {
    Date::of(Timestamp::from_secs(NOW - n * DAY))
}

fn gpu() -> ResourceRef {
    ResourceRef::new(ResourceKind::Gpu, "1002:7550")
}

/// A day of `w` with `seconds`, everything LIMITED by `dominant` unless `capped` seconds are CAPPED.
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
        overlaps: None,
    }
}

fn session(w: Workload, n: i64, seconds: u32) -> SessionSummary {
    let start = Timestamp::from_secs(NOW - n * DAY);
    SessionSummary {
        workload: w,
        start,
        end: Timestamp::from_secs(NOW - n * DAY + i64::from(seconds)),
        seconds,
        limiters: Vec::new(),
        peaks: vec![(gpu(), 0.9)],
        means: Vec::new(),
        top: Vec::new(),
        fps_p50: None,
        fps_p1: None,
        game: None,
        fps_capped: None,
    }
}

fn telemetry(days: Vec<DayAggregate>, sessions: Vec<SessionSummary>) -> WorkloadTelemetry {
    WorkloadTelemetry {
        days,
        sessions,
        versions: vec![1],
        ..WorkloadTelemetry::empty(
            Timestamp::from_secs(NOW - 7 * DAY),
            Timestamp::from_secs(NOW),
        )
    }
}

fn run(t: &WorkloadTelemetry, day0: Option<&Advice>) -> WorkloadAdvice {
    evaluate(&WorkloadInputs {
        now: Timestamp::from_secs(NOW),
        telemetry: t,
        day0,
        inventory: None,
        facts: &PlatformFacts::builtin(),
        history: None,
        power_limits: None,
    })
}

fn day0(rule: RuleId, state: Day0State) -> Advice {
    Advice::new(
        day(0),
        None,
        vec![Item::new(rule, Check::DayZero, state, "fixture")],
    )
}

/// BC-3135: an advised day-0 item of `rule` that shows `actions` and waits for `after`.
fn day0_shown(rule: RuleId, actions: &[&str], after: &[RuleId]) -> Item {
    let mut i = Item::new(rule, Check::DayZero, Day0State::Advised, "fixture");
    i.actions = actions.iter().map(|a| (*a).to_owned()).collect();
    i.after = after.to_vec();
    i
}

/// D2's profile step and D4's WSL memory cap step, as rules.rs words them (BC-3135).
const D2_PROFILE_STEP: &str = "Enable the EXPO profile in the BIOS. The first boot may train memory for several minutes: do not power off.";
const D4_WSL_STEP: &str = "A WSL2 or Hyper-V virtual machine ran in the last 30 days: without a \
     %USERPROFILE%\\.wslconfig file, WSL2 may take up to half of the RAM. To cap it, create that file with a [wsl2] \
     section and a memory= line, then run wsl --shutdown.";

fn section(a: &WorkloadAdvice, w: Workload) -> &WorkloadSection {
    a.sections
        .iter()
        .find(|s| s.workload == w)
        .expect("section")
}

fn item(items: &[TelemetryItem], rule: RuleKey) -> Option<&TelemetryItem> {
    items.iter().find(|i| i.rule == rule)
}

/// GAME days where the GPU is dominant in `gpu_share` of 3600 s per day, over `n` days with one session each.
fn gpu_bound_games(n: i64, gpu_share: f64) -> WorkloadTelemetry {
    let mut days = Vec::new();
    let mut sessions = Vec::new();
    for d in 0..n {
        let mut a = agg(Workload::Game, d, 3600);
        a.dominant.push((gpu(), (3600.0 * gpu_share) as u64));
        days.push(a);
        // Item 408 (BC-3155): the session's own GPU-bound seconds, as the days', for the per-game bound.
        let mut s = session(Workload::Game, d, 3600);
        s.limiters.push((gpu(), (3600.0 * gpu_share) as u32));
        sessions.push(s);
    }
    telemetry(days, sessions)
}

/// RD-08 (item 408): `t` with Windows running the display at `hz` in every GAME session.
fn running_at(t: &mut WorkloadTelemetry, hz: f64) {
    t.game_seconds.sessions = t
        .sessions
        .iter()
        .filter(|s| s.workload == Workload::Game)
        .map(|s| SessionReadings {
            start: s.start,
            refresh_hz: Some(hz),
            power: None,
            display: None,
        })
        .collect();
}

/// The rate of an inventory mode text (`2560x1440 144.00 Hz`).
fn mode_hz(mode: &str) -> f64 {
    mode.split_whitespace()
        .nth(1)
        .and_then(|h| h.parse().ok())
        .expect("a mode with its rate")
}

#[test]
fn game_needs_both_sessions_and_hours_while_build_needs_either() {
    let game = Minimum::of(Workload::Game).unwrap();
    assert!(!game.met(3, 2 * HOUR, 2));
    assert!(!game.met(2, 5 * HOUR, 2));
    assert!(game.met(3, 3 * HOUR, 2));
    let build = Minimum::of(Workload::Build).unwrap();
    assert!(build.met(10, 0, 2));
    assert!(build.met(1, 2 * HOUR, 2));
    assert!(!build.met(9, 2 * HOUR - 1, 2));
    assert_eq!(Minimum::of(Workload::Media), None);
    assert_eq!(build.text(Workload::Build), "≥ 10 builds or ≥ 2 h");
}

#[test]
fn below_the_minimum_items_are_low_early_signals_without_purchase() {
    let a = run(&gpu_bound_games(2, 0.8), None);
    let s = section(&a, Workload::Game);
    assert!(!s.minimum_met);
    let i = item(&s.items, RuleKey::GameGpu).expect("early GPU signal");
    assert_eq!(i.phase, Phase::EarlySignal);
    assert_eq!(i.confidence, ConfidenceClass::Low);
    assert_eq!(i.purchase, None);
    assert!(!i.actions.is_empty(), "free fixes stay visible");
}

#[test]
fn a_gpu_bound_game_gets_free_fixes_then_a_gpu_tier_with_its_ceiling() {
    // 247 (DEC-204): 45 fps on a 60 Hz display, the GPU limiting 80 % of the time: any faster card gives at most
    // 60 / 45 = 1.33 times the frame rate (the GPU's share alone would allow 5 times).
    let mut t = gpu_bound_games(3, 0.8);
    for s in &mut t.sessions {
        s.fps_p50 = Some(45.0);
    }
    let inv = perfy_model::inventory::Snapshot::new(
        Timestamp::from_secs(NOW),
        vec![perfy_model::inventory::Item::new("display.0.mode", "1920x1080 60.00 Hz").unwrap()],
    )
    .unwrap();
    let a = evaluate(&WorkloadInputs {
        now: Timestamp::from_secs(NOW),
        telemetry: &t,
        day0: None,
        inventory: Some(&inv),
        facts: &PlatformFacts::builtin(),
        history: None,
        power_limits: None,
    });
    let s = section(&a, Workload::Game);
    assert!(s.minimum_met);
    let i = item(&s.items, RuleKey::GameGpu).expect("GPU item");
    assert_eq!(i.phase, Phase::Advised);
    assert_eq!(i.confidence, ConfidenceClass::High);
    assert_eq!(i.cost(), Some(Cost::Free));
    let p = i.purchase.as_ref().expect("purchase");
    assert_eq!(p.status, PurchaseStatus::AfterFreeFixes);
    assert_eq!(p.text, "a higher GPU tier");
    assert!(
        i.ceiling.as_deref().unwrap().contains("(1.33 ×)"),
        "{:?}",
        i.ceiling
    );
}

/// REL-F16 (BC-3155): the headroom is one median over every game's capped time, so the item gives no gain from it (it
/// gave "at most about 82 % more frames per second (1.82 ×)").
#[test]
fn the_display_rule_suppresses_gpu_tier_advice_and_gives_no_headroom_figure() {
    let mut t = gpu_bound_games(3, 0.55);
    for d in &mut t.days {
        d.states = vec![(State::Capped, 1440), (State::Limited, 2160)];
    }
    t.headroom.push((Workload::Game, 0.45));
    let a = run(&t, None);
    let s = section(&a, Workload::Game);
    let d = item(&s.items, RuleKey::GameDisplay).expect("display item");
    assert_eq!(d.ceiling, None);
    assert!(!d.actions.is_empty(), "the step stays");
    // 247 (DEC-204): the display is an option, never the advice.
    assert_eq!(d.purchase, None);
    assert!(
        d.notes.iter().any(|n| n.starts_with(
            "An option, not advice: a display of 120 Hz or more with variable refresh"
        )),
        "{:?}",
        d.notes
    );
    assert!(item(&s.items, RuleKey::GameGpu).is_none());
}

/// D25 (DEC-135): the display item tells the headroom trend from the per-day medians.
#[test]
fn the_display_rule_tells_the_headroom_trend_of_the_per_day_medians() {
    let mut t = gpu_bound_games(3, 0.55);
    for d in &mut t.days {
        d.states = vec![(State::Capped, 1440), (State::Limited, 2160)];
    }
    t.headroom.push((Workload::Game, 0.45));
    t.headroom_days = [0.60, 0.55, 0.30, 0.25]
        .into_iter()
        .enumerate()
        .map(|(i, h)| crate::advice::workload_rules::HeadroomDay {
            workload: Workload::Game,
            day: Date::of(Timestamp::from_secs(NOW - (4 - i as i64) * DAY)),
            median: h,
            seconds: 3_600,
        })
        .collect();
    let a = run(&t, None);
    let s = section(&a, Workload::Game);
    let d = item(&s.items, RuleKey::GameDisplay).expect("display item");
    let note = d
        .notes
        .iter()
        .find(|n| n.starts_with("Trend of how much of each frame"))
        .expect("a headroom trend note");
    assert!(
        note.contains("capped: 60 % from")
            && note.contains(", 30 % from")
            && note.ends_with("falling."),
        "{note}"
    );
}

#[test]
fn without_headroom_the_display_rule_lists_the_missing_input() {
    let mut t = gpu_bound_games(3, 0.1);
    for d in &mut t.days {
        d.states = vec![(State::Capped, 2000), (State::Limited, 1600)];
    }
    let a = run(&t, None);
    let d = item(&section(&a, Workload::Game).items, RuleKey::GameDisplay).expect("display item");
    assert_eq!(d.purchase, None);
    assert!(d.missing.iter().any(|m| m.contains("label.headroom")));
    // Item 387 (BC-3122): the text rendering shows no confidence for an item that concludes nothing (it wrote
    // "confidence Low" there).
    assert_eq!(d.phase, Phase::InsufficientEvidence);
    let rendered = a.render();
    let line = rendered
        .lines()
        .find(|l| l.contains("GAME.display") && l.contains("insufficient evidence"))
        .expect("the display item's line");
    assert!(!line.contains("confidence"), "{line}");
}

/// AI sessions with MEM_BW ON in half of their seconds.
fn membw_ai() -> WorkloadTelemetry {
    let mut days = Vec::new();
    let mut sessions = Vec::new();
    for d in 0..3 {
        let mut a = agg(Workload::Ai, d, 1800);
        a.on.push((ResourceRef::new(ResourceKind::MemBw, ""), 900));
        days.push(a);
        sessions.push(session(Workload::Ai, d, 1800));
    }
    let mut t = telemetry(days, sessions);
    // 249: the AI process's memory in two sessions, which AI.vram sizes, so AI.membw names its purchase.
    let gib = 1u64 << 30;
    t.ai_placement = Some(AiPlacement {
        peak_bytes: 30 * gib,
        sessions: Peaks::of(&[
            (Timestamp::from_secs(NOW - DAY), 30 * gib),
            (Timestamp::from_secs(NOW - 2 * DAY), 30 * gib),
        ]),
        offload: None,
    });
    t
}

/// AI sessions with the whole model on the graphics card and part of it in system memory through the GPU
/// (`offload` in half of their seconds, 10 GiB non-local, no MEM_BW): no layer ran on the processor, so AI.vram sizes
/// the model from the AI process's GPU memory (D-12).
fn offload_ai() -> WorkloadTelemetry {
    let mut t = membw_ai();
    for d in &mut t.days {
        d.on.clear();
        d.tags.push((Tag::Offload, 900));
    }
    let gib = 1u64 << 30;
    if let Some(p) = &mut t.ai_placement {
        p.offload = Some((20 * gib, 10 * gib));
    }
    t
}

#[test]
fn ai_memory_bandwidth_purchase_waits_for_expo_while_d2_is_advised() {
    let advised = day0(RuleId::D2, Day0State::Advised);
    // D-12: with layers on the processor (MEM_BW) AI.vram gives no size, so AI.membw names no purchase.
    let a = run(&membw_ai(), Some(&advised));
    let i = item(&section(&a, Workload::Ai).items, RuleKey::AiMemBw).expect("MEM_BW item");
    assert_eq!(i.purchase, None);
    assert_eq!(i.after, ["D2"]);
    let a = run(&offload_ai(), Some(&advised));
    let i = item(&section(&a, Workload::Ai).items, RuleKey::AiMemBw).expect("offload item");
    assert_eq!(
        i.purchase.as_ref().unwrap().status,
        PurchaseStatus::Queued {
            // #113: without an inventory the platform is not known, so the title names no profile.
            behind: vec!["Memory profile".to_owned()]
        }
    );
    assert_eq!(i.after, ["D2"]);
    assert_eq!(
        i.confidence,
        ConfidenceClass::Medium,
        "MEM_BW is at most Medium"
    );
    // T4-03: without the modules' speeds (no inventory) no gain of the memory profile is given.
    assert_eq!(i.ceiling, None);
    // H1-18 (BC-1011): the BIOS update is not named while it is not advised.
    assert!(
        i.actions.iter().all(|x| !x.contains("BIOS")),
        "{:?}",
        i.actions
    );
    // BC-3135: the BIOS update is named when Memory profile waits for it (its `after`, which the day-0 evaluation sets
    // while BIOS update is advised), with the step Memory profile shows.
    let both = Advice::new(
        day(0),
        None,
        vec![
            Item::new(RuleId::D1, Check::DayZero, Day0State::Advised, "fixture"),
            day0_shown(RuleId::D2, &[D2_PROFILE_STEP], &[RuleId::D1]),
        ],
    );
    let a = run(&membw_ai(), Some(&both));
    let i = item(&section(&a, Workload::Ai).items, RuleKey::AiMemBw).unwrap();
    assert!(
        i.actions
            .iter()
            .any(|x| x
                == "Then enable the memory profile (see Memory profile), after the BIOS update."),
        "{:?}",
        i.actions
    );
    let done = day0(RuleId::D2, Day0State::Ok);
    let a = run(&offload_ai(), Some(&done));
    let i = item(&section(&a, Workload::Ai).items, RuleKey::AiMemBw).unwrap();
    assert_eq!(
        i.purchase.as_ref().unwrap().status,
        PurchaseStatus::AfterFreeFixes
    );
    assert!(i.after.is_empty());
}

/// `run` with an inventory of `items`.
fn run_on(t: &WorkloadTelemetry, day0: Option<&Advice>, items: &[(&str, &str)]) -> WorkloadAdvice {
    let items = items
        .iter()
        .map(|(k, v)| perfy_model::inventory::Item::new(k, v).unwrap())
        .collect();
    let inv = Snapshot::new(Timestamp::from_secs(NOW), items).unwrap();
    evaluate(&WorkloadInputs {
        now: Timestamp::from_secs(NOW),
        telemetry: t,
        day0,
        inventory: Some(&inv),
        facts: &PlatformFacts::builtin(),
        history: None,
        power_limits: None,
    })
}

/// Two modules of `part` at `configured`, on channels A and B, and a 16 GiB discrete card.
fn kit(part: &'static str, configured: &'static str) -> Vec<(&'static str, &'static str)> {
    vec![
        ("memory.0.bank", "P0 CHANNEL A"),
        ("memory.0.configured_speed", configured),
        ("memory.0.part_number", part),
        ("memory.1.bank", "P0 CHANNEL B"),
        ("memory.1.configured_speed", configured),
        ("memory.1.part_number", part),
        ("memory.count", "2"),
        ("gpu.0.kind", "discrete"),
        ("gpu.0.vram", "16 GiB"),
    ]
}

/// T4-03 (BC-3111): the memory profile's gain was 1.25 times for every kit (DDR5-6000 over 4800). A DDR5-5600 kit at
/// 4800 MT/s is 1.17 times as fast, and the gain follows: 50 % of the time limited, at most about 8 % more tokens per
/// second, not 11 %. Seen failing before the fix: "memory about 1.25 times as fast ... (1.11 ×)".
#[test]
fn the_memory_profile_gain_follows_the_kits_rated_speed() {
    // BC-3135: Memory profile shows its profile step.
    let advised = Advice::new(
        day(0),
        None,
        vec![day0_shown(RuleId::D2, &[D2_PROFILE_STEP], &[])],
    );
    let a = run_on(
        &membw_ai(),
        Some(&advised),
        &kit("CMK32GX5M2B5600C36", "4800 MT/s"),
    );
    let i = item(&section(&a, Workload::Ai).items, RuleKey::AiMemBw).expect("AI.membw");
    let ceiling = i.ceiling.as_deref().unwrap_or_default();
    assert!(
        ceiling.starts_with(
            "With the memory profile (memory from 4800 to 5600 MT/s, about 1.17 times as fast): at most about 8 % \
             more tokens per second (1.08 ×)"
        ),
        "{ceiling}"
    );
    let a = run_on(
        &membw_ai(),
        Some(&advised),
        &kit("CMK32GX5M2B6000Z30", "4800 MT/s"),
    );
    let i = item(&section(&a, Workload::Ai).items, RuleKey::AiMemBw).expect("AI.membw");
    assert!(
        i.ceiling.as_deref().unwrap_or_default().contains("1.11 ×"),
        "{:?}",
        i.ceiling
    );
}

/// T4-01 (BC-3112): on a PC without a discrete GPU, inference on the processor got "Part of the model ran from system
/// memory", the comparison with graphics memory and a GPU layers step. It now says that the model ran on the processor
/// and gives the step that applies. Seen failing before the fix: the summary started "Part of the local AI model".
#[test]
fn a_model_on_a_pc_without_a_discrete_gpu_gets_the_processor_texts() {
    let integrated = [
        ("gpu.0.kind", "integrated"),
        ("memory.0.configured_speed", "4800 MT/s"),
    ];
    let a = run_on(&membw_ai(), None, &integrated);
    let i = item(&section(&a, Workload::Ai).items, RuleKey::AiMemBw).expect("AI.membw");
    assert_eq!(i.title(), MODEL_ON_PROCESSOR_TITLE);
    assert!(
        i.summary
            .starts_with("The local AI model ran on the processor from system memory"),
        "{}",
        i.summary
    );
    assert!(!i.summary.contains("graphics memory"), "{}", i.summary);
    assert_eq!(
        i.actions,
        ["Use a smaller quantisation: each token then reads less memory."]
    );
    assert_eq!(i.purchase, None);
    assert_eq!(a.wording_problems(), Vec::<String>::new());
    // With a discrete GPU, or without the adapters (no inventory), the general texts stay.
    let a = run_on(&membw_ai(), None, &kit("CMK32GX5M2B6000Z30", "4800 MT/s"));
    let i = item(&section(&a, Workload::Ai).items, RuleKey::AiMemBw).expect("AI.membw");
    assert!(
        i.summary.starts_with("Part of the local AI model"),
        "{}",
        i.summary
    );
    let a = run(&membw_ai(), None);
    let i = item(&section(&a, Workload::Ai).items, RuleKey::AiMemBw).expect("AI.membw");
    assert!(
        i.summary.starts_with("Part of the local AI model"),
        "{}",
        i.summary
    );
}

/// The AI process's GPU memory peaked at `peak` GiB in two sessions, without offload medians.
fn peaked(t: &mut WorkloadTelemetry, peak: u64) {
    let gib = 1u64 << 30;
    t.ai_placement = Some(AiPlacement {
        peak_bytes: peak * gib,
        sessions: Peaks::of(&[
            (Timestamp::from_secs(NOW - DAY), peak * gib),
            (Timestamp::from_secs(NOW - 2 * DAY), peak * gib),
        ]),
        offload: None,
    });
}

/// T4-02 (BC-3112): MEM_BW means that the AI process's threads ran layers on the processor, outside the GPU memory the
/// model's size is read from. A 4 GiB GPU part on a 16 GiB card was "needs about 4.6 GiB, fits: put every layer on
/// the graphics card"; now no size is concluded and the step fills the graphics memory. Seen failing before the fix:
/// the first step was "Put every layer of the model on the graphics card ...".
#[test]
fn layers_on_the_processor_leave_the_models_size_unknown() {
    let mut t = membw_ai();
    peaked(&mut t, 4);
    let a = run_on(&t, None, &kit("CMK32GX5M2B6000Z30", "4800 MT/s"));
    let i = item(&section(&a, Workload::Ai).items, RuleKey::AiMemBw).expect("AI.membw");
    assert!(
        i.actions[0].starts_with("Raise the runtime's GPU layers setting")
            && i.actions[0].contains("until the graphics memory is nearly full"),
        "{:?}",
        i.actions
    );
    assert!(
        i.evidence
            .iter()
            .any(|e| e.value.contains("the model's full size is not known")),
        "{:?}",
        i.evidence
    );
    assert_eq!(i.purchase, None);
}

/// T4-02, D-12 (BC-3112): with layers on the processor the AI process's GPU memory is only part of the model. AI.vram
/// gave "a GPU of at least the 48 GB VRAM class" for a 34.5 GiB part, a class that can still be too small; it now
/// gives no graphics card size and says why, whether the part fits in the card or not. Without layers on the processor
/// the size stands, and a part above every class still says that there is nothing to buy. Seen failing before the
/// change: the 34.5 GiB part gave the "at least the 48 GB" purchase.
#[test]
fn ai_vram_gives_no_card_size_while_layers_ran_on_the_processor() {
    let vram = ResourceRef::new(ResourceKind::Vram, "1002:7550");
    let with_vram = |mut t: WorkloadTelemetry| {
        for d in &mut t.days {
            d.on.push((vram.clone(), 900));
        }
        t
    };
    let inv = kit("CMK32GX5M2B6000Z30", "4800 MT/s");
    let ai_vram = |t: &WorkloadTelemetry| {
        let a = run_on(t, None, &inv);
        assert_eq!(a.wording_problems(), Vec::<String>::new());
        item(&section(&a, Workload::Ai).items, RuleKey::AiVram)
            .cloned()
            .expect("AI.vram")
    };
    let no_size = |gib: &str| {
        format!(
            "No graphics card size is given: the AI process held {gib} of graphics memory in a typical session, but \
             part of the model ran on the processor, and Perfy does not measure that part."
        )
    };
    // 34.5 GiB needed, above the 16 GiB card.
    let t = with_vram(membw_ai());
    let v = ai_vram(&t);
    assert_eq!(v.purchase, None);
    assert!(v.notes.contains(&no_size("30.0 GiB")), "{:?}", v.notes);
    // 11.5 GiB needed, within the card: no fit concluded either.
    let mut small = t.clone();
    peaked(&mut small, 10);
    let v = ai_vram(&small);
    assert_eq!(v.purchase, None);
    assert!(v.notes.contains(&no_size("10.0 GiB")), "{:?}", v.notes);
    assert!(
        v.notes.iter().all(|n| !n.contains("which fits")),
        "{:?}",
        v.notes
    );
    // Without layers on the processor the size is the model's.
    let v = ai_vram(&with_vram(offload_ai()));
    let p = v.purchase.as_ref().expect("a size");
    assert!(
        p.text
            .starts_with("a GPU of the 48 GB VRAM class: the model needs about 34.5 GiB"),
        "{}",
        p.text
    );
    // A part above every class: nothing to buy, with layers on the processor too.
    let mut huge = t.clone();
    peaked(&mut huge, 45);
    let v = ai_vram(&huge);
    assert_eq!(v.purchase, None);
    assert!(
        v.notes.iter().any(|n| n.starts_with(
            "No GPU purchase: the model needs more than about 51.7 GiB, more than the 48 GB class"
        )),
        "{:?}",
        v.notes
    );
}

/// REL-F01: the Commit pressure check's day-0 item over 7 days of recurring commit pressure (on 3 days, at an unchanged
/// limit) at a typical peak of `peak` with `ram` bytes of RAM and `limit` at that peak, with the page file `mode` and
/// `config` of the inventory, no WSL and no local AI in the labels; as the day-0 evaluation shows it: advised without
/// a step, it is information (ADVICE-ACTION).
fn commit_check(ram: u64, peak: u64, limit: u64, mode: &str, config: &str) -> Item {
    use crate::advice::cause::EpisodeStats;
    use crate::advice::inputs::{CommitDetail, MemorySummary, Telemetry, WorkloadUse};
    let start = |n: i64| Timestamp::from_secs(NOW - n * DAY - 3_600);
    let t = Telemetry {
        memory: Some(MemorySummary {
            from: Timestamp::from_secs(NOW - 7 * DAY),
            to: Timestamp::from_secs(NOW),
            seconds: 7 * 86_400,
            ram_bytes: ram,
            commit_peak_bytes: peak,
            commit_limit_at_peak_bytes: limit,
            peak_days: 3,
            peak_days_not_checked: 0,
            peak_seconds_unreadable: 0,
            peak_holder: None,
            commit_high_seconds: 3_600,
            commit_high_not_checked: 0,
            stress: None,
            available_min_bytes: Some(ram / 4),
            physical_pressure_seconds: 0,
            pagefile_usage_peak: Some(0.03),
            detail: CommitDetail {
                high_days: (1..=3).rev().map(|n| (day(n), 1_200)).collect(),
                episodes: EpisodeStats::of(&[
                    (start(3), 1_200),
                    (start(2), 1_200),
                    (start(1), 1_200),
                ]),
                flat_at_limit_seconds: 1_200,
                limit_high_max_bytes: limit,
                ..CommitDetail::default()
            },
        }),
        workload_use: Some(WorkloadUse::default()),
        ..Telemetry::default()
    };
    let inv = Snapshot::new(
        Timestamp::from_secs(NOW),
        vec![
            perfy_model::inventory::Item::new("pagefile.mode", mode).unwrap(),
            perfy_model::inventory::Item::new("pagefile.config", config).unwrap(),
            perfy_model::inventory::Item::new("wsl.config", "absent").unwrap(),
        ],
    )
    .unwrap();
    let mut item = crate::advice::rules::d4(Inv(Some(&inv)), &t);
    if item.advised_without_step() {
        item.state = Day0State::Ok;
    }
    item
}

/// The commit check advised with its page file size step: 81.94 GB of typical peak with 66.09 GB of RAM.
fn commit_check_with_a_size() -> Item {
    commit_check(
        66_090_000_000,
        81_940_000_000,
        82_250_000_000,
        "automatic",
        "?:\\pagefile.sys",
    )
}

/// REL-F01 (BC-3135), follow-the-advice: X.commit chains to the Commit pressure check's page file fix only while that
/// check shows its size step. Once the step is followed (its sizes in the inventory, the limit they give in the
/// telemetry) the check clears and X.commit no longer points to it; a check that found that no page file size clears
/// its finding (a typical peak of 1.75 times the RAM) gets no page file step from X.commit, whether it is advised with
/// other steps or shown as information. Seen failing before the fix: X.commit said "Apply the page file fix of the
/// Commit pressure check" beside a check advised without that step, and "Check that the page file is not turned off
/// or capped small" beside one that found that no size clears it.
#[test]
fn x_commit_chains_only_to_a_page_file_size_step_the_commit_check_shows() {
    let mut days = Vec::new();
    for d in 0..5 {
        let mut a = agg(Workload::Build, d, 3600);
        a.on.push((ResourceRef::new(ResourceKind::Commit, ""), 1800));
        days.push(a);
    }
    let t = telemetry(days, Vec::new());
    let gib = 1u64 << 30;
    let sized = commit_check_with_a_size();
    let followed = commit_check(
        66_090_000_000,
        81_940_000_000,
        66_090_000_000 + 29 * gib,
        "custom",
        "C:\\pagefile.sys 29696 59392",
    );
    let no_size = commit_check(
        32 * gib,
        56 * gib,
        59 * gib,
        "automatic",
        "?:\\pagefile.sys",
    );
    let mut no_size_advised = no_size.clone();
    no_size_advised.state = Day0State::Advised;
    assert_eq!(sized.state, Day0State::Advised, "{}", sized.summary);
    assert_eq!(followed.state, Day0State::Ok, "{}", followed.summary);
    assert_eq!(no_size.state, Day0State::Ok, "{}", no_size.summary);
    for (d4, mode, chained) in [
        (sized, "automatic", true),
        (followed, "custom", false),
        (no_size, "automatic", false),
        (no_size_advised, "automatic", false),
    ] {
        // What the check shows: its size step, or the note that no page file size clears its finding.
        let shows = d4
            .actions
            .iter()
            .any(|a| a.contains(" as the initial size"));
        let no_page_file_size = d4
            .notes
            .iter()
            .any(|n| n.starts_with("No page file up to the size of the RAM"));
        let advice = Advice::new(day(0), None, vec![d4]);
        let a = run_on(&t, Some(&advice), &[("pagefile.mode", mode)]);
        let c = item(&a.cross, RuleKey::CrossCommit).expect("commit item");
        let points = c
            .actions
            .iter()
            .any(|x| x.contains("page file fix of the Commit pressure check"));
        assert_eq!(
            (points, c.after == ["D4"]),
            (chained, chained),
            "{mode}: {:?} {:?}",
            c.actions,
            c.after
        );
        assert!(
            !points || shows,
            "a chain to a step the check does not show"
        );
        if no_page_file_size {
            assert!(
                c.actions.iter().all(|x| !x.contains("page file")),
                "{:?}",
                c.actions
            );
            assert!(
                c.notes.iter().any(|n| n
                    == "The Commit pressure check gives no page file size: by its last 7 days, a larger page file \
                        would not clear this."),
                "{:?}",
                c.notes
            );
            assert!(
                c.notes
                    .iter()
                    .all(|n| !n.contains("a larger page file raises it for free")),
                "{:?}",
                c.notes
            );
        }
    }
}

#[test]
fn commit_pressure_alone_never_leads_to_a_memory_purchase() {
    let mut days = Vec::new();
    for d in 0..5 {
        let mut a = agg(Workload::Build, d, 3600);
        a.on.push((ResourceRef::new(ResourceKind::Commit, ""), 1800));
        days.push(a);
    }
    let t = telemetry(days, Vec::new());
    // REL-F01: the check advised with its page file size step, which X.commit chains to.
    let d4 = Advice::new(day(0), None, vec![commit_check_with_a_size()]);
    let a = run(&t, Some(&d4));
    assert!(item(&a.cross, RuleKey::CrossMemory).is_none());
    let c = item(&a.cross, RuleKey::CrossCommit).expect("commit item");
    assert_eq!(c.purchase, None);
    assert_eq!(c.after, ["D4"]);
    assert_eq!(c.phase, Phase::Advised, "5 days with 30 min near the limit");
}

/// The data period lines of an item.
fn periods(i: &TelemetryItem) -> Vec<&str> {
    i.evidence
        .iter()
        .filter(|e| matches!(&e.source, crate::advice::Source::Telemetry(s) if s == "data period"))
        .map(|e| e.value.as_str())
        .collect()
}

/// LV-12 (BC-2883), DEC-213 (BC-2956): the commit item's share is of the whole use ("2.5 h of 15 h of use over 5
/// days"), as its data period names it, once; before, the share was of one workload's time while the period named
/// the whole use (live audit of 0.1.798, frame `r1-adv-04`).
#[test]
fn the_commit_items_share_and_data_period_are_of_the_whole_use() {
    let mut days = Vec::new();
    for d in 0..5 {
        let mut a = agg(Workload::Build, d, 3600);
        a.on.push((ResourceRef::new(ResourceKind::Commit, ""), 1800));
        days.push(a);
        days.push(agg(Workload::Game, d, 7200));
    }
    let a = run(&telemetry(days, Vec::new()), None);
    let c = item(&a.cross, RuleKey::CrossCommit).expect("commit item");
    let period = periods(c);
    assert!(
        c.summary
            .contains("in 2.5 h of 15 h of use over 5 days from 2026-09-30 to 2026-10-04 (by workload: compiling 100 %)")
            && period.len() == 1
            && period[0] == "15 h of use on 5 days, 2026-09-30 to 2026-10-04",
        "{} {period:?}",
        c.summary
    );
}

/// H1-06 (BC-1011): while the Commit pressure check is ok (no recurring pressure in its 7 days), the commit item does
/// not send the user to fixes that no card lists: it states its own step and says why no size is given.
#[test]
fn the_commit_item_does_not_point_to_the_commit_check_while_that_check_is_ok() {
    let mut days = Vec::new();
    for d in 10..15 {
        let mut a = agg(Workload::Build, d, 3600);
        a.on.push((ResourceRef::new(ResourceKind::Commit, ""), 1800));
        days.push(a);
    }
    let d4 = day0(RuleId::D4, Day0State::Ok);
    let a = run(&telemetry(days, Vec::new()), Some(&d4));
    let c = item(&a.cross, RuleKey::CrossCommit).expect("commit item");
    assert!(c.after.is_empty(), "{:?}", c.after);
    assert!(
        c.actions
            .iter()
            .all(|x| !x.contains("Commit pressure check")),
        "{:?}",
        c.actions
    );
    assert!(
        c.notes
            .iter()
            .any(|n| n.contains("advises no change for the last 7 days")),
        "{:?}",
        c.notes
    );
}

/// H1-05 (BC-1010): a 20-second workload's share does not make a cross item, and a short workload with a high share
/// does not outrank a long one.
#[test]
fn a_tiny_workload_gives_no_cross_item() {
    let mut vm = agg(Workload::Vm, 0, 20);
    vm.on.push((ResourceRef::new(ResourceKind::Commit, ""), 10));
    let mut other = agg(Workload::Other, 0, 120);
    other.on.push((ResourceRef::new(ResourceKind::Mem, ""), 30));
    let mut game = Vec::new();
    for d in 0..4 {
        let mut a = agg(Workload::Game, d, 10 * 3600);
        a.on.push((ResourceRef::new(ResourceKind::Mem, ""), 1440));
        game.push(a);
    }
    let mut days = vec![vm, other];
    days.extend(game);
    let a = run(&telemetry(days, Vec::new()), None);
    assert!(
        item(&a.cross, RuleKey::CrossCommit).is_none(),
        "{:?}",
        a.cross
    );
    assert!(
        item(&a.cross, RuleKey::CrossMemory).is_none(),
        "4 % of 40 h of gaming is below 5 %; the 2-minute workload does not count: {:?}",
        a.cross
    );
}

fn episodes(kind: ResourceKind, name: &str, tag: Tag, days: &[i64]) -> Vec<EpisodeSummary> {
    days.iter()
        .map(|d| EpisodeSummary {
            resource: ResourceRef {
                kind,
                name: name.to_owned(),
                // 249 (AR-08): the cross items read the episodes of their own device kind.
                media: match (kind, name) {
                    (ResourceKind::Disk, n) if n.contains("NVMe") => Some(Media::Nvme),
                    (ResourceKind::Disk, n) if n.contains("HDD") => Some(Media::Hdd),
                    _ => None,
                },
            },
            start: Timestamp::from_secs(NOW - d * DAY),
            end: Timestamp::from_secs(NOW - d * DAY + 60),
            sustained: true,
            tags: {
                let mut t = Tags::default();
                t.insert(tag);
                t
            },
            workload: None,
            top: Vec::new(),
        })
        .collect()
}

/// H1-05, H1-20, H1-21 (BC-1010, BC-1012): episode items need a few episodes, and stay early signals with confidence
/// Low until they recur (248, DEC-205: 3 days with 60 s or more of them, or one of 10 min); one write slowdown or one
/// slow Internet episode gives no item, and a disk is not called SMR without the facts file saying so.
#[test]
fn episode_items_need_several_episodes_on_several_days() {
    let base = || telemetry(vec![agg(Workload::Other, 0, 3600)], Vec::new());
    let mut t = base();
    t.episodes = episodes(
        ResourceKind::Disk,
        "Fixture NVMe",
        Tag::NvmeThermal,
        &[0, 0, 0],
    );
    let a = run(&t, None);
    let n = item(&a.cross, RuleKey::CrossNvme).expect("NVMe item");
    assert_eq!(
        (n.phase, n.confidence),
        (Phase::EarlySignal, ConfidenceClass::Low)
    );
    // T4-50: below the recurrence the reason is the recurrence's text, which counts the episodes and days once.
    assert!(
        n.summary
            .contains("Confidence low: not enough for advice: 3 times on 1 day ("),
        "{}",
        n.summary
    );
    t.episodes = episodes(
        ResourceKind::Disk,
        "Fixture NVMe",
        Tag::NvmeThermal,
        &[0, 1, 1],
    );
    let a = run(&t, None);
    let n = item(&a.cross, RuleKey::CrossNvme).expect("NVMe");
    assert_eq!(n.phase, Phase::EarlySignal, "two days of the three needed");
    assert!(
        n.summary
            .contains("advice needs 60 s or more on each of 3 days, or one episode of 10 min"),
        "{}",
        n.summary
    );
    t.episodes = episodes(
        ResourceKind::Disk,
        "Fixture NVMe",
        Tag::NvmeThermal,
        &[0, 1, 2],
    );
    let a = run(&t, None);
    assert_eq!(
        item(&a.cross, RuleKey::CrossNvme).expect("NVMe").phase,
        Phase::Advised
    );

    let mut t = base();
    t.episodes = episodes(ResourceKind::Disk, "Fixture HDD", Tag::SmrCliff, &[0]);
    assert!(
        item(&run(&t, None).cross, RuleKey::CrossHdd).is_none(),
        "one episode"
    );
    t.episodes = episodes(ResourceKind::Disk, "Fixture HDD", Tag::SmrCliff, &[0, 2]);
    let a = run(&t, None);
    let h = item(&a.cross, RuleKey::CrossHdd).expect("HDD item");
    // 249 (AR-08): a disk the facts file does not name SMR is information without a purchase, recurring or not.
    assert_eq!(
        (h.phase, h.purchase.is_none()),
        (Phase::Ok, true),
        "no SMR fact"
    );
    // 248 (DEC-205): one sustained slowdown of 10 min recurs on its own.
    t.episodes[1].end = Timestamp::from_secs(NOW - 2 * DAY + 600);
    let a = run(&t, None);
    let h = item(&a.cross, RuleKey::CrossHdd).expect("HDD item");
    assert_eq!(h.phase, Phase::Ok, "one sustained episode, no SMR fact");
    assert!(!h.summary.contains("SMR"), "{}", h.summary);
    assert!(h.actions.is_empty(), "{:?}", h.actions);
    assert!(h.purchase.is_none());

    let mut t = base();
    t.episodes = episodes(ResourceKind::Net, "wired", Tag::WanBound, &[0]);
    assert!(
        item(&run(&t, None).cross, RuleKey::CrossNetwork).is_none(),
        "the Internet limit alone"
    );
    let mut eps = episodes(ResourceKind::Net, "Wi-Fi", Tag::WifiDegraded, &[0, 1, 2]);
    eps.extend(episodes(ResourceKind::Net, "Wi-Fi", Tag::WanBound, &[3]));
    t.episodes = eps;
    let a = run(&t, None);
    let w = item(&a.cross, RuleKey::CrossNetwork).expect("Wi-Fi item");
    assert_eq!(w.phase, Phase::Advised);
    assert!(
        w.notes
            .iter()
            .any(|n| n.contains("Internet connection itself")),
        "{:?}",
        w.notes
    );
}

/// D-13 (T4-48): X.nvme offers a low-cost M.2 heatsink after its free step (check for one, and fit the board's if it is
/// unused), for the drive or for each drive that has none; the item stays free, its step first. On a laptop (BC-2947)
/// and in an early signal it offers none. Seen failing before the change: the advised item had no purchase.
#[test]
fn x_nvme_offers_a_heatsink_after_its_free_step() {
    let heatsink = |text: &str| Purchase {
        text: text.to_owned(),
        cost: Cost::Low,
        status: PurchaseStatus::AfterFreeFixes,
    };
    let mut t = telemetry(vec![agg(Workload::Other, 0, 3600)], Vec::new());
    t.episodes = episodes(
        ResourceKind::Disk,
        "Fixture NVMe",
        Tag::NvmeThermal,
        &[0, 1, 2],
    );
    let a = run(&t, None);
    let n = item(&a.cross, RuleKey::CrossNvme).expect("NVMe");
    assert_eq!(n.phase, Phase::Advised);
    assert_eq!(n.cost(), Some(Cost::Free), "the free step comes first");
    assert_eq!(
        n.purchase,
        Some(heatsink(
            "an M.2 heatsink for the drive, if it has none (many boards include one for each M.2 slot)"
        ))
    );
    assert_eq!(a.wording_problems(), Vec::<String>::new());
    let mut two = t.clone();
    two.episodes.extend(episodes(
        ResourceKind::Disk,
        "Other NVMe",
        Tag::NvmeThermal,
        &[0, 1, 2],
    ));
    let a = run(&two, None);
    assert_eq!(
        item(&a.cross, RuleKey::CrossNvme)
            .expect("NVMe")
            .purchase
            .clone(),
        Some(heatsink(
            "an M.2 heatsink for each drive that has none (many boards include one for each M.2 slot)"
        ))
    );
    // A laptop: no room for one is assumed.
    let a = run_on(&t, None, &[("system.lid", "yes")]);
    let n = item(&a.cross, RuleKey::CrossNvme).expect("NVMe");
    assert_eq!((n.phase, &n.purchase), (Phase::Advised, &None));
    // An early signal: the purchase waits.
    t.episodes = episodes(
        ResourceKind::Disk,
        "Fixture NVMe",
        Tag::NvmeThermal,
        &[0, 0, 0],
    );
    let a = run(&t, None);
    let n = item(&a.cross, RuleKey::CrossNvme).expect("NVMe");
    assert_eq!((n.phase, &n.purchase), (Phase::EarlySignal, &None));
    assert!(
        n.notes.iter().any(|x| x == PURCHASE_WAITS_EVIDENCE),
        "{:?}",
        n.notes
    );
}

/// H1-20: a disk the facts file lists as SMR with a rated workload gets the SMR cause and the rated-workload note. T4-11:
/// the maker's rating counts the data read and written, so the note compares both, not the writes alone.
#[test]
fn an_smr_fact_with_a_rated_workload_names_the_cause_and_the_rating() {
    let mut facts = PlatformFacts::none();
    facts.smr.push(crate::advice::facts::Fact::new(
        crate::advice::facts::SmrDrive {
            model: "Fixture HDD".to_owned(),
            rated_tb_per_year: Some(55),
        },
        day(0),
        "fixture manual",
        None,
    ));
    let mut t = telemetry(vec![agg(Workload::Other, 0, 3600)], Vec::new());
    t.episodes = episodes(ResourceKind::Disk, "Fixture HDD", Tag::SmrCliff, &[0, 2]);
    let a = evaluate(&WorkloadInputs {
        now: Timestamp::from_secs(NOW),
        telemetry: &t,
        day0: None,
        inventory: None,
        facts: &facts,
        history: None,
        power_limits: None,
    });
    let h = item(&a.cross, RuleKey::CrossHdd).expect("HDD item");
    assert!(h.summary.contains("SMR"), "{}", h.summary);
    assert!(
        h.notes
            .iter()
            .any(|n| n == "Compare the data the disk reads and writes in a year with its rated workload of 55 TB \
                           per year: the maker's rating counts both."),
        "{:?}",
        h.notes
    );
}

/// Item 387 (BC-3101): the hard disk write slowdown's move goes where the inventory shows a faster drive, as
/// GAME.disk's does; on a PC whose disks are all hard disks the step says one is needed first (it said "to an SSD"
/// whatever the inventory).
#[test]
fn the_hard_disk_move_follows_the_inventorys_disk_classes() {
    let mut t = telemetry(vec![agg(Workload::Other, 0, 3600)], Vec::new());
    t.episodes = episodes(ResourceKind::Disk, "Fixture HDD", Tag::SmrCliff, &[0, 2]);
    // An SMR disk of the facts file: the item gives its step (without the fact it is information without a step).
    let mut facts = PlatformFacts::none();
    facts.smr.push(crate::advice::facts::Fact::new(
        crate::advice::facts::SmrDrive {
            model: "Fixture HDD".to_owned(),
            rated_tb_per_year: None,
        },
        day(0),
        "fixture manual",
        None,
    ));
    let step = |classes: &[&str]| {
        let mut pairs: Vec<(String, String)> = Vec::new();
        // The first disk is the hard disk of the episodes; the others are the PC's other drives.
        for (i, c) in classes.iter().enumerate() {
            let model = if i == 0 {
                "Fixture HDD".to_owned()
            } else {
                format!("Disk {i}")
            };
            pairs.push((format!("disk.{i}.model"), model));
            pairs.push((format!("disk.{i}.class"), (*c).to_owned()));
        }
        let items = pairs
            .iter()
            .map(|(k, v)| perfy_model::inventory::Item::new(k, v).expect("item"))
            .collect();
        let inv = Snapshot::new(Timestamp::from_secs(NOW), items).expect("snapshot");
        let a = evaluate(&WorkloadInputs {
            now: Timestamp::from_secs(NOW),
            telemetry: &t,
            day0: None,
            inventory: Some(&inv),
            facts: &facts,
            history: None,
            power_limits: None,
        });
        item(&a.cross, RuleKey::CrossHdd)
            .and_then(|h| h.actions.first().cloned())
            .expect("a step")
    };
    assert_eq!(
        step(&["hdd", "hdd"]),
        "Move data that is written often or in long runs to an SSD. The PC has only hard disks, so this needs one \
         first: an NVMe drive if the board has a free M.2 slot, else a SATA SSD."
    );
    assert_eq!(
        step(&["hdd", "nvme"]),
        "Move data that is written often or in long runs to an NVMe drive with room for it."
    );
}

const GIB_U: u64 = 1 << 30;

/// Five AI days (or `days_with`, when more) with MEM ON 900 s on the most recent `days_with`; daily memory peaks of
/// 70, 60 and 150 GiB (the typical peak is the second-highest, 70 GiB: a need of 80.5 GiB). D-11: the RAM purchase
/// needs 6 such days (3 to advise the free steps, then 3 more).
fn memory_pressure(days_with: i64) -> WorkloadTelemetry {
    let mut days = Vec::new();
    for d in 0..days_with.max(5) {
        let mut a = agg(Workload::Ai, d, 3600);
        if d < days_with {
            a.on.push((ResourceRef::new(ResourceKind::Mem, ""), 900));
        }
        days.push(a);
    }
    let mut t = telemetry(days, Vec::new());
    t.memory_need = Peaks::of(&[
        (Timestamp::from_secs(NOW - DAY), 70 * GIB_U),
        (Timestamp::from_secs(NOW - 2 * DAY), 60 * GIB_U),
        (Timestamp::from_secs(NOW - 3 * DAY), 150 * GIB_U),
    ]);
    t
}

/// An inventory with `modules` × `gib` GiB of `kind` in `slots` slots, plus `extra` items.
fn memory_inventory(
    kind: &str,
    modules: u64,
    gib: u64,
    slots: u64,
    extra: &[(&str, &str)],
) -> perfy_model::inventory::Snapshot {
    let mut items = vec![
        perfy_model::inventory::Item::new("memory.slots", &slots.to_string()).unwrap(),
        perfy_model::inventory::Item::new("memory.count", &modules.to_string()).unwrap(),
    ];
    for i in 0..modules {
        items.push(perfy_model::inventory::Item::new(&format!("memory.{i}.type"), kind).unwrap());
        items.push(
            perfy_model::inventory::Item::new(&format!("memory.{i}.size"), &format!("{gib} GiB"))
                .unwrap(),
        );
    }
    for (k, v) in extra {
        items.push(perfy_model::inventory::Item::new(k, v).unwrap());
    }
    perfy_model::inventory::Snapshot::new(Timestamp::from_secs(NOW), items).unwrap()
}

/// The X.memory item of `t` on the inventory `inv` with `facts`.
fn memory_item(
    t: &WorkloadTelemetry,
    inv: &perfy_model::inventory::Snapshot,
    facts: &PlatformFacts,
) -> TelemetryItem {
    let a = evaluate(&WorkloadInputs {
        now: Timestamp::from_secs(NOW),
        telemetry: t,
        day0: None,
        inventory: Some(inv),
        facts,
        history: None,
        power_limits: None,
    });
    item(&a.cross, RuleKey::CrossMemory)
        .cloned()
        .expect("memory item")
}

#[test]
fn a_memory_purchase_needs_six_days_and_waits_for_the_commit_fixes() {
    let a = run(&memory_pressure(2), None);
    let m = item(&a.cross, RuleKey::CrossMemory).expect("memory item");
    assert_eq!(m.phase, Phase::EarlySignal);
    assert_eq!(m.purchase, None);
    // D-11: below its recurrence the note names both waits.
    assert!(
        m.notes.iter().any(|n| n
            == "A RAM purchase needs memory running short on at least 3 days with 10 min or more (2 so far), and \
                then on 3 more days after the free steps are first advised."),
        "{:?}",
        m.notes
    );
    // BC-3135: the Commit pressure check shows a step that frees memory, which the purchase waits for.
    let d4 = Advice::new(
        day(0),
        None,
        vec![day0_shown(RuleId::D4, &[D4_WSL_STEP], &[])],
    );
    let inv = memory_inventory("DDR5", 2, 32, 4, &[]);
    let a = evaluate(&WorkloadInputs {
        now: Timestamp::from_secs(NOW),
        telemetry: &memory_pressure(6),
        day0: Some(&d4),
        inventory: Some(&inv),
        facts: &PlatformFacts::builtin(),
        history: None,
        power_limits: None,
    });
    let m = item(&a.cross, RuleKey::CrossMemory).unwrap();
    assert_eq!(m.phase, Phase::Advised);
    let p = m.purchase.as_ref().unwrap();
    // REL-F06 (BC-3151): without a kit size (it was "a 2 × 48 GB DDR5 kit").
    assert!(p.text.starts_with("more RAM: a DDR5 kit"), "{}", p.text);
    assert_eq!(
        p.status,
        PurchaseStatus::Queued {
            behind: vec!["Commit pressure".to_owned()]
        }
    );
}

/// D-11 (T4-35): the RAM purchase appeared with the free steps on the third day of memory shortage, so it could be
/// bought before a browser was closed. It now waits until memory still ran short on 3 days after the day the item
/// first met its recurrence (the free steps first advised), from the stored days alone; the free steps keep
/// appearing from the third day. Seen failing before the change: 3 days gave the 2 × 48 GB purchase.
#[test]
fn a_ram_purchase_waits_for_three_days_of_shortage_after_the_free_steps_were_first_advised() {
    let facts = PlatformFacts::builtin();
    let inv = memory_inventory("DDR5", 2, 32, 4, &[]);
    for (days, after) in [(3, 0), (4, 1), (5, 2)] {
        let m = memory_item(&memory_pressure(days), &inv, &facts);
        assert_eq!(m.phase, Phase::Advised, "{days} days: {m:?}");
        assert!(!m.actions.is_empty(), "{days} days: the free steps");
        assert_eq!(m.purchase, None, "{days} days");
        let waits = format!(
            "A RAM purchase waits until memory still runs short, 10 min or more a day, on 3 days after the free \
             steps were first advised ({after} so far)."
        );
        assert!(m.notes.contains(&waits), "{days} days: {:?}", m.notes);
        // The most recent `days` days ran short: the third oldest of them is the day the item first met its
        // recurrence.
        let first = day(days - 3);
        let line = format!(
            "{} with at least 10 min of it after {first}, the third such day",
            if after == 1 {
                "1 day".to_owned()
            } else {
                format!("{after} days")
            }
        );
        assert!(
            m.evidence.iter().any(|e| e.value == line),
            "{days} days: {:?}",
            m.evidence
        );
    }
    let m = memory_item(&memory_pressure(6), &inv, &facts);
    assert_eq!(m.phase, Phase::Advised);
    assert_eq!(
        m.purchase.as_ref().map(|p| (p.cost, p.status.clone())),
        Some((Cost::Medium, PurchaseStatus::AfterFreeFixes))
    );
    assert!(
        m.notes.iter().all(|n| !n.starts_with("A RAM purchase")),
        "{:?}",
        m.notes
    );
    assert_eq!(
        run(&memory_pressure(4), None).wording_problems(),
        Vec::<String>::new()
    );
}

/// D-11 with N4-DSR-F-01 (BC-2730): the 3 days after the free steps were first advised count without the seconds no
/// stress-tool check covered too: a purchase that has them only with those seconds is withheld, named as the early
/// signal names them, while the item stays advised (its own 3 days do not rest on them).
#[test]
fn a_ram_purchase_does_not_rest_on_days_not_checked_for_a_stress_tool() {
    let mut t = memory_pressure(6);
    t.cross_days = vec![CrossDay {
        unchecked: Unchecked {
            mem_on: 900,
            mem_hours: 1 << 20,
            ..Unchecked::default()
        },
        ..cross_day(0, Workload::Ai)
    }];
    let m = memory_item(
        &t,
        &memory_inventory("DDR5", 2, 32, 4, &[]),
        &PlatformFacts::builtin(),
    );
    assert_eq!(m.phase, Phase::Advised, "{m:?}");
    assert_eq!(m.purchase, None);
    assert!(
        m.notes.iter().any(|n| n
            == "No purchase: a stress tool may have run in the 1 hour not checked, and without their 15 min the \
                evidence does not suffice."),
        "{:?}",
        m.notes
    );
    assert!(
        m.evidence
            .iter()
            .any(|e| e.value == "memory short 15 min in 1 hour not checked for a stress tool"),
        "{:?}",
        m.evidence
    );
    // 120 s of that day not checked: it still has 10 min or more, and the purchase stays.
    t.cross_days[0].unchecked.mem_on = 120;
    let m = memory_item(
        &t,
        &memory_inventory("DDR5", 2, 32, 4, &[]),
        &PlatformFacts::builtin(),
    );
    assert!(m.purchase.is_some(), "{:?}", m.notes);
}

/// T4-35, T4-36: X.memory is a whole-PC item; its steps named "the workload", not where the largest users are shown,
/// nor background programs and those that start with Windows, and called the page file fix of the Commit pressure check
/// a way to free memory. T4-15, T4-16 (BC-3110): its ceiling assumed two channels as a reading, and gave no effect of
/// the fixes; with one module it is one channel.
#[test]
fn x_memory_steps_cover_the_whole_pc_and_its_ceiling_the_channels() {
    // BC-3135: the Commit pressure check shows a step that frees memory.
    let d4 = Advice::new(
        day(0),
        None,
        vec![day0_shown(RuleId::D4, &[D4_WSL_STEP], &[])],
    );
    let inv = memory_inventory(
        "DDR5",
        1,
        32,
        4,
        &[("memory.0.configured_speed", "4800 MT/s")],
    );
    let a = evaluate(&WorkloadInputs {
        now: Timestamp::from_secs(NOW),
        telemetry: &memory_pressure(3),
        day0: Some(&d4),
        inventory: Some(&inv),
        facts: &PlatformFacts::builtin(),
        history: None,
        power_limits: None,
    });
    let m = item(&a.cross, RuleKey::CrossMemory).expect("X.memory");
    let steps = m.actions.join(" ");
    for needed in [
        "the item's Cause line",
        "Task Manager (Ctrl+Shift+Esc, Processes, sorted by Memory)",
        "browser tabs and background programs",
        "Startup apps",
        "its page file size frees none",
    ] {
        assert!(steps.contains(needed), "{needed} missing in {steps}");
    }
    assert!(!steps.contains("the workload"), "{steps}");
    let ceiling = m.ceiling.as_deref().unwrap_or_default();
    assert!(
        ceiling.contains("at about 38.4 GB/s (4800 MT/s, one channel) every 10 GB of it limits the rate to about 4 \
                          tokens per second"),
        "{ceiling}"
    );
    assert!(
        ceiling.starts_with("Enough free memory stops the paging"),
        "{ceiling}"
    );
    assert_eq!(a.wording_problems(), Vec::<String>::new());
}

#[test]
fn free_fixes_rank_before_purchase_only_items() {
    let mut days = Vec::new();
    let mut sessions = Vec::new();
    for d in 0..3 {
        let mut a = agg(Workload::Ai, d, 3600);
        // GPU-bound with the model in VRAM (purchase only) and a VRAM spill item (free fixes first).
        a.dominant.push((gpu(), 3000));
        a.on.push((ResourceRef::new(ResourceKind::Vram, "1002:7550"), 100));
        a.tags.push((Tag::Generate, 3000));
        a.tags.push((Tag::VramBw, 2500));
        days.push(a);
        sessions.push(session(Workload::Ai, d, 3600));
    }
    let a = run(&telemetry(days, sessions), None);
    let items = &section(&a, Workload::Ai).items;
    // 247 (DEC-204): bandwidth-bound generation is information, without a purchase.
    let bw = item(items, RuleKey::AiBandwidth).expect("bandwidth item");
    assert!(bw.actions.is_empty());
    assert_eq!((bw.phase, bw.cost()), (Phase::Ok, None));
    let costs: Vec<u8> = items.iter().map(|i| i.cost_rank()).collect();
    let mut sorted = costs.clone();
    sorted.sort_unstable();
    assert_eq!(costs, sorted);
}

#[test]
fn an_encoder_limit_blocks_gpu_purchase_advice_in_vr() {
    let mut days = Vec::new();
    let mut sessions = Vec::new();
    for d in 0..2 {
        let mut a = agg(Workload::Vr, d, 3600);
        a.dominant.push((gpu(), 2400));
        a.tags.push((Tag::EncoderBound, 1200));
        days.push(a);
        sessions.push(session(Workload::Vr, d, 3600));
    }
    let a = run(&telemetry(days, sessions), None);
    let items = &section(&a, Workload::Vr).items;
    assert!(item(items, RuleKey::VrEncoder).is_some());
    let g = item(items, RuleKey::VrGpu).expect("VR GPU item");
    assert_eq!(g.purchase, None);
    assert!(
        items
            .iter()
            .all(|i| i.confidence <= ConfidenceClass::Medium)
    );
}

#[test]
fn vram_classes_round_up_and_stop_at_48_gb() {
    let gib = GIB as f64;
    assert_eq!(vram_class_gb(15.0 * gib), Some(24));
    assert_eq!(vram_class_gb(24.0 * gib), Some(24));
    assert_eq!(vram_class_gb(24.1 * gib), Some(32));
    assert_eq!(vram_class_gb(40.0 * gib), Some(48));
    assert_eq!(vram_class_gb(49.0 * gib), None);
}

#[test]
fn amdahl_ceilings_are_bounded_by_the_speed_up() {
    assert!((amdahl(0.0, 2.0) - 1.0).abs() < 1e-12);
    assert!((amdahl(1.0, 2.0) - 2.0).abs() < 1e-12);
    assert!((amdahl(0.5, 1.25) - 1.0 / (0.5 + 0.4)).abs() < 1e-12);
    assert!(amdahl(1.5, 3.0) <= 3.0, "x is clamped to 1");
}

#[test]
fn product_names_disappear_when_the_cpu_fact_expires() {
    let mut days = Vec::new();
    for d in 0..3 {
        let mut a = agg(Workload::Build, d, 3600);
        a.dominant
            .push((ResourceRef::new(ResourceKind::CpuAll, ""), 3000));
        days.push(a);
    }
    let t = telemetry(days, Vec::new());
    let snapshot = perfy_model::inventory::Snapshot::new(
        Timestamp::from_secs(NOW),
        vec![
            perfy_model::inventory::Item::new("cpu.name", "AMD Ryzen 9 9950X3D 16-Core Processor")
                .unwrap(),
        ],
    )
    .unwrap();
    let eval = |now: i64| {
        evaluate(&WorkloadInputs {
            now: Timestamp::from_secs(now),
            telemetry: &t,
            day0: None,
            inventory: Some(&snapshot),
            facts: &PlatformFacts::builtin(),
            history: None,
            power_limits: None,
        })
    };
    let valid = eval(NOW);
    let i = item(&section(&valid, Workload::Build).items, RuleKey::BuildCpu).unwrap();
    assert!(i.notes.iter().any(|n| n.contains("9950X3D2")));
    assert_eq!(i.sources.len(), 1);
    let expired = eval(NOW + 365 * DAY);
    let i = item(&section(&expired, Workload::Build).items, RuleKey::BuildCpu).unwrap();
    assert!(
        i.notes.iter().all(|n| !n.contains("9950X3D2")),
        "{:?}",
        i.notes
    );
    assert!(i.sources.is_empty());
}

#[test]
fn defender_share_is_weighted_by_session_length() {
    let mut a = session(Workload::Build, 0, 3000);
    a.top = vec![("MsMpEng.exe".to_owned(), 0.2)];
    let mut b = session(Workload::Build, 1, 1000);
    b.top = vec![("cl.exe".to_owned(), 0.9)];
    let share = image_share(&[&a, &b], "msmpeng.exe");
    assert!((share - 0.15).abs() < 1e-12);
}

#[test]
fn rendering_escapes_strings_from_the_data() {
    let mut t = gpu_bound_games(3, 0.8);
    for d in &mut t.days {
        d.dominant = vec![(ResourceRef::new(ResourceKind::Gpu, "evil\u{202e}\n"), 3000)];
    }
    let text = run(&t, None).render();
    assert!(text.contains("GPU evil\\u{202e}\\u{a}"), "{text}");
    assert!(!text.contains('\u{202e}'));
}

/// Review of item 623 (A-08): the plain text rounds its shares as the Advice page and `perfy report` do: the states add
/// up to 100 % (three thirds read 33.3 % three times), Limited is the sum of its limiters, a small share reads "under
/// 0.1 %" and one of zero has no entry.
#[test]
fn the_text_rounds_its_shares_as_the_advice_page_does() {
    let mut advice = run(&gpu_bound_games(3, 0.8), None);
    let sec = &mut advice.sections[0];
    sec.states = vec![
        (State::Limited, 0.6246),
        (State::Capped, 0.1877),
        (State::Unconstrained, 0.1877),
    ];
    sec.limiters = vec![
        (ResourceRef::new(ResourceKind::CpuAll, ""), 0.6243),
        (ResourceRef::new(ResourceKind::Cpu1T, ""), 0.0003),
        (ResourceRef::new(ResourceKind::Mem, ""), 0.0),
    ];
    let text = advice.render();
    let shares: Vec<&str> = text
        .lines()
        .filter(|l| l.starts_with("  States:") || l.starts_with("  Limiters"))
        .take(2)
        .collect();
    assert_eq!(
        shares,
        [
            "  States: LIMITED 62.4 %, CAPPED 18.8 %, UNCONSTRAINED 18.8 %",
            "  Limiters (dominant share): CPU_ALL 62.4 %, CPU_1T under 0.1 %",
        ]
    );
}

#[test]
fn a_display_of_120_hz_gets_the_frame_cap_fix_and_no_display_purchase() {
    let mut t = gpu_bound_games(3, 0.1);
    for d in &mut t.days {
        d.states = vec![(State::Capped, 2000), (State::Limited, 1600)];
    }
    t.headroom.push((Workload::Game, 0.4));
    running_at(&mut t, 144.0);
    let snapshot = |vrr: &str| {
        perfy_model::inventory::Snapshot::new(
            Timestamp::from_secs(NOW),
            vec![
                perfy_model::inventory::Item::new("display.0.mode", "2560x1440 144.00 Hz").unwrap(),
                perfy_model::inventory::Item::new("display.0.vrr", vrr).unwrap(),
            ],
        )
        .unwrap()
    };
    let eval = |s: &perfy_model::inventory::Snapshot| {
        evaluate(&WorkloadInputs {
            now: Timestamp::from_secs(NOW),
            telemetry: &t,
            day0: None,
            inventory: Some(s),
            facts: &PlatformFacts::builtin(),
            history: None,
            power_limits: None,
        })
    };
    // 384: with VRR the cap is raised to a few frames per second below the refresh, never removed (at the top of the
    // range the display leaves VRR); the step said "raise or remove that cap" on every display.
    let vrr = eval(&snapshot("48-144 Hz"));
    let d = item(&section(&vrr, Workload::Game).items, RuleKey::GameDisplay).unwrap();
    assert_eq!(d.purchase, None);
    assert!(
        d.actions[0]
            .contains("raise that cap to a few frames per second below 144 frames per second")
            && !d.actions[0].contains("remove"),
        "{:?}",
        d.actions
    );
    // 247 (DEC-204): a 144 Hz display without VRR is not advised a display either: the frame rate is unknown, so the
    // step is the same condition, and no display of 120 Hz or more is offered.
    let fixed = eval(&snapshot("not advertised"));
    let d = item(&section(&fixed, Workload::Game).items, RuleKey::GameDisplay).unwrap();
    assert_eq!(d.purchase, None);
    assert!(
        d.actions[0].contains("raise that cap to 144 frames per second or remove it"),
        "{:?}",
        d.actions
    );
    assert!(
        d.notes.iter().all(|n| !n.starts_with("An option")),
        "{:?}",
        d.notes
    );
}

/// GAME.display of three capped sessions at a median `fps` with headroom `h`, on a 144 Hz VRR display.
fn display_item(fps: Option<f64>, h: f64) -> TelemetryItem {
    display_item_on("2560x1440 144.00 Hz", "48-144 Hz", fps, h)
}

/// GAME.display of three capped sessions at a median `fps` with headroom `h`, on the display of `mode` and `vrr`
/// (inventory values).
fn display_item_on(mode: &str, vrr: &str, fps: Option<f64>, h: f64) -> TelemetryItem {
    let mut t = gpu_bound_games(3, 0.1);
    for d in &mut t.days {
        d.states = vec![(State::Capped, 2000), (State::Limited, 1600)];
    }
    for s in &mut t.sessions {
        s.fps_p50 = fps;
    }
    t.headroom.push((Workload::Game, h));
    running_at(&mut t, mode_hz(mode));
    let inv = perfy_model::inventory::Snapshot::new(
        Timestamp::from_secs(NOW),
        vec![
            perfy_model::inventory::Item::new("display.0.mode", mode).unwrap(),
            perfy_model::inventory::Item::new("display.0.vrr", vrr).unwrap(),
        ],
    )
    .unwrap();
    let a = evaluate(&WorkloadInputs {
        now: Timestamp::from_secs(NOW),
        telemetry: &t,
        day0: None,
        inventory: Some(&inv),
        facts: &PlatformFacts::builtin(),
        history: None,
        power_limits: None,
    });
    item(&section(&a, Workload::Game).items, RuleKey::GameDisplay)
        .expect("GAME.display")
        .clone()
}

/// H1-12 (BC-1014): a game at the refresh of a VRR display gets no step to raise the cap: nothing to change.
#[test]
fn a_game_at_the_refresh_of_a_vrr_display_gets_nothing_to_change() {
    let i = display_item(Some(141.0), 0.45);
    assert!(i.actions.is_empty(), "{:?}", i.actions);
    assert_eq!(i.purchase, None);
    assert_eq!(i.phase, Phase::Ok);
    assert!(
        i.notes
            .iter()
            .any(|n| n.contains(
                "141 frames per second with Windows running the display at 144 Hz), and the display has VRR"
            )),
        "{:?}",
        i.notes
    );
}

/// H1-12 (BC-1014): a game clearly below the refresh is told to raise the cap, with its frame rate. REL-F16 (BC-3155):
/// no gain is given (it was bounded by the refresh, 144 / 90 = 1.6, before the idle time of one median over every
/// game's capped time).
#[test]
fn a_game_below_the_refresh_gets_the_cap_step_without_a_figure() {
    let i = display_item(Some(90.0), 0.45);
    assert!(
        i.actions.first().is_some_and(|a| a.starts_with(
            "If the game or the graphics driver caps the frame rate below the display's 144 Hz, the rate Windows ran it at"
        ) && a
            .ends_with("the sessions ran at a median 90 frames per second.")),
        "{:?}",
        i.actions
    );
    assert_eq!(i.ceiling, None);
}

/// SPIN-CAP (DEC-150, the 2026-10-14 evidence): a game held at 60 fps by its cap on a 60 Hz display, with the GPU
/// idle 14 % of each frame. 247 (DEC-204, AR-05): vsync at the refresh is designed behaviour: information, with a
/// higher-refresh display as an option. REL-F16 (BC-3155): without the frame rate the PC could deliver.
#[test]
fn a_game_at_the_refresh_with_a_little_headroom_is_information_with_a_display_option() {
    let i = display_item_on("3840x2160 60.00 Hz", "not advertised", Some(60.0), 0.14);
    assert!(
        i.summary.contains(
            "held at about 60 frames per second by a frame cap or vsync at the display's refresh. Windows ran the \
             display at 60 Hz. Perfy"
        ) && !i.summary.contains("could deliver"),
        "{}",
        i.summary
    );
    assert_eq!(
        (i.phase, i.purchase.is_none(), i.actions.is_empty()),
        (Phase::Ok, true, true),
        "{i:?}"
    );
    assert!(
        i.notes
            .iter()
            .any(|n| n == "An option, not advice: a display of 120 Hz or more with variable refresh at 3840x2160."),
        "{:?}",
        i.notes
    );
    assert!(
        i.notes
            .iter()
            .any(|n| n.starts_with("Perfy did not read the highest refresh rate")),
        "{:?}",
        i.notes
    );
}

/// SPIN-CAP (DEC-150): with a gain below the minimum the card is close to its own limit: nothing to change.
#[test]
fn below_the_minimum_gain_the_display_rule_has_nothing_to_change() {
    let i = display_item_on("3840x2160 60.00 Hz", "not advertised", Some(60.0), 0.05);
    assert_eq!(
        (i.phase, i.purchase.is_none(), i.actions.is_empty()),
        (Phase::Ok, true, true),
        "{i:?}"
    );
    assert!(
        i.summary.contains("less than 10 % more frames per second"),
        "{}",
        i.summary
    );
    // N3S-F05: the idle share is stated as measured, not as a busy share of the card. 384: it is the idle share of the
    // busier of the GPU and the processor (label.rs `capped_test`), not the GPU's alone.
    assert!(
        i.summary.contains(
            "the busier of the graphics card and the processor was idle only about 5.0 % of each frame: the PC is \
             close to its own limit"
        ) && !i.summary.contains("was busy for about"),
        "{}",
        i.summary
    );
    assert_eq!(RuleKey::GameDisplay.title(), "Frame rate is capped");
    assert!(
        i.notes.iter().any(|n| n.starts_with("Nothing to change")),
        "{:?}",
        i.notes
    );
}

/// SPIN-CAP (DEC-150): a game at a median 60 fps on a 144 Hz display is told to raise or remove a cap below the
/// refresh, and no display is advised. 384: the median covers the sessions' uncapped time too, so the summary and the
/// step do not say that a frame cap held the game at 60 fps (they did), and the estimate is a bound for the capped
/// time.
#[test]
fn a_cap_below_the_refresh_is_raised_instead_of_buying_a_display() {
    let i = display_item_on("2560x1440 144.00 Hz", "not advertised", Some(60.0), 0.14);
    // REL-F16 (BC-3155): no frame rate from the headroom (it said "the PC could deliver at most about 70").
    assert!(
        i.summary.contains(
            "the sessions ran at a median 60 frames per second, below the display's refresh. Windows ran the \
             display at 144 Hz. Perfy"
        ) && !i.summary.contains("held at about"),
        "{}",
        i.summary
    );
    assert!(
        i.actions.first().is_some_and(|a| a.starts_with(
            "If the game or the graphics driver caps the frame rate below the display's 144 Hz, the rate Windows ran \
             it at, raise that cap to 144 frames per second or remove it"
        )),
        "{:?}",
        i.actions
    );
    assert_eq!(i.purchase, None);
}

/// GAME.display as [`display_item_on`], each session also carrying the median frame rate of its CAPPED seconds
/// (`capped`, D-15; `None`: a session stored before it).
fn capped_display_item(
    mode: &str,
    vrr: &str,
    fps: f64,
    capped: [Option<f64>; 3],
    h: f64,
) -> TelemetryItem {
    let mut t = gpu_bound_games(3, 0.1);
    for d in &mut t.days {
        d.states = vec![(State::Capped, 2000), (State::Limited, 1600)];
    }
    for (s, c) in t.sessions.iter_mut().zip(capped) {
        s.fps_p50 = Some(fps);
        s.fps_capped = c.map(|p50| CappedFps {
            seconds: 2000,
            p50: Some(p50),
        });
    }
    t.headroom.push((Workload::Game, h));
    running_at(&mut t, mode_hz(mode));
    let inv = perfy_model::inventory::Snapshot::new(
        Timestamp::from_secs(NOW),
        vec![
            perfy_model::inventory::Item::new("display.0.mode", mode).unwrap(),
            perfy_model::inventory::Item::new("display.0.vrr", vrr).unwrap(),
        ],
    )
    .unwrap();
    let a = evaluate(&WorkloadInputs {
        now: Timestamp::from_secs(NOW),
        telemetry: &t,
        day0: None,
        inventory: Some(&inv),
        facts: &PlatformFacts::builtin(),
        history: None,
        power_limits: None,
    });
    item(&section(&a, Workload::Game).items, RuleKey::GameDisplay)
        .expect("GAME.display")
        .clone()
}

/// D-15: the frame rate of the capped seconds decides and words the cap step: sessions at a median 100 fps whose
/// capped time ran at 60 fps on a 144 Hz display were told "if a cap holds the frame rate below the refresh" with the
/// 100 fps of their whole time; now the summary and the step name the cap at 60 fps. REL-F16 (BC-3155): no gain from
/// the headroom of every game's capped time.
#[test]
fn a_cap_below_the_refresh_names_the_capped_frame_rate() {
    let capped = [Some(60.0); 3];
    let i = capped_display_item("2560x1440 144.00 Hz", "not advertised", 100.0, capped, 0.14);
    assert!(
        i.summary.contains(
            ": in that time a frame cap or vsync held the game at a median 60 frames per second, below the \
             display's refresh. Windows ran the display at 144 Hz. Perfy"
        ),
        "{}",
        i.summary
    );
    assert_eq!(
        i.actions,
        [
            "Raise the frame cap that held the game at about 60 frames per second, in the game or the graphics driver, \
             to 144 Hz, or remove it."
        ]
    );
    assert_eq!(i.ceiling, None);
    assert!(
        i.evidence.iter().any(|e| e.source
            == crate::advice::Source::Telemetry("workload_session.fps_capped".to_owned())
            && e.value == "median 60 frames per second in the capped time of 3 sessions"),
        "{:?}",
        i.evidence
    );
    // A VRR display keeps the cap in its range.
    let i = capped_display_item("2560x1440 144.00 Hz", "48-144 Hz", 100.0, capped, 0.14);
    assert_eq!(
        i.actions,
        [
            "Raise the frame cap that held the game at about 60 frames per second, in the game or the graphics driver, \
             to a few frames per second below 144 Hz, which keeps the frame rate in the display's VRR range."
        ]
    );
}

/// D-15: sessions at a median 90 fps whose capped time ran at the 144 Hz refresh of a VRR display are the
/// recommended setup (nothing to change); the whole median put them below the refresh, with a cap step.
#[test]
fn the_capped_frame_rate_tells_a_game_at_the_refresh() {
    let i = capped_display_item(
        "2560x1440 144.00 Hz",
        "48-144 Hz",
        90.0,
        [Some(142.0); 3],
        0.45,
    );
    assert_eq!(
        (i.phase, i.actions.is_empty(), i.purchase.is_none()),
        (Phase::Ok, true, true),
        "{i:?}"
    );
    assert!(
        i.notes
            .iter()
            .any(|n| n.contains(
                "142 frames per second with Windows running the display at 144 Hz), and the display has VRR"
            )),
        "{:?}",
        i.notes
    );
}

/// D-15: a window holding a session stored before the capped frame rate keeps the sessions' whole median and the
/// conditional wording of 384 (the capped time of the older session was not measured).
#[test]
fn sessions_stored_before_the_capped_frame_rate_keep_the_whole_median() {
    let i = capped_display_item(
        "2560x1440 144.00 Hz",
        "not advertised",
        100.0,
        [Some(60.0), None, Some(60.0)],
        0.14,
    );
    assert!(
        i.summary.contains(
            "the sessions ran at a median 100 frames per second, below the display's refresh"
        ),
        "{}",
        i.summary
    );
    assert!(
        i.actions.first().is_some_and(
            |a| a.starts_with("If the game or the graphics driver caps the frame rate")
        ),
        "{:?}",
        i.actions
    );
}

/// H1-11 (BC-1015): a GPU idle 90 % of each frame did not promise ten times the frame rate, at most twice; REL-F16
/// (BC-3155): no figure from the headroom at all, whatever its value, and the steps stay.
#[test]
fn the_display_item_gives_no_gain_whatever_the_headroom() {
    for fps in [None, Some(40.0)] {
        let i = display_item(fps, 0.9);
        assert_eq!(i.ceiling, None, "{fps:?}");
        assert!(!i.actions.is_empty(), "{fps:?}");
        assert!(
            i.user_texts().iter().all(|x| !x.contains(" ×")),
            "{fps:?}: {:?}",
            i.user_texts()
        );
    }
}

/// DEC-99 item 5: the severity is the mean S̃ over the ON seconds of the sessions, each ON second weighing the
/// same; sessions stored before the freeze (no means) keep the mean of their peaks.
#[test]
fn severity_is_the_mean_score_over_on_seconds_with_the_peaks_as_fallback() {
    let score = |means: &[(f64, u32)]| {
        let mut t = gpu_bound_games(3, 0.8);
        for (s, m) in t.sessions.iter_mut().zip(means) {
            s.means = vec![(gpu(), m.0, m.1)];
        }
        let a = run(&t, None);
        item(&section(&a, Workload::Game).items, RuleKey::GameGpu)
            .expect("GPU item")
            .score
    };
    let peaks = score(&[]);
    let means = score(&[(0.8, 1000), (0.6, 3000), (0.65, 2000)]);
    let expected = (0.8 * 1000.0 + 0.6 * 3000.0 + 0.65 * 2000.0) / 6000.0;
    assert!(
        (means / peaks - expected / 0.9).abs() < 1e-9,
        "{means} {peaks}"
    );
}

#[test]
fn a_memory_purchase_names_the_boards_maximum_from_the_board_facts() {
    let t = memory_pressure(6);
    let snapshot = |manufacturer: &str, product: &str| {
        memory_inventory(
            "DDR5",
            2,
            32,
            4,
            &[
                ("board.manufacturer", manufacturer),
                ("board.product", product),
            ],
        )
    };
    let eval = |s: &perfy_model::inventory::Snapshot| {
        let a = evaluate(&WorkloadInputs {
            now: Timestamp::from_secs(NOW),
            telemetry: &t,
            day0: None,
            inventory: Some(s),
            facts: &PlatformFacts::builtin(),
            history: None,
            power_limits: None,
        });
        let m = item(&a.cross, RuleKey::CrossMemory).unwrap();
        (m.purchase.as_ref().unwrap().text.clone(), m.sources.clone())
    };
    let (text, sources) = eval(&snapshot(
        "Micro-Star International Co., Ltd.",
        "MPG X870E CARBON WIFI (MS-7E49)",
    ));
    assert!(
        text.ends_with("; the board takes at most 256 GiB"),
        "{text}"
    );
    assert!(
        sources
            .iter()
            .any(|s| s.starts_with("fact board memory: official MSI ")),
        "{sources:?}"
    );
    let (text, _) = eval(&snapshot("ASUSTeK COMPUTER INC.", "PRIME X999-NOT A BOARD"));
    assert!(!text.contains("the board takes at most"), "{text}");
}

/// ADV-H: an item tells the data it rests on and how its share moved over the stored days; a VRAM item adds the
/// peak by main process.
#[test]
fn items_carry_their_data_period_and_the_share_trend() {
    let mut t = gpu_bound_games(8, 0.0);
    for (i, d) in t.days.iter_mut().enumerate() {
        // `gpu_bound_games` counts days back from today: the first rows are the newest.
        let share = if i < 4 { 0.9 } else { 0.6 };
        d.dominant = vec![(gpu(), (3600.0 * share) as u64)];
    }
    let a = run(&t, None);
    let i = item(&section(&a, Workload::Game).items, RuleKey::GameGpu).expect("GPU item");
    let period = i
        .evidence
        .iter()
        .find(|e| {
            e.value
                .starts_with("8.0 h of gaming in 8 sessions on 8 days")
        })
        .expect("the data period");
    assert_eq!(
        period.source,
        crate::advice::Source::Telemetry("data period".to_owned())
    );
    let trend = i
        .notes
        .iter()
        .find(|n| n.starts_with("Trend:"))
        .expect("a trend");
    assert!(trend.contains("GPU limit 60 % of gaming time"), "{trend}");
    assert!(
        trend.contains("90 % from") && trend.ends_with("rising."),
        "{trend}"
    );
    // Cross-workload items name the window's data too.
    assert!(
        a.cross
            .iter()
            .all(|c| { c.evidence.iter().any(|e| e.value.contains(" of use on ")) })
    );
}

#[test]
fn the_vram_items_add_the_peak_by_main_process_when_the_collector_read_it() {
    let mut t = gpu_bound_games(3, 0.0);
    for d in &mut t.days {
        d.on = vec![(ResourceRef::new(ResourceKind::Vram, "1002:7550"), 900)];
        d.tags = vec![(Tag::Spill, 300)];
    }
    let history = crate::advice::workload_history::StoredHistory {
        vram_peaks: vec![crate::advice::workload_history::VramPeak {
            workload: Workload::Game,
            image: "game.exe".to_owned(),
            peak_bytes: 15 << 30,
            sessions: 3,
        }],
        x3d: None,
        game_listed: None,
    };
    let a = evaluate(&WorkloadInputs {
        now: Timestamp::from_secs(NOW),
        telemetry: &t,
        day0: None,
        inventory: None,
        facts: &PlatformFacts::builtin(),
        history: Some(&history),
        power_limits: None,
    });
    let i = item(&section(&a, Workload::Game).items, RuleKey::GameVram).expect("VRAM item");
    assert!(
        i.evidence.iter().any(|e| e.value
            == "peak dedicated VRAM of the graphics card (all programs) during the sessions, by their game: \
                game.exe 15.0 GiB in 3 sessions"),
        "{:?}",
        i.evidence
    );
    // Without the history there is no such line.
    let none = run(&t, None);
    let i = item(&section(&none, Workload::Game).items, RuleKey::GameVram).expect("VRAM item");
    assert!(!i.evidence.iter().any(|e| e.value.contains("by their game")));
}

/// LE-27 (BC-2641): a section's day count is the days its sessions ran on, next to their number: 14 AI sessions on
/// one day, with AI-labelled seconds on seven other days, read "14 sessions ... on 1 day"; without a stored session,
/// the labelled days.
#[test]
fn a_section_s_days_are_the_days_of_its_sessions() {
    let mut days: Vec<DayAggregate> = (1..8).map(|n| agg(Workload::Ai, n, 2)).collect();
    days.push(agg(Workload::Ai, 15, 2_800));
    let sessions = (0..14).map(|_| session(Workload::Ai, 15, 200)).collect();
    let a = run(&telemetry(days, sessions), None);
    let s = section(&a, Workload::Ai);
    assert_eq!((s.sessions, s.days), (14, 1));
    let media = vec![agg(Workload::Media, 1, 600), agg(Workload::Media, 2, 600)];
    let a = run(&telemetry(media, Vec::new()), None);
    assert_eq!(section(&a, Workload::Media).days, 2);
}

/// LE-27 (BC-2641, BC-322): an item's share and its data period name the same days: GAME-labelled seconds on two
/// days without a session do not make "over 5 days" in the summary next to "on 3 days" in the data period.
#[test]
fn an_item_s_share_and_its_data_period_name_the_same_days() {
    let mut t = gpu_bound_games(3, 0.9);
    t.days.push(agg(Workload::Game, 5, 2));
    t.days.push(agg(Workload::Game, 6, 2));
    let a = run(&t, None);
    let i = item(&section(&a, Workload::Game).items, RuleKey::GameGpu).expect("GPU item");
    let period = i
        .evidence
        .iter()
        .find(|e| e.source == crate::advice::Source::Telemetry("data period".to_owned()))
        .expect("the data period");
    assert!(
        i.summary.contains("of gaming over 3 days")
            && period.value.contains("in 3 sessions on 3 days"),
        "{} / {}",
        i.summary,
        period.value
    );
}

/// LE-27 (BC-2641, BC-322), DEC-213: the commit item's "of use over N days" counts the days of the whole use its data
/// period names (the labelled days), not those of one workload's sessions: BUILD-labelled seconds on two days without
/// a build count in both.
#[test]
fn the_commit_item_counts_the_days_its_data_period_names() {
    let mut days = Vec::new();
    let mut sessions = Vec::new();
    for d in 0..5 {
        let mut a = agg(Workload::Build, d, 3600);
        a.on.push((ResourceRef::new(ResourceKind::Commit, ""), 1800));
        days.push(a);
        sessions.push(session(Workload::Build, d, 3600));
    }
    days.push(agg(Workload::Build, 6, 2));
    days.push(agg(Workload::Build, 7, 2));
    let a = run(&telemetry(days, sessions), None);
    let c = item(&a.cross, RuleKey::CrossCommit).expect("commit item");
    let period = periods(c);
    assert!(
        c.summary.contains("of 5.0 h of use over 7 days")
            && period.len() == 1
            && period[0].starts_with("5.0 h of use on 7 days, "),
        "{} {period:?}",
        c.summary
    );
}

/// N4-ANL-04 (review probe P7, BC-2641): the cross items count the use without the stress-tool seconds (H1-04), and
/// so its days: five GAME days of 1 h with COMMIT on half of the time, and a sixth day with one GAME session of
/// FurMark only, read "5.0 h of use over 5 days", as the recurrence beside it does, and the data period names that
/// use before the window's; the GAME section still counts the six days of its sessions.
#[test]
fn a_day_of_stress_tool_sessions_only_is_no_day_of_the_cross_items() {
    let mut days = Vec::new();
    let mut sessions = Vec::new();
    for d in 1..=6 {
        let mut a = agg(Workload::Game, d, 3600);
        a.on.push((ResourceRef::new(ResourceKind::Commit, ""), 1800));
        days.push(a);
        sessions.push(session(Workload::Game, d, 3600));
    }
    let mut t = telemetry(days, sessions);
    t.stress_tools = vec!["furmark.exe".to_owned()];
    t.cross_days = vec![CrossDay {
        stress_seconds: 3600,
        stress_commit_on: 1800,
        ..cross_day(6, Workload::Game)
    }];
    let a = run(&t, None);
    let c = item(&a.cross, RuleKey::CrossCommit).expect("commit item");
    assert!(
        c.summary.contains("of 5.0 h of use over 5 days")
            && c.summary.contains("5 days with at least 10 min")
            && periods(c)
                == [
                    "5.0 h of use on 5 days, 2026-09-29 to 2026-10-03 (of 6.0 h of use on 6 days, 2026-09-28 to \
                     2026-10-03)"
                ],
        "{} {:?}",
        c.summary,
        periods(c)
    );
    assert_eq!(section(&a, Workload::Game).days, 6);
}

/// N4-DSR-D-04 (delta review probe `workload_probe.rs`, BC-2641): GAME sessions of FurMark only on days 1-3, and 800 s
/// of GAME seconds outside any session on each of days 4-6, half of them with COMMIT on. No session day has seconds
/// left without the stress-tool seconds, so the cross items take the days with seconds left, as without a stored
/// session: "40 min of use over 3 days". Before the fix the set was empty: "over 0 days".
#[test]
fn the_cross_items_keep_the_clean_days_when_no_session_day_has_clean_seconds() {
    let mut days = Vec::new();
    let mut sessions = Vec::new();
    let mut cross_days = Vec::new();
    for d in 1..=3 {
        let mut a = agg(Workload::Game, d, 3600);
        a.on.push((ResourceRef::new(ResourceKind::Commit, ""), 1800));
        days.push(a);
        sessions.push(session(Workload::Game, d, 3600));
        cross_days.push(CrossDay {
            stress_seconds: 3600,
            stress_commit_on: 1800,
            ..cross_day(d, Workload::Game)
        });
    }
    for d in 4..=6 {
        let mut a = agg(Workload::Game, d, 800);
        a.on.push((ResourceRef::new(ResourceKind::Commit, ""), 400));
        days.push(a);
    }
    let mut t = telemetry(days, sessions);
    t.stress_tools = vec!["furmark.exe".to_owned()];
    t.cross_days = cross_days;
    let a = run(&t, None);
    let c = item(&a.cross, RuleKey::CrossCommit).expect("commit item");
    assert!(
        c.summary.contains("of 40 min of use over 3 days"),
        "{}",
        c.summary
    );
}

// --- GAME.cpu1t (X3D-PLACEMENT) ---------------------------------------------------------------------------------

/// Three GAME days of 3600 s each, CPU_1T dominant in half of them, `x3d_misplaced` on `misplaced` s a day.
fn main_thread_games(misplaced: u64) -> WorkloadTelemetry {
    let mut days = Vec::new();
    let mut sessions = Vec::new();
    for d in 0..3 {
        let mut a = agg(Workload::Game, d, 3600);
        a.dominant
            .push((ResourceRef::new(ResourceKind::Cpu1T, "CPU"), 1800));
        if misplaced > 0 {
            a.tags.push((Tag::X3dMisplaced, misplaced));
        }
        days.push(a);
        sessions.push(session(Workload::Game, d, 3600));
    }
    telemetry(days, sessions)
}

use crate::advice::workload_history::{GameListedSeconds, StoredHistory, X3dPlacement};

fn history(parked: Option<(u64, u64)>, listed: Option<(u64, u64)>) -> StoredHistory {
    StoredHistory {
        vram_peaks: Vec::new(),
        x3d: parked.map(|(seconds, parked_seconds)| X3dPlacement {
            other_ccd: "CCD1".to_owned(),
            seconds,
            parked_seconds,
        }),
        game_listed: listed.map(|(listed, not_listed)| {
            vec![GameListedSeconds {
                image: "game.exe".to_owned(),
                listed,
                not_listed,
            }]
        }),
    }
}

fn cpu1t(t: &WorkloadTelemetry, day0: Option<&Advice>, h: &StoredHistory) -> TelemetryItem {
    let a = evaluate(&WorkloadInputs {
        now: Timestamp::from_secs(NOW),
        telemetry: t,
        day0,
        inventory: None,
        facts: &PlatformFacts::builtin(),
        history: Some(h),
        power_limits: None,
    });
    item(&section(&a, Workload::Game).items, RuleKey::GameCpu1t)
        .expect("GAME.cpu1t")
        .clone()
}

#[test]
fn a_game_the_v_cache_driver_placed_gets_the_finding_and_no_action() {
    let i = cpu1t(
        &main_thread_games(0),
        Some(&day0(RuleId::D5, Day0State::Advised)),
        &history(Some((9000, 8100)), Some((0, 9000))),
    );
    assert!(i.actions.is_empty(), "{:?}", i.actions);
    assert_eq!(i.phase, Phase::Ok);
    assert_eq!(
        i.notes,
        ["The V-Cache CCD ran the game: CCD1 was parked 90 % of the game's time."]
    );
    assert!(i.after.is_empty(), "nothing waits for D5");
}

#[test]
fn a_misplaced_game_that_windows_does_not_list_gets_the_game_bar_and_d5_steps() {
    let i = cpu1t(
        &main_thread_games(600),
        Some(&day0(RuleId::D5, Day0State::Advised)),
        &history(Some((9000, 900)), Some((100, 8000))),
    );
    assert_eq!(i.actions, [GAME_BAR_STEP, D5_STEP, CPU_SETTINGS_STEP]);
    assert_eq!(i.after, ["D5"]);
}

#[test]
fn a_misplaced_game_gets_only_the_steps_that_apply() {
    // Windows lists the game and D5 is ok: no placement step (a note says so), the settings step stays.
    let i = cpu1t(
        &main_thread_games(600),
        Some(&day0(RuleId::D5, Day0State::Ok)),
        &history(Some((9000, 900)), Some((8000, 0))),
    );
    assert_eq!(i.actions, [CPU_SETTINGS_STEP]);
    assert_eq!(i.notes.len(), 1, "{:?}", i.notes);
    assert_eq!(i.phase, Phase::Advised);
    // Listed, D5 not ok: the D5 step only.
    let i = cpu1t(
        &main_thread_games(600),
        Some(&day0(RuleId::D5, Day0State::Advised)),
        &history(Some((9000, 900)), Some((8000, 0))),
    );
    assert_eq!(i.actions, [D5_STEP, CPU_SETTINGS_STEP]);
    // Listing unknown, D5 ok: the Game Bar step as a check only.
    let i = cpu1t(
        &main_thread_games(600),
        Some(&day0(RuleId::D5, Day0State::Ok)),
        &history(Some((9000, 900)), None),
    );
    assert_eq!(i.actions, [GAME_BAR_CHECK, CPU_SETTINGS_STEP]);
}

/// H1-09 (BC-1014): on a processor without V-Cache on one of two CCDs (D5 not applicable, or not known and no X3D
/// in the inventory), no X3D or V-Cache step: the step that applies to a main-thread limit.
#[test]
fn a_cpu_without_v_cache_gets_no_x3d_step() {
    for d5 in [Some(Day0State::NotApplicable), None] {
        let advice = d5.map(|s| day0(RuleId::D5, s));
        let i = cpu1t(&main_thread_games(0), advice.as_ref(), &history(None, None));
        assert_eq!(i.actions, [CPU_SETTINGS_STEP], "{d5:?}");
        assert!(
            i.notes
                .iter()
                .chain(i.evidence.iter().map(|e| &e.value))
                .all(|n| !n.contains("V-Cache")),
            "{i:?}"
        );
        assert!(i.after.is_empty());
    }
}

/// ADVICE-ACTION: a main-thread limit on an X3D part whose game Windows lists and whose configuration is in place
/// still offers the settings step, and a frame rate above the display's refresh rate adds the frame cap, naming
/// the refresh rate; at or below it, or without the display or the frame rate, there is no frame-cap step.
/// ADVICE-ACTION: an advised item with no free fix, no purchase and no item to wait for is shown as information;
/// a free fix, a purchase or a dependency keeps it advised; an early signal is left alone.
#[test]
fn an_advised_item_without_a_step_is_information_and_not_counted() {
    let new = || {
        TelemetryItem::new(
            RuleKey::GameCpu1t,
            Some(Workload::Game),
            0.3,
            "A finding.".to_owned(),
        )
    };
    let mut with_fix = new();
    with_fix.actions.push("Do this.".to_owned());
    let mut with_purchase = new();
    with_purchase.purchase = Some(Purchase {
        text: "a part".to_owned(),
        cost: Cost::High,
        status: PurchaseStatus::Advised,
    });
    let mut waiting = new();
    waiting.after.push("D5".to_owned());
    let mut early = new();
    early.phase = Phase::EarlySignal;
    let mut items = vec![new(), with_fix, with_purchase, waiting, early];
    settle_steps(&mut items);
    let phases: Vec<Phase> = items.iter().map(|i| i.phase).collect();
    assert_eq!(
        phases,
        [
            Phase::Ok,
            Phase::Advised,
            Phase::Advised,
            Phase::Advised,
            Phase::EarlySignal
        ]
    );
    assert_eq!(items[0].notes, [crate::advice::NO_STEP_NOTE]);
    assert!(items.iter().all(|i| !i.advised_without_step()));
}

/// ADVICE-ACTION: a main-thread limit on an X3D part always has a step. REL-F02 (BC-3146): never a frame cap at the
/// display's refresh, which is the monitor's preferred mode and not the rate Windows runs (it gave "Cap the frame rate
/// at the display's 144 Hz" to a game at 240 fps).
#[test]
fn a_main_thread_limit_on_an_x3d_part_always_has_a_step_and_no_frame_cap() {
    let run = |fps: Option<f64>, mode: Option<&str>| {
        let mut t = main_thread_games(600);
        for s in &mut t.sessions {
            s.fps_p50 = fps;
        }
        let items: Vec<_> = mode
            .map(|m| perfy_model::inventory::Item::new("display.0.mode", m).unwrap())
            .into_iter()
            .collect();
        let inv = perfy_model::inventory::Snapshot::new(Timestamp::from_secs(NOW), items).unwrap();
        let d0 = day0(RuleId::D5, Day0State::Ok);
        let h = history(Some((9000, 900)), Some((8000, 0)));
        let a = evaluate(&WorkloadInputs {
            now: Timestamp::from_secs(NOW),
            telemetry: &t,
            day0: Some(&d0),
            inventory: Some(&inv),
            facts: &PlatformFacts::builtin(),
            history: Some(&h),
            power_limits: None,
        });
        item(&section(&a, Workload::Game).items, RuleKey::GameCpu1t)
            .expect("GAME.cpu1t")
            .clone()
    };
    for (fps, mode) in [
        (Some(240.0), Some("2560x1440 144.00 Hz")),
        (Some(143.0), Some("2560x1440 144.00 Hz")),
        (Some(240.0), None),
        (None, Some("2560x1440 144.00 Hz")),
    ] {
        assert_eq!(
            run(fps, mode).actions,
            [CPU_SETTINGS_STEP],
            "{fps:?} {mode:?}"
        );
    }
}

/// 384: the note says why the placement is unknown: no parking reading, or a parked share below the half that shows
/// the V-Cache driver placed the game (the note said "too few parked flags" for both).
#[test]
fn an_unknown_placement_keeps_both_steps_worded_as_checks() {
    for (h, why) in [
        (
            history(None, None),
            "Perfy did not read which cores have the V-Cache",
        ),
        // Too few parked seconds to say the driver placed the game.
        (
            history(Some((9000, 900)), Some((9000, 0))),
            "the cores without V-Cache (CCD1) were parked (put to sleep) in 10 % of the measured gaming time, and \
             Perfy needs at least 50 %",
        ),
        (
            history(Some((0, 0)), None),
            "Perfy did not read which cores have the V-Cache",
        ),
    ] {
        let i = cpu1t(
            &main_thread_games(0),
            Some(&day0(RuleId::D5, Day0State::Ok)),
            &h,
        );
        assert_eq!(
            i.actions,
            [D5_CHECK, GAME_BAR_CHECK, CPU_SETTINGS_STEP],
            "{h:?}"
        );
        assert!(i.actions[..2].iter().all(|a| a.starts_with("Check")));
        assert_eq!(i.phase, Phase::Advised);
        assert!(
            i.notes
                .iter()
                .any(|n| n.starts_with("Where the game ran is not known") && n.contains(why)),
            "{h:?}: {:?}",
            i.notes
        );
    }
}

#[test]
fn the_listing_verdict_follows_the_larger_count() {
    let v = |listed, not_listed| {
        GameListedSeconds {
            image: "game.exe".to_owned(),
            listed,
            not_listed,
        }
        .verdict()
    };
    assert_eq!(v(0, 0), Listed::Unknown);
    assert_eq!(v(10, 0), Listed::Yes);
    assert_eq!(v(10, 10), Listed::No);
    assert_eq!(v(0, 1), Listed::No);
}

/// M2 (BC-976): the verdict is given per misplaced game; one game that Windows does not list gives the Game Bar
/// step even when another game is listed, and no counted game is unknown.
#[test]
fn the_listing_verdict_is_given_per_misplaced_game() {
    use crate::advice::workload_history::listed_verdict;
    let g = |image: &str, listed, not_listed| GameListedSeconds {
        image: image.to_owned(),
        listed,
        not_listed,
    };
    assert_eq!(listed_verdict(&[]), Listed::Unknown);
    assert_eq!(listed_verdict(&[g("a.exe", 9000, 0)]), Listed::Yes);
    assert_eq!(
        listed_verdict(&[g("a.exe", 9000, 0), g("b.exe", 0, 60)]),
        Listed::No,
        "b.exe is not listed, whatever a.exe's longer time"
    );
    assert_eq!(
        listed_verdict(&[g("a.exe", 9000, 0), g("b.exe", 0, 0)]),
        Listed::Unknown
    );
    let mut h = history(Some((9000, 900)), None);
    h.game_listed = Some(vec![g("a.exe", 9000, 0), g("b.exe", 0, 60)]);
    let i = cpu1t(
        &main_thread_games(600),
        Some(&day0(RuleId::D5, Day0State::Ok)),
        &h,
    );
    assert_eq!(i.actions, [GAME_BAR_STEP, CPU_SETTINGS_STEP]);
    assert!(
        i.evidence.iter().any(|e| e
            .value
            .contains("b.exe as a game for 0 s and not for 1 min")),
        "{:?}",
        i.evidence
    );
}

// --- H1-04: stress tools and the clock deficit -------------------------------------------------------------------

fn cross_day(n: i64, w: Workload) -> CrossDay {
    CrossDay {
        workload: w,
        day: day(n),
        stress_seconds: 0,
        stress_mem_on: 0,
        stress_commit_on: 0,
        stress_cpu_on: 0,
        stress_thermal: 0,
        stress_deficit: 0,
        stress_power: [0; 4],
        thermal_read: 0,
        thermal_deficit: 0,
        power_read: 0,
        power_unread: 0,
        thermal_power_unread: 0,
        probable_read: 0,
        probable_temp: 0,
        unchecked: Unchecked::default(),
    }
}

#[test]
fn memory_pressure_from_a_stress_tool_is_left_out_and_named() {
    let mut t = memory_pressure(3);
    t.stress_tools = vec!["TestMem5.exe".to_owned()];
    t.cross_days = (0..3)
        .map(|n| CrossDay {
            stress_seconds: 900,
            stress_mem_on: 900,
            ..cross_day(n, Workload::Ai)
        })
        .collect();
    assert!(item(&run(&t, None).cross, RuleKey::CrossMemory).is_none());
    // Half of it under the stress tool: the rest still recurs, and the note names the tool.
    for c in &mut t.cross_days {
        c.stress_seconds = 240;
        c.stress_mem_on = 240;
    }
    let a = run(&t, None);
    let m = item(&a.cross, RuleKey::CrossMemory).expect("memory item");
    assert_eq!(m.phase, Phase::Advised);
    assert!(
        m.notes
            .iter()
            .any(|n| n.starts_with("0.2 h with a stress tool running (TestMem5.exe) left out")),
        "{:?}",
        m.notes
    );
}

#[test]
fn commit_pressure_from_a_stress_tool_is_not_a_commit_item() {
    let mut days = Vec::new();
    for d in 0..5 {
        let mut a = agg(Workload::Other, d, 3600);
        a.on.push((ResourceRef::new(ResourceKind::Commit, ""), 1800));
        days.push(a);
    }
    let mut t = telemetry(days, Vec::new());
    t.cross_days = (0..5)
        .map(|n| CrossDay {
            stress_seconds: 1800,
            stress_commit_on: 1800,
            ..cross_day(n, Workload::Other)
        })
        .collect();
    assert!(item(&run(&t, None).cross, RuleKey::CrossCommit).is_none());
}

/// Three days of all-core load with `thermal_limit` on 3000 of 3600 s, of which `deficit` s also lost clock.
fn hot_days(deficit: u64) -> WorkloadTelemetry {
    let days = (0..3)
        .map(|d| {
            let mut a = agg(Workload::Build, d, 3600);
            a.on.push((ResourceRef::new(ResourceKind::CpuAll, ""), 3600));
            a.tags.push((Tag::ThermalLimit, 3000));
            a.tags.push((Tag::ClockDeficit, deficit));
            a
        })
        .collect();
    telemetry(days, Vec::new())
}

/// 247 (DEC-204): `t` with the clocks of its lost-clock seconds read, 4.0 GHz against 5.0 GHz in the first seconds
/// (a 20 % loss): a cooler purchase needs the measured bound.
fn with_clocks(mut t: WorkloadTelemetry) -> WorkloadTelemetry {
    t.cooling = Some(CoolingClocks {
        seconds: 9000,
        clock_mhz: 4000.0,
        reference_mhz: 5000.0,
        temp_c: Some(95.0),
        learned: None,
    });
    t
}

/// REL-F08 (BC-3153): `t` evaluated on a processor known to boost until its temperature limit by design (the Zen 4
/// Ryzen 9 7950X), where X.cooling advises from a loss of 15 %; where the boost behaviour is not known (no processor
/// name, as `run` gives) X.cooling is information.
fn run_boosting(t: &WorkloadTelemetry) -> WorkloadAdvice {
    let inv = perfy_model::inventory::Snapshot::new(
        Timestamp::from_secs(NOW),
        vec![
            perfy_model::inventory::Item::new("cpu.name", "AMD Ryzen 9 7950X 16-Core Processor")
                .unwrap(),
        ],
    )
    .unwrap();
    evaluate(&WorkloadInputs {
        now: Timestamp::from_secs(NOW),
        telemetry: t,
        day0: None,
        inventory: Some(&inv),
        facts: &PlatformFacts::builtin(),
        history: None,
        power_limits: None,
    })
}

/// COOLING-REF (DEC-152): the item states the measured clocks when the cross scan read them, and keeps its text
/// without them.
#[test]
fn the_cooling_item_states_the_measured_clocks() {
    let mut t = hot_days(3000);
    let plain = run(&t, None);
    let c = item(&plain.cross, RuleKey::CrossCooling).expect("cooling item");
    assert!(!c.summary.contains("GHz"), "{}", c.summary);
    t.cooling = Some(CoolingClocks {
        seconds: 9000,
        clock_mhz: 4890.0,
        reference_mhz: 5410.0,
        temp_c: Some(95.2),
        learned: None,
    });
    let a = run(&t, None);
    let c = item(&a.cross, RuleKey::CrossCooling).expect("cooling item");
    assert!(
        c.summary.contains(
            "At the limit it held 95 °C at 4.9 GHz, against 5.4 GHz in the first seconds"
        ),
        "{}",
        c.summary
    );
    let e = c
        .evidence
        .iter()
        .find(|e| e.source == crate::advice::Source::Telemetry("cpu.freq.actual".to_owned()))
        .expect("clock evidence");
    assert!(e.value.contains("median 4.9 GHz over 2.5 h"), "{}", e.value);
    for text in std::iter::once(&c.summary).chain(&c.notes) {
        assert!(
            words::problems(text).is_empty(),
            "{text}: {:?}",
            words::problems(text)
        );
    }
    t.cooling = Some(CoolingClocks {
        temp_c: None,
        clock_mhz: f64::NAN,
        ..t.cooling.unwrap()
    });
    let a = run(&t, None);
    let c = item(&a.cross, RuleKey::CrossCooling).expect("cooling item");
    assert!(
        !c.summary.contains("GHz"),
        "a NaN clock is not stated: {}",
        c.summary
    );
}

/// DEC-152: with a learned cool-start clock above the runs' own first seconds, the item states both clocks.
#[test]
fn the_cooling_item_states_the_cool_start_clock() {
    let mut t = hot_days(3000);
    t.cooling = Some(CoolingClocks {
        seconds: 9000,
        clock_mhz: 4890.0,
        reference_mhz: 4910.0,
        temp_c: Some(95.0),
        learned: Some(LearnedClock {
            mhz: 5410.0,
            starts: 12,
            days: 30,
        }),
    });
    let a = run(&t, None);
    let c = item(&a.cross, RuleKey::CrossCooling).expect("cooling item");
    assert!(
        c.summary.contains(
            "From a cool start it reaches about 5.4 GHz (the 90th percentile of 12 all-core runs that started \
             cool over 30 days); held at 95 °C, it ran at 4.9 GHz."
        ),
        "{}",
        c.summary
    );
    assert!(
        c.evidence
            .iter()
            .any(|e| e.value.starts_with("cool-start clock 5.4 GHz")),
        "{:?}",
        c.evidence
    );
    for text in std::iter::once(&c.summary).chain(&c.notes) {
        assert!(
            words::problems(text).is_empty(),
            "{text}: {:?}",
            words::problems(text)
        );
    }
}

#[test]
fn the_thermal_limit_without_a_clock_deficit_is_not_a_cooling_item() {
    assert!(item(&run_boosting(&hot_days(0)).cross, RuleKey::CrossCooling).is_none());
    let a = run_boosting(&with_clocks(hot_days(3000)));
    let c = item(&a.cross, RuleKey::CrossCooling).expect("cooling item");
    assert_eq!(c.phase, Phase::Advised);
    assert!(c.purchase.is_some());
    // The collector read the seconds: only those with both tags count, and stress seconds never do.
    let mut t = hot_days(3000);
    t.cross_days = (0..3)
        .map(|n| CrossDay {
            stress_seconds: 3600,
            stress_cpu_on: 3600,
            stress_thermal: 3000,
            stress_deficit: 0,
            thermal_read: 3000,
            ..cross_day(n, Workload::Build)
        })
        .collect();
    assert!(item(&run_boosting(&t).cross, RuleKey::CrossCooling).is_none());
    for c in &mut t.cross_days {
        c.stress_seconds = 0;
        c.stress_cpu_on = 0;
        c.stress_thermal = 0;
        c.thermal_deficit = 100;
    }
    assert!(
        item(&run_boosting(&t).cross, RuleKey::CrossCooling).is_none(),
        "100 s of 3600 s are below the 20 % share"
    );
}

// --- H1-01, REL-F06: the RAM step from the installed memory and the measured peaks -------------------------------

/// REL-F06 (BC-3151): the typical daily peak of memory use (the larger of commit and the memory in use) is evidence
/// and decides whether the RAM step is given, but sizes no kit (it gave "a 2 × 48 GB DDR5 kit (96 GB) ... (need 80.5
/// GiB)", and "a 4 × 32 GB DDR4 kit (128 GB)" or nothing by the slots).
#[test]
fn the_ram_step_names_the_installed_type_without_a_kit_size() {
    let facts = PlatformFacts::builtin();
    let t = memory_pressure(6);
    let m = memory_item(&t, &memory_inventory("DDR5", 2, 32, 4, &[]), &facts);
    let text = &m.purchase.as_ref().expect("a purchase").text;
    assert_eq!(
        text,
        "more RAM: a DDR5 kit of matching modules with more than the installed 64.0 GiB DDR5 in 2 modules; two \
         modules keep a higher official speed than four"
    );
    assert!(
        m.evidence.iter().any(|e| e.value
            == "typical daily peak of memory use, the larger of commit and the memory in use: 70.0 GiB \
                (second-highest of 3 days)"),
        "{:?}",
        m.evidence
    );
    assert!(
        m.notes.iter().any(|n| n == RAM_SIZE_NOT_GIVEN),
        "{:?}",
        m.notes
    );
    for slots in [2, 4] {
        let m = memory_item(&t, &memory_inventory("DDR4", 2, 16, slots, &[]), &facts);
        assert!(
            m.purchase.as_ref().is_some_and(|p| p
                .text
                .starts_with("more RAM: a DDR4 kit of matching modules")),
            "{slots} slots: {:?}",
            m.purchase
        );
    }
}

#[test]
fn no_ram_purchase_when_the_need_fits_the_installed_ram() {
    let m = memory_item(
        &memory_pressure(3),
        &memory_inventory("DDR5", 2, 64, 4, &[]),
        &PlatformFacts::builtin(),
    );
    assert_eq!(m.purchase, None);
    assert!(
        m.notes.iter().any(|n| n.starts_with(
            "No RAM purchase: memory use peaked at 70.0 GiB on a typical day, below the installed 128.0 GiB DDR5 in \
             2 modules"
        )),
        "{:?}",
        m.notes
    );
    // D-11: no purchase will come, so no note says that one waits.
    assert!(
        m.notes
            .iter()
            .all(|n| !n.starts_with("A RAM purchase waits")),
        "{:?}",
        m.notes
    );
    // Soldered memory cannot be upgraded.
    let m = memory_item(
        &memory_pressure(6),
        &memory_inventory("LPDDR5", 2, 16, 2, &[]),
        &PlatformFacts::builtin(),
    );
    assert_eq!(m.purchase, None);
    assert!(
        m.notes.iter().any(|n| n.contains("soldered")),
        "{:?}",
        m.notes
    );
}

#[test]
fn no_ram_purchase_above_the_boards_maximum() {
    let mut facts = PlatformFacts::builtin();
    for f in &mut facts.boards {
        f.value.max_gib = Some(64);
    }
    let inv = memory_inventory(
        "DDR5",
        2,
        32,
        4,
        &[
            ("board.manufacturer", "Micro-Star International Co., Ltd."),
            ("board.product", "MPG X870E CARBON WIFI (MS-7E49)"),
        ],
    );
    // REL-F06 (BC-3151): without a kit size, the installed RAM against the board's maximum (it said the 96 GB kit
    // was above it).
    let m = memory_item(&memory_pressure(6), &inv, &facts);
    assert_eq!(m.purchase, None);
    assert!(
        m.notes.iter().any(|n| n
            == "No RAM purchase: the installed 64.0 GiB DDR5 in 2 modules already reaches the board's maximum of 64 \
                GiB."),
        "{:?}",
        m.notes
    );
}

#[test]
fn without_the_memory_peaks_no_ram_step_is_given() {
    let mut t = memory_pressure(6);
    t.memory_need = None;
    let m = memory_item(
        &t,
        &memory_inventory("DDR5", 2, 32, 4, &[]),
        &PlatformFacts::builtin(),
    );
    assert_eq!(m.purchase, None);
    assert!(
        m.missing
            .iter()
            .any(|x| x.contains("to compare with the installed RAM")),
        "{:?}",
        m.missing
    );
}

#[test]
fn peaks_take_the_second_highest_as_typical() {
    let at = |s: i64| Timestamp::from_secs(NOW - s);
    assert_eq!(Peaks::of(&[]), None);
    let one = Peaks::of(&[(at(1), 5)]).unwrap();
    assert_eq!((one.n, one.typical(), one.second), (1, 5, None));
    let p = Peaks::of(&[(at(1), 5), (at(2), 50), (at(3), 7)]).unwrap();
    assert_eq!(
        (p.n, p.highest, p.highest_at, p.typical()),
        (3, 50, at(2), 7)
    );
}

// --- H1-02: the game VRAM purchase -------------------------------------------------------------------------------

/// Three GAME days with VRAM ON 900 s and `spill` s of spill, and game.exe's session peaks of 18, 16 and 22 GiB of
/// GPU memory (typical 18 GiB: a need of 20.7 GiB).
fn spilling_games(spill: u64) -> WorkloadTelemetry {
    let mut t = gpu_bound_games(3, 0.0);
    for d in &mut t.days {
        d.on = vec![(ResourceRef::new(ResourceKind::Vram, "1002:7550"), 900)];
        d.tags = vec![(Tag::Spill, spill)];
    }
    t.game_vram = vec![GameVram {
        image: "game.exe".to_owned(),
        peaks: Peaks::of(&[
            (Timestamp::from_secs(NOW - DAY), 18 * GIB_U),
            (Timestamp::from_secs(NOW - 2 * DAY), 16 * GIB_U),
            (Timestamp::from_secs(NOW - 3 * DAY), 22 * GIB_U),
        ])
        .unwrap(),
    }];
    t
}

/// The GAME.vram item of `t` with a discrete GPU of `vram` installed.
fn game_vram_item(t: &WorkloadTelemetry, vram: &str) -> Option<TelemetryItem> {
    let inv = perfy_model::inventory::Snapshot::new(
        Timestamp::from_secs(NOW),
        vec![
            perfy_model::inventory::Item::new("gpu.0.kind", "discrete").unwrap(),
            perfy_model::inventory::Item::new("gpu.0.device", "1002:7550").unwrap(),
            perfy_model::inventory::Item::new("gpu.0.vram", vram).unwrap(),
        ],
    )
    .unwrap();
    let a = evaluate(&WorkloadInputs {
        now: Timestamp::from_secs(NOW),
        telemetry: t,
        day0: None,
        inventory: Some(&inv),
        facts: &PlatformFacts::builtin(),
        history: None,
        power_limits: None,
    });
    item(&section(&a, Workload::Game).items, RuleKey::GameVram).cloned()
}

#[test]
fn one_second_of_spill_is_not_a_vram_item() {
    assert!(game_vram_item(&spilling_games(1), "12 GiB").is_none());
    // 0.5 % of the 10 800 GAME seconds is below the 1 % minimum; 1 % meets it.
    assert!(game_vram_item(&spilling_games(18), "12 GiB").is_none());
    assert!(game_vram_item(&spilling_games(36), "12 GiB").is_some());
    assert!(game_vram_item(&spilling_games(540), "12 GiB").is_some());
}

/// The hold of 2026-11-22 (BC-3159): the game's GPU memory in a typical session is measured evidence, and no class,
/// need or purchase is drawn from it, whatever the installed card (it gave "a GPU of the 24 GB VRAM class: game.exe
/// needs about 20.7 GiB ..." on 12 GiB, and "No GPU purchase: game.exe needs about 20.7 GiB ..., which fits" on 24
/// GiB); the free steps stay.
#[test]
fn the_game_vram_item_states_the_games_memory_and_holds_the_size() {
    for vram in ["12 GiB", "24 GiB"] {
        let i = game_vram_item(&spilling_games(540), vram).expect("VRAM item");
        assert_eq!(
            (i.phase, i.purchase.is_none()),
            (Phase::Advised, true),
            "{vram}"
        );
        assert!(!i.actions.is_empty(), "{vram}");
        assert!(
            i.evidence.iter().any(|e| e.value
                == "game.exe: GPU memory 18.0 GiB in a typical session (second-highest of 3 sessions; highest 22.0 GiB)"),
            "{vram}: {:?}",
            i.evidence
        );
        assert_eq!(
            i.notes
                .iter()
                .filter(|n| n.starts_with("No "))
                .collect::<Vec<_>>(),
            [VRAM_SIZE_HELD],
            "{vram}"
        );
    }
    // One session of the game, or no per-process data: no evidence of the game's memory, and nothing missing.
    let mut t = spilling_games(540);
    t.game_vram[0].peaks = Peaks::of(&[(Timestamp::from_secs(NOW - DAY), 30 * GIB_U)]).unwrap();
    let i = game_vram_item(&t, "12 GiB").expect("VRAM item");
    assert_eq!(i.purchase, None);
    t.game_vram.clear();
    let i = game_vram_item(&t, "12 GiB").expect("VRAM item");
    assert_eq!(
        (i.purchase.is_none(), i.missing.is_empty()),
        (true, true),
        "{i:?}"
    );
}

// --- H1-03: the AI VRAM purchase ---------------------------------------------------------------------------------

/// Three AI days with VRAM ON 900 s of 3600 s and the AI process's session peaks `gib` (GiB).
fn ai_vram(gib: &[u64]) -> WorkloadTelemetry {
    let mut days = Vec::new();
    let mut sessions = Vec::new();
    for d in 0..3 {
        let mut a = agg(Workload::Ai, d, 3600);
        a.on.push((ResourceRef::new(ResourceKind::Vram, "1002:7550"), 900));
        days.push(a);
        sessions.push(session(Workload::Ai, d, 3600));
    }
    let mut t = telemetry(days, sessions);
    let peaks: Vec<(Timestamp, u64)> = gib
        .iter()
        .enumerate()
        .map(|(i, g)| (Timestamp::from_secs(NOW - (i as i64 + 1) * DAY), g * GIB_U))
        .collect();
    t.ai_placement = Some(AiPlacement {
        peak_bytes: gib.iter().max().copied().unwrap_or(0) * GIB_U,
        sessions: Peaks::of(&peaks),
        offload: None,
    });
    t
}

/// The AI.vram item of `t` with a discrete GPU of `vram`.
fn ai_vram_item(t: &WorkloadTelemetry, vram: &str) -> TelemetryItem {
    let inv = perfy_model::inventory::Snapshot::new(
        Timestamp::from_secs(NOW),
        vec![
            perfy_model::inventory::Item::new("gpu.0.kind", "discrete").unwrap(),
            perfy_model::inventory::Item::new("gpu.0.device", "1002:7550").unwrap(),
            perfy_model::inventory::Item::new("gpu.0.vram", vram).unwrap(),
        ],
    )
    .unwrap();
    let a = evaluate(&WorkloadInputs {
        now: Timestamp::from_secs(NOW),
        telemetry: t,
        day0: None,
        inventory: Some(&inv),
        facts: &PlatformFacts::builtin(),
        history: None,
        power_limits: None,
    });
    item(&section(&a, Workload::Ai).items, RuleKey::AiVram)
        .cloned()
        .expect("AI.vram")
}

#[test]
fn a_model_tried_once_does_not_size_the_gpu_and_a_fitting_need_buys_nothing() {
    // 45 GiB once, 10 GiB otherwise: the typical 10 GiB (need 11.5 GiB) fits in 16 GiB.
    let i = ai_vram_item(&ai_vram(&[45, 10, 10]), "16 GiB");
    assert_eq!(i.purchase, None);
    assert!(
        i.notes.iter().any(|n| n.starts_with(&format!(
            "The session of {} peaked at 45.0 GiB, above the typical 10.0 GiB: a one-off",
            day(1)
        ))),
        "{:?}",
        i.notes
    );
    assert!(
        i.notes.iter().any(|n| n.starts_with(
            "No GPU purchase: the model needs about 11.5 GiB in a typical session (its peak of 10.0 GiB plus 15 %), which fits"
        )),
        "{:?}",
        i.notes
    );
}

#[test]
fn the_ai_vram_class_comes_from_the_typical_session_above_the_installed_vram() {
    let i = ai_vram_item(&ai_vram(&[45, 20, 19]), "16 GiB");
    let text = &i.purchase.as_ref().expect("purchase").text;
    assert!(
        text.starts_with(
            "a GPU of the 24 GB VRAM class: the model needs about 23.0 GiB, its typical session peak of 20.0 GiB plus \
             15 %; now 16.0 GiB"
        ),
        "{text}"
    );
    // One session is not enough to size.
    let i = ai_vram_item(&ai_vram(&[20]), "16 GiB");
    assert_eq!(i.purchase, None);
    assert!(
        i.notes.iter().any(|n| n.starts_with("No GPU size yet")),
        "{:?}",
        i.notes
    );
}

#[test]
fn the_adapter_level_peak_is_a_lower_bound_and_never_a_size() {
    let mut t = ai_vram(&[]);
    t.ai_placement = None;
    t.ai_vram_sessions = Peaks::of(&[
        (Timestamp::from_secs(NOW - DAY), 15 * GIB_U),
        (Timestamp::from_secs(NOW - 2 * DAY), 15 * GIB_U),
    ]);
    let i = ai_vram_item(&t, "16 GiB");
    assert_eq!(i.purchase, None);
    assert!(
        i.notes
            .iter()
            .any(|n| n.contains("the model needs at least that much")),
        "{:?}",
        i.notes
    );
    assert!(
        !i.notes.iter().any(|n| n.contains("upper bound")),
        "{:?}",
        i.notes
    );
}

/// Three days of builds that ran in WSL (vmmemwsl.exe with 80 % of their CPU time), with the virtual machines at half
/// of the RAM for 2 min a day. T4-10: a build that does not run in the virtual machine gets no cap step.
fn builds_in_wsl() -> WorkloadTelemetry {
    let mut days = Vec::new();
    let mut sessions = Vec::new();
    for d in 0..3 {
        let mut a = agg(Workload::Build, d, 3600);
        a.tags.push((Tag::VmAtCap, 120));
        days.push(a);
        let mut s = session(Workload::Build, d, 3600);
        s.top = vec![("vmmemwsl.exe".to_owned(), 0.8)];
        sessions.push(s);
    }
    telemetry(days, sessions)
}

/// H1-07 (BC-1011): without a .wslconfig the WSL cap step says to create the file, with a size from the RAM; with a
/// file it says to check its [wsl2] section, and REL-F19 (BC-3156) to set the memory line only when it is missing or
/// lower, since Perfy does not read it.
#[test]
fn the_wsl_cap_step_follows_the_file_and_the_ram() {
    let t = builds_in_wsl();
    let step = |config: &str| {
        let inv = memory_inventory("DDR5", 2, 32, 4, &[("wsl.config", config)]);
        let a = evaluate(&WorkloadInputs {
            now: Timestamp::from_secs(NOW),
            telemetry: &t,
            day0: None,
            inventory: Some(&inv),
            facts: &PlatformFacts::builtin(),
            history: None,
            power_limits: None,
        });
        item(&section(&a, Workload::Build).items, RuleKey::BuildVmCap)
            .expect("WSL cap item")
            .actions
            .clone()
    };
    let absent = step("absent");
    assert!(
        absent[0].starts_with("Create %USERPROFILE%\\.wslconfig")
            && absent[0].contains("memory=48GB"),
        "{absent:?}"
    );
    let present = step("sha256:00");
    assert!(
        present[0].starts_with("Check the [wsl2] section of %USERPROFILE%\\.wslconfig"),
        "{present:?}"
    );
}

/// OEM-SR-02 (BC-2880): a `wsl.config` value that shows no file (the read did not run) never yields "Raise the memory
/// line" of a file that may not exist; the step covers both cases, with a size from the RAM.
#[test]
fn the_wsl_cap_step_raises_a_line_only_when_the_value_shows_a_file() {
    let t = builds_in_wsl();
    let step = |config: &str| {
        let inv = memory_inventory("DDR5", 2, 32, 4, &[("wsl.config", config)]);
        let a = evaluate(&WorkloadInputs {
            now: Timestamp::from_secs(NOW),
            telemetry: &t,
            day0: None,
            inventory: Some(&inv),
            facts: &PlatformFacts::builtin(),
            history: None,
            power_limits: None,
        });
        item(&section(&a, Workload::Build).items, RuleKey::BuildVmCap)
            .expect("WSL cap item")
            .actions
            .clone()
    };
    let unknown: Vec<(&str, Vec<String>)> = [
        "not checked",
        "no user profile",
        "network path: not checked",
    ]
    .into_iter()
    .map(|v| (v, step(v)))
    .collect();
    let shown: Vec<(&str, Vec<String>)> = ["sha256:00", "unreadable", "too large"]
        .into_iter()
        .map(|v| (v, step(v)))
        .collect();
    assert!(
        unknown.iter().all(|(_, a)| a[0].starts_with(
            "Create or edit %USERPROFILE%\\.wslconfig so that its [wsl2] section has the line memory=48GB"
        )) && shown
            .iter()
            .all(|(_, a)| a[0].starts_with("Check the [wsl2] section of %USERPROFILE%\\.wslconfig")),
        "{unknown:?} {shown:?}"
    );
}

/// H1-10 (BC-1014): GAME.vram names the background holders Perfy saw, says so when it saw none, and never lists the
/// per-process GPU memory as a missing input or names Ollama for a user who does not run it.
#[test]
fn the_vram_item_names_the_background_holders_that_were_seen() {
    let mut t = spilling_games(300);
    t.game_vram_holders = Some(vec![VramHolder {
        image: "browser.exe".to_owned(),
        peak_bytes: 3 * GIB_U,
        sessions: 2,
    }]);
    let i = game_vram_item(&t, "16 GiB").expect("GAME.vram");
    assert!(
        i.actions
            .first()
            .is_some_and(|a| a.ends_with("before starting the game: browser.exe (up to 3.0 GiB).")),
        "{:?}",
        i.actions
    );
    assert!(
        i.missing.iter().all(|m| !m.contains("not collected")),
        "{:?}",
        i.missing
    );
    t.game_vram_holders = Some(Vec::new());
    let i = game_vram_item(&t, "16 GiB").expect("GAME.vram");
    assert_eq!(i.actions, ["Lower the texture quality or the resolution."]);
    assert!(
        i.notes
            .iter()
            .any(|n| n.starts_with("No other program held")),
        "{:?}",
        i.notes
    );
    assert!(
        i.actions
            .iter()
            .chain(&i.notes)
            .all(|x| !x.contains("Ollama")),
        "{i:?}"
    );
}

/// H1-17 (BC-1014): the lld step only when the builds do not link with lld already.
#[test]
fn the_link_item_advises_lld_only_when_it_is_not_used() {
    let link = |linker: &str| {
        let mut days = Vec::new();
        let mut sessions = Vec::new();
        for d in 0..3 {
            let mut a = agg(Workload::Build, d, 3600);
            a.dominant
                .push((ResourceRef::new(ResourceKind::Cpu1T, ""), 1200));
            days.push(a);
            let mut s = session(Workload::Build, d, 3600);
            s.top = vec![("cl.exe".to_owned(), 0.7), (linker.to_owned(), 0.2)];
            sessions.push(s);
        }
        let mut t = telemetry(days, sessions);
        // 249: the single-thread episodes name the linker as the busiest thread's program.
        t.episodes = (0..3)
            .map(|d| EpisodeSummary {
                resource: ResourceRef::new(ResourceKind::Cpu1T, ""),
                start: Timestamp::from_secs(NOW - d * DAY),
                end: Timestamp::from_secs(NOW - d * DAY + 1200),
                sustained: true,
                tags: Tags::default(),
                workload: Some(Workload::Build),
                top: vec![(linker.to_owned(), 0.9)],
            })
            .collect();
        let a = run(&t, None);
        item(&section(&a, Workload::Build).items, RuleKey::BuildLink)
            .expect("BUILD.link")
            .clone()
    };
    let msvc = link("link.exe");
    assert!(
        msvc.actions
            .iter()
            .any(|a| a.starts_with("Link with lld-link"))
    );
    // DEC-172: mold is a fast linker too.
    let mold = link("mold.exe");
    assert!(
        mold.actions.iter().all(|a| !a.contains("lld")),
        "{:?}",
        mold.actions
    );
    let lld = link("rust-lld.exe");
    assert!(
        lld.actions.iter().all(|a| !a.contains("lld")),
        "{:?}",
        lld.actions
    );
    assert!(
        lld.notes
            .iter()
            .any(|n| n.contains("already link with rust-lld.exe"))
    );
}

/// H1-23 (BC-1010, BC-1014): GAME.disk needs more than a second of stutter, names the game, and names an NVMe drive
/// only when the inventory has one.
#[test]
fn the_disk_item_needs_a_minute_of_stutter_and_names_the_game() {
    let hdd_disk = ResourceRef::disk("WDC WD60EZAZ", Some(Media::Hdd));
    let games = |stutter: u64| {
        let mut t = gpu_bound_games(3, 0.0);
        for d in &mut t.days {
            d.tags = vec![(Tag::StutterDisk, stutter)];
        }
        for s in &mut t.sessions {
            s.top = vec![("Game.exe".to_owned(), 0.9)];
            s.limiters = vec![(hdd_disk.clone(), 10)];
        }
        t
    };
    // The hard disk, and a second disk of class `other` (none when empty).
    let disk_item = |t: &WorkloadTelemetry, other: &str| {
        let mut items = vec![perfy_model::inventory::Item::new("disk.0.class", "hdd").unwrap()];
        if !other.is_empty() {
            items.push(perfy_model::inventory::Item::new("disk.1.class", other).unwrap());
        }
        let inv = perfy_model::inventory::Snapshot::new(Timestamp::from_secs(NOW), items).unwrap();
        let a = evaluate(&WorkloadInputs {
            now: Timestamp::from_secs(NOW),
            telemetry: t,
            day0: None,
            inventory: Some(&inv),
            facts: &PlatformFacts::builtin(),
            history: None,
            power_limits: None,
        });
        item(&section(&a, Workload::Game).items, RuleKey::GameDisk).cloned()
    };
    assert!(
        disk_item(&games(1), "nvme").is_none(),
        "3 s of stutter in 3 h"
    );
    let launcher = "Use the launcher's own move option where it offers one (Steam does, in the game's Properties), so \
                    that the launcher still finds the game.";
    let i = disk_item(&games(30), "nvme").expect("GAME.disk");
    assert_eq!(
        i.actions,
        [format!(
            "Move the install folders of these games (Game.exe) to an NVMe drive with room for them. {launcher}"
        )]
    );
    // 384 (BC-3101): a SATA SSD is named as the target.
    let i = disk_item(&games(30), "ssd").expect("GAME.disk");
    assert_eq!(
        i.actions,
        [format!(
            "Move the install folders of these games (Game.exe) to an SSD with room for them. {launcher}"
        )]
    );
    assert_eq!((i.purchase.as_ref(), i.cost()), (None, Some(Cost::Free)));
    // D-14: with hard disks only, the step said "this needs one first" and the item counted as free; now it has no
    // free step, and the SSD is its purchase, at a medium cost, through which it stays advised (the stutter recurs on
    // the 3 days).
    let i = disk_item(&games(120), "").expect("GAME.disk");
    assert!(i.actions.is_empty(), "{:?}", i.actions);
    assert_eq!(
        i.purchase,
        Some(Purchase {
            text: "an SSD for the games (an NVMe drive if the board has a free M.2 slot)"
                .to_owned(),
            cost: Cost::Medium,
            status: PurchaseStatus::Advised,
        })
    );
    assert_eq!((i.phase, i.cost()), (Phase::Advised, Some(Cost::Medium)));
    // Below the recurrence the item is an early signal whose purchase waits, never a free step.
    let i = disk_item(&games(30), "").expect("GAME.disk");
    assert!(
        i.actions.is_empty() && i.purchase.is_none() && i.phase == Phase::EarlySignal,
        "{i:?}"
    );
    assert!(
        i.notes.iter().any(|n| n == PURCHASE_WAITS_RECURRENCE),
        "{:?}",
        i.notes
    );
    // A disk without a class: the PC may have an SSD, and the step says so as a condition.
    let i = disk_item(&games(30), "unknown").expect("GAME.disk");
    assert!(
        i.actions.len() == 1
            && i.actions[0].contains("to an SSD with room for them, if the PC has one."),
        "{:?}",
        i.actions
    );
}

/// H1-19 (BC-1014): no AI purchase names one vendor's software stack.
#[test]
fn ai_purchases_name_no_vendor_stack() {
    let i = ai_vram_item(&ai_vram(&[45, 20, 19]), "16 GiB");
    let text = &i.purchase.as_ref().expect("purchase").text;
    assert!(text.ends_with(AI_GPU_CRITERION), "{text}");
    assert!(!text.contains("ROCm"), "{text}");
}

/// VR and BUILD days with every VR and BUILD rule's condition: encoder, GPU and network limits over wireless VR streaming, and
/// Defender, the link phase, all cores and the WSL memory cap.
fn vr_and_build_week() -> WorkloadTelemetry {
    let mut days = Vec::new();
    let mut sessions = Vec::new();
    for d in 0..4 {
        let mut v = agg(Workload::Vr, d, 3600);
        v.dominant = vec![(gpu(), 2400)];
        v.on = vec![(ResourceRef::new(ResourceKind::Net, "wlan"), 600)];
        v.tags = vec![(Tag::EncoderBound, 600), (Tag::AirLink, 3000)];
        days.push(v);
        sessions.push(session(Workload::Vr, d, 3600));
        let mut b = agg(Workload::Build, d, 3600);
        b.dominant = vec![
            (ResourceRef::new(ResourceKind::CpuAll, ""), 2000),
            (ResourceRef::new(ResourceKind::Cpu1T, ""), 1000),
        ];
        b.tags = vec![(Tag::VmAtCap, 120)];
        days.push(b);
        let mut s = session(Workload::Build, d, 3600);
        s.top = vec![
            ("MsMpEng.exe".to_owned(), 0.2),
            ("link.exe".to_owned(), 0.3),
        ];
        sessions.push(s);
    }
    telemetry(days, sessions)
}

/// 384 (BC-3102): VR.airlink says what `air_link` measures (the PC's own Wi-Fi sending the stream) and gives the
/// network share over the whole VR time, not as a part of the streaming time; the cable comes first and 6 GHz is a
/// band for the headset, not an alternative to the cable (the text said "the network limited VR in 17 %" and "or use
/// a 6 GHz Wi-Fi link").
#[test]
fn wireless_vr_names_the_pcs_wifi_and_the_share_of_the_vr_time() {
    let a = run(&vr_and_build_week(), None);
    let i = item(&section(&a, Workload::Vr).items, RuleKey::VrAirLink).expect("VR.airlink");
    assert!(
        i.summary.starts_with(
            "The PC sent the VR stream over its own Wi-Fi for 3.3 h during 4.0 h of VR over 4 days, and its network \
             link was busy near its capacity in 17 % of the VR time:"
        ),
        "{}",
        i.summary
    );
    assert_eq!(i.actions.len(), 2, "{:?}", i.actions);
    assert!(
        i.actions[0].starts_with("Connect the PC to the router by cable")
            && i.actions[1].contains("6 GHz if both the headset and the router support Wi-Fi 6E"),
        "{:?}",
        i.actions
    );
}

/// `vr_and_build_week` with the overlaps counted by the label rollups: `both` seconds a day in which the PC streamed
/// over its own Wi-Fi while its network link was busy.
fn wireless_vr_with_overlap(both: u64) -> WorkloadTelemetry {
    let mut t = vr_and_build_week();
    for d in &mut t.days {
        d.overlaps = Some(Overlaps {
            air_link_net: if d.workload == Workload::Vr { both } else { 0 },
            ecore_cpu: 0,
        });
    }
    t
}

/// D-17: with the overlap counted, VR.airlink states it as a part of the streaming time ("in N of that time", which
/// 384 could not say), scores it as a share of the VR time and needs it on the days its advice counts.
#[test]
fn wireless_vr_states_the_measured_overlap() {
    let a = run(&wireless_vr_with_overlap(600), None);
    let i = item(&section(&a, Workload::Vr).items, RuleKey::VrAirLink).expect("VR.airlink");
    assert!(
        i.summary.starts_with(
            "The PC sent the VR stream over its own Wi-Fi for 3.3 h during 4.0 h of VR over 4 days, and its network \
             link was busy near its capacity in 20 % of that time:"
        ),
        "{}",
        i.summary
    );
    assert!((i.share - 2400.0 / 14400.0).abs() < 1e-9, "{}", i.share);
    assert!(
        i.evidence.iter().any(|e| e
            .value
            .contains("while the network link was busy 40 min during VR (17 % of VR time)")),
        "{:?}",
        i.evidence
    );
    // 10 min of the overlap on each of the 4 days.
    assert_eq!(i.phase, Phase::Advised);
    let i = item(
        &section(&run(&wireless_vr_with_overlap(540), None), Workload::Vr).items,
        RuleKey::VrAirLink,
    )
    .cloned()
    .expect("VR.airlink");
    assert_eq!(i.phase, Phase::EarlySignal, "9 min a day: no recurrence");
}

/// D-17: the two conditions on most of the VR time but rarely together (the network busy while the headset streamed
/// over another link): no item; before, the two shares alone fired it.
#[test]
fn wireless_vr_needs_the_two_conditions_together() {
    let a = run(&wireless_vr_with_overlap(60), None);
    assert!(
        item(&section(&a, Workload::Vr).items, RuleKey::VrAirLink).is_none(),
        "1.7 % of the VR time"
    );
    // A window with a day whose rollup was stored before the overlaps keeps the two shares (384).
    let mut mixed = wireless_vr_with_overlap(60);
    if let Some(d) = mixed.days.iter_mut().find(|d| d.workload == Workload::Vr) {
        d.overlaps = None;
    }
    let a = run(&mixed, None);
    let i = item(&section(&a, Workload::Vr).items, RuleKey::VrAirLink).expect("VR.airlink");
    assert!(
        i.summary.contains("in 17 % of the VR time:"),
        "{}",
        i.summary
    );
}

/// Writing rules (advisor.md §12.7, H1-13, H1-14): no generated item text shows a classifier code, a tag name, a
/// rule id, a formula, a design-document reference or the planning marker, whatever rule fired.
#[test]
fn generated_item_texts_carry_no_codes_formulas_or_markers() {
    let scenarios = [
        gpu_bound_games(3, 0.8),
        gpu_bound_games(2, 0.8),
        membw_ai(),
        memory_pressure(4),
        main_thread_games(600),
        main_thread_games(0),
        hot_days(600),
        spilling_games(540),
        ai_vram(&[45, 20, 19]),
        vr_and_build_week(),
    ];
    for (n, t) in scenarios.iter().enumerate() {
        for d0 in [None, Some(day0(RuleId::D2, Day0State::Advised))] {
            let a = run(t, d0.as_ref());
            assert_eq!(a.wording_problems(), Vec::<String>::new(), "scenario {n}");
        }
    }
    for fps in [None, Some(141.0), Some(90.0)] {
        let i = display_item(fps, 0.45);
        let found: Vec<String> = i
            .user_texts()
            .into_iter()
            .flat_map(words::problems)
            .collect();
        assert_eq!(found, Vec::<String>::new(), "{fps:?}");
    }
}

// --- N4-DSR-F-01: seconds that no stress-tool check covered ------------------------------------------------------

/// The collector's row of a [`hot_days`] day whose thermal seconds were read for `read` s (with lost clock speed), the
/// rest in two hours it did not read (10:00 and 11:00).
fn hot_row(n: i64, read: u64) -> CrossDay {
    CrossDay {
        thermal_read: read,
        thermal_deficit: read,
        unchecked: Unchecked {
            lost_clock: 3000 - read,
            thermal_hours: if read < 3000 { 0b11 << 10 } else { 0 },
            ..Unchecked::default()
        },
        ..cross_day(n, Workload::Build)
    }
}

/// N4-DSR-F-01 (BC-2730, delta review F probe P1d): X.cooling does not conclude from lost-clock seconds that no
/// stress-tool check covered when they change its verdict: all of them unchecked, or a day's, leave an early signal
/// with confidence Low, no purchase, and the time and hours named; a part of a day that leaves the verdict as it is
/// keeps the purchase. Before the fix the hours not read counted as normal use.
#[test]
fn lost_clock_seconds_not_checked_for_a_stress_tool_give_no_cooling_purchase() {
    let mut t = with_clocks(hot_days(3000));
    let checked = run_boosting(&t);
    let c = item(&checked.cross, RuleKey::CrossCooling).expect("cooling item");
    assert!(c.purchase.is_some() && c.phase == Phase::Advised, "{c:?}");
    for (name, reads) in [("every day", [0, 0, 0]), ("one day", [0, 3000, 3000])] {
        t.cross_days = (0..3).zip(reads).map(|(n, r)| hot_row(n, r)).collect();
        let a = run_boosting(&t);
        let c = item(&a.cross, RuleKey::CrossCooling).expect("cooling item");
        assert_eq!(
            (c.phase, c.confidence, c.purchase.is_none()),
            (Phase::EarlySignal, ConfidenceClass::Low, true),
            "{name}: {c:?}"
        );
        let hours = 2 * reads.iter().filter(|r| **r == 0).count();
        assert!(
            c.evidence.iter().any(|e| e
                .value
                .ends_with(&format!("in {hours} hours not checked for a stress tool"))),
            "{name}: {:?}",
            c.evidence
        );
        assert!(
            c.summary.contains("of that time lies in")
                && c.notes
                    .iter()
                    .any(|n| n.starts_with("No purchase: a stress tool may have run")),
            "{name}: {} {:?}",
            c.summary,
            c.notes
        );
        assert_eq!(a.wording_problems(), Vec::<String>::new(), "{name}");
    }
    // 1000 s of one day not checked: without them the share and the three days still hold.
    t.cross_days = (0..3)
        .zip([2000, 3000, 3000])
        .map(|(n, r)| hot_row(n, r))
        .collect();
    let a = run_boosting(&t);
    let c = item(&a.cross, RuleKey::CrossCooling).expect("cooling item");
    assert!(c.purchase.is_some() && c.phase == Phase::Advised, "{c:?}");
}

/// N4-DSR-F-01 (BC-2730): X.memory and X.commit treat their MEM ON and COMMIT ON seconds that no stress-tool check
/// covered the same way: an early signal at confidence Low when the verdict rests on them, unchanged otherwise.
#[test]
fn memory_and_commit_seconds_not_checked_for_a_stress_tool_leave_an_early_signal() {
    let mut t = memory_pressure(3);
    let row = |n: i64, mem_on: u64| CrossDay {
        unchecked: Unchecked {
            mem_on,
            mem_hours: 1 << 20,
            ..Unchecked::default()
        },
        ..cross_day(n, Workload::Ai)
    };
    // One day's 900 s not checked: two days left, fewer than the three.
    t.cross_days = vec![row(0, 900)];
    let a = run(&t, None);
    let m = item(&a.cross, RuleKey::CrossMemory).expect("memory item");
    assert_eq!(
        (m.phase, m.confidence),
        (Phase::EarlySignal, ConfidenceClass::Low),
        "{m:?}"
    );
    assert!(
        m.evidence
            .iter()
            .any(|e| e.value == "memory short 15 min in 1 hour not checked for a stress tool"),
        "{:?}",
        m.evidence
    );
    // 120 s of it not checked: still three days with 10 min or more.
    t.cross_days = vec![row(0, 120)];
    let a = run(&t, None);
    let m = item(&a.cross, RuleKey::CrossMemory).expect("memory item");
    assert_eq!(m.phase, Phase::Advised, "{m:?}");

    let mut days = Vec::new();
    for d in 0..5 {
        let mut a = agg(Workload::Other, d, 3600);
        a.on.push((ResourceRef::new(ResourceKind::Commit, ""), 1800));
        days.push(a);
    }
    let mut t = telemetry(days, Vec::new());
    let checked = run(&t, None);
    let c = item(&checked.cross, RuleKey::CrossCommit).expect("commit item");
    assert_eq!(c.phase, Phase::Advised, "{c:?}");
    t.cross_days = (0..3)
        .map(|n| CrossDay {
            unchecked: Unchecked {
                commit_on: 1800,
                commit_hours: 1 << 9,
                ..Unchecked::default()
            },
            ..cross_day(n, Workload::Other)
        })
        .collect();
    let a = run(&t, None);
    let c = item(&a.cross, RuleKey::CrossCommit).expect("commit item");
    assert_eq!(
        (c.phase, c.confidence),
        (Phase::EarlySignal, ConfidenceClass::Low),
        "{c:?}"
    );
    assert_eq!(a.wording_problems(), Vec::<String>::new());
}

/// N4-DSR-F-01 (BC-2730): X.power treats the power-limit seconds of the hours not read (`power_unread`) as not
/// checked for a stress tool (a stress test reaches the limit by design): when the item rests on them, information at
/// confidence Low that names them (DEC-203: an information item never becomes an early signal).
#[test]
fn power_limit_seconds_not_checked_for_a_stress_tool_leave_low_information() {
    let days: Vec<DayAggregate> = (0..3)
        .map(|d| {
            let mut a = agg(Workload::Build, d, 3000);
            a.on.push((ResourceRef::new(ResourceKind::CpuAll, ""), 2600));
            a.tags.push((Tag::PptLimit, 1500));
            a
        })
        .collect();
    let mut t = telemetry(days, Vec::new());
    let row = |n: i64, read: u64| CrossDay {
        power_read: read,
        power_unread: 1500 - read,
        unchecked: Unchecked {
            power_hours: if read < 1500 { 1 << 14 } else { 0 },
            ..Unchecked::default()
        },
        ..cross_day(n, Workload::Build)
    };
    t.cross_days = (0..3).map(|n| row(n, 1500)).collect();
    let checked = run(&t, None);
    let p = item(&checked.cross, RuleKey::CrossPower).expect("power item");
    // Information (no step without the inventory's limits), at the evidence minimum.
    assert_eq!(
        (p.phase, p.confidence),
        (Phase::Ok, ConfidenceClass::High),
        "{p:?}"
    );
    t.cross_days = (0..3).map(|n| row(n, 0)).collect();
    let a = run(&t, None);
    let p = item(&a.cross, RuleKey::CrossPower).expect("power item");
    assert_eq!(
        (p.phase, p.confidence),
        (Phase::Ok, ConfidenceClass::Low),
        "{p:?}"
    );
    assert!(
        p.evidence
            .iter()
            .any(|e| e.value == "at a power limit 1.2 h in 3 hours not checked for a stress tool"),
        "{:?}",
        p.evidence
    );
    assert_eq!(a.wording_problems(), Vec::<String>::new());
}

/// N4-F01-02 (BC-2730, review probe PR6): X.cooling counts the `thermal_limit` seconds of the hours read from their
/// labels and those of the hours not read from their minute buckets, never a day aggregate's share less the label
/// count. Every hour is read; the rollups share the tags of mixed buckets among their workloads, so BUILD's day
/// aggregate holds 600 s at the limit where its labels hold 660 s, and OTHER's 60 s where its labels hold none.
/// Before the fix OTHER's 60 s counted as not checked for a stress tool: an early signal at confidence Low, no
/// purchase, and "in 0 hours not checked".
#[test]
fn thermal_seconds_of_hours_read_count_from_their_labels() {
    let mut days = Vec::new();
    let mut rows = Vec::new();
    for d in 0..3 {
        let mut a = agg(Workload::Build, d, 3300);
        a.on.push((ResourceRef::new(ResourceKind::CpuAll, ""), 2650));
        a.tags.push((Tag::ThermalLimit, 600));
        a.tags.push((Tag::ClockDeficit, 600));
        days.push(a);
        let mut b = agg(Workload::Other, d, 700);
        b.on.push((ResourceRef::new(ResourceKind::CpuAll, ""), 600));
        b.tags.push((Tag::ThermalLimit, 60));
        b.tags.push((Tag::ClockDeficit, 60));
        days.push(b);
        rows.push(CrossDay {
            thermal_read: 660,
            thermal_deficit: 660,
            ..cross_day(d, Workload::Build)
        });
        rows.push(cross_day(d, Workload::Other));
    }
    let mut t = with_clocks(telemetry(days, Vec::new()));
    t.cross_days = rows;
    let a = run_boosting(&t);
    let c = item(&a.cross, RuleKey::CrossCooling).expect("cooling item");
    assert_eq!(
        (
            c.phase,
            c.confidence,
            c.purchase.is_some(),
            c.evidence.iter().any(|e| e.value.contains("not checked"))
        ),
        (Phase::Advised, ConfidenceClass::High, true, false),
        "{c:?}"
    );
}

/// N4-F01-02: an item that rests on seconds not checked for a stress tool names their hours only when it has some
/// (the collector marks every hour whose seconds it passes, but a row may come without them): its texts never say
/// "0 hours", and still name the time not checked.
#[test]
fn time_not_checked_without_its_hours_names_no_zero_hours() {
    let mut t = with_clocks(hot_days(3000));
    t.cross_days = (0..3)
        .map(|n| CrossDay {
            unchecked: Unchecked {
                lost_clock: 3000,
                ..Unchecked::default()
            },
            ..cross_day(n, Workload::Build)
        })
        .collect();
    let a = run_boosting(&t);
    let c = item(&a.cross, RuleKey::CrossCooling).expect("cooling item");
    let texts: Vec<&str> = c
        .user_texts()
        .into_iter()
        .chain(c.evidence.iter().map(|e| e.value.as_str()))
        .chain(c.missing.iter().map(String::as_str))
        .collect();
    assert_eq!(
        (
            c.purchase.is_none(),
            texts.iter().filter(|s| s.contains("0 hours")).count(),
            texts.iter().filter(|s| s.contains("not checked")).count() >= 3
        ),
        (true, 0, true),
        "{texts:?}"
    );
}

/// Eight GAME days of one hour (the GPU dominant 90 % of the time on the newest four, 60 % on the four before, MEM ON
/// 15 min on three of them), daily memory peaks on three, NVMe heat episodes on three; `at(n)` gives how many days
/// ago the `n`-th newest day was recorded. The window starts the day before the oldest day, so a stop lengthens it.
fn recorded_days(at: impl Fn(i64) -> i64) -> WorkloadTelemetry {
    let mut days = Vec::new();
    let mut sessions = Vec::new();
    for n in 0..8 {
        let mut a = agg(Workload::Game, at(n), 3600);
        let share = if n < 4 { 0.9 } else { 0.6 };
        a.dominant.push((gpu(), (3600.0 * share) as u64));
        if n % 3 == 0 {
            a.on.push((ResourceRef::new(ResourceKind::Mem, ""), 900));
        }
        days.push(a);
        sessions.push(session(Workload::Game, at(n), 3600));
    }
    let mut t = telemetry(days, sessions);
    t.from = Timestamp::from_secs(NOW - (at(7) + 1) * DAY);
    t.memory_need = Peaks::of(&[
        (Timestamp::from_secs(NOW - at(1) * DAY), 70 * GIB_U),
        (Timestamp::from_secs(NOW - at(2) * DAY), 60 * GIB_U),
        (Timestamp::from_secs(NOW - at(5) * DAY), 150 * GIB_U),
    ]);
    t.episodes = episodes(
        ResourceKind::Disk,
        "Fixture NVMe",
        Tag::NvmeThermal,
        &[at(1), at(2), at(6)],
    );
    t
}

/// What an advice concludes, without the dates its texts name: per section its time, sessions, days and minimum,
/// per item its phase, share, score, confidence, steps, purchase and trend direction.
fn verdicts(a: &WorkloadAdvice) -> Vec<String> {
    let item_verdict = |i: &TelemetryItem| {
        let trend = i
            .notes
            .iter()
            .find(|n| n.starts_with("Trend:"))
            .and_then(|n| n.split_whitespace().last())
            .unwrap_or("none");
        format!(
            "{:?} {:?} {:?} {} {} {:?} {:?} {:?} {trend}",
            i.rule, i.workload, i.phase, i.share, i.score, i.confidence, i.actions, i.purchase
        )
    };
    let mut out = Vec::new();
    for s in &a.sections {
        out.push(format!(
            "{:?} {} s, {} sessions, {} days, minimum met {}",
            s.workload, s.seconds, s.sessions, s.days, s.minimum_met
        ));
        out.extend(s.items.iter().map(item_verdict));
    }
    out.extend(a.cross.iter().map(item_verdict));
    out
}

/// #88 (DEC-184): shares are of recorded seconds, recurrence counts days with data, and trends split the days with
/// data, so the same eight days recorded in a row or around 20 days without recording give the same verdicts.
#[test]
fn a_stopped_period_between_the_recorded_days_changes_no_verdict() {
    let in_a_row = run(&recorded_days(|n| n), None);
    let around_a_stop = run(&recorded_days(|n| if n < 4 { n } else { n + 20 }), None);
    let want = verdicts(&in_a_row);
    assert!(
        want.iter().any(|v| v.starts_with("GameGpu"))
            && want.iter().any(|v| v.starts_with("CrossNvme"))
            && want.iter().any(|v| v.starts_with("CrossMemory"))
            && want.iter().any(|v| v.ends_with(" rising.")),
        "the fixture reaches the share, episode, recurrence and trend rules: {want:#?}"
    );
    assert_eq!(verdicts(&around_a_stop), want);
}

/// DEC-206 (AR-01): X.memory names the programs that held private memory in its episodes, their workload, and when
/// the episodes happened; MEM episodes only.
#[test]
fn x_memory_names_the_programs_and_dates_of_its_episodes() {
    let mut t = memory_pressure(3);
    let mut eps = episodes(ResourceKind::Mem, "", Tag::Offload, &[1, 2]);
    for e in &mut eps {
        e.workload = Some(Workload::Ai);
        e.top = vec![("llama-server.exe".to_owned(), 0.75)];
    }
    // A commit episode is not one of X.memory's.
    let mut commit = episodes(ResourceKind::Commit, "", Tag::Offload, &[0]);
    commit[0].top = vec![("other.exe".to_owned(), 1.0)];
    eps.extend(commit);
    t.episodes = eps;
    let a = run(&t, None);
    let m = item(&a.cross, RuleKey::CrossMemory).expect("memory item");
    assert_eq!(
        (&m.evidence[0].source, m.evidence[0].value.as_str()),
        (
            &super::super::Source::Cause,
            "llama-server.exe 75 % of private memory, other 25 %; Local AI 100 %"
        )
    );
    assert_eq!(m.evidence[1].source, super::super::Source::When);
    assert!(
        m.evidence[1]
            .value
            .starts_with("2 times on 2 days, 2 min in all; longest 60 s on 2026-10-02 12:00 UTC"),
        "{}",
        m.evidence[1].value
    );
}

/// 245 (DEC-204): with a page file Windows manages, X.commit is information unless the Commit pressure check advises
/// a change, and it never chains to that check's information; its sentence names the dates of the use it counts.
#[test]
fn x_commit_with_a_page_file_windows_manages_is_information_scoped_to_its_dates() {
    let mut days = Vec::new();
    for d in 1..5 {
        let mut a = agg(Workload::Ai, d, 3600);
        a.on.push((ResourceRef::new(ResourceKind::Commit, ""), 1800));
        days.push(a);
    }
    let t = telemetry(days, Vec::new());
    let inv = perfy_model::inventory::Snapshot::new(
        Timestamp::from_secs(NOW),
        vec![perfy_model::inventory::Item::new("pagefile.mode", "automatic").unwrap()],
    )
    .unwrap();
    for (d4, phase, chained) in [
        (Day0State::Ok, Phase::Ok, false),
        (Day0State::Advised, Phase::Advised, true),
    ] {
        // REL-F01: an advised check with its page file size step, which X.commit chains to.
        let day0 = if d4 == Day0State::Advised {
            Advice::new(day(0), None, vec![commit_check_with_a_size()])
        } else {
            day0(RuleId::D4, d4)
        };
        let a = evaluate(&WorkloadInputs {
            now: Timestamp::from_secs(NOW),
            telemetry: &t,
            day0: Some(&day0),
            inventory: Some(&inv),
            facts: &PlatformFacts::builtin(),
            history: None,
            power_limits: None,
        });
        let c = item(&a.cross, RuleKey::CrossCommit).expect("commit item");
        assert_eq!(c.phase, phase, "{d4:?}: {}", c.summary);
        assert_eq!(c.after == ["D4"], chained, "{d4:?}: {:?}", c.after);
        assert!(
            c.summary.contains(
                "in 2.0 h of 4.0 h of use over 4 days from 2026-09-30 to 2026-10-03 (by workload: local AI use \
                 100 %); during that time the RAM itself did not run short"
            ),
            "{}",
            c.summary
        );
        if !chained {
            assert!(c.actions.is_empty(), "{:?}", c.actions);
            assert!(
                c.notes
                    .iter()
                    .any(|n| n.starts_with("Windows manages the page file and enlarges it")),
                "{:?}",
                c.notes
            );
        }
    }
}

// --- DEC-213 (278 XMEM-WHOLE-PC): X.memory and X.commit are whole-PC rules -------------------------------------------

/// Seven days of compiling (1 h), gaming (2 h) and general use (1 h) with COMMIT on 300, 200 and 150 s a day: no
/// workload's row reaches 10 min on any day, the PC's day does (650 s).
fn spread_commit_week() -> WorkloadTelemetry {
    let mut days = Vec::new();
    for d in 0..7 {
        for (w, seconds, commit) in [
            (Workload::Build, 3600, 300),
            (Workload::Game, 7200, 200),
            (Workload::Other, 3600, 150),
        ] {
            let mut a = agg(w, d, seconds);
            a.on.push((ResourceRef::new(ResourceKind::Commit, ""), commit));
            days.push(a);
        }
    }
    telemetry(days, Vec::new())
}

/// DEC-213: commit pressure spread over compiling, gaming and general use is one finding over the whole use, split by
/// workload, and its days sum the workloads of the day (BC-2956: before, the item was the compiling share alone and
/// counted no day, as no workload reached 10 min on its own).
#[test]
fn x_commit_spread_over_three_workloads_names_them_and_the_whole_use() {
    let a = run(&spread_commit_week(), None);
    let c = item(&a.cross, RuleKey::CrossCommit).expect("commit item");
    assert!(
        c.phase == Phase::Advised
            && c.summary.contains(
                "nearly reached in 1.3 h of 28 h of use over 7 days from 2026-09-28 to 2026-10-04 (by workload: \
                 compiling 46 %, gaming 31 %, general use 23 %); during that time the RAM itself did not run short."
            )
            && c.summary.contains("7 days with at least 10 min near the limit."),
        "{:?} {}",
        c.phase,
        c.summary
    );
}

/// DEC-213, DEC-205: a 48-minute local AI session on one day, half of it near the commit limit, in a week of general
/// use: an early signal over the whole use, not advice headed by the session's share.
#[test]
fn a_single_commit_burst_stays_an_early_signal_of_the_whole_use() {
    let mut days: Vec<DayAggregate> = (0..7).map(|d| agg(Workload::Other, d, 3600)).collect();
    let mut ai = agg(Workload::Ai, 2, 2880);
    ai.on
        .push((ResourceRef::new(ResourceKind::Commit, ""), 1440));
    days.push(ai);
    let a = run(&telemetry(days, Vec::new()), None);
    let c = item(&a.cross, RuleKey::CrossCommit).expect("commit item");
    assert!(
        c.phase == Phase::EarlySignal
            && c.summary.contains(
                "nearly reached in 24 min of 7.8 h of use over 7 days from 2026-09-28 to 2026-10-04 (by workload: \
                 local AI use 100 %)"
            )
            && c.summary
                .contains("1 day with at least 10 min near the limit, fewer than the 3 needed."),
        "{:?} {}",
        c.phase,
        c.summary
    );
}

/// DEC-213, DEC-206 (BC-2956): the cause and when lines of X.commit take the episodes of the workloads its finding
/// counts: not an episode without a workload label, nor one of a workload with no seconds in the window.
#[test]
fn x_commit_cause_covers_the_workloads_its_finding_counts() {
    let mut t = spread_commit_week();
    let mut eps = episodes(ResourceKind::Commit, "", Tag::Offload, &[1, 2, 3, 4, 5]);
    for (e, (w, image)) in eps.iter_mut().zip([
        (Some(Workload::Build), "cargo.exe"),
        (Some(Workload::Game), "game.exe"),
        (Some(Workload::Other), "firefox.exe"),
        (None, "unlabelled.exe"),
        (Some(Workload::Vr), "vrapp.exe"),
    ]) {
        e.workload = w;
        e.top = vec![(image.to_owned(), 1.0)];
    }
    t.episodes = eps;
    let a = run(&t, None);
    let c = item(&a.cross, RuleKey::CrossCommit).expect("commit item");
    let (cause, when) = (&c.evidence[0], &c.evidence[1]);
    assert!(
        cause.source == super::super::Source::Cause
            && [
                "cargo.exe",
                "game.exe",
                "firefox.exe",
                "Compiling",
                "Gaming",
                "General use"
            ]
            .iter()
            .all(|s| cause.value.contains(s))
            && ["unlabelled.exe", "vrapp.exe", "no workload", "VR"]
                .iter()
                .all(|s| !cause.value.contains(s))
            && when.value.starts_with("3 times on 3 days"),
        "{} / {}",
        cause.value,
        when.value
    );
}

/// DEC-213, H1-04: the stress-tool seconds stay out of the whole use and of the split: general use under a stress
/// tool leaves only its seconds without it, and none of its commit pressure.
#[test]
fn x_commit_leaves_the_stress_tool_seconds_out_of_the_whole_use() {
    let mut days = Vec::new();
    for d in 0..5 {
        let mut b = agg(Workload::Build, d, 3600);
        b.on.push((ResourceRef::new(ResourceKind::Commit, ""), 600));
        days.push(b);
        let mut o = agg(Workload::Other, d, 3600);
        o.on.push((ResourceRef::new(ResourceKind::Commit, ""), 1800));
        days.push(o);
    }
    let mut t = telemetry(days, Vec::new());
    t.stress_tools = vec!["prime95.exe".to_owned()];
    t.cross_days = (0..5)
        .map(|n| CrossDay {
            stress_seconds: 1800,
            stress_commit_on: 1800,
            ..cross_day(n, Workload::Other)
        })
        .collect();
    let a = run(&t, None);
    let c = item(&a.cross, RuleKey::CrossCommit).expect("commit item");
    assert!(
        c.summary
            .contains("in 50 min of 7.5 h of use over 5 days from 2026-09-30 to 2026-10-04 (by workload: compiling 100 %)")
            && c.notes
                .iter()
                .any(|n| n.contains("with a stress tool running (prime95.exe) left out")),
        "{} {:?}",
        c.summary,
        c.notes
    );
}

/// DEC-213 (BC-2956): X.power's day sums the workloads of the day, as its share does: 400 s at the power limit while
/// compiling and 400 s in general use make three days of 10 min or more.
#[test]
fn a_power_limit_day_sums_the_workloads_of_the_day() {
    let mut days = Vec::new();
    for d in 0..3 {
        for w in [Workload::Build, Workload::Other] {
            let mut a = agg(w, d, 3000);
            a.on.push((ResourceRef::new(ResourceKind::CpuAll, ""), 1000));
            a.tags.push((Tag::PptLimit, 400));
            days.push(a);
        }
    }
    let a = run(&telemetry(days, Vec::new()), None);
    let p = item(&a.cross, RuleKey::CrossPower).expect("power item");
    assert!(
        p.confidence == ConfidenceClass::High
            && p.summary
                .contains("3 days with at least 10 min at a power limit."),
        "{:?} {}",
        p.confidence,
        p.summary
    );
}

/// AGENTS.md section 15: garbage day aggregates and episodes (no seconds with ON-seconds, the largest counts, a NaN
/// confidence, NaN and negative shares, an episode that ends before it starts) give whole-PC items without a panic
/// and without "NaN" in their texts.
#[test]
fn whole_pc_memory_and_commit_items_survive_garbage() {
    let mut days = Vec::new();
    let mut empty = agg(Workload::Build, 1, 0);
    empty
        .on
        .push((ResourceRef::new(ResourceKind::Commit, ""), u64::MAX));
    empty.confidence_sum = f64::NAN;
    days.push(empty);
    let mut huge = agg(Workload::Other, 2, u64::MAX);
    huge.on
        .push((ResourceRef::new(ResourceKind::Commit, ""), u64::MAX));
    huge.on
        .push((ResourceRef::new(ResourceKind::Mem, ""), u64::MAX / 2));
    days.push(huge);
    let mut game = agg(Workload::Game, 3, 3600);
    game.on
        .push((ResourceRef::new(ResourceKind::Commit, ""), 1800));
    game.on.push((ResourceRef::new(ResourceKind::Mem, ""), 900));
    days.push(game);
    let mut t = telemetry(days, Vec::new());
    let mut eps = episodes(ResourceKind::Commit, "", Tag::Offload, &[1, 2]);
    eps.extend(episodes(ResourceKind::Mem, "", Tag::Offload, &[3]));
    for e in &mut eps {
        e.workload = Some(Workload::Game);
        e.top = vec![("a.exe".to_owned(), f64::NAN), ("b.exe".to_owned(), -1.0)];
    }
    eps[0].end = Timestamp::from_secs(NOW - 3 * DAY);
    t.episodes = eps;
    let a = run(&t, None);
    let texts: Vec<&str> = a
        .cross
        .iter()
        .filter(|i| matches!(i.rule, RuleKey::CrossMemory | RuleKey::CrossCommit))
        .flat_map(|i| {
            i.user_texts()
                .into_iter()
                .chain(i.evidence.iter().map(|e| e.value.as_str()))
        })
        .collect();
    assert!(
        !texts.is_empty() && texts.iter().all(|s| !s.contains("NaN")),
        "{texts:?}"
    );
}

/// GAME-TARGET (274): the game of a session from garbage: an empty stored game falls back to the CPU shares, shares
/// that are not finite and empty names are skipped, an oversized game is cut to the shown length, a control
/// character is dropped, and a session of compilers alone names none.
#[test]
fn the_game_of_a_session_survives_garbage() {
    let mut s = session(Workload::Game, 0, 3600);
    s.game = Some(String::new());
    s.top = vec![
        (String::new(), 0.9),
        ("nan.exe".to_owned(), f64::NAN),
        ("inf.exe".to_owned(), f64::INFINITY),
        ("rustc.exe".to_owned(), 0.5),
        ("game.exe".to_owned(), 0.2),
    ];
    assert_eq!(s.game_image(), Some("game.exe"));
    s.top.retain(|(i, _)| i != "game.exe");
    assert_eq!(s.game_image(), None);
    s.game = Some(format!("{}.exe", "g".repeat(10_000)));
    let shown = game_name(&s).unwrap_or_default();
    assert!(!shown.is_empty() && shown.len() <= 64, "{}", shown.len());
    s.game = Some("bad\u{7}name.exe".to_owned());
    assert_eq!(game_name(&s).as_deref(), Some("badname.exe"));
}

// --- The context's readers and the aggregates, pinned by their own bounds (item 426) ----------------------------

/// `f` on a context over `items` as the inventory, `facts` and the telemetry `t`.
fn read_ctx<R>(
    t: &WorkloadTelemetry,
    items: &[(&str, &str)],
    facts: &PlatformFacts,
    f: impl FnOnce(&Ctx<'_>) -> R,
) -> R {
    let items = items
        .iter()
        .map(|(k, v)| perfy_model::inventory::Item::new(k, v).unwrap())
        .collect();
    let inv = Snapshot::new(Timestamp::from_secs(NOW), items).unwrap();
    let inputs = WorkloadInputs {
        now: Timestamp::from_secs(NOW),
        telemetry: t,
        day0: None,
        inventory: Some(&inv),
        facts,
        history: None,
        power_limits: None,
    };
    f(&Ctx {
        inputs: &inputs,
        today: Date::of(inputs.now),
    })
}

/// The GPU an item is sized against: a discrete one first; else the one of no stated kind with the most memory, the
/// first of equals; a card of a stated other kind, or of no memory, is none.
#[test]
fn the_discrete_gpu_is_the_discrete_one_or_the_largest_of_no_stated_kind() {
    let t = telemetry(Vec::new(), Vec::new());
    let facts = PlatformFacts::builtin();
    let pick = |items: &[(&str, &str)]| read_ctx(&t, items, &facts, |c| c.discrete_gpu());
    let gib = |n: u64| Some(n << 30);
    assert_eq!(
        pick(&[
            ("gpu.0.device", "1002:aaaa"),
            ("gpu.0.vram", "8 GiB"),
            ("gpu.1.device", "10de:bbbb"),
            ("gpu.1.vram", "16 GiB"),
        ]),
        Some(("10de:bbbb".to_owned(), gib(16)))
    );
    assert_eq!(
        pick(&[
            ("gpu.0.device", "1002:aaaa"),
            ("gpu.0.vram", "8 GiB"),
            ("gpu.1.device", "10de:bbbb"),
            ("gpu.1.vram", "8 GiB"),
        ]),
        Some(("1002:aaaa".to_owned(), gib(8)))
    );
    assert_eq!(
        pick(&[
            ("gpu.0.device", "1002:aaaa"),
            ("gpu.0.vram", "32 GiB"),
            ("gpu.1.kind", "discrete"),
            ("gpu.1.device", "10de:bbbb"),
            ("gpu.1.vram", "8 GiB"),
        ]),
        Some(("10de:bbbb".to_owned(), gib(8)))
    );
    assert_eq!(
        pick(&[
            ("gpu.0.kind", "integrated"),
            ("gpu.0.device", "8086:a780"),
            ("gpu.0.vram", "1 GiB"),
        ]),
        None
    );
    assert_eq!(pick(&[("gpu.0.device", "1002:aaaa")]), None);
}

/// The fact of a GPU is the valid one of its own device id, not the first valid fact of the table.
#[test]
fn the_gpu_fact_is_the_valid_one_of_the_cards_device() {
    use crate::advice::facts::{Fact, GpuSpec};
    let spec = |device: &str| GpuSpec {
        device: device.to_owned(),
        name: format!("card {device}"),
        vram_bytes: 8 << 30,
        vram_bandwidth_gbps: 400,
    };
    let facts = PlatformFacts {
        gpus: vec![
            Fact::new(spec("1002:aaaa"), day(0), "test", None),
            Fact::new(spec("10de:bbbb"), day(0), "test", None),
            Fact::new(spec("10de:cccc"), day(400), "test", None),
        ],
        ..PlatformFacts::default()
    };
    let t = telemetry(Vec::new(), Vec::new());
    let fact_of = |device: &str| {
        read_ctx(
            &t,
            &[("gpu.0.kind", "discrete"), ("gpu.0.device", device)],
            &facts,
            |c| c.gpu_fact_of(Some(device)).map(|f| f.value.device.clone()),
        )
    };
    assert_eq!(fact_of("10de:bbbb").as_deref(), Some("10de:bbbb"));
    assert_eq!(fact_of("10de:cccc"), None, "an expired fact");
}

/// A module of `CMK32GX5M2B5600C36` (DDR5-5600) at `configured`, on `bank`.
fn rated_module(i: usize, bank: &str, configured: &str) -> Vec<(String, String)> {
    vec![
        (format!("memory.{i}.bank"), bank.to_owned()),
        (
            format!("memory.{i}.configured_speed"),
            configured.to_owned(),
        ),
        (
            format!("memory.{i}.part_number"),
            "CMK32GX5M2B5600C36".to_owned(),
        ),
    ]
}

/// The Memory profile check compares the modules' lowest configured speed with the speed it advises: the lowest rated
/// speed, at most the processor's official one with two modules on a channel; none when a module's rating is not read
/// or the advised speed is not above the configured one.
#[test]
fn the_profile_speeds_follow_the_rating_the_population_and_the_configured_speed() {
    use crate::advice::facts::{Fact, MemorySpec};
    let t = telemetry(Vec::new(), Vec::new());
    let speeds = |owned: &[(String, String)], extra: &[(&str, &str)], facts: &PlatformFacts| {
        let mut items: Vec<(&str, &str)> = owned
            .iter()
            .map(|(k, v)| (k.as_str(), v.as_str()))
            .collect();
        items.extend_from_slice(extra);
        read_ctx(&t, &items, facts, |c| c.profile_speeds())
    };
    let builtin = PlatformFacts::builtin();
    let pair = |configured: &str| {
        let mut m = rated_module(0, "P0 CHANNEL A", configured);
        m.extend(rated_module(1, "P0 CHANNEL B", configured));
        m
    };
    assert_eq!(
        speeds(&pair("4800 MT/s"), &[], &builtin),
        Some((4800, 5600))
    );
    assert_eq!(
        speeds(&pair("5600 MT/s"), &[], &builtin),
        None,
        "the advised speed is the configured one"
    );
    // A module that reports a speed and no part number leaves the rating unread.
    let mut unrated = pair("4800 MT/s");
    unrated.retain(|(k, _)| k != "memory.1.part_number");
    assert_eq!(speeds(&unrated, &[], &builtin), None);
    // Two modules on a channel: the processor's own official speed bounds the advice, from its own fact.
    let mut four = rated_module(0, "P0 CHANNEL A", "4800 MT/s");
    four.extend(rated_module(1, "P0 CHANNEL A", "4800 MT/s"));
    four.extend(rated_module(2, "P0 CHANNEL B", "4800 MT/s"));
    four.extend(rated_module(3, "P0 CHANNEL B", "4800 MT/s"));
    let spec = |cpu: &str, two: u32| {
        Fact::new(
            MemorySpec {
                cpu: cpu.to_owned(),
                one_dimm_per_channel_mts: 5600,
                two_dimms_per_channel_mts: two,
            },
            day(0),
            "test",
            None,
        )
        .fixed()
    };
    let own = PlatformFacts {
        memory: vec![spec("Other CPU", 3200), spec("Ryzen 9 7950X", 5200)],
        ..PlatformFacts::default()
    };
    assert_eq!(
        speeds(
            &four,
            &[("cpu.name", "AMD Ryzen 9 7950X 16-Core Processor")],
            &own
        ),
        Some((4800, 5200))
    );
}

/// A session's peak counts for the severity only from the ON onset (0.6) and when it is a number; the mean of the
/// qualifying peaks, else the default.
#[test]
fn the_severity_from_peaks_counts_only_the_peaks_that_reached_the_onset() {
    let facts = PlatformFacts::builtin();
    let severity = |peaks: &[f64]| {
        let sessions = peaks
            .iter()
            .enumerate()
            .map(|(i, p)| {
                let mut s = session(Workload::Game, i as i64, 3600);
                s.peaks = vec![(gpu(), *p)];
                s
            })
            .collect();
        read_ctx(&telemetry(Vec::new(), sessions), &[], &facts, |c| {
            c.severity(Some(Workload::Game), ResourceKind::Gpu)
        })
    };
    assert_eq!(severity(&[0.3, 0.5]), DEFAULT_SEVERITY, "below the onset");
    assert_eq!(severity(&[f64::INFINITY]), DEFAULT_SEVERITY, "not a number");
    assert_eq!(severity(&[f64::NAN, 0.8]), 0.8);
    assert_eq!(severity(&[0.3, 0.8, 1.0]), 0.9, "the peaks of 0.8 and 1.0");
    assert_eq!(
        severity(&[DEFAULT_SEVERITY]),
        DEFAULT_SEVERITY,
        "at the onset"
    );
}

/// A day's label confidence is the mean over its counted seconds, and unknown without any.
#[test]
fn the_confidence_of_an_aggregate_is_unknown_without_counted_seconds() {
    let mut d = agg(Workload::Game, 0, 100);
    d.confidence_sum = 0.0;
    d.confidence_n = 0;
    assert_eq!(Agg::of(&[d.clone()], Workload::Game).confidence(), None);
    d.confidence_sum = 40.0;
    d.confidence_n = 50;
    assert_eq!(Agg::of(&[d], Workload::Game).confidence(), Some(0.8));
}

/// The whole use counts the workloads that have seconds, and names its days as one date or a range.
#[test]
fn the_whole_use_counts_workloads_with_seconds_and_names_one_day_or_a_range() {
    let days = [
        agg(Workload::Game, 3, 600),
        agg(Workload::Build, 3, 0),
        agg(Workload::Game, 1, 600),
    ];
    let aggs: Vec<(Workload, Agg)> = [Workload::Game, Workload::Build]
        .into_iter()
        .map(|w| (w, Agg::of(&days, w)))
        .collect();
    let whole = WholeUse::of(&days, &aggs);
    assert_eq!(whole.workloads.len(), 1);
    assert_eq!(whole.range(), format!(" from {} to {}", day(3), day(1)));
    let one = WholeUse::of(&days[..1], &aggs);
    assert_eq!(one.range(), format!(" on {}", day(3)));
    assert_eq!(WholeUse::of(&[], &aggs).range(), "");
}

/// The median frame rate of the sessions counts the finite positive medians only, takes the upper median of an even
/// count and says how many sessions it is of; the capped-time figure needs every session to have been measured.
#[test]
fn the_median_frame_rates_count_only_positive_finite_values() {
    let rates = [0.0, -5.0, f64::INFINITY, f64::NAN, 60.0, 144.0, 90.0, 120.0];
    let mut sessions: Vec<SessionSummary> = rates
        .iter()
        .enumerate()
        .map(|(i, r)| {
            let mut s = session(Workload::Game, i as i64, 3600);
            s.fps_p50 = Some(*r);
            s.fps_capped = Some(CappedFps {
                seconds: 100,
                p50: Some(*r),
            });
            s
        })
        .collect();
    fn refs(v: &[SessionSummary]) -> Vec<&SessionSummary> {
        v.iter().collect()
    }
    assert_eq!(median_fps(&refs(&sessions)), Some((120.0, 4)));
    assert_eq!(capped_fps(&refs(&sessions)), Some((120.0, 4)));
    assert_eq!(median_fps(&refs(&sessions[..4])), None);
    sessions[0].fps_capped = None;
    assert_eq!(
        capped_fps(&refs(&sessions)),
        None,
        "one session not measured"
    );
}

/// The display's rates are finite numbers above 0 and at most 1000 Hz; a VRR range needs a low end below its high end.
#[test]
fn the_display_rates_and_the_vrr_range_are_read_with_their_bounds() {
    assert_eq!(plausible_hz(0.0), None);
    assert_eq!(plausible_hz(f64::NAN), None);
    assert_eq!(plausible_hz(1000.0), Some(1000.0));
    assert_eq!(plausible_hz(1000.5), None);
    let range = |vrr: &str| {
        let snap = Snapshot::new(
            Timestamp::from_secs(NOW),
            vec![perfy_model::inventory::Item::new("display.0.vrr", vrr).unwrap()],
        )
        .unwrap();
        vrr_range(crate::advice::rules::Inv(Some(&snap)), Some(0))
    };
    assert_eq!(range("48-144 Hz"), Some((48.0, 144.0)));
    assert_eq!(range("60-60 Hz"), None);
    assert_eq!(range("144-48 Hz"), None);
    assert_eq!(range("not advertised"), None);
}

/// A day's seconds in a state add up over its entries.
#[test]
fn a_days_seconds_in_a_state_add_up() {
    let mut d = agg(Workload::Game, 0, 100);
    d.states = vec![(State::Capped, 5), (State::Limited, 7), (State::Capped, 3)];
    assert_eq!(day_state(&d, State::Capped), 8);
    assert_eq!(day_state(&d, State::Limited), 7);
}

/// The AI tag items say their own condition, and the render minimum counts renders.
#[test]
fn the_ai_tags_and_the_render_minimum_have_their_own_words() {
    let said: Vec<&str> = [
        Tag::WrongGpu,
        Tag::VramTaken,
        Tag::KvGrowth,
        Tag::CpuSplit,
        Tag::Thermal,
    ]
    .into_iter()
    .map(tag_text)
    .collect();
    assert_eq!(
        said,
        [
            "the model ran on the integrated GPU",
            "other programs held the graphics memory the model needed",
            "the model's graphics memory grew out of VRAM",
            "the model's threads kept half of the logical processors busy",
            "the condition held",
        ]
    );
    let m = Minimum::of(Workload::Render).unwrap();
    assert!(
        minimum_words(m, Workload::Render).contains("3 renders"),
        "{}",
        minimum_words(m, Workload::Render)
    );
}

/// An item that is not advised shows its purchase as an option in a note; an advised purchase with no free fix is the
/// advice, one after free fixes becomes that advice once none is shown, a queued one stays queued; the score is
/// share x severity x confidence over one plus the cost class.
#[test]
fn finishing_an_item_settles_its_purchase_and_scores_it_by_cost() {
    let with = |status: PurchaseStatus, cost: Cost, actions: bool| {
        let mut i = TelemetryItem::new(RuleKey::GameGpu, Some(Workload::Game), 0.5, "s".to_owned());
        i.purchase = Some(Purchase {
            text: "A faster card.".to_owned(),
            cost,
            status,
        });
        if actions {
            i.actions.push("Do this.".to_owned());
        }
        i
    };
    let finish = |i| finish_as(i, 0.8, Some(0.9), false, false, None, true);
    let status = |i: &TelemetryItem| i.purchase.as_ref().map(|p| p.status.clone());
    let after = finish(with(PurchaseStatus::AfterFreeFixes, Cost::Medium, false));
    assert_eq!(status(&after), Some(PurchaseStatus::Advised));
    // A shown free fix keeps the wait, a queued purchase stays queued.
    let shown = finish(with(PurchaseStatus::AfterFreeFixes, Cost::Medium, true));
    assert_eq!(status(&shown), Some(PurchaseStatus::AfterFreeFixes));
    let behind = PurchaseStatus::Queued {
        behind: vec!["D2".to_owned()],
    };
    let queued = finish(with(behind.clone(), Cost::Medium, false));
    assert_eq!(status(&queued), Some(behind));
    // Cost classes: free 0, low 1, medium 2.
    assert!(
        (shown.score - 0.5 * 0.8 * 0.9).abs() < 1e-9,
        "{}",
        shown.score
    );
    assert!(
        (after.score - 0.5 * 0.8 * 0.9 / 3.0).abs() < 1e-9,
        "{}",
        after.score
    );
    let low = finish(with(PurchaseStatus::Advised, Cost::Low, false));
    assert!(
        (low.score - 0.5 * 0.8 * 0.9 / 2.0).abs() < 1e-9,
        "{}",
        low.score
    );
    // An information item keeps the purchase as an option, in a note.
    let info = finish_info(
        with(PurchaseStatus::Advised, Cost::Low, false),
        0.8,
        Some(0.9),
        false,
        false,
        true,
    );
    assert_eq!(info.purchase, None);
    assert_eq!(info.phase, Phase::Ok);
    assert!(
        info.notes
            .iter()
            .any(|n| n == "An option, not advice: A faster card."),
        "{:?}",
        info.notes
    );
}

/// The data of a workload older than two weeks is information only: its purchase waits notes go with the purchase, the
/// other notes stay.
#[test]
fn an_aged_out_item_drops_the_notes_of_its_purchase_wait_only() {
    let mut i = TelemetryItem::new(RuleKey::GameGpu, Some(Workload::Game), 0.5, "s".to_owned());
    i.notes = vec![
        PURCHASE_WAITS.to_owned(),
        "A note that stays.".to_owned(),
        PURCHASE_WAITS_RECURRENCE.to_owned(),
    ];
    let mut items = [i];
    age_out(&mut items, day(20));
    assert_eq!(items[0].phase, Phase::Ok);
    assert_eq!(items[0].notes.len(), 2, "{:?}", items[0].notes);
    assert_eq!(items[0].notes[0], "A note that stays.");
    assert!(items[0].notes[1].starts_with(&format!("Last seen on {}", day(20))));
}

/// The terminal report of the texts: an advised item without a step and a text with a code are listed.
#[test]
fn the_advice_lists_the_items_without_a_step_and_the_texts_with_codes() {
    let mut a = run(&telemetry(Vec::new(), Vec::new()), None);
    assert!(a.without_step().is_empty() && a.wording_problems().is_empty());
    a.cross.push(TelemetryItem::new(
        RuleKey::CrossMemory,
        None,
        0.5,
        "The CPU_1T was busy.".to_owned(),
    ));
    assert_eq!(a.without_step(), [RuleKey::CrossMemory.id()]);
    let problems = a.wording_problems();
    assert!(!problems.is_empty(), "{problems:?}");
    assert!(
        problems.iter().all(|p| p.starts_with("X.memory: ")),
        "{problems:?}"
    );
}

/// `n` days of VR of 3,600 s with the GPU limiting 2,400 s, the PC's Wi-Fi sending the stream `air` s, the network busy
/// `net` s and the video encoder limiting `encoder` s a day.
fn vr_days(air: u64, net: u64, encoder: u64) -> WorkloadTelemetry {
    let mut days = Vec::new();
    let mut sessions = Vec::new();
    for d in 0..4 {
        let mut v = agg(Workload::Vr, d, 3600);
        v.dominant = vec![(gpu(), 2400)];
        v.on = vec![(ResourceRef::new(ResourceKind::Net, "wlan"), net)];
        v.tags = vec![(Tag::EncoderBound, encoder), (Tag::AirLink, air)];
        days.push(v);
        sessions.push(session(Workload::Vr, d, 3600));
    }
    telemetry(days, sessions)
}

/// Without the overlaps counted, VR.airlink needs some seconds of the PC's own Wi-Fi sending the stream and its link
/// busy for 5 % of the VR time or more.
#[test]
fn wireless_vr_without_overlaps_needs_air_seconds_and_a_busy_link() {
    let fires = |air: u64, net: u64| {
        let a = run(&vr_days(air, net, 0), None);
        item(&section(&a, Workload::Vr).items, RuleKey::VrAirLink).is_some()
    };
    // 5 % of 3,600 s is 180 s.
    assert!(fires(3000, 180));
    assert!(!fires(3000, 179), "the link busy below 5 %");
    assert!(!fires(0, 600), "no second of the PC's own Wi-Fi");
    assert!(!fires(1, 100), "a second of Wi-Fi alone");
}

/// A GPU purchase for VR waits while the video encoder limits streaming for 10 % of the time or more.
#[test]
fn the_vr_gpu_purchase_needs_the_encoder_below_ten_percent() {
    let purchase = |encoder: u64| {
        let a = run(&vr_days(0, 0, encoder), None);
        item(&section(&a, Workload::Vr).items, RuleKey::VrGpu)
            .expect("VR.gpu")
            .purchase
            .is_some()
    };
    // 10 % of 3,600 s is 360 s.
    assert!(purchase(359));
    assert!(!purchase(360));
}

/// The GPU's cause line in VR names the episodes of VR only.
#[test]
fn the_vr_gpu_item_names_the_cause_of_the_vr_episodes() {
    let has_cause = |w: Workload| {
        let mut t = vr_days(0, 0, 0);
        t.episodes = episodes(ResourceKind::Gpu, "1002:7550", Tag::Thermal, &[1])
            .into_iter()
            .map(|mut e| {
                e.workload = Some(w);
                e.top = vec![("vrserver.exe".to_owned(), 0.9)];
                e
            })
            .collect();
        let a = run(&t, None);
        item(&section(&a, Workload::Vr).items, RuleKey::VrGpu)
            .expect("VR.gpu")
            .evidence
            .iter()
            .any(|e| e.source == crate::advice::Source::Cause)
    };
    assert!(has_cause(Workload::Vr));
    assert!(!has_cause(Workload::Game));
}

/// X.memory lists the memory shortage of the workloads that had some, not of those that had none.
#[test]
fn x_memory_lists_only_the_workloads_that_ran_short() {
    let mut t = memory_pressure(6);
    for d in 0..6 {
        t.days.push(agg(Workload::Game, d, 3600));
    }
    let inv = memory_inventory("DDR5", 2, 32, 4, &[]);
    let m = memory_item(&t, &inv, &PlatformFacts::builtin());
    let lines: Vec<&str> = m
        .evidence
        .iter()
        .filter(|e| e.value.starts_with("memory short ") && e.value.ends_with(" time"))
        .map(|e| e.value.as_str())
        .collect();
    assert_eq!(lines.len(), 1, "{lines:?}");
    assert!(lines[0].contains("local AI"), "{lines:?}");
}

/// X.memory's ceiling for a local model comes with the memory speed and a workload of local AI that ran short of memory.
#[test]
fn x_memory_gives_the_local_model_ceiling_only_for_ai_that_ran_short() {
    let ceiling = |t: &WorkloadTelemetry| {
        let inv = memory_inventory(
            "DDR5",
            2,
            32,
            4,
            &[
                ("memory.0.configured_speed", "4800 MT/s"),
                ("memory.1.configured_speed", "4800 MT/s"),
            ],
        );
        memory_item(t, &inv, &PlatformFacts::builtin()).ceiling
    };
    assert!(
        ceiling(&memory_pressure(6))
            .is_some_and(|c| c.starts_with("Enough free memory stops the paging")),
        "AI that ran short"
    );
    // Another workload ran short, and local AI did not.
    let mut other = memory_pressure(6);
    for d in &mut other.days {
        d.on.clear();
    }
    for d in 0..6 {
        let mut g = agg(Workload::Game, d, 3600);
        g.on.push((ResourceRef::new(ResourceKind::Mem, ""), 900));
        other.days.push(g);
    }
    assert_eq!(ceiling(&other), None, "games ran short, local AI did not");
}

/// A fact of the board's memory that expired names neither its maximum nor itself as a source.
#[test]
fn an_expired_board_fact_is_not_used_for_the_boards_maximum() {
    let t = memory_pressure(6);
    let inv = memory_inventory(
        "DDR5",
        2,
        32,
        4,
        &[
            ("board.manufacturer", "Micro-Star International Co., Ltd."),
            ("board.product", "MPG X870E CARBON WIFI (MS-7E49)"),
        ],
    );
    let mut facts = PlatformFacts::builtin();
    let fresh = memory_item(&t, &inv, &facts);
    assert!(
        fresh
            .sources
            .iter()
            .any(|s| s.starts_with("fact board memory"))
    );
    for f in &mut facts.boards {
        f.as_of = day(3000);
    }
    let stale = memory_item(&t, &inv, &facts);
    assert!(
        stale
            .sources
            .iter()
            .all(|s| !s.starts_with("fact board memory")),
        "{:?}",
        stale.sources
    );
    assert!(
        stale
            .purchase
            .iter()
            .all(|p| !p.text.contains("the board takes at most")),
        "{:?}",
        stale.purchase
    );
}

/// X.commit is for the time the RAM itself rarely ran short: under 1 % of the time of the workloads that were near the
/// limit.
#[test]
fn x_commit_needs_the_ram_short_in_under_one_percent_of_the_time() {
    let commit_item = |mem_on: u64| {
        let mut days = Vec::new();
        for d in 0..5 {
            let mut a = agg(Workload::Other, d, 3600);
            a.on.push((ResourceRef::new(ResourceKind::Commit, ""), 1800));
            a.on.push((ResourceRef::new(ResourceKind::Mem, ""), mem_on));
            days.push(a);
        }
        item(
            &run(&telemetry(days, Vec::new()), None).cross,
            RuleKey::CrossCommit,
        )
        .cloned()
    };
    // 1 % of 3,600 s is 36 s.
    assert!(commit_item(35).is_some());
    assert!(commit_item(36).is_none());
}

/// The mean confidence of the cross items is unknown, not a number, when no second carries one.
#[test]
fn a_cross_item_without_label_confidence_has_a_finite_score() {
    let mut t = memory_pressure(6);
    for d in &mut t.days {
        d.confidence_sum = 0.0;
        d.confidence_n = 0;
    }
    let a = run(&t, None);
    let m = item(&a.cross, RuleKey::CrossMemory).expect("memory item");
    assert!(m.score.is_finite() && m.score == 0.0, "{}", m.score);
}

/// Three days of builds of `seconds` with all cores ON `on` s and `thermal` s at the temperature limit, whose lost
/// clock the scan read `read` s of and did not read `unread` s of (the time not checked for a stress tool).
fn cooling_week(
    seconds: u64,
    on: u64,
    thermal: u64,
    (read, unread): (u64, u64),
) -> WorkloadTelemetry {
    let days = (0..3)
        .map(|d| {
            let mut a = agg(Workload::Build, d, seconds);
            a.on.push((ResourceRef::new(ResourceKind::CpuAll, ""), on));
            a.tags.push((Tag::ThermalLimit, thermal));
            a.tags.push((Tag::ClockDeficit, thermal));
            a
        })
        .collect();
    let mut t = telemetry(days, Vec::new());
    t.cross_days = (0..3)
        .map(|n| CrossDay {
            thermal_read: read,
            thermal_deficit: read,
            unchecked: Unchecked {
                lost_clock: unread,
                thermal_hours: if unread > 0 { 0b11 << 10 } else { 0 },
                ..Unchecked::default()
            },
            ..cross_day(n, Workload::Build)
        })
        .collect();
    with_clocks(t)
}

/// X.cooling concludes from the lost-clock seconds that no stress-tool check covered only when leaving them out keeps
/// its verdict, share and days alike.
#[test]
fn x_cooling_is_sure_only_when_the_lost_clock_not_checked_keeps_its_verdict() {
    let phase = |t: &WorkloadTelemetry| {
        item(&run_boosting(t).cross, RuleKey::CrossCooling)
            .expect("cooling item")
            .phase
    };
    assert_eq!(
        phase(&cooling_week(3600, 3600, 3000, (3000, 0))),
        Phase::Advised
    );
    // All the all-core time not checked while seconds at the limit remain: no share to judge.
    assert_eq!(
        phase(&cooling_week(3600, 1000, 3000, (2000, 1000))),
        Phase::EarlySignal
    );
    // The share of the time falls from 30 % to under 20 % once the time not checked is left out; every day still
    // holds 10 min of it.
    assert_eq!(
        phase(&cooling_week(12_000, 10_000, 3000, (1500, 1500))),
        Phase::EarlySignal
    );
}

/// A thermal limit with no all-core time is no cooling item.
#[test]
fn a_thermal_limit_without_all_core_time_is_no_cooling_item() {
    let mut t = hot_days(3000);
    for d in &mut t.days {
        d.on.clear();
    }
    assert!(item(&run_boosting(&t).cross, RuleKey::CrossCooling).is_none());
}

/// The measured clocks count with seconds; the cool-start clock only when it is a clock above the runs' own first
/// seconds, and is named as the reference of the loss.
#[test]
fn the_cooling_text_reads_clocks_with_seconds_and_a_cool_start_clock_above_the_first_seconds() {
    let clocks = |seconds: u64, learned: Option<f64>| {
        let mut t = hot_days(3000);
        t.cooling = Some(CoolingClocks {
            seconds,
            clock_mhz: 4000.0,
            reference_mhz: 5000.0,
            temp_c: Some(95.0),
            learned: learned.map(|mhz| LearnedClock {
                mhz,
                starts: 12,
                days: 30,
            }),
        });
        let a = run_boosting(&t);
        let c = item(&a.cross, RuleKey::CrossCooling).expect("cooling item");
        format!("{} {}", c.summary, c.ceiling.as_deref().unwrap_or_default())
    };
    assert!(!clocks(0, None).contains("GHz"), "no seconds of clocks");
    assert!(clocks(1, None).contains("GHz"));
    let cool = "the clock of the runs that started cool";
    let first = "the clock of the first seconds";
    assert!(clocks(9000, Some(6000.0)).contains(cool));
    assert!(clocks(9000, Some(6000.0)).contains("From a cool start"));
    for mhz in [4000.0, 5000.0, f64::INFINITY, 0.0, -5.0] {
        let s = clocks(9000, Some(mhz));
        assert!(s.contains(first) && !s.contains(cool), "{mhz}: {s}");
        assert!(s.contains("At the limit it held"), "{mhz}: {s}");
    }
}

/// X.cooling names the programs of the temperature-limit episodes of the workloads it counts only.
#[test]
fn x_cooling_names_the_programs_of_its_own_episodes() {
    let mut t = hot_days(3000);
    let episode = |workload: Workload, tagged: bool, image: &str| {
        let mut e = episodes(ResourceKind::CpuAll, "", Tag::ThermalLimit, &[1]);
        for x in &mut e {
            x.workload = Some(workload);
            x.top = vec![(image.to_owned(), 0.9)];
            if !tagged {
                x.tags = Tags::default();
            }
        }
        e
    };
    t.episodes = [
        episode(Workload::Build, true, "builder.exe"),
        episode(Workload::Build, false, "untagged.exe"),
        episode(Workload::Game, true, "game.exe"),
    ]
    .concat();
    let a = run_boosting(&t);
    let c = item(&a.cross, RuleKey::CrossCooling).expect("cooling item");
    let cause = c
        .evidence
        .iter()
        .find(|e| e.source == crate::advice::Source::Cause)
        .expect("a cause line")
        .value
        .clone();
    assert!(cause.contains("builder.exe"), "{cause}");
    assert!(
        !cause.contains("untagged.exe") && !cause.contains("game.exe"),
        "{cause}"
    );
}

/// GAME.display on `mode` and `vrr` with the extra inventory `extra` (as `display_item_on`).
fn display_item_with(
    (mode, vrr): (&str, &str),
    extra: &[(&str, &str)],
    fps: f64,
    h: f64,
) -> TelemetryItem {
    let mut t = gpu_bound_games(3, 0.1);
    for d in &mut t.days {
        d.states = vec![(State::Capped, 2000), (State::Limited, 1600)];
    }
    for s in &mut t.sessions {
        s.fps_p50 = Some(fps);
    }
    t.headroom.push((Workload::Game, h));
    running_at(&mut t, mode_hz(mode));
    let mut items = vec![("display.0.mode", mode), ("display.0.vrr", vrr)];
    items.extend_from_slice(extra);
    let a = run_on(&t, None, &items);
    item(&section(&a, Workload::Game).items, RuleKey::GameDisplay)
        .expect("GAME.display")
        .clone()
}

/// A display at 60 Hz with VRR is not a fast VRR display: the game at its refresh is held by a frame cap or vsync as
/// on any display, not told that nothing is to change; the gain bound is a minimum met at exactly 10 %; a higher rate
/// is a setting from 5 % above the running one.
#[test]
fn the_display_item_tells_fast_vrr_the_minimum_gain_and_the_higher_rate_apart() {
    let slow_vrr = display_item_with(("2560x1440 60.00 Hz", "48-60 Hz"), &[], 60.0, 0.45);
    assert!(
        slow_vrr
            .notes
            .iter()
            .all(|n| !n.contains("and the display has VRR")),
        "{:?}",
        slow_vrr.notes
    );
    let fast_vrr = display_item_with(("2560x1440 144.00 Hz", "48-144 Hz"), &[], 144.0, 0.45);
    assert!(
        fast_vrr
            .notes
            .iter()
            .any(|n| n.contains("and the display has VRR: nothing to change")),
        "{:?}",
        fast_vrr.notes
    );
    // 1 / (1 - 0.09090909090909094) is exactly 1.1 in binary floating point: the minimum gain is met.
    let at_minimum = display_item_with(
        ("3840x2160 60.00 Hz", "not advertised"),
        &[],
        60.0,
        0.090_909_090_909_090_94,
    );
    assert!(
        !at_minimum.summary.contains("close to its own limit"),
        "{}",
        at_minimum.summary
    );
    let rates = |r: &'static str| {
        display_item_with(
            ("2560x1440 60.00 Hz", "not advertised"),
            &[("display.0.refresh_rates", r)],
            60.0,
            0.45,
        )
    };
    assert!(
        rates("60.00, 62.00 Hz")
            .actions
            .iter()
            .all(|x| !x.contains("refresh rate to"))
    );
    assert!(
        rates("60.00, 63.00 Hz")
            .actions
            .iter()
            .any(|x| x.contains("refresh rate to 63 Hz"))
    );
}

/// GAME.cpu1t's `X3D` steps: on a processor whose name says X3D (while X3D configuration does not say it does not
/// apply), or with the E-core-style tag of a game on the cores without V-Cache; a configuration check that has too
/// little evidence says so.
#[test]
fn the_x3d_steps_follow_the_processor_name_the_configuration_and_the_misplaced_tag() {
    let item_on = |cpu: Option<&str>, misplaced: u64, d5: Option<Day0State>| {
        let advice = d5.map(|s| day0(RuleId::D5, s));
        let items: Vec<(&str, &str)> = cpu.map(|n| ("cpu.name", n)).into_iter().collect();
        let a = {
            let items: Vec<perfy_model::inventory::Item> = items
                .iter()
                .map(|(k, v)| perfy_model::inventory::Item::new(k, v).unwrap())
                .collect();
            let inv = Snapshot::new(Timestamp::from_secs(NOW), items).unwrap();
            evaluate(&WorkloadInputs {
                now: Timestamp::from_secs(NOW),
                telemetry: &main_thread_games(misplaced),
                day0: advice.as_ref(),
                inventory: Some(&inv),
                facts: &PlatformFacts::builtin(),
                history: Some(&history(None, None)),
                power_limits: None,
            })
        };
        item(&section(&a, Workload::Game).items, RuleKey::GameCpu1t)
            .expect("GAME.cpu1t")
            .clone()
    };
    let x3d_steps = |i: &TelemetryItem| i.actions.iter().any(|a| a.contains("Game Bar"));
    let too_little = |i: &TelemetryItem| {
        i.notes
            .iter()
            .any(|n| n.starts_with("The X3D configuration check has too little evidence"))
    };
    let x3d = Some("AMD Ryzen 7 7800X3D 8-Core Processor");
    let plain = Some("AMD Ryzen 7 7700X 8-Core Processor");
    // The name alone, with no configuration verdict: the steps and the note.
    let i = item_on(x3d, 0, None);
    assert!(x3d_steps(&i) && too_little(&i), "{i:?}");
    // The configuration does not apply: not an X3D part, whatever the name.
    let i = item_on(x3d, 0, Some(Day0State::NotApplicable));
    assert!(!x3d_steps(&i) && !too_little(&i), "{i:?}");
    // No such name and no verdict: no steps.
    let i = item_on(plain, 0, None);
    assert!(!x3d_steps(&i), "{i:?}");
    // The game ran on the cores without V-Cache: the steps, whatever the name.
    let i = item_on(plain, 900, None);
    assert!(x3d_steps(&i) && too_little(&i), "{i:?}");
    // A configuration in place: the steps, and no note of too little evidence.
    let i = item_on(plain, 0, Some(Day0State::Ok));
    assert!(!too_little(&i), "{i:?}");
}

/// A graphics-bound game whose cap holds `capped` seconds of a day of 3,600 s: GAME.gpu with the share of the capped
/// time it excludes.
fn gpu_item_with_cap(capped: u64) -> Option<TelemetryItem> {
    let mut t = gpu_bound_games(3, 0.9);
    for d in &mut t.days {
        d.states = vec![(State::Capped, capped), (State::Limited, 3600 - capped)];
    }
    let a = run(&t, None);
    item(&section(&a, Workload::Game).items, RuleKey::GameGpu).cloned()
}

/// GAME.gpu is for games the cap does not hold for 30 % of the time or more, and says how much of the time it holds.
#[test]
fn game_gpu_excludes_the_capped_time_from_thirty_percent() {
    // 30 % of 3,600 s is 1,080 s.
    assert!(gpu_item_with_cap(1079).is_some());
    assert!(gpu_item_with_cap(1080).is_none());
    let outside = gpu_item_with_cap(900).expect("GAME.gpu").summary;
    assert!(
        outside.contains(", outside the 25 % of capped time"),
        "{outside}"
    );
    let none = gpu_item_with_cap(0).expect("GAME.gpu").summary;
    assert!(!none.contains("outside the"), "{none}");
}

/// The graphics-memory and GPU items of a game name the cause of the game's own episodes only.
#[test]
fn the_game_gpu_and_vram_items_name_the_cause_of_the_games_own_episodes() {
    let has_cause = |t: &WorkloadTelemetry, rule: RuleKey| {
        let inv = [("gpu.0.kind", "discrete"), ("gpu.0.vram", "16 GiB")];
        let a = run_on(t, None, &inv);
        item(&section(&a, Workload::Game).items, rule)
            .expect("the item")
            .evidence
            .iter()
            .any(|e| e.source == crate::advice::Source::Cause)
    };
    let of = |kind: ResourceKind, w: Workload| {
        episodes(kind, "", Tag::Spill, &[1])
            .into_iter()
            .map(|mut e| {
                e.workload = Some(w);
                e.top = vec![("game.exe".to_owned(), 0.9)];
                e
            })
            .collect::<Vec<_>>()
    };
    let mut vram = spilling_games(300);
    vram.episodes = of(ResourceKind::Vram, Workload::Other);
    assert!(!has_cause(&vram, RuleKey::GameVram));
    vram.episodes = of(ResourceKind::Vram, Workload::Game);
    assert!(has_cause(&vram, RuleKey::GameVram));
    let mut gpu_t = gpu_bound_games(3, 0.9);
    gpu_t.episodes = of(ResourceKind::Gpu, Workload::Other);
    assert!(!has_cause(&gpu_t, RuleKey::GameGpu));
    gpu_t.episodes = of(ResourceKind::Gpu, Workload::Game);
    assert!(has_cause(&gpu_t, RuleKey::GameGpu));
}

/// Without the graphics-memory holders of the game's sessions, the step names the local AI models that ran during the
/// games when there were any, and the generic holders else.
#[test]
fn the_vram_step_names_the_local_ai_models_that_ran_during_the_games() {
    let step = |top: &[&str]| {
        let mut t = spilling_games(300);
        for s in &mut t.sessions {
            s.top = top.iter().map(|i| ((*i).to_owned(), 0.3)).collect();
        }
        let i = game_vram_item(&t, "16 GiB").expect("GAME.vram");
        i.actions.first().cloned().unwrap_or_default()
    };
    assert!(
        step(&["game.exe", "ollama.exe"])
            .starts_with("Unload the local AI models before playing (ollama.exe ran"),
        "{}",
        step(&["game.exe", "ollama.exe"])
    );
    assert!(
        step(&["game.exe"]).starts_with("Close programs that hold graphics memory before playing"),
        "{}",
        step(&["game.exe"])
    );
}

/// The WSL item of builds whose busiest programs are `top`, with `mem_on` s of Windows short of memory a day, on the
/// inventory `inv`.
fn wsl_item(top: &[(&str, f64)], mem_on: u64, inv: &[(&str, &str)]) -> TelemetryItem {
    let mut t = builds_in_wsl();
    for s in &mut t.sessions {
        s.top = top.iter().map(|(i, v)| ((*i).to_owned(), *v)).collect();
    }
    for d in &mut t.days {
        if mem_on > 0 {
            d.on.push((ResourceRef::new(ResourceKind::Mem, ""), mem_on));
        }
    }
    let a = run_on(&t, None, inv);
    item(&section(&a, Workload::Build).items, RuleKey::BuildVmCap)
        .expect("BUILD.vmcap")
        .clone()
}

/// A build ran in WSL from 10 % of its CPU time: below it the build ran on Windows and the machine's memory is memory
/// the build cannot use; a Hyper-V machine beside WSL is named with it.
#[test]
fn the_build_ran_in_wsl_from_ten_percent_of_its_cpu_time() {
    let native = wsl_item(&[("vmmemwsl.exe", 0.09)], 0, &[]);
    assert!(
        native.summary.contains("while a Windows build ran"),
        "{}",
        native.summary
    );
    let wsl = wsl_item(&[("vmmemwsl.exe", 0.1)], 0, &[]);
    assert!(wsl.summary.contains("while compiling"), "{}", wsl.summary);
    let both = wsl_item(&[("vmmemwsl.exe", 0.5), ("vmmem.exe", 0.1)], 0, &[]);
    assert!(
        both.summary
            .starts_with("The WSL virtual machine and a Hyper-V one (vmmem) together"),
        "{}",
        both.summary
    );
    let alone = wsl_item(&[("vmmemwsl.exe", 0.5)], 0, &[]);
    assert!(
        alone.summary.starts_with("The WSL virtual machine used"),
        "{}",
        alone.summary
    );
}

/// A build on Windows with a virtual machine beside it gets the shut-down step only when Windows was short of memory
/// in 5 % of the time or more.
#[test]
fn a_native_build_is_told_to_shut_the_machine_down_from_five_percent_of_memory_pressure() {
    let actions = |mem_on: u64| wsl_item(&[("vmmemwsl.exe", 0.05)], mem_on, &[]).actions;
    // 5 % of 3,600 s is 180 s.
    assert!(actions(179).is_empty());
    assert!(
        actions(180)
            .first()
            .is_some_and(|a| a.starts_with("Shut WSL down")),
        "{:?}",
        actions(180)
    );
}

/// The size in the WSL cap step needs the RAM of the PC to be 8 GiB or more.
#[test]
fn the_wsl_cap_step_names_a_size_from_eight_gib_of_ram_only() {
    let step = |config: &str, ram: Option<&str>| {
        let mut inv = vec![("wsl.config", config)];
        if let Some(r) = ram {
            inv.extend([
                ("memory.count", "1"),
                ("memory.0.type", "DDR5"),
                ("memory.0.size", r),
            ]);
        }
        wsl_item(&[("vmmemwsl.exe", 0.8)], 0, &inv).actions[0].clone()
    };
    // Without a file: a size from 8 GiB, "above half" below it or without a reading of the RAM.
    assert!(step("absent", Some("16 GiB")).contains("memory=12GB"));
    assert!(step("absent", Some("4 GiB")).contains("a memory line above half of the RAM"));
    assert!(step("absent", None).contains("a memory line above half of the RAM"));
    // A file whose value Perfy shows only as a hash, and a value that shows no file.
    assert!(step("sha256:00", Some("16 GiB")).contains("set memory=12GB"));
    assert!(step("sha256:00", Some("4 GiB")).contains("set it to three quarters"));
    assert!(step("not checked", Some("16 GiB")).contains("the line memory=12GB"));
    assert!(step("not checked", Some("4 GiB")).contains("a memory line of three quarters"));
}

/// BUILD.link of three days of builds with the single thread limiting 1,200 s a day and the single-thread `episodes`.
fn link_item(episodes: Vec<EpisodeSummary>) -> TelemetryItem {
    let mut days = Vec::new();
    let mut sessions = Vec::new();
    for d in 0..3 {
        let mut a = agg(Workload::Build, d, 3600);
        a.dominant
            .push((ResourceRef::new(ResourceKind::Cpu1T, ""), 1200));
        days.push(a);
        let mut s = session(Workload::Build, d, 3600);
        s.top = vec![("cl.exe".to_owned(), 0.7), ("link.exe".to_owned(), 0.2)];
        sessions.push(s);
    }
    let mut t = telemetry(days, sessions);
    t.episodes = episodes;
    let a = run(&t, None);
    item(&section(&a, Workload::Build).items, RuleKey::BuildLink)
        .expect("BUILD.link")
        .clone()
}

/// A single-thread episode of `w` of `seconds` on the day `d` ago, whose busiest thread's programs are `top`.
fn thread_episode(
    kind: ResourceKind,
    w: Workload,
    seconds: i64,
    top: &[(&str, f64)],
) -> EpisodeSummary {
    EpisodeSummary {
        resource: ResourceRef::new(kind, ""),
        start: Timestamp::from_secs(NOW - DAY),
        end: Timestamp::from_secs(NOW - DAY + seconds),
        sustained: true,
        tags: Tags::default(),
        workload: Some(w),
        top: top.iter().map(|(i, s)| ((*i).to_owned(), *s)).collect(),
    }
}

/// BUILD.link says it is the link step only when linkers hold half of the busiest thread's time in the single-thread
/// episodes of the builds, names the busiest programs with their shares, and says when no episode says which program
/// ran the thread.
#[test]
fn the_link_item_reads_the_single_thread_episodes_of_the_builds_only() {
    let build =
        |top: &[(&str, f64)]| thread_episode(ResourceKind::Cpu1T, Workload::Build, 100, top);
    let evidence = |i: &TelemetryItem| {
        i.evidence
            .iter()
            .find(|e| e.value.starts_with("busiest thread's program"))
            .map(|e| e.value.clone())
    };
    // Linkers hold 90 % of it: the link step; other workloads' and other resources' episodes count for nothing.
    let i = link_item(vec![
        build(&[("link.exe", 0.9)]),
        thread_episode(
            ResourceKind::Cpu1T,
            Workload::Game,
            100,
            &[("game.exe", 0.9)],
        ),
        thread_episode(
            ResourceKind::CpuAll,
            Workload::Build,
            100,
            &[("cl.exe", 0.9)],
        ),
    ]);
    assert!(
        i.summary.contains("the link step ran on one core"),
        "{}",
        i.summary
    );
    assert_eq!(
        evidence(&i).as_deref(),
        Some("busiest thread's program in the single-thread episodes: link.exe 100 %")
    );
    // Linkers hold 40 %: serial steps.
    let i = link_item(vec![build(&[("link.exe", 0.4), ("cl.exe", 0.6)])]);
    assert!(
        i.summary.contains("serial steps ran on one core"),
        "{}",
        i.summary
    );
    assert_eq!(i.title(), SERIAL_STEPS_TITLE);
    // Linkers hold half: the link step.
    let i = link_item(vec![build(&[("link.exe", 0.5), ("cl.exe", 0.5)])]);
    assert!(
        i.summary.contains("the link step ran on one core"),
        "{}",
        i.summary
    );
    // A share of less than one second of the episodes is a share of that time, not of a second.
    let i = link_item(vec![build(&[("link.exe", 0.001)])]);
    assert_eq!(
        evidence(&i).as_deref(),
        Some("busiest thread's program in the single-thread episodes: link.exe 10 %")
    );
    // No episode that says which program ran the thread.
    let i = link_item(Vec::new());
    assert!(evidence(&i).is_none());
    assert!(
        i.notes
            .iter()
            .any(|n| n.starts_with("Which program ran the single thread is not recorded")),
        "{:?}",
        i.notes
    );
}

/// BUILD.link names the cause of the build's own single-thread episodes.
#[test]
fn the_link_item_names_the_cause_of_the_builds_own_episodes() {
    let has_cause = |w: Workload| {
        let i = link_item(vec![thread_episode(
            ResourceKind::Cpu1T,
            w,
            100,
            &[("link.exe", 0.9)],
        )]);
        i.evidence
            .iter()
            .any(|e| e.source == crate::advice::Source::Cause)
    };
    assert!(has_cause(Workload::Build));
    assert!(!has_cause(Workload::Game));
}

/// The memory shortage not checked for a stress tool of one workload is left out of that workload's share only: the
/// share of another workload, which ran short without any stress tool, still holds the verdict.
#[test]
fn the_memory_not_checked_of_one_workload_leaves_another_workloads_share_alone() {
    let mut days = Vec::new();
    for d in 0..3 {
        for (w, seconds, mem) in [
            (Workload::Build, 36_000, 900),
            (Workload::Ai, 3600, 900),
            (Workload::Game, 100_000, 0),
        ] {
            let mut a = agg(w, d, seconds);
            if mem > 0 {
                a.on.push((ResourceRef::new(ResourceKind::Mem, ""), mem));
            }
            days.push(a);
        }
    }
    let mut t = telemetry(days, Vec::new());
    t.cross_days = (0..3)
        .map(|n| CrossDay {
            unchecked: Unchecked {
                mem_on: 900,
                mem_hours: 1 << 20,
                ..Unchecked::default()
            },
            ..cross_day(n, Workload::Build)
        })
        .collect();
    let a = run(&t, None);
    let m = item(&a.cross, RuleKey::CrossMemory).expect("memory item");
    assert_eq!(m.phase, Phase::Advised, "{m:?}");
}

/// X.memory names the official speeds of the processor's own fact, while it is valid, and no other's.
#[test]
fn x_memory_names_the_official_speeds_of_the_processors_own_valid_fact() {
    use crate::advice::facts::{Fact, MemorySpec};
    let spec = |cpu: &str, one: u32, two: u32, as_of: Date| {
        Fact::new(
            MemorySpec {
                cpu: cpu.to_owned(),
                one_dimm_per_channel_mts: one,
                two_dimms_per_channel_mts: two,
            },
            as_of,
            "test",
            None,
        )
    };
    let facts = PlatformFacts {
        memory: vec![
            spec("Other CPU", 4400, 3200, day(0)),
            spec("Expired CPU", 4400, 3200, day(400)),
            spec("Ryzen 9 7950X", 5200, 3600, day(0)),
        ],
        ..PlatformFacts::default()
    };
    let t = memory_pressure(6);
    let note = |cpu: &str| {
        let inv = memory_inventory("DDR5", 2, 32, 4, &[("cpu.name", cpu)]);
        memory_item(&t, &inv, &facts)
            .notes
            .into_iter()
            .find(|n| n.starts_with("Official speeds"))
    };
    assert_eq!(
        note("AMD Ryzen 9 7950X 16-Core Processor").as_deref(),
        Some("Official speeds: DDR5-5200 with one DIMM per channel, DDR5-3600 with two.")
    );
    assert_eq!(note("Mystery Processor"), None);
    assert_eq!(note("Expired CPU"), None, "an expired fact");
}

/// Clocks that are zero or below zero (a garbage reading) give no cool-start clock above the runs' own, and a loss
/// of nothing against a reference of zero is stated, not left out.
#[test]
fn the_cooling_text_survives_clocks_of_zero() {
    let text = |clock_mhz: f64, reference_mhz: f64, learned: f64| {
        let mut t = hot_days(3000);
        t.cooling = Some(CoolingClocks {
            seconds: 9000,
            clock_mhz,
            reference_mhz,
            temp_c: Some(95.0),
            learned: Some(LearnedClock {
                mhz: learned,
                starts: 12,
                days: 30,
            }),
        });
        let a = run_boosting(&t);
        assert_eq!(a.wording_problems(), Vec::<String>::new());
        item(&a.cross, RuleKey::CrossCooling)
            .expect("cooling item")
            .summary
            .clone()
    };
    // A learned clock of 0 MHz is no clock: the loss is measured against the runs' own first seconds.
    let s = text(4000.0, -5.0, 0.0);
    assert!(!s.contains("From a cool start"), "{s}");
    // Both clocks at zero: a loss of nothing, stated.
    let s = text(0.0, 0.0, 0.0);
    assert!(s.contains(", and it was 0 % below"), "{s}");
}
