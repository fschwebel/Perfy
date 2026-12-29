//! Generators of valid wire messages for the property tests and the mutation campaigns.
//!
//! Sizes are biased towards small and edge values; full-size messages are built explicitly in the
//! cap tests instead, so that the property tests stay fast.

#![allow(dead_code)]

pub mod examples;

use perfy_model::frame::{GroupFrame, GroupId, Sample, SampleFlags};
use perfy_model::identity::{
    EntityKey, MetricName, SeriesDesc, SeriesId, SeriesKey, SeriesKind, SourceName,
};
use perfy_model::status::{ReasonCode, SourceStatus};
use perfy_model::time::Timestamp;
use perfy_model::units::{Resolution, Unit};
use perfy_testkit::rng::Rng;
use perfy_wire::advice::{
    AdviceItem, AdviceReply, CompareReply, CompareRequest, EstimateLine, EventLine, EvidenceLine,
    ItemConfidence, ItemCost, ItemSeverity, ItemState, LimiterPair, Line, MAX_ACTIONS, MAX_AFTER,
    MAX_INPUTS, MAX_MISSING, MAX_NOTES, MAX_STATES, MAX_WARNINGS, MetricLine, Share, SideLine,
    WorkloadBlock,
};
use perfy_wire::ui::*;

/// A list length: mostly 0 to 3, sometimes up to `min(max, 40)`.
pub fn size(rng: &mut Rng, max: usize) -> usize {
    let limit = if rng.chance(0.75) { 3 } else { 40 };
    rng.below(limit.min(max) as u64 + 1) as usize
}

pub fn pick<T: Clone>(rng: &mut Rng, items: &[T]) -> T {
    items[rng.below(items.len() as u64) as usize].clone()
}

pub fn u64v(rng: &mut Rng) -> u64 {
    rng.edgy_i64() as u64
}

pub fn u32v(rng: &mut Rng) -> u32 {
    rng.edgy_i64() as u32
}

pub fn timestamp(rng: &mut Rng) -> Timestamp {
    Timestamp::from_micros(rng.edgy_i64())
}

pub fn f64v(rng: &mut Rng) -> f64 {
    if rng.chance(0.5) {
        return pick(
            rng,
            &[
                0.0,
                -0.0,
                1.0,
                -1.5,
                0.1,
                f64::MAX,
                f64::MIN,
                f64::MIN_POSITIVE,
                5e-324,
            ],
        );
    }
    loop {
        let v = f64::from_bits(rng.next_u64());
        if v.is_finite() {
            return v;
        }
    }
}

pub fn f32v(rng: &mut Rng) -> f32 {
    if rng.chance(0.5) {
        return pick(rng, &[0.0, -0.0, 1.0, -1.5, 0.1, f32::MAX, f32::MIN, 1e-45]);
    }
    loop {
        let v = f32::from_bits(rng.next_u64() as u32);
        if v.is_finite() {
            return v;
        }
    }
}

/// UTF-8 text of at most `max` bytes, with multi-byte, control and bidi characters.
pub fn text(rng: &mut Rng, max: usize) -> String {
    const POOL: [char; 12] = [
        'a',
        'Z',
        '0',
        ' ',
        '\n',
        '\r',
        '\u{0}',
        'é',
        '€',
        '\u{202E}',
        '\u{1D11E}',
        '%',
    ];
    let budget = if rng.chance(0.1) { max } else { size(rng, max) };
    let mut out = String::new();
    loop {
        let c = pick(rng, &POOL);
        if out.len() + c.len_utf8() > budget {
            return out;
        }
        out.push(c);
    }
}

pub fn build_id(rng: &mut Rng) -> BuildId {
    let len = 1 + rng.below(MAX_BUILD_ID as u64) as usize;
    let s: String = (0..len)
        .map(|_| char::from(0x21 + rng.below(0x7f - 0x21) as u8))
        .collect();
    BuildId::new(&s).expect("printable ASCII")
}

fn word(rng: &mut Rng, alphabet: &[u8], max: usize) -> String {
    let len = 1 + rng.below(max as u64) as usize;
    (0..len).map(|_| char::from(pick(rng, alphabet))).collect()
}

pub fn source_name(rng: &mut Rng) -> SourceName {
    if rng.chance(0.5) {
        let name = pick(rng, &["pdh", "emi", "adlx", "rmsdk", "pawnio", "d3dkmt"]);
        return SourceName::new(name).expect("valid");
    }
    SourceName::new(&word(rng, b"abz09-", 32)).expect("valid")
}

pub fn metric(rng: &mut Rng) -> MetricName {
    if rng.chance(0.5) {
        let name = pick(rng, &["cpu.busy", "gpu.temp", "disk.read.bytes", "x"]);
        return MetricName::new(name).expect("valid");
    }
    let words = 1 + rng.below(4) as usize;
    let name: Vec<String> = (0..words).map(|_| word(rng, b"az09_", 20)).collect();
    MetricName::new(&name.join(".")).expect("valid")
}

pub fn entity(rng: &mut Rng) -> EntityKey {
    let small = |rng: &mut Rng| rng.below(70_000).min(u64::from(u16::MAX)) as u16;
    let key = match rng.below(8) {
        0 => Ok(EntityKey::system()),
        1 => Ok(EntityKey::memory()),
        2 => Ok(EntityKey::cpu_package(small(rng))),
        3 => Ok(EntityKey::cpu_logical(
            small(rng),
            small(rng),
            small(rng),
            small(rng),
        )),
        4 => EntityKey::gpu(&text(rng, 40)),
        5 => EntityKey::disk(&text(rng, 40), &text(rng, 20)),
        6 => EntityKey::net("{0F1E2D3C-4B5A-6978-8796-A5B4C3D2E1F0}"),
        _ => EntityKey::chip(&text(rng, 30)),
    };
    key.unwrap_or_else(|_| EntityKey::system())
}

