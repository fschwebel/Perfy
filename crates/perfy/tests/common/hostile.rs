//! Hostile data for the window (AGENTS.md section 15, BC-760): a committed trace turned, by a seeded generator, into
//! what a broken or newer collector, a driver or a vendor library could deliver: any subset of the series, metrics,
//! sources and entities the window has never heard of, units that do not belong to the metric, state and tag codes
//! out of range, flags in every combination, absurd values (NaN, infinities, negatives, huge and tiny numbers),
//! process rows at their extremes and a status list with unknown sources. The window must draw whatever it gets.

use perfy_model::frame::{Sample, SampleFlags};
use perfy_model::identity::{EntityKey, MetricName, SeriesId, SourceName};
use perfy_model::process::{ProcessSection, ProcessTick};
use perfy_model::status::{ReasonCode, SourceStatus};
use perfy_model::time::Timestamp;
use perfy_model::units::Unit;
use perfy_replay::trace::Trace;
use perfy_testkit::rng::Rng;
use perfy_wire::advice::{
    AdviceItem, AdviceReply, CompareReply, EVIDENCE_CAUSE, EVIDENCE_WHEN, EstimateLine,
    EvidenceLine, ItemState, Line,
};
use perfy_wire::health::{AnalyticsCounters, FrameTimingCounters, HealthReply, PageCounts};
use perfy_wire::timeline::{
    EpisodeLine, LabelState, Name, NameSeconds, SessionLine, TimelinePer, TimelineReply,
    TimelineRun,
};
use perfy_wire::ui::{ServiceState, SourceEntry, StatusReply};
use std::collections::BTreeSet;

/// Values that break arithmetic, formatting and scaling.
pub const ABSURD: [f64; 16] = [
    f64::NAN,
    f64::INFINITY,
    f64::NEG_INFINITY,
    -1.0,
    -40.0,
    -1e300,
    1e300,
    f64::MAX,
    f64::MIN,
    f64::MIN_POSITIVE,
    f64::EPSILON,
    -0.0,
    0.0,
    9_007_199_254_740_993.0,
    1e-300,
    1e15,
];

/// Text a device could report: empty, wide, combining marks, right-to-left, control characters, very long.
pub fn text(rng: &mut Rng) -> String {
    match rng.below(8) {
        0 => String::new(),
        1 => "\u{202e}rtl\u{0301}\u{0301}\u{200b}".to_owned(),
        2 => "W\u{ec}de \u{4e2d}\u{6587} \u{1f525}".repeat(1 + rng.below(40) as usize),
        3 => "x".repeat(300 + rng.below(3000) as usize),
        4 => "tab\there\nnew line\r\u{1b}[31mred".to_owned(),
        5 => " ".repeat(1 + rng.below(80) as usize),
        6 => "0".to_owned(),
        _ => format!("name {}", rng.next_u64()),
    }
}

/// An absurd or out-of-range value: a number that breaks arithmetic, a small integer (a state, tag or reason code
/// the window may not know) or any bit pattern.
pub fn value(rng: &mut Rng) -> f64 {
    match rng.below(4) {
        0 => ABSURD[rng.below(ABSURD.len() as u64) as usize],
        1 => rng.range_i64(-3, 300) as f64,
        2 => f64::from_bits(rng.next_u64()),
        _ => rng.unit_f64() * 10f64.powi(rng.range_i64(-12, 15) as i32),
    }
}

/// Any combination of the flags this build knows, a flag added later included (BC-3428).
fn flags(rng: &mut Rng) -> SampleFlags {
    SampleFlags::from_bits(rng.next_u64() as u8 & SampleFlags::ALL.bits())
        .unwrap_or(SampleFlags::NONE)
}

