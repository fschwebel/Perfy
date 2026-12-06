// Test fixtures use small constants, far from overflow.
#![allow(
    clippy::arithmetic_side_effects,
    clippy::indexing_slicing,
    clippy::unwrap_used
)]

//! The advice policies of DEC-203 (early signals), DEC-204 (designed behaviour) and DEC-205 (recurrence), rule by
//! rule: each change has its false-positive case and its positive case.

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

fn run(t: &WorkloadTelemetry) -> WorkloadAdvice {
    run_with(t, None)
}

fn find(a: &WorkloadAdvice, rule: RuleKey) -> Option<&TelemetryItem> {
    a.sections
        .iter()
        .flat_map(|s| s.items.iter())
        .chain(a.cross.iter())
        .find(|i| i.rule == rule)
}

/// GAME on the days `days` (days ago), 3600 s each with one session, the GPU dominant in `gpu_share` of each.
fn games_on(days: &[i64], gpu_share: f64) -> WorkloadTelemetry {
    let mut out = Vec::new();
    let mut sessions = Vec::new();
    for &d in days {
        let mut a = agg(Workload::Game, d, 3600);
        a.dominant.push((gpu(), (3600.0 * gpu_share) as u64));
        out.push(a);
        sessions.push(session(Workload::Game, d, 3600));
    }
    telemetry(out, sessions)
}

// --- DEC-203: early signals ---------------------------------------------------------------------------------

/// AR-03: an early signal was scored with the raw label confidence (0.622 above an advised item); it is scored with
/// the Low class, so the same finding scores less below the minimum than with it.
#[test]
fn an_early_signal_is_scored_as_a_low_item() {
    let early = run(&games_on(&[0, 1], 0.8));
    let advised = run(&games_on(&[0, 1, 2], 0.8));
    let e = find(&early, RuleKey::GameGpu).expect("early signal");
    let m = find(&advised, RuleKey::GameGpu).expect("advised item");
    assert_eq!((e.phase, m.phase), (Phase::EarlySignal, Phase::Advised));
    // share 0.8, severity 0.9 (the sessions' peak), confidence 0.8 capped at 0.49, free (cost 0).
    assert!(
        (e.score - 0.8 * 0.9 * LOW_SCORE_CAP).abs() < 1e-9,
        "{}",
        e.score
    );
    assert!((m.score - 0.8 * 0.9 * 0.8).abs() < 1e-9, "{}", m.score);
}

/// AR-03: every early signal states the dates of its data (its data period line, which its row shows) and, in its
/// note, what it waits for in words (T5-17: no "≥", no repeat of the data period).
#[test]
fn an_early_signal_states_the_dates_of_its_data() {
    let a = run(&games_on(&[0, 1], 0.8));
    let e = find(&a, RuleKey::GameGpu).expect("early signal");
    let period = e
        .evidence
        .iter()
        .find(|v| {
            matches!(&v.source, super::super::Source::Telemetry(s)
                if s == super::super::workload_history::DATA_PERIOD)
        })
        .map(|v| v.value.as_str())
        .expect("data period");
    assert!(
        period.contains(&format!("{} to {}", day(1), day(0))),
        "{period}"
    );
    let note = e
        .notes
        .iter()
        .find(|n| n.starts_with("Early signal:"))
        .expect("early-signal note");
    assert_eq!(
        note,
        "Early signal: shown as information at least until Perfy has 3 sessions and 3 h of gaming on 2 days."
    );
    assert!(
        e.summary
            .ends_with(words::certainty(false, false, ConfidenceClass::Low))
    );
    assert_eq!(a.wording_problems(), Vec::<String>::new());
}

/// T5-01 (BC-3121): an item held back because its finding did not recur, while its workload's minimum is met, does
/// not say that there is too little data: its certainty sentence names the missing recurrence.
#[test]
fn an_item_that_did_not_recur_does_not_claim_too_little_data() {
    let mut t = games_on(&[0, 1, 2], 0.8);
    t.days[2].dominant = vec![(gpu(), 500)];
    let a = run(&t);
    let s = a
        .sections
        .iter()
        .find(|s| s.workload == Workload::Game)
        .expect("GAME");
    assert!(s.minimum_met, "{s:?}");
    let i = find(&a, RuleKey::GameGpu).expect("GAME.gpu");
    assert_eq!(i.phase, Phase::EarlySignal, "{i:?}");
    assert!(i.summary.ends_with(words::NOT_RECURRED), "{}", i.summary);
    assert!(!i.summary.contains("too little data"), "{}", i.summary);
    assert!(
        i.notes
            .iter()
            .any(|n| n == "Early signal: shown as information until it recurs."),
        "{:?}",
        i.notes
    );
}

