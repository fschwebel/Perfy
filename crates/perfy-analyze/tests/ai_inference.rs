//! AI.2: placement, phase, limiter order and the AI tags (docs/design/ai-inference.md §4) on the AI fixtures,
//! directly and through the stored form (the collector's series and process rows, mapped back), and the
//! Explain recompute of a second.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use common::ai::{self, GB, OLLAMA};
use common::run;
use perfy_analyze::ai::{Limiter, limiter_of};
use perfy_analyze::explain::explain;
use perfy_analyze::inventory::{ClassifierConfig, Inventory};
use perfy_analyze::label::{Mark, State, Tag, Tags};
use perfy_analyze::mapper::{Layout, Mapper, stored_second};
use perfy_analyze::pipeline::TickLabel;
use perfy_analyze::score::ResourceId;
use perfy_analyze::signals::SecondInput;
use perfy_analyze::synth::{self, Synth};
use perfy_analyze::workload::Workload;
use perfy_model::identity::{SeriesId, SeriesKey};
use perfy_model::units::Quantized;
use std::collections::HashMap;

const AI_TAGS: [Tag; 7] = [
    Tag::Offload,
    Tag::Prefill,
    Tag::Generate,
    Tag::WrongGpu,
    Tag::VramTaken,
    Tag::KvGrowth,
    Tag::CpuSplit,
];

fn at(labels: &[TickLabel], secs: i64) -> &TickLabel {
    labels
        .iter()
        .find(|l| l.t.micros() == secs * 1_000_000)
        .expect("second")
}

fn ai_tags(l: &TickLabel) -> Vec<Tag> {
    l.tags.iter().filter(|t| AI_TAGS.contains(t)).collect()
}

fn limiter(l: &TickLabel) -> Limiter {
    limiter_of(l.tags, l.is_on(ResourceId::MEM_BW))
}

#[test]
fn a_model_in_vram_generating_is_bound_by_vram_bandwidth_without_a_warning() {
    let (labels, _) = run(&ai::in_vram_generating());
    let l = at(&labels, 60);
    assert_eq!(l.workload, Some(Workload::Ai));
    assert_eq!(ai_tags(l), [Tag::Generate]);
    assert!(l.tags.contains(Tag::VramBw));
    assert_eq!(limiter(l), Limiter::VramBandwidth);
    assert!(!limiter(l).is_warning());
}

/// #83: the same generation with the load on no PDH engine (Vulkan compute; captured window, the vendor
/// library's overall utilisation .97): the second is active, the workload is AI and the GPU is on. With `g` from
/// the engines alone it was IDLE (111 of 119 s of the capture). REL-F05 keeps it: the vendor library's reading
/// counts in `g`, PDH's busiest engine (.008 here) does not.
#[test]
fn a_gpu_only_llm_invisible_to_the_engine_counters_is_not_idle() {
    let (labels, _) = run(&ai::in_vram_engines_invisible());
    let l = at(&labels, 60);
    assert_ne!(l.state, State::Idle, "{l:?}");
    assert_eq!(l.workload, Some(Workload::Ai));
    assert!(l.is_on(ResourceId::gpu(0)), "{l:?}");
    let idle = labels.iter().filter(|l| l.state == State::Idle).count();
    assert_eq!(idle, 0, "{idle} idle seconds");
}

/// REL-F05: the #83 load on PDH's Other engine class, without a vendor library, is the GPU's load too: Other counts
/// in `g` (only the video codec and copy engines are left out).
#[test]
fn a_gpu_only_llm_on_the_other_engine_class_is_not_idle() {
    let (labels, _) = run(&ai::in_vram_load_on_other());
    let l = at(&labels, 60);
    assert_eq!(l.workload, Some(Workload::Ai));
    assert!(l.is_on(ResourceId::gpu(0)), "{l:?}");
    let idle = labels.iter().filter(|l| l.state == State::Idle).count();
    assert_eq!(idle, 0, "{idle} idle seconds");
}

/// #84: a deliberate partial offload (captured S4c window): the growth of the host-side layer buffers is
/// not a VRAM spill while dedicated memory is not full and the runtime computes on its CPU threads. The
/// AI placement still says offload (part of the model is in system memory), but VRAM is never on and no
/// second carries `spill`. The stored labels had VRAM dominant with `spill` in 117 of 117 s.
#[test]
fn a_partial_offloads_host_buffers_are_not_a_vram_spill() {
    let (labels, _) = run(&ai::partial_offload_host_buffers());
    let l = at(&labels, 60);
    assert_eq!(l.workload, Some(Workload::Ai));
    assert!(l.tags.contains(Tag::Offload), "{l:?}");
    assert!(!l.tags.contains(Tag::Spill), "{l:?}");
    assert_ne!(l.dominant, Some(ResourceId::vram(0)), "{l:?}");
    assert!(
        labels.iter().all(|l| !l.tags.contains(Tag::Spill)),
        "a second carries spill"
    );
    assert!(
        labels
            .iter()
            .all(|l| l.dominant != Some(ResourceId::vram(0))),
        "VRAM is dominant in a second"
    );
}