pub fn reason(rng: &mut Rng) -> ReasonCode {
    pick(rng, ReasonCode::all())
}

pub fn status(rng: &mut Rng) -> SourceStatus {
    match rng.below(4) {
        0 => SourceStatus::Ok,
        1 => SourceStatus::Degraded {
            reason: reason(rng),
            detail: text(rng, perfy_wire::model::MAX_DETAIL),
        },
        2 => SourceStatus::Unavailable {
            reason: reason(rng),
            detail: text(rng, perfy_wire::model::MAX_DETAIL),
        },
        _ => SourceStatus::Disabled {
            reason: reason(rng),
        },
    }
}

pub fn series_desc(rng: &mut Rng) -> SeriesDesc {
    let lsb = loop {
        let v = f64v(rng).abs();
        if let Some(r) = Resolution::new(v) {
            break r;
        }
    };
    SeriesDesc {
        key: SeriesKey {
            metric: metric(rng),
            entity: entity(rng),
            source: source_name(rng),
        },
        unit: pick(rng, Unit::all()),
        kind: pick(
            rng,
            &[SeriesKind::Gauge, SeriesKind::Delta, SeriesKind::State],
        ),
        resolution: lsb,
        counter_bits: rng.chance(0.5).then(|| 1 + rng.below(64) as u8),
    }
}

/// Distinct ids in increasing order.
pub fn sorted_ids(rng: &mut Rng, max: usize) -> Vec<SeriesId> {
    let n = size(rng, max);
    let mut ids: Vec<u32> = (0..n).map(|_| u32v(rng)).collect();
    ids.sort_unstable();
    ids.dedup();
    ids.into_iter().map(SeriesId).collect()
}

pub fn ids(rng: &mut Rng, max: usize) -> Vec<SeriesId> {
    let n = size(rng, max);
    (0..n).map(|_| SeriesId(u32v(rng))).collect()
}

pub fn group_frame(rng: &mut Rng) -> GroupFrame {
    let samples = sorted_ids(rng, perfy_wire::model::MAX_FRAME_SAMPLES)
        .into_iter()
        .map(|id| {
            // Any combination of the flags this build knows (BC-3428: a count of 64 drew no IMPLAUSIBLE).
            let flags = SampleFlags::from_bits(rng.next_u64() as u8 & SampleFlags::ALL.bits())
                .expect("known bits");
            let value = rng.chance(0.8).then(|| f64v(rng));
            (id, Sample { value, flags })
        })
        .collect();
    GroupFrame {
        group: GroupId(rng.below(70_000).min(u64::from(u16::MAX)) as u16),
        tick: timestamp(rng),
        samples,
    }
}

pub fn hello(rng: &mut Rng) -> Hello {
    Hello {
        proto_version: u32v(rng),
        build_id: build_id(rng),
        client_kind: pick(rng, ClientKind::ALL),
    }
}

/// A valid annotation text (1 to 120 visible characters).
pub fn annotation_text(rng: &mut Rng) -> AnnotationText {
    const POOL: [char; 6] = ['a', 'Z', '0', ' ', 'é', '\u{1D11E}'];
    let n = 1 + rng.below(MAX_ANNOTATION_CHARS as u64) as usize;
    let mut t: String = (0..n).map(|_| pick(rng, &POOL)).collect();
    if t.trim().is_empty() {
        t.replace_range(..1, "x");
    }
    AnnotationText::new(&t).expect("valid text")
}

/// A valid label.
pub fn label(rng: &mut Rng) -> MarkLabel {
    let alphabet = b"abcXYZ019 -_.:+";
    let n = 1 + rng.below(MAX_LABEL as u64) as usize;
    let mut t: Vec<u8> = (0..n).map(|_| pick(rng, alphabet)).collect();
    if let Some(first) = t.first_mut() {
        *first = b'a';
    }
    if let Some(last) = t.last_mut() {
        *last = b'z';
    }
    MarkLabel::new(&String::from_utf8(t).expect("ASCII")).expect("valid label")
}

fn line(rng: &mut Rng) -> Line {
    Line(text(rng, 48))
}

fn lines(rng: &mut Rng, max: usize) -> Vec<Line> {
    (0..size(rng, max.min(4))).map(|_| line(rng)).collect()
}

fn opt<T>(rng: &mut Rng, f: impl FnOnce(&mut Rng) -> T) -> Option<T> {
    if rng.chance(0.5) { Some(f(rng)) } else { None }
}

fn ratio(rng: &mut Rng) -> f32 {
    rng.unit_f64() as f32
}

pub fn advice_item(rng: &mut Rng) -> AdviceItem {
    AdviceItem {
        id: line(rng),
        title: line(rng),
        state: pick(rng, ItemState::ALL),
        state_text: line(rng),
        severity: opt(rng, |r| pick(r, ItemSeverity::ALL)),
        cost: opt(rng, |r| pick(r, ItemCost::ALL)),
        confidence: opt(rng, |r| pick(r, ItemConfidence::ALL)),
        score: opt(rng, ratio),
        summary: line(rng),
        evidence: (0..size(rng, 3))
            .map(|_| EvidenceLine {
                source: line(rng),
                value: line(rng),
            })
            .collect(),
        missing: lines(rng, MAX_MISSING),
        after: lines(rng, MAX_AFTER),
        actions: lines(rng, MAX_ACTIONS),
        purchase: opt(rng, line),
        ceiling: opt(rng, line),
        sources: lines(rng, perfy_wire::advice::MAX_SOURCES),
        notes: lines(rng, MAX_NOTES),
    }
}