/// `base` made hostile by `rng`: the share of series kept, renamed, re-united and corrupted differs from case to
/// case, and a case may keep everything, drop everything or corrupt every value.
pub fn trace(rng: &mut Rng, mut trace: Trace) -> Trace {
    let keep = [0.0, 0.1, 0.5, 0.9, 1.0][rng.below(5) as usize];
    let bad = [0.0, 0.02, 0.2, 1.0][rng.below(4) as usize];
    let kept: BTreeSet<SeriesId> = trace
        .header
        .series
        .iter()
        .filter(|_| rng.chance(keep))
        .map(|s| s.id)
        .collect();
    trace.header.series.retain(|s| kept.contains(&s.id));
    for series in &mut trace.header.series {
        let id = series.id.0;
        if rng.chance(0.15)
            && let Ok(metric) = MetricName::new(&format!("zz.unknown{id}"))
        {
            series.desc.key.metric = metric;
        }
        if rng.chance(0.1)
            && let Ok(source) = SourceName::new(&format!("zz-new{}", rng.below(4)))
        {
            series.desc.key.source = source;
        }
        if rng.chance(0.1) {
            let name = format!("{id} {}", text(rng).replace(char::is_control, ""));
            let entity = match rng.below(4) {
                0 => EntityKey::chip(&name),
                1 => EntityKey::gpu(&name),
                2 => EntityKey::disk(&name, &format!("serial{id}")),
                _ => EntityKey::net(&name),
            };
            if let Ok(entity) = entity {
                series.desc.key.entity = entity;
            }
        }
        if rng.chance(0.1) {
            series.desc.unit = Unit::all()[rng.below(Unit::all().len() as u64) as usize];
        }
    }
    for frame in &mut trace.frames {
        frame.samples.retain(|(id, _)| kept.contains(id));
        for (_, sample) in &mut frame.samples {
            if rng.chance(bad) {
                *sample = Sample {
                    value: if rng.chance(0.1) {
                        None
                    } else {
                        Some(value(rng))
                    },
                    flags: flags(rng),
                };
            }
        }
    }
    for section in &mut trace.processes {
        if rng.chance(bad) {
            hostile_processes(rng, section);
        }
    }
    trace
}

fn count(rng: &mut Rng) -> u64 {
    [0, 1, u64::from(u32::MAX), u64::MAX, rng.next_u64()][rng.below(5) as usize]
}

fn hostile_processes(rng: &mut Rng, section: &mut ProcessSection) {
    let tick: &mut ProcessTick = &mut section.data;
    for row in &mut tick.rows {
        if rng.chance(0.5) {
            row.image = text(rng).into();
        }
        row.pid = count(rng);
        row.parent_pid = count(rng);
        row.create_time = [0, i64::MIN, i64::MAX, -1][rng.below(4) as usize];
        row.cpu_time = rng.chance(0.7).then(|| rng.edgy_i64());
        row.working_set = count(rng);
        row.private_bytes = count(rng);
        row.io_read_bytes = rng.chance(0.7).then(|| count(rng));
        row.io_write_bytes = rng.chance(0.7).then(|| count(rng));
        row.threads = count(rng) as u32;
        row.saturated_threads = count(rng) as u32;
        row.max_thread_busy = rng.chance(0.7).then(|| value(rng));
        if let Some(gpu) = &mut row.gpu {
            gpu.util_3d = value(rng);
            gpu.util_compute = value(rng);
            gpu.util_video_codec = value(rng);
        }
    }
    tick.other.processes = count(rng) as u32;
    tick.other.cpu_time = rng.edgy_i64();
    tick.other.private_bytes = count(rng);
    tick.other.io_bytes = count(rng);
}