#[test]
fn a_model_of_1_3_times_vram_is_offloaded_and_generation_follows_memory_bandwidth() {
    let (labels, _) = run(&ai::offload_1_3x());
    // From the first second: 12 threads at full load while the model holds nearly all the VRAM left to it,
    // before 0.5 GB has reached system memory; generation needs MEM_BW's 10 s.
    let early = at(&labels, 1);
    assert_eq!(ai_tags(early), [Tag::Offload]);
    let l = at(&labels, 60);
    assert_eq!(l.workload, Some(Workload::Ai));
    assert_eq!(ai_tags(l), [Tag::Offload, Tag::Generate]);
    // The GPU memory that moved to system memory is a VRAM spill (analytics.md §5.3), which the classifier
    // prefers as the dominant; MEM_BW is on with it.
    assert_eq!(l.dominant, Some(ResourceId::vram(0)));
    assert!(l.is_on(ResourceId::MEM_BW));
    assert_eq!(limiter(l), Limiter::Offload);
    assert!(limiter(l).is_warning());
}

#[test]
fn on_an_offload_memory_bandwidth_is_caused_by_vram() {
    // D24 (DEC-135, proposals P4b option c): VRAM capacity is the cause the user can fix, so MEM_BW is marked
    // caused_by=VRAM while the offload rule holds, and VRAM stays dominant without the tie order.
    let (labels, _) = run(&ai::offload_1_3x());
    let l = at(&labels, 60);
    assert!(l.marked(ResourceId::MEM_BW, Mark::CausedBy(ResourceId::vram(0))));
}

#[test]
fn before_the_offload_rule_has_held_10_s_memory_bandwidth_has_no_cause_mark() {
    let (labels, _) = run(&ai::offload_1_3x());
    let early = at(&labels, 1);
    assert!(!early.marks.iter().any(|(r, _)| *r == ResourceId::MEM_BW));
}

#[test]
fn cpu_only_inference_keeps_memory_bandwidth_without_a_cause() {
    let (labels, _) = run(&ai::cpu_only());
    let l = at(&labels, 30);
    assert!(l.is_on(ResourceId::MEM_BW));
    assert!(!l.marks.iter().any(|(r, _)| *r == ResourceId::MEM_BW));
}

#[test]
fn cpu_only_inference_is_bound_by_system_memory_bandwidth() {
    let (labels, _) = run(&ai::cpu_only());
    let l = at(&labels, 30);
    assert_eq!(l.workload, Some(Workload::Ai));
    assert_eq!(ai_tags(l), [Tag::Generate]);
    assert_eq!(limiter(l), Limiter::CpuInference);
}

#[test]
fn a_model_on_the_integrated_gpu_is_wrong_gpu() {
    let (labels, _) = run(&ai::igpu_selected());
    let l = at(&labels, 30);
    assert_eq!(l.workload, Some(Workload::Ai));
    assert_eq!(ai_tags(l), [Tag::WrongGpu]);
    assert_eq!(limiter(l), Limiter::IntegratedGpu);
}

#[test]
fn a_game_holding_vram_while_a_model_loads_is_vram_taken() {
    let inputs = ai::game_holds_vram();
    let (labels, _) = run(&inputs);
    let l = at(&labels, 45);
    assert_eq!(l.workload, Some(Workload::Ai));
    assert_eq!(ai_tags(l), [Tag::Offload, Tag::VramTaken]);
    assert_eq!(limiter(l), Limiter::Offload);
    // Explain names the programs holding VRAM, by image name, the largest first.
    let e = explain(
        &inputs,
        &Inventory::reference_machine(),
        &ClassifierConfig::default(),
        l.t,
    )
    .expect("explained");
    let line = e
        .tag_notes
        .iter()
        .find(|n| n.starts_with("vram_taken:"))
        .expect("vram_taken line");
    assert!(line.contains("game.exe 9.3 GiB, dwm.exe 0.3 GiB"), "{line}");
}