pub fn advice_reply(rng: &mut Rng) -> AdviceReply {
    AdviceReply {
        at: timestamp(rng),
        inventory_at: opt(rng, timestamp),
        from: timestamp(rng),
        to: timestamp(rng),
        versions: (0..size(rng, 3)).map(|_| u32v(rng)).collect(),
        inputs: lines(rng, MAX_INPUTS),
        day0: (0..size(rng, 3)).map(|_| advice_item(rng)).collect(),
        workloads: (0..size(rng, 2))
            .map(|_| WorkloadBlock {
                workload: rng.below(8) as u8,
                sessions: u32v(rng),
                seconds: u64v(rng),
                days: u32v(rng),
                confidence: opt(rng, ratio),
                minimum: opt(rng, line),
                minimum_met: rng.chance(0.5),
                states: (0..size(rng, MAX_STATES))
                    .map(|_| Share {
                        name: line(rng),
                        share: ratio(rng),
                    })
                    .collect(),
                limiters: (0..size(rng, 3))
                    .map(|_| Share {
                        name: line(rng),
                        share: ratio(rng),
                    })
                    .collect(),
                fps_p50: opt(rng, ratio),
                fps_p1: opt(rng, ratio),
                items: (0..size(rng, 2)).map(|_| advice_item(rng)).collect(),
            })
            .collect(),
        cross: (0..size(rng, 2)).map(|_| advice_item(rng)).collect(),
        events: (0..size(rng, 3))
            .map(|_| EventLine {
                at: timestamp(rng),
                kind: pick(rng, perfy_wire::advice::EventKind::ALL),
                text: line(rng),
            })
            .collect(),
    }
}

fn estimate_line(rng: &mut Rng) -> EstimateLine {
    EstimateLine {
        n: u32v(rng),
        mean: f64v(rng),
        lo: opt(rng, f64v),
        hi: opt(rng, f64v),
    }
}

pub fn compare_reply(rng: &mut Rng) -> CompareReply {
    let side = |rng: &mut Rng| SideLine {
        name: line(rng),
        from: timestamp(rng),
        to: timestamp(rng),
        units: u32v(rng),
        seconds: u64v(rng),
    };
    CompareReply {
        filter: line(rng),
        a: side(rng),
        b: side(rng),
        metrics: (0..size(rng, 4))
            .map(|_| MetricLine {
                name: line(rng),
                unit: line(rng),
                higher_better: opt(rng, |r| r.chance(0.5)),
                a: opt(rng, estimate_line),
                b: opt(rng, estimate_line),
                diff: opt(rng, estimate_line),
            })
            .collect(),
        limiters: (0..size(rng, 4))
            .map(|_| LimiterPair {
                name: line(rng),
                a: ratio(rng),
                b: ratio(rng),
            })
            .collect(),
        warnings: lines(rng, MAX_WARNINGS),
        not_checked: lines(rng, MAX_WARNINGS),
    }
}

fn name(rng: &mut Rng) -> perfy_wire::timeline::Name {
    let n = 1 + rng.below(12) as usize;
    perfy_wire::timeline::Name::cut(&word(rng, b"AZ_09 ", n)).expect("not empty")
}

fn names(rng: &mut Rng, max: usize) -> Vec<perfy_wire::timeline::Name> {
    (0..size(rng, max.min(4))).map(|_| name(rng)).collect()
}

fn workload(rng: &mut Rng) -> u8 {
    1 + rng.below(u64::from(perfy_wire::timeline::MAX_WORKLOAD)) as u8
}

fn ordered(rng: &mut Rng) -> (Timestamp, Timestamp) {
    let from = rng.range_i64(i64::MIN / 2, i64::MAX / 2);
    let to = rng.range_i64(from + 1, i64::MAX / 2 + 1);
    (Timestamp::from_micros(from), Timestamp::from_micros(to))
}

pub fn timeline_request(rng: &mut Rng) -> perfy_wire::timeline::TimelineRequest {
    let (from, to) = ordered(rng);
    perfy_wire::timeline::TimelineRequest {
        from,
        to,
        per: pick(rng, perfy_wire::timeline::TimelinePer::ALL),
        workload: opt(rng, workload),
    }
}

pub fn series_query(rng: &mut Rng) -> SeriesQuery {
    SeriesQuery {
        ids: ids(rng, MAX_QUERY_IDS),
        from: timestamp(rng),
        to: timestamp(rng),
        px: 1 + rng.below(u64::from(MAX_QUERY_PX)) as u16,
    }
}

fn process_row(rng: &mut Rng, pid: u64) -> perfy_model::process::ProcessRow {
    let frac = |rng: &mut Rng| rng.unit_f64() * 2.0;
    perfy_model::process::ProcessRow {
        pid,
        create_time: rng.range_i64(i64::MIN, i64::MAX),
        parent_pid: u64v(rng),
        image: std::sync::Arc::from(text(rng, perfy_wire::processes::MAX_IMAGE).as_str()),
        cpu_time: opt(rng, |r| r.range_i64(0, i64::MAX)),
        working_set: u64v(rng),
        private_bytes: u64v(rng),
        io_read_bytes: opt(rng, u64v),
        io_write_bytes: opt(rng, u64v),
        threads: u32v(rng),
        max_thread_busy: opt(rng, frac),
        busiest_thread_id: opt(rng, u64v),
        saturated_threads: u32v(rng),
        session: None,
        in_run: rng.chance(0.3),
        run_render: false,
        gpu: opt(rng, |r| perfy_model::process::GpuUse {
            util_3d: frac(r),
            util_compute: frac(r),
            util_video_codec: frac(r),
        }),
    }
}