/// AR-03: AI items on the development PC rested on 48 min 26 days old. A workload whose last session ended more than
/// 14 days ago gives information only, with the date it was last seen.
#[test]
fn a_workload_last_seen_over_two_weeks_ago_gives_information_only() {
    let a = run(&games_on(&[15, 16, 17], 0.8));
    let i = find(&a, RuleKey::GameGpu).expect("item");
    assert_eq!(
        (
            i.phase,
            i.confidence,
            i.purchase.is_none(),
            i.actions.is_empty()
        ),
        (Phase::Ok, ConfidenceClass::Low, true, true),
        "{i:?}"
    );
    assert!(
        i.notes
            .iter()
            .any(|n| n.starts_with(&format!("Last seen on {}", day(15)))),
        "{:?}",
        i.notes
    );
    assert!(!i.summary.contains("too little data"), "{}", i.summary);
    // 14 days ago is still recent.
    let recent = run(&games_on(&[14, 15, 16], 0.8));
    let r = find(&recent, RuleKey::GameGpu).expect("item");
    assert_eq!(r.phase, Phase::Advised, "{r:?}");
}

/// AR-03: one early-signal policy: an information item stays information with weaker evidence (confidence Low),
/// never an early signal, which would make it more prominent.
#[test]
fn an_information_item_never_becomes_an_early_signal() {
    let mut t = games_on(&[0, 1], 0.6);
    for d in &mut t.days {
        d.tags.push((Tag::Power, 2000));
    }
    let inv = inventory(&[
        ("gpu.count", "1"),
        ("gpu.0.device", "1002:7550"),
        ("gpu.0.kind", "discrete"),
    ]);
    let a = run_with(&t, Some(&inv));
    let i = find(&a, RuleKey::GameGpuPower).expect("information item");
    assert_eq!(
        (i.phase, i.confidence),
        (Phase::Ok, ConfidenceClass::Low),
        "{i:?}"
    );
}

// --- DEC-204: designed behaviour and bounded estimates -------------------------------------------------------

/// GAME on 3 days, GPU-bound in 80 % of each hour, the sessions of `game.exe` at a median `fps`, on a display whose
/// inventory values are `display`.
fn gpu_games(fps: f64, display: &[(&str, &str)]) -> WorkloadAdvice {
    let mut t = games_on(&[0, 1, 2], 0.8);
    for s in &mut t.sessions {
        s.fps_p50 = Some(fps);
        s.top = vec![
            ("game.exe".to_owned(), 0.8),
            ("launcher.exe".to_owned(), 0.1),
        ];
        s.limiters = vec![(gpu(), 2880)];
    }
    run_with(&t, Some(&inventory(display)))
}

/// AR-05 (GAME.gpu advised a GPU purchase for up to 30 % more frames at 60 fps on a 60 Hz display): GPU-bound frames
/// at the refresh are information, with no purchase and no figure.
#[test]
fn a_gpu_bound_game_at_the_refresh_is_information_without_a_purchase() {
    let a = gpu_games(59.0, &[("display.0.mode", "3840x2160 60.00 Hz")]);
    let i = find(&a, RuleKey::GameGpu).expect("GAME.gpu");
    assert_eq!(
        (
            i.phase,
            i.purchase.is_none(),
            i.actions.is_empty(),
            i.ceiling.is_none()
        ),
        (Phase::Ok, true, true, true),
        "{i:?}"
    );
    assert!(
        i.summary
            .contains("The GPU limited the game (game.exe) in 80 %")
            && i.summary
                .contains(
                    "the frame rate of each game is close to the refresh of the display's preferred mode (at \
                     least 90 % of it)"
                ),
        "{}",
        i.summary
    );
    assert_eq!(a.wording_problems(), Vec::<String>::new());
}

/// GAME on 3 GPU-bound days whose sessions have `top` as their CPU shares and `game` as their stored game.
fn gpu_games_of(game: Option<&str>, top: &[(&str, f64)]) -> TelemetryItem {
    let mut t = games_on(&[0, 1, 2], 0.8);
    for s in &mut t.sessions {
        s.fps_p50 = Some(40.0);
        s.top = top.iter().map(|(i, v)| ((*i).to_owned(), *v)).collect();
        s.game = game.map(str::to_owned);
        s.limiters = vec![(gpu(), 2880)];
    }
    let a = run_with(
        &t,
        Some(&inventory(&[("display.0.mode", "3840x2160 60.00 Hz")])),
    );
    assert_eq!(a.wording_problems(), Vec::<String>::new());
    find(&a, RuleKey::GameGpu).cloned().expect("GAME.gpu")
}

/// GAME-TARGET (274): GAME.gpu named a compiler and Python as games when a build ran beside the game; it names the
/// stored game only, in the summary and the evidence.
#[test]
fn game_gpu_names_the_stored_game_not_the_busiest_program() {
    let i = gpu_games_of(
        Some("game.exe"),
        &[
            ("rustc.exe", 0.6),
            ("python3.13.exe", 0.2),
            ("game.exe", 0.1),
        ],
    );
    assert!(
        i.summary
            .contains("The GPU limited the game (game.exe) in 80 %"),
        "{}",
        i.summary
    );
    let evidence: Vec<&str> = i.evidence.iter().map(|e| e.value.as_str()).collect();
    assert!(
        evidence.contains(&"game of the GPU-bound sessions: game.exe"),
        "{evidence:?}"
    );
    let all = format!("{} {evidence:?}", i.summary);
    assert!(!all.contains("rustc") && !all.contains("python"), "{all}");
}

