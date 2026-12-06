//! F10d, a frame limiter that spin-waits (SPIN-CAP, DEC-150; analytics.md §7.2). Built from the statistics of the
//! calibration evidence docs/dev/runs/calibration-2026-10-14-game.md (43 min of a game capped at 60 fps on a 60 Hz
//! display): frame time p50 16.7 ms, p10 16.6 ms, p90 17.6 ms, CPU busy 16.5 ms per frame, CPU wait 0.1 ms, GPU
//! busy 14.4 ms, sync interval 0, present mode 3 (hardware independent flip), no dropped frames. Synthetic: the
//! store keeps per-second medians only, so the trace repeats a 20 s pattern with those percentiles instead of
//! replaying the recorded hour.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use common::traces::{
    F10D_SECONDS as SECONDS, f10d as evidence_trace, f10d_frame_ms as pattern, main_thread_second,
    spin_second,
};
use common::*;
use perfy_analyze::SecondInput;
use perfy_analyze::inventory::{ClassifierConfig, DisplayInfo, Inventory};
use perfy_analyze::label::{LabelReason, SPIN_RUN_SECONDS, State};
use perfy_analyze::pipeline::{TickLabel, classify};
use perfy_analyze::score::ResourceId;
use perfy_analyze::workload::Workload;

fn run_on(inputs: &[SecondInput], refresh_hz: f64) -> Vec<TickLabel> {
    let mut inv = Inventory::reference_machine();
    inv.displays = vec![Some(DisplayInfo {
        refresh_hz,
        vrr: false,
    })];
    classify(inputs, &inv, &ClassifierConfig::default()).0
}

fn game(labels: &[TickLabel]) -> Vec<&TickLabel> {
    labels
        .iter()
        .filter(|l| l.workload == Some(Workload::Game))
        .collect()
}

fn spin_capped(l: &TickLabel) -> bool {
    l.state == State::Capped && l.reason == Some(LabelReason::CappedSpin)
}

fn share(labels: &[&TickLabel], f: impl Fn(&TickLabel) -> bool) -> f64 {
    labels.iter().filter(|l| f(l)).count() as f64 / labels.len().max(1) as f64
}

fn median(mut v: Vec<f64>) -> f64 {
    v.sort_by(f64::total_cmp);
    v.get(v.len() / 2).copied().unwrap_or(f64::NAN)
}

#[test]
fn the_fixture_has_the_statistics_of_the_evidence() {
    let mut f: Vec<f64> = (0..SECONDS).map(pattern).collect();
    f.sort_by(f64::total_cmp);
    let rank = |p: f64| f[((p * f.len() as f64).ceil() as usize).max(1) - 1];
    assert_eq!((rank(0.1), rank(0.5), rank(0.9)), (16.6, 16.7, 17.6));
}

/// Nearly all GAME seconds are CAPPED by the spin-waiting limiter: every second pinned to 16.7 ms after the first
/// 10 s run; the excursions at 17.6 ms (the frames missed the cap) are not CAPPED_SPIN. Before SPIN-CAP 53 % of the
/// recorded hour was CPU 1 thread.
#[test]
fn the_evidence_game_is_capped_by_its_spin_waiting_limiter() {
    let inputs = evidence_trace();
    let labels = run_on(&inputs, 60.0);
    let game = game(&labels);
    assert!(game.len() as i64 >= SECONDS - 30, "GAME {} s", game.len());
    let capped = share(&game, spin_capped);
    assert!(capped >= 0.8, "CAPPED_SPIN {capped:.3}");
    let cpu_1t = share(&game, |l| l.dominant == Some(ResourceId::CPU_1T));
    assert!(cpu_1t <= 0.05, "CPU_1T {cpu_1t:.3}");
    let pinned_missed: Vec<i64> = labels
        .iter()
        .zip(&inputs)
        .skip(SPIN_RUN_SECONDS + 20)
        .filter(|(l, i)| i.frames.and_then(|f| f.frame_ms) != Some(17.6) && !spin_capped(l))
        .map(|(l, _)| l.t.micros() / 1_000_000)
        .collect();
    assert!(
        pinned_missed.is_empty(),
        "pinned but not capped: {pinned_missed:?}"
    );
}