pub fn process_snapshot(rng: &mut Rng) -> perfy_wire::processes::ProcessSnapshot {
    let n = size(rng, perfy_model::process::MAX_ROWS);
    let first = u64v(rng) >> 8;
    let rows: Vec<_> = (0..n as u64).map(|i| process_row(rng, first + i)).collect();
    let foreground = if rows.is_empty() || rng.chance(0.4) {
        None
    } else {
        let r = &rows[rng.below(rows.len() as u64) as usize];
        Some(r.key())
    };
    perfy_wire::processes::ProcessSnapshot {
        group: GroupId(rng.below(u64::from(u16::MAX) + 1) as u16),
        tick: timestamp(rng),
        interval_us: 1 + rng.below(perfy_wire::processes::MAX_INTERVAL_US),
        data: perfy_model::process::ProcessTick {
            rows,
            other: perfy_model::process::OtherBucket {
                processes: u32v(rng),
                cpu_time: rng.range_i64(0, i64::MAX),
                private_bytes: u64v(rng),
                io_bytes: u64v(rng),
            },
            foreground,
        },
    }
}

fn shares(rng: &mut Rng) -> Vec<Share> {
    (0..size(rng, perfy_wire::timeline::MAX_TOP))
        .map(|_| Share {
            name: line(rng),
            share: ratio(rng),
        })
        .collect()
}

pub fn timeline_reply(rng: &mut Rng) -> perfy_wire::timeline::TimelineReply {
    use perfy_wire::timeline::*;
    let from = rng.range_i64(-1_000_000_000_000, 1_000_000_000_000);
    let mut t = from;
    let runs = (0..size(rng, MAX_RUNS))
        .map(|_| {
            let start = t + rng.range_i64(0, 3) * 1_000_000;
            let seconds = 1 + rng.below(100) as u32;
            let end = start + i64::from(seconds) * 1_000_000 + rng.range_i64(0, 2) * 1_000_000;
            t = end;
            TimelineRun {
                from: Timestamp::from_micros(start),
                to: Timestamp::from_micros(end),
                seconds,
                state: pick(rng, LabelState::ALL),
                limiter: opt(rng, name),
                also_on: names(rng, MAX_ALSO_ON),
                workload: opt(rng, workload),
                confidence: opt(rng, ratio),
                reason: opt(rng, name),
                tags: names(rng, MAX_TAGS),
            }
        })
        .collect();
    let to = t + 1 + rng.range_i64(0, 1_000_000);
    TimelineReply {
        from: Timestamp::from_micros(from),
        to: Timestamp::from_micros(to),
        per: pick(rng, TimelinePer::ALL),
        workload: opt(rng, workload),
        runs,
        runs_left_out: u32v(rng),
        episodes: (0..size(rng, MAX_EPISODES))
            .map(|_| {
                let (start, end) = ordered(rng);
                EpisodeLine {
                    start,
                    end,
                    resource: name(rng),
                    sustained: rng.chance(0.5),
                    confidence: ratio(rng),
                    workload: opt(rng, workload),
                    tags: names(rng, MAX_TAGS),
                    top: shares(rng),
                }
            })
            .collect(),
        episodes_left_out: u32v(rng),
        sessions: (0..size(rng, MAX_EPISODES))
            .map(|_| {
                let (start, end) = ordered(rng);
                SessionLine {
                    start,
                    end,
                    workload: workload(rng),
                    seconds: u32v(rng),
                    limiters: (0..size(rng, MAX_SESSION_LIMITERS))
                        .map(|_| NameSeconds {
                            name: name(rng),
                            seconds: u32v(rng),
                        })
                        .collect(),
                    top: shares(rng),
                    fps_p50: opt(rng, f32v),
                    fps_p1: opt(rng, f32v),
                }
            })
            .collect(),
        sessions_left_out: u32v(rng),
        events: (0..size(rng, MAX_EVENTS_V3))
            .map(|_| EventLine {
                at: timestamp(rng),
                kind: pick(rng, perfy_wire::advice::EventKind::ALL),
                text: line(rng),
            })
            .collect(),
        notes: lines(rng, MAX_TIMELINE_NOTES),
    }
}

const MAX_EVENTS_V3: usize = perfy_wire::advice::MAX_EVENTS;

pub fn sessions_request(rng: &mut Rng) -> perfy_wire::sessions::SessionsRequest {
    let (from, to) = ordered(rng);
    perfy_wire::sessions::SessionsRequest {
        from,
        to,
        workload: opt(rng, workload),
    }
}

fn fps(rng: &mut Rng) -> f32 {
    f32v(rng).abs()
}

pub fn sessions_reply(rng: &mut Rng) -> perfy_wire::sessions::SessionsReply {
    use perfy_wire::sessions::*;
    use perfy_wire::timeline::{LabelState, MAX_SESSION_LIMITERS, NameSeconds};
    let (from, to) = ordered(rng);
    let filter = opt(rng, workload);
    let mut sessions: Vec<SessionSummary> = (0..size(rng, MAX_SESSIONS))
        .map(|_| {
            let (start, end) = ordered(rng);
            let mut states: Vec<LabelState> = LabelState::ALL.to_vec();
            states.truncate(rng.below(5) as usize);
            SessionSummary {
                start,
                end,
                workload: filter.unwrap_or_else(|| workload(rng)),
                seconds: u32v(rng),
                states: states
                    .into_iter()
                    .map(|state| StateSeconds {
                        state,
                        seconds: u32v(rng),
                    })
                    .collect(),
                limiters: (0..size(rng, MAX_SESSION_LIMITERS))
                    .map(|_| NameSeconds {
                        name: name(rng),
                        seconds: u32v(rng),
                    })
                    .collect(),
                peaks: (0..size(rng, MAX_PEAKS))
                    .map(|_| Peak {
                        name: name(rng),
                        score: ratio(rng),
                    })
                    .collect(),
                top: shares(rng),
                fps_p50: opt(rng, fps),
                fps_p1: opt(rng, fps),
            }
        })
        .collect();
    sessions.sort_by_key(|s| s.start);
    let mut events: Vec<EventLine> = (0..size(rng, MAX_SESSION_EVENTS))
        .map(|_| EventLine {
            at: timestamp(rng),
            kind: pick(rng, perfy_wire::advice::EventKind::ALL),
            text: line(rng),
        })
        .collect();
    events.sort_by_key(|e| e.at);
    SessionsReply {
        from,
        to,
        workload: filter,
        sessions,
        sessions_left_out: u32v(rng),
        events,
        events_left_out: u32v(rng),
        notes: lines(rng, MAX_SESSIONS_NOTES),
    }
}

