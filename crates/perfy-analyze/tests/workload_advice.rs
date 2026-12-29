//! Per-workload telemetry advice (advisor.md §6, §9) on constructed label summaries: goldens for a month of
//! this machine's workloads (generalised), early signals and no data, plus the properties "no purchase before
//! the evidence minimum", "free fixes before purchases", "every item cites evidence" and "the order of the
//! inputs does not change the output".
//!
//! The summaries are built here from plain values (the collector builds them from the store; that path is
//! tested in `perfy-collector` on a replayed week). Each scenario states what it represents.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
// Fixture times are small constants, far from overflow.
#![allow(clippy::arithmetic_side_effects)]

use perfy_analyze::advice::date::Date;
use perfy_analyze::advice::workload_rules::{
    AiPlacement, CappedFps, CoolingClocks, CrossDay, DayAggregate, EpisodeSummary, GameHeadroom,
    GameSeconds, GameVram, Media, Minimum, Overlaps, Peaks, Phase, PowerSplit, ResourceRef,
    SessionReadings, SessionSummary, ShownOn, TelemetryItem, Unchecked, WorkloadAdvice,
    WorkloadInputs, WorkloadTelemetry, evaluate,
};
use perfy_analyze::advice::{Advice, Inputs, NO_STEP_NOTE, PlatformFacts, Source, Telemetry};
use perfy_analyze::label::{ConfidenceClass, State, Tag, Tags};
use perfy_analyze::score::ResourceKind;
use perfy_analyze::workload::Workload;
use perfy_model::inventory::{Item, Snapshot};
use perfy_model::time::Timestamp;
use perfy_testkit::rng::Rng;
use std::path::{Path, PathBuf};

/// 2026-10-04T12:00:00Z.
const NOW: i64 = 1_791_115_200;
const DAY: i64 = 86_400;

fn dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests")
}

fn ts(days_ago: i64, seconds: i64) -> Timestamp {
    Timestamp::from_secs(NOW - days_ago * DAY + seconds)
}

fn inventory() -> Snapshot {
    let path = dir().join("fixtures/advice/this-machine.txt");
    let text = std::fs::read_to_string(path).expect("fixture");
    let items = text
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .map(|l| {
            let (k, v) = l.split_once(" = ").expect("key = value");
            Item::new(k, v).expect("valid item")
        })
        .collect();
    Snapshot::new(ts(0, 0), items).expect("snapshot")
}

/// `inv` with `extra` items replacing or adding keys (item 408: the laptop variant of the property test).
fn with_items(inv: &Snapshot, extra: &[(&str, &str)]) -> Snapshot {
    let mut items: Vec<Item> = inv
        .items()
        .iter()
        .filter(|i| !extra.iter().any(|(k, _)| i.key == *k))
        .cloned()
        .collect();
    for (k, v) in extra {
        items.push(Item::new(k, v).expect("valid item"));
    }
    Snapshot::new(ts(0, 0), items).expect("snapshot")
}

fn day0(inv: &Snapshot) -> Advice {
    perfy_analyze::advice::evaluate(&Inputs {
        now: ts(0, 0),
        inventory: Some(inv),
        changes: &[],
        telemetry: &Telemetry::default(),
        facts: &PlatformFacts::builtin(),
    })
}

fn r(kind: ResourceKind, name: &str) -> ResourceRef {
    ResourceRef::new(kind, name)
}

fn gpu() -> ResourceRef {
    r(ResourceKind::Gpu, "1002:7550")
}

fn hdd() -> ResourceRef {
    ResourceRef::disk("WDC WD60EZAZ-00SF3B0", Some(Media::Hdd))
}

fn nvme() -> ResourceRef {
    ResourceRef::disk("WD_BLACK SN850X 2000GB", Some(Media::Nvme))
}

struct Day {
    w: Workload,
    n: i64,
    seconds: u64,
    capped: u64,
    dominant: Vec<(ResourceRef, u64)>,
    on: Vec<(ResourceRef, u64)>,
    tags: Vec<(Tag, u64)>,
    /// D-17: the label rollups of this build count the overlaps (none unless a scenario sets them).
    overlaps: Option<Overlaps>,
}

fn day(w: Workload, n: i64, seconds: u64) -> Day {
    Day {
        w,
        n,
        seconds,
        capped: 0,
        dominant: Vec::new(),
        on: Vec::new(),
        tags: Vec::new(),
        overlaps: Some(Overlaps::default()),
    }
}

impl Day {
    fn build(self) -> DayAggregate {
        let limited: u64 = self.dominant.iter().map(|(_, s)| *s).sum();
        let mut states = vec![(State::Limited, limited)];
        if self.capped > 0 {
            states.push((State::Capped, self.capped));
        }
        let rest = self.seconds.saturating_sub(limited + self.capped);
        if rest > 0 {
            states.push((State::Unconstrained, rest));
        }
        DayAggregate {
            workload: self.w,
            day: Date::of(ts(self.n, 0)),
            seconds: self.seconds,
            confidence_sum: 0.82 * self.seconds as f64,
            confidence_n: self.seconds,
            states,
            dominant: self.dominant,
            on: self.on,
            tags: self.tags,
            overlaps: self.overlaps,
        }
    }
}

fn session(w: Workload, n: i64, seconds: u32, top: &[(&str, f64)]) -> SessionSummary {
    SessionSummary {
        workload: w,
        start: ts(n, 3600),
        end: ts(n, 3600 + i64::from(seconds)),
        seconds,
        limiters: Vec::new(),
        peaks: vec![
            (gpu(), 0.93),
            (r(ResourceKind::CpuAll, ""), 0.88),
            (r(ResourceKind::MemBw, ""), 1.0),
        ],
        means: vec![
            (gpu(), 0.86, seconds / 2),
            (r(ResourceKind::CpuAll, ""), 0.7, 60),
        ],
        top: top.iter().map(|(i, s)| ((*i).to_owned(), *s)).collect(),
        fps_p50: (w == Workload::Game).then_some(58.0 + n as f64),
        fps_p1: (w == Workload::Game).then_some(41.0 + n as f64),
        game: None,
        // D-15: the capped seconds held at the 60 Hz refresh of the fixture's display.
        fps_capped: (w == Workload::Game).then_some(CappedFps {
            seconds: seconds * 2 / 5,
            p50: Some(60.0),
        }),
    }
}

fn episode(resource: ResourceRef, n: i64, tags: &[Tag]) -> EpisodeSummary {
    let mut t = Tags::EMPTY;
    for tag in tags {
        t.insert(*tag);
    }
    EpisodeSummary {
        resource,
        start: ts(n, -7200),
        end: ts(n, -6900),
        sustained: true,
        tags: t,
        workload: None,
        top: Vec::new(),
    }
}

/// A week of this machine's workloads (generalised from advisor.md §3 and §6): four 60 Hz GAME evenings
/// (GPU-bound 30 %, CAPPED 40 % with H = 0.45, a little VRAM spill and HDD stutter), twelve builds (CPU_ALL,
/// a CPU_1T link phase, Defender at 12 %, WSL at its cap), four LLM sessions with partial offload (MEM_BW,
/// VRAM, commit-only pressure), CPU thermal limits on three days, three NVMe thermal episodes, two SMR write
/// cliffs on D: and four degraded Wi-Fi episodes.
fn this_machine_week() -> WorkloadTelemetry {
    let mut days = Vec::new();
    let mut sessions = Vec::new();
    for n in 0..4 {
        let mut g = day(Workload::Game, n, 4 * 3600);
        g.capped = 5760;
        g.dominant = vec![
            (gpu(), 4320),
            (r(ResourceKind::Cpu1T, ""), 720),
            (hdd(), 800),
        ];
        g.on = vec![(r(ResourceKind::Vram, "1002:7550"), 900)];
        g.tags = vec![
            (Tag::Spill, 300),
            (Tag::StutterDisk, 45),
            (Tag::VsyncQuantised, 1600),
        ];
        days.push(g.build());
        sessions.push(session(Workload::Game, n, 4 * 3600, &[("Game.exe", 0.9)]));
    }
    for n in 0..6 {
        let mut b = day(Workload::Build, n, 1800);
        b.dominant = vec![
            (r(ResourceKind::CpuAll, ""), 1260),
            (r(ResourceKind::Cpu1T, ""), 400),
        ];
        b.on = vec![(r(ResourceKind::CpuAll, ""), 1300)];
        b.tags = vec![
            (Tag::VmAtCap, 30),
            (Tag::ThermalLimit, if n < 3 { 700 } else { 0 }),
            // H1-04: X.cooling counts the thermal-limit seconds that also lost clock.
            (Tag::ClockDeficit, if n < 3 { 700 } else { 0 }),
        ];
        days.push(b.build());
        for k in 0..2 {
            sessions.push(session(
                Workload::Build,
                n,
                900,
                &[
                    ("cl.exe", 0.7),
                    ("MsMpEng.exe", 0.12 + 0.01 * k as f64),
                    ("lld-link.exe", 0.08),
                ],
            ));
        }
    }
    for n in 1..5 {
        let mut a = day(Workload::Ai, n, 1200);
        a.dominant = vec![(r(ResourceKind::MemBw, ""), 600), (gpu(), 300)];
        a.on = vec![
            (r(ResourceKind::MemBw, ""), 600),
            (r(ResourceKind::Vram, "1002:7550"), 400),
            (r(ResourceKind::Commit, ""), 240),
        ];
        days.push(a.build());
        sessions.push(session(Workload::Ai, n, 1200, &[("ollama.exe", 0.85)]));
    }
    let mut o = day(Workload::Other, 2, 7200);
    o.dominant = vec![(nvme(), 120)];
    days.push(o.build());
    // DEC-206: the episodes' top lists give the items their cause.
    let with_top = |mut e: EpisodeSummary, w: Workload, top: &[(&str, f64)]| {
        e.workload = Some(w);
        e.top = top.iter().map(|(i, s)| ((*i).to_owned(), *s)).collect();
        e
    };
    let mut episodes = vec![
        with_top(
            episode(hdd(), 3, &[Tag::SmrCliff]),
            Workload::Other,
            &[("robocopy.exe", 0.9)],
        ),
        episode(hdd(), 5, &[Tag::SmrCliff]),
    ];
    for n in 0..3 {
        episodes.push(with_top(
            episode(nvme(), n, &[Tag::NvmeThermal]),
            Workload::Game,
            &[("steam.exe", 0.55), ("game.exe", 0.3)],
        ));
    }
    for n in 0..2 {
        episodes.push(with_top(
            episode(r(ResourceKind::Commit, "sys"), n, &[]),
            Workload::Ai,
            &[("ollama.exe", 0.62), ("firefox.exe", 0.11)],
        ));
    }
    for n in 0..4 {
        episodes.push(episode(
            r(ResourceKind::Net, "Wi-Fi"),
            n,
            &[Tag::WifiDegraded],
        ));
    }
    WorkloadTelemetry {
        from: ts(7, 0),
        to: ts(0, 0),
        days,
        sessions,
        episodes,
        headroom: vec![(Workload::Game, 0.45)],
        headroom_days: Vec::new(),
        ai_vram_peak_bytes: Some(15_800_000_000),
        ai_vram_sessions: None,
        ai_placement: None,
        versions: vec![1],
        cross_days: Vec::new(),
        stress_tools: Vec::new(),
        memory_need: None,
        memory_need_days_left_out: Vec::new(),
        memory_need_minutes_unread: 0,
        game_vram: Vec::new(),
        game_vram_holders: None,
        cooling: None,
        gpu_power_limit_read: None,
        nvme_temp_peaks: Vec::new(),
        nvme_throttle: Vec::new(),
        game_seconds: GameSeconds::default(),
        cpu_temperature_read: Some(true),
    }
}

fn run(t: &WorkloadTelemetry, inv: Option<&Snapshot>, day0: Option<&Advice>) -> WorkloadAdvice {
    evaluate(&WorkloadInputs {
        now: ts(0, 0),
        telemetry: t,
        day0,
        inventory: inv,
        facts: &PlatformFacts::builtin(),
        history: None,
        power_limits: None,
    })
}

/// Compares with the golden file, and checks the writing rules of advisor.md §12.7 on every item text of the
/// scenario: no classifier code, rule id, formula or planning marker.
fn golden(name: &str, a: &WorkloadAdvice) {
    assert_eq!(a.wording_problems(), Vec::<String>::new(), "{name}");
    // ADVICE-ACTION: no item asks for action and gives nothing to do.
    assert_eq!(a.without_step(), Vec::<String>::new(), "{name}");
    perfy_testkit::golden::assert_text(
        &dir().join(format!("golden/workload-advice-{name}.txt")),
        &a.render(),
    );
}