/// An inventory snapshot as a broken or newer collector could send it (LAP-06): the laptop's facts of
/// `perfy::ui::fixture::LAPTOP_FACTS` and some of a desktop's, each value kept or replaced by hostile text or an
/// absurd number, a battery count that is not one ("-1", "4294967296", "two", "", huge), facts of batteries the
/// count does not cover, and keys the window does not know.
pub fn inventory(rng: &mut Rng, at: Timestamp) -> perfy_wire::ui::InventorySnapshot {
    let mut items: Vec<(String, String)> = perfy::ui::fixture::LAPTOP_FACTS
        .iter()
        .chain(&[
            ("cpu.name", "AMD Ryzen 9 9950X3D"),
            ("gpu.0.name", "AMD Radeon RX 9070"),
            ("gpu.0.device", "1002:7550"),
            ("disk.0.model", "WD_BLACK SN850X 4000GB"),
            ("power.plan", "Balanced"),
        ])
        .map(|(k, v)| {
            let v = match rng.below(4) {
                0 => text(rng),
                1 => format!("{}", value(rng)),
                _ => (*v).to_owned(),
            };
            ((*k).to_owned(), v)
        })
        .collect();
    let count = [
        "-1",
        "4294967296",
        "two",
        "",
        "0",
        "3",
        "18446744073709551616",
    ];
    if rng.chance(0.5)
        && let Some(c) = items.iter_mut().find(|(k, _)| k == "battery.count")
    {
        c.1 = count[rng.below(count.len() as u64) as usize].to_owned();
    }
    for n in 0..rng.below(4) {
        let n = [1, 7, 4_294_967_295u64][n as usize % 3];
        for field in [
            "name",
            "maker",
            "kind",
            "chemistry",
            "design",
            "units",
            "refused",
            "zz_new",
        ] {
            items.push((format!("battery.{n}.{field}"), text(rng)));
        }
    }
    if rng.chance(0.3) {
        items.push(("battery.error".to_owned(), text(rng)));
    }
    if rng.chance(0.3) {
        items.push(("battery.source".to_owned(), text(rng)));
    }
    if rng.chance(0.3) {
        items.push((format!("zz.unknown{}", rng.below(9)), text(rng)));
    }
    perfy_wire::ui::InventorySnapshot {
        taken_at: at,
        items: items
            .into_iter()
            .filter_map(|(k, v)| {
                Some(perfy_wire::ui::InventoryItem {
                    key: perfy_wire::ui::InventoryKey::new(&k).ok()?,
                    value: v,
                })
            })
            .collect(),
    }
}

/// A status list of sources the window does not know, with every kind of status and reason code, and details as
/// long as text can be.
pub fn status(rng: &mut Rng) -> StatusReply {
    let sources = (0..rng.below(12))
        .filter_map(|i| {
            let reason = ReasonCode::all()[rng.below(ReasonCode::all().len() as u64) as usize];
            let detail = text(rng);
            let status = match rng.below(4) {
                0 => SourceStatus::Ok,
                1 => SourceStatus::Degraded { reason, detail },
                2 => SourceStatus::Unavailable { reason, detail },
                _ => SourceStatus::Disabled { reason },
            };
            let name = if rng.chance(0.5) {
                format!("zz-source{i}")
            } else {
                ["pdh-cpu", "nvml", "emi", "rmsdk", "pawnio", "adlx"][rng.below(6) as usize]
                    .to_owned()
            };
            Some(SourceEntry {
                source: SourceName::new(&name).ok()?,
                status,
            })
        })
        .collect();
    StatusReply {
        state: ServiceState::ALL[rng.below(ServiceState::ALL.len() as u64) as usize],
        config_error: rng.chance(0.3),
        no_agent_in_session: rng.chance(0.5),
        sources,
    }
}

fn line(rng: &mut perfy_testkit::Rng) -> Line {
    Line(text(rng))
}

fn moment(rng: &mut perfy_testkit::Rng) -> Timestamp {
    Timestamp::from_micros(rng.edgy_i64())
}