pub fn advice_status(rng: &mut Rng) -> perfy_wire::advice::AdviceStatusReply {
    use perfy_wire::advice::*;
    AdviceStatusReply {
        computed_at: opt(rng, timestamp),
        running: rng.chance(0.5),
        evaluations: u32v(rng),
        last: opt(rng, |rng| EvaluationLine {
            started: timestamp(rng),
            total_us: u64v(rng),
            outcome: pick(rng, EvaluationOutcome::ALL),
            parts: (0..size(rng, MAX_PARTS))
                .map(|_| PartTime {
                    name: line(rng),
                    us: u64v(rng),
                })
                .collect(),
            error: opt(rng, line),
        }),
    }
}

/// A valid `TimelineNotRead` reply (v10, item 531): a Timeline reply and not-read spans in time order without overlap,
/// each within its range; a count of spans left out only with a full list (now and then a full one, so that the
/// bound is reached).
pub fn timeline_not_read(rng: &mut Rng) -> perfy_wire::timeline::TimelineNotRead {
    use perfy_wire::timeline::{MAX_NOT_READ, TimelineNotRead};
    let reply = timeline_reply(rng);
    let (not_read, not_read_left_out) =
        not_read_spans(rng, (reply.from.micros(), reply.to.micros()), MAX_NOT_READ);
    TimelineNotRead {
        reply,
        not_read,
        not_read_left_out,
    }
}

/// At most `max` valid not-read spans of `[from, to)` µs (items 531 and 585): in time order without overlap, each
/// within the range; a count left out only with a full list (now and then a full one, so that the bound is reached).
pub fn not_read_spans(
    rng: &mut Rng,
    (from, to): (i64, i64),
    max: usize,
) -> (Vec<perfy_wire::timeline::NotReadSpan>, u32) {
    use perfy_wire::timeline::{NotReadCause, NotReadSpan};
    let n = if rng.chance(0.02) {
        max
    } else {
        size(rng, max)
    };
    // Bounds in time order, at least 2 per span: n spans fit when the range holds 2n + 1 µs.
    let room = to.saturating_sub(from);
    let n = n.min(usize::try_from(room / 2).unwrap_or(usize::MAX));
    let mut at = from;
    let mut not_read = Vec::with_capacity(n);
    for k in 0..n {
        let left = i64::try_from(n - k).unwrap_or(i64::MAX);
        // Leave 2 µs for each span after this one.
        let last = to - 2 * (left - 1);
        let a = rng.range_i64(at, last - 1);
        let b = rng.range_i64(a + 1, last);
        not_read.push(NotReadSpan {
            from: Timestamp::from_micros(a),
            to: Timestamp::from_micros(b),
            cause: pick(rng, NotReadCause::ALL),
        });
        at = b;
    }
    let left_out = if not_read.len() == max && rng.chance(0.5) {
        u32v(rng)
    } else {
        0
    };
    (not_read, left_out)
}

/// A valid not-read part of a chart reply of `envelopes` envelopes (v11, item 585): a range of at least 1 µs and, per
/// envelope, [`not_read_spans`] within it.
pub fn chart_not_read(rng: &mut Rng, envelopes: usize) -> ChartNotRead {
    let from = rng.range_i64(i64::MIN, i64::MAX - 1);
    let to = rng.range_i64(from + 1, i64::MAX);
    ChartNotRead {
        from: Timestamp::from_micros(from),
        to: Timestamp::from_micros(to),
        series: (0..envelopes)
            .map(|_| {
                let (spans, left_out) = not_read_spans(rng, (from, to), MAX_SERIES_NOT_READ);
                SeriesNotRead { spans, left_out }
            })
            .collect(),
    }
}

/// v11: a `SeriesData` reply and its not-read part.
pub fn series_data_not_read(rng: &mut Rng) -> SeriesDataNotRead {
    let data = series_data(rng);
    let not_read = chart_not_read(rng, data.series.len());
    SeriesDataNotRead { data, not_read }
}

/// v11: a `SeriesCoverage` reply and its not-read part.
pub fn series_coverage_not_read(rng: &mut Rng) -> SeriesCoverageNotRead {
    let data = series_coverage(rng);
    let not_read = chart_not_read(rng, data.series.len());
    SeriesCoverageNotRead { data, not_read }
}

/// A `SeriesData` reply of up to 64 envelopes.
pub fn series_data(rng: &mut Rng) -> SeriesData {
    SeriesData {
        tier: pick(rng, Tier::ALL),
        series: (0..size(rng, MAX_QUERY_IDS))
            .map(|_| envelope(rng))
            .collect(),
    }
}

pub fn explain_reply(rng: &mut Rng) -> perfy_wire::timeline::ExplainReply {
    let (from, at) = ordered(rng);
    perfy_wire::timeline::ExplainReply {
        at,
        from,
        lines: lines(rng, perfy_wire::timeline::MAX_EXPLAIN_LINES),
    }
}

