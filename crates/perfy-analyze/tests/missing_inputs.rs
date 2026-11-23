//! A missing input never counts as zero load (docs/design/analytics.md §1; LV-03, BC-2820): a second the idle
//! gate cannot judge is unlabelled and a gap for the classifier, and a score whose gate input is missing drops
//! its term.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use common::*;
use perfy_analyze::explain::explain;
use perfy_analyze::inventory::{ClassifierConfig, Inventory};
use perfy_analyze::label::State;
use perfy_analyze::pipeline::{PROCESS_IDLE_GRID_US, TickLabel, judged};
use perfy_analyze::record;
use perfy_analyze::score::ResourceId;
use perfy_model::time::Timestamp;

fn at(labels: &[TickLabel], secs: i64) -> &TickLabel {
    labels
        .iter()
        .find(|l| l.t == Timestamp::from_secs(secs))
        .expect("label at this second")
}

/// The audit's case: the three stalled seconds of a build store no label value; before LV-03 they were stored
/// as IDLE with confidence 0.
#[test]
fn a_stalled_second_stores_no_label() {
    let (labels, _) = run(&traces::build_with_stall());
    for t in 60..63 {
        let l = at(&labels, t);
        assert!(!l.is_labelled(), "second {t}: {l:?}");
        assert!(record::values(l, &[]).is_empty(), "second {t}");
    }
    assert_eq!(at(&labels, 59).state, State::Limited);
    assert!(!record::values(at(&labels, 59), &[]).is_empty());
}

/// An all-core build with `stall` seconds stalled from 60 s on ([`traces::stalled_second`]).
fn build_with_stall_of(stall: i64) -> Vec<perfy_analyze::signals::SecondInput> {
    trace(120, |t| {
        if (60..60 + stall).contains(&t) {
            traces::stalled_second(t)
        } else {
            traces::all_core_second(t, true)
        }
    })
}

/// LV-SR-03: a short stall under load leaves the limit as it was. Its seconds are missing scores, not a gap, so the
/// build is LIMITED again from the first second after it; before, the gap reset dropped the hysteresis and the
/// next 2 s were UNCONSTRAINED. One CPU_ALL episode spans the build.
#[test]
fn a_short_stall_keeps_the_limit_of_a_build() {
    for stall in [1, 3] {
        let (labels, episodes) = run(&build_with_stall_of(stall));
        for t in 60..60 + stall {
            assert!(!at(&labels, t).is_labelled(), "stall {stall}, second {t}");
        }
        for t in 60 + stall..60 + stall + 3 {
            let l = at(&labels, t);
            assert_eq!(l.state, State::Limited, "stall {stall}, second {t}: {l:?}");
            assert_eq!(
                l.dominant,
                Some(ResourceId::CPU_ALL),
                "stall {stall}, second {t}"
            );
        }
        let cpu: Vec<_> = episodes
            .iter()
            .filter(|e| e.resource == ResourceId::CPU_ALL)
            .collect();
        assert_eq!(cpu.len(), 1, "stall {stall}: {cpu:?}");
    }
}

/// LV-SR-03: a limit held by hysteresis (CPU_ALL S .41 after a busy start, between the OFF threshold .4 and onset
/// .6) holds across a short stall, as across missing scores; a stall of 5 s leaves the smoothing window of its third
/// second without a score, which ends the limit as a missing score does; after a stall longer than the smoothing
/// window the classifier restarts as after a gap. Either way the same load no longer turns the limit on.
#[test]
fn a_held_limit_survives_a_short_stall_and_restarts_after_a_long_one() {
    let after = |stall: i64| {
        let inputs = trace(120, |t| {
            if t < 60 {
                traces::all_core_second(t, true)
            } else if t < 60 + stall {
                traces::stalled_second(t)
            } else {
                let mut i = traces::all_core_second(t, true);
                i.cpu.busy = Some(0.87);
                i.cpu.busy_core = Some(0.87);
                i.cpu.ready_threads = Some(0.0);
                i
            }
        });
        at(&run(&inputs).0, 100).state
    };
    assert_eq!(after(3), State::Limited);
    let short = i64::from(perfy_analyze::pipeline::SHORT_STALL_SECONDS);
    assert_eq!(after(short), State::Unconstrained);
    assert_eq!(after(short + 1), State::Unconstrained);
}

/// A stall longer than the smoothing window is a gap, as seconds the online classifier dropped: the labels and
/// episodes of the other seconds are those of the same trace without the stalled seconds (before LV-03 they counted
/// as IDLE, raw S = 0).
#[test]
fn a_long_stall_is_the_same_gap_as_dropped_seconds() {
    let stall = i64::from(perfy_analyze::pipeline::SHORT_STALL_SECONDS) + 1;
    let with = build_with_stall_of(stall);
    let without: Vec<_> = with
        .iter()
        .filter(|i| !(60..60 + stall).contains(&(i.t.micros() / 1_000_000)))
        .cloned()
        .collect();
    let (labels, episodes) = run(&with);
    let (expected, expected_episodes) = run(&without);
    let labelled: Vec<TickLabel> = labels.into_iter().filter(|l| l.is_labelled()).collect();
    assert_eq!(labelled, expected);
    assert_eq!(episodes, expected_episodes);
}

/// Without CPU inputs a second that another input makes ACTIVE keeps its label.
#[test]
fn a_second_without_cpu_inputs_is_labelled_when_another_input_is_active() {
    let mut i = traces::stalled_second(10);
    i.gpus = base(10).gpus;
    if let Some(g) = i.gpus.first_mut() {
        g.util_3d = Some(0.9);
        g.util = Some(0.9);
    }
    assert!(!judged(&i));
    let (labels, _) = run(&[i]);
    assert!(labels[0].is_labelled(), "{:?}", labels[0]);
}

