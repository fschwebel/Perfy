//! Shared helpers of the trace tests: example traces, generators of valid traces, and a raw record
//! builder that bypasses the writer's checks so the reader's own checks can be exercised.

#![allow(dead_code)]

use perfy_model::frame::{GroupFrame, GroupId, Sample, SampleFlags};
use perfy_model::identity::{
    EntityKey, MetricName, SeriesDesc, SeriesId, SeriesKey, SeriesKind, SourceName,
};
use perfy_model::process::{
    Activity, GpuUse, MAX_ROWS, OtherBucket, ProcessRow, ProcessSection, ProcessTick,
};
use perfy_model::time::Timestamp;
use perfy_model::units::{Resolution, Unit};
use perfy_replay::trace::{
    FORMAT_VERSION, MAGIC, MAX_PERIOD_US, Origin, Trace, TraceGroup, TraceHeader, TraceSeries,
};
use perfy_testkit::rng::Rng;
use perfy_wire::codec::{Wire, Writer, encode_list, encode_text};

pub const SECOND: i64 = 1_000_000;
/// 2026-09-23T10:00:00Z, a fixed start for the examples.
pub const START: Timestamp = Timestamp::from_secs(1_790_157_600);

pub fn pick<T: Clone>(rng: &mut Rng, items: &[T]) -> T {
    items[rng.below(items.len() as u64) as usize].clone()
}

pub fn desc(metric: &str, entity: EntityKey, source: &str, unit: Unit, lsb: f64) -> SeriesDesc {
    SeriesDesc {
        key: SeriesKey {
            metric: MetricName::new(metric).expect("metric"),
            entity,
            source: SourceName::new(source).expect("source"),
        },
        unit,
        kind: SeriesKind::Gauge,
        resolution: Resolution::new(lsb).expect("resolution"),
        counter_bits: None,
    }
}

pub fn group(id: u16, period_us: i64) -> TraceGroup {
    TraceGroup::new(GroupId(id), period_us).expect("valid period")
}

pub fn series(id: u32, group: u16, desc: SeriesDesc) -> TraceSeries {
    TraceSeries {
        id: SeriesId(id),
        group: GroupId(group),
        desc,
    }
}

pub fn frame(
    group: u16,
    tick: Timestamp,
    samples: &[(u32, Option<f64>, SampleFlags)],
) -> GroupFrame {
    GroupFrame {
        group: GroupId(group),
        tick,
        samples: samples
            .iter()
            .map(|&(id, value, flags)| (SeriesId(id), Sample { value, flags }))
            .collect(),
    }
}

pub fn at(seconds: i64) -> Timestamp {
    START
        .checked_add_micros(seconds * SECOND)
        .expect("in range")
}

/// A trace with no group, no series and no frame.
pub fn empty() -> Trace {
    Trace {
        header: TraceHeader {
            origin: Origin::Synthetic,
            note: "empty: format example".into(),
            groups: vec![],
            series: vec![],
        },
        frames: vec![],
        processes: vec![],
    }
}

/// Two groups (1 s and 30 s), three series, four frames with a missing value and flags.
pub fn small() -> Trace {
    let gpu = EntityKey::gpu(r"PCI\VEN_1002&DEV_7550&SUBSYS_00000000&REV_C0\0&0&0&00000000")
        .expect("gpu key");
    let disk = EntityKey::disk("Example NVMe 4TB", "SERIAL-PLACEHOLDER").expect("disk key");
    Trace {
        header: TraceHeader {
            origin: Origin::Recorded,
            note: "small: format example".into(),
            groups: vec![group(1, SECOND), group(2, 30 * SECOND)],
            series: vec![
                series(
                    1,
                    1,
                    desc(
                        "cpu.busy",
                        EntityKey::cpu_package(0),
                        "pdh-cpu",
                        Unit::Ratio,
                        1e-3,
                    ),
                ),
                series(
                    2,
                    1,
                    desc("gpu.temp.hotspot", gpu, "adlx", Unit::Celsius, 0.1),
                ),
                series(7, 2, desc("disk.temp", disk, "nvme", Unit::Celsius, 1.0)),
            ],
        },
        frames: vec![
            frame(
                1,
                at(0),
                &[
                    (1, Some(0.25), SampleFlags::NONE),
                    (2, Some(61.5), SampleFlags::NONE),
                ],
            ),
            frame(2, at(0), &[(7, Some(41.0), SampleFlags::NONE)]),
            frame(
                1,
                at(1),
                &[
                    (1, Some(0.5), SampleFlags::LATE),
                    (2, None, SampleFlags::STALE),
                ],
            ),
            frame(1, at(2), &[]),
        ],
        processes: vec![],
    }
}