/// GAME-TARGET (274): a session stored without its game (before version 3 of the summary) names its busiest program
/// that is not a compiler, a runtime or a browser, and nothing when no program qualifies.
#[test]
fn game_gpu_without_a_stored_game_skips_compilers_and_runtimes() {
    let i = gpu_games_of(None, &[("rustc.exe", 0.6), ("game.exe", 0.3)]);
    assert!(
        i.summary
            .contains("The GPU limited the game (game.exe) in 80 %"),
        "{}",
        i.summary
    );
    let i = gpu_games_of(None, &[("rustc.exe", 0.7), ("python3.13.exe", 0.2)]);
    assert!(
        i.summary.contains("The GPU limited the game in 80 %"),
        "{}",
        i.summary
    );
    assert!(
        !i.evidence
            .iter()
            .any(|e| e.value.contains("of the GPU-bound sessions")),
        "{:?}",
        i.evidence
    );
}

/// Below the refresh, the steps and a purchase bounded by the refresh (60 / 40 = 1.5) and the GPU share (5 here).
#[test]
fn a_gpu_bound_game_below_the_refresh_gets_a_bounded_purchase() {
    let a = gpu_games(40.0, &[("display.0.mode", "3840x2160 60.00 Hz")]);
    let i = find(&a, RuleKey::GameGpu).expect("GAME.gpu");
    assert_eq!(i.phase, Phase::Advised);
    assert_eq!(i.actions.len(), 2, "{:?}", i.actions);
    assert_eq!(
        i.purchase.as_ref().map(|p| p.text.as_str()),
        Some("a higher GPU tier")
    );
    let c = i.ceiling.as_deref().expect("ceiling");
    assert!(
        c.contains("(1.50 ×)") && c.contains("an upper bound"),
        "{c}"
    );
    // Without the display's refresh the gain cannot be bounded: no purchase.
    let unknown = gpu_games(40.0, &[]);
    let u = find(&unknown, RuleKey::GameGpu).expect("GAME.gpu");
    assert!(u.purchase.is_none() && u.ceiling.is_none(), "{u:?}");
    assert!(
        u.notes
            .iter()
            .any(|n| n.contains("Perfy cannot estimate the gain")),
        "{:?}",
        u.notes
    );
}

/// GAME.display (AR-06): a 144 Hz monitor left at 60 Hz gets the free setting, not a display purchase. REL-F02
/// (BC-3146): worded as a check, since the mode read is the monitor's preferred one, not the rate Windows runs.
#[test]
fn a_144_hz_monitor_at_60_hz_gets_the_refresh_setting_not_a_display() {
    let mut t = games_on(&[0, 1, 2], 0.1);
    for d in &mut t.days {
        d.states = vec![(State::Capped, 2000), (State::Limited, 1600)];
    }
    for s in &mut t.sessions {
        s.fps_p50 = Some(60.0);
    }
    t.headroom.push((Workload::Game, 0.45));
    let a = run_with(
        &t,
        Some(&inventory(&[
            ("display.0.mode", "2560x1440 60.00 Hz"),
            ("display.0.refresh_rates", "60.00, 144.00 Hz"),
            ("display.0.vrr", "not advertised"),
        ])),
    );
    let i = find(&a, RuleKey::GameDisplay).expect("GAME.display");
    assert_eq!(
        (i.phase, i.purchase.is_none()),
        (Phase::Advised, true),
        "{i:?}"
    );
    assert!(
        i.actions.first().is_some_and(
            |s| s.starts_with("If Windows runs the display below 144 Hz, set it to 144 Hz")
        ),
        "{:?}",
        i.actions
    );
    assert!(
        i.notes.iter().all(|n| !n.starts_with("An option")),
        "{:?}",
        i.notes
    );
    // A VRR range above the mode counts as the monitor's maximum as well.
    assert_eq!(
        display_max_hz(
            Inv(Some(&inventory(&[("display.0.vrr", "48-165 Hz")]))),
            Some(0)
        ),
        Some(165.0)
    );
    // Absurd EDID values are ignored.
    assert_eq!(
        display_max_hz(
            Inv(Some(&inventory(&[(
                "display.0.refresh_rates",
                "NaN, -5, 1e9, 75.00 Hz"
            )]))),
            Some(0)
        ),
        Some(75.0)
    );
}

/// GAME.display without the GPU's idle share is insufficient evidence, never an early signal that cannot mature.
#[test]
fn a_display_item_without_headroom_is_insufficient_evidence() {
    let mut t = games_on(&[0, 1, 2], 0.1);
    for d in &mut t.days {
        d.states = vec![(State::Capped, 2000), (State::Limited, 1600)];
    }
    let a = run(&t);
    let i = find(&a, RuleKey::GameDisplay).expect("GAME.display");
    assert_eq!(i.phase, Phase::InsufficientEvidence, "{i:?}");
    assert!(
        i.notes
            .iter()
            .all(|n| !n.starts_with("Purchase advice waits")),
        "{:?}",
        i.notes
    );
}

