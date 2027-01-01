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
    // Item 387: the steps and the ceiling as the engine words them since items 382 and 385.
    d2.actions = vec![
        l(
            "Enable the EXPO profile in the BIOS. The first boot may train memory for several minutes: do not power off.",
        ),
        l(
            "Check in the BIOS that the memory controller runs at the memory clock (UCLK equal to MEMCLK, 1:1); if it \
             shows 2:1, set UCLK DIV1 MODE to UCLK equal to MEMCLK.",
        ),
        l("Run a dedicated memory stress test for several hours."),
        l(
            "Perfy cannot read the System log yet: for the next 14 days, check Event Viewer (Windows Logs, System) for \
             WHEA-Logger events 18, 19 or 47, Kernel-Power 41 or BugCheck 1001 that appear after the change; on any of \
             them, roll back to JEDEC (profile disabled).",
        ),
    ];
    d2.ceiling = Some(l(
        "Dual-channel memory moves at most 76.8 GB/s at 4800 MT/s and 96.0 GB/s at 6000 MT/s: up to 25 % more. \
         Programs limited by memory bandwidth gain at most that; local language models that run in system memory \
         come closest, and games and builds gain less.",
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
    // Item 387: the summary and the first steps as the engine words them (a BIOS older than the facts file's release
    // and a microcode below AMD's security fix: a Warning).
    d1.summary = l(
        "Update the BIOS: the BIOS is older than 1.B60 dated 2026-09-03, the newest release for this board in the \
         facts file (recorded on 2026-10-03), and the processor runs microcode 0xB404027, older than 0xB404035, the \
         first revision with AMD's security fixes AMD-SB-7055 (RDSEED) and AMD-SB-7033 (EntrySign). Confidence \
         medium: the BIOS date is read from the firmware and the microcode from Windows, and both are compared with the releases in the facts file; \
         a fact used comes with a caveat (see its evidence line).",
    );
    d1.evidence = vec![
        ev("inventory bios.version", "1.A50"),
        ev("inventory bios.date", "2025-02-14"),
        ev(
            "fact BIOS release known for this board",
            "at least 1.B60 dated 2026-09-03 existed on 2026-10-03; a newer one may exist (BIOS aggregator listing)",
        ),
    ];
    d1.actions = vec![
        l(
            "Confirm the newest BIOS for this board on the board vendor's support page (Perfy has no network access; \
             the facts file can be outdated).",
        ),
        l(
            "Read the release notes before flashing: BIOS updates are often one-way (many boards refuse to go back to \
             an older version), and a release can reset or remove settings.",
        ),
        l(
            "If BitLocker protects a drive, before flashing keep the BitLocker recovery key at hand and suspend \
             BitLocker for one reboot (Suspend-BitLocker -MountPoint C: -RebootCount 1 in an administrator \
             PowerShell).",
        ),
        l(
            "Flash the BIOS. The flash may reset the firmware TPM (AMD fTPM): the Windows Hello PIN may need to be set \
             up again.",
        ),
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
    d3.summary = l(
        "Resizable BAR is on: the BAR of the discrete GPU maps its whole VRAM. Confidence high: the BAR size is read \
         from the card's resources, and Windows reports which adapter is discrete.",
    );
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
    d8.summary = l(
        "1 machine PATH folder is writable by non-administrators, so any signed-in user can place DLLs there that a \
         SYSTEM or service process may load. Confidence high: the folder permissions are read from Windows.",
    );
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
    // Item 387: the idle time is the busier of the GPU and the processor's, as the engine words it since item 384.
    display.summary = l(
        "The frame rate was capped in 40 % of 16 h of gaming over 4 days, while the busier of the graphics card and \
         the processor was idle about 45 % of each frame: the game is held at about 60 frames per second by a frame \
         cap or vsync and the 60 Hz display; without them the PC could deliver at most about 109 frames per second. \
         Perfy is confident: the readings behind this were clear.",
    );
    display.evidence = vec![
        ev(
            "telemetry label.state",
            "frame rate capped 40 % of gaming time",
        ),
        ev(
            "telemetry label.headroom",
            "the busier of the GPU and the processor idle about 45 % of each frame (median of the capped time)",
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
        "medium cost: a display of 120 Hz or more with variable refresh at 3840x2160; the GPU has time to spare, so a GPU \
         purchase is not advised while this holds",
    ));
    display.notes = vec![l(
        "No GPU purchase is advised: the GPU is not what limits the frame rate.",
    )];
    display.ceiling = Some(l(
        "With a faster display: at most about 82 % more frames per second (1.82 ×), the most the idle time in each \
         frame allows; the processor may limit sooner.",
    ));
    let mut vram = item("GAME.vram", "VRAM spill", ItemState::Advised, "advised");
    vram.cost = Some(ItemCost::Free);
    vram.confidence = Some(ItemConfidence::High);
    vram.score = Some(0.031);
    // Item 387: without "graphics memory full" seconds the engine names the state "under pressure" (item 384).
    vram.summary = l(
        "Graphics memory (VRAM) was under pressure in 6.2 % of 16 h of gaming over 4 days, and the game's data \
         spilled to system memory in 2.1 %: the GPU then waits for the slower system memory, which shows as \
         stutter. Perfy is confident: the readings behind this were clear.",
    );
    vram.evidence = vec![
        ev(
            "telemetry label.role.vram",
            "graphics memory under pressure 6.2 % of gaming time",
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
    // Item 387: the summary, the data period's unit and the compiler-cache step as the engine words them.
    build.summary = l(
        "All CPU cores were busy and limited compiling in 70 % of 1.0 h of compiling over 2 days: the build used \
         the whole processor, as a parallel build is designed to. Perfy is not sure yet: there is too little data \
         for advice so far.",
    );
    build.evidence = vec![
        ev(
            "telemetry label.role.cpu_all",
            "all cores limited 70 % of compiling time",
        ),
        ev(
            "telemetry data period",
            "1.0 h of compiling in 4 builds on 2 days, 2026-10-03 to 2026-10-04",
        ),
    ];
    build.actions = vec![l(
        "Use a compiler cache for repeated builds (sccache, ccache or buildcache): none was among the programs with \
         5 % or more of the builds' CPU time, so Perfy cannot tell whether one is in use; skip this step if it is.",
    )];
    build.sources = vec![l(
        "fact cpu line-up: AMD product pages; AMD (Computex 2026); press, as of 2026-12-31, valid until 2027-03-31",
    )];
    build.notes = vec![l(
        "Purchase advice waits until Perfy has enough data on this workload.",
    )];
    // Item 387: the title, the summary, the steps and the note as the engine words them since items 385 and 386; the
    // times agree with the confidence reason (3 days with 10 min or more).
    let mut commit = item(
        "X.commit",
        "Commit limit nearly reached while RAM was free",
        ItemState::Advised,
        "advised",
    );
    commit.cost = Some(ItemCost::Free);
    commit.confidence = Some(ItemConfidence::High);
    commit.score = Some(0.098);
    commit.summary = l(
        "Windows' commit limit (RAM plus the page file) was nearly reached in 36 min of 3.0 h of use over 3 days \
         from 2026-10-02 to 2026-10-04 (by workload: local AI use 100 %); during that time the RAM itself did not \
         run short. When the limit is reached, programs can fail to get memory although the RAM is not full. \
         Confidence high: 3 days with at least 10 min near the limit.",
    );
    // DEC-206: the cause and the episodes first among the evidence lines, as the collector sends them.
    commit.evidence = vec![
        ev(
            perfy_wire::advice::EVIDENCE_CAUSE,
            "model-runner.exe 64 % of the commit charge, unattributed 9 %; Local AI 100 %",
        ),
        ev(
            perfy_wire::advice::EVIDENCE_WHEN,
            "3 times on 3 days, 36 min in all; longest 14 min on 2026-10-02 21:12 UTC",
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
    commit.actions = vec![
        l(
            "Apply the page file fix of the Commit pressure check: it sizes the page file from the last 7 days.",
        ),
        l(
            "When commit nears the limit, close or restart the programs that hold the most of it (the item's Cause \
             line names them); for a local AI runtime, unload the models you are not using.",
        ),
    ];
    commit.notes = vec![l(
        "No RAM purchase: more RAM would also raise the commit limit, but a larger page file raises it for free \
         while the RAM is not full.",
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
