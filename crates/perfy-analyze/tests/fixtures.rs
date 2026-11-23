//! Classifier fixtures F1-F15 (docs/design/analytics.md §13).
//!
//! Every fixture is synthetic until recorded traces exist (docs/dev/testing.md §5): the scenario runs S1-S7
//! that record F1-F3, F5-F7, F9-F11 happen in M10, F4 needs a real game session, and F8 is unsafe to produce.
//! Each fixture states its reason. Episode bounds are checked within ±2 samples (§13). The input traces are in
//! `common/traces.rs`, shared with the collector's offline = online test.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use common::*;
use perfy_analyze::inventory::{ClassifierConfig, Inventory};
use perfy_analyze::label::{ConfidenceClass, FrameVerdict, LabelReason, Mark, State, Tag, class};
use perfy_analyze::pipeline::{Episode, TickLabel};
use perfy_analyze::score::ResourceId;
use perfy_analyze::signals::{ANY_ADAPTER, GpuSignals, ProcessGpu, ProcessGpuMemory, SecondInput};
use perfy_analyze::workload::{Workload, presentmon_target};
use perfy_model::time::Timestamp;

fn near(actual: Timestamp, expected_secs: i64) -> bool {
    (actual.micros() / 1_000_000 - expected_secs).abs() <= 2
}

fn episodes_of(eps: &[Episode], r: ResourceId) -> Vec<&Episode> {
    eps.iter().filter(|e| e.resource == r).collect()
}

fn at(labels: &[TickLabel], secs: i64) -> &TickLabel {
    labels
        .iter()
        .find(|l| l.t == Timestamp::from_secs(secs))
        .expect("label at this second")
}

// F1 — recorded from S1 in M10; synthetic until then.
#[test]
fn f1_idle_with_a_two_second_burst() {
    let (labels, episodes) = run(&traces::f1());
    let unconstrained: Vec<i64> = labels
        .iter()
        .filter(|l| l.state != State::Idle)
        .map(|l| {
            assert_eq!(l.state, State::Unconstrained);
            l.t.micros() / 1_000_000
        })
        .collect();
    assert_eq!(unconstrained, [100, 101]);
    assert!(episodes.is_empty());
}

// F2 — recorded from S2 (`cargo build --release -j32` / MSBuild) in M10; synthetic until then.
#[test]
fn f2_compile_is_a_high_confidence_cpu_all_episode() {
    let (labels, episodes) = run(&traces::f2());
    let cpu = episodes_of(&episodes, ResourceId::CPU_ALL);
    assert_eq!(cpu.len(), 1, "{episodes:?}");
    let e = cpu[0];
    assert!(near(e.start, 30) && near(e.end, 330), "{e:?}");
    assert_eq!(class(e.confidence), ConfidenceClass::High);
    assert_eq!(e.workload, Some(Workload::Build));
    let cl = e
        .top
        .iter()
        .find(|s| s.image == "cl.exe")
        .expect("cl.exe listed");
    assert!((cl.share - 0.85).abs() < 0.03, "cl.exe share {}", cl.share);
    let l = at(&labels, 200);
    assert_eq!(l.dominant, Some(ResourceId::CPU_ALL));
    assert_eq!(l.workload, Some(Workload::Build));
}

// F2b — Game Mode parking needs a game running during a build; synthetic (impractical to record on purpose).
#[test]
fn f2b_parked_ccd_under_game_mode() {
    let (labels, _) = run(&traces::f2b());
    let l = at(&labels, 200);
    assert_eq!(l.dominant, Some(ResourceId::CPU_ALL));
    assert!(l.tags.contains(Tag::ParkedCcd), "{}", l.tags);
}

