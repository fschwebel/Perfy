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

/// Graphics memory full with a spill: free steps first, then more memory than the current card's.
#[test]
fn a_full_graphics_memory_names_the_current_size() {
    let mut t = renders(3, true, &["blender.exe"], &[Tag::RenderGpu, Tag::Spill]);
    for d in &mut t.days {
        d.on.push((ResourceRef::new(ResourceKind::Vram, "1002:7550"), 600));
    }
    for s in &mut t.sessions {
        s.limiters
            .push((ResourceRef::new(ResourceKind::Vram, "1002:7550"), 600));
    }
    let a = with_gpu_inventory(&t, "AMD");
    let i = item(&section(&a, Workload::Render).items, RuleKey::RenderVram).expect("RENDER.vram");
    assert_eq!(i.actions.len(), 2);
    let p = i.purchase.as_ref().expect("purchase");
    assert!(p.text.contains("more than 16.0 GiB"), "{}", p.text);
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