fn hostile_item(rng: &mut perfy_testkit::Rng, item: &mut AdviceItem) {
    if rng.chance(0.5) {
        item.title = line(rng);
        item.summary = line(rng);
        item.state_text = line(rng);
    }
    item.score = rng.chance(0.7).then(|| value(rng) as f32);
    if rng.chance(0.3) {
        item.evidence.clear();
    }
    for evidence in &mut item.evidence {
        evidence.source = line(rng);
        evidence.value = line(rng);
    }
    if rng.chance(0.3) {
        item.actions = (0..rng.below(40)).map(|_| line(rng)).collect();
    }
    item.purchase = rng.chance(0.3).then(|| line(rng));
    item.ceiling = rng.chance(0.3).then(|| line(rng));
    // Any state, so that every group of the Advice page gets items; a cause and episodes of any text (DEC-206).
    if rng.chance(0.5) {
        item.state = ItemState::ALL[rng.below(ItemState::ALL.len() as u64) as usize];
    }
    for source in [EVIDENCE_CAUSE, EVIDENCE_WHEN] {
        if rng.chance(0.3) {
            item.evidence.insert(
                0,
                EvidenceLine {
                    source: Line(source.to_owned()),
                    value: line(rng),
                },
            );
        }
    }
}

/// An advice reply with absurd numbers, texts and times, workloads the window does not know and lists of any length.
pub fn advice(rng: &mut perfy_testkit::Rng, mut reply: AdviceReply) -> AdviceReply {
    reply.at = moment(rng);
    reply.from = moment(rng);
    reply.to = moment(rng);
    reply.inventory_at = rng.chance(0.5).then(|| moment(rng));
    for item in reply.day0.iter_mut().chain(reply.cross.iter_mut()) {
        hostile_item(rng, item);
    }
    for block in &mut reply.workloads {
        block.workload = rng.below(256) as u8;
        block.sessions = count(rng) as u32;
        block.seconds = count(rng);
        block.days = count(rng) as u32;
        block.confidence = rng.chance(0.7).then(|| value(rng) as f32);
        block.fps_p50 = rng.chance(0.7).then(|| value(rng) as f32);
        block.fps_p1 = rng.chance(0.7).then(|| value(rng) as f32);
        for share in block.states.iter_mut().chain(block.limiters.iter_mut()) {
            share.share = value(rng) as f32;
            if rng.chance(0.3) {
                share.name = line(rng);
            }
        }
        for item in &mut block.items {
            hostile_item(rng, item);
        }
    }
    for event in &mut reply.events {
        event.at = moment(rng);
        event.text = line(rng);
    }
    reply
}

fn estimate(rng: &mut perfy_testkit::Rng, e: &mut EstimateLine) {
    e.n = count(rng) as u32;
    e.mean = value(rng);
    e.lo = rng.chance(0.7).then(|| value(rng));
    e.hi = rng.chance(0.7).then(|| value(rng));
}

/// A comparison reply with absurd estimates, intervals, shares, times and names.
pub fn comparison(rng: &mut perfy_testkit::Rng, mut reply: CompareReply) -> CompareReply {
    for side in [&mut reply.a, &mut reply.b] {
        side.from = moment(rng);
        side.to = moment(rng);
        side.units = count(rng) as u32;
        side.seconds = count(rng);
    }
    for metric in &mut reply.metrics {
        if rng.chance(0.3) {
            metric.name = line(rng);
            metric.unit = line(rng);
        }
        for e in [&mut metric.a, &mut metric.b, &mut metric.diff] {
            match e {
                Some(e) if rng.chance(0.8) => estimate(rng, e),
                _ if rng.chance(0.3) => *e = None,
                _ => {}
            }
        }
    }
    for pair in &mut reply.limiters {
        pair.a = value(rng) as f32;
        pair.b = value(rng) as f32;
    }
    reply
}

fn name(rng: &mut perfy_testkit::Rng) -> Name {
    Name::cut(&text(rng)).unwrap_or_else(|| Name::cut("x").expect("a name"))
}

fn names(rng: &mut perfy_testkit::Rng) -> Vec<Name> {
    (0..rng.below(12)).map(|_| name(rng)).collect()
}