// F3 — recorded from S3a (GPU benchmark at 4K, vsync off) in M10; synthetic until then.
#[test]
fn f3_gpu_bound_game() {
    let (labels, episodes) = run(&traces::f3());
    let l = at(&labels, 60);
    assert_eq!(l.dominant, Some(ResourceId::gpu(0)));
    assert!(l.tags.contains(Tag::Power), "{}", l.tags);
    assert_eq!(class(l.confidence), ConfidenceClass::High);
    assert_eq!(l.workload, Some(Workload::Game));
    let e = episodes_of(&episodes, ResourceId::gpu(0));
    assert_eq!(e.len(), 1);
    let game = e[0]
        .top
        .iter()
        .find(|s| s.image == "game.exe")
        .expect("game listed");
    assert!(game.share >= 0.95, "game share {}", game.share);
}

// F3b — the values of a recorded live session (LUI-12, 2026-10-09); synthetic from those seconds. BC-311: the
// frames are GPU-bound (GPU busy .94 of F, CPU busy .37), so the saturated-looking render thread never makes
// CPU_1T the dominant, although both score 1 and the tie order puts CPU_1T first.
#[test]
fn f3b_gpu_bound_frames_with_a_spinning_render_thread_are_gpu() {
    let (labels, _) = run(&traces::f3b());
    let l = at(&labels, 30);
    assert_eq!(l.state, State::Limited);
    assert_eq!(l.dominant, Some(ResourceId::gpu(0)));
    assert!(l.is_on(ResourceId::CPU_1T), "CPU_1T stays in the ON-mask");
    assert!(l.marked(ResourceId::CPU_1T, Mark::Frames(FrameVerdict::GpuBound)));
}

// F4 — recorded when the user plays a main-thread-bound game; synthetic until then.
#[test]
fn f4_main_thread_bound_game() {
    let (labels, _) = run(&traces::f4());
    let l = at(&labels, 30);
    assert_eq!(l.dominant, Some(ResourceId::CPU_1T));
    assert_eq!(class(l.confidence), ConfidenceClass::High);
}

// F4b — F4 without PresentMon; synthetic (PresentMon is disabled on purpose).
#[test]
fn f4b_without_presentmon_is_medium() {
    let (labels, _) = run(&traces::f4b());
    let l = at(&labels, 30);
    assert_eq!(l.dominant, Some(ResourceId::CPU_1T));
    assert_eq!(class(l.confidence), ConfidenceClass::Medium);
}

// F4c — needs a game whose main thread lands on CCD1 with Game Mode off; synthetic until a session shows it.
#[test]
fn f4c_main_thread_on_ccd1_is_x3d_misplaced() {
    let (labels, _) = run(&traces::f4c());
    let l = at(&labels, 100);
    assert_eq!(l.workload, Some(Workload::Game));
    assert_eq!(l.dominant, Some(ResourceId::CPU_1T));
    assert!(l.tags.contains(Tag::X3dMisplaced), "{}", l.tags);
    assert!(!at(&labels, 20).tags.contains(Tag::X3dMisplaced));
}

// F4d — the V-Cache driver parks CCD1 while the game runs on CCD0 (X3D-PLACEMENT); synthetic.
#[test]
fn f4d_parked_ccd1_during_a_game_is_placed() {
    let (labels, _) = run(&traces::f4d());
    assert_eq!(at(&labels, 100).workload, Some(Workload::Game));
    assert!(
        labels.iter().all(|l| !l.tags.contains(Tag::X3dMisplaced)),
        "Game Mode off alone is not misplaced"
    );
}

// F4e — F4c on a part without a V-Cache CCD (symmetric L3s, or no L3 facts): the placement is unknown, no tag.
#[test]
fn f4e_symmetric_l3s_never_tag_x3d_misplaced() {
    let mut inv = Inventory::reference_machine();
    for c in &mut inv.ccds {
        c.vcache = false;
    }
    let (labels, _) =
        perfy_analyze::pipeline::classify(&traces::f4c(), &inv, &ClassifierConfig::default());
    assert_eq!(at(&labels, 100).workload, Some(Workload::Game));
    assert!(labels.iter().all(|l| !l.tags.contains(Tag::X3dMisplaced)));
}

