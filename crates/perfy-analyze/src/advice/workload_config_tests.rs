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
        overlaps: None,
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

/// Three gaming days with the E-core tag 900 s and the main thread dominant 1200 s a day, `both` of them together (the
/// overlap the label rollups count, D-17).
fn ecore_games(both: u64) -> WorkloadTelemetry {
    games(move |a, s| {
        a.tags.push((Tag::EcoreMisplaced, 900));
        a.dominant.push((cpu1t(), 1200));
        a.overlaps = Some(Overlaps {
            air_link_net: 0,
            ecore_cpu: both,
        });
        s.limiters.push((cpu1t(), 1200));
    })
}

/// D-17: with the overlap counted, GAME.ecores states it as a part of the E-core time ("in N of that time", which 384
/// could not say), scores it as a share of the gaming time, and GAME.cpu1t points to it.
#[test]
fn game_ecores_states_the_measured_overlap() {
    let inv = inventory(HYBRID);
    let advice = run_with(&ecore_games(600), Some(&inv));
    let item = find(&advice, RuleKey::GameEcores).expect("GAME.ecores");
    assert!(
        item.summary.starts_with(
            "In 25 % of 3.0 h of gaming over 3 days (game.exe), the game's busy threads ran on the E-cores while the \
             P-cores were mostly idle, and the processor limited the frames in 67 % of that time:"
        ),
        "{}",
        item.summary
    );
    assert!((item.share - 600.0 / 3600.0).abs() < 1e-9, "{}", item.share);
    assert!(
        item.evidence.iter().any(|e| e.value
            == "the processor limited the frames while the game's threads ran on the E-cores 17 % of gaming time"),
        "{:?}",
        item.evidence
    );
    let cpu1t = find(&advice, RuleKey::GameCpu1t).expect("GAME.cpu1t");
    assert!(
        cpu1t.actions[0].starts_with("See Game threads ran on the E-cores"),
        "{:?}",
        cpu1t.actions
    );
}