#[test]
fn a_week_of_this_machine_gives_free_fixes_first_and_queued_purchases() {
    let inv = inventory();
    let d0 = day0(&inv);
    let a = run(&this_machine_week(), Some(&inv), Some(&d0));
    let ids = |w: Workload| -> Vec<&str> {
        a.sections
            .iter()
            .find(|s| s.workload == w)
            .map(|s| s.items.iter().map(|i| i.rule.id()).collect())
            .unwrap_or_default()
    };
    assert_eq!(
        ids(Workload::Game),
        ["GAME.vsync", "GAME.vram", "GAME.disk", "GAME.display"],
        "the display rule holds, so no GPU-tier item"
    );
    assert_eq!(
        ids(Workload::Build),
        ["BUILD.cpu", "BUILD.link", "BUILD.defender", "BUILD.vmcap"]
    );
    assert_eq!(ids(Workload::Ai), ["AI.membw", "AI.vram"]);
    let cross: Vec<&str> = a.cross.iter().map(|i| i.rule.id()).collect();
    assert_eq!(
        cross,
        ["X.network", "X.nvme", "X.hdd", "X.cooling", "X.commit"],
        "245: commit pressure with a page file Windows manages and enlarges is information, ranked last; 247: the \
         9950X3D boosts to its temperature limit by design and its loss is not measured, so X.cooling is information"
    );
    golden("this-machine-week", &a);
}

#[test]
fn a_few_sessions_give_early_signals_only() {
    let mut t = this_machine_week();
    t.sessions.retain(|s| s.start >= ts(1, 0));
    t.days.retain(|d| d.day >= Date::of(ts(1, 0)));
    t.episodes.clear();
    let a = run(&t, Some(&inventory()), None);
    for s in &a.sections {
        assert!(!s.minimum_met || s.minimum.is_none(), "{:?}", s.workload);
        // DEC-203: advice items are early signals; information items (247: BUILD.cpu without a compiler step) stay
        // information; none has a purchase.
        assert!(
            s.items
                .iter()
                .all(|i| matches!(i.phase, Phase::EarlySignal | Phase::Ok)
                    && i.purchase.is_none()
                    && i.confidence == ConfidenceClass::Low),
            "{:?}",
            s.items
        );
    }
    golden("early-signals", &a);
}

/// AI.5: the week's AI days with the AI tags of ai-inference.md §4.5 and the stored placement of the AI
/// process (15.1 GB in VRAM and 6.3 GB in system memory while offloaded, 21.4 GB at its peak).
fn ai_week() -> WorkloadTelemetry {
    let mut t = this_machine_week();
    for d in t.days.iter_mut().filter(|d| d.workload == Workload::Ai) {
        d.tags = vec![
            (Tag::Offload, 600),
            (Tag::Generate, 700),
            (Tag::VramTaken, 240),
            (Tag::KvGrowth, 120),
            (Tag::CpuSplit, 90),
            (Tag::WrongGpu, 30),
        ];
    }
    t.ai_placement = Some(AiPlacement {
        peak_bytes: 21_400_000_000,
        // Two sessions at the same peak: the typical session is 21.4 GB.
        sessions: Peaks::of(&[(ts(1, 0), 21_400_000_000), (ts(2, 0), 21_400_000_000)]),
        offload: Some((15_100_000_000, 6_300_000_000)),
    });
    t
}

fn ai_items(a: &WorkloadAdvice) -> Vec<&TelemetryItem> {
    a.sections
        .iter()
        .find(|s| s.workload == Workload::Ai)
        .map(|s| s.items.iter().collect())
        .unwrap_or_default()
}

#[test]
fn ai_tags_give_free_fixes_without_purchases() {
    let inv = inventory();
    let a = run(&ai_week(), Some(&inv), Some(&day0(&inv)));
    let items = ai_items(&a);
    let ids: Vec<&str> = items.iter().map(|i| i.rule.id()).collect();
    assert_eq!(
        ids,
        ["AI.membw", "AI.vram", "AI.kvgrowth", "AI.cpusplit"],
        "items with a free fix ranked by score, then AI.cpusplit, information (247); wrong_gpu at 2.5 % of AI \
         seconds is below 5 %; 249: no AI.vramtaken, since the others held about 2 GB against 6.3 GB of the model in \
         system memory"
    );
    let split = items
        .iter()
        .find(|i| i.rule.id() == "AI.cpusplit")
        .expect("cpu_split");
    assert_eq!(
        (
            split.phase,
            split.actions.is_empty(),
            split.purchase.is_none()
        ),
        (Phase::Ok, true, true)
    );
    assert!(
        split
            .notes
            .iter()
            .any(|n| n.starts_with("Compare the runtime's tokens per second with fewer threads")),
        "{:?}",
        split.notes
    );
    assert!(
        !split.summary.contains("physical core"),
        "{}",
        split.summary
    );
    for i in items
        .iter()
        .filter(|i| ["AI.vramtaken", "AI.kvgrowth"].contains(&i.rule.id()))
    {
        assert!(
            i.purchase.is_none() && !i.actions.is_empty(),
            "{}",
            i.rule.id()
        );
    }
    let vram = items
        .iter()
        .find(|i| i.rule.id() == "AI.vram")
        .expect("AI.vram");
    assert!(
        vram.notes
            .iter()
            .any(|n| n.starts_with("Other programs held graphics memory")),
        "{:?}",
        vram.notes
    );
}

/// AI.5 with the AI.3 formula: the RX 9070 (640 GB/s) and DDR5 at 4800 MT/s (76.8 GB/s) give about 9 tokens/s
/// for 15.1 GB in VRAM and 6.3 GB in system memory, 30 all in VRAM and 11 with EXPO; the VRAM need is 1.15 × the
/// AI process's 21.4 GB peak, the 24 GB class.
#[test]
fn the_ai_placement_gives_the_ceiling_and_the_vram_size() {
    let inv = inventory();
    let a = run(&ai_week(), Some(&inv), Some(&day0(&inv)));
    let items = ai_items(&a);
    let membw = items
        .iter()
        .find(|i| i.rule.id() == "AI.membw")
        .expect("membw");
    assert_eq!(
        membw.ceiling.as_deref(),
        Some(
            "Estimated token-rate limits, with 14.1 GiB of the model in graphics memory and 5.9 GiB in system \
             memory at about 76.8 GB/s (4800 MT/s, two channels): about 9 tokens per second as the model is placed \
             now; about 30 with the whole model in graphics memory; about 11 with the memory profile. Perfy counts \
             the AI process's whole memory as the model, so the real limits are somewhat higher; their ratios still \
             show what each change gains. A mixture-of-experts model reads only part of its weights per token and \
             can run faster."
        )
    );
    // 249: the model's need (1.15 x 21.4 GB) against the installed VRAM, then EXPO.
    assert_eq!(membw.actions.len(), 2, "{:?}", membw.actions);
    assert!(
        membw.actions[0].starts_with(
            "Use a smaller quantisation or a shorter context so that the model fits in the 15.8 GiB of VRAM (it needs \
             more than about 22.9 GiB)"
        ),
        "{:?}",
        membw.actions
    );
    assert_eq!(
        membw.actions[1],
        "Then enable the memory profile (EXPO, see Memory profile), after the BIOS update."
    );
    let vram = items
        .iter()
        .find(|i| i.rule.id() == "AI.vram")
        .expect("vram");
    // T4-02, D-12: MEM_BW (layers on the processor) makes the GPU memory only part of the model: no card size.
    assert_eq!(vram.purchase, None);
    assert_eq!(
        vram.notes,
        [
            "No graphics card size is given: the AI process held 19.9 GiB of graphics memory in a typical session, \
             but part of the model ran on the processor, and Perfy does not measure that part.",
            // 249: the holders of the graphics memory, which do not make the model fit.
            "Other programs held graphics memory while part of the model was in system memory, but less than that \
             part, so closing them alone does not make the model fit: not attributed: no stored episode covers \
             these seconds."
        ],
        "{vram:?}"
    );
    assert!(vram.missing.is_empty(), "{vram:?}");
    // Without MEM_BW, the whole model on the graphics card (part of it in system memory through the GPU): the
    // size is the model's, the 24 GB class.
    let a = run(&offload_week(), Some(&inv), Some(&day0(&inv)));
    let vram = ai_items(&a)
        .into_iter()
        .find(|i| i.rule.id() == "AI.vram")
        .expect("vram");
    let purchase = vram.purchase.as_ref().expect("purchase");
    assert!(
        purchase.text.starts_with(
            "a GPU of the 24 GB VRAM class: the model needs about 22.9 GiB, its typical session peak of 19.9 GiB \
             plus 15 %; now "
        ),
        "{}",
        purchase.text
    );
}

/// [`ai_week`] without MEM_BW: the whole model on the graphics card, part of it in system memory through the GPU
/// (`offload`, 6.3 GB non-local), so no layer ran on the processor (D-12).
fn offload_week() -> WorkloadTelemetry {
    let mut t = ai_week();
    for d in t.days.iter_mut().filter(|d| d.workload == Workload::Ai) {
        d.on.retain(|(r, _)| r.kind != ResourceKind::MemBw);
        d.dominant.retain(|(r, _)| r.kind != ResourceKind::MemBw);
    }
    t
}

#[test]
fn a_model_on_the_integrated_gpu_is_advised_to_select_the_discrete_gpu() {
    let mut t = ai_week();
    for d in t.days.iter_mut().filter(|d| d.workload == Workload::Ai) {
        d.tags = vec![(Tag::WrongGpu, 900)];
    }
    let inv = inventory();
    let a = run(&t, Some(&inv), Some(&day0(&inv)));
    let item = ai_items(&a)
        .into_iter()
        .find(|i| i.rule.id() == "AI.wronggpu")
        .expect("wrong_gpu");
    assert_eq!(
        item.actions,
        [
            "Select the discrete GPU in the runtime's GPU or device setting (llama-server: --device, with \
          --list-devices to show the names), then reload the model."
        ]
    );
    assert!(item.purchase.is_none());
}

#[test]
fn no_data_gives_no_items() {
    let a = run(&WorkloadTelemetry::empty(ts(7, 0), ts(0, 0)), None, None);
    assert!(a.sections.is_empty() && a.cross.is_empty());
    golden("empty", &a);
}

/// #80: four GAME evenings of 4 h and three VR sessions of 1 h on the reference desktop's RX 9070 at its board power
/// limit (a live-audit game held 91 of 96 s at 0.97 × the limit, LE-02): GAME GPU-bound 70 % of the time, the
/// GPU `power` tag on 34 % and the hotspot limit on 1 %; VR GPU-bound 60 %, `power` on 40 %.
fn gpu_power_week() -> WorkloadTelemetry {
    let mut days = Vec::new();
    let mut sessions = Vec::new();
    for n in 0..4 {
        let mut g = day(Workload::Game, n, 4 * 3600);
        g.dominant = vec![(gpu(), 10_080)];
        g.tags = vec![(Tag::Power, 4_896), (Tag::Thermal, 144)];
        days.push(g.build());
        // Item 408 (BC-3155): the session's own GPU-bound seconds, as the day's.
        let mut s = session(Workload::Game, n, 4 * 3600, &[("Game.exe", 0.9)]);
        s.limiters = vec![(gpu(), 10_080)];
        sessions.push(s);
    }
    for n in 0..3 {
        let mut v = day(Workload::Vr, n, 3600);
        v.dominant = vec![(gpu(), 2_160)];
        v.tags = vec![(Tag::Power, 1_440)];
        days.push(v.build());
        sessions.push(session(Workload::Vr, n, 3600, &[("vrserver.exe", 0.6)]));
    }
    WorkloadTelemetry {
        days,
        sessions,
        ..WorkloadTelemetry::empty(ts(7, 0), ts(0, 0))
    }
}

/// #80 GPU-ADVICE: the card at its board power limit in GPU-bound gaming and VR time gives an information item in
/// each: no step, not counted in "To act on", the AMD Software setting named without a value; the GPU-bound items
/// with their steps come first.
#[test]
fn a_card_at_its_power_limit_gets_an_information_item_in_game_and_vr() {
    let inv = inventory();
    let d0 = day0(&inv);
    let a = run(&gpu_power_week(), Some(&inv), Some(&d0));
    for id in ["GAME.gpupower", "VR.gpupower"] {
        let i = item(&a, id).expect(id);
        assert_eq!(i.phase, Phase::Ok, "{id}");
        assert!(i.actions.is_empty() && i.purchase.is_none(), "{id}");
        assert!(
            i.notes.iter().any(|n| n.contains("AMD Software")),
            "{id}: {:?}",
            i.notes
        );
    }
    let game = a
        .sections
        .iter()
        .find(|s| s.workload == Workload::Game)
        .expect("GAME");
    assert_eq!(
        game.items.last().map(|i| i.rule.id()),
        Some("GAME.gpupower")
    );
    golden("gpu-power", &a);
}

/// The GPU-power week with the GPU resource of every day and session renamed `device` (the card the rollups name).
fn gpu_power_week_on(device: &str) -> WorkloadTelemetry {
    let mut t = gpu_power_week();
    let card = r(ResourceKind::Gpu, device);
    for d in &mut t.days {
        for (res, _) in d.dominant.iter_mut().chain(d.on.iter_mut()) {
            if res.kind == ResourceKind::Gpu {
                *res = card.clone();
            }
        }
    }
    for s in &mut t.sessions {
        for (res, _) in &mut s.limiters {
            if res.kind == ResourceKind::Gpu {
                *res = card.clone();
            }
        }
    }
    t
}