/// One process row with the given identity and image name, and fixed resource values.
pub fn process_row(pid: u64, create_time: i64, image: &str) -> ProcessRow {
    ProcessRow {
        pid,
        create_time,
        parent_pid: 4,
        image: std::sync::Arc::from(image),
        cpu_time: Some(1_250_000),
        working_set: 300 << 20,
        private_bytes: 200 << 20,
        io_read_bytes: Some(65_536),
        io_write_bytes: None,
        threads: 12,
        max_thread_busy: Some(0.75),
        busiest_thread_id: Some(4242),
        saturated_threads: 1,
        gpu: None,
        session: None,
        in_run: false,
        run_render: false,
    }
}

pub fn section(group: u16, tick: Timestamp, rows: Vec<ProcessRow>) -> ProcessSection {
    ProcessSection {
        group: GroupId(group),
        tick,
        activity: Activity::Unknown,
        data: ProcessTick {
            rows,
            other: OtherBucket {
                processes: 310,
                cpu_time: 400_000,
                private_bytes: 3 << 30,
                io_bytes: 1 << 20,
            },
            foreground: None,
        },
    }
}

/// [`small`] with process rows on two frames of the 1 s group (format version 2, so without GPU data); the
/// idle process has an empty image name.
pub fn with_processes() -> Trace {
    let mut t = small();
    t.header.note = "processes: format example".into();
    t.processes = vec![
        section(
            1,
            at(0),
            vec![
                process_row(1000, 133_000_000_000_000_000, "cargo.exe"),
                process_row(0, 0, ""),
            ],
        ),
        ProcessSection {
            activity: Activity::Active,
            ..section(
                1,
                at(1),
                vec![process_row(1001, 133_000_000_000_000_001, "rustc.exe")],
            )
        },
    ];
    t
}

/// [`with_processes`] with GPU engine use on the first row and an explicit zero on the second (format
/// version 3).
pub fn with_gpu() -> Trace {
    let mut t = with_processes();
    t.header.note = "processes with GPU use: format example".into();
    t.processes[0].data.rows[0].gpu = Some(GpuUse {
        util_3d: 0.625,
        util_compute: 0.0,
        util_video_codec: 0.05,
    });
    t.processes[0].data.rows[1].gpu = Some(GpuUse::default());
    t
}

/// [`with_gpu`] with the first row as the foreground of the first section (format version 4).
/// [`with_session`] with the first non-idle row in a `perfy run` tree (format version 6).
pub fn with_run() -> Trace {
    let mut t = with_session();
    t.header.note =
        "processes with GPU use, foreground, sessions and a perfy run tree: format example".into();
    if let Some(r) = t
        .processes
        .iter_mut()
        .flat_map(|s| s.data.rows.iter_mut())
        .find(|r| r.pid != 0)
    {
        r.in_run = true;
    }
    t
}

/// [`with_foreground`] with the session of each row (format version 5): 1 for the processes, 0 for the idle
/// process.
pub fn with_session() -> Trace {
    let mut t = with_foreground();
    t.header.note = "processes with GPU use, foreground and sessions: format example".into();
    for s in &mut t.processes {
        for r in &mut s.data.rows {
            r.session = Some(if r.pid == 0 { 0 } else { 1 });
        }
    }
    t
}

pub fn with_foreground() -> Trace {
    let mut t = with_gpu();
    t.header.note = "processes with GPU use and foreground: format example".into();
    let first = t.processes[0].data.rows[0].key();
    t.processes[0].data.foreground = Some(first);
    t
}

/// Builds a file from raw record payloads, without any of the writer's checks.
pub fn raw_file(payloads: &[Vec<u8>]) -> Vec<u8> {
    let mut out = MAGIC.to_vec();
    for p in payloads {
        out.extend_from_slice(&(p.len() as u32).to_le_bytes());
        out.extend_from_slice(p);
    }
    out
}