// F4c with both CCDs read at 0 % busy: an idle CCD without V-Cache is not where the game runs.
#[test]
fn f4c_with_both_ccds_idle_is_not_x3d_misplaced() {
    let inputs: Vec<_> = traces::f4c()
        .into_iter()
        .map(|mut i| {
            i.cpu.ccd_busy = vec![0.0, 0.0];
            i
        })
        .collect();
    let (labels, _) = run(&inputs);
    assert_eq!(at(&labels, 100).workload, Some(Workload::Game));
    assert!(labels.iter().all(|l| !l.tags.contains(Tag::X3dMisplaced)));
}

// F5 — recorded from S5 (memory stress) in M10; synthetic until then.
#[test]
fn f5_vm_ram_pressure() {
    let (labels, _) = run(&traces::f5());
    let l = at(&labels, 60);
    assert_eq!(l.dominant, Some(ResourceId::MEM));
    for tag in [Tag::Paging, Tag::CompressionGrowth, Tag::CommitHigh] {
        assert!(l.tags.contains(tag), "{tag:?} missing from {}", l.tags);
    }
    assert_eq!(class(l.confidence), ConfidenceClass::High);
    assert!(l.is_on(ResourceId::disk(0)));
    assert!(l.marked(ResourceId::disk(0), Mark::CausedBy(ResourceId::MEM)));
}

// F5b — commit-only pressure; recorded when a session produces it, synthetic until then.
#[test]
fn f5b_commit_only() {
    let (labels, _) = run(&traces::f5b());
    let l = at(&labels, 30);
    assert_eq!(l.state, State::Limited);
    assert_eq!(l.on, vec![ResourceId::COMMIT]);
    assert_eq!(l.dominant, Some(ResourceId::COMMIT));
}

// F6 — recorded from S6 (sequential write to the SMR HDD) in M10; synthetic until then.
#[test]
fn f6_smr_copy() {
    let (labels, episodes) = run(&traces::f6());
    let d = episodes_of(&episodes, ResourceId::disk(1));
    assert_eq!(d.len(), 1, "{episodes:?}");
    assert!(near(d[0].start, 0) && near(d[0].end, 600), "{:?}", d[0]);
    assert!(d[0].tags.contains(Tag::SmrCliff));
    let first = labels
        .iter()
        .find(|l| l.tags.contains(Tag::SmrCliff))
        .map(|l| l.t.micros() / 1_000_000);
    assert!(first.is_some_and(|s| (76..=84).contains(&s)), "{first:?}");
}

// F7 — recorded from S7 (all-core AVX-512 for 120 s) in M10; synthetic until then.
#[test]
fn f7_power_limit_with_and_without_the_sdk() {
    let (labels, _) = run(&traces::f7());
    let l = at(&labels, 60);
    assert_eq!(l.dominant, Some(ResourceId::CPU_ALL));
    assert!(l.tags.contains(Tag::PptLimit));
    assert!(!l.tags.contains(Tag::TdcLimit) && !l.tags.contains(Tag::EdcLimit));
    let (labels, _) = run(&traces::f7_without_sdk());
    let l = at(&labels, 60);
    assert_eq!(l.dominant, Some(ResourceId::CPU_ALL));
    assert!(l.tags.contains(Tag::ProbablePowerLimit), "{}", l.tags);
    assert!(!l.tags.contains(Tag::PptLimit));
}

// F8 — ScenarioBuilder-style synthetic input: holding Tctl at 95 °C is unsafe to produce.
#[test]
fn f8_thermal_limit_and_clock_deficit() {
    let (labels, _) = run(&traces::f8());
    let l = at(&labels, 100);
    assert_eq!(l.dominant, Some(ResourceId::CPU_ALL));
    assert!(l.tags.contains(Tag::ThermalLimit) && l.tags.contains(Tag::ClockDeficit));
    assert!(!l.tags.contains(Tag::PptLimit));
}

// COOLING-REF (DEC-152) — ScenarioBuilder-style like F8 (holding Tctl at 95 °C is unsafe to produce): the clock at
// the limit against the clock of the run's first 10 s.
#[test]
fn cooling_a_well_cooled_cpu_at_its_limit_keeps_its_clock() {
    let (labels, _) = run(&traces::cooling(|_| Some(5400.0)));
    let l = at(&labels, 100);
    assert!(l.tags.contains(Tag::ThermalLimit), "{}", l.tags);
    assert!(!l.tags.contains(Tag::ClockDeficit), "{}", l.tags);
}