/// PG-10: GAME.gpu's upscaling step names the upscaler of the card's vendor, with FSR, which runs on any card, and a
/// generic step for another vendor; BC-3150: the card is the one that limited the game (the rollups' GPU), and the
/// primary GPU of the inventory only when the rollups name no card. The texts pass the writing rules.
#[test]
fn the_upscaling_step_follows_the_gpu_vendor() {
    // 247 (DEC-204): below the display's refresh, so that GAME.gpu gives its steps (at the refresh it is information).
    let slow = |mut t: WorkloadTelemetry| {
        for s in t
            .sessions
            .iter_mut()
            .filter(|s| s.workload == Workload::Game)
        {
            s.fps_p50 = Some(40.0);
        }
        t
    };
    let step = |device: Option<&str>| {
        let t = slow(gpu_power_week_on(device.unwrap_or("1002:7550")));
        let inv = device.map(|d| cpu_inventory("this-machine", &[("gpu.1.device", d)]));
        let a = run(&t, inv.as_ref(), None);
        assert_eq!(a.wording_problems(), Vec::<String>::new(), "{device:?}");
        item(&a, "GAME.gpu").and_then(|i| i.actions.first().cloned())
    };
    // BC-3150: an NVIDIA card is the primary GPU (gpu.1, discrete) and an AMD card (gpu.2) ran the game: FSR, not DLSS.
    // Before the fix, the primary GPU's vendor named DLSS.
    let two = cpu_inventory(
        "this-machine",
        &[
            ("gpu.1.device", "10DE:2684"),
            ("gpu.1.vram", "24564 MiB"),
            ("gpu.2.device", "1002:7550"),
            ("gpu.2.kind", "discrete"),
            ("gpu.2.vram", "16188.5 MiB"),
            ("gpu.count", "3"),
        ],
    );
    let a = run(&slow(gpu_power_week_on("1002:7550")), Some(&two), None);
    assert_eq!(
        item(&a, "GAME.gpu")
            .and_then(|i| i.actions.first().cloned())
            .as_deref(),
        Some("Enable FSR (upscaling) in the games that support it.")
    );
    let a = run(&slow(gpu_power_week_on("10DE:2684")), Some(&two), None);
    assert_eq!(
        item(&a, "GAME.gpu")
            .and_then(|i| i.actions.first().cloned())
            .as_deref(),
        Some("Enable DLSS or FSR (upscaling) in the games that support them.")
    );
    assert_eq!(
        step(Some("1002:7550")).as_deref(),
        Some("Enable FSR (upscaling) in the games that support it.")
    );
    assert_eq!(
        step(Some("10DE:2684")).as_deref(),
        Some("Enable DLSS or FSR (upscaling) in the games that support them.")
    );
    assert_eq!(
        step(Some("8086:E20B")).as_deref(),
        Some("Enable XeSS or FSR (upscaling) in the games that support them.")
    );
    for unknown in [Some("5143:0001"), Some("not a device")] {
        assert_eq!(
            step(unknown).as_deref(),
            Some("Enable upscaling (FSR, DLSS or XeSS) in the games that support it."),
            "{unknown:?}"
        );
    }
    // Without an inventory, the card the rollups name still tells its vendor.
    assert_eq!(
        step(None).as_deref(),
        Some("Enable FSR (upscaling) in the games that support it.")
    );
    // A GPU without a name in the rollups names no card: the primary GPU's vendor, else the generic step.
    let unnamed = slow(gpu_power_week_on(""));
    let primary = |inv: Option<&Snapshot>| {
        item(&run(&unnamed, inv, None), "GAME.gpu").and_then(|i| i.actions.first().cloned())
    };
    assert_eq!(
        primary(Some(&two)).as_deref(),
        Some("Enable DLSS or FSR (upscaling) in the games that support them.")
    );
    assert_eq!(
        primary(None).as_deref(),
        Some("Enable upscaling (FSR, DLSS or XeSS) in the games that support it.")
    );
}

fn shuffle<T>(rng: &mut Rng, v: &mut [T]) {
    for i in (1..v.len()).rev() {
        let j = rng.below(i as u64 + 1) as usize;
        v.swap(i, j);
    }
}

#[test]
fn the_order_of_the_inputs_does_not_change_the_advice() {
    let inv = inventory();
    let d0 = day0(&inv);
    let reference = run(&this_machine_week(), Some(&inv), Some(&d0)).render();
    perfy_testkit::check("workload-advice-shuffle", 64, |rng, _| {
        let mut t = this_machine_week();
        shuffle(rng, &mut t.days);
        shuffle(rng, &mut t.sessions);
        shuffle(rng, &mut t.episodes);
        for d in &mut t.days {
            shuffle(rng, &mut d.dominant);
            shuffle(rng, &mut d.on);
            shuffle(rng, &mut d.tags);
        }
        let text = run(&t, Some(&inv), Some(&d0)).render();
        (text == reference)
            .then_some(())
            .ok_or_else(|| "the rendered advice changed".to_owned())
    });
}

const KINDS: [ResourceKind; 9] = [
    ResourceKind::CpuAll,
    ResourceKind::Cpu1T,
    ResourceKind::Mem,
    ResourceKind::Commit,
    ResourceKind::MemBw,
    ResourceKind::Gpu,
    ResourceKind::Vram,
    ResourceKind::Disk,
    ResourceKind::Net,
];

fn random_telemetry(rng: &mut Rng) -> WorkloadTelemetry {
    let mut days = Vec::new();
    let mut sessions = Vec::new();
    let pick = |rng: &mut Rng| -> ResourceRef {
        let k = KINDS[rng.below(KINDS.len() as u64) as usize];
        if k == ResourceKind::Disk {
            if rng.chance(0.5) { hdd() } else { nvme() }
        } else {
            r(k, "x")
        }
    };
    // Item 402 (TC-A2): half the cases spend 3 to 7 days in a row on one workload with rules, the memory, the VRAM or
    // the GPU limiting half of each day, so that the evidence minimum and the recurrence are met and the RAM, VRAM
    // and GPU purchases are sized.
    // The workloads with rules are those with an evidence minimum, and the others are drawn from the whole list
    // (BC-3428: a count of 7 left out the last workload once RENDER made eight).
    let ruled: Vec<Workload> = Workload::all()
        .iter()
        .copied()
        .filter(|w| Minimum::of(*w).is_some())
        .collect();
    let focus = rng.chance(0.5).then(|| {
        let k = [ResourceKind::Mem, ResourceKind::Vram, ResourceKind::Gpu][rng.below(3) as usize];
        (ruled[rng.below(ruled.len() as u64) as usize], r(k, "x"))
    });
    let count = if focus.is_some() {
        3 + rng.below(5)
    } else {
        rng.below(12)
    };
    for n in 0..count {
        let w = focus.as_ref().map_or_else(
            || Workload::all()[rng.below(Workload::all().len() as u64) as usize],
            |f| f.0,
        );
        let seconds = rng.below(4 * 3600) + 1;
        let at = if focus.is_some() {
            n as i64
        } else {
            rng.range_i64(0, 7)
        };
        let mut d = day(w, at, seconds);
        d.capped = rng.below(seconds / 2 + 1);
        for _ in 0..rng.below(4) {
            d.dominant.push((pick(rng), rng.below(seconds / 4 + 1)));
            d.on.push((pick(rng), rng.below(seconds + 1)));
        }
        if let Some((_, limiter)) = &focus {
            d.dominant.push((limiter.clone(), seconds / 2));
            d.on.push((limiter.clone(), seconds / 2));
        }
        for _ in 0..rng.below(4) {
            let tag = Tag::all()[rng.below(Tag::all().len() as u64) as usize];
            d.tags.push((tag, rng.below(seconds + 1)));
        }
        // D-17: counted or not (a rollup stored before the overlaps).
        d.overlaps = rng.chance(0.5).then(|| Overlaps {
            air_link_net: rng.below(seconds + 1),
            ecore_cpu: rng.below(seconds + 1),
        });
        days.push(d.build());
        if rng.chance(0.7) {
            let mut s = session(
                w,
                rng.range_i64(0, 7),
                rng.below(7200) as u32 + 60,
                &[("MsMpEng.exe", rng.unit_f64())],
            );
            // D-15: measured or not (a session stored before it), absurd rates included.
            if rng.chance(0.5) {
                let p50 = match rng.below(5) {
                    0 => None,
                    1 => Some(f64::NAN),
                    2 => Some(-1.0),
                    3 => Some(1e12),
                    _ => Some(rng.unit_f64() * 300.0),
                };
                s.fps_capped = rng.chance(0.7).then(|| CappedFps {
                    seconds: rng.below(7200) as u32,
                    p50,
                });
            }
            sessions.push(s);
        }
    }
    let mut episodes = Vec::new();
    for _ in 0..rng.below(6) {
        let tag = Tag::all()[rng.below(Tag::all().len() as u64) as usize];
        episodes.push(episode(pick(rng), rng.range_i64(0, 7), &[tag]));
    }
    // Item 402 (TC-A2): daily or session peaks up to `max` bytes, which size the RAM, VRAM and GPU purchases.
    let peaks = |rng: &mut Rng, max: u64| {
        let v: Vec<_> = (0..rng.below(5))
            .map(|n| (ts(n as i64, 0), rng.below(max)))
            .collect();
        Peaks::of(&v)
    };
    let memory_need = peaks(rng, 256_000_000_000);
    let game_vram = (0..rng.below(3))
        .filter_map(|k| {
            let image = format!("game{k}.exe");
            peaks(rng, 40_000_000_000).map(|peaks| GameVram { image, peaks })
        })
        .collect();
    let ai_placement = rng.chance(0.5).then(|| AiPlacement {
        peak_bytes: rng.below(96_000_000_000),
        sessions: peaks(rng, 96_000_000_000),
        offload: rng
            .chance(0.5)
            .then(|| (rng.below(24_000_000_000), rng.below(64_000_000_000))),
    });
    let game_starts: Vec<Timestamp> = sessions
        .iter()
        .filter(|s| s.workload == Workload::Game)
        .map(|s| s.start)
        .collect();
    WorkloadTelemetry {
        from: ts(7, 0),
        to: ts(0, 0),
        days,
        sessions,
        episodes,
        headroom: if rng.chance(0.5) {
            vec![(Workload::Game, rng.unit_f64())]
        } else {
            Vec::new()
        },
        headroom_days: Vec::new(),
        ai_vram_peak_bytes: rng.chance(0.5).then(|| rng.below(64_000_000_000)),
        ai_vram_sessions: None,
        ai_placement,
        versions: vec![1],
        cross_days: Vec::new(),
        stress_tools: Vec::new(),
        memory_need,
        memory_need_days_left_out: Vec::new(),
        memory_need_minutes_unread: 0,
        game_vram,
        game_vram_holders: None,
        // COOLING-REF: any clocks, absurd ones included, give valid texts.
        cooling: rng.chance(0.5).then(|| {
            let mut clock = || match rng.below(4) {
                0 => f64::NAN,
                1 => -1.0,
                2 => 1e12,
                _ => rng.unit_f64() * 6000.0,
            };
            let (clock_mhz, reference_mhz, temp) = (clock(), clock(), clock());
            CoolingClocks {
                seconds: rng.below(100_000),
                clock_mhz,
                reference_mhz,
                temp_c: rng.chance(0.5).then_some(temp),
                learned: rng.chance(0.5).then_some(
                    perfy_analyze::advice::workload_rules::LearnedClock {
                        mhz: clock_mhz * 1.1,
                        starts: 5,
                        days: 30,
                    },
                ),
            }
        }),
        gpu_power_limit_read: rng.chance(0.5).then(|| rng.chance(0.5)),
        nvme_temp_peaks: Vec::new(),
        nvme_throttle: Vec::new(),
        game_seconds: random_game_seconds(rng, &game_starts),
        // Item 411 (G-04): read, not read or not checked.
        cpu_temperature_read: [Some(true), Some(false), None][rng.below(3) as usize],
    }
}

/// Item 408: a running refresh rate a store could hold, absurd ones included.
fn random_rate(rng: &mut Rng) -> Option<f64> {
    match rng.below(10) {
        0 => None,
        1 => Some(0.0),
        2 => Some(f64::NAN),
        3 => Some(f64::INFINITY),
        4 => Some(-60.0),
        5 => Some(1e9),
        6 => Some(60.0),
        7 => Some(143.98),
        8 => Some(240.0),
        _ => Some(144.0),
    }
}

/// Item 408 (G-08): seconds on mains power and on battery, or none read.
fn random_split(rng: &mut Rng) -> Option<PowerSplit> {
    rng.chance(0.5).then(|| PowerSplit {
        mains: rng.below(20_000),
        battery: rng.below(20_000),
    })
}

