// Test fixtures use small constants, far from overflow.
#![allow(
    clippy::arithmetic_side_effects,
    clippy::indexing_slicing,
    clippy::unwrap_used
)]

use super::*;
use perfy_model::inventory::Item as InvItem;

/// 2026-10-04T12:00:00Z.
const NOW: i64 = 1_791_115_200;
const DAY: i64 = 86_400;

fn gpu() -> ResourceRef {
    ResourceRef::new(ResourceKind::Gpu, "1002:7550")
}

fn agg(w: Workload, n: i64, seconds: u64) -> DayAggregate {
    DayAggregate {
        workload: w,
        day: Date::of(Timestamp::from_secs(NOW - n * DAY)),
        seconds,
        confidence_sum: 0.8 * seconds as f64,
        confidence_n: seconds,
        states: vec![(State::Limited, seconds)],
        dominant: Vec::new(),
        on: Vec::new(),
        tags: Vec::new(),
        overlaps: None,
    }
}

fn session(w: Workload, n: i64, seconds: u32) -> SessionSummary {
    let start = Timestamp::from_secs(NOW - n * DAY);
    SessionSummary {
        workload: w,
        start,
        end: Timestamp::from_secs(NOW - n * DAY + i64::from(seconds)),
        seconds,
        limiters: Vec::new(),
        peaks: vec![(gpu(), 0.9)],
        means: Vec::new(),
        top: Vec::new(),
        fps_p50: None,
        fps_p1: None,
        game: None,
        fps_capped: None,
    }
}

fn telemetry(days: Vec<DayAggregate>, sessions: Vec<SessionSummary>) -> WorkloadTelemetry {
    WorkloadTelemetry {
        days,
        sessions,
        versions: vec![1],
        ..WorkloadTelemetry::empty(
            Timestamp::from_secs(NOW - 7 * DAY),
            Timestamp::from_secs(NOW),
        )
    }
}

fn run(
    t: &WorkloadTelemetry,
    inventory: Option<&perfy_model::inventory::Snapshot>,
) -> WorkloadAdvice {
    evaluate(&WorkloadInputs {
        now: Timestamp::from_secs(NOW),
        telemetry: t,
        day0: None,
        inventory,
        facts: &PlatformFacts::builtin(),
        history: None,
        power_limits: None,
    })
}

fn section(a: &WorkloadAdvice, w: Workload) -> &WorkloadSection {
    a.sections
        .iter()
        .find(|s| s.workload == w)
        .expect("section")
}

fn item(items: &[TelemetryItem], rule: RuleKey) -> Option<&TelemetryItem> {
    items.iter().find(|i| i.rule == rule)
}

/// `n` days of 3600 s of RENDER, one session each with `top` as its busiest programs, the CPU (or the GPU) dominant in
/// `dominant` of the seconds and the given tags on every second.
fn renders(n: i64, gpu_bound: bool, top: &[&str], tags: &[Tag]) -> WorkloadTelemetry {
    let mut days = Vec::new();
    let mut sessions = Vec::new();
    for d in 0..n {
        let mut a = agg(Workload::Render, d, 3600);
        let limiter = if gpu_bound {
            gpu()
        } else {
            ResourceRef::new(ResourceKind::CpuAll, "")
        };
        a.dominant.push((limiter, 3000));
        a.tags = tags.iter().map(|t| (*t, 3600)).collect();
        days.push(a);
        let mut s = session(Workload::Render, d, 3600);
        s.top = top.iter().map(|i| ((*i).to_owned(), 0.9)).collect();
        sessions.push(s);
    }
    telemetry(days, sessions)
}

fn with_gpu_inventory(t: &WorkloadTelemetry, vendor: &str) -> WorkloadAdvice {
    let inv = perfy_model::inventory::Snapshot::new(
        Timestamp::from_secs(NOW),
        vec![
            InvItem::new("gpu.0.kind", "discrete").unwrap(),
            InvItem::new("gpu.0.vendor", vendor).unwrap(),
            InvItem::new("gpu.0.vram", "16 GiB").unwrap(),
        ],
    )
    .unwrap();
    run(t, Some(&inv))
}