#[test]
fn cooling_a_weak_cooler_loses_ten_percent_at_its_limit() {
    let (labels, _) = run(&traces::cooling(|t| {
        Some(if t < 15 { 5400.0 } else { 4800.0 })
    }));
    let l = at(&labels, 100);
    assert!(
        l.tags.contains(Tag::ThermalLimit) && l.tags.contains(Tag::ClockDeficit),
        "{}",
        l.tags
    );
}

/// A documented limitation: a run that starts hot (its first seconds already slow) has a lower reference, so a later
/// loss counts less (4.7 against 4.9 GHz is no deficit); the advice's learned cool-start clock covers it.
#[test]
fn cooling_a_run_that_starts_hot_has_a_smaller_deficit() {
    let (labels, _) = run(&traces::cooling(|t| {
        Some(if t < 15 { 4900.0 } else { 4700.0 })
    }));
    let l = at(&labels, 100);
    assert!(l.tags.contains(Tag::ThermalLimit));
    assert!(!l.tags.contains(Tag::ClockDeficit), "{}", l.tags);
}

fn no_deficit(clock: impl Fn(i64) -> Option<f64>) {
    let (labels, _) = run(&traces::cooling(clock));
    assert!(labels.iter().all(|l| !l.tags.contains(Tag::ClockDeficit)));
    assert!(at(&labels, 100).tags.contains(Tag::ThermalLimit));
}

#[test]
fn cooling_without_a_clock_reading_sets_no_deficit() {
    no_deficit(|_| None);
    no_deficit(|_| Some(f64::NAN));
    no_deficit(|t| (t < 15).then_some(5400.0));
}

// F9 — recorded from S4 (LLM > 16 GB, full offload) in M10; the in-game variant is ScenarioBuilder-style
// (VRAM spill inside a game is impractical to produce on purpose).
#[test]
fn f9_vram_spill() {
    let (labels, _) = run(&traces::f9());
    let l = at(&labels, 150);
    assert_eq!(l.dominant, Some(ResourceId::vram(0)));
    assert!(
        l.tags.contains(Tag::Spill) && l.tags.contains(Tag::Stutter),
        "{}",
        l.tags
    );
    assert!(!l.is_on(ResourceId::gpu(0)));
}

/// §5.3, §8 e: the spill marks the GPU as caused by its VRAM; non-local growth under 2 % of the card is no spill;
/// evictions that rise are a spill without any growth.
#[test]
fn f9_vram_evidence_reads_the_growth_and_the_evictions() {
    let (labels, _) = run(&traces::f9());
    assert!(at(&labels, 150).marked(ResourceId::gpu(0), Mark::CausedBy(ResourceId::vram(0))));
    let with_game = |gib: &dyn Fn(i64) -> f64, evicted: &dyn Fn(i64) -> Option<u64>| {
        let inputs = trace(180, |t| {
            let mut i = traces::spill_second(t);
            if let Some(g) = i
                .processes
                .as_mut()
                .and_then(|p| p.iter_mut().find(|p| p.key == key(traces::GAME)))
                .and_then(|p| p.gpu.first_mut())
            {
                g.nonlocal_bytes = (gib(t) * GIB as f64) as u64;
            }
            if let Some(g) = i.gpus.first_mut() {
                g.evicted_bytes_total = evicted(t);
            }
            i
        });
        let l = at(&run(&inputs).0, 150).clone();
        (
            l.tags.contains(Tag::Spill),
            l.marked(ResourceId::gpu(0), Mark::CausedBy(ResourceId::vram(0))),
        )
    };
    let small_growth = |t: i64| if t < 60 { 0.4 } else { 0.5 };
    assert!(!with_game(&small_growth, &|_| None).0, "0.1 GiB of 16 GiB");
    // Growth under 2 % that goes on while the frames stutter is a spill.
    let creeping = |t: i64| 0.4 + 0.001 * t as f64;
    assert!(with_game(&creeping, &|_| None).0, "growth with stutter");
    // Evictions that rise are a spill; without a non-local share of 2 % the GPU is not marked as caused by VRAM.
    let steady = |_| 0.4;
    let rising = |t: i64| Some(u64::try_from(t).unwrap_or(0) * GIB);
    assert_eq!(
        with_game(&steady, &rising),
        (true, false),
        "evictions rising"
    );
}