/// Item 408: the collector's readings of the GAME seconds for some of the GAME sessions, with absurd rates and
/// headrooms (NaN, negative, above 1).
fn random_game_seconds(rng: &mut Rng, game_starts: &[Timestamp]) -> GameSeconds {
    let mut readings = Vec::new();
    for start in game_starts {
        if rng.chance(0.7) {
            readings.push(SessionReadings {
                start: *start,
                refresh_hz: random_rate(rng),
                power: random_split(rng),
                // Items 466 and 483: the monitor that showed the game, also one no inventory lists, an empty or
                // control-character identity, and an unidentified display.
                display: match rng.below(6) {
                    0 => None,
                    1 => Some(ShownOn::Unidentified),
                    2 => Some(ShownOn::Monitor(String::new())),
                    3 => Some(ShownOn::Monitor("\u{0}ABC 1234\n".to_owned())),
                    // The fixture's monitor, and one it does not list.
                    n => Some(ShownOn::Monitor(
                        if n % 2 == 0 { "ABC 1234" } else { "XYZ 0001" }.to_owned(),
                    )),
                },
            });
        }
    }
    let mut game_headroom = Vec::new();
    for n in 0..rng.below(3) {
        let median = match rng.below(5) {
            0 => f64::NAN,
            1 => -0.5,
            2 => 7.0,
            _ => rng.unit_f64(),
        };
        game_headroom.push(GameHeadroom {
            game: rng.chance(0.5).then(|| format!("game{n}.exe")),
            median,
            seconds: rng.below(10_000),
        });
    }
    GameSeconds {
        sessions: readings,
        capped_power: random_split(rng),
        ecore_power: random_split(rng),
        gpu_limit_power: random_split(rng),
        game_headroom,
    }
}

/// Whether a text shows a number that is not one: `NaN`, `inf` or `infinity` as a word.
fn shows_a_non_number(text: &str) -> bool {
    text.split(|c: char| !c.is_ascii_alphanumeric()).any(|w| {
        ["nan", "inf", "infinity"]
            .iter()
            .any(|x| w.eq_ignore_ascii_case(x))
    })
}

/// REL-F04 (BC-3148): whether a ceiling that gives a figure (a share or a ratio of the gain, or a token rate) says what
/// kind of figure it is: an upper bound, an estimate, or a value measured on this PC. The window's label above it is
/// neutral since then.
fn names_its_kind(ceiling: &str) -> bool {
    let figure =
        ceiling.contains(" %") || ceiling.contains(" ×") || ceiling.contains("tokens per second");
    let lower = ceiling.to_lowercase();
    !figure
        || ["upper bound", "estimate", "measured on this pc"]
            .iter()
            .any(|k| lower.contains(k))
}

/// Whether a text gives a share "N % of" above 100.
fn share_above_100(text: &str) -> bool {
    text.match_indices(" % of").any(|(at, _)| {
        text.get(..at)
            .and_then(|head| {
                head.rsplit(|c: char| !(c.is_ascii_digit() || c == '.'))
                    .next()
            })
            .and_then(|n| n.parse::<f64>().ok())
            .is_some_and(|n| n > 100.0)
    })
}

#[test]
fn advice_never_buys_early_ranks_free_fixes_first_and_cites_evidence() {
    let inv = inventory();
    let d0 = day0(&inv);
    // Item 408 (G-08): half the cases on a laptop (the lid fact), whose GAME steps read the power source.
    let laptop = with_items(&inv, &[("system.lid", "yes")]);
    let d0_laptop = day0(&laptop);
    perfy_testkit::check("workload-advice-invariants", 512, |rng, _| {
        let t = random_telemetry(rng);
        let (inv, d0) = if rng.chance(0.5) {
            (&laptop, &d0_laptop)
        } else {
            (&inv, &d0)
        };
        let a = run(&t, Some(inv), Some(d0));
        // #80: the texts of every item, the GPU power-limit items included, follow the writing rules.
        let problems = a.wording_problems();
        if !problems.is_empty() {
            return Err(format!("wording: {problems:?}"));
        }
        let all = a
            .sections
            .iter()
            .flat_map(|s| s.items.iter())
            .chain(a.cross.iter());
        for i in all {
            if i.evidence.is_empty() {
                return Err(format!("{} has no evidence", i.rule.id()));
            }
            if i.phase == Phase::EarlySignal
                && (i.purchase.is_some() || i.confidence != ConfidenceClass::Low)
            {
                return Err(format!(
                    "{} early signal with a purchase or confidence",
                    i.rule.id()
                ));
            }
            if i.rule.id() == "X.commit" && i.purchase.is_some() {
                return Err("commit-only pressure led to a purchase".to_owned());
            }
            let capped = i.workload == Some(Workload::Vr) || i.rule.id() == "AI.membw";
            if capped && i.confidence == ConfidenceClass::High {
                return Err(format!("{} above Medium", i.rule.id()));
            }
            if !(i.score.is_finite() && i.score >= 0.0) {
                return Err(format!("{} score {}", i.rule.id(), i.score));
            }
            // Item 402 (TC-A2): no advised item left without a step (the fallback shows it as information), no
            // purchase from an item that concludes nothing to do or nothing at all, and every text with real numbers
            // and shares of at most 100 %.
            if i.notes.iter().any(|n| n == NO_STEP_NOTE) {
                return Err(format!("{} advised without a step", i.rule.id()));
            }
            if matches!(i.phase, Phase::Ok | Phase::InsufficientEvidence) && i.purchase.is_some() {
                return Err(format!("{} buys while {}", i.rule.id(), i.phase.text()));
            }
            let mut texts = i.user_texts().into_iter();
            if let Some(t) = texts.find(|t| shows_a_non_number(t) || share_above_100(t)) {
                return Err(format!("{}: {t}", i.rule.id()));
            }
            // REL-F04 (BC-3148): every ceiling with a figure says what kind of figure it is.
            if let Some(c) = i.ceiling.as_deref().filter(|c| !names_its_kind(c)) {
                return Err(format!("{} ceiling without its kind: {c}", i.rule.id()));
            }
        }
        for s in &a.sections {
            let costs: Vec<u8> = s.items.iter().map(|i| i.cost_rank()).collect();
            if costs.windows(2).any(|w| w[0] > w[1]) {
                return Err(format!("{:?}: purchases before free fixes", s.workload));
            }
            if s.minimum.is_none() && !s.items.is_empty() {
                return Err(format!("{:?} has items without rules", s.workload));
            }
        }
        Ok(())
    });
}

// --- CPU families (cpu-support.md §7.3, §8.3) -------------------------------------------------------------

/// An inventory fixture of `tests/fixtures/advice/`, with `extra` items replacing or adding keys.
fn cpu_inventory(name: &str, extra: &[(&str, &str)]) -> Snapshot {
    let path = dir().join(format!("fixtures/advice/{name}.txt"));
    let text = std::fs::read_to_string(path).expect("fixture");
    let mut items: Vec<Item> = text
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .map(|l| {
            let (k, v) = l.split_once(" = ").expect("key = value");
            Item::new(k, v).expect("valid item")
        })
        .collect();
    for (k, v) in extra {
        items.retain(|i| i.key != *k);
        if !v.is_empty() {
            items.push(Item::new(k, v).expect("valid item"));
        }
    }
    Snapshot::new(ts(0, 0), items).expect("snapshot")
}

/// Four GAME evenings of 4 h on a hybrid processor: GPU-bound 30 %, the main thread 25 %, and the game's threads on
/// the E-cores `ecore_seconds` a day (inferred by the classifier from the load of each core group), three quarters of
/// them while the main thread limited the frames (D-17).
fn hybrid_game_week(ecore_seconds: u64) -> WorkloadTelemetry {
    let mut days = Vec::new();
    let mut sessions = Vec::new();
    for n in 0..4 {
        let mut g = day(Workload::Game, n, 4 * 3600);
        g.dominant = vec![(gpu(), 4320), (r(ResourceKind::Cpu1T, ""), 3600)];
        g.tags = vec![(Tag::EcoreMisplaced, ecore_seconds)];
        g.overlaps = Some(Overlaps {
            air_link_net: 0,
            ecore_cpu: ecore_seconds * 3 / 4,
        });
        days.push(g.build());
        sessions.push(session(Workload::Game, n, 4 * 3600, &[("Game.exe", 0.9)]));
    }
    WorkloadTelemetry {
        days,
        sessions,
        ..WorkloadTelemetry::empty(ts(7, 0), ts(0, 0))
    }
}

fn item<'a>(a: &'a WorkloadAdvice, id: &str) -> Option<&'a TelemetryItem> {
    a.sections
        .iter()
        .flat_map(|s| s.items.iter())
        .chain(a.cross.iter())
        .find(|i| i.rule.id() == id)
}

/// CS-C4: GAME.ecores on the i9-13900K fixture (Game Mode off): the foreground step, Game Mode, the Game Bar check,
/// an inferred certainty; GAME.cpu1t points to it first (CS-C5 adds the pointer).
#[test]
fn a_game_on_the_e_cores_gets_the_placement_steps() {
    let inv = cpu_inventory("cpu-i9-13900k", &[]);
    let d0 = day0(&inv);
    let a = run(&hybrid_game_week(2600), Some(&inv), Some(&d0));
    let e = item(&a, "GAME.ecores").expect("GAME.ecores");
    assert_eq!(e.phase, Phase::Advised);
    assert_eq!(
        e.confidence,
        ConfidenceClass::Medium,
        "inferred: at most Medium"
    );
    assert!(
        e.summary
            .starts_with("In 18 % of 16 h of gaming over 4 days,"),
        "{}",
        e.summary
    );
    // 249 (AR-09): no "keep the game in the foreground" step: the tag counts the foreground seconds already.
    assert_eq!(e.actions.len(), 2, "{:?}", e.actions);
    assert!(e.actions[0].starts_with("Turn Game Mode on"));
    assert!(e.actions[1].starts_with("Check in Xbox Game Bar"));
    assert!(e.purchase.is_none());
}

#[test]
fn game_mode_on_and_the_balanced_plan_leave_only_the_game_bar_step() {
    let inv = cpu_inventory("cpu-i9-13900k", &[("game_mode", "on")]);
    let a = run(&hybrid_game_week(2600), Some(&inv), None);
    let e = item(&a, "GAME.ecores").expect("GAME.ecores");
    assert_eq!(e.actions.len(), 1, "{:?}", e.actions);
    let saver = cpu_inventory(
        "cpu-i9-13900k",
        &[
            ("game_mode", "on"),
            ("power.plan", "Power saver"),
            ("power.plan_guid", ""),
        ],
    );
    let a = run(&hybrid_game_week(2600), Some(&saver), None);
    let e = item(&a, "GAME.ecores").expect("GAME.ecores");
    // 384: one step per setting found, each with its own place; the Power saver plan alone named the power mode too,
    // with the power mode's place for both.
    assert_eq!(
        e.actions.last().map(String::as_str),
        Some("Select the Balanced power plan in Control Panel, Power Options."),
        "{:?}",
        e.actions
    );
    assert!(
        e.actions.iter().all(|s| !s.contains("power mode")),
        "{:?}",
        e.actions
    );
    let efficiency = cpu_inventory(
        "cpu-i9-13900k",
        &[("game_mode", "on"), ("power.mode", "best_power_efficiency")],
    );
    let a = run(&hybrid_game_week(2600), Some(&efficiency), None);
    let e = item(&a, "GAME.ecores").expect("GAME.ecores");
    assert_eq!(
        e.actions.last().map(String::as_str),
        Some(
            "Choose a power mode other than Best power efficiency in Settings, System, Power & battery."
        ),
        "{:?}",
        e.actions
    );
    assert!(
        e.actions.iter().all(|s| !s.contains("power plan")),
        "{:?}",
        e.actions
    );
}

#[test]
fn a_game_on_the_e_cores_below_five_percent_or_without_the_tag_gives_no_item() {
    let inv = cpu_inventory("cpu-i9-13900k", &[]);
    for seconds in [0, 500] {
        let a = run(&hybrid_game_week(seconds), Some(&inv), None);
        assert!(item(&a, "GAME.ecores").is_none(), "{seconds} s a day");
    }
    let amd = cpu_inventory("cpu-ryzen-9-7950x", &[]);
    let a = run(&hybrid_game_week(0), Some(&amd), None);
    assert!(item(&a, "GAME.ecores").is_none());
}

#[test]
fn a_game_on_the_e_cores_in_two_sessions_is_an_early_signal() {
    let mut t = hybrid_game_week(2600);
    t.days.truncate(2);
    t.sessions.truncate(2);
    let inv = cpu_inventory("cpu-i9-13900k", &[]);
    let a = run(&t, Some(&inv), None);
    let e = item(&a, "GAME.ecores").expect("GAME.ecores");
    assert_eq!(
        (e.phase, e.confidence),
        (Phase::EarlySignal, ConfidenceClass::Low)
    );
    assert_eq!(a.wording_problems(), Vec::<String>::new());
}