fn shares(rng: &mut perfy_testkit::Rng) -> Vec<perfy_wire::advice::Share> {
    (0..rng.below(12))
        .map(|_| perfy_wire::advice::Share {
            name: line(rng),
            share: value(rng) as f32,
        })
        .collect()
}

fn state(rng: &mut perfy_testkit::Rng) -> LabelState {
    LabelState::ALL[rng.below(LabelState::ALL.len() as u64) as usize]
}

/// Item 531: not-read spans as no service sends them: overlapping, reversed, empty, outside the reply's range, at
/// absurd times, and more than the wire's cap (`perfy_wire::timeline::MAX_NOT_READ`); with `near`, most of their
/// ends lie within that range or a little outside it.
pub fn not_read(
    rng: &mut perfy_testkit::Rng,
    near: Option<(Timestamp, Timestamp)>,
) -> Vec<perfy_wire::timeline::NotReadSpan> {
    use perfy_wire::timeline::{NotReadCause, NotReadSpan};
    let n = if rng.chance(0.2) {
        1_000
    } else {
        rng.below(40)
    };
    let end = |rng: &mut perfy_testkit::Rng| match near {
        Some((from, to)) if rng.chance(0.8) && from < to => {
            let len = to.micros().saturating_sub(from.micros());
            Timestamp::from_micros(
                from.micros()
                    .saturating_add(rng.range_i64(-len / 10, len.saturating_add(len / 10))),
            )
        }
        _ => moment(rng),
    };
    (0..n)
        .map(|_| NotReadSpan {
            from: end(rng),
            to: end(rng),
            cause: NotReadCause::ALL[rng.below(NotReadCause::ALL.len() as u64) as usize],
        })
        .collect()
}

/// Item 593: more disjoint not-read spans than the window keeps (`MAX_NOT_READ`), inside `range`, so that the window's
/// own drops are added to a count left out; none when the range is too short or reversed.
pub fn dense_not_read(
    rng: &mut perfy_testkit::Rng,
    range: (Timestamp, Timestamp),
) -> Vec<perfy_wire::timeline::NotReadSpan> {
    use perfy_wire::timeline::{MAX_NOT_READ, NotReadCause, NotReadSpan};
    let n = MAX_NOT_READ as i64 + 1 + rng.below(100) as i64;
    let (from, to) = (range.0.micros(), range.1.micros());
    let step = to.saturating_sub(from) / n.saturating_mul(2);
    if from >= to || step < 1 {
        return Vec::new();
    }
    (0..n)
        .map(|i| NotReadSpan {
            from: Timestamp::from_micros(from + 2 * i * step),
            to: Timestamp::from_micros(from + (2 * i + 1) * step),
            cause: NotReadCause::ALL[rng.below(NotReadCause::ALL.len() as u64) as usize],
        })
        .collect()
}

/// Item 593: the count of not-read spans a service left out (`TimelineNotRead::not_read_left_out`), as no service
/// counts them: none, one, the most a `u32` holds and its neighbours (what the window adds its own drops to,
/// saturating), and random values of any size.
pub fn not_read_left_out(rng: &mut perfy_testkit::Rng) -> u32 {
    match rng.below(7) {
        0 => 0,
        1 => 1,
        2 => u32::MAX,
        3 => u32::MAX - 1,
        4 => u32::MAX - rng.below(300) as u32,
        5 => rng.below(1_000) as u32,
        _ => rng.next_u64() as u32,
    }
}