/// BC-471: the game is missing from the stored rows for 3 s (the store keeps the top rows); the spill's non-local
/// baseline is kept, so the spill still holds when its rows return.
#[test]
fn f9_spill_survives_seconds_without_the_games_row() {
    let mut inputs = traces::f9();
    for i in inputs.iter_mut().skip(100).take(3) {
        if let Some(p) = i.processes.as_mut() {
            p.retain(|p| p.key != common::key(common::traces::GAME));
        }
    }
    let (labels, _) = run(&inputs);
    let l = at(&labels, 150);
    assert!(l.tags.contains(Tag::Spill), "{}", l.tags);
    assert_eq!(l.dominant, Some(ResourceId::vram(0)));
}

/// Item 368 (BC-3067): the game already spills when the collector starts (2.6 GiB of non-local memory from its first
/// second), frees it at a level change (0.4 GiB from 60 s to 89 s, 30 s) and spills again from 90 s. The baseline is
/// the lowest level held since the game became the top GPU process, so the spill holds once its usage is back up;
/// with a baseline over its first 30 s (2.6 GiB) the spill stayed unseen while the game ran.
#[test]
fn f9_a_spill_under_way_at_the_collectors_start_is_seen_after_it_drops() {
    let inputs = trace(180, |t| {
        let mut i = traces::spill_second(t);
        let gib = if (60..90).contains(&t) { 0.4 } else { 2.6 };
        if let Some(g) = i
            .processes
            .as_mut()
            .and_then(|p| p.iter_mut().find(|p| p.key == key(traces::GAME)))
            .and_then(|p| p.gpu.first_mut())
        {
            g.nonlocal_bytes = (gib * GIB as f64) as u64;
        }
        i
    });
    let (labels, _) = run(&inputs);
    let l = at(&labels, 150);
    assert!(l.tags.contains(Tag::Spill), "{}", l.tags);
    assert_eq!(l.dominant, Some(ResourceId::vram(0)));
}

/// Item 368, review of the diff (BC-3067): the game keeps a steady 0.6 GiB of non-local memory, and its non-local
/// counter is missing for one sample at 100 s (read as 0). One low reading does not lower the baseline, so the
/// steady memory is no spill afterwards; a baseline at the lowest single reading made it one for the rest of the run.
#[test]
fn f9_one_missing_non_local_reading_is_no_spill_afterwards() {
    let inputs = trace(180, |t| {
        let mut i = traces::spill_second(t);
        let gib = if t == 100 { 0.0 } else { 0.6 };
        if let Some(g) = i
            .processes
            .as_mut()
            .and_then(|p| p.iter_mut().find(|p| p.key == key(traces::GAME)))
            .and_then(|p| p.gpu.first_mut())
        {
            g.nonlocal_bytes = (gib * GIB as f64) as u64;
        }
        i
    });
    let (labels, _) = run(&inputs);
    let l = at(&labels, 150);
    assert!(!l.tags.contains(Tag::Spill), "{}", l.tags);
}

// F9b — VRAM full by design without spill; recorded when a session produces it, synthetic until then.
#[test]
fn f9b_vram_full_without_spill() {
    let (labels, _) = run(&traces::f9b());
    let l = at(&labels, 60);
    assert_eq!(l.dominant, Some(ResourceId::gpu(0)));
    assert!(l.tags.contains(Tag::VramFull), "{}", l.tags);
    assert!(!l.is_on(ResourceId::vram(0)));
}

