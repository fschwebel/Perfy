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
        [
            Some("limiter"),
            Some("on"),
            Some("not saturated"),
            Some("on"),
            Some("not saturated"),
            Some("not saturated")
        ]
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

/// A drive's resource: its model and a serial number (synthetic) in its entity key.
fn drive(model: &str, score: f64, role: Role) -> StoredResource {
    StoredResource {
        kind: ResourceKind::Disk,
        entity: EntityKey::disk(model, "S3R1AL-T35T-0001").expect("key"),
        score: Some(score),
        role: Some(role),
    }
}

/// The inventory of the drive tests: the GPU 1002:7550 and two drives with letters.
fn drives_inventory() -> DeviceNames {
    DeviceNames::from_items([
        ("gpu.0.device", "1002:7550"),
        ("gpu.0.name", "AMD Radeon RX 9070"),
        ("gpu.0.kind", "discrete"),
        ("disk.0.model", "ST8000DM004-2CX188"),
        ("disk.0.class", "hdd"),
        ("disk.0.volumes", "D:"),
        ("disk.1.model", "WD_BLACK SN850X 4000GB"),
        ("disk.1.class", "nvme"),
        ("disk.1.volumes", "C:"),
    ])
}

/// Every text of a block: the rows' names and full names, and the not-saturated list.
fn texts(b: &Saturation) -> Vec<String> {
    b.rows
        .iter()
        .flat_map(|r| [r.name.clone(), r.full.clone()])
        .chain(b.off.iter().cloned())
        .collect()
}

/// No text holds an entity key or a part of one: the escaped model, the serial number, the key's prefix.
fn assert_no_key(texts: &[String]) {
    for t in texts {
        assert!(
            !t.contains("%20") && !t.contains("S3R1AL") && !t.contains("disk/"),
            "{t}"
        );
    }
}

/// BC-2999 (item 302): the rows, the not-saturated list and their hover texts name a drive as the Limited-by lane
/// does, by its letters, model and medium ("Disk D: ST8000DM004-2CX188 (HDD)"; "Disk D: (HDD)" in its row, as its
/// lane), or by its model without an inventory; never by its entity key, which holds the escaped model and the
/// serial number. On the development PC the list read "Disk CBM%20Flash%20Disk/<serial>".
#[test]
fn drives_are_named_by_their_device_never_by_their_key() {
    use ResourceKind as K;
    let second = vec![
        res(K::CpuAll, Some(0.3), Role::Off),
        res(K::Gpu, Some(0.97), Role::Dominant),
        drive("ST8000DM004-2CX188", 0.55, Role::Off),
        drive("WD_BLACK SN850X 4000GB", 0.1, Role::Off),
    ];
    let b = saturation(&second, false, &drives_inventory());
    assert_eq!(names(&b), ["GPU", "Disk D: (HDD)", "CPU (all cores)"]);
    assert_eq!(b.rows[0].full, "GPU AMD Radeon RX 9070");
    assert_eq!(b.rows[1].full, "Disk D: ST8000DM004-2CX188 (HDD)");
    assert_eq!(b.off, ["Disk C: (NVMe)"]);
    assert_no_key(&texts(&b));
    let b = saturation(&second, false, &DeviceNames::default());
    assert_eq!(
        names(&b),
        ["GPU", "Disk ST8000DM004-2CX188", "CPU (all cores)"]
    );
    assert_eq!(b.off, ["Disk WD_BLACK SN850X 4000GB"]);
    assert_no_key(&texts(&b));
    // The verdict names a limiting drive of the second's own record the same way.
    let mut limited = second.clone();
    limited[1].role = Some(Role::On);
    limited.push(drive("CBM Flash Disk", 0.99, Role::Dominant));
    let v = record_verdict(
        &label(State::Limited, None, limited),
        None,
        &p(),
        &drives_inventory(),
    )
    .expect("a verdict");
    assert_eq!(
        v.limit,
        "Limited by: Disk CBM Flash Disk, high confidence (91\u{a0}%)"
    );
}