/// N3S-F02: the excursion seconds of the run (a frame time that missed the cap) are excluded from the CPU and the
/// dGPU like the pinned ones, so the CPU 1 thread share of the capped game stays far below GAME.cpu1t's 0.20 (before:
/// 396 of 2597 s, 15.2 %). They keep their own state: not CAPPED_SPIN.
#[test]
fn the_excursion_seconds_of_a_capped_game_do_not_count_as_cpu_1t() {
    let inputs = evidence_trace();
    let labels = run_on(&inputs, 60.0);
    let game = game(&labels);
    let cpu_1t = share(&game, |l| l.dominant == Some(ResourceId::CPU_1T));
    println!(
        "F10d: CPU_1T {:.4} ({} of {} s), CAPPED_SPIN {:.4}",
        cpu_1t,
        game.iter()
            .filter(|l| l.dominant == Some(ResourceId::CPU_1T))
            .count(),
        game.len(),
        share(&game, spin_capped)
    );
    assert!(cpu_1t < 0.05, "CPU_1T {cpu_1t:.4}");
    let excursions: Vec<&TickLabel> = labels
        .iter()
        .zip(&inputs)
        .skip(SPIN_RUN_SECONDS + 20)
        .filter(|(_, i)| i.frames.and_then(|f| f.frame_ms) == Some(17.6))
        .map(|(l, _)| l)
        .collect();
    assert!(!excursions.is_empty());
    for l in excursions {
        assert_ne!(l.dominant, Some(ResourceId::CPU_1T), "{l:?}");
        assert!(!spin_capped(l), "an excursion is not CAPPED_SPIN: {l:?}");
    }
}

/// The headroom of the capped seconds comes from the GPU busy share: 1 - 14.4 / 16.7, about 0.14.
#[test]
fn the_headroom_of_the_capped_seconds_is_the_gpus() {
    let labels = run_on(&evidence_trace(), 60.0);
    let h = median(
        labels
            .iter()
            .filter(|l| spin_capped(l))
            .filter_map(|l| l.headroom)
            .collect(),
    );
    assert!(
        (h - (1.0 - 14.4 / 16.7)).abs() < 0.005,
        "median headroom {h:.4}"
    );
}

/// The same game pinned at 60 fps on a 144 Hz display is CAPPED by its limiter (a common cap below the refresh).
#[test]
fn a_game_pinned_at_60_fps_on_a_144_hz_display_is_capped_by_its_limiter() {
    let labels = run_on(&evidence_trace(), 144.0);
    let game = game(&labels);
    let capped = share(&game, spin_capped);
    assert!(capped >= 0.8, "CAPPED_SPIN {capped:.3}");
}

/// A main-thread-bound game whose frame time varies around 16.7 ms (F4's busy CPU and light GPU) touches the 60 fps
/// period now and then but never holds it: it stays limited by one CPU thread.
#[test]
fn a_cpu_bound_game_with_a_varying_frame_time_stays_cpu_1t() {
    const VARYING: [f64; 10] = [15.4, 16.7, 18.1, 16.2, 17.4, 15.9, 16.7, 18.0, 15.6, 16.9];
    let inputs = trace(300, |t| {
        let mut i = main_thread_second(t, true, true);
        let f = VARYING[t.rem_euclid(10) as usize];
        if let Some(fr) = i.frames.as_mut() {
            fr.frame_ms = Some(f);
            fr.fps = Some(1000.0 / f);
            fr.cpu_busy_ms = Some(f * 0.975);
            fr.cpu_wait_ms = Some(0.1);
            fr.sync_interval = Some(0);
            fr.dropped = Some(0.0);
        }
        i
    });
    let labels = run_on(&inputs, 60.0);
    for l in labels.iter().skip(30) {
        assert_eq!(l.dominant, Some(ResourceId::CPU_1T), "{l:?}");
        assert_ne!(l.reason, Some(LabelReason::CappedSpin));
    }
}

/// A game held by vsync at 60 Hz (F10) is still CAPPED by vsync.
#[test]
fn a_vsync_capped_game_is_still_capped_by_vsync() {
    let labels = run_on(&traces::f10(), 60.0);
    for l in &labels {
        assert_eq!(
            (l.state, l.reason),
            (State::Capped, Some(LabelReason::CappedVsync)),
            "{l:?}"
        );
    }
}

/// N3S-F01: without a GPU busy time the spin-capped seconds store no headroom (the CPU's busy time is the spin,
/// not work) and Explain says so instead of "H from GPU busy".
#[test]
fn spin_capped_seconds_without_gpu_busy_store_no_headroom() {
    let inputs = trace(SECONDS.min(120), |t| {
        let mut i = spin_second(t, 1000.0 / 60.0);
        if let Some(fr) = i.frames.as_mut() {
            fr.gpu_busy_ms = None;
        }
        i
    });
    let mut inv = Inventory::reference_machine();
    inv.displays = vec![Some(DisplayInfo {
        refresh_hz: 60.0,
        vrr: false,
    })];
    let cfg = ClassifierConfig::default();
    let labels = classify(&inputs, &inv, &cfg).0;
    let spun: Vec<&TickLabel> = labels.iter().filter(|l| spin_capped(l)).collect();
    assert!(spun.len() > 50, "CAPPED_SPIN {} s", spun.len());
    assert!(
        spun.iter().all(|l| l.headroom.is_none()),
        "headroom {:?}",
        spun.iter().find_map(|l| l.headroom)
    );
    let at = spun.last().map(|l| l.t).expect("a spin-capped second");
    let text = perfy_analyze::explain::explain(&inputs, &inv, &cfg, at)
        .expect("second in range")
        .render();
    assert!(text.contains("H not measured (no GPU busy)"), "{text}");
    assert!(!text.contains("H from GPU busy"), "{text}");
}