/// GAME.gpupower: with the card model's typical limit (no driver reading) the item is at most Medium, and at the
/// display's refresh it gives no gain figure.
#[test]
fn a_board_power_item_from_the_model_prior_is_medium_and_at_the_refresh_has_no_figure() {
    let mut t = games_on(&[0, 1, 2, 3], 0.6);
    for d in &mut t.days {
        d.tags.push((Tag::Power, 2000));
        d.confidence_sum = 0.9 * d.seconds as f64;
    }
    for s in &mut t.sessions {
        s.fps_p50 = Some(60.0);
    }
    let inv = inventory(&[
        ("gpu.count", "1"),
        ("gpu.0.device", "1002:7550"),
        ("gpu.0.kind", "discrete"),
        ("display.0.mode", "3840x2160 60.00 Hz"),
    ]);
    let a = run_with(&t, Some(&inv));
    let i = find(&a, RuleKey::GameGpuPower).expect("GAME.gpupower");
    assert_eq!(i.confidence, ConfidenceClass::Medium, "{i:?}");
    let c = i.ceiling.as_deref().unwrap_or("");
    assert!(
        !c.contains("1-3 %") && c.contains("few frames the display can show"),
        "{c}"
    );
    assert!(
        i.notes
            .iter()
            .any(|n| n.contains("typical limit of the card model"))
    );
    t.gpu_power_limit_read = Some(true);
    let read = run_with(&t, Some(&inv));
    let r = find(&read, RuleKey::GameGpuPower).expect("GAME.gpupower");
    assert_eq!(r.confidence, ConfidenceClass::High, "{r:?}");
}

/// BUILD on 3 days, all-core-bound in 70 % of each hour, with `top` as the sessions' busiest programs.
fn builds(top: &[&str], inv: &[(&str, &str)]) -> WorkloadAdvice {
    let mut days = Vec::new();
    let mut sessions = Vec::new();
    for d in 0..3 {
        let mut a = agg(Workload::Build, d, 3600);
        a.dominant
            .push((ResourceRef::new(ResourceKind::CpuAll, ""), 2520));
        days.push(a);
        for k in 0..4 {
            let mut s = session(Workload::Build, d, 900);
            s.start = Timestamp::from_secs(NOW - d * DAY + k * 900);
            s.end = Timestamp::from_secs(NOW - d * DAY + (k + 1) * 900);
            s.top = top.iter().map(|i| ((*i).to_owned(), 0.3)).collect();
            sessions.push(s);
        }
    }
    let t = telemetry(days, sessions);
    run_with(&t, Some(&inventory(inv)))
}

/// BUILD.cpu (AR-05, AR-06): an all-core build is designed behaviour; with a compiler cache already running there is
/// no step, and the item is information.
#[test]
fn an_all_core_build_with_sccache_running_is_information() {
    let a = builds(&["rustc.exe", "sccache.exe"], &[]);
    let i = find(&a, RuleKey::BuildCpu).expect("BUILD.cpu");
    assert_eq!((i.phase, i.actions.is_empty()), (Phase::Ok, true), "{i:?}");
    assert!(
        i.notes
            .iter()
            .any(|n| n == "A compiler cache already runs during the builds: sccache.exe."),
        "{:?}",
        i.notes
    );
    // No compiler among the busiest programs (a test runner, a packer): no cache step either.
    let other = builds(&["node.exe"], &[]);
    let o = find(&other, RuleKey::BuildCpu).expect("BUILD.cpu");
    assert_eq!((o.phase, o.actions.is_empty()), (Phase::Ok, true), "{o:?}");
}

/// BUILD.cpu: a compiler without a cache gets the cache step; the CPU purchase states its Amdahl bound (70 % of the
/// time at all cores, 16 threads against the 32 of the largest processor of the socket: at most 1.54 times).
#[test]
fn a_compiler_without_a_cache_gets_the_step_and_a_bounded_cpu_purchase() {
    let a = builds(
        &["rustc.exe"],
        &[
            ("cpu.name", "AMD Ryzen 7 7700X 8-Core Processor"),
            ("cpu.vendor", "AuthenticAMD"),
        ],
    );
    let i = find(&a, RuleKey::BuildCpu).expect("BUILD.cpu");
    assert_eq!(i.phase, Phase::Advised, "{i:?}");
    assert!(
        // T4-08: only sccache wraps rustc, and the step says that Perfy cannot see a cache that runs.
        i.actions[0].starts_with(
            "Use a compiler cache for repeated builds (sccache for rustc.exe): none was"
        ) && i.actions[0].ends_with("skip this step if it is."),
        "{:?}",
        i.actions
    );
    assert!(i.purchase.is_some(), "{i:?}");
    let c = i.ceiling.as_deref().expect("ceiling");
    assert!(
        c.contains("32 hardware threads instead of 16") && c.contains("(1.54 ×)"),
        "{c}"
    );
    assert_eq!(a.wording_problems(), Vec::<String>::new());
}