/// BC-2952 (item 302): a device the inventory no longer lists (a USB drive unplugged since, an integrated GPU turned
/// off) is not listed: no row and no place in the not-saturated list, unless it is the second's limiter, which the
/// verdict names; such a GPU is not judged discrete by its absence. An inventory without drives leaves every drive in.
#[test]
fn devices_no_longer_connected_are_not_listed() {
    use ResourceKind as K;
    let mut igpu = res(K::Gpu, Some(0.1), Role::Off);
    igpu.entity = gpu("13C0");
    let second = vec![
        res(K::CpuAll, Some(0.3), Role::Off),
        res(K::Gpu, Some(0.5), Role::On),
        igpu,
        drive("ST8000DM004-2CX188", 0.1, Role::Off),
        drive("CBM Flash Disk", 0.2, Role::Off),
        drive("General USB Flash Disk", 0.7, Role::On),
    ];
    let b = saturation(&second, false, &drives_inventory());
    // Item 323: the one GPU and the one drive listed read as their kinds.
    assert_eq!(names(&b), ["GPU", "CPU (all cores)"]);
    assert_eq!(b.off, ["Disk"]);
    let mut limited = second.clone();
    limited.push(drive("Kingston DT 100 G2", 0.99, Role::Dominant));
    let b = saturation(&limited, false, &drives_inventory());
    assert_eq!(b.rows[0].name, "Disk Kingston DT 100 G2");
    assert_eq!(b.rows[0].role_word(), Some("limiter"));
    assert_eq!(b.rows.len(), 3, "{:?}", names(&b));
    assert_no_key(&texts(&b));
    // Past the raw retention no role is known: a device no longer listed has no row.
    let b = saturation(&limited, true, &drives_inventory());
    assert!(texts(&b).iter().all(|t| !t.contains("Kingston")));
    let gpus_only =
        DeviceNames::from_items([("gpu.0.device", "1002:7550"), ("gpu.0.kind", "discrete")]);
    let b = saturation(&second, false, &gpus_only);
    assert_eq!(
        names(&b),
        ["Disk General USB Flash Disk", "GPU", "CPU (all cores)"]
    );
    assert_eq!(b.off, ["Disk CBM Flash Disk", "Disk ST8000DM004-2CX188"]);
}