// F10 — recorded from S3b (vsync on) in M10; synthetic until then.
#[test]
fn f10_vsync_is_capped() {
    let (labels, episodes) = run(&traces::f10());
    for l in &labels {
        assert_eq!(l.state, State::Capped, "{l:?}");
        assert_eq!(l.reason, Some(LabelReason::CappedVsync));
    }
    assert!(episodes.is_empty());
}

// F10b — a GPU that misses the refresh period under vsync; synthetic until S3b-like run shows it.
#[test]
fn f10b_quantised_but_gpu_limited() {
    let (labels, _) = run(&traces::f10b());
    let l = at(&labels, 30);
    assert_eq!(l.dominant, Some(ResourceId::gpu(0)));
    assert_eq!(l.smoothed_of(ResourceId::gpu(0)), Some(1.0));
    assert!(l.tags.contains(Tag::VsyncQuantised));
    assert_eq!(l.reason, Some(LabelReason::VsyncQuantised));
}

// F10b with the CPU, not the GPU, missing the refresh period: the quantised limit goes to CPU (single thread) when the
// game's busiest process has at most two saturated threads.
#[test]
fn f10b_quantised_but_cpu_limited_is_cpu_1t() {
    let inputs = trace(60, |t| {
        let mut i = traces::presenting_second(t, 33.3, 10.0, 0.6);
        i.frames = Some(frames(traces::GAME, 33.3, 20.0, 10.0));
        i
    });
    let (labels, _) = run(&inputs);
    let l = at(&labels, 30);
    assert_eq!(
        (l.dominant, l.reason),
        (Some(ResourceId::CPU_1T), Some(LabelReason::VsyncQuantised))
    );
}

// F10c — in-game frame cap without vsync; synthetic (see analytics.md §14 item 6 for the two variants).
#[test]
fn f10c_app_limiter_is_capped() {
    for inputs in [traces::f10c_60(), traces::f10c_50()] {
        let (labels, episodes) = run(&inputs);
        let l = at(&labels, 30);
        assert_eq!(l.state, State::Capped);
        assert_eq!(l.reason, Some(LabelReason::CappedApp));
        assert!(episodes.is_empty());
    }
}

// F11 — recorded from the S4 control run with partial offload in M10; synthetic until then.
#[test]
fn f11_llm_partial_offload_is_mem_bw() {
    let (labels, _) = run(&traces::f11());
    let l = at(&labels, 40);
    assert_eq!(l.workload, Some(Workload::Ai));
    assert_eq!(l.dominant, Some(ResourceId::MEM_BW));
    assert!(class(l.confidence) <= ConfidenceClass::Medium);
    assert!(
        !at(&labels, 5).is_on(ResourceId::MEM_BW),
        "rule (i) needs 10 s"
    );
}

// F12 — recorded when the user plays a 4K60 video; synthetic until then.
#[test]
fn f12_foreground_video_is_media() {
    let inputs = traces::f12();
    assert_eq!(
        presentmon_target(
            &inputs[0],
            &Inventory::reference_machine(),
            &ClassifierConfig::default()
        ),
        None
    );
    let (labels, _) = run(&inputs);
    for l in &labels {
        assert_eq!(l.workload, Some(Workload::Media));
        assert_ne!(l.state, State::Capped);
        assert_eq!(l.headroom, None);
    }
}

// F13 — to be recorded in a PC VR session; synthetic until then.
#[test]
fn f13_vr_gpu_bound_is_not_capped() {
    let (labels, _) = run(&traces::f13());
    for l in &labels {
        assert_eq!(l.workload, Some(Workload::Vr));
        assert_ne!(l.state, State::Capped);
        assert!(class(l.confidence) <= ConfidenceClass::Medium);
    }
    assert_eq!(at(&labels, 30).dominant, Some(ResourceId::gpu(0)));
}

// F13b — encoder-bound VR streaming; synthetic until a session shows it. REL-F05: PDH's overall value is the encoder's
// .98 (its busiest engine), which made the GPU ON before; the GPU's load is its 3D .6.
#[test]
fn f13b_encoder_bound() {
    let (labels, _) = run(&traces::f13b());
    let l = at(&labels, 30);
    assert!(l.tags.contains(Tag::EncoderBound), "{}", l.tags);
    assert!(labels.iter().all(|l| !l.is_on(ResourceId::gpu(0))), "{l:?}");
    assert!(
        !at(&labels, 3).tags.contains(Tag::EncoderBound),
        "needs 5 s"
    );
}

