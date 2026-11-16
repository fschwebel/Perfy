//! Tests of the stored record of a second and its Saturation block (item 282).

use super::*;
use crate::ui::source::ErrorKind;
use perfy_wire::ui::{Column, SeriesEnvelope};

fn p() -> FormatProfile {
    FormatProfile::en_us()
}

fn gpu(dev: &str) -> EntityKey {
    EntityKey::gpu(&format!(
        r"PCI\VEN_1002&DEV_{dev}&SUBSYS_00000000&REV_C0\4&1"
    ))
    .expect("key")
}

fn entity(kind: ResourceKind) -> EntityKey {
    match kind {
        ResourceKind::CpuAll | ResourceKind::Cpu1T => EntityKey::cpu_package(0),
        ResourceKind::Mem | ResourceKind::Commit | ResourceKind::MemBw => EntityKey::memory(),
        ResourceKind::Gpu | ResourceKind::Vram => gpu("7550"),
        ResourceKind::Disk => EntityKey::disk("WDC WD80EAZZ-00BKLB0", "0").expect("key"),
        ResourceKind::Net => EntityKey::net("{00000000-0000-0000-0000-000000000001}").expect("key"),
    }
}

fn res(kind: ResourceKind, score: Option<f64>, role: Role) -> StoredResource {
    StoredResource {
        kind,
        entity: entity(kind),
        score,
        role: Some(role),
    }
}

fn names(b: &Saturation) -> Vec<&str> {
    b.rows.iter().map(|r| r.name.as_str()).collect()
}

/// Every resource of one machine, the GPU leading.
fn gaming() -> Vec<StoredResource> {
    use ResourceKind as K;
    vec![
        res(K::CpuAll, Some(0.21), Role::Off),
        res(K::Cpu1T, Some(0.42), Role::On),
        res(K::Mem, Some(0.05), Role::Off),
        res(K::Commit, Some(0.1), Role::Off),
        res(K::MemBw, Some(0.0), Role::Off),
        res(K::Gpu, Some(0.97), Role::Dominant),
        res(K::Vram, Some(0.88), Role::On),
        res(K::Disk, Some(0.45), Role::Off),
        res(K::Net, None, Role::Off),
    ]
}

/// The rows are sorted by score, highest first; the first resources always have a row, the others only while on or
/// at 0.4 and above; the rest with a score are listed as not saturated, and a resource without a score this second
/// is not listed at all (item 302: the "No data" line is gone).
#[test]
fn rows_are_sorted_by_score_and_the_rest_listed_under_them() {
    let b = saturation(&gaming(), false, &DeviceNames::default());
    assert_eq!(
        names(&b),
        [
            "GPU",
            "VRAM",
            "Disk",
            "CPU (single thread)",
            "CPU (all cores)",
            "Memory"
        ]
    );
    assert_eq!(b.off, ["Commit charge", "Memory bandwidth"]);
    let words: Vec<Option<&str>> = b.rows.iter().map(ScoreRow::role_word).collect();
    assert_eq!(
        words,
        [Some("limiter"), Some("on"), None, Some("on"), None, None]
    );
}

/// Two seconds with different leaders order their rows differently; equal scores keep the catalogue order (CPU
/// (all cores), CPU (single thread), memory, the GPU and its VRAM, then the others).
#[test]
fn the_order_follows_the_scores_and_ties_keep_the_catalogue_order() {
    use ResourceKind as K;
    let devices = DeviceNames::default();
    let second = |cpu: f64, gpu_score: f64| {
        vec![
            res(K::Vram, Some(0.5), Role::On),
            res(K::Gpu, Some(gpu_score), Role::On),
            res(K::Mem, Some(0.5), Role::Off),
            res(K::CpuAll, Some(cpu), Role::Dominant),
            res(K::Cpu1T, Some(0.5), Role::Off),
        ]
    };
    assert_eq!(
        names(&saturation(&second(0.9, 0.2), false, &devices))[..2],
        ["CPU (all cores)", "CPU (single thread)"]
    );
    assert_eq!(
        names(&saturation(&second(0.2, 0.9), false, &devices))[..2],
        ["GPU", "CPU (single thread)"]
    );
    let ties = vec![
        res(K::Vram, Some(1.0), Role::On),
        res(K::Gpu, Some(1.0), Role::On),
        res(K::Disk, Some(1.0), Role::On),
        res(K::Mem, Some(1.0), Role::On),
        res(K::Cpu1T, Some(1.0), Role::On),
        res(K::CpuAll, Some(0.9996), Role::Dominant),
    ];
    assert_eq!(
        names(&saturation(&ties, false, &devices)),
        [
            "CPU (all cores)",
            "CPU (single thread)",
            "Memory",
            "GPU",
            "VRAM",
            "Disk"
        ]
    );
}