/// AI.bandwidth (AR-05; ai-inference.md calls it normal): information, no purchase, and only with `vram_bw` on half of
/// the generation seconds and no offload.
#[test]
fn bandwidth_bound_generation_is_information_without_a_purchase() {
    let ai = |vram_bw: u64, offload: u64| {
        let mut days = Vec::new();
        let mut sessions = Vec::new();
        for d in 0..3 {
            let mut a = agg(Workload::Ai, d, 1800);
            a.dominant.push((gpu(), 1500));
            a.tags = vec![
                (Tag::Generate, 1400),
                (Tag::VramBw, vram_bw),
                (Tag::Offload, offload),
            ];
            days.push(a);
            sessions.push(session(Workload::Ai, d, 1800));
        }
        run(&telemetry(days, sessions))
    };
    let a = ai(1200, 0);
    let i = find(&a, RuleKey::AiBandwidth).expect("AI.bandwidth");
    assert_eq!((i.phase, i.purchase.is_none()), (Phase::Ok, true), "{i:?}");
    assert!(i.summary.contains("nothing to change"), "{}", i.summary);
    assert!(
        find(&ai(600, 0), RuleKey::AiBandwidth).is_none(),
        "vram_bw below half"
    );
    assert!(
        find(&ai(1200, 200), RuleKey::AiBandwidth).is_none(),
        "offloaded"
    );
}

/// X.cooling (AR-05): a processor that boosts to its temperature limit by design, losing less than 15 % of its clock,
/// is information; at 20 % it is advice, with the cooler purchase bounded by the measured loss.
#[test]
fn boost_to_the_temperature_limit_within_15_percent_is_information() {
    let hot = |clock: f64| {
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
            clock_mhz: clock,
            reference_mhz: 5000.0,
            temp_c: Some(95.0),
            learned: None,
        });
        run_with(
            &t,
            Some(&inventory(&[
                ("cpu.name", "AMD Ryzen 9 7950X 16-Core Processor"),
                ("cpu.vendor", "AuthenticAMD"),
            ])),
        )
    };
    let a = hot(4600.0);
    let i = find(&a, RuleKey::CrossCooling).expect("X.cooling");
    assert_eq!(
        (i.phase, i.actions.is_empty(), i.purchase.is_none()),
        (Phase::Ok, true, true),
        "{i:?}"
    );
    assert!(
        i.summary
            .contains("boosts until its temperature limit by design")
            && i.summary.contains("(by workload: compiling 100 %)"),
        "{}",
        i.summary
    );
    let a = hot(4000.0);
    let i = find(&a, RuleKey::CrossCooling).expect("X.cooling");
    assert_eq!(i.phase, Phase::Advised, "{i:?}");
    assert!(i.purchase.is_some());
    assert!(
        i.ceiling.as_deref().is_some_and(|c| c.contains("(1.25 ×)")),
        "{:?}",
        i.ceiling
    );
    assert_eq!(a.wording_problems(), Vec::<String>::new());
}

/// X.cooling (DEC-204, review L2): a measured loss whose bound is under 10 % (a clock at or above the first seconds'
/// clock), or a clock that is not a number, gives no cooler purchase: the gain cannot be bounded above that. REL-F08
/// (BC-3153): on a processor whose boost behaviour Perfy does not know (the Zen 2 Ryzen 7 3700X, outside the table) no
/// loss gives one; on a Zen 4 part a loss of 18 % does.
#[test]
fn a_cooler_purchase_needs_a_bound_of_at_least_ten_percent() {
    let hot = |clock: f64, cpu: &str| {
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
            clock_mhz: clock,
            reference_mhz: 4400.0,
            temp_c: Some(95.0),
            learned: None,
        });
        run_with(
            &t,
            Some(&inventory(&[
                ("cpu.name", cpu),
                ("cpu.vendor", "AuthenticAMD"),
            ])),
        )
    };
    let (zen2, zen4) = (
        "AMD Ryzen 7 3700X 8-Core Processor",
        "AMD Ryzen 7 7700X 8-Core Processor",
    );
    for clock in [4500.0, 4300.0, f64::NAN] {
        for cpu in [zen2, zen4] {
            let a = hot(clock, cpu);
            let i = find(&a, RuleKey::CrossCooling).expect("X.cooling");
            assert!(i.purchase.is_none(), "clock {clock} on {cpu}: {i:?}");
        }
    }
    let a = hot(3600.0, zen2);
    let i = find(&a, RuleKey::CrossCooling).expect("X.cooling");
    assert!(i.purchase.is_none() && i.ceiling.is_none(), "{i:?}");
    let a = hot(3600.0, zen4);
    let i = find(&a, RuleKey::CrossCooling).expect("X.cooling");
    assert!(i.purchase.is_some(), "{i:?}");
}

