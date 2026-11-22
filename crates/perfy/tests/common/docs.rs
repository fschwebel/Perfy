//! Advice and Compare documents as the collector sends them (wire v2), for the page tests, the report goldens and
//! the screenshots. The values are generalised from a recorded week (advisor.md §3 and §6); one string carries
//! a bidirectional override, the way an inventory value or image name could.

#![allow(dead_code)]

use perfy_model::time::Timestamp;
use perfy_wire::advice::*;

/// 2026-10-04T12:00:00Z.
pub const AT: i64 = 1_791_115_200;

fn l(s: &str) -> Line {
    Line(s.to_owned())
}

fn ev(source: &str, value: &str) -> EvidenceLine {
    EvidenceLine {
        source: l(source),
        value: l(value),
    }
}

fn item(id: &str, title: &str, state: ItemState, state_text: &str) -> AdviceItem {
    AdviceItem {
        id: l(id),
        title: l(title),
        state,
        state_text: l(state_text),
        severity: None,
        cost: None,
        confidence: None,
        score: None,
        summary: Line::default(),
        evidence: Vec::new(),
        missing: Vec::new(),
        after: Vec::new(),
        actions: Vec::new(),
        purchase: None,
        ceiling: None,
        sources: Vec::new(),
        notes: Vec::new(),
    }
}

/// [`advice`] as on a PC whose memory runs below its rating (the gallery's and the README's, #205): the memory
/// profile is advised right after the BIOS update, as the engine words it, and no PATH folder is writable.
pub fn advice_with_expo() -> AdviceReply {
    let mut reply = advice();
    let mut d2 = item("D2", "Memory profile (EXPO)", ItemState::Advised, "advised");
    d2.severity = Some(ItemSeverity::Info);
    d2.cost = Some(ItemCost::Free);
    d2.confidence = Some(ItemConfidence::High);
    d2.summary = l(
        "Memory runs at 4800 MT/s; the modules are rated 6000 MT/s (EXPO). Confidence high: the speed the memory \
         runs at is read from the firmware, and its rating from the modules' part numbers.",
    );
    d2.evidence = vec![
        ev("inventory memory.0.part_number", "F5-6000J3040G32GX2-FX5"),
        ev("inventory memory.0.configured_speed", "4800 MT/s"),
        ev(
            "derived decoded memory.0.part_number",
            "G.Skill DDR5-6000 CL30, kit of 2 x 32 GB (EXPO)",
        ),
    ];
    d2.after = vec![l("D1")];
    d2.actions = vec![
        l(
            "Enable the EXPO profile in the BIOS. The first boot may train memory for several minutes: do not power off.",
        ),
        l(
            "Confirm in the BIOS that the memory controller runs at the memory clock (UCLK equal to MEMCLK, 1:1).",
        ),
        l("Run a dedicated memory stress test for several hours."),
    ];
    d2.ceiling = Some(l(
        "Dual-channel memory moves at most 76.8 GB/s at 4800 MT/s and 96.0 GB/s at 6000 MT/s: up to 25 % more; \
         programs that wait on memory gain at most that, local language models that run from system memory the \
         most, games and builds less.",
    ));
    reply.day0.retain(|i| i.id.0 != "D8");
    reply.day0.insert(1, d2);
    reply
}