pub fn health(rng: &mut Rng) -> perfy_wire::health::HealthReply {
    use perfy_wire::health::*;
    HealthReply {
        pages: opt(rng, |r| PageCounts {
            page_size: u64v(r),
            page_count: u64v(r),
            freelist_count: u64v(r),
        }),
        analytics: opt(rng, |r| AnalyticsCounters {
            queued: u64v(r),
            dropped: u64v(r),
            written: u64v(r),
            errors: u64v(r),
            foreground_refused: u64v(r),
            targets_refused: u64v(r),
        }),
        frame_timing: opt(rng, |r| FrameTimingCounters {
            targets_gone: u64v(r),
            unconfirmed: u64v(r),
            session_stop_failures: u64v(r),
        }),
        disk_full: rng.chance(0.5),
        store_error: rng.chance(0.5),
    }
}

pub fn series_means(rng: &mut Rng) -> SeriesMeans {
    SeriesMeans {
        tier: pick(rng, Tier::ALL),
        series: (0..size(rng, MAX_QUERY_IDS))
            .map(|_| {
                let e = envelope(rng);
                MeanEnvelope {
                    id: e.id,
                    columns: e
                        .columns
                        .into_iter()
                        .map(|mut column| {
                            if column.min > column.max {
                                std::mem::swap(&mut column.min, &mut column.max);
                            }
                            let t = rng.unit_f64() as f32;
                            let mean = (column.min + (column.max - column.min) * t)
                                .clamp(column.min, column.max);
                            let mean = if mean.is_finite() { mean } else { column.min };
                            MeanColumn { column, mean }
                        })
                        .collect(),
                    gaps: e.gaps,
                }
            })
            .collect(),
    }
}

/// v6: [`series_means`] with a sampling period of 1 µs to 1 h and 1 to `u32::MAX` samples per column.
pub fn series_coverage(rng: &mut Rng) -> SeriesCoverage {
    let m = series_means(rng);
    SeriesCoverage {
        tier: m.tier,
        series: m
            .series
            .into_iter()
            .map(|e| CountEnvelope {
                id: e.id,
                period_us: 1 + rng.below(MAX_PERIOD_US),
                columns: e
                    .columns
                    .into_iter()
                    .map(|mean| CountColumn {
                        mean,
                        samples: 1 + rng.below(u64::from(u32::MAX)) as u32,
                    })
                    .collect(),
                gaps: e.gaps,
            })
            .collect(),
    }
}

pub fn choice(rng: &mut Rng) -> perfy_model::retention::Choice {
    pick(rng, perfy_model::retention::Choice::all())
}

/// A timestamp at or before `t` (edge values included).
fn at_or_before(rng: &mut Rng, t: Timestamp) -> Timestamp {
    if rng.chance(0.2) {
        return t;
    }
    Timestamp::from_micros(rng.range_i64(i64::MIN, t.micros()))
}

/// v7: a settings reply; a pending change keeps a longer choice than the reply's, before its run.
pub fn settings_reply(rng: &mut Rng) -> perfy_wire::settings::SettingsReply {
    use perfy_model::retention::Choice;
    use perfy_wire::settings::*;
    let choice = choice(rng);
    let longer: Vec<Choice> = Choice::all()
        .iter()
        .copied()
        .filter(|c| c.code() > choice.code())
        .collect();
    let pending = (!longer.is_empty() && rng.chance(0.6)).then(|| {
        let at = timestamp(rng);
        PendingChange {
            kept: pick(rng, &longer),
            not_before: at_or_before(rng, at),
            at,
            raw_before: opt(rng, |r| at_or_before(r, at)),
            minute_before: opt(rng, |r| at_or_before(r, at)),
            history_before: opt(rng, |r| at_or_before(r, at)),
        }
    });
    let bytes = |r: &mut Rng| opt(r, u64v);
    SettingsReply {
        choice,
        pending,
        recording: if rng.chance(0.5) {
            Recording::On
        } else {
            Recording::Stopped {
                since: timestamp(rng),
            }
        },
        error: opt(rng, |r| {
            let t = text(r, MAX_SETTINGS_ERROR);
            if t.is_empty() { "e".to_owned() } else { t }
        }),
        profile: MeasuredProfile {
            raw_bytes_per_day: bytes(rng),
            minute_bytes_per_day: bytes(rng),
            hour_bytes_per_day: bytes(rng),
            rest_bytes_per_day: bytes(rng),
            overhead_permille: opt(rng, u32v),
            recording_permille: opt(rng, |r| r.below(u64::from(PERMILLE_ONE) + 1) as u32),
            observed_days: u32v(rng),
        },
    }
}

/// A valid `HistorySpan` (v8): every tier at or before the reading.
pub fn history_span(rng: &mut Rng) -> perfy_wire::settings::HistorySpan {
    let now = timestamp(rng);
    let before = |r: &mut Rng| {
        opt(r, |r| {
            Timestamp::from_micros(r.range_i64(i64::MIN, now.micros()))
        })
    };
    perfy_wire::settings::HistorySpan {
        now,
        raw: before(rng),
        minute: before(rng),
        history: before(rng),
    }
}