/// A header record payload, encoded field by field without the writer's checks.
pub fn raw_header(version: u16, header: &TraceHeader) -> Vec<u8> {
    let mut w = Writer::new();
    w.u8(0x01);
    version.encode(&mut w).expect("version");
    header.origin.encode(&mut w).expect("origin");
    encode_text(&mut w, &header.note, "note", usize::MAX).expect("note");
    encode_list(&mut w, &header.groups, "groups", usize::MAX).expect("groups");
    encode_list(&mut w, &header.series, "series", usize::MAX).expect("series");
    w.into_vec()
}

pub fn raw_frame(frame: &GroupFrame) -> Vec<u8> {
    let mut w = Writer::new();
    w.u8(0x02);
    frame.encode(&mut w).expect("frame");
    w.into_vec()
}

pub fn raw_end(count: u64) -> Vec<u8> {
    let mut w = Writer::new();
    w.u8(0x03);
    count.encode(&mut w).expect("count");
    w.into_vec()
}

/// A processes record payload of the current format version, encoded field by field without the writer's
/// checks.
pub fn raw_processes(s: &ProcessSection) -> Vec<u8> {
    raw_processes_version(s, FORMAT_VERSION)
}

/// [`raw_processes`] in the layout of `version` (before version 3 the rows have no GPU field, which is left
/// out).
pub fn raw_processes_version(s: &ProcessSection, version: u16) -> Vec<u8> {
    let mut w = Writer::new();
    w.u8(0x04);
    s.group.encode(&mut w).expect("group");
    s.tick.encode(&mut w).expect("tick");
    w.u8(match s.activity {
        Activity::Unknown => 0,
        Activity::Active => 1,
        Activity::Idle => 2,
    });
    w.varint(s.data.rows.len() as u64);
    for r in &s.data.rows {
        r.pid.encode(&mut w).expect("pid");
        r.create_time.encode(&mut w).expect("create time");
        r.parent_pid.encode(&mut w).expect("parent");
        encode_text(&mut w, &r.image, "image", usize::MAX).expect("image");
        r.cpu_time.encode(&mut w).expect("cpu");
        r.working_set.encode(&mut w).expect("ws");
        r.private_bytes.encode(&mut w).expect("private");
        r.io_read_bytes.encode(&mut w).expect("read");
        r.io_write_bytes.encode(&mut w).expect("write");
        r.threads.encode(&mut w).expect("threads");
        r.max_thread_busy.encode(&mut w).expect("busy");
        r.busiest_thread_id.encode(&mut w).expect("tid");
        r.saturated_threads.encode(&mut w).expect("saturated");
        if version >= 3 {
            match &r.gpu {
                None => w.u8(0),
                Some(g) => {
                    w.u8(1);
                    for v in [g.util_3d, g.util_compute, g.util_video_codec] {
                        v.encode(&mut w).expect("gpu");
                    }
                }
            }
        }
        if version >= 5 {
            r.session.encode(&mut w).expect("session");
        }
        if version >= 6 {
            r.in_run.encode(&mut w).expect("in run");
        }
    }
    let o = &s.data.other;
    o.processes.encode(&mut w).expect("processes");
    o.cpu_time.encode(&mut w).expect("cpu");
    o.private_bytes.encode(&mut w).expect("private");
    o.io_bytes.encode(&mut w).expect("io");
    if version >= 4 {
        match s.data.foreground {
            None => w.u8(0),
            Some((pid, create_time)) => {
                w.u8(1);
                pid.encode(&mut w).expect("foreground pid");
                create_time.encode(&mut w).expect("foreground create time");
            }
        }
    }
    w.into_vec()
}

/// A file of `version` with the given header, frames (each preceded by its process section, if any) and a
/// matching end record, unchecked.
pub fn raw_trace_version(
    version: u16,
    header: &TraceHeader,
    frames: &[GroupFrame],
    processes: &[ProcessSection],
) -> Vec<u8> {
    let mut payloads = vec![raw_header(version, header)];
    for f in frames {
        if let Some(s) = processes
            .iter()
            .find(|s| (s.group, s.tick) == (f.group, f.tick))
        {
            payloads.push(raw_processes_version(s, version));
        }
        payloads.push(raw_frame(f));
    }
    payloads.push(raw_end(frames.len() as u64));
    raw_file(&payloads)
}

