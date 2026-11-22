//! The reliability fixes of the workload items (item 405; docs/design/review-notes/advice-reliability-2026-11-22.md,
//! §3.1 and §6): each test states the corrected behaviour and the cases it must not change.

// Test fixtures use small constants, far from overflow.
#![allow(
    clippy::arithmetic_side_effects,
    clippy::indexing_slicing,
    clippy::unwrap_used
)]

use super::*;

/// 2026-10-04T12:00:00Z.
const NOW: i64 = 1_791_115_200;
const DAY: i64 = 86_400;
const GIB_U: u64 = 1 << 30;
/// The graphics card of the fixtures.
const CARD: &str = "1002:7550";

fn at(days_ago: i64) -> Timestamp {
    Timestamp::from_secs(NOW - days_ago * DAY)
}

/// A day of `w` with `seconds`, all of them LIMITED.
fn agg(w: Workload, n: i64, seconds: u64) -> DayAggregate {
    DayAggregate {
        workload: w,
        day: Date::of(at(n)),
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
    SessionSummary {
        workload: w,
        start: at(n),
        end: Timestamp::from_secs(NOW - n * DAY + i64::from(seconds)),
        seconds,
        limiters: Vec::new(),
        peaks: vec![(gpu(CARD), 0.9)],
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
        ..WorkloadTelemetry::empty(at(7), at(0))
    }
}

fn gpu(name: &str) -> ResourceRef {
    ResourceRef::new(ResourceKind::Gpu, name)
}

fn vram(name: &str) -> ResourceRef {
    ResourceRef::new(ResourceKind::Vram, name)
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

/// The advice of `t`, whose every text a user reads follows the writing rules (advisor.md §12.7, `words::problems`).
fn run(t: &WorkloadTelemetry, inv: Option<&Snapshot>, day0: Option<&Advice>) -> WorkloadAdvice {
    let a = evaluate(&WorkloadInputs {
        now: at(0),
        telemetry: t,
        day0,
        inventory: inv,
        facts: &PlatformFacts::builtin(),
        history: None,
        power_limits: None,
    });
    assert_eq!(a.wording_problems(), Vec::<String>::new());
    a
}

/// The item of `rule`, in a workload's section or among the cross-workload items.
fn find(a: &WorkloadAdvice, rule: RuleKey) -> Option<&TelemetryItem> {
    a.sections
        .iter()
        .flat_map(|s| s.items.iter())
        .chain(a.cross.iter())
        .find(|i| i.rule == rule)
}

fn items(a: &WorkloadAdvice) -> impl Iterator<Item = &TelemetryItem> {
    a.sections
        .iter()
        .flat_map(|s| s.items.iter())
        .chain(a.cross.iter())
}

/// Three GAME days of 3600 s, one session each.
fn games() -> WorkloadTelemetry {
    let mut days = Vec::new();
    let mut sessions = Vec::new();
    for d in 0..3 {
        days.push(agg(Workload::Game, d, 3600));
        sessions.push(session(Workload::Game, d, 3600));
    }
    telemetry(days, sessions)
}

/// `t` with 2000 of each GAME day's 3600 s capped at a median `fps`, the busier of the GPU and the processor idle 45 %
/// of each frame.
fn capped(mut t: WorkloadTelemetry, fps: f64) -> WorkloadTelemetry {
    for d in &mut t.days {
        d.states = vec![(State::Capped, 2000), (State::Limited, 1600)];
    }
    for s in &mut t.sessions {
        s.fps_p50 = Some(fps);
    }
    t.headroom.push((Workload::Game, 0.45));
    t
}

// --- REL-F02: the refresh rate Perfy reads is the monitor's preferred mode ---------------------------------------

/// A monitor whose EDID prefers 60 Hz and advertises up to 144 Hz, without VRR: `display.0.mode` is the preferred mode,
/// not the rate Windows runs it at.
fn edid_prefers_60() -> Snapshot {
    inventory(&[
        ("display.0.mode", "2560x1440 60.00 Hz"),
        ("display.0.refresh_rates", "60.00, 144.00 Hz"),
        ("display.0.vrr", "not advertised"),
    ])
}

/// REL-F02 (§3.2 interaction 2, BC-3146): the refresh step is a check that claims no running rate, and once it is
/// followed (Windows runs the display at 144 Hz, which the preferred mode still reads as 60 Hz) no item gives a step to
/// cap a CPU-bound game at 60 frames per second. Before, GAME.display said the monitor "runs at 60 Hz", and GAME.cpu1t
/// then told a game at 100 fps to cap the frame rate at the display's 60 Hz.
#[test]
fn after_the_refresh_check_no_step_caps_the_frame_rate_at_the_preferred_mode() {
    let inv = edid_prefers_60();
    let a = run(&capped(games(), 60.0), Some(&inv), None);
    let d = find(&a, RuleKey::GameDisplay).expect("GAME.display");
    assert!(
        d.actions.first().is_some_and(|x| x.starts_with(
            "If Windows runs the display below 144 Hz, set it to 144 Hz in Settings, System, Display, Advanced \
             display"
        )),
        "{:?}",
        d.actions
    );
    assert!(
        d.user_texts().iter().all(|x| !x.contains("runs at 60 Hz")),
        "{d:?}"
    );
    // The step followed: the game runs at 100 fps, its main thread limiting a third of the time.
    let mut t = games();
    for d in &mut t.days {
        d.dominant
            .push((ResourceRef::new(ResourceKind::Cpu1T, ""), 1200));
    }
    for s in &mut t.sessions {
        s.fps_p50 = Some(100.0);
    }
    let a = run(&t, Some(&inv), None);
    let c = find(&a, RuleKey::GameCpu1t).expect("GAME.cpu1t");
    assert_eq!(c.actions, [CPU_SETTINGS_STEP]);
    for i in items(&a) {
        assert!(
            i.actions.iter().all(|x| !x.contains("Cap the frame rate")),
            "{}: {:?}",
            i.rule.id(),
            i.actions
        );
    }
}

// --- REL-F03, REL-F12 and the hold: the GPU and VRAM purchases ----------------------------------------------------

/// A desktop with one discrete card of 16 GiB and a 60 Hz display.
const DESKTOP: [(&str, &str); 4] = [
    ("gpu.0.kind", "discrete"),
    ("gpu.0.device", CARD),
    ("gpu.0.vram", "16 GiB"),
    ("display.0.mode", "1920x1080 60.00 Hz"),
];

/// The same PC as a laptop, by its lid (the shared laptop test).
fn laptop() -> Snapshot {
    let mut items = DESKTOP.to_vec();
    items.push(("system.lid", "yes"));
    inventory(&items)
}

/// The five GPU and VRAM items in one week of three days: GAME GPU-bound 80 % at a median 45 fps on the 60 Hz display
/// with the graphics memory spilling 15 % of the time, VR GPU-bound 80 %, a local model of 30 GiB with its graphics
/// memory full 25 % of the time, and renders on the card that spill their graphics memory.
fn gpu_week() -> WorkloadTelemetry {
    let mut days = Vec::new();
    let mut sessions = Vec::new();
    for d in 0..3 {
        let mut g = agg(Workload::Game, d, 3600);
        g.dominant.push((gpu(CARD), 2880));
        g.on.push((vram(CARD), 900));
        g.tags.push((Tag::Spill, 540));
        days.push(g);
        let mut s = session(Workload::Game, d, 3600);
        s.fps_p50 = Some(45.0);
        // Item 408 (BC-3155): the session's own GPU-bound seconds, as the day's.
        s.limiters.push((gpu(CARD), 2880));
        sessions.push(s);
        let mut v = agg(Workload::Vr, d, 3600);
        v.dominant.push((gpu(CARD), 2880));
        days.push(v);
        sessions.push(session(Workload::Vr, d, 3600));
        let mut ai = agg(Workload::Ai, d, 3600);
        ai.on.push((vram(CARD), 900));
        days.push(ai);
        sessions.push(session(Workload::Ai, d, 3600));
        let mut r = agg(Workload::Render, d, 3600);
        r.on.push((vram(CARD), 900));
        r.tags.push((Tag::Spill, 540));
        r.tags.push((Tag::RenderGpu, 1800));
        days.push(r);
        let mut s = session(Workload::Render, d, 3600);
        s.limiters.push((vram(CARD), 600));
        sessions.push(s);
    }
    let mut t = telemetry(days, sessions);
    t.ai_placement = Some(AiPlacement {
        peak_bytes: 30 * GIB_U,
        sessions: Peaks::of(&[(at(1), 30 * GIB_U), (at(2), 30 * GIB_U)]),
        offload: None,
    });
    // The game's own graphics memory in three sessions (typical 18 GiB, above the 16 GiB card).
    t.game_vram = vec![GameVram {
        image: "game.exe".to_owned(),
        peaks: Peaks::of(&[
            (at(1), 18 * GIB_U),
            (at(2), 16 * GIB_U),
            (at(3), 22 * GIB_U),
        ])
        .unwrap(),
    }];
    t
}

/// REL-F03 (BC-3147): on a laptop, GAME.gpu, GAME.vram, VR.gpu, AI.vram and RENDER.vram give no graphics card
/// purchase and no graphics memory class, keep their free steps, and say that a laptop's graphics chip cannot be
/// replaced. Before, the laptop got the desktop's GPU and VRAM purchases.
#[test]
fn a_laptop_gets_no_gpu_or_vram_purchase_and_keeps_the_free_steps() {
    let t = gpu_week();
    let desktop = run(&t, Some(&inventory(&DESKTOP)), None);
    let laptop = run(&t, Some(&laptop()), None);
    // The desktop buys a card in three of them, so that the laptop's lack of one is the laptop rule's.
    for rule in [RuleKey::GameGpu, RuleKey::VrGpu, RuleKey::AiVram] {
        assert!(
            find(&desktop, rule).is_some_and(|i| i.purchase.is_some()),
            "{}",
            rule.id()
        );
    }
    for rule in [
        RuleKey::GameGpu,
        RuleKey::GameVram,
        RuleKey::VrGpu,
        RuleKey::AiVram,
        RuleKey::RenderVram,
    ] {
        let (d, l) = (find(&desktop, rule), find(&laptop, rule));
        assert!(d.is_some() && l.is_some(), "{}", rule.id());
        let (d, l) = (d.unwrap(), l.unwrap());
        assert_eq!(l.purchase, None, "{}", rule.id());
        assert_eq!(l.actions, d.actions, "{}: the free steps stay", rule.id());
        assert!(
            l.notes
                .iter()
                .any(|n| n.contains("graphics chip") && n.contains("cannot be replaced")),
            "{}: {:?}",
            rule.id(),
            l.notes
        );
        assert!(
            l.user_texts().iter().all(|x| !x.contains("GB VRAM class")),
            "{}: {:?}",
            rule.id(),
            l.user_texts()
        );
    }
}

/// REL-F12 (BC-3152): VR.gpu gives no ceiling from an assumed tier 1.5 times as fast, as DEC-204 did for GAME.gpu; its
/// purchase stays on a desktop.
#[test]
fn vr_gpu_gives_no_ceiling_from_an_assumed_tier() {
    let a = run(&gpu_week(), Some(&inventory(&DESKTOP)), None);
    let v = find(&a, RuleKey::VrGpu).expect("VR.gpu");
    assert_eq!(v.ceiling, None);
    assert!(v.purchase.is_some());
    assert!(
        v.user_texts().iter().all(|x| !x.contains("1.5 times")),
        "{:?}",
        v.user_texts()
    );
}

/// The hold of §6 (BC-3159): GAME.vram and RENDER.vram keep their free steps but give no graphics card purchase and
/// no graphics memory size, since the spill onset that can set the VRAM limit has no evidence yet; a note says the
/// size waits for a measurement. AI.vram keeps its size. Before, GAME.vram bought "a GPU of the 24 GB VRAM class" and
/// RENDER.vram "a graphics card with more than 16.0 GiB of graphics memory".
#[test]
fn game_and_render_vram_hold_the_purchase_and_the_size() {
    let a = run(&gpu_week(), Some(&inventory(&DESKTOP)), None);
    for rule in [RuleKey::GameVram, RuleKey::RenderVram] {
        let i = find(&a, rule);
        assert!(i.is_some(), "{}", rule.id());
        let i = i.unwrap();
        assert_eq!(i.purchase, None, "{}", rule.id());
        assert!(!i.actions.is_empty(), "{}: the free steps stay", rule.id());
        assert!(
            i.notes
                .iter()
                .any(|n| n.contains("until a measurement supports it")),
            "{}: {:?}",
            rule.id(),
            i.notes
        );
        for x in i.user_texts() {
            assert!(
                !x.contains("VRAM class")
                    && !x.contains("needs about")
                    && !x.contains("more than 16.0 GiB"),
                "{}: {x}",
                rule.id()
            );
        }
    }
    let ai = find(&a, RuleKey::AiVram).expect("AI.vram");
    assert!(
        ai.purchase
            .as_ref()
            .is_some_and(|p| p.text.starts_with("a GPU of the 48 GB VRAM class")),
        "{:?}",
        ai.purchase
    );
}

// --- REL-F04: every ceiling states its kind ------------------------------------------------------------------------

/// REL-F04 (BC-3148): the token rates of X.memory and AI.bandwidth are estimates and say so (an estimate was shown
/// under the window's label "Upper bound of the gain").
#[test]
fn the_token_rate_ceilings_say_they_are_estimates() {
    // X.memory with a local model short of memory, on one DDR5-4800 module.
    let mut days = Vec::new();
    let mut sessions = Vec::new();
    for d in 0..3 {
        let mut a = agg(Workload::Ai, d, 3600);
        a.on.push((ResourceRef::new(ResourceKind::Mem, ""), 900));
        days.push(a);
        sessions.push(session(Workload::Ai, d, 3600));
    }
    let inv = inventory(&[
        ("memory.count", "1"),
        ("memory.0.type", "DDR5"),
        ("memory.0.size", "32 GiB"),
        ("memory.0.configured_speed", "4800 MT/s"),
    ]);
    let a = run(&telemetry(days, sessions), Some(&inv), None);
    let m = find(&a, RuleKey::CrossMemory).expect("X.memory");
    let c = m.ceiling.as_deref().expect("X.memory ceiling");
    assert!(
        c.contains("tokens per second") && c.contains("an estimate"),
        "{c}"
    );
    // AI.bandwidth without the graphics card's bandwidth fact.
    let mut days = Vec::new();
    let mut sessions = Vec::new();
    for d in 0..3 {
        let mut a = agg(Workload::Ai, d, 3600);
        a.dominant.push((gpu(CARD), 2400));
        a.tags.push((Tag::Generate, 2000));
        a.tags.push((Tag::VramBw, 1500));
        days.push(a);
        sessions.push(session(Workload::Ai, d, 3600));
    }
    let a = run(&telemetry(days, sessions), None, None);
    let b = find(&a, RuleKey::AiBandwidth).expect("AI.bandwidth");
    let c = b.ceiling.as_deref().expect("AI.bandwidth ceiling");
    assert!(c.starts_with("An estimate:"), "{c}");
}

/// REL-F04 (BC-3148): a ceiling that is a bound by construction says it is an upper bound: BUILD.link's single-thread
/// time and BUILD.cpu's processor with more threads (on a processor without E-cores).
#[test]
fn the_bounds_say_they_are_upper_bounds() {
    let a = run(
        &all_core_builds(),
        Some(&inventory(&[(
            "cpu.name",
            "AMD Ryzen 7 7700X 8-Core Processor",
        )])),
        None,
    );
    let c = find(&a, RuleKey::BuildCpu).expect("BUILD.cpu");
    let ceiling = c.ceiling.as_deref().expect("BUILD.cpu ceiling");
    assert!(
        ceiling.contains("instead of 16") && ceiling.contains("an upper bound"),
        "{ceiling}"
    );
    let l = find(&a, RuleKey::BuildLink).expect("BUILD.link");
    let ceiling = l.ceiling.as_deref().expect("BUILD.link ceiling");
    assert!(ceiling.starts_with("An upper bound:"), "{ceiling}");
}

// --- the CPU purchase bound on hybrid processors ------------------------------------------------------------------

/// Three days of builds with every core limiting 2700 of 3600 s and the main thread 800 s, `cl.exe` the busiest
/// program and no compiler cache (the compiler-cache step makes BUILD.cpu advice).
fn all_core_builds() -> WorkloadTelemetry {
    let mut days = Vec::new();
    let mut sessions = Vec::new();
    for d in 0..3 {
        let mut a = agg(Workload::Build, d, 3600);
        a.dominant
            .push((ResourceRef::new(ResourceKind::CpuAll, ""), 2700));
        a.dominant
            .push((ResourceRef::new(ResourceKind::Cpu1T, ""), 800));
        days.push(a);
        let mut s = session(Workload::Build, d, 3600);
        s.top = vec![("cl.exe".to_owned(), 0.6)];
        sessions.push(s);
    }
    telemetry(days, sessions)
}

/// BC-3158: on a processor with E-cores, or when the socket's larger processors have them, the processor purchase
/// gives no figure: the bound counts every hardware thread as a full one, and an E-core does less work than a P-core.
/// The purchase stays. Before, an i5-13600K read "With a processor of 32 hardware threads instead of 20 ...".
#[test]
fn a_cpu_purchase_on_a_hybrid_socket_gives_no_thread_bound() {
    for cpu in [
        "13th Gen Intel(R) Core(TM) i5-13600K",
        "12th Gen Intel(R) Core(TM) i5-12400",
    ] {
        let a = run(
            &all_core_builds(),
            Some(&inventory(&[("cpu.name", cpu)])),
            None,
        );
        let c = find(&a, RuleKey::BuildCpu).expect("BUILD.cpu");
        assert_eq!(c.ceiling, None, "{cpu}");
        assert!(c.purchase.is_some(), "{cpu}: the purchase stays");
        assert!(
            c.notes
                .iter()
                .any(|n| n.contains("E-cores") && n.contains("no figure")),
            "{cpu}: {:?}",
            c.notes
        );
    }
}

// --- REL-F06: X.memory gives no RAM kit size ----------------------------------------------------------------------

/// REL-F06 (BC-3151): X.memory keeps its RAM step but gives no kit size, with a note that the commit peak overstates
/// the need and that the memory in use cannot exceed the RAM. Before, "a 2 × 24 GB DDR5 kit (48 GB) ...".
#[test]
fn x_memory_gives_the_ram_step_without_a_kit_size() {
    let mut days = Vec::new();
    for d in 0..6 {
        let mut a = agg(Workload::Ai, d, 3600);
        a.on.push((ResourceRef::new(ResourceKind::Mem, ""), 900));
        days.push(a);
    }
    let mut t = telemetry(days, Vec::new());
    t.memory_need = Peaks::of(&[
        (at(1), 40 * GIB_U),
        (at(2), 36 * GIB_U),
        (at(3), 30 * GIB_U),
    ]);
    let inv = inventory(&[
        ("memory.slots", "4"),
        ("memory.count", "2"),
        ("memory.0.type", "DDR5"),
        ("memory.0.size", "16 GiB"),
        ("memory.1.type", "DDR5"),
        ("memory.1.size", "16 GiB"),
    ]);
    let a = run(&t, Some(&inv), None);
    let m = find(&a, RuleKey::CrossMemory).expect("X.memory");
    let p = m.purchase.as_ref().expect("the RAM step stays");
    assert!(
        p.text.starts_with("more RAM")
            && !p.text.contains(" × ")
            && !p.text.contains("GB kit")
            && !p.text.contains("need"),
        "{}",
        p.text
    );
    assert!(
        m.notes.iter().any(|n| n.starts_with("No RAM size is given")
            && n.contains("commit")
            && n.contains("cannot exceed")),
        "{:?}",
        m.notes
    );
    for x in m.user_texts() {
        assert!(!x.contains("need of"), "{x}");
    }
}

// --- REL-F07: two discrete graphics cards -------------------------------------------------------------------------

/// Two discrete cards: a 24 GiB one listed first and the 16 GiB one that ran the model.
fn two_cards() -> Snapshot {
    inventory(&[
        ("gpu.0.kind", "discrete"),
        ("gpu.0.device", "10de:2684"),
        ("gpu.0.vram", "24 GiB"),
        ("gpu.1.kind", "discrete"),
        ("gpu.1.device", CARD),
        ("gpu.1.vram", "16 GiB"),
    ])
}

/// Three AI days with the second card's graphics memory full 900 of 3600 s and part of the model in system memory as
/// long; the AI process at 18 GiB in its sessions, while offloaded 12 GiB on the card and 6 GiB in system memory, and
/// other programs holding graphics memory 600 s a day.
fn model_on_the_second_card() -> WorkloadTelemetry {
    let mut days = Vec::new();
    let mut sessions = Vec::new();
    for d in 0..3 {
        let mut a = agg(Workload::Ai, d, 3600);
        a.on.push((vram(CARD), 900));
        a.tags.push((Tag::Offload, 900));
        a.tags.push((Tag::VramTaken, 600));
        days.push(a);
        sessions.push(session(Workload::Ai, d, 3600));
    }
    let mut t = telemetry(days, sessions);
    t.ai_placement = Some(AiPlacement {
        peak_bytes: 18 * GIB_U,
        sessions: Peaks::of(&[(at(1), 18 * GIB_U), (at(2), 18 * GIB_U)]),
        offload: Some((12 * GIB_U, 6 * GIB_U)),
    });
    t
}

/// REL-F07 (BC-3150): with two discrete cards, AI.vram, AI.membw and AI.vramtaken size against the card their device
/// line names (the 16 GiB card that held the model), not the first discrete card (24 GiB). Before, the 20.7 GiB the
/// model needs "fits in the installed 24.0 GiB", and AI.vramtaken said that closing the other programs would make the
/// model fit.
#[test]
fn with_two_cards_the_ai_items_size_against_the_card_that_ran_the_model() {
    let a = run(&model_on_the_second_card(), Some(&two_cards()), None);
    let v = find(&a, RuleKey::AiVram).expect("AI.vram");
    assert!(
        v.evidence
            .iter()
            .any(|e| super::device::is_device(e) && e.value == "GPU 1002:7550"),
        "{:?}",
        v.evidence
    );
    assert_eq!(
        v.purchase.as_ref().map(|p| p.text.as_str()),
        Some(
            "a GPU of the 24 GB VRAM class: the model needs about 20.7 GiB, its typical session peak of 18.0 GiB plus \
             15 %; now 16.0 GiB; choose one that the inference runtime you use supports"
        )
    );
    let m = find(&a, RuleKey::AiMemBw).expect("AI.membw");
    assert!(
        m.evidence
            .iter()
            .any(|e| e.value.contains("more than the installed 16.0 GiB")),
        "{:?}",
        m.evidence
    );
    // 16 GiB less the model's 12 GiB is less than its 6 GiB in system memory: closing the others does not make it fit.
    assert!(find(&a, RuleKey::AiVramTaken).is_none());
    assert!(
        v.notes
            .iter()
            .any(|n| n.contains("closing them alone does not make the model fit")),
        "{:?}",
        v.notes
    );
    // One card: unchanged.
    let one = inventory(&[
        ("gpu.0.kind", "discrete"),
        ("gpu.0.device", CARD),
        ("gpu.0.vram", "24 GiB"),
    ]);
    let a = run(&model_on_the_second_card(), Some(&one), None);
    assert!(find(&a, RuleKey::AiVramTaken).is_some());
    assert_eq!(
        find(&a, RuleKey::AiVram).and_then(|i| i.purchase.as_ref()),
        None
    );
}

/// REL-F07 (BC-3150): AI.bandwidth takes the bandwidth fact of the card its device line names (the second card, whose
/// 640 GB/s the built-in facts give), not the first discrete card's (none in the facts), whose missing fact left the
/// estimate without the card's speed.
#[test]
fn with_two_cards_ai_bandwidth_takes_the_speed_of_its_card() {
    let mut days = Vec::new();
    let mut sessions = Vec::new();
    for d in 0..3 {
        let mut a = agg(Workload::Ai, d, 3600);
        a.dominant.push((gpu(CARD), 2400));
        a.tags.push((Tag::Generate, 2000));
        a.tags.push((Tag::VramBw, 1500));
        days.push(a);
        sessions.push(session(Workload::Ai, d, 3600));
    }
    let a = run(&telemetry(days, sessions), Some(&two_cards()), None);
    let b = find(&a, RuleKey::AiBandwidth).expect("AI.bandwidth");
    let c = b.ceiling.as_deref().unwrap_or_default();
    assert!(c.contains("this GPU's 640 GB/s"), "{c}");
    assert!(b.missing.is_empty(), "{:?}", b.missing);
}

// --- REL-F08: X.cooling on a processor whose boost behaviour is not known ----------------------------------------

/// Three days of builds with every core busy, at the temperature limit with a lost clock 3000 s a day, the clock 4.0
/// GHz against 5.0 GHz in the first seconds (a 20 % loss).
fn hot_builds() -> WorkloadTelemetry {
    let days = (0..3)
        .map(|d| {
            let mut a = agg(Workload::Build, d, 3600);
            a.on.push((ResourceRef::new(ResourceKind::CpuAll, ""), 3600));
            a.tags.push((Tag::ThermalLimit, 3000));
            a.tags.push((Tag::ClockDeficit, 3000));
            a
        })
        .collect();
    let mut t = telemetry(days, Vec::new());
    t.cooling = Some(CoolingClocks {
        seconds: 9000,
        clock_mhz: 4000.0,
        reference_mhz: 5000.0,
        temp_c: Some(90.0),
        learned: None,
    });
    t
}

/// REL-F08 (BC-3153): on a processor whose boost behaviour Perfy does not know (AMD before Zen 4, a processor outside
/// the table, no processor name), X.cooling is information without the cooler purchase and without the 1 / (1 − loss)
/// figure; unchanged on a processor known to boost until its temperature limit. Before, the unknown ones got the
/// cooling steps and "a cooler of a higher heat-dissipation class".
#[test]
fn x_cooling_is_information_where_the_boost_behaviour_is_not_known() {
    let cooling = |cpu: Option<&str>| {
        let inv = cpu.map(|c| inventory(&[("cpu.name", c)]));
        find(
            &run(&hot_builds(), inv.as_ref(), None),
            RuleKey::CrossCooling,
        )
        .expect("X.cooling")
        .clone()
    };
    for cpu in [
        Some("AMD Ryzen 9 5950X 16-Core Processor"),
        Some("AMD Ryzen 5 3600 6-Core Processor"),
        None,
    ] {
        let c = cooling(cpu);
        assert_eq!(c.phase, Phase::Ok, "{cpu:?}");
        assert_eq!(
            (
                c.purchase.is_none(),
                c.ceiling.is_none(),
                c.actions.is_empty()
            ),
            (true, true, true),
            "{cpu:?}: {c:?}"
        );
        assert!(
            c.notes.iter().all(|n| !n.starts_with("An option")),
            "{cpu:?}: no cooler, not even as an option: {:?}",
            c.notes
        );
        assert!(
            c.summary
                .contains("does not know whether this processor boosts"),
            "{cpu:?}: {}",
            c.summary
        );
    }
    for cpu in [
        "AMD Ryzen 9 7950X 16-Core Processor",
        "13th Gen Intel(R) Core(TM) i9-13900K",
    ] {
        let c = cooling(Some(cpu));
        assert_eq!(c.phase, Phase::Advised, "{cpu}");
        assert!(c.purchase.is_some(), "{cpu}: {c:?}");
        // REL-F04 (BC-3148): the bound of a loss measured on this PC says both.
        let ceiling = c.ceiling.as_deref().unwrap_or_default();
        assert!(
            ceiling.contains("(1.25 ×), an upper bound") && ceiling.contains("measured on this PC"),
            "{cpu}: {ceiling}"
        );
    }
}

// --- REL-F15: X.power when the temperature limit also held ---------------------------------------------------------

/// Three days of builds with every core busy 3600 s, at the power allowance (PPT) 1800 s, and at the temperature limit
/// `thermal` s without a lost clock (RunA S7: PPT 21 s, the temperature limit 118 of 118 s).
fn ppt_days(thermal: u64) -> WorkloadTelemetry {
    let days = (0..3)
        .map(|d| {
            let mut a = agg(Workload::Build, d, 3600);
            a.on.push((ResourceRef::new(ResourceKind::CpuAll, ""), 3600));
            a.tags.push((Tag::PptLimit, 1800));
            if thermal > 0 {
                a.tags.push((Tag::ThermalLimit, thermal));
            }
            a
        })
        .collect();
    telemetry(days, Vec::new())
}

/// REL-F15 (BC-3154): when the temperature limit also held in the time at the power limit, X.power says "a power or
/// temperature limit" and not that the power limit and not the cooling set the clock; without it, the limit is named as
/// before.
#[test]
fn x_power_says_power_or_temperature_when_the_temperature_limit_also_held() {
    let inv = inventory(&[("cpu.name", "AMD Ryzen 9 7950X 16-Core Processor")]);
    let p = find(&run(&ppt_days(3000), Some(&inv), None), RuleKey::CrossPower)
        .expect("X.power")
        .clone();
    assert!(
        p.summary.contains("a power or temperature limit")
            && !p.summary.contains("not the cooling"),
        "{}",
        p.summary
    );
    let c = p.ceiling.as_deref().unwrap_or_default();
    assert!(c.contains("a cooler that removes more heat"), "{c}");
    let p = find(&run(&ppt_days(0), Some(&inv), None), RuleKey::CrossPower)
        .expect("X.power")
        .clone();
    assert!(
        p.summary.contains(
            "the processor ran at its power allowance (PPT): the power limit, not the cooling, set the clock"
        ),
        "{}",
        p.summary
    );
}

// --- REL-F16: GAME.display gives no frame-rate figure from the headroom of all games -----------------------------

/// REL-F16 (BC-3155): the headroom is one median over every game's capped time, so GAME.display gives no "at most N
/// frames per second" and no gain from it; its step stays.
#[test]
fn game_display_gives_no_figure_from_the_headroom_of_all_games() {
    let inv = inventory(&[
        ("display.0.mode", "2560x1440 144.00 Hz"),
        ("display.0.vrr", "not advertised"),
    ]);
    let d = find(
        &run(&capped(games(), 60.0), Some(&inv), None),
        RuleKey::GameDisplay,
    )
    .expect("GAME.display")
    .clone();
    assert!(!d.actions.is_empty(), "the step stays");
    assert_eq!(d.ceiling, None);
    for x in d.user_texts() {
        assert!(!x.contains("could deliver") && !x.contains(" ×"), "{x}");
    }
}

// --- REL-F19: the WSL cap whatever .wslconfig sets ----------------------------------------------------------------

/// Three days of builds in WSL (vmmemwsl.exe with 80 % of their CPU time), the virtual machines at half of the RAM for
/// 2 min a day, on 64 GiB of RAM.
fn builds_in_wsl(config: &str) -> TelemetryItem {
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
    let inv = inventory(&[
        ("memory.count", "2"),
        ("memory.0.type", "DDR5"),
        ("memory.0.size", "32 GiB"),
        ("memory.1.type", "DDR5"),
        ("memory.1.size", "32 GiB"),
        ("wsl.config", config),
    ]);
    find(
        &run(&telemetry(days, sessions), Some(&inv), None),
        RuleKey::BuildVmCap,
    )
    .expect("BUILD.vmcap")
    .clone()
}

/// REL-F19 (BC-3156): Perfy does not read the memory line of .wslconfig, so neither the summary nor the step takes half
/// of the RAM for the cap when a file may set another: the step holds whether or not the file sets one. Before, the
/// summary called half of the RAM "WSL's default memory cap" and a file Perfy saw got "raise it", one it did not check
/// "this raises it".
#[test]
fn the_wsl_cap_texts_hold_whether_or_not_wslconfig_sets_the_memory() {
    let shown = builds_in_wsl("sha256:00");
    assert!(
        shown.summary.contains("unless .wslconfig sets another")
            && !shown.summary.contains("WSL's default memory cap, for"),
        "{}",
        shown.summary
    );
    let step = &shown.actions[0];
    assert!(
        step.contains("without a memory line") && step.contains("missing or lower"),
        "{step}"
    );
    let unknown = builds_in_wsl("not checked");
    let step = &unknown.actions[0];
    assert!(
        step.contains("memory=48GB") && step.contains("unless it already sets that much or more"),
        "{step}"
    );
    // Without the file the cap is half of the RAM: the step is unchanged.
    let absent = builds_in_wsl("absent");
    assert!(
        absent.actions[0].starts_with(
            "Create %USERPROFILE%\\.wslconfig with a [wsl2] section and the line memory=48GB: without the file the \
             cap is half of the RAM (32 GiB)"
        ),
        "{:?}",
        absent.actions
    );
}

// --- REL-F20: a laptop's frame cap on battery ---------------------------------------------------------------------

/// REL-F20 (BC-3157): the power source of the capped seconds is not among the Advice inputs, so on a laptop the step
/// to raise a frame cap applies to the time on AC power and leaves a cap that Windows or the graphics driver sets on
/// battery alone; a desktop's step is unchanged.
#[test]
fn on_a_laptop_the_cap_step_leaves_a_battery_cap_alone() {
    let display = [
        ("display.0.mode", "2560x1440 144.00 Hz"),
        ("display.0.vrr", "not advertised"),
    ];
    let mut t = capped(games(), 100.0);
    for s in &mut t.sessions {
        s.fps_capped = Some(CappedFps {
            seconds: 2000,
            p50: Some(60.0),
        });
    }
    let step = |items: &[(&str, &str)]| {
        find(
            &run(&t, Some(&inventory(items)), None),
            RuleKey::GameDisplay,
        )
        .expect("GAME.display")
        .actions
        .clone()
    };
    let mut laptop = display.to_vec();
    laptop.push(("system.lid", "yes"));
    let on_laptop = step(&laptop);
    assert!(
        on_laptop[0].contains("plugged in") && on_laptop[0].contains("on battery"),
        "{on_laptop:?}"
    );
    let on_desktop = step(&display);
    assert!(
        on_desktop[0]
            .starts_with("Raise the frame cap that held the game at about 60 frames per second")
            && !on_desktop[0].contains("battery"),
        "{on_desktop:?}"
    );
}