/// Section 15: a score read from the pipe may be NaN, infinite, negative or huge: no panic, a value that is not
/// finite counts as no data (not listed, item 302) and the others are clamped to 0-1.
#[test]
fn absurd_scores_are_clamped_or_count_as_no_data() {
    use ResourceKind as K;
    let rows = vec![
        res(K::CpuAll, Some(f64::NAN), Role::Dominant),
        res(K::Cpu1T, Some(f64::INFINITY), Role::On),
        res(K::Mem, Some(-3.0), Role::Off),
        res(K::Gpu, Some(1.0e30), Role::On),
    ];
    let b = saturation(&rows, false, &DeviceNames::default());
    assert_eq!(names(&b), ["GPU", "Memory"]);
    assert_eq!(b.rows[0].score, 1.0);
    assert_eq!(b.rows[1].score, 0.0);
    assert!(b.off.is_empty(), "{:?}", b.off);
    assert_eq!(
        why_line(Some(State::Limited), None, &b.rows, &p(), Some(0.3)),
        None
    );
}

/// Past the raw retention the rows are minute means: no role word, and a resource other than the first ones only
/// at 0.4 and above.
#[test]
fn minute_means_have_no_role_words() {
    let b = saturation(&gaming(), true, &DeviceNames::default());
    assert!(b.rows.iter().all(|r| r.role_word().is_none()));
    assert_eq!(row_value(&b.rows[0], true, &p()), "0.97, minute mean");
    assert_eq!(row_value(&b.rows[0], false, &p()), "0.97");
}

/// Two GPUs the inventory does not name are told apart by their PCI ids.
#[test]
fn two_unnamed_gpus_are_told_apart() {
    let mut rows = vec![res(ResourceKind::Gpu, Some(0.9), Role::Dominant)];
    let mut igpu = res(ResourceKind::Gpu, Some(0.2), Role::Off);
    igpu.entity = gpu("13C0");
    rows.push(igpu);
    let b = saturation(&rows, false, &DeviceNames::default());
    assert_eq!(names(&b), ["GPU 1002:7550", "GPU 1002:13C0"]);
}