// F13c — a GPU-bound headset game with a spinning render thread (REL-F21); synthetic until a VR session shows it.
// Without a frame verdict in VR, CPU_1T ties with the GPU; the VR tie order gives the second to the GPU.
#[test]
fn f13c_vr_tie_with_a_spinning_render_thread_is_gpu() {
    let (labels, _) = run(&traces::f13c());
    let l = at(&labels, 30);
    assert_eq!(l.workload, Some(Workload::Vr));
    assert!(l.is_on(ResourceId::CPU_1T), "{l:?}");
    assert_eq!(l.dominant, Some(ResourceId::gpu(0)), "{l:?}");
    assert_eq!(l.reason, Some(LabelReason::TieBreak));
    assert!(class(l.confidence) <= ConfidenceClass::Medium);
}

// F13c's seconds outside VR: the same tie on the desktop without frame data keeps the default order, CPU_1T first.
#[test]
fn f13c_the_same_tie_outside_vr_keeps_cpu_1t() {
    let desktop: Vec<SecondInput> = traces::f13c()
        .into_iter()
        .map(|mut i| {
            i.frames = None;
            if let Some(ps) = i.processes.as_mut() {
                ps.retain(|p| p.key.pid != 1201);
            }
            if let Some(game) = i
                .processes
                .as_mut()
                .and_then(|ps| ps.iter_mut().find(|p| p.key.pid == 1200))
            {
                game.image = "app.exe".into();
            }
            i
        })
        .collect();
    let (labels, _) = run(&desktop);
    let l = at(&labels, 30);
    assert_ne!(l.workload, Some(Workload::Vr));
    assert!(l.is_on(ResourceId::gpu(0)), "{l:?}");
    assert_eq!(l.dominant, Some(ResourceId::CPU_1T), "{l:?}");
}

// F14 — CPU inference with one thread per core; synthetic until an S4-like CPU-only run is recorded.
#[test]
fn f14_one_thread_per_core_is_never_cpu_1t() {
    let (labels, _) = run(&traces::f14());
    assert!(labels.iter().all(|l| !l.is_on(ResourceId::CPU_1T)));
    let l = at(&labels, 30);
    assert!(l.is_on(ResourceId::CPU_ALL));
    assert!(l.tags.contains(Tag::ThreadPool));
    assert!(l.is_on(ResourceId::MEM_BW));
    assert_eq!(l.dominant, Some(ResourceId::MEM_BW));
    assert!(l.marked(ResourceId::CPU_ALL, Mark::CausedBy(ResourceId::MEM_BW)));
    assert_eq!(l.workload, Some(Workload::Ai));
}

// F15 — recorded when a background service spins on an idle desktop; synthetic until then.
#[test]
fn f15_background_spinner_on_an_idle_desktop() {
    let (labels, episodes) = run(&traces::f15());
    for l in &labels {
        assert_eq!(l.state, State::Idle);
        assert!(l.tags.contains(Tag::BgSpinner));
    }
    assert!(episodes.is_empty());
}

// F22, F22b (PG-06) — two discrete GPUs; synthetic: this machine has one discrete GPU, and two-card desktops and AI
// rigs are the case (platform gaps PG-06).

/// The reference machine with its integrated adapter (index 1) replaced by a second discrete card of the same size.
fn two_discrete_gpus() -> Inventory {
    let mut inv = Inventory::reference_machine();
    if let Some(g) = inv.gpus.get_mut(1) {
        g.kind = perfy_analyze::inventory::GpuKind::Discrete;
        g.dedicated_bytes = DGPU_BYTES;
    }
    inv
}

/// The reference adapter's signals as adapter `index`.
fn adapter(i: &SecondInput, index: usize) -> GpuSignals {
    let mut g = i.gpus.first().cloned().expect("the reference adapter");
    g.adapter = index;
    g
}

