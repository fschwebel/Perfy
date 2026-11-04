//! M8: the frame-timing fixtures F10, F10b and F10c through the stored form. Each second is encoded as the
//! collector stores it (the `frame.*` series of the PresentMon provider, quantized at their resolution, and the
//! process rows), mapped back by the [`Mapper`], given the agent's session facts (foreground and Game Mode,
//! which the store does not keep yet), and classified. The CAPPED (vsync), quantised-but-GPU-limited and
//! CAPPED (app limiter) labels, their reasons and the headroom with the HAGS bias must equal those of the
//! original inputs: the classifier's frame rules see the same frame signals through the store.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use common::traces;
use perfy_analyze::inventory::{ClassifierConfig, Inventory};
use perfy_analyze::label::{LabelReason, State, Tag};
use perfy_analyze::mapper::{Layout, Mapper, stored_second};
use perfy_analyze::pipeline::{TickLabel, classify};
use perfy_analyze::score::{HAGS_BIAS_MS, ResourceId};
use perfy_analyze::signals::SecondInput;
use perfy_analyze::synth::{self, Synth};
use perfy_model::identity::{SeriesId, SeriesKey};
use perfy_model::units::Quantized;
use std::collections::HashMap;

/// The inputs as the classifier gets them from the store, with the session facts of the originals.
fn through_the_store(inputs: &[SecondInput]) -> Vec<SecondInput> {
    let series = synth::reference_series();
    let ids: HashMap<SeriesKey, (SeriesId, perfy_model::units::Resolution)> = series
        .iter()
        .enumerate()
        .map(|(i, d)| (d.key.clone(), (SeriesId(i as u32), d.resolution)))
        .collect();
    let layout = Layout::new(
        series
            .iter()
            .enumerate()
            .map(|(i, d)| (SeriesId(i as u32), &d.key)),
    );
    let mut mapper = Mapper::new(layout);
    let mut synth = Synth::new();
    inputs
        .iter()
        .map(|input| {
            let mut samples: Vec<(SeriesId, Option<f64>)> = synth
                .values(input)
                .into_iter()
                .filter_map(|(k, v)| {
                    let (id, res) = ids.get(&k)?;
                    let stored = v.and_then(|v| match res.quantize(v) {
                        Quantized::Value(q) | Quantized::Clamped(q) => Some(res.dequantize(q)),
                        Quantized::Invalid => None,
                    });
                    Some((*id, stored))
                })
                .collect();
            samples.sort_by_key(|(id, _)| *id);
            let rows = synth::process_tick(input).map(|t| stored_second(&t));
            let mut stored = mapper.map(input.t, &samples).with(rows.as_ref());
            stored.session = input.session;
            stored
        })
        .collect()
}

fn run(inputs: &[SecondInput]) -> Vec<TickLabel> {
    classify(
        inputs,
        &Inventory::reference_machine(),
        &ClassifierConfig::default(),
    )
    .0
}

/// Runs a fixture both ways and checks that every second gets the same state, reason, dominant resource and
/// headroom.
fn same_labels(name: &str, inputs: &[SecondInput]) -> Vec<TickLabel> {
    let stored_inputs = through_the_store(inputs);
    for (a, b) in inputs.iter().zip(&stored_inputs) {
        let (fa, fb) = (a.frames.expect("frames"), b.frames.expect("stored frames"));
        assert_eq!(fa.process, fb.process, "{name}: the presenting process");
        assert_eq!(fa.sync_interval, fb.sync_interval, "{name}");
        assert_eq!(fa.present_mode, fb.present_mode, "{name}");
    }
    let original = run(inputs);
    let stored = run(&stored_inputs);
    for (o, s) in original.iter().zip(&stored) {
        assert_eq!(o.state, s.state, "{name} at {:?}", o.t);
        assert_eq!(o.reason, s.reason, "{name} at {:?}", o.t);
        assert_eq!(o.dominant, s.dominant, "{name} at {:?}", o.t);
        match (o.headroom, s.headroom) {
            (Some(x), Some(y)) => assert!((x - y).abs() < 1e-3, "{name}: headroom {x} vs {y}"),
            (x, y) => assert_eq!(x, y, "{name}"),
        }
    }
    stored
}

#[test]
fn f10_vsync_is_capped_through_the_store_with_the_hags_headroom() {
    let labels = same_labels("F10", &traces::f10());
    let l = &labels[60];
    assert_eq!(l.state, State::Capped);
    assert_eq!(l.reason, Some(LabelReason::CappedVsync));
    // F 16.67 ms, GPU busy 8 ms minus the 0.5 ms HAGS bias, CPU busy 6 ms: H = 1 - 7.5 / 16.67.
    let want = 1.0 - (8.0 - HAGS_BIAS_MS) / 16.67;
    assert!(
        (l.headroom.expect("headroom") - want).abs() < 1e-3,
        "{:?}",
        l.headroom
    );
}

#[test]
fn f10b_quantised_gpu_limit_is_gpu_through_the_store() {
    let labels = same_labels("F10b", &traces::f10b());
    let l = &labels[30];
    assert_eq!(l.dominant, Some(ResourceId::gpu(0)));
    assert!(l.tags.contains(Tag::VsyncQuantised), "{}", l.tags);
}

#[test]
fn f10c_app_limiter_is_capped_through_the_store_in_both_variants() {
    for (name, inputs) in [
        ("F10c 60", traces::f10c_60()),
        ("F10c 50", traces::f10c_50()),
    ] {
        let labels = same_labels(name, &inputs);
        assert_eq!(labels[30].state, State::Capped, "{name}");
        assert_eq!(labels[30].reason, Some(LabelReason::CappedApp), "{name}");
    }
}

/// Without a stored row for the presenting PID, the frames keep the PID with CreateTime 0: the mapper never
/// guesses an instance. (Under Game Mode the GAME rule still adopts the presenting process, M6a; without Game
/// Mode a process outside the foreground tree gets no frame use.)
#[test]
fn without_a_row_for_the_presenting_pid_the_frames_name_no_instance() {
    let mut inputs = traces::f10();
    for i in &mut inputs {
        if let Some(p) = i.processes.as_mut() {
            p.retain(|p| p.key.pid != traces::GAME);
        }
        i.session.game_mode = Some(false);
    }
    let stored = through_the_store(&inputs);
    let f = stored[10].frames.expect("frames");
    assert_eq!(f.process.pid, traces::GAME);
    assert_eq!(f.process.create_time, 0, "no row, no instance");
    for l in run(&stored) {
        assert_ne!(
            l.state,
            State::Capped,
            "frames of an unknown instance were used"
        );
    }
}

/// GAME-LOWFPS (DEC-140): the present mode reaches the classifier through the store, so a 15 fps game in flip
/// mode is GAME offline as online.
#[test]
fn a_low_frame_rate_game_in_flip_mode_is_game_through_the_store() {
    let inputs: Vec<SecondInput> = (0..20)
        .map(|t| {
            let mut i = traces::presenting_second(t, 66.7, 60.0, 0.5);
            i.session.game_mode = Some(false);
            if let Some(f) = i.frames.as_mut() {
                f.present_mode = Some(3);
            }
            i
        })
        .collect();
    let labels = same_labels("low-fps flip", &inputs);
    assert_eq!(
        labels[19].workload,
        Some(perfy_analyze::workload::Workload::Game)
    );
}