/// A timeline reply with runs, episodes and sessions of any length, at any time, with absurd numbers and names.
pub fn timeline(rng: &mut perfy_testkit::Rng) -> TimelineReply {
    let runs = (0..rng.below(30))
        .map(|_| TimelineRun {
            from: moment(rng),
            to: moment(rng),
            seconds: count(rng) as u32,
            state: state(rng),
            limiter: rng.chance(0.7).then(|| name(rng)),
            also_on: names(rng),
            workload: rng.chance(0.7).then(|| rng.below(256) as u8),
            confidence: rng.chance(0.7).then(|| value(rng) as f32),
            reason: rng.chance(0.7).then(|| name(rng)),
            tags: names(rng),
        })
        .collect();
    let episodes = (0..rng.below(12))
        .map(|_| EpisodeLine {
            start: moment(rng),
            end: moment(rng),
            resource: name(rng),
            sustained: rng.chance(0.5),
            confidence: value(rng) as f32,
            workload: rng.chance(0.7).then(|| rng.below(256) as u8),
            tags: names(rng),
            top: shares(rng),
        })
        .collect();
    let sessions = (0..rng.below(12))
        .map(|_| SessionLine {
            start: moment(rng),
            end: moment(rng),
            workload: rng.below(256) as u8,
            seconds: count(rng) as u32,
            limiters: (0..rng.below(8))
                .map(|_| NameSeconds {
                    name: name(rng),
                    seconds: count(rng) as u32,
                })
                .collect(),
            top: shares(rng),
            fps_p50: rng.chance(0.7).then(|| value(rng) as f32),
            fps_p1: rng.chance(0.7).then(|| value(rng) as f32),
        })
        .collect();
    TimelineReply {
        from: moment(rng),
        to: moment(rng),
        per: TimelinePer::ALL[rng.below(TimelinePer::ALL.len() as u64) as usize],
        workload: rng.chance(0.5).then(|| rng.below(256) as u8),
        runs,
        runs_left_out: count(rng) as u32,
        episodes,
        episodes_left_out: count(rng) as u32,
        sessions,
        sessions_left_out: count(rng) as u32,
        // Any kind the wire carries: the changes, annotations and runs of a Timeline reply and the kinds only Sessions
        // shows (BC-3428).
        events: (0..rng.below(8))
            .map(|_| perfy_wire::advice::EventLine {
                at: moment(rng),
                kind: perfy_wire::advice::EventKind::ALL
                    [rng.below(perfy_wire::advice::EventKind::ALL.len() as u64) as usize],
                text: line(rng),
            })
            .collect(),
        notes: (0..rng.below(8)).map(|_| line(rng)).collect(),
    }
}

/// A Sessions reply with sessions and events of any length, at any time, in any order (the window must not rely
/// on the wire's order checks), with absurd numbers, unknown workload codes, every event kind and hostile texts.
pub fn sessions(rng: &mut perfy_testkit::Rng) -> perfy_wire::sessions::SessionsReply {
    use perfy_wire::sessions::{Peak, SessionSummary, SessionsReply, StateSeconds};
    let sessions = (0..rng.below(14))
        .map(|_| SessionSummary {
            start: moment(rng),
            end: moment(rng),
            workload: rng.below(256) as u8,
            seconds: count(rng) as u32,
            states: (0..rng.below(6))
                .map(|_| StateSeconds {
                    state: state(rng),
                    seconds: count(rng) as u32,
                })
                .collect(),
            limiters: (0..rng.below(10))
                .map(|_| NameSeconds {
                    name: name(rng),
                    seconds: count(rng) as u32,
                })
                .collect(),
            peaks: (0..rng.below(10))
                .map(|_| Peak {
                    name: name(rng),
                    score: value(rng) as f32,
                })
                .collect(),
            top: shares(rng),
            fps_p50: rng.chance(0.7).then(|| value(rng) as f32),
            fps_p1: rng.chance(0.7).then(|| value(rng) as f32),
        })
        .collect();
    SessionsReply {
        from: moment(rng),
        to: moment(rng),
        workload: rng.chance(0.5).then(|| rng.below(256) as u8),
        sessions,
        sessions_left_out: count(rng) as u32,
        events: (0..rng.below(16))
            .map(|_| perfy_wire::advice::EventLine {
                at: moment(rng),
                kind: perfy_wire::advice::EventKind::ALL
                    [rng.below(perfy_wire::advice::EventKind::ALL.len() as u64) as usize],
                text: line(rng),
            })
            .collect(),
        events_left_out: count(rng) as u32,
        notes: (0..rng.below(8)).map(|_| line(rng)).collect(),
    }
}

