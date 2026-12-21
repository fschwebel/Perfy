//! Explain traces (docs/design/analytics.md §12).

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use common::*;
use perfy_analyze::explain::explain;
use perfy_analyze::inventory::{ClassifierConfig, Inventory};
use perfy_analyze::label::{Mark, State};
use perfy_analyze::pipeline::classify;
use perfy_analyze::score::ResourceId;
use perfy_analyze::signals::{Missing, ProcessGpu, Source};
use perfy_model::frame::SampleFlags;
use perfy_model::status::ReasonCode;
use perfy_model::time::Timestamp;
use std::path::Path;

const GAME: u32 = 500;

/// F3's GPU-bound game second, with the Ryzen Master SDK unavailable.
fn gpu_bound(t: i64) -> perfy_analyze::SecondInput {
    let mut i = base(t);
    i.session.foreground = Some(key(GAME));
    i.session.game_mode = Some(true);
    i.cpu.busy = Some(0.25);
    i.cpu.busy_core = Some(0.3);
    i.cpu.sdk = None;
    i.unavailable = vec![(
        Source::RyzenMasterSdk,
        Missing::Unavailable(ReasonCode::BrokerNotRunning),
    )];
    add(
        &mut i,
        [on_dgpu(
            threaded(GAME, "game.exe", 6.0, 0.6, 0),
            ProcessGpu {
                util_3d: 0.97,
                local_bytes: 8 * GIB,
                ..ProcessGpu::default()
            },
        )],
    );
    i.frames = Some(frames(GAME, 8.3, 4.0, 8.0));
    if let Some(g) = i.gpus.first_mut() {
        g.util_3d = Some(0.98);
        g.board_power_w = Some(300.0);
    }
    i
}

fn inputs() -> Vec<perfy_analyze::SecondInput> {
    trace(90, gpu_bound)
}

#[test]
fn explain_matches_the_classified_label() {
    let inputs = inputs();
    let inv = Inventory::reference_machine();
    let cfg = ClassifierConfig::default();
    let (labels, _) = classify(&inputs, &inv, &cfg);
    let at = Timestamp::from_secs(70);
    let e = explain(&inputs, &inv, &cfg, at).expect("second in range");
    let label = labels.iter().find(|l| l.t == at).expect("label");
    assert_eq!(&e.label, label);
}

#[test]
fn explain_names_signals_thresholds_and_provenance() {
    let e = explain(
        &inputs(),
        &Inventory::reference_machine(),
        &ClassifierConfig::default(),
        Timestamp::from_secs(70),
    )
    .expect("second in range");
    let gpu = e
        .resources
        .iter()
        .find(|r| r.resource == ResourceId::gpu(0))
        .expect("GPU explained");
    assert!(gpu.on);
    let g = gpu
        .terms
        .iter()
        .find(|t| t.signal.starts_with("g ="))
        .expect("g term");
    assert_eq!(g.provenance.tag(), "[MS]");
    assert_eq!((g.lo, g.hi), (0.85, 0.97));
    assert!(
        e.workload_rule
            .as_deref()
            .is_some_and(|r| r.contains("Game Mode"))
    );
    let cpu_1t = e
        .resources
        .iter()
        .find(|r| r.resource == ResourceId::CPU_1T)
        .expect("CPU_1T explained");
    assert!(cpu_1t.marks.is_empty() || cpu_1t.marks.contains(&Mark::Suppressed));
    assert_eq!(
        e.missing_sources,
        vec![(
            Source::RyzenMasterSdk,
            Missing::Unavailable(ReasonCode::BrokerNotRunning)
        )]
    );
}

#[test]
fn explain_of_an_idle_second_shows_the_gate() {
    let inputs = trace(20, base);
    let e = explain(
        &inputs,
        &Inventory::reference_machine(),
        &ClassifierConfig::default(),
        Timestamp::from_secs(10),
    )
    .expect("second in range");
    assert_eq!(e.label.state, State::Idle);
    assert!(!e.active);
    assert!(e.gate.iter().all(|g| !g.holds));
    assert!(e.gate.iter().any(|g| g.condition.starts_with("busy 0.02")));
}

#[test]
fn explain_outside_the_frames_is_none() {
    let e = explain(
        &inputs(),
        &Inventory::reference_machine(),
        &ClassifierConfig::default(),
        Timestamp::from_secs(500),
    );
    assert!(e.is_none());
}

#[test]
fn explain_rendering_is_stable() {
    let e = explain(
        &inputs(),
        &Inventory::reference_machine(),
        &ClassifierConfig::default(),
        Timestamp::from_secs(70),
    )
    .expect("second in range");
    let golden = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/golden/explain-f3.txt");
    perfy_testkit::golden::assert_text(&golden, &e.render());
}