#[test]
fn the_render_minimum_is_three_renders_or_two_hours() {
    let m = Minimum::of(Workload::Render).unwrap();
    assert!(m.met(3, 0, 2));
    assert!(m.met(1, 2 * HOUR, 2));
    assert!(!m.met(2, 2 * HOUR - 1, 2));
    assert_eq!(m.text(Workload::Render), "≥ 3 renders or ≥ 2 h");
}

/// A Cycles render on the processor, with a graphics card and no GPU render seen: the GPU step names Blender's
/// setting; the purchase is the CPU category of BUILD.cpu.
#[test]
fn a_cpu_render_offers_the_graphics_card_first() {
    let t = renders(3, false, &["blender.exe"], &[Tag::RenderCpu]);
    let a = with_gpu_inventory(&t, "AMD");
    let s = section(&a, Workload::Render);
    assert!(s.minimum_met);
    let i = item(&s.items, RuleKey::RenderCpu).expect("RENDER.cpu");
    assert!(
        i.actions
            .iter()
            .any(|a| a.starts_with("Render on the graphics card") && a.contains("Blender")),
        "{:?}",
        i.actions
    );
    assert!(
        i.actions.iter().all(|a| !a.contains("video encoder")),
        "{:?}",
        i.actions
    );
    assert!(words::problems(&i.summary).is_empty());
}

/// The GPU step is not offered when the renders already used the card, nor without a graphics card.
#[test]
fn the_gpu_step_needs_a_card_and_an_unused_gpu_render() {
    let both = renders(
        3,
        false,
        &["blender.exe"],
        &[Tag::RenderCpu, Tag::RenderGpu],
    );
    let a = with_gpu_inventory(&both, "AMD");
    let i = item(&section(&a, Workload::Render).items, RuleKey::RenderCpu).expect("RENDER.cpu");
    assert!(
        i.actions
            .iter()
            .all(|a| !a.starts_with("Render on the graphics card"))
    );
    let cpu_only = renders(3, false, &["blender.exe"], &[Tag::RenderCpu]);
    let a = run(&cpu_only, None);
    let i = item(&section(&a, Workload::Render).items, RuleKey::RenderCpu).expect("RENDER.cpu");
    assert!(
        i.actions
            .iter()
            .all(|a| !a.starts_with("Render on the graphics card")),
        "no GPU known"
    );
}

/// A software export names the primary GPU's encoder.
#[test]
fn a_cpu_export_names_the_vendors_video_encoder() {
    let t = renders(3, false, &["HandBrake.Worker.exe"], &[Tag::RenderCpu]);
    for (vendor, name) in [("NVIDIA", "NVENC"), ("AMD", "AMF"), ("Intel", "Quick Sync")] {
        let a = with_gpu_inventory(&t, vendor);
        let i = item(&section(&a, Workload::Render).items, RuleKey::RenderCpu).expect("RENDER.cpu");
        assert!(
            i.actions.iter().any(|a| a.contains(name)),
            "{vendor}: {:?}",
            i.actions
        );
        assert!(
            i.actions
                .iter()
                .all(|a| !a.starts_with("Render on the graphics card"))
        );
    }
}

/// BC-3150: the export step names the encoder of the GPU the renders used (its seconds in the rollups), not the
/// primary GPU's: an NVIDIA card is the primary GPU and the renders used the Intel GPU, so Quick Sync (before the fix,
/// NVENC). Without a GPU in the renders' rollups, the primary GPU's encoder.
#[test]
fn a_cpu_export_names_the_encoder_of_the_gpu_the_renders_used() {
    let inv = perfy_model::inventory::Snapshot::new(
        Timestamp::from_secs(NOW),
        vec![
            InvItem::new("gpu.0.device", "10DE:2684").unwrap(),
            InvItem::new("gpu.0.kind", "discrete").unwrap(),
            InvItem::new("gpu.0.vram", "24 GiB").unwrap(),
            InvItem::new("gpu.1.device", "8086:A780").unwrap(),
            InvItem::new("gpu.1.kind", "integrated").unwrap(),
            InvItem::new("gpu.1.vram", "128 MiB").unwrap(),
        ],
    )
    .unwrap();
    let encoder = |t: &WorkloadTelemetry| {
        let a = run(t, Some(&inv));
        let i = item(&section(&a, Workload::Render).items, RuleKey::RenderCpu).expect("RENDER.cpu");
        assert_eq!(a.wording_problems(), Vec::<String>::new());
        i.actions
            .iter()
            .find(|s| s.starts_with("Export with the GPU's video encoder"))
            .cloned()
            .expect("the encoder step")
    };
    let mut used = renders(3, false, &["HandBrake.Worker.exe"], &[Tag::RenderCpu]);
    for d in &mut used.days {
        d.on.push((ResourceRef::new(ResourceKind::Gpu, "8086:A780"), 600));
    }
    let step = encoder(&used);
    assert!(step.contains("(Quick Sync in"), "{step}");
    let primary = encoder(&renders(
        3,
        false,
        &["HandBrake.Worker.exe"],
        &[Tag::RenderCpu],
    ));
    assert!(primary.contains("(NVENC in"), "{primary}");
}