/// Health counters at their extremes (a page size of zero, more free pages than pages).
pub fn health(rng: &mut perfy_testkit::Rng) -> HealthReply {
    HealthReply {
        pages: rng.chance(0.8).then(|| PageCounts {
            page_size: count(rng),
            page_count: count(rng),
            freelist_count: count(rng),
        }),
        analytics: rng.chance(0.8).then(|| AnalyticsCounters {
            queued: count(rng),
            dropped: count(rng),
            written: count(rng),
            errors: count(rng),
            foreground_refused: count(rng),
            targets_refused: count(rng),
        }),
        frame_timing: rng.chance(0.8).then(|| FrameTimingCounters {
            targets_gone: count(rng),
            unconfirmed: count(rng),
            session_stop_failures: count(rng),
        }),
        disk_full: rng.chance(0.5),
        store_error: rng.chance(0.5),
    }
}

/// History and recording settings a broken or newer service could send (#87, #88), valid on the wire: any choice,
/// a shortening from any longer choice (the longest has none) whose grace has any times (in the past, at the ends of
/// time), a stop at any time, sizes from zero to `u64::MAX`, any ratio and day count, and a file error of hostile
/// text.
pub fn settings(rng: &mut Rng) -> perfy_wire::settings::SettingsReply {
    use perfy_model::retention::Choice;
    use perfy_wire::settings::{MeasuredProfile, PendingChange, Recording, SettingsReply};
    let all = Choice::all();
    let choice = all[rng.below(all.len() as u64) as usize];
    let time = |rng: &mut Rng| Timestamp::from_micros(rng.edgy_i64());
    // The kept choice of a shortening keeps more than the reply's: a higher code, the wire's rule. Picked by that
    // rule, not by a choice's place in the list or by naming the longest (BC-3428).
    let longer: Vec<Choice> = all
        .iter()
        .copied()
        .filter(|c| c.code() > choice.code())
        .collect();
    let pending = (!longer.is_empty() && rng.chance(0.5)).then(|| {
        let kept = longer[rng.below(longer.len() as u64) as usize];
        let at = time(rng);
        let before = |rng: &mut Rng| {
            rng.chance(0.6)
                .then(|| Timestamp::from_micros(rng.range_i64(i64::MIN, at.micros())))
        };
        PendingChange {
            kept,
            not_before: Timestamp::from_micros(rng.range_i64(i64::MIN, at.micros())),
            at,
            raw_before: before(rng),
            minute_before: before(rng),
            history_before: before(rng),
        }
    });
    let bytes = |rng: &mut Rng| rng.chance(0.8).then(|| count(rng));
    let ratio = |rng: &mut Rng| {
        rng.chance(0.8)
            .then(|| [0, 1, 1000, u32::MAX][rng.below(4) as usize])
    };
    SettingsReply {
        choice,
        pending,
        recording: if rng.chance(0.5) {
            Recording::On
        } else {
            Recording::Stopped { since: time(rng) }
        },
        error: rng.chance(0.3).then(|| {
            let t: String = text(rng).chars().take(60).collect();
            if t.is_empty() { "x".to_owned() } else { t }
        }),
        profile: MeasuredProfile {
            raw_bytes_per_day: bytes(rng),
            minute_bytes_per_day: bytes(rng),
            hour_bytes_per_day: bytes(rng),
            rest_bytes_per_day: bytes(rng),
            overhead_permille: ratio(rng),
            recording_permille: rng.chance(0.8).then(|| rng.below(1001) as u32),
            observed_days: [0, 1, u32::MAX][rng.below(3) as usize],
        },
    }
}