/// The trace is worded for a user: resources, states, reasons and workloads by the UI glossary's display names,
/// no classifier code, indexed code (`GPU[0]`), Debug form (`Some(..)`) or source reason enum name.
#[test]
fn the_trace_uses_display_names_not_codes() {
    let e = explain(
        &inputs(),
        &Inventory::reference_machine(),
        &ClassifierConfig::default(),
        Timestamp::from_secs(70),
    )
    .expect("second in range");
    let text = e.render();
    for code in [
        "LIMITED",
        "DOMINANT_MAX",
        "GAME",
        "CPU_ALL",
        "CPU_1T",
        "MEM_BW",
        "COMMIT",
        "ACTIVE",
        "GPU[",
        "VRAM[",
        "DISK[",
        "NET[",
        "Some(",
        "None",
        "BrokerNotRunning",
        " ON ",
        " OFF ",
    ] {
        assert!(!text.contains(code), "{code} in {text}");
    }
    for words in [
        "state Limited, dominant GPU 0, reason highest score",
        "workload Gaming",
        "CPU (single thread): ",
        "Memory bandwidth: ",
        "top processes on GPU 0: ",
    ] {
        assert!(text.contains(words), "{words} not in {text}");
    }
}

#[test]
fn display_names_follow_the_ui_glossary() {
    use perfy_analyze::explain::{
        kind_text, reason_text, resource_text, state_text, workload_text,
    };
    use perfy_analyze::label::{LabelReason, State};
    use perfy_analyze::score::{ResourceId, ResourceKind};
    use perfy_analyze::workload::Workload;
    assert_eq!(kind_text(ResourceKind::Commit), "Commit charge");
    assert_eq!(resource_text(ResourceId::CPU_1T), "CPU (single thread)");
    assert_eq!(
        resource_text(ResourceId {
            kind: ResourceKind::Net,
            index: 1
        }),
        "Network 1"
    );
    assert_eq!(state_text(State::Capped), "Capped");
    // LE-22: the window's name of UNCONSTRAINED (c64091ee), not "Unconstrained".
    assert_eq!(state_text(State::Unconstrained), "Not limited");
    assert_eq!(reason_text(LabelReason::CappedVsync), "vsync");
    assert_eq!(workload_text(Workload::Vm), "Virtual machine");
    assert_eq!(
        workload_text(Workload::Build),
        "Compiling",
        "item 447: as every page names it"
    );
}

/// Item 116 (BC-3419): a source whose series gave no usable value is named with what its samples carried over the
/// 300 s Explain recomputes. SOURCE_ERROR is worded for both of its causes, a failed read and a source that is absent
/// (the Ryzen Master SDK not installed beside the broker, a source turned off), never as errors alone (116-tests-3,
/// BC-2750: "source errors" for a calm absence); a cause that is the source's state names where the window shows it.
/// A source without a stored reading says so.
#[test]
fn a_source_without_a_usable_reading_is_named_with_its_state() {
    let mut i = gpu_bound(70);
    i.unavailable = vec![
        (
            Source::RyzenMasterSdk,
            Missing::NoReading(SampleFlags::SOURCE_ERROR),
        ),
        (Source::Agent, Missing::NoReading(SampleFlags::STALE)),
        (Source::PdhGpu, Missing::NoReading(SampleFlags::IMPLAUSIBLE)),
        (
            Source::Nvml,
            Missing::NoReading(
                SampleFlags::SOURCE_ERROR
                    .with(SampleFlags::STALE)
                    .with(SampleFlags::IMPLAUSIBLE),
            ),
        ),
        (Source::AmdSmn, Missing::NotStored),
    ];
    let mut inputs = inputs();
    inputs[70] = i;
    let text = explain(
        &inputs,
        &Inventory::reference_machine(),
        &ClassifierConfig::default(),
        Timestamp::from_secs(70),
    )
    .expect("second in range")
    .render();
    let lines: Vec<&str> = text
        .lines()
        .filter(|l| l.starts_with("missing source"))
        .collect();
    assert_eq!(
        lines,
        [
            "missing source: Ryzen Master SDK (no usable reading in the last 300 s: it was not available or reported \
             errors; About, Sources says its current state)",
            "missing source: agent (no usable reading in the last 300 s: it sent no new reading; About, Sources says \
             its current state)",
            "missing source: PDH GPU counters (no usable reading in the last 300 s: it gave implausible readings)",
            "missing source: NVML (no usable reading in the last 300 s: it was not available or reported errors, sent \
             no new reading and gave implausible readings; About, Sources says its current state)",
            "missing source: AMD SMN reads (PawnIO) (no reading of it is stored for this range; About, Sources says \
             its current state)",
        ]
    );
}