/// D-17: the E-core tag on 25 % and the processor limiting 33 % of the gaming time, but together in 2.8 % only: no
/// GAME.ecores, and GAME.cpu1t does not point to it; before, the two shares alone fired it.
#[test]
fn game_ecores_needs_the_two_conditions_together() {
    let inv = inventory(HYBRID);
    let advice = run_with(&ecore_games(100), Some(&inv));
    assert!(find(&advice, RuleKey::GameEcores).is_none());
    let cpu1t = find(&advice, RuleKey::GameCpu1t).expect("GAME.cpu1t");
    assert!(
        cpu1t
            .actions
            .iter()
            .all(|a| !a.starts_with("See Game threads ran")),
        "{:?}",
        cpu1t.actions
    );
    // A day whose rollup was stored before the overlaps: the two shares, as 384 words them.
    let mut mixed = ecore_games(100);
    mixed.days[0].overlaps = None;
    let advice = run_with(&mixed, Some(&inv));
    let item = find(&advice, RuleKey::GameEcores).expect("GAME.ecores");
    assert!(
        item.summary
            .contains("and the processor limited the frames in 33 % of the gaming time:"),
        "{}",
        item.summary
    );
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
    assert!(
        steps.contains("lowering the resolution does not help"),
        "{steps}"
    );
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

/// Without `vram_full` seconds the summary says "under pressure", not "full". The hold of 2026-11-22 (BC-3159): the
/// game's measured graphics memory is evidence, and no class or purchase is drawn from it (AR-09 and D-16 gave the
/// gaming classes 12 to 32 GB: "a GPU of the 16 GB VRAM class" for a game needing 13.8 GiB).
#[test]
fn game_vram_says_under_pressure_without_full_seconds_and_holds_its_size() {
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
    // 384 (BC-3100): the evidence and the recurrence line name the same state as the summary (they said "full").
    let evidence: Vec<&str> = item.evidence.iter().map(|e| e.value.as_str()).collect();
    assert!(
        evidence
            .iter()
            .any(|e| e.starts_with("graphics memory under pressure"))
            && evidence
                .iter()
                .any(|e| e.starts_with("the graphics memory was under pressure for"))
            && evidence.iter().all(|e| !e.contains("full")),
        "{evidence:?}"
    );
    assert_eq!(item.purchase, None);
    assert!(
        evidence
            .iter()
            .any(|e| e.starts_with("game.exe: GPU memory 12.0 GiB in a typical session")),
        "{evidence:?}"
    );
    assert!(
        item.notes.iter().any(|n| n == VRAM_SIZE_HELD),
        "{:?}",
        item.notes
    );
    // With full seconds, "was full".
    let mut full = t.clone();
    for d in &mut full.days {
        d.tags.push((Tag::VramFull, 600));
    }
    let advice = run_with(&full, Some(&inv));
    let item = find(&advice, RuleKey::GameVram).expect("GAME.vram");
    assert!(item.summary.contains("was full"), "{}", item.summary);
    assert!(
        item.evidence
            .iter()
            .any(|e| e.value.starts_with("graphics memory full")),
        "{:?}",
        item.evidence
    );
    // A need above every gaming class, or between 24 and 32 GiB, gives no class either.
    for gib in [26, 30] {
        let mut large = t.clone();
        large.game_vram[0].peaks = Peaks::of(&[
            (Timestamp::from_secs(NOW - DAY), gib * GIB),
            (Timestamp::from_secs(NOW - 2 * DAY), gib * GIB),
        ])
        .unwrap();
        let advice = run_with(&large, Some(&inv));
        let item = find(&advice, RuleKey::GameVram).expect("GAME.vram");
        assert_eq!(item.purchase, None, "{gib} GiB");
        assert!(
            item.user_texts().iter().all(|x| !x.contains("VRAM class")),
            "{gib} GiB: {:?}",
            item.user_texts()
        );
    }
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

/// GAME-TARGET (274): the game's own reads are the stored game's: a compiler that led the sessions' CPU time and read
/// from the hard disk is not the game. A session stored without its game takes its busiest program that is not a
/// compiler, a runtime or a browser.
#[test]
fn game_disk_counts_the_reads_of_the_game_not_of_the_busiest_program() {
    let reads_of = |game: Option<&str>, top: &[(&str, f64)], reader: &str| {
        let mut t = games(|a, s| {
            a.tags.push((Tag::StutterDisk, 120));
            s.top = top.iter().map(|(i, v)| ((*i).to_owned(), *v)).collect();
            s.game = game.map(str::to_owned);
        });
        t.episodes = vec![EpisodeSummary {
            resource: hard_disk(),
            start: Timestamp::from_secs(NOW - DAY),
            end: Timestamp::from_secs(NOW - DAY + 120),
            sustained: false,
            tags: Tags::default(),
            workload: Some(Workload::Game),
            top: vec![(reader.to_owned(), 0.9)],
        }];
        find(&run_with(&t, None), RuleKey::GameDisk).is_some()
    };
    let stored = [("rustc.exe", 0.6), ("launcher.exe", 0.3)];
    assert!(
        !reads_of(Some("MyGame.exe"), &stored, "rustc.exe"),
        "a compiler's reads"
    );
    assert!(
        !reads_of(Some("MyGame.exe"), &stored, "launcher.exe"),
        "another program's reads"
    );
    assert!(
        reads_of(Some("MyGame.exe"), &stored, "MyGame.exe"),
        "the game's reads"
    );
    let older = [("rustc.exe", 0.6), ("game.exe", 0.3)];
    assert!(
        !reads_of(None, &older, "rustc.exe"),
        "a compiler's reads, older session"
    );
    assert!(
        reads_of(None, &older, "game.exe"),
        "the game's reads, older session"
    );
}

// --- BUILD ----------------------------------------------------------------------------------------------------

/// Three days of builds (one 3600 s session each), each day and session changed by `f`.
fn builds(f: impl Fn(&mut DayAggregate, &mut SessionSummary)) -> WorkloadTelemetry {
    let mut days = Vec::new();
    let mut sessions = Vec::new();
    for d in 0..3 {
        let mut a = agg(Workload::Build, d, 3600);
        let mut s = session(Workload::Build, d, 3600, "rustc.exe");
        f(&mut a, &mut s);
        days.push(a);
        sessions.push(s);
    }
    let mut t = telemetry(days, sessions);
    // BUILD's minimum: 10 builds or 2 h; 3 h on 3 days is met.
    t.versions = vec![1];
    t
}

/// AR-06: a native build (rustc on Windows) with WSL idle at half of the RAM got "raise the cap", which takes memory
/// from the build; the step is now to shut WSL down, and (T4-10) only when Windows was short of memory. A build inside
/// WSL keeps a cap step, phrased as a check when the file exists, with the restart that applies it (T4-33); a vmmem
/// machine (Hyper-V, Sandbox, Docker) is information.
#[test]
fn build_vmcap_follows_the_virtual_machine_and_the_build() {
    let inv = inventory(&[("wsl.config", "sha256:00")]);
    let native = builds(|a, s| {
        a.tags.push((Tag::VmAtCap, 120));
        a.on.push((ResourceRef::new(ResourceKind::Mem, ""), 600));
        s.top.push(("vmmemwsl.exe".to_owned(), 0.02));
    });
    let advice = run_with(&native, Some(&inv));
    let item = find(&advice, RuleKey::BuildVmCap).expect("BUILD.vmcap");
    let steps = item.actions.join(" ");
    assert!(steps.contains("wsl --shutdown"), "{steps}");
    assert!(!steps.contains("Check the memory line"), "{steps}");
    assert!(
        item.summary.contains("while a Windows build ran"),
        "{}",
        item.summary
    );
    let in_wsl = builds(|a, s| {
        a.tags.push((Tag::VmAtCap, 120));
        s.top = vec![("vmmemwsl.exe".to_owned(), 0.8)];
    });
    let advice = run_with(&in_wsl, Some(&inv));
    let item = find(&advice, RuleKey::BuildVmCap).expect("BUILD.vmcap");
    let steps = item.actions.join(" ");
    // REL-F19 (BC-3156): the file's section is checked, its memory line set only when missing or lower.
    assert!(steps.starts_with("Check the [wsl2] section"), "{steps}");
    assert!(
        steps.ends_with(
            "Then run wsl --shutdown in a terminal: WSL reads the file when it starts again."
        ),
        "{steps}"
    );
    assert!(
        item.notes
            .iter()
            .any(|n| n.contains("does not read the memory line"))
    );
    assert_eq!(item.title(), RuleKey::BuildVmCap.title());
    let hyper_v = builds(|a, s| {
        a.tags.push((Tag::VmAtCap, 120));
        s.top = vec![("vmmem.exe".to_owned(), 0.8)];
    });
    let advice = run_with(&hyper_v, Some(&inv));
    let item = find(&advice, RuleKey::BuildVmCap).expect("BUILD.vmcap");
    assert_eq!(item.phase, Phase::Ok);
    assert!(item.actions.is_empty());
    // T4-09: WSL's cap is not this machine's, so neither the title nor the summary names it.
    assert_eq!(item.title(), VM_HALF_RAM_TITLE);
    assert!(!item.summary.contains("WSL"), "{}", item.summary);
    // Windows itself short of memory: information, no higher cap.
    let pressed = builds(|a, s| {
        a.tags.push((Tag::VmAtCap, 120));
        a.on.push((ResourceRef::new(ResourceKind::Commit, ""), 600));
        s.top = vec![("vmmemwsl.exe".to_owned(), 0.8)];
    });
    let advice = run_with(&pressed, Some(&inv));
    let item = find(&advice, RuleKey::BuildVmCap).expect("BUILD.vmcap");
    assert_eq!(item.phase, Phase::Ok);
    assert!(item.notes.iter().any(|n| n.contains("short of memory")));
}

/// T4-09, T4-10 (BC-3118): a Windows build beside a virtual machine at half of the RAM was told to shut WSL down even
/// when Windows had memory to spare, and a build of programs outside the compiler list beside an idle WSL got "raise
/// the cap", which takes memory from it. Now: without memory pressure, information that says so; a build that does
/// not run in the virtual machine never gets a cap step; an unidentified machine is not called WSL's. Seen failing
/// before the fix: the first case gave the "Shut WSL down" step, the second "Check the memory line".
#[test]
fn a_windows_build_beside_a_virtual_machine_gets_a_step_only_when_memory_ran_short() {
    let inv = inventory(&[("wsl.config", "sha256:00")]);
    let spare = builds(|a, s| {
        a.tags.push((Tag::VmAtCap, 120));
        s.top.push(("vmmemwsl.exe".to_owned(), 0.02));
    });
    let advice = run_with(&spare, Some(&inv));
    let item = find(&advice, RuleKey::BuildVmCap).expect("BUILD.vmcap");
    assert_eq!(item.phase, Phase::Ok);
    assert!(item.actions.is_empty(), "{:?}", item.actions);
    assert!(
        item.notes
            .iter()
            .any(|n| n.starts_with("Windows was not short of memory while compiling")),
        "{:?}",
        item.notes
    );
    let other_tools = builds(|a, s| {
        a.tags.push((Tag::VmAtCap, 120));
        a.on.push((ResourceRef::new(ResourceKind::Mem, ""), 600));
        s.top = vec![
            ("node.exe".to_owned(), 0.6),
            ("vmmemwsl.exe".to_owned(), 0.05),
        ];
    });
    let advice = run_with(&other_tools, Some(&inv));
    let steps = find(&advice, RuleKey::BuildVmCap)
        .expect("BUILD.vmcap")
        .actions
        .join(" ");
    assert!(steps.starts_with("Shut WSL down"), "{steps}");
    assert!(!steps.contains("memory line"), "{steps}");
    let unknown = builds(|a, s| {
        a.tags.push((Tag::VmAtCap, 120));
        a.on.push((ResourceRef::new(ResourceKind::Mem, ""), 600));
        s.top = vec![("cl.exe".to_owned(), 0.6)];
    });
    let advice = run_with(&unknown, Some(&inv));
    let item = find(&advice, RuleKey::BuildVmCap).expect("BUILD.vmcap");
    assert_eq!(item.title(), VM_HALF_RAM_TITLE);
    assert!(
        item.summary.contains("which one is not recorded"),
        "{}",
        item.summary
    );
    assert!(
        item.actions[0].starts_with("Shut down the virtual machines you are not using"),
        "{:?}",
        item.actions
    );
    assert!(
        item.notes
            .iter()
            .any(|n| n.starts_with("Perfy adds up the memory of every virtual machine")),
        "{:?}",
        item.notes
    );
    assert_eq!(advice.wording_problems(), Vec::<String>::new());
}

/// AR-09: Defender exclusions came without scope, warning or undo. The Dev Drive comes first with the package caches;
/// exclusions only as the fallback, scoped, with what they cost and the undo; the cause is worded as likely.
#[test]
fn build_defender_puts_the_dev_drive_first_and_scopes_exclusions() {
    let t = builds(|_, s| s.top.push(("MsMpEng.exe".to_owned(), 0.2)));
    let advice = run_with(&t, None);
    let item = find(&advice, RuleKey::BuildDefender).expect("BUILD.defender");
    assert!(item.actions[0].contains("Dev Drive"), "{:?}", item.actions);
    assert!(
        item.actions[0].contains("Cargo registry"),
        "{:?}",
        item.actions
    );
    let fallback = &item.actions[1];
    for needed in [
        "Only if a Dev Drive is not possible",
        "never a drive root",
        "not scanned",
        "to undo",
    ] {
        assert!(fallback.contains(needed), "{needed} missing in {fallback}");
    }
    assert!(item.summary.contains("likely"), "{}", item.summary);
}

/// AR-06: every single-thread second was called linking. With the busiest thread's program recorded, a build whose
/// single thread is the compiler is titled "Single-threaded build steps" without the lld step; one whose single
/// thread is the linker keeps the link step. Medium at most, with a time per build.
#[test]
fn build_link_names_the_single_thread_from_the_busiest_thread() {
    let cpu1t = ResourceRef::new(ResourceKind::Cpu1T, "");
    let with_thread = |image: &'static str| {
        let mut t = builds(|a, _| a.dominant.push((cpu1t.clone(), 1200)));
        t.episodes = (0..3)
            .map(|d| EpisodeSummary {
                resource: cpu1t.clone(),
                start: Timestamp::from_secs(NOW - d * DAY),
                end: Timestamp::from_secs(NOW - d * DAY + 1200),
                sustained: true,
                tags: Tags::default(),
                workload: Some(Workload::Build),
                top: vec![(image.to_owned(), 0.9)],
            })
            .collect();
        t
    };
    let advice = run_with(&with_thread("rustc.exe"), None);
    let item = find(&advice, RuleKey::BuildLink).expect("BUILD.link");
    assert_eq!(item.title(), SERIAL_STEPS_TITLE);
    assert!(
        !item.actions.join(" ").contains("lld"),
        "{:?}",
        item.actions
    );
    assert!(item.summary.contains("per build"), "{}", item.summary);
    assert_ne!(item.confidence, ConfidenceClass::High);
    let advice = run_with(&with_thread("link.exe"), None);
    let item = find(&advice, RuleKey::BuildLink).expect("BUILD.link");
    assert_eq!(item.title(), RuleKey::BuildLink.title());
    // T4-28: where each linker is set.
    let steps = item.actions.join(" ");
    assert!(
        steps.contains("lld-link (C/C++; CMake 3.29 or later: the linker type LLD)")
            && steps
                .contains("rust-lld.exe as the linker of the target in Cargo's configuration file"),
        "{steps}"
    );
    assert_eq!(advice.wording_problems(), Vec::<String>::new());
}

/// 272: "Review LTO and the number of codegen units" was the one fixed step, although a measured Rust workspace had
/// neither as its cause. When rustc leads the busiest thread, the steps are the timing report, line-table debug
/// information with LTO off, and splitting the crate the others wait for; otherwise the build tool's timing report
/// and the same settings in general words. Defender's scanner on the busiest thread (here 10 %) points at the Dev
/// Drive; below 5 % it is not named.
#[test]
fn build_link_steps_follow_the_busiest_program_and_name_defender() {
    let cpu1t = ResourceRef::new(ResourceKind::Cpu1T, "");
    let with_top = |top: Vec<(&'static str, f64)>| {
        let mut t = builds(|a, _| a.dominant.push((cpu1t.clone(), 1200)));
        t.episodes = (0..3)
            .map(|d| EpisodeSummary {
                resource: cpu1t.clone(),
                start: Timestamp::from_secs(NOW - d * DAY),
                end: Timestamp::from_secs(NOW - d * DAY + 1200),
                sustained: true,
                tags: Tags::default(),
                workload: Some(Workload::Build),
                top: top.iter().map(|(i, s)| ((*i).to_owned(), *s)).collect(),
            })
            .collect();
        t
    };
    let advice = run_with(
        &with_top(vec![
            ("rustc.exe", 0.6),
            ("link.exe", 0.3),
            ("MsMpEng.exe", 0.1),
        ]),
        None,
    );
    let item = find(&advice, RuleKey::BuildLink).expect("BUILD.link");
    let steps = item.actions.join(" ");
    for needed in [
        "cargo build --timings",
        "line-tables-only",
        "keep LTO off",
        "integration tests",
    ] {
        assert!(steps.contains(needed), "{needed} missing in {steps}");
    }
    assert!(!steps.contains("codegen units"), "{steps}");
    // BC-3116: the rustc steps pass the writing rules; "debug = ..." in [profile.dev] read as a formula and a key, and
    // no golden reaches this branch. Seen failing before the fix: marker " = " and key profile.dev.
    assert_eq!(advice.wording_problems(), Vec::<String>::new());
    assert!(
        item.notes
            .iter()
            .any(|n| n.starts_with("Microsoft Defender's scanner (MsMpEng.exe) ran 10 %")),
        "{:?}",
        item.notes
    );
    let advice = run_with(
        &with_top(vec![("cl.exe", 0.98), ("MsMpEng.exe", 0.02)]),
        None,
    );
    let item = find(&advice, RuleKey::BuildLink).expect("BUILD.link");
    let steps = item.actions.join(" ");
    assert!(steps.contains("build tool's timing report"), "{steps}");
    assert!(!steps.contains("[profile.dev]"), "{steps}");
    assert!(
        item.notes.iter().all(|n| !n.contains("MsMpEng")),
        "{:?}",
        item.notes
    );
}

// --- AI -------------------------------------------------------------------------------------------------------

/// Three days of local AI (one 3600 s session each), each day changed by `f`.
fn ai_days(f: impl Fn(&mut DayAggregate)) -> WorkloadTelemetry {
    let mut days = Vec::new();
    let mut sessions = Vec::new();
    for d in 0..3 {
        let mut a = agg(Workload::Ai, d, 3600);
        f(&mut a);
        days.push(a);
        sessions.push(session(Workload::Ai, d, 3600, "llama-server.exe"));
    }
    telemetry(days, sessions)
}

fn card(vram: &'static str) -> Snapshot {
    inventory(&[("gpu.0.kind", "discrete"), ("gpu.0.vram", vram)])
}

/// The AI process's memory: `peak` GiB in two sessions, and while offloaded `local` GiB in VRAM and `spilled` GiB in
/// system memory.
fn placed(t: &mut WorkloadTelemetry, peak: u64, local: u64, spilled: u64) {
    t.ai_placement = Some(AiPlacement {
        peak_bytes: peak * GIB,
        sessions: Peaks::of(&[
            (Timestamp::from_secs(NOW - DAY), peak * GIB),
            (Timestamp::from_secs(NOW - 2 * DAY), peak * GIB),
        ]),
        offload: Some((local * GIB, spilled * GIB)),
    });
}

/// AR-09: a 27 GiB model on a 16 GiB card was told that the others' graphics memory would make it fit. The others
/// held about 1.5 GiB against 12.5 GiB in system memory: no AI.vramtaken, their names a note under AI.vram. With 4 GiB
/// held by others against 3 GiB spilled, the item is given.
#[test]
fn ai_vramtaken_needs_the_others_memory_to_cover_the_spill() {
    let vram = ResourceRef::new(ResourceKind::Vram, "1002:7550");
    let mut big = ai_days(|a| {
        a.tags.push((Tag::VramTaken, 900));
        a.on.push((vram.clone(), 1800));
    });
    placed(&mut big, 27, 14, 13);
    let advice = run_with(&big, Some(&card("16 GiB")));
    assert!(find(&advice, RuleKey::AiVramTaken).is_none());
    let v = find(&advice, RuleKey::AiVram).expect("AI.vram");
    assert!(
        v.notes
            .iter()
            .any(|n| n.starts_with("Other programs held graphics memory")),
        "{:?}",
        v.notes
    );
    let mut small = big.clone();
    placed(&mut small, 15, 12, 3);
    let advice = run_with(&small, Some(&card("16 GiB")));
    assert!(find(&advice, RuleKey::AiVramTaken).is_some());
}

/// T4-07 (BC-3115): the note under AI.vram concluded "closing them alone does not make the model fit" also when Perfy
/// had compared nothing (the card's memory not read), and its "see" list named items that were not shown. Now the
/// note says that Perfy could not compare, and a "see" names only an item that is shown. Seen failing before the fix:
/// the note held "or by an amount Perfy could not compare, so closing them alone does not make the model fit".
#[test]
fn the_vram_notes_conclude_only_from_a_comparison_and_point_to_shown_items() {
    let vram = ResourceRef::new(ResourceKind::Vram, "1002:7550");
    let mut t = ai_days(|a| {
        a.tags.push((Tag::VramTaken, 900));
        a.on.push((vram.clone(), 1800));
    });
    placed(&mut t, 27, 14, 13);
    let unread = inventory(&[("gpu.0.kind", "discrete")]);
    let advice = run_with(&t, Some(&unread));
    let v = find(&advice, RuleKey::AiVram).expect("AI.vram");
    let note = v
        .notes
        .iter()
        .find(|n| n.starts_with("Other programs held graphics memory"))
        .expect("the holders' note");
    assert!(
        note.contains("Perfy could not compare the amounts"),
        "{note}"
    );
    assert!(!note.contains("does not make the model fit"), "{note}");
    let advice = run_with(&t, Some(&card("16 GiB")));
    let v = find(&advice, RuleKey::AiVram).expect("AI.vram");
    assert!(
        v.notes
            .iter()
            .any(|n| n.contains("but less than that part")),
        "{:?}",
        v.notes
    );
    // A model that fits the card: the note names the growth item only when it is shown.
    let mut fits = ai_days(|a| a.on.push((vram.clone(), 1800)));
    placed(&mut fits, 10, 9, 1);
    let advice = run_with(&fits, Some(&card("16 GiB")));
    let v = find(&advice, RuleKey::AiVram).expect("AI.vram");
    let note = v
        .notes
        .iter()
        .find(|n| n.starts_with("No GPU purchase"))
        .expect("no purchase");
    assert!(!note.contains("(see"), "{note}");
    let mut growing = fits.clone();
    for d in &mut growing.days {
        d.tags.push((Tag::KvGrowth, 900));
    }
    let advice = run_with(&growing, Some(&card("16 GiB")));
    let v = find(&advice, RuleKey::AiVram).expect("AI.vram");
    assert!(
        v.notes
            .iter()
            .any(|n| n.ends_with("instead (see Model memory grows out of VRAM).")),
        "{:?}",
        v.notes
    );
    assert_eq!(advice.wording_problems(), Vec::<String>::new());
}

/// AR-09: AI.membw missed a partial offload with free VRAM and advised a smaller quantisation without comparing the
/// model with the VRAM. Offload alone now triggers it; a model that fits is told to put every layer on the GPU (with
/// llama-server's setting), one that does not to shrink; no purchase that AI.vram does not size.
#[test]
fn ai_membw_compares_the_model_with_the_vram() {
    let fits = {
        let mut t = ai_days(|a| a.tags.push((Tag::Offload, 1800)));
        placed(&mut t, 10, 8, 2);
        t
    };
    let advice = run_with(&fits, Some(&card("16 GiB")));
    let item = find(&advice, RuleKey::AiMemBw).expect("AI.membw from offload alone");
    assert!(
        item.actions[0].starts_with("Put every layer"),
        "{:?}",
        item.actions
    );
    // T4-13: llama-server's value for every layer, and Ollama's and LM Studio's settings by their own names.
    assert!(
        item.actions[0].contains("llama-server: -ngl all;")
            && item.actions[0].contains("LM Studio: GPU Offload at its maximum"),
        "{:?}",
        item.actions
    );
    assert!(
        item.purchase.is_none(),
        "AI.vram gives no size: the model fits"
    );
    let mut too_big = fits.clone();
    placed(&mut too_big, 27, 14, 13);
    let advice = run_with(&too_big, Some(&card("16 GiB")));
    let item = find(&advice, RuleKey::AiMemBw).expect("AI.membw");
    assert!(
        item.actions[0].starts_with(
            "Use a smaller quantisation or a shorter context so that the model fits in the 16.0 GiB"
        ),
        "{:?}",
        item.actions
    );
}

/// AR-09: AI.kvgrowth claimed context growth and named q8_0 without its prerequisite. The summary states the measured
/// memory (T4-17, T4-21: in GiB, the peak and the median while offloaded told apart), and the step names flash
/// attention for a q8_0 V cache. T4-06 (BC-3114): llama-server's --flash-attn takes a value; "--flash-attn
/// --cache-type-k q8_0" read the next option as that value, and the server did not start. Seen failing before the fix:
/// the step held "--flash-attn with --cache-type-k".
#[test]
fn ai_kvgrowth_states_the_growth_and_the_flash_attention_prerequisite() {
    let mut t = ai_days(|a| a.tags.push((Tag::KvGrowth, 900)));
    placed(&mut t, 18, 15, 3);
    let advice = run_with(&t, Some(&card("16 GiB")));
    let item = find(&advice, RuleKey::AiKvGrowth).expect("AI.kvgrowth");
    assert!(!item.summary.contains("context grows"), "{}", item.summary);
    assert!(
        item.summary.contains(
            "(the AI process peaked at 18.0 GiB; while offloaded, a median 3.0 GiB of it was in system memory)"
        ),
        "{}",
        item.summary
    );
    // Every llama-server flag that takes a value is followed by one.
    let step = &item.actions[0];
    for (flag, value) in [
        ("--flash-attn ", "on"),
        ("--cache-type-k ", "q8_0"),
        ("--cache-type-v ", "q8_0"),
    ] {
        let after = step
            .split(flag)
            .nth(1)
            .and_then(|rest| rest.split([' ', ';', ')']).next());
        assert_eq!(after, Some(value), "{flag} in {step}");
    }
    assert_eq!(advice.wording_problems(), Vec::<String>::new());
}

// --- RENDER ---------------------------------------------------------------------------------------------------

fn renders(image: &'static str, f: impl Fn(&mut DayAggregate)) -> WorkloadTelemetry {
    let mut days = Vec::new();
    let mut sessions = Vec::new();
    for d in 0..3 {
        let mut a = agg(Workload::Render, d, 3600);
        a.dominant
            .push((ResourceRef::new(ResourceKind::CpuAll, ""), 3000));
        a.tags.push((Tag::RenderCpu, 3000));
        f(&mut a);
        days.push(a);
        sessions.push(session(Workload::Render, d, 3600, image));
    }
    telemetry(days, sessions)
}

/// RENDER.cpu: integrated graphics are not a card to render on, and x264 has no hardware encoder of its own.
#[test]
fn render_cpu_steps_follow_the_gpu_and_the_encoder() {
    let integrated = inventory(&[("gpu.0.kind", "integrated"), ("gpu.0.vram", "2 GiB")]);
    let advice = run_with(&renders("blender.exe", |_| {}), Some(&integrated));
    let item = find(&advice, RuleKey::RenderCpu).expect("RENDER.cpu");
    assert!(
        !item
            .actions
            .join(" ")
            .contains("Render on the graphics card"),
        "{:?}",
        item.actions
    );
    let advice = run_with(&renders("blender.exe", |_| {}), Some(&card("16 GiB")));
    let item = find(&advice, RuleKey::RenderCpu).expect("RENDER.cpu");
    assert!(
        item.actions
            .join(" ")
            .contains("Render on the graphics card"),
        "{:?}",
        item.actions
    );
    let advice = run_with(&renders("x264.exe", |_| {}), Some(&card("16 GiB")));
    let item = find(&advice, RuleKey::RenderCpu).expect("RENDER.cpu");
    let steps = item.actions.join(" ");
    assert!(steps.contains("ffmpeg"), "{steps}");
    assert!(!steps.contains("export settings"), "{steps}");
}

/// RENDER.vram: a CPU render that fills the graphics memory got a card purchase; a larger card helps only renders on
/// it. The hold of 2026-11-22 (BC-3159): renders on the card seen twice get no purchase or size either, and the note
/// says why.
#[test]
fn render_vram_gives_no_purchase_for_cpu_renders_and_holds_it_for_gpu_renders() {
    let vram = ResourceRef::new(ResourceKind::Vram, "1002:7550");
    let cpu_render = renders("blender.exe", |a| {
        a.on.push((vram.clone(), 900));
        a.tags.push((Tag::Spill, 300));
    });
    let advice = run_with(&cpu_render, Some(&card("16 GiB")));
    let item = find(&advice, RuleKey::RenderVram).expect("RENDER.vram");
    assert!(item.purchase.is_none());
    assert!(item.notes.iter().any(|n| n.starts_with("No purchase")));
    let mut gpu_render = renders("blender.exe", |a| {
        a.on.push((vram.clone(), 900));
        a.tags.push((Tag::Spill, 300));
        a.tags.push((Tag::RenderGpu, 1200));
    });
    for s in &mut gpu_render.sessions {
        s.limiters.push((vram.clone(), 600));
    }
    let advice = run_with(&gpu_render, Some(&card("16 GiB")));
    let item = find(&advice, RuleKey::RenderVram).expect("RENDER.vram");
    assert!(item.purchase.is_none());
    assert!(
        item.notes.iter().any(|n| n == VRAM_SIZE_HELD),
        "{:?}",
        item.notes
    );
}

// --- X.nvme, X.hdd, X.network --------------------------------------------------------------------------------

/// `n` episodes of `resource` tagged `tags`, one a day from today back, each `seconds` long.
fn episodes_of(resource: &ResourceRef, tags: &[Tag], n: i64, seconds: i64) -> Vec<EpisodeSummary> {
    (0..n)
        .map(|d| {
            let mut t = Tags::default();
            for tag in tags {
                t.insert(*tag);
            }
            EpisodeSummary {
                resource: resource.clone(),
                start: Timestamp::from_secs(NOW - d * DAY),
                end: Timestamp::from_secs(NOW - d * DAY + seconds),
                sustained: true,
                tags: t,
                workload: Some(Workload::Other),
                top: Vec::new(),
            }
        })
        .collect()
}

fn other_days() -> WorkloadTelemetry {
    telemetry(
        (0..3).map(|d| agg(Workload::Other, d, 3600)).collect(),
        Vec::new(),
    )
}

fn nvme_drive() -> ResourceRef {
    ResourceRef::disk("WD_BLACK SN850X 2000GB", Some(Media::Nvme))
}

/// AR-08: the tags are per second, so an NVMe episode in seconds an SMR hard disk tagged carried `smr_cliff` and was
/// called "the hard disk". X.hdd now reads hard-disk episodes only; X.nvme NVMe ones only.
#[test]
fn x_hdd_and_x_nvme_read_their_own_devices_episodes() {
    let mut t = other_days();
    t.episodes = episodes_of(&nvme_drive(), &[Tag::SmrCliff], 3, 120);
    t.episodes
        .extend(episodes_of(&hard_disk(), &[Tag::NvmeThermal], 3, 120));
    let advice = run_with(&t, None);
    assert!(find(&advice, RuleKey::CrossHdd).is_none());
    assert!(find(&advice, RuleKey::CrossNvme).is_none());
    let mut t = other_days();
    t.episodes = episodes_of(&hard_disk(), &[Tag::SmrCliff], 3, 120);
    t.episodes
        .extend(episodes_of(&nvme_drive(), &[Tag::NvmeThermal], 3, 120));
    t.nvme_temp_peaks = vec![("WD_BLACK SN850X 2000GB".to_owned(), 81.0)];
    t.nvme_throttle = throttled(&t.episodes, 40);
    let advice = run_with(&t, None);
    assert!(find(&advice, RuleKey::CrossHdd).is_some());
    let nvme = find(&advice, RuleKey::CrossNvme).expect("X.nvme");
    // Item 454: the drive's own thermal-management time (3 x 40 s), not the episodes' length (3 x 120 s).
    assert!(
        nvme.summary.contains("3 times for 2 min in all"),
        "{}",
        nvme.summary
    );
    assert!(nvme.summary.contains("up to 81 °C"), "{}", nvme.summary);
    // T4-47: no undefined acronym.
    assert!(
        nvme.notes
            .iter()
            .any(|n| n.contains("warning and critical temperatures")),
        "{:?}",
        nvme.notes
    );
}

/// T4-47, T4-48: two drives were named after the singular "The NVMe drive"; the step assumed a heatsink was fitted.
#[test]
fn x_nvme_names_one_drive_or_several_and_checks_for_a_heatsink() {
    let other = ResourceRef::disk("Example NVMe 1000", Some(Media::Nvme));
    let mut t = other_days();
    t.episodes = episodes_of(&nvme_drive(), &[Tag::NvmeThermal], 3, 120);
    t.episodes
        .extend(episodes_of(&other, &[Tag::NvmeThermal], 3, 120));
    t.nvme_throttle = throttled(&t.episodes, 30);
    let advice = run_with(&t, None);
    let nvme = find(&advice, RuleKey::CrossNvme).expect("X.nvme");
    assert!(
        nvme.summary.starts_with(
            "The NVMe drives Example NVMe 1000, WD_BLACK SN850X 2000GB slowed themselves to lower their temperature"
        ),
        "{}",
        nvme.summary
    );
    assert!(
        nvme.actions[0].starts_with("Check that the drive sits under a heatsink"),
        "{:?}",
        nvme.actions
    );
    assert_eq!(advice.wording_problems(), Vec::<String>::new());
}

/// Item 454: the counted seconds of each episode's drive, as the collector reads them.
fn throttled(episodes: &[EpisodeSummary], seconds: u64) -> Vec<(Timestamp, String, u64)> {
    episodes
        .iter()
        .filter(|e| e.tags.contains(Tag::NvmeThermal))
        .map(|e| (e.start, e.resource.name.clone(), seconds))
        .collect()
}

/// Item 454 (review 447, B2-01): X.nvme gave the disk episodes' length as the throttling time: 12-min installs with 4 s
/// of throttling each read "slowed itself 3 times for 36 min in all" and met the recurrence (3 days of 60 s or more).
/// It now states the drive's own thermal-management seconds, and the recurrence counts them: 12 s is no advice.
#[test]
fn x_nvme_states_the_drives_own_throttling_time() {
    let mut t = other_days();
    t.episodes = episodes_of(&nvme_drive(), &[Tag::NvmeThermal], 3, 720);
    t.nvme_throttle = throttled(&t.episodes, 4);
    let advice = run_with(&t, None);
    let nvme = find(&advice, RuleKey::CrossNvme).expect("X.nvme");
    assert!(
        nvme.summary
            .contains("slowed itself to lower its temperature 3 times for 12 s in all"),
        "{}",
        nvme.summary
    );
    assert_ne!(nvme.phase, Phase::Advised, "12 s of throttling");
    assert!(
        nvme.evidence
            .iter()
            .any(|e| e.value == "thermal-management time 12 s in 3 disk episodes on 3 days"),
        "{:?}",
        nvme.evidence
    );
    // 90 s a day for 3 days recurs.
    t.nvme_throttle = throttled(&t.episodes, 90);
    let advice = run_with(&t, None);
    let nvme = find(&advice, RuleKey::CrossNvme).expect("X.nvme");
    assert_eq!(nvme.phase, Phase::Advised, "{}", nvme.summary);
}

/// Item 454: a drive tagged for its temperature alone (counters read, never risen) did not slow itself: the item says
/// so and is no advice; without the counters read, the item names the episodes' disk activity, not a throttling time.
#[test]
fn x_nvme_from_the_temperature_alone_is_no_slowdown() {
    let mut t = other_days();
    t.episodes = episodes_of(&nvme_drive(), &[Tag::NvmeThermal], 3, 720);
    t.nvme_throttle = throttled(&t.episodes, 0);
    let advice = run_with(&t, None);
    let nvme = find(&advice, RuleKey::CrossNvme).expect("X.nvme");
    assert!(
        nvme.summary.starts_with(
            "The NVMe drive WD_BLACK SN850X 2000GB ran within 3 °C of its warning temperature in 3 disk episodes"
        ) && nvme.summary.contains("without slowing itself"),
        "{}",
        nvme.summary
    );
    assert_ne!(nvme.phase, Phase::Advised);
    // Review R472, finding 4: an episode whose counters were not read (the collector reads the newest 32) may have
    // throttled, so the others' counters do not make the item temperature-only: the episodes' length decides.
    let read = t.episodes.get(..2).unwrap_or_default();
    for nvme_throttle in [throttled(read, 0), Vec::new()] {
        t.nvme_throttle = nvme_throttle;
        let advice = run_with(&t, None);
        let nvme = find(&advice, RuleKey::CrossNvme).expect("X.nvme");
        assert!(
            nvme.summary
                .contains("in 3 disk episodes of 36 min of disk activity in all")
                && !nvme
                    .summary
                    .contains("slowed itself to lower its temperature"),
            "{}",
            nvme.summary
        );
    }
}

/// Review R472, finding 2: episodes read at 0 s of thermal management are no recurrence; only the episodes not
/// read count by their length. Three 12-min episodes read at 0 s and a 2-min one not read: no advice (before, the
/// length of all four met the recurrence and the item advised a heatsink).
#[test]
fn x_nvme_counts_by_length_only_the_episodes_not_read() {
    let mut t = other_days();
    let mut episodes = episodes_of(&nvme_drive(), &[Tag::NvmeThermal], 3, 720);
    t.nvme_throttle = throttled(&episodes, 0);
    let mut short = episodes_of(&nvme_drive(), &[Tag::NvmeThermal], 1, 120);
    for e in &mut short {
        e.start = Timestamp::from_secs(NOW - 3000);
        e.end = Timestamp::from_secs(NOW - 2880);
    }
    episodes.extend(short);
    t.episodes = episodes;
    let advice = run_with(&t, None);
    let nvme = find(&advice, RuleKey::CrossNvme).expect("X.nvme");
    assert_ne!(nvme.phase, Phase::Advised, "{}", nvme.summary);
}

/// AR-08: without the SMR fact, the slowdown's cause is not known: information, no purchase.
#[test]
fn x_hdd_without_the_smr_fact_is_information_without_a_purchase() {
    let model = PlatformFacts::builtin()
        .smr
        .first()
        .map(|f| f.value.model.clone())
        .expect("an SMR fact");
    let listed = ResourceRef::disk(&model, Some(Media::Hdd));
    let mut u = other_days();
    u.episodes = episodes_of(&listed, &[Tag::SmrCliff], 3, 120);
    let advice = run_with(&u, None);
    let item = find(&advice, RuleKey::CrossHdd).expect("X.hdd");
    assert!(item.purchase.is_some(), "{model}");
    let unlisted = ResourceRef::disk("Example HDD 1000", Some(Media::Hdd));
    let mut v = other_days();
    v.episodes = episodes_of(&unlisted, &[Tag::SmrCliff], 3, 120);
    let advice = run_with(&v, None);
    let item = find(&advice, RuleKey::CrossHdd).expect("X.hdd");
    assert_eq!(item.phase, Phase::Ok);
    assert!(item.purchase.is_none());
    assert!(item.actions.is_empty());
    assert!(
        item.notes
            .iter()
            .any(|n| n.starts_with("An option: Move data"))
    );
}

/// X.network: an episode the Internet connection bounded is not a weak radio link; the free steps come before a
/// cable.
#[test]
fn x_network_leaves_out_wan_bound_episodes_and_gives_free_steps_first() {
    let wifi = ResourceRef::new(ResourceKind::Net, "Wi-Fi");
    let mut t = other_days();
    t.episodes = episodes_of(&wifi, &[Tag::WifiDegraded, Tag::WanBound], 3, 900);
    let advice = run_with(&t, None);
    assert!(find(&advice, RuleKey::CrossNetwork).is_none());
    let mut t = other_days();
    t.episodes = episodes_of(&wifi, &[Tag::WifiDegraded], 3, 900);
    let advice = run_with(&t, None);
    let item = find(&advice, RuleKey::CrossNetwork).expect("X.network");
    assert!(item.actions[0].contains("router"), "{:?}", item.actions);
    assert!(
        item.actions[1].contains("5 GHz or 6 GHz"),
        "{:?}",
        item.actions
    );
    assert!(
        item.actions
            .last()
            .is_some_and(|a| a.contains("wired Ethernet")),
        "{:?}",
        item.actions
    );
}

// --- AI: thresholds and the episodes the items name (item 426) --------------------------------------------------

/// Episodes of `kind` during `w`, one per day in `on`, 120 s each, with `tags` and held by `top`.
fn workload_episodes(
    kind: ResourceKind,
    tags: &[Tag],
    w: Workload,
    top: &[(&str, f64)],
    on: &[i64],
) -> Vec<EpisodeSummary> {
    on.iter()
        .map(|d| EpisodeSummary {
            resource: ResourceRef::new(kind, ""),
            start: Timestamp::from_secs(NOW - d * DAY),
            end: Timestamp::from_secs(NOW - d * DAY + 120),
            sustained: true,
            tags: {
                let mut t = Tags::default();
                for tag in tags {
                    t.insert(*tag);
                }
                t
            },
            workload: Some(w),
            top: top.iter().map(|(i, s)| ((*i).to_owned(), *s)).collect(),
        })
        .collect()
}

/// The layers that ran on the processor are those of a median under half a gigabyte in system memory while offloaded;
/// at that figure the model's size is read from the graphics memory.
#[test]
fn a_median_of_half_a_gigabyte_in_system_memory_is_no_layer_on_the_processor() {
    let vram = ResourceRef::new(ResourceKind::Vram, "1002:7550");
    let size_given = |spilled: u64| {
        let mut t = ai_days(|a| {
            a.tags.push((Tag::Offload, 900));
            a.on.push((vram.clone(), 1800));
        });
        placed(&mut t, 27, 14, 0);
        if let Some(p) = &mut t.ai_placement {
            p.offload = Some((14 * GIB, spilled));
        }
        let advice = run_with(&t, Some(&card("16 GiB")));
        find(&advice, RuleKey::AiVram)
            .expect("AI.vram")
            .purchase
            .is_some()
    };
    assert!(!size_given(499_999_999), "below half a gigabyte");
    assert!(size_given(500_000_000), "at half a gigabyte");
}

/// On a PC whose graphics adapters are all integrated the model ran on the processor, unless 1 % of the time or more
/// was offloaded; the item names the part in system memory whenever some second was offloaded.
#[test]
fn a_model_on_the_processor_needs_less_than_one_percent_offloaded() {
    let integrated = inventory(&[("gpu.0.kind", "integrated"), ("gpu.0.device", "8086:A780")]);
    let item_with = |offload: u64| {
        let t = ai_days(|a| {
            a.on.push((ResourceRef::new(ResourceKind::MemBw, ""), 1800));
            if offload > 0 {
                a.tags.push((Tag::Offload, offload));
            }
        });
        let advice = run_with(&t, Some(&integrated));
        find(&advice, RuleKey::AiMemBw).expect("AI.membw").clone()
    };
    let shows_offload = |i: &TelemetryItem| {
        i.evidence
            .iter()
            .any(|e| e.value.starts_with("part of the model in system memory"))
    };
    // 1 % of 3,600 s is 36 s.
    let below = item_with(35);
    assert_eq!(below.title(), MODEL_ON_PROCESSOR_TITLE);
    assert!(shows_offload(&below));
    let at = item_with(36);
    assert_eq!(at.title(), RuleKey::AiMemBw.title());
    assert!(shows_offload(&at));
    let none = item_with(0);
    assert_eq!(none.title(), MODEL_ON_PROCESSOR_TITLE);
    assert!(!shows_offload(&none));
}

/// AI.vram is also given when the graphics memory limited the model for its share of the time without being ON that
/// long.
#[test]
fn ai_vram_fires_on_the_graphics_memory_limiting_alone() {
    let vram = ResourceRef::new(ResourceKind::Vram, "1002:7550");
    let t = ai_days(|a| a.dominant.push((vram.clone(), 1800)));
    let advice = run_with(&t, Some(&card("16 GiB")));
    assert!(find(&advice, RuleKey::AiVram).is_some());
}

/// The generation-bound item needs the processor's memory, the graphics memory pressure and the offload strictly below
/// their thresholds, and some generation seconds.
#[test]
fn ai_bandwidth_needs_each_condition_strictly() {
    // Three days of 3,600 s: 5 % is 540 s, 1 % is 108 s.
    let fires = |f: &dyn Fn(&mut DayAggregate)| {
        let t = ai_days(|a| {
            a.dominant.push((gpu(), 3000));
            a.tags = vec![(Tag::Generate, 1400), (Tag::VramBw, 1200)];
            f(a);
        });
        find(&run_with(&t, None), RuleKey::AiBandwidth).is_some()
    };
    assert!(fires(&|_| {}));
    fn on_more(kind: ResourceKind, name: &'static str, n: u64) -> impl Fn(&mut DayAggregate) {
        move |a| a.on.push((ResourceRef::new(kind, name), n))
    }
    fn tag_more(tag: Tag, n: u64) -> impl Fn(&mut DayAggregate) {
        move |a| a.tags.push((tag, n))
    }
    let membw = |n| on_more(ResourceKind::MemBw, "", n);
    assert!(
        fires(&membw(179)) && !fires(&membw(180)),
        "system memory at 5 %"
    );
    let vram = |n| on_more(ResourceKind::Vram, "1002:7550", n);
    assert!(
        fires(&vram(179)) && !fires(&vram(180)),
        "graphics memory at 5 %"
    );
    let offload = |n| tag_more(Tag::Offload, n);
    assert!(
        fires(&offload(35)) && !fires(&offload(36)),
        "offloaded at 1 %"
    );
    assert!(
        !fires(&|a: &mut DayAggregate| a.tags = vec![(Tag::VramBw, 0)]),
        "no generation seconds"
    );
}

/// RENDER's cause lines and the AI items' name the episodes of the AI workload only.
#[test]
fn the_ai_items_name_the_cause_of_the_models_own_episodes() {
    let has_cause = |i: &TelemetryItem| {
        i.evidence
            .iter()
            .any(|e| e.source == crate::advice::Source::Cause)
    };
    let held = [("ollama.exe", 0.9)];
    let vram = ResourceRef::new(ResourceKind::Vram, "1002:7550");
    let mut t = ai_days(|a| {
        a.on.push((ResourceRef::new(ResourceKind::MemBw, ""), 1800));
        a.on.push((vram.clone(), 1800));
    });
    placed(&mut t, 10, 7, 3);
    for (kind, rule) in [
        (ResourceKind::MemBw, RuleKey::AiMemBw),
        (ResourceKind::Vram, RuleKey::AiVram),
    ] {
        t.episodes = workload_episodes(kind, &[], Workload::Game, &held, &[1]);
        let a = run_with(&t, Some(&card("16 GiB")));
        assert!(
            !has_cause(find(&a, rule).expect("the item")),
            "{rule:?}: a game's"
        );
        t.episodes = workload_episodes(kind, &[], Workload::Ai, &held, &[1]);
        let a = run_with(&t, Some(&card("16 GiB")));
        assert!(
            has_cause(find(&a, rule).expect("the item")),
            "{rule:?}: the model's"
        );
    }
}

/// An AI tag is an item from 5 % of the time, not above it.
#[test]
fn an_ai_tag_item_needs_five_percent_of_the_time() {
    let wrong_gpu = |n: u64| {
        let t = ai_days(|a| a.tags.push((Tag::WrongGpu, n)));
        find(&run_with(&t, None), RuleKey::AiWrongGpu).is_some()
    };
    // 5 % of 3,600 s is 180 s.
    assert!(!wrong_gpu(179));
    assert!(wrong_gpu(180));
}

/// The note under AI.vram that its model fits points only to the AI tag items that are shown: the holders of its
/// memory when their memory covers the part in system memory, the growth of its memory whatever is known of it.
#[test]
fn the_fitting_model_note_points_to_the_ai_tag_items_that_are_shown() {
    let vram = ResourceRef::new(ResourceKind::Vram, "1002:7550");
    let see = |local: u64, with_placement_offload: bool| {
        let mut t = ai_days(|a| {
            a.tags.push((Tag::VramTaken, 900));
            a.tags.push((Tag::KvGrowth, 900));
            a.on.push((vram.clone(), 1800));
        });
        placed(&mut t, 10, local, 3);
        if !with_placement_offload && let Some(p) = &mut t.ai_placement {
            p.offload = None;
        }
        let advice = run_with(&t, Some(&card("16 GiB")));
        let v = find(&advice, RuleKey::AiVram).expect("AI.vram");
        let note = v
            .notes
            .iter()
            .find(|n| n.contains("which fits in the installed"))
            .expect("the fitting note")
            .clone();
        note.split_once(" (see ")
            .map(|(_, s)| s.trim_end_matches(").").to_owned())
            .unwrap_or_default()
    };
    const TAKEN: &str = "Other programs hold the VRAM the model needs";
    const GROWTH: &str = "Model memory grows out of VRAM";
    // 16 GiB less the model's 7 GiB in it covers the 3 GiB in system memory.
    assert_eq!(see(7, true), format!("{TAKEN}, and {GROWTH}"));
    // Less than that part, or not compared: the holders are a note, not an item.
    assert_eq!(see(14, true), GROWTH);
    assert_eq!(see(7, false), GROWTH);
}

/// AI.vram's note names the programs of the VRAM-taken episodes of the AI workload only.
#[test]
fn the_vram_note_names_the_programs_of_the_vram_taken_episodes_of_the_model() {
    let vram = ResourceRef::new(ResourceKind::Vram, "1002:7550");
    let mut t = ai_days(|a| {
        a.tags.push((Tag::VramTaken, 900));
        a.on.push((vram.clone(), 1800));
    });
    placed(&mut t, 27, 14, 13);
    t.episodes = [
        (ResourceKind::Vram, vec![], Workload::Ai, "untagged.exe"),
        (
            ResourceKind::Vram,
            vec![Tag::VramTaken],
            Workload::Ai,
            "taken.exe",
        ),
        (
            ResourceKind::Mem,
            vec![Tag::VramTaken],
            Workload::Ai,
            "memory.exe",
        ),
        (
            ResourceKind::Vram,
            vec![Tag::VramTaken],
            Workload::Game,
            "game.exe",
        ),
    ]
    .into_iter()
    .flat_map(|(k, tags, w, image)| workload_episodes(k, &tags, w, &[(image, 0.9)], &[1]))
    .collect();
    let advice = run_with(&t, Some(&card("16 GiB")));
    let note = find(&advice, RuleKey::AiVram)
        .expect("AI.vram")
        .notes
        .iter()
        .find(|n| n.contains("closing them alone does not make the model fit"))
        .expect("the holders' note")
        .clone();
    assert!(note.contains("taken.exe"), "{note}");
    for other in ["untagged.exe", "memory.exe", "game.exe"] {
        assert!(!note.contains(other), "{other} in {note}");
    }
}

/// A session far above the typical one is named as a one-off only when it is above the margin over the typical peak.
#[test]
fn a_session_at_the_sizing_margin_is_no_one_off() {
    let vram = ResourceRef::new(ResourceKind::Vram, "1002:7550");
    let one_off = |highest: u64| {
        let mut t = ai_days(|a| a.on.push((vram.clone(), 1800)));
        t.ai_placement = Some(AiPlacement {
            peak_bytes: highest,
            sessions: Peaks::of(&[
                (Timestamp::from_secs(NOW - DAY), highest),
                (Timestamp::from_secs(NOW - 2 * DAY), 20 * GIB),
            ]),
            offload: None,
        });
        let advice = run_with(&t, Some(&card("16 GiB")));
        find(&advice, RuleKey::AiVram)
            .expect("AI.vram")
            .notes
            .iter()
            .any(|n| n.contains("a one-off (a larger model tried once)"))
    };
    // 20 GiB typical, with the margin of 15 %: 23 GiB.
    assert!(!one_off(23 * GIB));
    assert!(one_off(23 * GIB + 1));
}

/// GAME.ecores names the games of the sessions the processor limited for a second or more, not those of the sessions
/// that another resource limited, or the processor for no second.
#[test]
fn game_ecores_names_only_the_games_the_processor_limited() {
    let inv = inventory(HYBRID);
    let mut t = ecore_games(600);
    let limiters = [vec![(cpu1t(), 50)], vec![(gpu(), 100)], vec![(cpu1t(), 0)]];
    for (i, (s, l)) in t.sessions.iter_mut().zip(limiters).enumerate() {
        s.game = Some(["cpubound.exe", "gpubound.exe", "idle.exe"][i].to_owned());
        s.limiters = l;
    }
    let advice = run_with(&t, Some(&inv));
    let item = find(&advice, RuleKey::GameEcores).expect("GAME.ecores");
    assert!(item.summary.contains("(cpubound.exe)"), "{}", item.summary);
}

/// Hybrid is what the inventory says, else what its core groups or the processor's row say: the E-core step comes
/// first on a hybrid processor only.
#[test]
fn the_e_core_step_comes_first_on_a_hybrid_processor_only() {
    let first_step = |inv: &[(&str, &str)]| {
        let advice = run_with(&ecore_games(600), Some(&inventory(inv)));
        find(&advice, RuleKey::GameCpu1t)
            .expect("GAME.cpu1t")
            .actions
            .first()
            .is_some_and(|a| a.starts_with("See Game threads ran on the E-cores"))
    };
    let intel = [("cpu.vendor", "GenuineIntel")];
    let with = |extra: &[(&'static str, &'static str)]| {
        let mut v = intel.to_vec();
        v.extend_from_slice(extra);
        v
    };
    // Stated by the inventory.
    assert!(first_step(&with(&[("cpu.hybrid", "yes")])));
    assert!(!first_step(&with(&[
        ("cpu.hybrid", "no"),
        ("cpu.name", "13th Gen Intel(R) Core(TM) i9-13900K"),
    ])));
    // Not stated: a P-core or E-core cluster among the groups, or the processor's row.
    assert!(first_step(&with(&[("cpu.pkg.0.kind", "p_cores")])));
    assert!(first_step(&with(&[("cpu.pkg.0.kind", "e_cluster")])));
    assert!(first_step(&with(&[(
        "cpu.name",
        "13th Gen Intel(R) Core(TM) i9-13900K"
    )])));
    // A processor of neither kind.
    assert!(!first_step(&with(&[("cpu.pkg.0.kind", "cores")])));
    assert!(!first_step(&with(&[(
        "cpu.name",
        "AMD Ryzen 7 7700X 8-Core Processor"
    )])));
    assert!(!first_step(&intel));
}

/// A game on both CCDs of an AMD processor without V-Cache is a finding, and only then: never on Intel, never without
/// seconds of it.
#[test]
fn the_ccd_split_finding_needs_seconds_of_it_on_an_amd_processor() {
    let item_for = |inv: &[(&str, &str)], split: u64| {
        let t = games(move |a, s| {
            a.dominant.push((cpu1t(), 1200));
            s.limiters.push((cpu1t(), 1200));
            if split > 0 {
                a.tags.push((Tag::CcdSplitGame, split));
            }
        });
        let advice = run_with(&t, Some(&inventory(inv)));
        find(&advice, RuleKey::GameCpu1t)
            .expect("GAME.cpu1t")
            .clone()
    };
    let named = |i: &TelemetryItem| {
        i.evidence
            .iter()
            .any(|e| e.value.starts_with("the game's threads on both CCDs"))
    };
    let amd = [
        ("cpu.vendor", "AuthenticAMD"),
        ("cpu.name", "AMD Ryzen 9 7950X 16-Core Processor"),
    ];
    let intel = [
        ("cpu.vendor", "GenuineIntel"),
        ("cpu.name", "12th Gen Intel(R) Core(TM) i9-12900K"),
    ];
    assert!(named(&item_for(&amd, 900)));
    assert!(!named(&item_for(&amd, 0)));
    assert!(!named(&item_for(&intel, 900)));
}