#[test]
fn kv_cache_growth_then_offload_is_kv_growth() {
    let (labels, _) = run(&ai::kv_growth());
    let before = at(&labels, 70);
    assert_eq!(ai_tags(before), [Tag::Generate], "grown, but all in VRAM");
    let l = at(&labels, 95);
    assert_eq!(ai_tags(l), [Tag::Offload, Tag::Generate, Tag::KvGrowth]);
    assert_eq!(limiter(l), Limiter::Offload);
}

#[test]
fn cpu_split_needs_offload_with_every_physical_core_busy() {
    let mut inputs = ai::offload_1_3x();
    for i in &mut inputs {
        if let Some(p) = i
            .processes
            .as_mut()
            .and_then(|l| l.iter_mut().find(|p| p.key.pid == OLLAMA))
        {
            p.saturated_threads = 16;
            p.cpu = 16.0;
        }
    }
    let (labels, _) = run(&inputs);
    assert!(at(&labels, 60).tags.contains(Tag::CpuSplit));
    let (labels, _) = run(&ai::offload_1_3x());
    assert!(
        !at(&labels, 60).tags.contains(Tag::CpuSplit),
        "12 of 16 cores"
    );
}

/// Item 368 (BC-3067): the runtime already holds 2 GB of the model in system memory when the collector starts, frees
/// it (0.1 GB from 35 s to 69 s, a level held for 30 s or more) and holds 2 GB again from 70 s. The baseline is the
/// lowest level held since the runtime was first seen, so `offload` holds once the memory is back up; with a
/// baseline over its first 30 s (2 GB) the offload stayed unseen while the runtime ran.
#[test]
fn an_offload_under_way_at_the_collectors_start_is_seen_after_the_memory_drops() {
    let mut inputs = ai::in_vram_generating();
    for (t, i) in inputs.iter_mut().enumerate() {
        let shared = if (35..70).contains(&t) {
            GB / 10
        } else {
            2 * GB
        };
        if let Some(g) = i
            .processes
            .as_mut()
            .and_then(|l| l.iter_mut().find(|p| p.key.pid == OLLAMA))
            .and_then(|p| p.gpu.first_mut())
        {
            g.nonlocal_bytes = shared;
        }
    }
    let (labels, _) = run(&inputs);
    let l = at(&labels, 85);
    assert!(ai_tags(l).contains(&Tag::Offload), "{:?}", ai_tags(l));
}

/// Item 368, review of the diff (BC-3067): the runtime keeps 0.6 GB of host buffers in system memory, and for one
/// second at 60 s it has no GPU memory row (out of the stored rows) while it is still listed. That second reads 0 and
/// does not lower the baseline, so the steady buffers are no offload afterwards.
#[test]
fn a_second_without_the_runtimes_memory_row_is_no_offload_afterwards() {
    let mut inputs = ai::in_vram_generating();
    for (t, i) in inputs.iter_mut().enumerate() {
        if let Some(g) = i
            .processes
            .as_mut()
            .and_then(|l| l.iter_mut().find(|p| p.key.pid == OLLAMA))
            .and_then(|p| p.gpu.first_mut())
        {
            if t == 60 {
                g.local_bytes = 0;
                g.nonlocal_bytes = 0;
            } else {
                g.nonlocal_bytes = 6 * GB / 10;
            }
        }
    }
    let (labels, _) = run(&inputs);
    let l = at(&labels, 80);
    assert!(!ai_tags(l).contains(&Tag::Offload), "{:?}", ai_tags(l));
}

/// R24-F02 (BC-471): an idle runtime between replies may have no stored row; the inference process and its
/// non-local baseline are kept, so `offload` holds again when it returns.
#[test]
fn the_inference_process_is_kept_while_it_has_no_row() {
    let (labels, _) = run(&ai::runner_drops_out());
    assert_eq!(ai_tags(at(&labels, 50)), [Tag::Offload]);
    for t in [70, 99] {
        assert_eq!(
            ai_tags(at(&labels, t)),
            [Tag::Offload],
            "at {t} s, after the runner's rows return"
        );
    }
}