/// F22: GPU 0 idles (3D .03); GPU 1 draws the game at 3D .98, PresentMon's GPU busy equal to the frame time; the game
/// holds 6 GiB of local memory on GPU 1, and its engine use is on any adapter, as the mapper gives it.
fn f22_second(t: i64) -> SecondInput {
    let mut i = base(t);
    i.session.foreground = Some(key(traces::GAME));
    i.session.game_mode = Some(true);
    let mut game = threaded(traces::GAME, "game.exe", 6.0, 0.6, 0);
    game.gpu.push(ProcessGpu {
        adapter: ANY_ADAPTER,
        util_3d: 0.97,
        ..ProcessGpu::default()
    });
    game.gpu_memory.push(ProcessGpuMemory {
        adapter: 1,
        local_bytes: 6 * GIB,
        nonlocal_bytes: GIB / 4,
    });
    add(&mut i, [game]);
    i.cpu.busy = Some(0.25);
    i.cpu.busy_core = Some(0.3);
    i.frames = Some(frames(traces::GAME, 8.3, 4.0, 8.3));
    let mut g1 = adapter(&i, 1);
    g1.util_3d = Some(0.98);
    g1.util = Some(0.98);
    g1.board_power_w = Some(300.0);
    g1.local_bytes = Some(10 * GIB);
    i.gpus.push(g1);
    i
}

/// PG-06: the frame data go to the card that draws the frames, not to the first discrete card in entity order.
#[test]
fn f22_the_game_on_the_second_discrete_gpu_is_credited_to_it() {
    let inv = two_discrete_gpus();
    let (labels, _) = perfy_analyze::pipeline::classify(
        &trace(120, f22_second),
        &inv,
        &ClassifierConfig::default(),
    );
    let l = at(&labels, 60);
    assert_eq!(l.workload, Some(Workload::Game));
    assert_eq!(l.dominant, Some(ResourceId::gpu(1)), "{l:?}");
    assert!(
        !l.is_on(ResourceId::gpu(0)),
        "the idle card is not credited with the frames: {l:?}"
    );
    let second = f22_second(60);
    assert_eq!(inv.render_gpu(&second), Some(1));
    // Without the game's memory, the busiest discrete card; with one discrete card, that one.
    let mut no_memory = second.clone();
    if let Some(procs) = no_memory.processes.as_mut() {
        for p in procs {
            p.gpu_memory.clear();
        }
    }
    assert_eq!(inv.render_gpu(&no_memory), Some(1));
    assert_eq!(Inventory::reference_machine().render_gpu(&second), Some(0));
}

/// F22b: a local model on GPU 1 (10 GiB, its compute engines busy) while a browser uses more CPU: the AI rule finds
/// the runtime by its memory on any discrete card.
fn f22b_second(t: i64) -> SecondInput {
    let mut i = base(t);
    let mut llm = process(700, "ollama_llama_server.exe", 0.3);
    llm.gpu.push(ProcessGpu {
        adapter: ANY_ADAPTER,
        util_compute: 0.9,
        ..ProcessGpu::default()
    });
    llm.gpu_memory.push(ProcessGpuMemory {
        adapter: 1,
        local_bytes: 10 * GIB,
        nonlocal_bytes: GIB / 4,
    });
    add(&mut i, [llm, process(701, "chrome.exe", 1.5)]);
    let mut g1 = adapter(&i, 1);
    g1.util_compute = Some(0.9);
    g1.util = Some(0.9);
    g1.local_bytes = Some(11 * GIB);
    i.gpus.push(g1);
    i
}

#[test]
fn f22b_a_model_on_the_second_discrete_gpu_is_ai_by_its_memory() {
    let (labels, _) = perfy_analyze::pipeline::classify(
        &trace(60, f22b_second),
        &two_discrete_gpus(),
        &ClassifierConfig::default(),
    );
    let l = at(&labels, 30);
    assert_eq!(l.workload, Some(Workload::Ai), "{l:?}");
}