/// 247 (DEC-204, AR-05): a GPU-bound render on the card is designed behaviour: information without a purchase, since
/// Perfy cannot bound the gain of another card; the card must suit the renderer. No CPU item.
#[test]
fn a_gpu_render_is_information_without_a_purchase() {
    let t = renders(3, true, &["blender.exe"], &[Tag::RenderGpu]);
    let a = with_gpu_inventory(&t, "AMD");
    let s = section(&a, Workload::Render);
    let i = item(&s.items, RuleKey::RenderGpu).expect("RENDER.gpu");
    assert_eq!((i.phase, i.purchase.is_none()), (Phase::Ok, true), "{i:?}");
    assert!(
        i.notes
            .iter()
            .any(|n| n.starts_with("Perfy cannot estimate the gain")
                && n.contains("the renderer you use supports")),
        "{:?}",
        i.notes
    );
    assert!(item(&s.items, RuleKey::RenderCpu).is_none());
}

/// 247 (AR-05): one second of GPU rendering no longer gates the item: GPU rendering must be half of the rendering
/// time.
#[test]
fn a_gpu_render_needs_half_of_the_rendering_time() {
    let mut t = renders(3, true, &["blender.exe"], &[]);
    for d in &mut t.days {
        d.tags = vec![(Tag::RenderGpu, 1700)];
    }
    let a = with_gpu_inventory(&t, "AMD");
    assert!(item(&section(&a, Workload::Render).items, RuleKey::RenderGpu).is_none());
    for d in &mut t.days {
        d.tags = vec![(Tag::RenderGpu, 1800)];
    }
    let a = with_gpu_inventory(&t, "AMD");
    assert!(item(&section(&a, Workload::Render).items, RuleKey::RenderGpu).is_some());
}

/// `renders(3, gpu_bound, ["blender.exe"], tags)` with the graphics memory on 600 s a day and limiting the first
/// `limited` sessions.
fn vram_renders(gpu_bound: bool, tags: &[Tag], limited: usize) -> WorkloadTelemetry {
    let vram = ResourceRef::new(ResourceKind::Vram, "1002:7550");
    let mut t = renders(3, gpu_bound, &["blender.exe"], tags);
    for d in &mut t.days {
        d.on.push((vram.clone(), 600));
    }
    for s in t.sessions.iter_mut().take(limited) {
        s.limiters.push((vram.clone(), 600));
    }
    t
}

/// Graphics memory full with a spill: the free steps. The hold of 2026-11-22 (BC-3159): no card with more memory than
/// the current one ("a graphics card with more than 16.0 GiB of graphics memory, supported by the renderer you use"
/// before), and the note says the size waits for a measurement.
#[test]
fn a_full_graphics_memory_gives_the_free_steps_and_holds_the_size() {
    let t = vram_renders(true, &[Tag::RenderGpu, Tag::Spill], 3);
    let a = with_gpu_inventory(&t, "AMD");
    let i = item(&section(&a, Workload::Render).items, RuleKey::RenderVram).expect("RENDER.vram");
    assert_eq!(i.actions.len(), 2);
    assert_eq!(i.purchase, None);
    assert_eq!(i.notes, [VRAM_SIZE_HELD]);
}