/// A valid `QueryRecords` (v9): 1 to 4 groups of 1 to 16 strictly increasing ids, at most 32 ids in all.
pub fn records_query(rng: &mut Rng) -> perfy_wire::records::RecordsQuery {
    use perfy_wire::records::{
        Component, MAX_RECORD_GROUP_IDS, MAX_RECORD_GROUPS, MAX_RECORD_IDS, RecordGroup,
    };
    let mut left = MAX_RECORD_IDS;
    let n = 1 + rng.below(MAX_RECORD_GROUPS as u64) as usize;
    let mut groups = Vec::new();
    for _ in 0..n {
        let mut ids = sorted_ids(rng, MAX_RECORD_GROUP_IDS.min(left));
        if ids.is_empty() {
            ids.push(SeriesId(u32v(rng)));
        }
        if ids.len() > left {
            break;
        }
        left -= ids.len();
        groups.push(RecordGroup {
            component: pick(rng, Component::ALL),
            ids,
        });
    }
    perfy_wire::records::RecordsQuery { groups }
}

/// A valid `Records` (v9): each record at or after its group's change.
pub fn records(rng: &mut Rng) -> perfy_wire::records::Records {
    use perfy_wire::records::{GroupRecord, MinuteRecord};
    let n = rng.below(perfy_wire::records::MAX_RECORD_GROUPS as u64 + 1) as usize;
    let groups = (0..n)
        .map(|_| {
            let since = opt(rng, timestamp);
            let record = opt(rng, |r| MinuteRecord {
                at: match since {
                    Some(s) => Timestamp::from_micros(r.range_i64(s.micros(), i64::MAX)),
                    None => timestamp(r),
                },
                mean: f32v(r),
            });
            GroupRecord { since, record }
        })
        .collect();
    perfy_wire::records::Records { groups }
}

pub fn request(rng: &mut Rng) -> Request {
    match rng.below(29) {
        28 => Request::QuerySeriesCoverageNotRead(series_query(rng)),
        27 => Request::QuerySeriesNotRead(series_query(rng)),
        26 => Request::TimelineNotRead(timeline_request(rng)),
        25 => Request::QueryRecords(records_query(rng)),
        24 => Request::HistorySpan,
        23 => Request::SetRecording {
            on: rng.chance(0.5),
        },
        22 => Request::SetRetention {
            choice: choice(rng),
        },
        21 => Request::Settings,
        20 => Request::QuerySeriesCoverage(series_query(rng)),
        19 => Request::AdviceStatus,
        18 => Request::Sessions(sessions_request(rng)),
        13 => Request::Processes,
        14 => Request::Timeline(timeline_request(rng)),
        15 => Request::Explain { at: timestamp(rng) },
        16 => Request::Health,
        17 => Request::QuerySeriesMeans(series_query(rng)),
        0 => Request::Hello(hello(rng)),
        1 => Request::Status,
        2 => Request::Diagnostics {
            quick_check: rng.chance(0.5),
        },
        3 => Request::Catalog { epoch: u64v(rng) },
        4 => Request::Inventory,
        5 => Request::QuerySeries(SeriesQuery {
            ids: ids(rng, MAX_QUERY_IDS),
            from: timestamp(rng),
            to: timestamp(rng),
            px: 1 + rng.below(u64::from(MAX_QUERY_PX)) as u16,
        }),
        6 => Request::Subscribe(if rng.chance(0.3) {
            SeriesSelection::All
        } else {
            SeriesSelection::Ids(ids(rng, MAX_SUBSCRIBE_IDS))
        }),
        7 => Request::Unsubscribe { sub_id: u64v(rng) },
        8 => {
            let (a, b) = (timestamp(rng), timestamp(rng));
            Request::Annotate(Annotation {
                from: a.min(b),
                to: a.max(b),
                kind: pick(rng, &[AnnotationKind::Note, AnnotationKind::Change]),
                text: annotation_text(rng),
            })
        }
        9 => {
            let stop = rng.chance(0.5);
            Request::Mark(Mark {
                action: if stop {
                    MarkAction::Stop
                } else {
                    MarkAction::Start
                },
                label: label(rng),
                run: (stop && rng.chance(0.5)).then(|| RunResult {
                    wall_us: u64v(rng),
                    exit_code: u32v(rng),
                    cpu_us: rng.chance(0.5).then(|| u64v(rng)),
                }),
                root: rng.chance(0.5).then(|| RunRoot {
                    pid: u32v(rng),
                    create_time: i64::try_from(u64v(rng) >> 1).unwrap_or(0),
                }),
                workload: None,
            })
        }
        10 => Request::Advice {
            at: opt(rng, timestamp),
        },
        11 => {
            let mut t: Vec<i64> = (0..4)
                .map(|_| rng.range_i64(i64::MIN, i64::MAX - 1))
                .collect();
            t.sort_unstable();
            t.dedup();
            while t.len() < 4 {
                let last = *t.last().expect("non-empty");
                t.push(last.saturating_add(1));
            }
            let at = |i: usize| Timestamp::from_micros(t[i]);
            let labelled = rng.chance(0.5);
            Request::Compare(CompareRequest {
                a_from: at(0),
                a_to: at(1),
                b_from: at(2),
                b_to: at(3),
                workload: (!labelled && rng.chance(0.5)).then(|| rng.below(8) as u8),
                label: labelled.then(|| label(rng)),
            })
        }
        _ => Request::Cancel { req_id: u64v(rng) },
    }
}

pub fn client_message(rng: &mut Rng) -> ClientMessage {
    ClientMessage {
        req_id: u64v(rng),
        request: request(rng),
    }
}

fn source_entries(rng: &mut Rng) -> Vec<SourceEntry> {
    (0..size(rng, MAX_SOURCES))
        .map(|_| SourceEntry {
            source: source_name(rng),
            status: status(rng),
        })
        .collect()
}

pub fn quick_check(rng: &mut Rng) -> QuickCheck {
    match rng.below(3) {
        0 => QuickCheck::NotRun,
        1 => QuickCheck::Ok,
        _ => QuickCheck::Failed {
            detail: text(rng, perfy_wire::model::MAX_DETAIL),
        },
    }
}