/// The "why" line, at most one: a tie, a higher bar not counted, quantised frames, a lead under 0.3; a resource on
/// but not counted when the second is not limited; nothing when the bars explain the verdict.
#[test]
fn the_why_line_says_what_the_bars_do_not() {
    use ResourceKind as K;
    let p = p();
    let why = |state, reason, rows: Vec<StoredResource>| {
        let b = saturation(&rows, false, &DeviceNames::default());
        let confidence = if reason == Some(LabelReason::LowCoverage) {
            0.42
        } else {
            0.91
        };
        why_line(Some(state), reason, &b.rows, &p, Some(confidence))
    };
    assert_eq!(why(State::Limited, None, gaming()), None, "a clear lead");
    let tie = vec![
        res(K::Vram, Some(1.0), Role::Dominant),
        res(K::Gpu, Some(0.98), Role::On),
    ];
    assert_eq!(
        why(State::Limited, Some(LabelReason::TieBreak), tie).as_deref(),
        Some("Tie with GPU at 1.00, broken by priority.")
    );
    let caused = vec![
        res(K::Mem, Some(0.7), Role::Dominant),
        res(K::Gpu, Some(0.95), Role::Excluded),
    ];
    assert_eq!(
        why(State::Limited, None, caused).as_deref(),
        Some("GPU scores higher but is caused by another resource.")
    );
    let frames = vec![
        res(K::Gpu, Some(0.8), Role::Dominant),
        res(K::Cpu1T, Some(0.97), Role::On),
    ];
    assert_eq!(
        why(State::Limited, None, frames).as_deref(),
        Some("CPU (single thread) scores higher but is ruled out by the frame timing.")
    );
    let quantised = vec![
        res(K::Gpu, Some(0.9), Role::Dominant),
        res(K::CpuAll, Some(0.1), Role::Off),
    ];
    assert_eq!(
        why(State::Limited, Some(LabelReason::VsyncQuantised), quantised).as_deref(),
        Some("The frame rate is held to vsync steps.")
    );
    let close = vec![
        res(K::Gpu, Some(0.70), Role::Dominant),
        res(K::CpuAll, Some(0.62), Role::On),
    ];
    assert_eq!(
        why(State::Limited, Some(LabelReason::LowCoverage), close).as_deref(),
        Some("Leads CPU (all cores) by 0.08.")
    );
    let not_limited = vec![
        res(K::Gpu, Some(0.65), Role::Excluded),
        res(K::CpuAll, Some(0.1), Role::Off),
    ];
    assert_eq!(
        why(State::Unconstrained, None, not_limited).as_deref(),
        Some("GPU is on but is caused by another resource.")
    );
    assert_eq!(why(State::Idle, None, Vec::new()), None);
}

fn label(state: State, reason: Option<LabelReason>, resources: Vec<StoredResource>) -> StoredLabel {
    StoredLabel {
        t: Timestamp::from_secs(1_791_072_000),
        state: Some(state),
        workload: Some(perfy_analyze::workload::Workload::Game),
        reason,
        confidence: Some(0.91),
        headroom: Some(0.45),
        tags: perfy_analyze::label::Tags::EMPTY,
        version: Some(13),
        resources,
        reference_mhz: None,
    }
}

/// The verdict comes from the second's own record: its limiter, confidence, tags and, while capped, the frame
/// headroom; "few signals" when coverage made the confidence low; none without a state.
#[test]
fn the_verdict_is_the_seconds_own() {
    let devices = DeviceNames::default();
    let v = record_verdict(&label(State::Limited, None, gaming()), None, &p(), &devices)
        .expect("a verdict");
    assert_eq!(v.workload, "Workload: Gaming");
    assert_eq!(v.limit, "Limited by: GPU, high confidence (91\u{a0}%)");
    assert_eq!(v.headroom, None);
    let mut capped = label(State::Capped, Some(LabelReason::CappedVsync), Vec::new());
    capped.tags =
        perfy_analyze::label::Tags::from_bits(1 << perfy_analyze::label::Tag::Power as u64);
    let v = record_verdict(&capped, None, &p(), &devices).expect("a verdict");
    assert_eq!(v.limit, "Capped by vsync, high confidence (91\u{a0}%)");
    assert_eq!(v.headroom.as_deref(), Some("Frame headroom: 45\u{a0}%"));
    assert_eq!(v.tags.as_deref(), Some("Tags: GPU at its power limit"));
    let mut low = label(State::Limited, Some(LabelReason::LowCoverage), gaming());
    low.confidence = Some(0.42);
    let v = record_verdict(&low, None, &p(), &devices).expect("a verdict");
    assert_eq!(
        v.limit,
        "Limited by: GPU, low confidence (42\u{a0}%): few signals"
    );
    let mut idle = label(State::Idle, None, Vec::new());
    idle.workload = None;
    assert_eq!(
        record_verdict(&idle, None, &p(), &devices).map(|v| v.workload),
        Some("Workload: none".to_owned())
    );
    let mut none = label(State::Idle, None, Vec::new());
    none.state = None;
    assert!(record_verdict(&none, None, &p(), &devices).is_none());
    for c in [f64::NAN, f64::INFINITY, -1.0, 9.0] {
        let mut odd = label(State::Limited, None, gaming());
        odd.confidence = Some(c);
        odd.headroom = Some(c);
        let _ = record_verdict(&odd, None, &p(), &devices);
    }
}