/// N3C-F03 (BC-1400): the week's builds at the thermal limit with lost clock speed, but with PPT held in the same
/// seconds, from rollups the collector's scan did not read: the power limit set the clock, so no X.cooling.
#[test]
fn a_thermal_limit_at_a_measured_power_limit_is_not_a_cooling_item() {
    let mut t = this_machine_week();
    for d in t.days.iter_mut().filter(|d| d.workload == Workload::Build) {
        let thermal = d
            .tags
            .iter()
            .find(|(tag, _)| *tag == Tag::ThermalLimit)
            .map_or(0, |(_, n)| *n);
        d.tags.push((Tag::PptLimit, thermal));
    }
    let inv = inventory();
    let a = run(&t, Some(&inv), Some(&day0(&inv)));
    let cross: Vec<&str> = a.cross.iter().map(|i| i.rule.id()).collect();
    assert!(!cross.contains(&"X.cooling"), "{cross:?}");
}

/// Six BUILD days of 30 min with all cores busy 21 min: the power-limit seconds on the last three days, the thermal
/// seconds (which also lost clock speed) on the first three, so that the two never share a day (N3C-F03 leaves a
/// day's power-limit seconds out of its cooling count), and PROCHOT on the first `prochot_days`.
fn build_days(
    power: (Tag, u64),
    thermal: u64,
    prochot_days: i64,
    prochot: u64,
) -> Vec<DayAggregate> {
    (0..6)
        .map(|n| {
            let mut b = day(Workload::Build, n, 1800);
            b.dominant = vec![(r(ResourceKind::CpuAll, ""), 1260)];
            b.on = vec![(r(ResourceKind::CpuAll, ""), 1300)];
            b.tags = vec![
                (power.0, if n >= 3 { power.1 } else { 0 }),
                (Tag::ThermalLimit, if n < 3 { thermal } else { 0 }),
                (Tag::ClockDeficit, if n < 3 { thermal } else { 0 }),
                (Tag::Prochot, if n < prochot_days { prochot } else { 0 }),
            ];
            b.build()
        })
        .collect()
}

fn build_sessions() -> Vec<SessionSummary> {
    (0..6)
        .flat_map(|n| (0..2).map(move |_| session(Workload::Build, n, 900, &[("cl.exe", 0.8)])))
        .collect()
}

/// CS-C5 on the i9-13900K: a week of games on the E-cores and main-thread bound, builds at PL1 with the thermal
/// limit and PROCHOT from the board on two days.
fn intel_week() -> WorkloadTelemetry {
    let mut t = hybrid_game_week(2600);
    t.days.extend(build_days((Tag::Pl1Limit, 700), 700, 2, 40));
    t.sessions.extend(build_sessions());
    t
}

#[test]
fn an_intel_week_gives_the_power_limit_board_and_family_texts() {
    let inv = cpu_inventory("cpu-i9-13900k", &[]);
    let a = run(&intel_week(), Some(&inv), Some(&day0(&inv)));
    let power = item(&a, "X.power").expect("X.power");
    assert!(
        power.summary.contains("long-term limit (PL1)"),
        "{}",
        power.summary
    );
    // ADVICE-ACTION: information only, so shown as information and not as advice.
    assert_eq!(power.phase, Phase::Ok);
    assert!(
        power.actions.is_empty() && power.purchase.is_none(),
        "information only"
    );
    let vrm = item(&a, "X.vrm").expect("X.vrm");
    assert!(
        vrm.summary
            .starts_with("On 2 days, for up to 1 min in all while the processor was busy,"),
        "{}",
        vrm.summary
    );
    let cooling = item(&a, "X.cooling").expect("X.cooling");
    assert!(
        cooling
            .notes
            .iter()
            .any(|n| n.contains("TjMax 100 °C") && n.contains("Thermal Velocity Boost")),
        "{:?}",
        cooling.notes
    );
    let cpu1t = item(&a, "GAME.cpu1t").expect("GAME.cpu1t");
    assert!(
        cpu1t.actions[0].starts_with("See Game threads ran on the E-cores"),
        "{:?}",
        cpu1t.actions
    );
    // N3A-F04 (BC-1620): the i9-13900K has the most cores of the LGA1700 processors; N3V-F03: of those Perfy's table
    // lists.
    let build = item(&a, "BUILD.cpu").expect("BUILD.cpu");
    assert_eq!(build.purchase, None);
    assert!(
        build.notes.iter().any(|n| n.starts_with(
            "Perfy's table of processors lists none with more cores than the Core i9-13900K for its socket (LGA1700)"
        )),
        "{:?}",
        build.notes
    );
    golden("intel-hybrid-week", &a);
}

/// 221c (cpu-support.md §1.2): the same week on a laptop processor (the i9-13900K fixture with a Core i5-1235U's
/// name) names the PC maker's limits and the laptop's own cooling and power supply: no BIOS limit or Intel figure in
/// X.power, no cooler purchase or cooler mounting in X.cooling, no socket heatsinks in X.vrm, no CPU purchase in
/// BUILD.cpu.
#[test]
fn a_laptop_week_names_the_pc_makers_limits_and_the_laptops_cooling() {
    let inv = cpu_inventory(
        "cpu-i9-13900k",
        &[
            ("cpu.name", "12th Gen Intel(R) Core(TM) i5-1235U"),
            ("cpu.model", "0x9A"),
        ],
    );
    // 247 (DEC-204): the clocks at the limit read, 20 % below the first seconds: cooling advice, not information.
    let mut t = intel_week();
    t.cooling = Some(CoolingClocks {
        seconds: 3600,
        clock_mhz: 3600.0,
        reference_mhz: 4500.0,
        temp_c: Some(100.0),
        learned: None,
    });
    let a = run(&t, Some(&inv), Some(&day0(&inv)));
    assert_eq!(a.wording_problems(), Vec::<String>::new());
    let power = item(&a, "X.power").expect("X.power");
    assert_eq!(
        power.ceiling.as_deref(),
        Some(
            "The PC maker sets the power limits of the Core i5-1235U: a higher performance mode in the maker's app \
             or in Windows (Settings, System, Power & battery, Power mode) may raise them, with more heat, fan noise \
             and power."
        )
    );
    assert!(
        power
            .notes
            .iter()
            .any(|n| n.starts_with("PL1 and PL2 of the Core i5-1235U are set by the PC maker")),
        "{:?}",
        power.notes
    );
    assert!(
        power.notes.iter().all(|n| !n.contains("BIOS settings")),
        "{:?}",
        power.notes
    );
    let cooling = item(&a, "X.cooling").expect("X.cooling");
    assert_eq!(cooling.purchase, None);
    let actions = cooling.actions.join(" ");
    assert!(
        actions.contains("air vents")
            && !actions.contains("cooler mounting")
            && !actions.contains("case airflow"),
        "{actions}"
    );
    let vrm = item(&a, "X.vrm").expect("X.vrm");
    assert!(vrm.summary.contains("on a laptop"), "{}", vrm.summary);
    assert!(
        vrm.actions.iter().any(|t| t.contains("power adapter"))
            && vrm.actions.iter().all(|t| !t.contains("socket")),
        "{:?}",
        vrm.actions
    );
    let build = item(&a, "BUILD.cpu").expect("BUILD.cpu");
    assert_eq!(build.purchase, None);
    assert!(
        build.notes.iter().any(|n| n
            == "The Core i5-1235U is a laptop processor soldered to its board: it cannot be replaced, so no CPU \
                purchase is advised."),
        "{:?}",
        build.notes
    );
}

/// The intel week of a laptop: the lid fact and `cpu.name`; the rest of the i9-13900K fixture.
fn laptop_week(cpu_name: &str) -> WorkloadAdvice {
    let inv = cpu_inventory(
        "cpu-i9-13900k",
        &[("cpu.name", cpu_name), ("system.lid", "yes")],
    );
    let mut t = intel_week();
    t.cooling = Some(CoolingClocks {
        seconds: 3600,
        clock_mhz: 3600.0,
        reference_mhz: 4500.0,
        temp_c: Some(100.0),
        learned: None,
    });
    run(&t, Some(&inv), Some(&day0(&inv)))
}

/// BC-2947: a laptop by its lid whose processor the table lists as a desktop one gets the laptop texts of X.power,
/// X.cooling, X.vrm and BUILD.cpu, as a laptop row does (before, only the table's laptop rows did).
#[test]
fn a_laptop_by_its_lid_gets_the_laptop_texts_whatever_its_processor_row() {
    let a = laptop_week("13th Gen Intel(R) Core(TM) i9-13900K");
    assert_eq!(a.wording_problems(), Vec::<String>::new());
    let power = item(&a, "X.power").expect("X.power");
    assert!(
        power.ceiling.as_deref().is_some_and(|c| c.starts_with(
            "The PC maker sets the power limits of the Core i9-13900K: a higher performance mode"
        )),
        "{:?}",
        power.ceiling
    );
    assert!(
        power.notes.iter().all(|n| !n.contains("BIOS settings")),
        "{:?}",
        power.notes
    );
    let cooling = item(&a, "X.cooling").expect("X.cooling");
    assert_eq!(cooling.purchase, None);
    assert!(
        cooling.ceiling.as_deref().is_some_and(|c| c.starts_with(
            "Cooling that removes more heat (clean vents and fans, a stronger fan mode) can give back"
        )),
        "{:?}",
        cooling.ceiling
    );
    assert!(
        cooling.actions.iter().any(|t| t.contains("air vents"))
            && cooling
                .actions
                .iter()
                .all(|t| !t.contains("cooler mounting")),
        "{:?}",
        cooling.actions
    );
    let vrm = item(&a, "X.vrm").expect("X.vrm");
    assert!(
        vrm.summary.contains("on a laptop") && vrm.actions.iter().all(|t| !t.contains("socket")),
        "{} {:?}",
        vrm.summary,
        vrm.actions
    );
    let build = item(&a, "BUILD.cpu").expect("BUILD.cpu");
    assert_eq!(build.purchase, None);
    assert!(
        build.notes.iter().any(|n| n
            == "This PC is a laptop: its processor is part of the laptop's board, so no CPU purchase is advised."),
        "{:?}",
        build.notes
    );
}

/// BC-2947: a laptop whose processor the table does not list names "the processor" in X.power's laptop ceiling and
/// gets the laptop note in BUILD.cpu, not the note about an unlisted processor's board.
#[test]
fn a_laptop_with_an_unlisted_processor_gets_the_laptop_texts() {
    let a = laptop_week("Intel(R) Processor Q-1000");
    assert_eq!(a.wording_problems(), Vec::<String>::new());
    let power = item(&a, "X.power").expect("X.power");
    assert!(
        power.ceiling.as_deref().is_some_and(|c| c.starts_with(
            "The PC maker sets the power limits of the processor: a higher performance mode"
        )),
        "{:?}",
        power.ceiling
    );
    let build = item(&a, "BUILD.cpu").expect("BUILD.cpu");
    assert!(
        build.notes.iter().any(|n| n
            == "This PC is a laptop: its processor is part of the laptop's board, so no CPU purchase is advised."),
        "{:?}",
        build.notes
    );
}

#[test]
fn a_board_without_power_limits_is_named_in_the_cooling_item() {
    use perfy_analyze::advice::inputs::PowerLimitSummary;
    use perfy_analyze::advice::{CpuTelemetry, evaluate_with};
    let inv = cpu_inventory("cpu-i9-13900k", &[]);
    let cpu = CpuTelemetry {
        power_limits: Some(PowerLimitSummary {
            from: ts(7, 0),
            to: ts(0, 0),
            throttle_seconds: 600_000,
            pl1_w: Some(4095.875),
            pl2_w: Some(4095.875),
            tau_s: None,
        }),
        ..CpuTelemetry::default()
    };
    let d0 = evaluate_with(
        &Inputs {
            now: ts(0, 0),
            inventory: Some(&inv),
            changes: &[],
            telemetry: &Telemetry::default(),
            facts: &PlatformFacts::builtin(),
        },
        &cpu,
    );
    let a = run(&intel_week(), Some(&inv), Some(&d0));
    let cooling = item(&a, "X.cooling").expect("X.cooling");
    assert!(
        cooling
            .notes
            .iter()
            .any(|n| n.contains("(see Power limits)")),
        "{:?}",
        cooling.notes
    );
}