/// A file of the current version with the given header and frames and a matching end record, unchecked.
pub fn raw_trace(header: &TraceHeader, frames: &[GroupFrame]) -> Vec<u8> {
    raw_trace_version(FORMAT_VERSION, header, frames, &[])
}

/// The same file as version 1 (no processes record).
pub fn raw_trace_v1(header: &TraceHeader, frames: &[GroupFrame]) -> Vec<u8> {
    raw_trace_version(1, header, frames, &[])
}

/// Offset of the version byte in a file whose header record starts right after the magic.
pub const VERSION_OFFSET: usize = 8 + 4 + 1;

const IMAGES: &[&str] = &["", "System", "cargo.exe", "rustc.exe", "é-ü.exe", "a b.EXE"];

/// A valid process section for `frame`: 0 to 4 rows (sometimes [`MAX_ROWS`]) with unique instances.
pub fn process_section(rng: &mut Rng, frame: &GroupFrame) -> ProcessSection {
    let n = if rng.chance(0.05) {
        MAX_ROWS
    } else {
        rng.below(5) as usize
    };
    let rows: Vec<ProcessRow> = (0..n)
        .map(|i| {
            let opt = |rng: &mut Rng, max: u64| rng.chance(0.8).then(|| rng.below(max));
            ProcessRow {
                pid: if rng.chance(0.1) {
                    u64::MAX - i as u64
                } else {
                    4 * i as u64
                },
                create_time: rng.edgy_i64(),
                parent_pid: rng.below(1 << 20),
                image: std::sync::Arc::from(pick(rng, IMAGES)),
                cpu_time: rng.chance(0.8).then(|| rng.edgy_i64()),
                working_set: rng.next_u64(),
                private_bytes: rng.next_u64(),
                io_read_bytes: opt(rng, u64::MAX),
                io_write_bytes: opt(rng, 1 << 40),
                threads: rng.below(1 << 32) as u32,
                max_thread_busy: rng.chance(0.7).then(|| rng.unit_f64()),
                busiest_thread_id: opt(rng, 1 << 20),
                saturated_threads: rng.below(64) as u32,
                session: rng.chance(0.7).then(|| rng.below(1 << 32) as u32),
                in_run: rng.chance(0.2),
                run_render: false,
                gpu: rng.chance(0.5).then(|| GpuUse {
                    util_3d: rng.unit_f64(),
                    util_compute: if rng.chance(0.5) { 0.0 } else { 1.0 },
                    util_video_codec: rng.unit_f64(),
                }),
            }
        })
        .collect();
    let foreground = (!rows.is_empty() && rng.chance(0.5))
        .then(|| rows[rng.below(rows.len() as u64) as usize].key());
    ProcessSection {
        group: frame.group,
        tick: frame.tick,
        activity: pick(rng, &[Activity::Unknown, Activity::Active, Activity::Idle]),
        data: ProcessTick {
            rows,
            other: OtherBucket {
                processes: rng.below(1 << 32) as u32,
                cpu_time: rng.edgy_i64(),
                private_bytes: rng.next_u64(),
                io_bytes: rng.next_u64(),
            },
            foreground,
        },
    }
}

fn word(rng: &mut Rng, len: usize) -> String {
    (0..len)
        .map(|_| char::from(pick(rng, b"abcdefghijklmnopqrstuvwxyz0123456789_")))
        .collect()
}

fn entity(rng: &mut Rng) -> EntityKey {
    match rng.below(5) {
        0 => EntityKey::system(),
        1 => EntityKey::memory(),
        2 => EntityKey::cpu_logical(
            0,
            rng.below(2) as u16,
            rng.below(16) as u16,
            rng.below(32) as u16,
        ),
        3 => {
            let len = 1 + rng.below(8) as usize;
            EntityKey::chip(&word(rng, len)).expect("chip")
        }
        _ => EntityKey::cpu_package(rng.below(3) as u16),
    }
}

fn period(rng: &mut Rng) -> i64 {
    pick(
        rng,
        &[SECOND, SECOND / 2, 30 * SECOND, 1, 7, MAX_PERIOD_US as i64],
    )
}