/// A catalogue with one label series per name.
fn catalogue(metrics: &[(&str, EntityKey)]) -> BTreeMap<SeriesId, SeriesInfo> {
    metrics
        .iter()
        .enumerate()
        .map(|(i, (m, e))| {
            let id = SeriesId(i as u32 + 1);
            let desc = perfy_model::metrics::desc(m, e.clone(), "analytics").expect("a series");
            (
                id,
                SeriesInfo {
                    id,
                    desc,
                    domain: crate::ui::model::Domain::Cpu,
                    metric_label: String::new(),
                    entity_label: String::new(),
                },
            )
        })
        .collect()
}

fn answer(tier: Tier, values: &[(u32, f32)]) -> Result<SeriesData, SourceError> {
    Ok(SeriesData {
        tier,
        series: values
            .iter()
            .map(|(id, v)| SeriesEnvelope {
                id: SeriesId(*id),
                columns: vec![Column {
                    index: 0,
                    first: *v,
                    min: *v,
                    max: *v,
                    last: *v,
                }],
                gaps: Vec::new(),
            })
            .collect(),
    })
}

/// The record is complete once every part has arrived; a part of an earlier second is not taken; an answer from
/// another tier than raw asks the minute; an error is kept for its second.
#[test]
fn the_record_takes_its_parts_and_ignores_stale_ones() {
    let t = Timestamp::from_secs(1_791_072_000);
    let series = catalogue(&[
        ("label.state", EntityKey::system()),
        ("label.score.gpu", gpu("7550")),
    ]);
    let mut s = SecondRecord {
        asked: Some(Asked {
            at: t,
            scope: Scope::Second,
            pending: vec![7, 8],
            values: Vec::new(),
            past_raw: false,
        }),
        ..SecondRecord::default()
    };
    assert_eq!(
        s.accept(6, &answer(Tier::Raw, &[(1, 1.0)]), &series),
        Next::NotOurs
    );
    assert_eq!(
        s.accept(7, &answer(Tier::Raw, &[(1, 2.0)]), &series),
        Next::Taken
    );
    assert!(s.is_pending(t) && s.record.is_none());
    assert_eq!(
        s.accept(8, &answer(Tier::Raw, &[(2, 0.97)]), &series),
        Next::Taken
    );
    let record = s.record.as_ref().expect("a record");
    assert_eq!(record.label.state, Some(State::Limited));
    assert_eq!(record.label.resources[0].score, Some(f64::from(0.97_f32)));
    assert!(!s.is_pending(t));
    // Past the raw retention the service answers from the minute tier.
    s.asked = Some(Asked {
        at: t,
        scope: Scope::Second,
        pending: vec![9],
        values: Vec::new(),
        past_raw: false,
    });
    assert_eq!(
        s.accept(9, &answer(Tier::Minute, &[(2, 0.5)]), &series),
        Next::AskMinute(t)
    );
    s.asked = Some(Asked {
        at: t,
        scope: Scope::Second,
        pending: vec![10],
        values: Vec::new(),
        past_raw: false,
    });
    let failed = Err(SourceError::new(ErrorKind::Server, "x"));
    assert_eq!(s.accept(10, &failed, &series), Next::Taken);
    assert_eq!(s.error.as_ref().map(|(at, _)| *at), Some(t));
}

/// The bars keep at least 3:1 against their track (the lanes' background) in both themes, in every family colour
/// and its second shade (WCAG 1.4.11).
#[test]
fn bars_contrast_with_their_track_in_both_themes() {
    use ResourceKind as K;
    for theme in [egui::Theme::Dark, egui::Theme::Light] {
        let visuals = crate::ui::look::visuals(&crate::ui::look::Look::default(), theme);
        let track = visuals.extreme_bg_color;
        for kind in [
            K::CpuAll,
            K::Cpu1T,
            K::Mem,
            K::Commit,
            K::MemBw,
            K::Gpu,
            K::Vram,
            K::Disk,
            K::Net,
        ] {
            let bar = row_colour(kind, theme == egui::Theme::Dark);
            let c = crate::ui::contrast(bar, track);
            assert!(c >= 3.0, "{theme:?} {kind:?}: {c:.2}:1");
        }
    }
}