/// CS-C5 on the Ryzen 9 7950X: games main-thread bound with their threads on both CCDs, builds at the PPT allowance
/// and at 95 °C with a clock loss.
#[test]
fn a_ryzen_week_gives_the_ppt_ccd_split_and_designed_limit_texts() {
    let mut t = hybrid_game_week(0);
    for d in t.days.iter_mut() {
        d.tags = vec![(Tag::CcdSplitGame, 1500)];
    }
    t.days.extend(build_days((Tag::PptLimit, 800), 700, 0, 0));
    t.sessions.extend(build_sessions());
    let inv = cpu_inventory("cpu-ryzen-9-7950x", &[]);
    let a = run(&t, Some(&inv), Some(&day0(&inv)));
    let power = item(&a, "X.power").expect("X.power");
    assert!(
        power.summary.contains("power allowance (PPT)"),
        "{}",
        power.summary
    );
    assert!(
        power
            .notes
            .iter()
            .any(|n| n.starts_with("Precision Boost Overdrive"))
    );
    let cpu1t = item(&a, "GAME.cpu1t").expect("GAME.cpu1t");
    assert!(
        cpu1t
            .notes
            .iter()
            .any(|n| n.contains("ran on both core groups (CCDs)")),
        "{:?}",
        cpu1t.notes
    );
    assert!(!cpu1t.actions.iter().any(|s| s.contains("E-cores")));
    let cooling = item(&a, "X.cooling").expect("X.cooling");
    assert!(
        cooling
            .notes
            .iter()
            .any(|n| n.starts_with("The Ryzen 9 7950X boosts until 95 °C by design")),
        "{:?}",
        cooling.notes
    );
    // N3A-F04 (BC-1620): no AM5 processor has more than the 7950X's 16 cores.
    let build = item(&a, "BUILD.cpu").expect("BUILD.cpu");
    assert_eq!(build.purchase, None);
    assert!(
        build.notes.iter().any(|n| n.starts_with(
            "Perfy's table of processors lists none with more cores than the Ryzen 9 7950X for its socket (AM5)"
        )),
        "{:?}",
        build.notes
    );
    assert!(item(&a, "X.vrm").is_none());
    golden("ryzen-9-7950x-week", &a);
}

/// N3A-F04 (BC-1620): BUILD.cpu names more cores only where the socket has them: the Ryzen 7 7700X (8 cores, AM5)
/// and the Core i9-12900K (16 cores, LGA1700) get the category, the Ryzen 9 9950X and the Core Ultra 9 285K (the
/// most cores of AM5 and LGA1851) get none, and a processor outside the table gets none either (its socket is
/// unknown).
#[test]
fn a_cpu_purchase_is_named_only_when_the_socket_has_more_cores() {
    let mut t = hybrid_game_week(0);
    t.days.extend(build_days((Tag::PptLimit, 0), 0, 0, 0));
    t.sessions.extend(build_sessions());
    let purchase = |name: &str| {
        let inv = cpu_inventory("cpu-ryzen-7-7700x", &[("cpu.name", name)]);
        let a = run(&t, Some(&inv), None);
        let build = item(&a, "BUILD.cpu").expect("BUILD.cpu").clone();
        assert_eq!(a.wording_problems(), Vec::<String>::new(), "{name}");
        build
    };
    let b = purchase("AMD Ryzen 7 7700X 8-Core Processor");
    assert_eq!(
        b.purchase.map(|p| p.text),
        Some("a processor with more cores for the same socket (AM5)".to_owned())
    );
    assert!(
        b.sources.iter().any(|s| s.contains("offline knowledge")),
        "{:?}",
        b.sources
    );
    for name in [
        "AMD Ryzen 9 9950X 16-Core Processor",
        "AMD Ryzen 9 5950X 16-Core Processor",
    ] {
        let b = purchase(name);
        assert_eq!(b.purchase, None, "{name}");
        assert!(
            b.notes
                .iter()
                .any(|n| n.contains("lists none with more cores")),
            "{name}: {:?}",
            b.notes
        );
    }
    let b = purchase("AMD Ryzen 7 5800X3D 8-Core Processor");
    assert_eq!(
        b.purchase.map(|p| p.text),
        Some("a processor with more cores for the same socket (AM4)".to_owned())
    );
    let b = purchase("AMD Ryzen 5 7600 6-Core Processor");
    assert_eq!(b.purchase, None);
    assert!(
        b.notes
            .iter()
            .any(|n| n.starts_with("Perfy's table of processors does not list this one")),
        "{:?}",
        b.notes
    );
    for (name, want) in [
        (
            "12th Gen Intel(R) Core(TM) i9-12900K",
            Some(
                "a processor with more cores for the same socket (LGA1700; E-cores also speed up builds)",
            ),
        ),
        ("Intel(R) Core(TM) Ultra 9 285K", None),
    ] {
        let inv = cpu_inventory("cpu-core-ultra-9-285k", &[("cpu.name", name)]);
        let a = run(&t, Some(&inv), None);
        let build = item(&a, "BUILD.cpu").expect("BUILD.cpu");
        assert_eq!(
            build.purchase.as_ref().map(|p| p.text.as_str()),
            want,
            "{name}"
        );
    }
}

/// CPU-SUPPORT (2026-11-09): on a server processor (the T4 sessions' cloud machine, 4 logical processors of a Xeon
/// Platinum 8259CL) BUILD.cpu names no purchase and says why, with the row's own sources; it said that Perfy's table
/// did not list the processor.
#[test]
fn a_server_processor_gets_no_cpu_purchase_and_says_why() {
    let mut t = hybrid_game_week(0);
    t.days.extend(build_days((Tag::PptLimit, 0), 0, 0, 0));
    t.sessions.extend(build_sessions());
    let inv = cpu_inventory("cpu-xeon-platinum-8259cl", &[]);
    let a = run(&t, Some(&inv), None);
    assert_eq!(a.wording_problems(), Vec::<String>::new());
    let build = item(&a, "BUILD.cpu").expect("BUILD.cpu");
    assert_eq!(build.purchase, None);
    assert!(
        build.notes.iter().any(|n| n.starts_with(
            "The Xeon Platinum 8259CL is a server processor: Perfy's table of processors lists it for its figures, \
             not for a purchase, so no CPU purchase is advised. On a virtual machine, the number of processors is \
             set by the virtual machine's size."
        )),
        "{:?}",
        build.notes
    );
    assert!(
        build
            .sources
            .iter()
            .any(|s| s.contains("AWS instance specifications")),
        "{:?}",
        build.sources
    );
}

/// CS-C6: the telemetry texts of the Intel and Ryzen weeks never name what the family lacks, and give no value
/// for a setting the user decides; N3A-F05 (BC-1630): the evidence lines and the titles a purchase is queued behind
/// included (the X.power evidence named PL1 and PL2 on AMD and PPT on Intel).
#[test]
fn workload_texts_on_other_cpus_never_name_what_the_family_lacks() {
    let mut ryzen = hybrid_game_week(0);
    for d in ryzen.days.iter_mut() {
        d.tags = vec![(Tag::CcdSplitGame, 1500)];
    }
    ryzen
        .days
        .extend(build_days((Tag::PptLimit, 800), 700, 0, 0));
    ryzen.sessions.extend(build_sessions());
    let mut server_week = hybrid_game_week(0);
    server_week
        .days
        .extend(build_days((Tag::Pl1Limit, 700), 700, 2, 40));
    server_week.sessions.extend(build_sessions());
    for (name, t, forbidden) in [
        (
            "cpu-i9-13900k",
            intel_week(),
            &[
                "CCD",
                "SMT",
                "V-Cache",
                "X3D",
                "EXPO",
                "Precision Boost",
                "PPT",
                "Smart Access Memory",
            ][..],
        ),
        (
            "cpu-core-ultra-9-285k",
            intel_week(),
            &["CCD", "SMT", "V-Cache", "X3D", "EXPO", "PPT"][..],
        ),
        (
            "cpu-ryzen-9-7950x",
            ryzen,
            &["E-core", "P-core", "V-Cache", "X3D", "PL1", "PL2"][..],
        ),
        // CPU-SUPPORT: a server processor has no E-cores (the classifier sets no E-core tag on it, so the week has
        // none), and no desktop purchase or turbo-power figure.
        (
            "cpu-xeon-platinum-8259cl",
            server_week,
            &[
                "CCD",
                "SMT",
                "V-Cache",
                "X3D",
                "EXPO",
                "PPT",
                "E-core",
                "maximum turbo power",
                "for the same socket",
            ][..],
        ),
    ] {
        let inv = cpu_inventory(name, &[]);
        let a = run(&t, Some(&inv), Some(&day0(&inv)));
        assert_eq!(a.wording_problems(), Vec::<String>::new(), "{name}");
        for i in a
            .sections
            .iter()
            .flat_map(|s| s.items.iter())
            .chain(a.cross.iter())
        {
            let evidence = i.evidence.iter().map(|e| e.value.as_str());
            for text in i.user_texts().into_iter().chain(evidence) {
                for word in forbidden {
                    assert!(
                        !text.contains(word),
                        "{name}: {word:?} in {}: {text}",
                        i.rule.id()
                    );
                }
            }
        }
    }
}

/// N3A-F05 (BC-1630): AI.membw on the i9-13900K with the memory profile advised queues its purchase behind the
/// card's Intel title (it named the AMD title "Memory profile (EXPO)", which no card had). D-12: the purchase needs a
/// size from AI.vram, so the week has no layer on the processor ([`offload_week`]).
#[test]
fn a_purchase_queued_behind_the_memory_profile_names_the_intel_card_on_intel() {
    use perfy_analyze::advice::{Check, Item as Day0Item, RuleId, State as Day0State};
    let inv = cpu_inventory("cpu-i9-13900k", &[]);
    let d0 = Advice::new(
        Date::of(ts(0, 0)),
        None,
        vec![Day0Item::new(
            RuleId::D2,
            Check::DayZero,
            Day0State::Advised,
            "Memory runs at 4800 MT/s; the modules are rated 6000 MT/s (XMP).",
        )],
    );
    let a = run(&offload_week(), Some(&inv), Some(&d0));
    let membw = item(&a, "AI.membw").expect("AI.membw");
    assert_eq!(
        membw.purchase.as_ref().map(|p| p.status.text()),
        Some("after Memory profile (XMP)".to_owned())
    );
    for text in membw.user_texts() {
        assert!(!text.contains("EXPO"), "{text}");
    }
    assert_eq!(a.wording_problems(), Vec::<String>::new());
}

/// An inferred limit whose seconds had a temperature reading (the collector's rows): "probably held a power limit",
/// confidence at most Medium.
#[test]
fn an_inferred_power_limit_says_probably_and_stays_at_medium_at_most() {
    let mut t = hybrid_game_week(0);
    t.days = build_days((Tag::ProbablePowerLimit, 700), 0, 0, 0);
    t.sessions = build_sessions();
    t.cross_days = t
        .days
        .iter()
        .map(|d| {
            let n = d
                .tags
                .iter()
                .find(|(tag, _)| *tag == Tag::ProbablePowerLimit)
                .map_or(0, |(_, n)| *n);
            CrossDay {
                probable_read: n,
                probable_temp: n,
                ..power_row(d, n)
            }
        })
        .collect();
    let inv = cpu_inventory("cpu-i9-13900k", &[]);
    let a = run(&t, Some(&inv), None);
    let power = item(&a, "X.power").expect("X.power");
    assert!(
        power.summary.contains("probably held a power limit")
            && power
                .summary
                .contains("its temperature stayed below its limit"),
        "{}",
        power.summary
    );
    assert!(
        !power.summary.contains("PL1"),
        "no limit named when inferred"
    );
    assert_ne!(power.confidence, ConfidenceClass::High);
    assert_eq!(a.wording_problems(), Vec::<String>::new());
}

/// N3A-F03 (BC-1610): an inferred limit without a temperature reading (no Ryzen Master SDK and no PawnIO: the
/// plateau rule takes the missing temperature for one below the limit) says a power or temperature limit probably
/// held the clock, at low confidence, and names a higher power limit and more cooling as its ceiling; it never says
/// that the temperature stayed below its limit.
#[test]
fn an_inferred_limit_without_a_temperature_says_power_or_temperature_at_low_confidence() {
    let mut t = hybrid_game_week(0);
    t.days = build_days((Tag::ProbablePowerLimit, 700), 0, 0, 0);
    t.sessions = build_sessions();
    for name in ["cpu-ryzen-9-7950x", "cpu-i9-13900k"] {
        let inv = cpu_inventory(name, &[]);
        for rows in [false, true] {
            t.cross_days = if rows {
                t.days
                    .iter()
                    .map(|d| CrossDay {
                        probable_read: 700,
                        probable_temp: 0,
                        ..power_row(d, 700)
                    })
                    .collect()
            } else {
                Vec::new()
            };
            let a = run(&t, Some(&inv), None);
            let power = item(&a, "X.power").expect("X.power");
            assert!(
                power
                    .summary
                    .contains("a power or temperature limit probably held the all-core clock"),
                "{name}: {}",
                power.summary
            );
            assert!(
                !power.summary.contains("temperature stayed below"),
                "{name}: {}",
                power.summary
            );
            assert_eq!(power.confidence, ConfidenceClass::Low, "{name}");
            assert!(
                power
                    .ceiling
                    .as_deref()
                    .is_some_and(|c| c.contains("a cooler that removes more heat")),
                "{name}: {:?}",
                power.ceiling
            );
            assert_eq!(a.wording_problems(), Vec::<String>::new(), "{name}");
            // N3V-F06: without the scan's rows Perfy does not know whether the temperature was read.
            let unread = if rows {
                "its temperature was not read"
            } else {
                "whether its temperature was read could not be checked"
            };
            assert!(power.summary.contains(unread), "{name}: {}", power.summary);
        }
    }
}