// --- DEC-205: recurrence before advice ------------------------------------------------------------------------

/// AR-04: one evening of three long sessions met GAME's minimum; the minimum now needs 2 days.
#[test]
fn one_evening_of_gaming_does_not_meet_the_minimum() {
    let mut t = games_on(&[0, 0, 0], 0.8);
    for (k, s) in t.sessions.iter_mut().enumerate() {
        s.start = Timestamp::from_secs(NOW - 6 * 3600 + k as i64 * 3600);
        s.end = Timestamp::from_secs(NOW - 5 * 3600 + k as i64 * 3600);
    }
    let a = run(&t);
    let s = a
        .sections
        .iter()
        .find(|s| s.workload == Workload::Game)
        .expect("GAME");
    assert!(!s.minimum_met, "{s:?}");
    assert_eq!(
        Minimum::of(Workload::Game).map(|m| m.full_text(Workload::Game)),
        Some("≥ 3 sessions and ≥ 3 h on ≥ 2 days".to_owned())
    );
}

/// AR-04: a condition on 2 days, with the minimum met, is an early signal that names the thresholds; on 3 days it is
/// advised.
#[test]
fn a_gpu_limit_on_two_days_is_not_advised_and_on_three_days_is() {
    let mut t = games_on(&[0, 1, 2], 0.8);
    // The third day's GPU-bound time is under 10 min.
    t.days[2].dominant = vec![(gpu(), 500)];
    let a = run(&t);
    let i = find(&a, RuleKey::GameGpu).expect("GAME.gpu");
    assert_eq!(i.phase, Phase::EarlySignal, "{i:?}");
    assert!(
        i.notes.iter().any(|n| n
            .starts_with("Not advised yet: the GPU limited the game for 10 min or more on 2 days")
            && n.contains("advice needs 3 days")),
        "{:?}",
        i.notes
    );
    let a = run(&games_on(&[0, 1, 2], 0.8));
    let i = find(&a, RuleKey::GameGpu).expect("GAME.gpu");
    assert_eq!(i.phase, Phase::Advised, "{i:?}");
    assert!(
        i.evidence.iter().any(|e| e
            .value
            .starts_with("the GPU limited the game for 10 min or more on 3 days")),
        "{:?}",
        i.evidence
    );
}

/// AR-04: BUILD.vmcap fired on 60 s in 30 days; it needs 60 s on each of 3 days.
#[test]
fn the_wsl_cap_once_is_not_advised() {
    let builds = |days: &[(i64, u64)]| {
        let mut out = Vec::new();
        let mut sessions = Vec::new();
        for &(d, cap) in days {
            let mut a = agg(Workload::Build, d, 7200);
            a.tags.push((Tag::VmAtCap, cap));
            out.push(a);
            for k in 0..4 {
                let mut s = session(Workload::Build, d, 1800);
                s.start = Timestamp::from_secs(NOW - d * DAY + k * 1800);
                s.end = Timestamp::from_secs(NOW - d * DAY + (k + 1) * 1800);
                // T4-10: builds that run in WSL; a Windows build gets no cap step.
                s.top = vec![("vmmemwsl.exe".to_owned(), 0.8)];
                sessions.push(s);
            }
        }
        run(&telemetry(out, sessions))
    };
    let once = builds(&[(0, 600), (1, 0), (2, 0)]);
    let i = find(&once, RuleKey::BuildVmCap).expect("BUILD.vmcap");
    assert_eq!(i.phase, Phase::EarlySignal, "{i:?}");
    let thrice = builds(&[(0, 90), (1, 90), (2, 90)]);
    let i = find(&thrice, RuleKey::BuildVmCap).expect("BUILD.vmcap");
    assert_eq!(i.phase, Phase::Advised, "{i:?}");
}

/// DEC-172 with DEC-205: one render that every core limited for 2 h is a sustained episode, advised from one day.
#[test]
fn one_long_render_is_a_sustained_episode() {
    let render = |seconds: u32| {
        let mut a = agg(Workload::Render, 0, u64::from(seconds));
        a.dominant.push((
            ResourceRef::new(ResourceKind::CpuAll, ""),
            u64::from(seconds),
        ));
        a.tags.push((Tag::RenderCpu, u64::from(seconds)));
        let mut s = session(Workload::Render, 0, seconds);
        s.limiters = vec![(ResourceRef::new(ResourceKind::CpuAll, ""), seconds)];
        run(&telemetry(vec![a], vec![s]))
    };
    let long = render(7300);
    let i = find(&long, RuleKey::RenderCpu).expect("RENDER.cpu");
    // Met (no step here without an inventory or a renderer, so shown as information at its own confidence).
    assert_eq!(
        (i.phase, i.confidence),
        (Phase::Ok, ConfidenceClass::High),
        "{i:?}"
    );
    let short = render(7100);
    // 7100 s is under the 2 h minimum of one render as well: an early signal.
    let i = find(&short, RuleKey::RenderCpu).expect("RENDER.cpu");
    assert_eq!(i.phase, Phase::EarlySignal, "{i:?}");
}