fn value(rng: &mut Rng) -> Option<f64> {
    if rng.chance(0.2) {
        return None;
    }
    if rng.chance(0.3) {
        return Some(pick(
            rng,
            &[0.0, -0.0, 1.0, 95.0, f64::MAX, f64::MIN, 5e-324],
        ));
    }
    loop {
        let v = f64::from_bits(rng.next_u64());
        if v.is_finite() {
            return Some(v);
        }
    }
}

/// A valid header: 0 to 3 groups, 0 to 6 series with unique keys.
pub fn header(rng: &mut Rng) -> TraceHeader {
    let mut groups = Vec::new();
    let mut gid: u64 = rng.below(3);
    for _ in 0..rng.below(4) {
        if gid > u64::from(u16::MAX) {
            break;
        }
        groups.push(group(gid as u16, period(rng)));
        gid += 1 + if rng.chance(0.1) {
            rng.below(70_000)
        } else {
            rng.below(3)
        };
    }
    let mut series = Vec::new();
    if !groups.is_empty() {
        let mut sid: u64 = rng.below(4);
        for i in 0..rng.below(7) {
            if sid > u64::from(u32::MAX) {
                break;
            }
            let g = pick(rng, &groups).id.0;
            let len = 1 + rng.below(6) as usize;
            let metric = format!("m{i}.{}", word(rng, len));
            let unit = pick(rng, Unit::all());
            let mut d = desc(
                &metric,
                entity(rng),
                "src",
                unit,
                pick(rng, &[1e-4, 0.1, 1.0, 1e6]),
            );
            if rng.chance(0.3) {
                d.kind = SeriesKind::Delta;
                d.counter_bits = Some(pick(rng, &[1, 32, 48, 64]));
            }
            series.push(series_entry(sid as u32, g, d));
            sid += 1 + if rng.chance(0.1) {
                rng.below(1 << 33)
            } else {
                rng.below(3)
            };
        }
    }
    let note_len = 1 + rng.below(20) as usize;
    let note: String = (0..note_len)
        .map(|_| char::from(0x20 + rng.below(0x5f) as u8))
        .collect();
    TraceHeader {
        origin: pick(rng, &[Origin::Recorded, Origin::Synthetic]),
        note,
        groups,
        series,
    }
}

fn series_entry(id: u32, group: u16, desc: SeriesDesc) -> TraceSeries {
    series(id, group, desc)
}

/// A valid trace: a generated header and 0 to 8 frames in (tick, group) order.
pub fn trace(rng: &mut Rng) -> Trace {
    let header = header(rng);
    let mut frames: Vec<GroupFrame> = Vec::new();
    if !header.groups.is_empty() {
        let mut t = if rng.chance(0.1) {
            Timestamp::from_micros(rng.edgy_i64())
        } else {
            START
        };
        for _ in 0..rng.below(9) {
            let g = pick(rng, &header.groups);
            let Some(mut tick) = g.grid.at_or_before(t) else {
                break;
            };
            if tick < t {
                match g.grid.after(tick) {
                    Some(next) => tick = next,
                    None => break,
                }
            }
            if frames
                .last()
                .is_some_and(|f| (f.tick, f.group) >= (tick, g.id))
            {
                match g.grid.after(tick) {
                    Some(next) => tick = next,
                    None => break,
                }
            }
            let mut samples = Vec::new();
            for s in header.series.iter().filter(|s| s.group == g.id) {
                if rng.chance(0.7) {
                    // Any combination of the flags this build knows (BC-3428: a count of 64 drew no
                    // IMPLAUSIBLE).
                    let flags =
                        SampleFlags::from_bits(rng.next_u64() as u8 & SampleFlags::ALL.bits())
                            .expect("known bits");
                    samples.push((
                        s.id,
                        Sample {
                            value: value(rng),
                            flags,
                        },
                    ));
                }
            }
            frames.push(GroupFrame {
                group: g.id,
                tick,
                samples,
            });
            t = tick;
            if rng.chance(0.3)
                && let Some(later) = t.checked_add_micros(rng.below(100) as i64 * SECOND)
            {
                t = later;
            }
        }
    }
    let mut processes = Vec::new();
    for f in &frames {
        if rng.chance(0.4) {
            processes.push(process_section(rng, f));
        }
    }
    Trace {
        header,
        frames,
        processes,
    }
}