/// N3V-F06: the score of an X.power item whose cause Perfy cannot tell is that of a Low item: below the score of
/// the same item with the temperature read (Medium), not equal to it as before.
#[test]
fn an_unknown_cause_scores_as_a_low_item() {
    let mut t = hybrid_game_week(0);
    t.days = build_days((Tag::ProbablePowerLimit, 700), 0, 0, 0);
    t.sessions = build_sessions();
    let inv = cpu_inventory("cpu-ryzen-9-7950x", &[]);
    let score = |temp: u64| {
        let t = WorkloadTelemetry {
            cross_days: t
                .days
                .iter()
                .map(|d| CrossDay {
                    probable_read: 700,
                    probable_temp: temp,
                    ..power_row(d, 700)
                })
                .collect(),
            ..t.clone()
        };
        let a = run(&t, Some(&inv), None);
        let p = item(&a, "X.power").expect("X.power").clone();
        (p.confidence, p.score)
    };
    let (known, unknown) = (score(700), score(0));
    assert_eq!(
        (known.0, unknown.0),
        (ConfidenceClass::Medium, ConfidenceClass::Low)
    );
    assert!(
        unknown.1 > 0.0 && unknown.1 < known.1,
        "{known:?} {unknown:?}"
    );
}

#[test]
fn power_limits_and_prochot_below_their_thresholds_give_no_item_or_an_early_signal() {
    let inv = cpu_inventory("cpu-i9-13900k", &[]);
    let mut t = hybrid_game_week(0);
    t.days = build_days((Tag::Pl1Limit, 100), 0, 1, 30);
    t.sessions = build_sessions();
    let a = run(&t, Some(&inv), None);
    assert!(
        item(&a, "X.power").is_none(),
        "below 20 % of the all-core time"
    );
    assert!(item(&a, "X.vrm").is_none(), "30 s of PROCHOT");
    t.days = build_days((Tag::Pl1Limit, 1000), 0, 1, 120);
    if let Some(d) = t.days.last_mut() {
        d.tags.retain(|(tag, _)| *tag != Tag::Pl1Limit);
    }
    let a = run(&t, Some(&inv), None);
    let power = item(&a, "X.power").expect("X.power");
    // DEC-203: two days of the three needed: information at confidence Low, never an early signal.
    assert_eq!(
        (power.phase, power.confidence),
        (Phase::Ok, ConfidenceClass::Low),
        "two days of the three needed"
    );
    let vrm = item(&a, "X.vrm").expect("X.vrm");
    assert_eq!(vrm.phase, Phase::EarlySignal, "one day of the two needed");
    assert_eq!(a.wording_problems(), Vec::<String>::new());
}

/// The collector's cross day of `d` with `power_read` seconds read at a power limit and nothing else.
fn power_row(d: &DayAggregate, power_read: u64) -> CrossDay {
    CrossDay {
        workload: d.workload,
        day: d.day,
        stress_seconds: 0,
        stress_mem_on: 0,
        stress_commit_on: 0,
        stress_cpu_on: 0,
        stress_thermal: 0,
        stress_deficit: 0,
        stress_power: [0; 4],
        thermal_read: 0,
        thermal_deficit: 0,
        power_read,
        power_unread: 0,
        thermal_power_unread: 0,
        probable_read: 0,
        probable_temp: 0,
        unchecked: Unchecked::default(),
    }
}

/// Six BUILD days of 3000 s with all cores busy 2600 s, `pl` of them at PL1 and `pl` at PL2.
fn pl_days(pl: u64) -> Vec<DayAggregate> {
    (0..6)
        .map(|n| {
            let mut b = day(Workload::Build, n, 3000);
            b.dominant = vec![(r(ResourceKind::CpuAll, ""), 2400)];
            b.on = vec![(r(ResourceKind::CpuAll, ""), 2600)];
            b.tags = vec![(Tag::Pl1Limit, pl), (Tag::Pl2Limit, pl)];
            b.build()
        })
        .collect()
}

/// N3A-F01 (BC-1600): on the i9-13900K at Intel's default profile (PL1 = PL2) six days with 450 s a day at PL1 and
/// PL2 in the same seconds are 17 % of the all-core time and under 10 min a day: no X.power (the sum of the two tags
/// gave "In 35 % of the 4.3 h ...", Advised). With the collector's count of the seconds it read, that count decides:
/// PL1 and PL2 in different seconds, 900 s a day, are X.power.
#[test]
fn a_second_at_pl1_and_pl2_counts_once_in_x_power() {
    let inv = cpu_inventory("cpu-i9-13900k", &[]);
    let mut t = hybrid_game_week(0);
    t.days = pl_days(450);
    t.sessions = build_sessions();
    let a = run(&t, Some(&inv), None);
    assert!(item(&a, "X.power").is_none(), "17 % of the all-core time");

    t.cross_days = t.days.iter().map(|d| power_row(d, 900)).collect();
    let a = run(&t, Some(&inv), None);
    let power = item(&a, "X.power").expect("X.power");
    assert_eq!(power.phase, Phase::Ok, "information only");
    assert!(
        power.summary.starts_with("In 35 % of the 4.3 h"),
        "{}",
        power.summary
    );
    assert!(
        power
            .evidence
            .iter()
            .any(|e| e.value.contains("a second at both PL1 and PL2 counts once")),
        "{:?}",
        power.evidence
    );
}

/// N3A-F01 (BC-1600), the same class in the ON-seconds: the VRAM of two GPUs full 400 s a day each over four 4 h
/// evenings (2.8 % of gaming each) is not 5.6 % of gaming with full VRAM; the busiest GPU's 2.8 % is below GAME.vram's
/// 5 %. The discrete GPU alone at 900 s a day (6.3 %) is GAME.vram.
#[test]
fn the_vram_of_two_gpus_full_in_the_same_seconds_counts_once() {
    let week = |on: Vec<(ResourceRef, u64)>| {
        let mut t = hybrid_game_week(0);
        for d in t.days.iter_mut() {
            d.on = on.clone();
            d.tags = vec![(Tag::Spill, 300)];
        }
        t
    };
    let dgpu = r(ResourceKind::Vram, "1002:7550");
    let igpu = r(ResourceKind::Vram, "1002:13c0");
    let a = run(&week(vec![(dgpu.clone(), 400), (igpu, 400)]), None, None);
    assert!(item(&a, "GAME.vram").is_none());
    let a = run(&week(vec![(dgpu, 900)]), None, None);
    assert!(item(&a, "GAME.vram").is_some());
}

/// Three BUILD days of 3000 s with all cores busy 2600 s, 700 s of them at the temperature limit with lost clock
/// speed, and `tags` added.
fn cooling_days(tags: &[(Tag, u64)]) -> Vec<DayAggregate> {
    (0..3)
        .map(|n| {
            let mut b = day(Workload::Build, n, 3000);
            b.dominant = vec![(r(ResourceKind::CpuAll, ""), 2400)];
            b.on = vec![(r(ResourceKind::CpuAll, ""), 2600)];
            b.tags = vec![(Tag::ThermalLimit, 700), (Tag::ClockDeficit, 700)];
            b.tags.extend_from_slice(tags);
            b.build()
        })
        .collect()
}

/// N3A-F07 (BC-1600): the rollup bound of X.cooling takes a second at PPT and EDC off once (150 s a day at both leave
/// 550 s of 2600 s, 21 %: X.cooling; the sum of the two took 300 s off and left 15 %, no item), and with the
/// collector's rows only its per-minute bound within the thermal seconds (power-limit seconds outside them take
/// nothing off).
#[test]
fn the_cooling_bound_takes_a_second_at_several_limits_off_once() {
    let inv = inventory();
    let mut t = hybrid_game_week(0);
    t.days = cooling_days(&[(Tag::PptLimit, 150), (Tag::EdcLimit, 150)]);
    t.sessions = build_sessions();
    let a = run(&t, Some(&inv), None);
    let cooling = item(&a, "X.cooling").expect("X.cooling");
    assert!(
        cooling.summary.contains(" in 21 % of the 2.2 h"),
        "{}",
        cooling.summary
    );

    // The day's thermal seconds lie in hours the collector did not read (N4-F01-02: passed apart).
    t.days = cooling_days(&[(Tag::PptLimit, 600)]);
    t.cross_days = t
        .days
        .iter()
        .map(|d| CrossDay {
            unchecked: Unchecked {
                lost_clock: 700,
                ..Unchecked::default()
            },
            ..power_row(d, 0)
        })
        .collect();
    let a = run(&t, Some(&inv), None);
    let cooling = item(&a, "X.cooling").expect("X.cooling");
    assert!(
        cooling.summary.contains(" in 27 % of the 2.2 h"),
        "{}",
        cooling.summary
    );
}

/// N3A-F02 (BC-990): with the collector's rows, X.power's per-limit counts lose the stress seconds as its share and
/// its denominator do: three days with 2200 s at PPT, 1500 s of them under a stress tool, name 35 min at PPT (700 s a
/// day), not 1.8 h.
#[test]
fn x_power_names_the_limit_seconds_without_the_stress_seconds() {
    let inv = cpu_inventory("cpu-ryzen-9-7950x", &[]);
    let mut t = hybrid_game_week(0);
    t.days = (0..3)
        .map(|n| {
            let mut b = day(Workload::Build, n, 3600);
            b.dominant = vec![(r(ResourceKind::CpuAll, ""), 3000)];
            b.on = vec![(r(ResourceKind::CpuAll, ""), 3000)];
            b.tags = vec![(Tag::PptLimit, 2200)];
            b.build()
        })
        .collect();
    t.sessions = build_sessions();
    t.cross_days = t
        .days
        .iter()
        .map(|d| CrossDay {
            stress_seconds: 1500,
            stress_cpu_on: 1500,
            stress_power: [0, 0, 1500, 0],
            ..power_row(d, 700)
        })
        .collect();
    t.stress_tools = vec!["prime95.exe".to_owned()];
    let a = run(&t, Some(&inv), None);
    let power = item(&a, "X.power").expect("X.power");
    assert!(
        power
            .evidence
            .iter()
            .any(|e| e.value.starts_with("at a power limit 35 min of ")
                && e.value.ends_with("(PPT 35 min)")),
        "{:?}",
        power.evidence
    );
    assert!(
        power
            .notes
            .iter()
            .any(|n| n.contains("(prime95.exe) left out")),
        "{:?}",
        power.notes
    );
}

/// N3V-F09: when PL2, the short-term limit, held most, X.power's ceiling names its time window instead of long
/// all-core work, which a short-term limit does not sustain.
#[test]
fn x_power_words_a_higher_pl2_by_its_time_window() {
    use perfy_analyze::advice::inputs::PowerLimitSummary;
    let mut t = hybrid_game_week(0);
    t.days = build_days((Tag::Pl2Limit, 700), 0, 0, 0);
    t.sessions = build_sessions();
    let limits = PowerLimitSummary {
        from: ts(7, 0),
        to: ts(0, 0),
        throttle_seconds: 4200,
        pl1_w: Some(125.0),
        pl2_w: Some(200.0),
        tau_s: Some(56.0),
    };
    let inv = cpu_inventory("cpu-i9-13900k", &[]);
    let a = evaluate(&WorkloadInputs {
        now: ts(0, 0),
        telemetry: &t,
        day0: None,
        inventory: Some(&inv),
        facts: &PlatformFacts::builtin(),
        history: None,
        power_limits: Some(&limits),
    });
    assert_eq!(a.wording_problems(), Vec::<String>::new());
    assert_eq!(
        item(&a, "X.power").expect("X.power").ceiling.as_deref(),
        Some(
            "A higher PL2, up to Intel's default profile for the Core i9-13900K, would let all-core work run faster \
             within the short-term time window (Tau), with more heat and power."
        )
    );
}