/// 384 (BC-3100): without `vram_full` seconds the summary, the evidence and the recurrence line say "under pressure"
/// (they said "full" whatever the state); with them, "full".
#[test]
fn a_render_vram_spill_names_one_state_in_every_line() {
    let t = vram_renders(true, &[Tag::RenderGpu, Tag::Spill], 3);
    let texts = |a: &WorkloadAdvice| {
        let i = item(&section(a, Workload::Render).items, RuleKey::RenderVram)
            .expect("RENDER.vram")
            .clone();
        let mut all = vec![i.summary.clone()];
        all.extend(i.evidence.iter().map(|e| e.value.clone()));
        all
    };
    let pressure = texts(&with_gpu_inventory(&t, "AMD"));
    assert!(
        pressure[0].contains("was under pressure"),
        "{}",
        pressure[0]
    );
    assert!(
        pressure
            .iter()
            .any(|e| e.contains("graphics memory under pressure 17 %")),
        "{pressure:?}"
    );
    assert!(
        pressure
            .iter()
            .any(|e| e.starts_with("the graphics memory was under pressure for 10 min or more")),
        "{pressure:?}"
    );
    assert!(pressure.iter().all(|e| !e.contains("full")), "{pressure:?}");
    let mut full = t.clone();
    for d in &mut full.days {
        d.tags.push((Tag::VramFull, 300));
    }
    let full = texts(&with_gpu_inventory(&full, "AMD"));
    assert!(full[0].contains("was full"), "{}", full[0]);
    assert!(
        full.iter().all(|e| !e.contains("under pressure")),
        "{full:?}"
    );
}

/// 384: the no-purchase note says when no render ran on the card at all; the hold (BC-3159) gives renders on the card,
/// in one session or more, its own note instead of the count of sessions a purchase waited for.
#[test]
fn a_render_vram_note_names_why_there_is_no_purchase() {
    let note = |t: &WorkloadTelemetry| {
        let a = with_gpu_inventory(t, "AMD");
        let i =
            item(&section(&a, Workload::Render).items, RuleKey::RenderVram).expect("RENDER.vram");
        assert!(i.purchase.is_none(), "{i:?}");
        i.notes
            .iter()
            .find(|n| n.starts_with("No "))
            .cloned()
            .unwrap_or_default()
    };
    let one = note(&vram_renders(true, &[Tag::RenderGpu, Tag::Spill], 1));
    assert_eq!(one, VRAM_SIZE_HELD);
    let cpu = note(&vram_renders(false, &[Tag::RenderCpu, Tag::Spill], 3));
    assert_eq!(
        cpu,
        "No purchase: no render ran on the graphics card in this period, and a larger graphics card helps only renders \
         that run on it."
    );
}

/// 384: on an Intel processor whose socket has hybrid parts with more cores, RENDER.cpu's purchase says that E-cores
/// speed up renders (the sentence shared with BUILD.cpu said builds).
#[test]
fn a_render_cpu_purchase_names_renders() {
    let t = renders(3, false, &["blender.exe"], &[Tag::RenderCpu]);
    let inv = perfy_model::inventory::Snapshot::new(
        Timestamp::from_secs(NOW),
        vec![
            InvItem::new("cpu.vendor", "GenuineIntel").unwrap(),
            InvItem::new("cpu.name", "12th Gen Intel(R) Core(TM) i9-12900K").unwrap(),
        ],
    )
    .unwrap();
    let a = run(&t, Some(&inv));
    let i = item(&section(&a, Workload::Render).items, RuleKey::RenderCpu).expect("RENDER.cpu");
    assert_eq!(
        i.purchase.as_ref().map(|p| p.text.as_str()),
        Some(
            "a processor with more cores for the same socket (LGA1700; E-cores also speed up renders and exports)"
        ),
        "{i:?}"
    );
}

/// Below the minimum the items are early signals, as for every workload.
#[test]
fn one_short_render_is_an_early_signal() {
    let mut t = renders(1, false, &["blender.exe"], &[Tag::RenderCpu]);
    t.days[0].seconds = 1800;
    t.sessions[0].seconds = 1800;
    let a = run(&t, None);
    let s = section(&a, Workload::Render);
    assert!(!s.minimum_met);
    let i = item(&s.items, RuleKey::RenderCpu).expect("RENDER.cpu");
    assert_eq!(i.phase, Phase::EarlySignal);
}
