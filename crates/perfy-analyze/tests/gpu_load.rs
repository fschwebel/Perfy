//! REL-F05: what loads the GPU (`g`, docs/design/analytics.md §5.3). The video codec and copy engines are not the
//! GPU's graphics and compute work: PDH's overall value (the busiest engine of any class) counts in `g` only in a
//! second without engine class readings, the vendor library's overall reading (ADLX, NVML) always. The idle gate
//! still counts every engine. Each case also runs through the stored form (the reference machine's series, PDH's and
//! ADLX's `gpu.util` apart, mapped back), which gives the same labels.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use common::*;
use perfy_analyze::label::State;
use perfy_analyze::mapper::{Layout, Mapper, stored_second};
use perfy_analyze::pipeline::TickLabel;
use perfy_analyze::score::ResourceId;
use perfy_analyze::signals::{GpuSignals, ProcessGpu, SecondInput};
use perfy_analyze::synth::{self, Synth};
use perfy_analyze::workload::Workload;
use perfy_model::identity::{SeriesId, SeriesKey};
use perfy_model::units::Quantized;
use std::collections::HashMap;

fn dgpu() -> ResourceId {
    ResourceId::gpu(0)
}

/// The inputs as the classifier gets them from the store (as `tests/ai_inference.rs` reads them).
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

/// The labels of `inputs`, after checking that the stored form gives the same state, dominant resource and GPU role
/// every second.
fn labels(inputs: &[SecondInput]) -> Vec<TickLabel> {
    let (direct, _) = run(inputs);
    let (stored, _) = run(&through_the_store(inputs));
    assert_eq!(direct.len(), stored.len());
    for (a, b) in direct.iter().zip(&stored) {
        assert_eq!(
            (a.state, a.dominant, a.is_on(dgpu())),
            (b.state, b.dominant, b.is_on(dgpu())),
            "through the store at {:?}",
            a.t
        );
    }
    direct
}

/// The dGPU's readings of a second, as the sources give them: PDH's engine classes and overall value (its busiest
/// engine) and the vendor library's overall reading.
fn readings(i: &mut SecondInput, classes: [f64; 5], vendor: Option<f64>) {
    let [d3, compute, copy, codec, other] = classes;
    if let Some(g) = i.gpus.first_mut() {
        *g = GpuSignals {
            util_3d: Some(d3),
            util_compute: Some(compute),
            util_copy: Some(copy),
            util_video_codec: Some(codec),
            util_other: Some(other),
            util: Some(classes.into_iter().fold(vendor.unwrap_or(0.0), f64::max)),
            util_vendor: vendor,
            ..*g
        };
    }
}

/// A hardware video encode on the dGPU: the encoder engine at `codec`, 3D at .03 (desktop composition), ADLX at
/// .06, as on the RX 9070 XT of this desktop for an HEVC encode (PDH Video Codec .85-.91, 3D .013, ADLX .04-.08,
/// 2026-11-22). `cpu` is the CPU busy fraction of the second.
fn encode_second(t: i64, codec: f64, cpu: f64) -> SecondInput {
    let mut i = base(t);
    i.cpu.busy = Some(cpu);
    i.cpu.busy_core = Some(cpu);
    add(
        &mut i,
        [on_dgpu(
            process(800, "encoder.exe", cpu * 32.0),
            ProcessGpu {
                util_video_codec: codec,
                local_bytes: GIB / 2,
                ..ProcessGpu::default()
            },
        )],
    );
    readings(&mut i, [0.03, 0.0, 0.01, codec, 0.0], Some(0.06));
    i
}

/// A saturated encoder with 3D idle is not a GPU limit: before REL-F05 PDH's overall value (.98, the encoder) was `g`
/// and the GPU was ON and the dominant resource from the 6th second on.
#[test]
fn a_saturated_encoder_with_3d_idle_is_not_gpu_bound() {
    let labels = labels(&trace(60, |t| encode_second(t, 0.98, 0.12)));
    for l in &labels {
        assert!(!l.is_on(dgpu()), "{l:?}");
        assert_ne!(l.dominant, Some(dgpu()), "{l:?}");
        assert_ne!(l.state, State::Idle, "{l:?}");
    }
}

/// A saturated copy engine (uploads or paging) with 3D idle is not a GPU limit either.
#[test]
fn a_copy_only_load_is_not_gpu_bound() {
    let labels = labels(&trace(60, |t| {
        let mut i = encode_second(t, 0.0, 0.12);
        readings(&mut i, [0.02, 0.0, 0.98, 0.0, 0.0], Some(0.05));
        i
    }));
    for l in &labels {
        assert!(!l.is_on(dgpu()), "{l:?}");
        assert_ne!(l.state, State::Idle, "{l:?}");
    }
}

/// The idle gate keeps counting every engine: a hardware encode alone, with the CPU idle, is an ACTIVE second (the
/// workload rules need it), while `g` stays at the graphics work.
#[test]
fn an_encode_alone_keeps_the_second_active() {
    let labels = labels(&trace(60, |t| encode_second(t, 0.5, 0.02)));
    let l = &labels[30];
    assert_ne!(l.state, State::Idle, "{l:?}");
    assert!(!l.is_on(dgpu()), "{l:?}");
}

/// The graphics load still reads as such when an encoder runs beside it (a game recorded on the same card).
#[test]
fn a_gpu_bound_load_beside_the_encoder_stays_gpu_bound() {
    let labels = labels(&trace(60, |t| {
        let mut i = encode_second(t, 0.6, 0.12);
        readings(&mut i, [0.98, 0.0, 0.01, 0.6, 0.0], Some(0.98));
        i
    }));
    assert!(labels[30].is_on(dgpu()), "{:?}", labels[30]);
    assert_eq!(labels[30].dominant, Some(dgpu()));
}

/// A row with only the overall reading (no engine class: an older row, an adapter only the vendor library reads)
/// takes it as `g`, whichever source gave it.
#[test]
fn a_row_with_only_the_overall_reading_reads_its_load() {
    for vendor in [None, Some(0.97)] {
        let inputs = trace(60, |t| {
            let mut i = base(t);
            i.cpu.busy = Some(0.12);
            if let Some(g) = i.gpus.first_mut() {
                *g = GpuSignals {
                    adapter: 0,
                    util: Some(0.97),
                    util_vendor: vendor,
                    local_bytes: g.local_bytes,
                    ..GpuSignals::default()
                };
            }
            i
        });
        let labels = labels(&inputs);
        assert!(labels[30].is_on(dgpu()), "{vendor:?}: {:?}", labels[30]);
        assert_eq!(labels[30].dominant, Some(dgpu()), "{vendor:?}");
    }
}

/// MEM_BW rule (i) reads the same `g`: a partial offload (F11) recorded with the card's encoder is still a partial
/// offload. Before REL-F05 the encoder's .98 made the dGPU look busy (rule (i) needs it below .6), and MEM_BW stayed
/// off.
#[test]
fn a_partial_offload_beside_an_encoder_is_still_mem_bw() {
    let inputs: Vec<SecondInput> = traces::f11()
        .into_iter()
        .map(|mut i| {
            readings(&mut i, [0.02, 0.35, 0.0, 0.98, 0.0], Some(0.35));
            i
        })
        .collect();
    let (labels, _) = run(&inputs);
    let l = &labels[40];
    assert_eq!(l.workload, Some(Workload::Ai));
    assert!(l.is_on(ResourceId::MEM_BW), "{l:?}");
    assert_eq!(l.dominant, Some(ResourceId::MEM_BW));
}