pub fn diagnostics(rng: &mut Rng) -> DiagnosticsReply {
    DiagnosticsReply {
        proto_version: u32v(rng),
        build_id: build_id(rng),
        uptime_us: u64v(rng),
        last_stage_commit: rng.chance(0.5).then(|| timestamp(rng)),
        db_bytes: u64v(rng),
        wal_bytes: u64v(rng),
        quick_check: quick_check(rng),
        providers: (0..size(rng, MAX_SOURCES))
            .map(|_| ProviderDiag {
                source: source_name(rng),
                status: status(rng),
                samples: u64v(rng),
                cpu_time_us: u64v(rng),
            })
            .collect(),
        process_cpu_time_us: u64v(rng),
        working_set_bytes: u64v(rng),
        private_bytes: u64v(rng),
        stored_samples: u64v(rng),
        stored_sample_bytes: u64v(rng),
    }
}

pub fn catalog(rng: &mut Rng) -> CatalogReply {
    if rng.chance(0.3) {
        return CatalogReply::Unchanged { epoch: u64v(rng) };
    }
    CatalogReply::Full {
        epoch: u64v(rng),
        series: sorted_ids(rng, MAX_CATALOG_SERIES)
            .into_iter()
            .map(|id| CatalogEntry {
                id,
                desc: series_desc(rng),
            })
            .collect(),
    }
}

pub fn inventory(rng: &mut Rng) -> Option<InventorySnapshot> {
    rng.chance(0.8).then(|| InventorySnapshot {
        taken_at: timestamp(rng),
        items: (0..size(rng, MAX_INVENTORY_ITEMS))
            .map(|_| {
                let words = 1 + rng.below(3) as usize;
                let key: Vec<String> = (0..words).map(|_| word(rng, b"az09_", 12)).collect();
                InventoryItem {
                    key: InventoryKey::new(&key.join(".")).expect("valid"),
                    value: text(rng, MAX_INVENTORY_VALUE),
                }
            })
            .collect(),
    })
}

pub fn envelope(rng: &mut Rng) -> SeriesEnvelope {
    let n = size(rng, usize::from(MAX_QUERY_PX));
    let mut indexes: Vec<u16> = (0..n)
        .map(|_| rng.below(u64::from(MAX_QUERY_PX)) as u16)
        .collect();
    indexes.sort_unstable();
    indexes.dedup();
    SeriesEnvelope {
        id: SeriesId(u32v(rng)),
        columns: indexes
            .into_iter()
            .map(|index| Column {
                index,
                first: f32v(rng),
                min: f32v(rng),
                max: f32v(rng),
                last: f32v(rng),
            })
            .collect(),
        gaps: (0..size(rng, MAX_GAPS))
            .map(|_| {
                let from = rng.range_i64(i64::MIN, i64::MAX - 1);
                let to = rng.range_i64(from + 1, i64::MAX);
                Gap {
                    from: Timestamp::from_micros(from),
                    to: Timestamp::from_micros(to),
                    reason: pick(rng, GapReason::ALL),
                }
            })
            .collect(),
    }
}

pub fn reply(rng: &mut Rng) -> Reply {
    match rng.below(24) {
        23 => Reply::SeriesCoverageNotRead(Box::new(series_coverage_not_read(rng))),
        22 => Reply::SeriesDataNotRead(Box::new(series_data_not_read(rng))),
        21 => Reply::TimelineNotRead(Box::new(timeline_not_read(rng))),
        20 => Reply::Records(records(rng)),
        19 => Reply::HistorySpan(history_span(rng)),
        18 => Reply::Settings(Box::new(settings_reply(rng))),
        17 => Reply::SeriesCoverage(series_coverage(rng)),
        16 => Reply::AdviceStatus(Box::new(advice_status(rng))),
        15 => Reply::Sessions(Box::new(sessions_reply(rng))),
        10 => Reply::Processes(opt(rng, |r| Box::new(process_snapshot(r)))),
        11 => Reply::Timeline(Box::new(timeline_reply(rng))),
        12 => Reply::Explain(Box::new(explain_reply(rng))),
        13 => Reply::Health(health(rng)),
        14 => Reply::SeriesMeans(series_means(rng)),
        0 => Reply::HelloAck(HelloAck {
            proto_version: u32v(rng),
            build_id: build_id(rng),
        }),
        1 => Reply::Status(StatusReply {
            state: pick(rng, ServiceState::ALL),
            config_error: rng.chance(0.5),
            no_agent_in_session: rng.chance(0.5),
            sources: source_entries(rng),
        }),
        2 => Reply::Diagnostics(diagnostics(rng)),
        3 => Reply::Catalog(catalog(rng)),
        4 => Reply::Inventory(inventory(rng)),
        5 => Reply::SeriesData(series_data(rng)),
        6 => Reply::Subscribed { sub_id: u64v(rng) },
        7 => Reply::Advice(Box::new(advice_reply(rng))),
        8 => Reply::Compare(Box::new(compare_reply(rng))),
        _ => Reply::Ack,
    }
}

pub fn server_message(rng: &mut Rng) -> ServerMessage {
    match rng.below(4) {
        0 | 1 => ServerMessage::Reply {
            req_id: u64v(rng),
            reply: reply(rng),
        },
        2 => ServerMessage::Push {
            sub_id: u64v(rng),
            push: if rng.chance(0.7) {
                Push::Frame(group_frame(rng))
            } else {
                Push::Lagged { dropped: u64v(rng) }
            },
        },
        _ => ServerMessage::Error(ErrorReply {
            req_id: rng.chance(0.7).then(|| u64v(rng)),
            code: pick(rng, ErrorCode::ALL),
            detail: text(rng, perfy_wire::model::MAX_DETAIL),
        }),
    }
}