pub fn advice() -> AdviceReply {
    let t = |s: i64| Timestamp::from_secs(AT + s);
    let mut d1 = item("D1", "BIOS update", ItemState::Advised, "advised");
    d1.severity = Some(ItemSeverity::Warning);
    d1.cost = Some(ItemCost::Free);
    d1.confidence = Some(ItemConfidence::Medium);
    d1.summary =
        l("The BIOS dated 2025-02-14 is older than the newest known release 1.B60 (2026-09-03).");
    d1.evidence = vec![
        ev("inventory bios.version", "1.A50"),
        ev("inventory bios.date", "2025-02-14"),
        ev(
            "fact newest BIOS",
            "1.B60 (AGESA 1.3.0.1d), BIOS aggregator listing, as of 2026-10-03",
        ),
    ];
    d1.actions = vec![
        l("Keep the BitLocker recovery key and suspend BitLocker for one reboot."),
        l("Update the BIOS from the board vendor's support page."),
    ];
    let mut d3 = item(
        "D3",
        "Smart Access Memory (Resizable BAR)",
        ItemState::Ok,
        "ok",
    );
    d3.severity = Some(ItemSeverity::Info);
    d3.cost = Some(ItemCost::Free);
    d3.confidence = Some(ItemConfidence::High);
    d3.summary = l("Resizable BAR is on: the discrete GPU maps 16 GiB.");
    d3.evidence = vec![ev("inventory gpu.1.bar_max", "16 GiB")];
    let mut d8 = item(
        "D8",
        "PATH folder permissions",
        ItemState::Advised,
        "advised",
    );
    d8.severity = Some(ItemSeverity::Warning);
    d8.cost = Some(ItemCost::Free);
    d8.confidence = Some(ItemConfidence::High);
    d8.summary = l("1 machine PATH folder is writable by non-administrators.");
    d8.evidence = vec![ev("inventory path.001.dir", "C:\\Tools\u{202e}nib")];
    d8.actions = vec![l(
        "Remove the write permission for non-administrators with icacls.",
    )];
    let mut d2 = item(
        "D2 stability watch",
        "Memory profile (EXPO), stability watch",
        ItemState::InsufficientEvidence,
        "insufficient evidence",
    );
    d2.severity = Some(ItemSeverity::Info);
    d2.cost = Some(ItemCost::Free);
    d2.summary = l("The System log is not read yet.");
    d2.missing = vec![l("System-log source (WHEA-Logger, Kernel-Power, BugCheck)")];

    let mut display = item(
        "GAME.display",
        "Frame rate is capped",
        ItemState::Advised,
        "advised",
    );
    display.cost = Some(ItemCost::Medium);
    display.confidence = Some(ItemConfidence::High);
    display.score = Some(0.102);
    // The telemetry items are worded as the engine words them since H1-13 (plain language, what was measured over
    // how much time, a bound, how sure Perfy is): no state codes, no formulas, no rule ids.
    display.summary = l(
        "The frame rate was capped in 40 % of 16 h of gaming over 4 days, while the GPU was idle about 45 % of each \
         frame: the display refresh or a frame cap set the pace, not the GPU. Perfy is confident: the readings \
         behind this were clear.",
    );
    display.evidence = vec![
        ev(
            "telemetry label.state",
            "frame rate capped 40 % of gaming time",
        ),
        ev(
            "telemetry label.headroom",
            "GPU idle about 45 % of each frame (median of the capped time)",
        ),
        ev(
            "telemetry workload_session.fps_p50",
            "median 60 frames per second over 4 sessions",
        ),
        ev("inventory display.0.mode", "3840x2160 60.00 Hz"),
        ev(
            "telemetry data period",
            "16 h of gaming in 4 sessions on 4 days, 2026-09-30 to 2026-10-04",
        ),
    ];
    display.purchase = Some(l(
        "medium cost: a display of ≥ 120 Hz with VRR at 3840x2160; the GPU has time to spare, so a GPU \
         purchase is not advised while this holds",
    ));
    display.notes = vec![l(
        "No GPU purchase is advised: the GPU is not what limits the frame rate.",
    )];
    display.ceiling = Some(l(
        "With a faster display: at most about 82 % more frames per second (1.82 ×), the most the GPU's idle time \
         allows; the processor may limit sooner.",
    ));
    let mut vram = item("GAME.vram", "VRAM spill", ItemState::Advised, "advised");
    vram.cost = Some(ItemCost::Free);
    vram.confidence = Some(ItemConfidence::High);
    vram.score = Some(0.031);
    vram.summary = l(
        "Graphics memory (VRAM) was full in 6.2 % of 16 h of gaming over 4 days, and the game's data spilled to \
         system memory in 2.1 %: the GPU then waits for the slower system memory, which shows as stutter. Perfy is \
         confident: the readings behind this were clear.",
    );
    vram.evidence = vec![
        ev(
            "telemetry label.role.vram",
            "graphics memory full 6.2 % of gaming time",
        ),
        ev(
            "telemetry label.tags",
            "spilled to system memory 2.1 % of gaming time",
        ),
        ev(
            "telemetry data period",
            "16 h of gaming in 4 sessions on 4 days, 2026-09-30 to 2026-10-04",
        ),
    ];
    vram.actions = vec![
        l(
            "Close programs that hold graphics memory before playing (a browser with many tabs, a second game or \
             launcher overlay, a local AI model).",
        ),
        l("Lower the texture quality or the resolution."),
    ];
    vram.purchase = Some(l(
        "high cost, only if the limit remains after the free fixes: a GPU of the 24 GB VRAM class: game.exe needs \
         about 17.4 GiB, its typical session peak of 15.1 GiB plus 15 % (now 15.8 GiB)",
    ));
    let mut build = item(
        "BUILD.cpu",
        "All-core CPU-bound builds",
        ItemState::EarlySignal,
        "early signal",
    );
    build.cost = Some(ItemCost::Free);
    build.confidence = Some(ItemConfidence::Low);
    build.score = Some(0.505);
    build.summary = l(
        "All CPU cores were busy and limited compiling in 70 % of 1.0 h of compiling over 2 days: the build used \
         the whole processor. Perfy is not sure yet: there is too little data for advice so far.",
    );
    build.evidence = vec![
        ev(
            "telemetry label.role.cpu_all",
            "all cores limited 70 % of compiling time",
        ),
        ev(
            "telemetry data period",
            "1.0 h of compiling in 4 sessions on 2 days, 2026-10-03 to 2026-10-04",
        ),
    ];
    build.actions = vec![l("Use a compiler cache (sccache) for repeated builds.")];
    build.sources = vec![l(
        "fact cpu line-up: AMD product pages; AMD (Computex 2026); press, as of 2026-10-03, valid until 2027-01-01",
    )];
    build.notes = vec![l(
        "Purchase advice waits until Perfy has enough data on this workload.",
    )];
    let mut commit = item(
        "X.commit",
        "Commit pressure without physical pressure",
        ItemState::Advised,
        "advised",
    );
    commit.cost = Some(ItemCost::Free);
    commit.confidence = Some(ItemConfidence::High);
    commit.score = Some(0.098);
    commit.summary = l(
        "Windows' commit limit (RAM plus the pagefile) was nearly reached in 20 % of 1.2 h of local AI use over 3 \
         days while memory itself never ran short: programs can fail to get memory or close, although the RAM is \
         not full. Perfy is confident: the readings behind this were clear.",
    );
    // DEC-206: the cause and the episodes first among the evidence lines, as the collector sends them.
    commit.evidence = vec![
        ev(
            perfy_wire::advice::EVIDENCE_CAUSE,
            "model-runner.exe 64 % of the commit charge, unattributed 9 %; Local AI 100 %",
        ),
        ev(
            perfy_wire::advice::EVIDENCE_WHEN,
            "12 times on 3 days; longest 41 s on 2026-10-02 21:12 UTC",
        ),
        ev(
            "telemetry label.role.commit",
            "commit near its limit 20 % of local AI use time",
        ),
        ev(
            "telemetry label.role.mem",
            "memory short 0 % of local AI use time",
        ),
    ];
    commit.after = vec![l("D4")];
    commit.actions = vec![l(
        "Apply the pagefile fix of the Commit pressure check: it sizes the pagefile from the last 7 days.",
    )];
    commit.notes = vec![l(
        "No RAM purchase: a full commit limit with free RAM is fixed by the pagefile, not by more RAM.",
    )];

    AdviceReply {
        at: t(0),
        inventory_at: Some(t(-3600)),
        from: t(-30 * 86_400),
        to: t(0),
        versions: vec![1],
        inputs: vec![
            l("inventory snapshot of 2026-10-04T11:00:00Z (212 items)"),
            l(
                "labels over the last 30 days: 75600 labelled active seconds on 6 days, 20 sessions, 9 episodes",
            ),
        ],
        day0: vec![d1, d8, d3, d2],
        workloads: vec![
            WorkloadBlock {
                workload: 2,
                sessions: 4,
                seconds: 57_600,
                days: 4,
                confidence: Some(0.82),
                minimum: Some(l("≥ 3 sessions and ≥ 3 h")),
                minimum_met: true,
                states: vec![
                    Share {
                        name: l("LIMITED"),
                        share: 0.406,
                    },
                    Share {
                        name: l("CAPPED"),
                        share: 0.4,
                    },
                ],
                limiters: vec![Share {
                    name: l("GPU 1002:7550"),
                    share: 0.3,
                }],
                fps_p50: Some(60.0),
                fps_p1: Some(41.0),
                items: vec![vram, display],
            },
            WorkloadBlock {
                workload: 3,
                sessions: 4,
                seconds: 3600,
                days: 2,
                confidence: Some(0.82),
                minimum: Some(l("≥ 10 builds or ≥ 2 h")),
                minimum_met: false,
                states: Vec::new(),
                limiters: vec![Share {
                    name: l("CPU_ALL"),
                    share: 0.7,
                }],
                fps_p50: None,
                fps_p1: None,
                items: vec![build],
            },
        ],
        cross: vec![commit],
        events: vec![
            EventLine {
                at: t(-2 * 86_400),
                kind: EventKind::Change,
                text: l("memory.0.configured_speed: 4800 MT/s -> 6000 MT/s"),
            },
            EventLine {
                at: t(-86_400),
                kind: EventKind::Run,
                text: l("cargo build -r: wall 93.5 s, CPU 2400.0 s, exit code 0"),
            },
        ],
    }
}

pub fn comparison() -> CompareReply {
    let t = |s: i64| Timestamp::from_secs(AT + s);
    let est = |n, mean, lo, hi| EstimateLine {
        n,
        mean,
        lo: Some(lo),
        hi: Some(hi),
    };
    CompareReply {
        filter: l("perfy run label \"build\""),
        a: SideLine {
            name: l("A"),
            from: t(-14 * 86_400),
            to: t(-7 * 86_400),
            units: 4,
            seconds: 1200,
        },
        b: SideLine {
            name: l("B"),
            from: t(-7 * 86_400),
            to: t(0),
            units: 4,
            seconds: 1200,
        },
        metrics: vec![MetricLine {
            name: l("wall time"),
            unit: l("s"),
            higher_better: Some(false),
            a: Some(est(4, 301.5, 300.5, 302.5)),
            b: Some(est(4, 275.5, 274.5, 276.5)),
            diff: Some(est(0, -26.0, -27.5, -24.5)),
        }],
        limiters: vec![LimiterPair {
            name: l("CPU_ALL"),
            a: 0.987,
            b: 0.987,
        }],
        warnings: vec![l("Classifier versions differ: [1] on A against [2] on B.")],
        not_checked: vec![l("coolant temperature (not measured)")],
    }
}