/// N3A-F08 (BC-1650): X.power's ceiling names a higher PL1 only below Intel's figure for the model: on the i9-13900K
/// a board at 125 W gets "A higher PL1, up to Intel's default profile ...", a board at the profile's 253 W "PL1 is
/// already at or above ...", and without the broker's reading no ceiling (it named a higher PL1 whatever the board's
/// PL1). The stability clause stays on the 13th and 14th generation (rows with a default profile): the Core Ultra 9
/// 285K's note names its maximum turbo power and no stability advice.
#[test]
fn x_power_names_a_higher_pl1_only_below_intels_figure() {
    use perfy_analyze::advice::inputs::PowerLimitSummary;
    let mut t = hybrid_game_week(0);
    t.days = build_days((Tag::Pl1Limit, 700), 0, 0, 0);
    t.sessions = build_sessions();
    let limits = |pl1: f64| PowerLimitSummary {
        from: ts(7, 0),
        to: ts(0, 0),
        throttle_seconds: 4200,
        pl1_w: Some(pl1),
        pl2_w: Some(253.0),
        tau_s: Some(56.0),
    };
    let power = |name: &str, l: Option<&PowerLimitSummary>| {
        let inv = cpu_inventory(name, &[]);
        let a = evaluate(&WorkloadInputs {
            now: ts(0, 0),
            telemetry: &t,
            day0: None,
            inventory: Some(&inv),
            facts: &PlatformFacts::builtin(),
            history: None,
            power_limits: l,
        });
        assert_eq!(a.wording_problems(), Vec::<String>::new(), "{name}");
        item(&a, "X.power").expect("X.power").clone()
    };
    let p = power("cpu-i9-13900k", Some(&limits(125.0)));
    assert_eq!(
        p.ceiling.as_deref(),
        Some(
            "A higher PL1, up to Intel's default profile for the Core i9-13900K, would let long all-core work run up \
             to the clock of its first seconds, with more heat and power."
        )
    );
    assert!(
        p.notes
            .iter()
            .any(|n| n.contains("Intel's advice for stability")),
        "{:?}",
        p.notes
    );
    let p = power("cpu-i9-13900k", Some(&limits(253.0)));
    assert_eq!(
        p.ceiling.as_deref(),
        Some(
            "PL1 is already at or above Intel's default profile for the Core i9-13900K: Perfy describes no higher \
             limit."
        )
    );
    assert_eq!(power("cpu-i9-13900k", None).ceiling, None);
    let p = power("cpu-core-ultra-9-285k", Some(&limits(125.0)));
    assert!(
        p.ceiling.as_deref().is_some_and(
            |c| c.contains("up to Intel's maximum turbo power for the Core Ultra 9 285K")
        ),
        "{:?}",
        p.ceiling
    );
    assert!(
        p.notes.iter().all(|n| !n.contains("stability"))
            && p.notes.iter().any(
                |n| n.contains("Intel's maximum turbo power for the Core Ultra 9 285K (250 W)")
            ),
        "{:?}",
        p.notes
    );
}

/// N3V-F07 (BC-1650): on Intel without the broker's reads (the board's PL1 is not known), the inferred limit's
/// ceiling names a higher power limit only up to Intel's figure for the model and only if the board's limit is below
/// it, with or without a temperature reading; a reading at the figure gives no higher limit; AMD keeps its ceiling.
#[test]
fn x_power_inferred_on_intel_names_a_higher_limit_only_up_to_intels_figure() {
    use perfy_analyze::advice::inputs::PowerLimitSummary;
    let mut t = hybrid_game_week(0);
    t.days = build_days((Tag::ProbablePowerLimit, 700), 0, 0, 0);
    t.sessions = build_sessions();
    let ceiling = |t: &WorkloadTelemetry, name: &str, limits: Option<&PowerLimitSummary>| {
        let inv = cpu_inventory(name, &[]);
        let a = evaluate(&WorkloadInputs {
            now: ts(0, 0),
            telemetry: t,
            day0: None,
            inventory: Some(&inv),
            facts: &PlatformFacts::builtin(),
            history: None,
            power_limits: limits,
        });
        assert_eq!(a.wording_problems(), Vec::<String>::new(), "{name}");
        item(&a, "X.power").expect("X.power").ceiling.clone()
    };
    let with = |temp: u64| WorkloadTelemetry {
        cross_days: t
            .days
            .iter()
            .map(|d| CrossDay {
                probable_read: 700,
                probable_temp: temp,
                ..power_row(d, 700)
            })
            .collect(),
        ..t.clone()
    };
    let (read, unread) = (with(700), with(0));
    assert_eq!(
        ceiling(&read, "cpu-i9-13900k", None).as_deref(),
        Some(
            "A higher power limit, up to Intel's default profile for the Core i9-13900K, would let long all-core work \
             run faster, with more heat and power, if the board's limit is below it (Perfy reads the board's limits \
             through PawnIO)."
        )
    );
    assert_eq!(
        ceiling(&unread, "cpu-i9-13900k", None).as_deref(),
        Some(
            "If a power limit held the clock, a higher one, up to Intel's default profile for the Core i9-13900K, \
             would let long all-core work run faster, with more heat and power, if the board's limit is below it; if \
             the temperature limit held it, a cooler that removes more heat would."
        )
    );
    let at_profile = PowerLimitSummary {
        from: ts(7, 0),
        to: ts(0, 0),
        throttle_seconds: 4200,
        pl1_w: Some(253.0),
        pl2_w: Some(253.0),
        tau_s: Some(56.0),
    };
    assert_eq!(
        ceiling(&read, "cpu-i9-13900k", Some(&at_profile)).as_deref(),
        Some(
            "PL1 is already at or above Intel's default profile for the Core i9-13900K: Perfy describes no higher \
             limit."
        )
    );
    assert_eq!(
        ceiling(&read, "cpu-ryzen-9-7950x", None).as_deref(),
        Some(
            "A higher power limit would let long all-core work run faster, with more heat and power."
        )
    );
}

// --- DEC-206: the cause and the episodes of each episode-based item --------------------------------------------

/// A stored episode of `resource` `n` days ago, labelled `w`, with the top list `top`.
fn cause_episode(
    resource: ResourceRef,
    n: i64,
    tags: &[Tag],
    w: Workload,
    top: &[(&str, f64)],
) -> EpisodeSummary {
    let mut e = episode(resource, n, tags);
    e.workload = Some(w);
    e.top = top.iter().map(|(i, s)| ((*i).to_owned(), *s)).collect();
    e
}

/// The item `id` of `a` starts its evidence with the cause, which begins with `cause`, then the episodes, which
/// begin with `when`.
fn assert_cause(a: &WorkloadAdvice, id: &str, cause: &str, when: &str) {
    let i = item(a, id).unwrap_or_else(|| panic!("{id}"));
    let lines: Vec<(&Source, &str)> = i
        .evidence
        .iter()
        .take(2)
        .map(|e| (&e.source, e.value.as_str()))
        .collect();
    assert!(
        matches!(lines.as_slice(), [(Source::Cause, c), (Source::When, w)] if c.starts_with(cause) && w.starts_with(when)),
        "{id}: {lines:?}"
    );
}

#[test]
fn x_commit_names_the_programs_and_the_workload_of_its_episodes() {
    let inv = inventory();
    let a = run(&this_machine_week(), Some(&inv), Some(&day0(&inv)));
    assert_cause(
        &a,
        "X.commit",
        "ollama.exe 62 % of the commit charge, firefox.exe 11 %, other 27 %; Local AI 100 %",
        "2 times on 2 days, 10 min in all; longest 5 min on 2026-10-03 10:00 UTC",
    );
}

#[test]
fn x_hdd_names_the_writer_and_leaves_the_episode_without_a_list_unattributed() {
    let inv = inventory();
    let a = run(&this_machine_week(), Some(&inv), Some(&day0(&inv)));
    assert_cause(
        &a,
        "X.hdd",
        "robocopy.exe 45 % of disk I/O, other 5.0 %, unattributed 50 %; General use 50 %, no workload 50 %",
        "2 times on 2 days",
    );
}

#[test]
fn x_nvme_names_the_programs_whose_io_the_throttled_drive_carried() {
    let inv = inventory();
    let a = run(&this_machine_week(), Some(&inv), Some(&day0(&inv)));
    assert_cause(
        &a,
        "X.nvme",
        "steam.exe 55 % of disk I/O, game.exe 30 %, other 15 %; Gaming 100 %",
        "3 times on 3 days",
    );
}

#[test]
fn game_disk_names_the_game_reading_the_hard_disk() {
    let inv = inventory();
    let mut t = this_machine_week();
    t.episodes.push(cause_episode(
        hdd(),
        1,
        &[Tag::StutterDisk],
        Workload::Game,
        &[("game.exe", 0.8)],
    ));
    let a = run(&t, Some(&inv), Some(&day0(&inv)));
    assert_cause(
        &a,
        "GAME.disk",
        "game.exe 80 % of disk I/O, other 20 %; Gaming 100 %",
        "once: 5 min on 2026-10-03 10:00 UTC",
    );
}

#[test]
fn x_cooling_names_the_programs_of_the_episodes_at_the_temperature_limit() {
    let inv = inventory();
    let mut t = this_machine_week();
    t.episodes.push(cause_episode(
        r(ResourceKind::CpuAll, ""),
        2,
        &[Tag::ThermalLimit],
        Workload::Build,
        &[("cl.exe", 0.7), ("link.exe", 0.1)],
    ));
    let a = run(&t, Some(&inv), Some(&day0(&inv)));
    assert_cause(
        &a,
        "X.cooling",
        "cl.exe 70 % of CPU time, link.exe 10 %, other 20 %; Compiling 100 %",
        "once: 5 min on 2026-10-02 10:00 UTC",
    );
}

#[test]
fn x_power_names_the_programs_of_the_episodes_at_a_power_limit() {
    let inv = cpu_inventory("cpu-i9-13900k", &[]);
    let mut t = intel_week();
    t.episodes.push(cause_episode(
        r(ResourceKind::CpuAll, ""),
        0,
        &[Tag::Pl1Limit],
        Workload::Build,
        &[("cl.exe", 0.9)],
    ));
    // An episode at the temperature limit only is not one of X.power's.
    t.episodes.push(cause_episode(
        r(ResourceKind::CpuAll, ""),
        1,
        &[Tag::ThermalLimit],
        Workload::Build,
        &[("other.exe", 1.0)],
    ));
    let a = run(&t, Some(&inv), Some(&day0(&inv)));
    assert_cause(
        &a,
        "X.power",
        "cl.exe 90 % of CPU time, other 10 %; Compiling 100 %",
        "once: 5 min on 2026-10-04 10:00 UTC",
    );
}

#[test]
fn game_cpu1t_names_the_game_whose_main_thread_limited_it() {
    let inv = cpu_inventory("cpu-i9-13900k", &[]);
    let mut t = intel_week();
    t.episodes.push(cause_episode(
        r(ResourceKind::Cpu1T, ""),
        0,
        &[],
        Workload::Game,
        &[("game.exe", 1.0)],
    ));
    // A main-thread episode of a build is not the game's.
    t.episodes.push(cause_episode(
        r(ResourceKind::Cpu1T, ""),
        1,
        &[],
        Workload::Build,
        &[("link.exe", 1.0)],
    ));
    let a = run(&t, Some(&inv), Some(&day0(&inv)));
    assert_cause(
        &a,
        "GAME.cpu1t",
        "game.exe 100 % of the busiest thread; Gaming 100 %",
        "once: 5 min on 2026-10-04 10:00 UTC",
    );
}

/// AR-01: AI.vramtaken named no holder of the graphics memory; its cause now lists them, the model's runtime among
/// them.
#[test]
fn ai_vramtaken_names_the_holders_of_the_graphics_memory() {
    let inv = inventory();
    let mut t = ai_week();
    // 249: the others hold more graphics memory than the model's part in system memory, so the item is given.
    if let Some(p) = t.ai_placement.as_mut() {
        p.offload = Some((11_000_000_000, 2_000_000_000));
    }
    t.episodes.push(cause_episode(
        r(ResourceKind::Vram, "1002:7550"),
        1,
        &[Tag::VramTaken],
        Workload::Ai,
        &[("ollama.exe", 0.7), ("game.exe", 0.2)],
    ));
    let a = run(&t, Some(&inv), Some(&day0(&inv)));
    assert_cause(
        &a,
        "AI.vramtaken",
        "ollama.exe 70 % of graphics memory, game.exe 20 %, other 10 %; Local AI 100 %",
        "once: 5 min on 2026-10-03 10:00 UTC",
    );
}

/// DEC-213 (BC-2956): AI.vramtaken's share counts the AI workload's seconds, so its cause takes the AI workload's
/// episodes only: a `vram_taken` episode labelled with gaming is not one of them.
#[test]
fn ai_vramtaken_takes_the_episodes_of_the_ai_workload_only() {
    let inv = inventory();
    let mut t = ai_week();
    if let Some(p) = t.ai_placement.as_mut() {
        p.offload = Some((11_000_000_000, 2_000_000_000));
    }
    t.episodes.push(cause_episode(
        r(ResourceKind::Vram, "1002:7550"),
        1,
        &[Tag::VramTaken],
        Workload::Ai,
        &[("ollama.exe", 0.7), ("game.exe", 0.2)],
    ));
    t.episodes.push(cause_episode(
        r(ResourceKind::Vram, "1002:7550"),
        2,
        &[Tag::VramTaken],
        Workload::Game,
        &[("game.exe", 0.9)],
    ));
    let a = run(&t, Some(&inv), Some(&day0(&inv)));
    assert_cause(
        &a,
        "AI.vramtaken",
        "ollama.exe 70 % of graphics memory, game.exe 20 %, other 10 %; Local AI 100 %",
        "once: 5 min on 2026-10-03 10:00 UTC",
    );
}

/// An item whose seconds no stored episode covers says so, and guesses no program.
#[test]
fn an_item_without_episodes_says_not_attributed() {
    let inv = cpu_inventory("cpu-i9-13900k", &[]);
    let a = run(&intel_week(), Some(&inv), Some(&day0(&inv)));
    assert_cause(
        &a,
        "X.power",
        "not attributed: no stored episode covers these seconds",
        "no episode stored",
    );
}