/// BC-2999: a device the window knows by an identifier only reads as its kind with its place among those of its
/// kind ("Network adapter 2", "GPU 2"), a GPU with PCI ids by them; the verdict, which names one device, by the kind
/// alone ("Network"); never by the adapter's interface GUID.
#[test]
fn devices_without_a_name_are_numbered() {
    use ResourceKind as K;
    let net = |guid: &str| EntityKey::net(guid).expect("net");
    let a = net("{0000000a-0000-0000-0000-000000000000}");
    let b = net("{0000000b-0000-0000-0000-000000000000}");
    let odd = EntityKey::gpu("ROOT\\BASICDISPLAY\\0000").expect("gpu");
    let list = [(K::Net, &a), (K::Net, &b), (K::Gpu, &odd)];
    let named = resource_names(&list, &DeviceNames::default());
    let full: Vec<&str> = named.iter().map(|n| n.full.as_str()).collect();
    assert_eq!(full, ["Network adapter 1", "Network adapter 2", "GPU 1"]);
    assert_eq!(named[2].name, "GPU", "alone of its kind");
    assert_eq!(
        resource_name(K::Net, &a, &DeviceNames::default(), None),
        "Network"
    );
    let wifi = DeviceNames::from_items([("net.0.entity", a.as_str()), ("net.0.alias", "Wi-Fi")]);
    assert_eq!(resource_name(K::Net, &a, &wifi, None), "Network Wi-Fi");
    for n in &named {
        let (name, full) = (&n.name, &n.full);
        assert!(
            !full.contains("0000000") && !name.contains('{'),
            "{name}, {full}"
        );
    }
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

/// Item 323: the limiter's line never names a lead that is not positive at the two decimals printed; a limiter whose
/// bar is level with or below the next row's (a held burst seen on live data) gets no line.
#[test]
fn no_lead_is_named_when_the_limiter_does_not_lead() {
    use ResourceKind as K;
    let p = p();
    for (disk, cpu) in [(0.0, 0.31), (0.5, 0.5), (0.504, 0.5)] {
        let rows = vec![
            res(K::Disk, Some(disk), Role::Dominant),
            res(K::Cpu1T, Some(cpu), Role::Off),
        ];
        let b = saturation(&rows, false, &drives_inventory());
        assert_eq!(
            why_line(Some(State::Limited), None, &b.rows, &p, Some(0.42)),
            None,
            "limiter {disk}, next {cpu}"
        );
    }
}

/// Item 323: an integrated GPU without a score this second is not listed, so the discrete GPU and its VRAM, the only
/// ones shown of their kinds, read "GPU" and "VRAM" (live data showed "GPU AMD Radeon..." cut short); the hover text
/// keeps the full name.
#[test]
fn a_single_shown_gpu_is_named_by_its_kind() {
    use ResourceKind as K;
    let devices = DeviceNames::from_items([
        ("gpu.0.device", "1002:7550"),
        ("gpu.0.name", "AMD Radeon RX 9070"),
        ("gpu.0.kind", "discrete"),
        ("gpu.1.device", "1002:13C0"),
        ("gpu.1.name", "AMD Radeon(TM) Graphics"),
        ("gpu.1.kind", "integrated"),
    ]);
    let unscored = |kind| StoredResource {
        kind,
        entity: gpu("13C0"),
        score: None,
        role: Some(Role::Off),
    };
    let rows = vec![
        res(K::CpuAll, Some(0.2), Role::Off),
        res(K::Gpu, Some(0.95), Role::Dominant),
        res(K::Vram, Some(0.5), Role::On),
        unscored(K::Gpu),
        unscored(K::Vram),
    ];
    let b = saturation(&rows, false, &devices);
    assert_eq!(names(&b), ["GPU", "VRAM", "CPU (all cores)"]);
    assert_eq!(b.rows[0].full, "GPU AMD Radeon RX 9070");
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

/// The answer of a `QuerySeriesMeans` of one minute: each series' mean.
fn means(values: &[(u32, f32)]) -> Result<(SeriesData, ColumnMeans), SourceError> {
    let data = answer(Tier::Minute, values)?;
    Ok((
        data,
        ColumnMeans::means_only(values.iter().map(|(_, v)| vec![*v]).collect()),
    ))
}

/// Item 527 (BC-3431): an answer to the record of the second explained, its own or its minute's means, counts the
/// second as asked on the connection it came over, as its Explain's answer does. A second past the raw retention asks
/// its record alone: asked while the service was away (on no connection), it was asked a second time on the next
/// connection (527-correctness-2).
#[test]
fn an_answer_to_the_record_counts_the_second_as_asked_on_its_connection() {
    use super::super::{Explained, TimelineState};
    let t = Timestamp::from_secs(1_791_072_000);
    let (on, later) = (
        Some(Timestamp::from_secs(100)),
        Some(Timestamp::from_secs(200)),
    );
    let series = catalogue(&[("label.state", EntityKey::system())]);
    for (case, scope) in [("its own", Scope::Second), ("its minute's", Scope::Minute)] {
        let mut s = TimelineState {
            explained: Some(Explained {
                at: t,
                refresh: 0,
                connection: None,
            }),
            second: SecondRecord {
                asked: Some(Asked {
                    at: t,
                    scope,
                    pending: vec![7],
                    values: Vec::new(),
                    past_raw: false,
                }),
                ..SecondRecord::default()
            },
            ..TimelineState::default()
        };
        let next = match scope {
            Scope::Second => s.accept_record(7, &answer(Tier::Raw, &[(1, 2.0)]), &series, on),
            Scope::Minute => s.accept_record_means(7, &means(&[(1, 2.0)]), &series, on),
        };
        assert_eq!(next, Next::Taken, "{case}");
        assert_eq!(
            [s.stale_second(0, on), s.stale_second(0, later)],
            [None, Some(t)],
            "{case}"
        );
    }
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

/// Item 318 (review m3): the classifier's role "off" has one word wherever Bottlenecks and Measurements name it: an
/// off row's word, the value of a `label.role.*` series, the Saturation heading's and the fold's hover texts. They
/// read "off" or nothing ("A resource turns on ... and off after 5 s below 0.4", "... that are off and below 0.4").
/// The fold's hover text says that the fold is not every resource not saturated: the CPU, memory and a discrete GPU
/// keep their rows.
#[test]
fn the_lowest_state_has_one_word() {
    let row = ScoreRow {
        kind: ResourceKind::Mem,
        entity: EntityKey::memory(),
        name: "Memory".to_owned(),
        full: "Memory".to_owned(),
        score: 0.05,
        role: Some(Role::Off),
    };
    assert_eq!(row.role_word(), Some(NOT_SATURATED_WORD));
    assert_eq!(
        crate::ui::format::state_text("label.role.mem", 0.0).as_deref(),
        Some(NOT_SATURATED_WORD)
    );
    assert!(NOT_SATURATED_WORD.eq_ignore_ascii_case(NOT_SATURATED));
    for hover in [HEADING_HOVER, NOT_SATURATED_HOVER] {
        let words: Vec<&str> = hover
            .split(|c: char| !c.is_alphanumeric())
            .filter(|w| !w.is_empty())
            .collect();
        assert!(!words.contains(&"off"), "{hover}");
        assert!(hover.contains(NOT_SATURATED_WORD), "{hover}");
    }
    assert!(NOT_SATURATED_HOVER.contains("always have a row"));
}

/// BC-3249: every row of the block fits the width it is given, its role word included. Before, the bars were
/// sized for a 75-point word column while the words and the blank kept for them take their own width ("not
/// saturated" about 85 points at the body size), so each row ran past the 360-point Explain panel.
#[test]
fn each_row_with_its_role_word_fits_the_panel_width() {
    use ResourceKind as K;
    use std::sync::{Arc, Mutex};
    let row = |kind: K, name: &str, score: f64, role: Role| ScoreRow {
        kind,
        entity: entity(kind),
        name: name.to_owned(),
        full: name.to_owned(),
        score,
        role: Some(role),
    };
    let block = Saturation {
        rows: vec![
            row(K::Gpu, "GPU", 0.97, Role::Dominant),
            row(K::Cpu1T, "CPU (single thread)", 0.6, Role::Excluded),
            row(K::Disk, "Disk WDC WD80EAZZ-00BKLB0 (D:)", 0.45, Role::On),
            row(K::Mem, "Memory", 0.05, Role::Off),
        ],
        off: Vec::new(),
    };
    for width in [crate::ui::pages::timeline::EXPLAIN_WIDTH, 300.0, 520.0] {
        let used = Arc::new(Mutex::new(0.0f32));
        let seen = Arc::clone(&used);
        let shown = block.clone();
        let mut h = egui_kittest::Harness::builder()
            .with_size(egui::vec2(width + 100.0, 400.0))
            .with_pixels_per_point(1.0)
            .build_ui(move |ui| {
                ui.ctx().set_fonts(crate::ui::fonts::embedded());
                let r = ui.allocate_ui(egui::vec2(width, 300.0), |ui| {
                    ui.set_width(width);
                    show(ui, &shown, false, false, &p());
                });
                if let Ok(mut w) = seen.lock() {
                    *w = r.response.rect.width();
                }
            });
        h.run();
        let used = *used.lock().expect("width");
        assert!(
            used <= width + 0.5,
            "{width}: the rows take {used:.1} points"
        );
    }
}

/// BC-3249: the word column is measured from [`ROLE_WORDS`], so it lists the word of every role.
#[test]
fn the_word_column_knows_every_role_word() {
    for role in [Role::Dominant, Role::On, Role::Excluded, Role::Off] {
        let row = ScoreRow {
            kind: ResourceKind::Mem,
            entity: EntityKey::memory(),
            name: "Memory".to_owned(),
            full: "Memory".to_owned(),
            score: 0.5,
            role: Some(role),
        };
        let word = row.role_word().expect("a word");
        assert!(ROLE_WORDS.contains(&word), "{role:?}: {word:?}");
    }
}