/// LV-SR-01: the store keeps an IDLE second's process rows on the 10 s grid only, and the classifier gets what the
/// store keeps, live and in a relabel, with the section marked as thinned. On a PC without per-CPU busy time an idle
/// desktop then had a process section in 1 second of 10; the thinned mark lets the gate judge the 9 others. Before
/// the fix 30 of these 300 seconds were labelled.
#[test]
fn an_idle_pc_without_busy_time_keeps_a_label_off_the_process_grid() {
    let thinned: Vec<_> = traces::f1()
        .into_iter()
        .map(|mut i| {
            i.cpu.busy = None;
            i.cpu.busy_core = None;
            if i.t.micros().rem_euclid(PROCESS_IDLE_GRID_US) != 0 {
                i.processes = None;
                i.other = None;
                i.processes_thinned = true;
            }
            i
        })
        .collect();
    assert!(thinned.iter().filter(|i| i.processes.is_some()).count() == 30);
    let (labels, _) = run(&thinned);
    assert_eq!(labels.iter().filter(|l| l.is_labelled()).count(), 300);
    assert!(
        labels.iter().all(|l| l.state == State::Idle),
        "an idle desktop"
    );
}

/// The stall rule holds off the grid too: a second without CPU inputs and without a process section, not thinned by
/// the store, stays unlabelled wherever it lies.
#[test]
fn a_stall_off_the_process_grid_is_still_unlabelled() {
    for t in [60, 61, 69] {
        let i = traces::stalled_second(t);
        assert!(!judged(&i), "second {t}");
    }
}

/// An all-core build whose seconds 61-63 (off the process grid) lose their CPU counters and their process section,
/// changed further by `stalled`.
fn build_with_partial_stall(
    stalled: impl Fn(&mut perfy_analyze::signals::SecondInput),
) -> Vec<perfy_analyze::signals::SecondInput> {
    trace(120, |t| {
        let mut i = traces::all_core_second(t, true);
        if (61..64).contains(&t) {
            i.cpu.busy = None;
            i.cpu.busy_core = None;
            i.processes = None;
            i.other = None;
            stalled(&mut i);
        }
        i
    })
}

/// RND-SR-01 (BC-2820): a stall keeps no label even when other inputs still arrive. Case (a): the CPU counters and
/// the process section are missing while disk and memory are read; case (b): the LV-03 audit stall with the readings
/// of an idle graphics card. With the other inputs standing in for the gate (345f1ebe) both were IDLE between
/// LIMITED seconds (confidence 0.71 and 0.17).
#[test]
fn a_stall_with_other_inputs_still_present_stays_unlabelled() {
    let disk_and_memory = build_with_partial_stall(|_| {});
    let idle_card = build_with_partial_stall(|i| {
        let gpus = std::mem::take(&mut i.gpus);
        *i = traces::stalled_second(i.t.micros() / 1_000_000);
        i.gpus = gpus;
    });
    for (case, trace) in [
        ("disk and memory", disk_and_memory),
        ("idle card", idle_card),
    ] {
        let (labels, _) = run(&trace);
        for t in 61..64 {
            assert!(
                !at(&labels, t).is_labelled(),
                "{case}, second {t}: {:?}",
                at(&labels, t)
            );
        }
        assert_eq!(
            at(&labels, 64).state,
            State::Limited,
            "{case}: the build after the stall"
        );
    }
}
/// A process section alone lets the gate judge the second: it is IDLE with a confidence above 0.
#[test]
fn a_second_with_processes_and_no_busy_time_is_judged() {
    let mut i = base(10);
    i.cpu.busy = None;
    assert!(judged(&i));
    let (labels, _) = run(&[i]);
    assert_eq!(labels[0].state, State::Idle);
    assert!(labels[0].is_labelled(), "{:?}", labels[0]);
}

/// CPU_1T's `(1 - ramp(u, .6, .8))` gates on CPU busy time: without it the term is dropped, not taken as an idle
/// CPU (BC-2820). Before, a saturated foreground thread without `u` gave CPU_1T S = 1.
#[test]
fn cpu_1t_is_not_scored_without_busy_time() {
    let trace = trace(30, |t| {
        let mut i = traces::main_thread_second(t, false, false);
        i.cpu.busy = None;
        i
    });
    let (labels, _) = run(&trace);
    for l in &labels {
        assert_eq!(l.smoothed_of(ResourceId::CPU_1T), None, "{l:?}");
        assert!(!l.is_on(ResourceId::CPU_1T), "{l:?}");
    }
}

/// Explain names why a stalled second has no label.
#[test]
fn explain_says_a_stalled_second_has_no_label() {
    let e = explain(
        &traces::build_with_stall(),
        &Inventory::reference_machine(),
        &ClassifierConfig::default(),
        Timestamp::from_secs(61),
    )
    .expect("the second is in the trace");
    assert!(!e.label.is_labelled());
    assert!(
        e.dominant_notes.iter().any(|n| n.starts_with("no label")),
        "{:?}",
        e.dominant_notes
    );
    // LV-SR-02: the trace leads with the no-label note, not with an IDLE state at confidence 0.
    let text = e.render();
    let first = text.lines().nth(1).unwrap_or_default();
    assert!(first.starts_with("state -, no label: "), "{text}");
    assert!(!text.contains("confidence 0.00"), "{text}");
    assert!(text.contains("idle gate: cannot judge"), "{text}");
}