/// R24-F02: a runtime gone for longer than `ABSENT_KEEP_SECONDS` is replaced: the AI seconds are evaluated again
/// with another member.
#[test]
fn an_inference_process_gone_for_long_is_replaced() {
    let inputs: Vec<SecondInput> = (0..420)
        .map(|t| {
            let mut i = ai::runner_drops_out()[(t.min(99)) as usize].clone();
            i.t = perfy_model::time::Timestamp::from_secs(t);
            if t >= 60
                && let Some(p) = i.processes.as_mut()
            {
                p.retain(|p| p.key.pid != OLLAMA);
            }
            i
        })
        .collect();
    let explained = |t: i64| {
        explain(
            &inputs,
            &Inventory::reference_machine(),
            &ClassifierConfig::default(),
            perfy_model::time::Timestamp::from_secs(t),
        )
        .expect("explained")
    };
    assert!(
        explained(200).ai_notes.is_empty(),
        "kept: the second is skipped"
    );
    let e = explained(400);
    assert!(
        e.ai_notes
            .iter()
            .any(|n| n.starts_with("model in ollama.exe on the CPU")),
        "{:?}",
        e.ai_notes
    );
}

/// The limiter order of §4.3, from the stored tags alone.
#[test]
fn the_limiter_follows_the_rule_order() {
    let tags = |list: &[Tag]| {
        let mut t = Tags::EMPTY;
        for &x in list {
            t.insert(x);
        }
        t
    };
    let all = tags(&[
        Tag::Offload,
        Tag::WrongGpu,
        Tag::Generate,
        Tag::Power,
        Tag::VramBw,
    ]);
    assert_eq!(limiter_of(all, true), Limiter::Offload);
    assert_eq!(
        limiter_of(tags(&[Tag::WrongGpu, Tag::Generate, Tag::Power]), true),
        Limiter::IntegratedGpu
    );
    assert_eq!(
        limiter_of(tags(&[Tag::Generate, Tag::Power, Tag::VramBw]), true),
        Limiter::GpuPower
    );
    assert_eq!(
        limiter_of(tags(&[Tag::Generate, Tag::Thermal, Tag::VramBw]), false),
        Limiter::GpuThermal
    );
    assert_eq!(
        limiter_of(tags(&[Tag::Prefill, Tag::Power, Tag::VramBw]), false),
        Limiter::VramBandwidth,
        "power counts during generation only"
    );
    assert_eq!(
        limiter_of(tags(&[Tag::Generate]), true),
        Limiter::CpuInference
    );
    assert_eq!(
        limiter_of(tags(&[Tag::Generate]), false),
        Limiter::Unconstrained
    );
    assert_eq!(limiter_of(Tags::EMPTY, false), Limiter::Waiting);
}

/// Other workloads get no AI tag: the F1-F15 fixtures keep their tags.
#[test]
fn the_classifier_fixtures_other_than_ai_get_no_ai_tag() {
    for (name, inputs) in common::traces::all() {
        let (labels, _) = run(&inputs);
        for l in &labels {
            if l.workload != Some(Workload::Ai) {
                assert!(ai_tags(l).is_empty(), "{name} at {:?}", l.t);
            }
        }
    }
}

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

/// Offline = online: every second of every AI fixture gets the same workload, AI tags and limiter from the
/// stored form as from the original input.
#[test]
fn the_ai_labels_are_the_same_through_the_store() {
    for (name, inputs) in ai::all() {
        let (direct, _) = run(&inputs);
        let (stored, _) = run(&through_the_store(&inputs));
        for (a, b) in direct.iter().zip(&stored) {
            assert_eq!(a.workload, b.workload, "{name} at {:?}", a.t);
            assert_eq!(ai_tags(a), ai_tags(b), "{name} at {:?}", a.t);
            assert_eq!(limiter(a), limiter(b), "{name} at {:?}", a.t);
        }
    }
}

/// The Explain recompute of a second gives its label and names the limiter rule that decided.
#[test]
fn explain_recomputes_the_ai_second_and_names_the_rule() {
    let inputs = ai::offload_1_3x();
    let (labels, _) = run(&inputs);
    let l = at(&labels, 60);
    let e = explain(
        &inputs,
        &Inventory::reference_machine(),
        &ClassifierConfig::default(),
        l.t,
    )
    .expect("explained");
    assert_eq!(&e.label, l);
    let text = e.render();
    assert!(
        text.contains("AI inference: limiter: part of the model is in system memory (rule 1 of ai-inference.md §4.3)"),
        "{text}"
    );
    assert!(
        text.contains(
            "AI inference: model in ollama.exe on GPU 0: in VRAM 14.5 GiB, in system memory 5.1 GiB"
        ),
        "{text}"
    );
    assert!(
        text.contains("AI inference: phase: token generation"),
        "{text}"
    );
    assert!(
        text.contains("  offload: 5.1 GiB of the model's GPU memory is in system memory"),
        "{text}"
    );
    assert!(!text.contains("Some("), "BC-390: no Debug forms\n{text}");
    let _ = GB;
}