/// X.vrm (AR-04): PROCHOT seconds while the processor idles are not counted; 30 s while busy on 2 days are advised,
/// on 1 day an early signal; the regulators are not named as the cause.
#[test]
fn idle_prochot_seconds_give_no_board_item() {
    let vrm = |busy: u64, days: &[i64]| {
        let mut out = Vec::new();
        for &d in days {
            let mut a = agg(Workload::Build, d, 3600);
            a.on.push((ResourceRef::new(ResourceKind::CpuAll, ""), busy));
            a.tags.push((Tag::Prochot, 120));
            out.push(a);
        }
        run(&telemetry(out, Vec::new()))
    };
    assert!(
        find(&vrm(0, &[0, 1, 2]), RuleKey::CrossVrm).is_none(),
        "idle"
    );
    let one = vrm(3600, &[0]);
    let i = find(&one, RuleKey::CrossVrm).expect("X.vrm");
    assert_eq!(i.phase, Phase::EarlySignal, "{i:?}");
    let two = vrm(3600, &[0, 1]);
    let i = find(&two, RuleKey::CrossVrm).expect("X.vrm");
    assert_eq!(i.phase, Phase::Advised, "{i:?}");
    assert!(
        i.summary
            .contains("Perfy cannot tell heat from a current limit"),
        "{}",
        i.summary
    );
    assert!(
        i.notes.iter().any(|n| n.contains("Intel processors only")),
        "{:?}",
        i.notes
    );
    assert_eq!(two.wording_problems(), Vec::<String>::new());
}

/// AI tags (AR-04: 5 % of AI time with no minimum seconds): one day of `vram_taken` is an early signal.
#[test]
fn an_ai_tag_on_one_day_is_not_advised() {
    let ai = |days: &[i64]| {
        let mut out = Vec::new();
        let mut sessions = Vec::new();
        for &d in days {
            let mut a = agg(Workload::Ai, d, 1800);
            a.tags.push((Tag::KvGrowth, 600));
            out.push(a);
            sessions.push(session(Workload::Ai, d, 1800));
        }
        run(&telemetry(out, sessions))
    };
    let mut days = vec![0, 1, 2];
    let a = ai(&days);
    assert_eq!(
        find(&a, RuleKey::AiKvGrowth).map(|i| i.phase),
        Some(Phase::Advised)
    );
    days = vec![0, 0, 0];
    let a = ai(&days);
    assert_eq!(
        find(&a, RuleKey::AiKvGrowth).map(|i| i.phase),
        Some(Phase::EarlySignal)
    );
}

/// The weak-link, NVMe and hard-disk episodes recur on 3 days with 60 s each, or in one episode of 10 min; ties of
/// the longest are the earliest, whatever the order of the input.
#[test]
fn episode_days_recur_on_three_days_or_one_sustained_episode() {
    use super::super::inputs::EpisodeDays;
    let at = |d: i64, s: i64| {
        (
            Timestamp::from_secs(NOW - d * DAY),
            Timestamp::from_secs(NOW - d * DAY + s),
        )
    };
    assert!(!EpisodeDays::of([at(0, 90), at(1, 90)]).recurs());
    assert!(!EpisodeDays::of([at(0, 30), at(1, 30), at(2, 30)]).recurs());
    assert!(EpisodeDays::of([at(0, 60), at(1, 60), at(2, 60)]).recurs());
    assert!(EpisodeDays::of([at(4, 600)]).recurs());
    // An end before its start is 0 s.
    assert_eq!(EpisodeDays::of([at(0, -50)]).longest.map(|l| l.1), Some(0));
    let a = EpisodeDays::of([at(0, 90), at(2, 90)]);
    let b = EpisodeDays::of([at(2, 90), at(0, 90)]);
    assert_eq!(a, b);
    assert_eq!(a.longest.map(|l| l.0), Some(at(2, 0).0));
}

/// BUILD on 3 days with every core limiting `dominant` s of each 3,600 s hour, `top` as the sessions' busiest programs,
/// `tags` on each day and `episodes`.
fn builds_with(
    top: &[&str],
    inv: &[(&str, &str)],
    (dominant, tags): (u64, &[(Tag, u64)]),
    episodes: Vec<EpisodeSummary>,
) -> TelemetryItem {
    let mut days = Vec::new();
    let mut sessions = Vec::new();
    for d in 0..3 {
        let mut a = agg(Workload::Build, d, 3600);
        a.dominant
            .push((ResourceRef::new(ResourceKind::CpuAll, ""), dominant));
        a.tags = tags.to_vec();
        days.push(a);
        for k in 0..4 {
            let mut s = session(Workload::Build, d, 900);
            s.start = Timestamp::from_secs(NOW - d * DAY + k * 900);
            s.end = Timestamp::from_secs(NOW - d * DAY + (k + 1) * 900);
            s.top = top.iter().map(|i| ((*i).to_owned(), 0.3)).collect();
            sessions.push(s);
        }
    }
    let mut t = telemetry(days, sessions);
    t.episodes = episodes;
    let a = run_with(&t, Some(&inventory(inv)));
    find(&a, RuleKey::BuildCpu).expect("BUILD.cpu").clone()
}

const I7_14700K: [(&str, &str); 2] = [
    ("cpu.vendor", "GenuineIntel"),
    ("cpu.name", "14th Gen Intel(R) Core(TM) i7-14700K"),
];

/// A processor with more hardware threads is advised from a 10 % bound: the 14700K's 28 threads against the 32 of the
/// largest processor of its socket give 1.07 with half the time at all cores.
#[test]
fn a_processor_with_more_cores_is_advised_only_from_a_ten_percent_bound() {
    let half = builds_with(&["node.exe"], &I7_14700K, (1800, &[]), Vec::new());
    assert!(half.purchase.is_none(), "{half:?}");
    assert!(
        half.notes.iter().any(|n| n.starts_with(
            "No CPU purchase: a processor with more cores would give less than 10 % more speed"
        )),
        "{:?}",
        half.notes
    );
    let most = builds_with(&["node.exe"], &I7_14700K, (3600, &[]), Vec::new());
    // An all-core build is information: the purchase is an option in a note.
    assert!(
        most.notes
            .iter()
            .any(|n| n.starts_with("An option, not advice: a processor with more cores")),
        "{most:?}"
    );
}

/// The ceiling names another generation of the socket only when a larger processor is of another one.
#[test]
fn the_cpu_ceiling_names_another_generation_only_when_a_larger_processor_is_of_one() {
    let ceiling = |name: &str| {
        let inv = [("cpu.vendor", "AuthenticAMD"), ("cpu.name", name)];
        builds_with(&["node.exe"], &inv, (3000, &[]), Vec::new())
            .ceiling
            .unwrap_or_default()
    };
    let other = "A processor of another generation on the same socket also differs";
    let zen4 = ceiling("AMD Ryzen 5 7600X 6-Core Processor");
    assert!(zen4.contains(other), "{zen4}");
    // Every larger AM4 processor is a Zen 3, as the 5600X3D is.
    let zen3 = ceiling("AMD Ryzen 5 5600X3D 6-Core Processor");
    assert!(!zen3.is_empty() && !zen3.contains(other), "{zen3}");
}

/// The processor's own limits during the builds reduce what more cores give, and say so, only when one held.
#[test]
fn the_cpu_purchase_says_when_a_processor_limit_held_during_the_builds() {
    let inv = [
        ("cpu.vendor", "GenuineIntel"),
        ("cpu.name", "12th Gen Intel(R) Core(TM) i9-12900K"),
    ];
    let said = |tags: &[(Tag, u64)]| {
        builds_with(&["node.exe"], &inv, (3000, tags), Vec::new())
            .notes
            .iter()
            .any(|n| n.starts_with("The processor reached a power or temperature limit"))
    };
    assert!(!said(&[]));
    assert!(!said(&[(Tag::Offload, 100)]));
    for tag in [
        Tag::ThermalLimit,
        Tag::Pl1Limit,
        Tag::Pl2Limit,
        Tag::PptLimit,
        Tag::ProbablePowerLimit,
    ] {
        assert!(said(&[(tag, 100)]), "{tag:?}");
    }
}

/// BUILD.cpu with a step names the cause of the build's own all-core episodes.
#[test]
fn the_build_cpu_item_names_the_cause_of_the_builds_own_episodes() {
    let has_cause = |w: Workload| {
        let e = EpisodeSummary {
            resource: ResourceRef::new(ResourceKind::CpuAll, ""),
            start: Timestamp::from_secs(NOW - DAY),
            end: Timestamp::from_secs(NOW - DAY + 120),
            sustained: true,
            tags: Tags::default(),
            workload: Some(w),
            top: vec![("rustc.exe".to_owned(), 0.9)],
        };
        let i = builds_with(&["rustc.exe"], &[], (2520, &[]), vec![e]);
        assert!(!i.actions.is_empty(), "{i:?}");
        i.evidence
            .iter()
            .any(|e| e.source == crate::advice::Source::Cause)
    };
    assert!(has_cause(Workload::Build));
    assert!(!has_cause(Workload::Game));
}

/// X.vrm needs a minute of PROCHOT while the processor was busy, not less.
#[test]
fn x_vrm_needs_a_minute_of_prochot_while_busy() {
    let vrm = |seconds: [u64; 2]| {
        let days = seconds
            .iter()
            .enumerate()
            .map(|(d, s)| {
                let mut a = agg(Workload::Build, d as i64, 3600);
                a.on.push((ResourceRef::new(ResourceKind::CpuAll, ""), 3600));
                a.tags.push((Tag::Prochot, *s));
                a
            })
            .collect();
        find(&run(&telemetry(days, Vec::new())), RuleKey::CrossVrm).is_some()
    };
    assert!(vrm([30, 30]));
    assert!(!vrm([30, 29]));
}
