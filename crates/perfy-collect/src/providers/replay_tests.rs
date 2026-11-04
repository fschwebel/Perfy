//! The replay source through the production runtime: registration, the fast lane, the assembler and a sink,
//! driven by a manual ticker at maximum speed.

use super::*;
use crate::register::{SeriesRegistrar, SinkError, register};
use crate::runtime::{FrameSink, RuntimeConfig, start};
use crate::schedule::Ticker;
use perfy_model::frame::{GroupFrame, Sample, SampleFlags};
use perfy_model::identity::{EntityKey, MetricName, SeriesKey, SeriesKind, SourceName};
use perfy_model::process::{Activity, OtherBucket, ProcessRow, ProcessSection, ProcessTick};
use perfy_model::time::ManualClock;
use perfy_model::units::{Resolution, Unit};
use perfy_replay::scenario::scenarios;
use perfy_replay::trace::{Origin, Trace, TraceGroup, TraceSeries};
use std::io::Cursor;

const S: i64 = 1_000_000;

/// Gives every series key an id (from 100 on), the same id for the same key.
#[derive(Default)]
struct Registrar {
    ids: BTreeMap<SeriesKey, SeriesId>,
}

impl SeriesRegistrar for Registrar {
    fn register_group(&mut self, _: &crate::groups::GroupSpec) -> Result<(), SinkError> {
        Ok(())
    }

    fn register_series(&mut self, desc: &SeriesDesc, _: GroupId) -> Result<SeriesId, SinkError> {
        let next = SeriesId(100 + self.ids.len() as u32);
        Ok(*self.ids.entry(desc.key.clone()).or_insert(next))
    }
}

#[derive(Default, Clone)]
struct Collected {
    frames: Arc<Mutex<Vec<GroupFrame>>>,
    sections: Arc<Mutex<Vec<ProcessSection>>>,
}

impl FrameSink for Collected {
    fn frame(&mut self, frame: GroupFrame) -> Result<(), SinkError> {
        self.frames.lock().expect("lock").push(frame);
        Ok(())
    }

    fn processes(&mut self, section: ProcessSection) -> Result<(), SinkError> {
        self.sections.lock().expect("lock").push(section);
        Ok(())
    }
}

fn row(pid: u64, image: &str, cpu: i64) -> ProcessRow {
    ProcessRow {
        pid,
        create_time: 133_000_000_000_000_000 + pid as i64,
        parent_pid: 4,
        image: Arc::from(image),
        cpu_time: Some(cpu),
        working_set: 64 << 20,
        private_bytes: 32 << 20,
        io_read_bytes: Some(4096),
        io_write_bytes: None,
        threads: 8,
        max_thread_busy: Some(0.5),
        busiest_thread_id: Some(77),
        saturated_threads: 0,
        gpu: None,
        session: None,
        in_run: false,
        run_render: false,
    }
}

/// The sensor dropout scenario (1 s and 30 s groups, STALE and SOURCE_ERROR samples) with process rows on every
/// fifth 1 s frame.
fn scenario_with_processes() -> Trace {
    let mut t = scenarios::sensor_dropout()
        .expect("scenario")
        .build()
        .expect("trace");
    t.processes = t
        .frames
        .iter()
        .filter(|f| f.group == scenarios::FAST)
        .step_by(5)
        .enumerate()
        .map(|(i, f)| ProcessSection {
            group: f.group,
            tick: f.tick,
            activity: Activity::Unknown,
            data: ProcessTick {
                rows: vec![
                    row(1000, "cargo.exe", 1_000_000 + i as i64),
                    row(1100 + i as u64, "rustc.exe", 9_000_000),
                ],
                other: OtherBucket {
                    processes: 300,
                    cpu_time: 2_000_000,
                    private_bytes: 4 << 30,
                    io_bytes: 1 << 20,
                },
                foreground: None,
            },
        })
        .collect();
    t
}

struct Run {
    frames: Vec<GroupFrame>,
    sections: Vec<ProcessSection>,
    /// Store id to series key.
    keys: BTreeMap<SeriesId, SeriesKey>,
    drive: Drive,
    stats: FeedStats,
    notes: Vec<String>,
}

/// Replays `trace` through the runtime at maximum speed.
fn replay(bytes: Vec<u8>) -> Run {
    let replay = Replay::open(Cursor::new(bytes)).expect("trace header");
    let first = replay.first_tick.expect("frames");
    let mut registrar = Registrar::default();
    let registration = register(replay.providers, &mut registrar).expect("register");
    let clock = Arc::new(ManualClock::new(
        first.checked_add_micros(-S / 2).expect("in range"),
    ));
    let ticker = Arc::new(ManualTicker::new(Arc::clone(&clock)));
    let sink = Collected::default();
    let handle = start(
        registration,
        Arc::clone(&clock) as Arc<dyn Clock>,
        Arc::clone(&ticker) as Arc<dyn Ticker>,
        sink.clone(),
        RuntimeConfig::default(),
    )
    .expect("start");
    let drive = drive_at_max_speed(&replay.feed, &ticker, 1, &AtomicBool::new(false));
    handle.stop().expect("stop");
    let keys = registrar.ids.into_iter().map(|(k, id)| (id, k)).collect();
    let frames = sink.frames.lock().expect("lock").clone();
    let sections = sink.sections.lock().expect("lock").clone();
    Run {
        frames,
        sections,
        keys,
        drive,
        stats: replay.feed.stats(),
        notes: replay.notes,
    }
}

/// The frames of `trace` with series named by key, as the runtime emits them (empty frames are not emitted).
fn by_key(frames: &[GroupFrame], key: impl Fn(SeriesId) -> SeriesKey) -> Vec<String> {
    frames
        .iter()
        .filter(|f| !f.samples.is_empty())
        .map(|f| {
            let samples: Vec<String> = f
                .samples
                .iter()
                .map(|(id, s)| format!("{:?}={:?}/{:02x}", key(*id), s.value, s.flags.bits()))
                .collect();
            let mut samples = samples;
            samples.sort();
            format!("{} g{} {}", f.tick.micros(), f.group.0, samples.join(" "))
        })
        .collect()
}

/// testing.md §5: a trace replayed through the production Provider path gives back its frames (values, missing
/// samples, flags, both groups) and its process rows, with nothing added: no LATE flag, no STALE frame.
#[test]
fn replay_through_the_runtime_gives_back_the_trace() {
    let trace = scenario_with_processes();
    let run = replay(trace.to_bytes().expect("encodes"));
    assert_eq!(run.drive, Drive::Finished);
    assert!(run.notes.is_empty(), "{:?}", run.notes);
    let header = &trace.header;
    let expected = by_key(&trace.frames, |id| {
        header.series(id).expect("trace series").desc.key.clone()
    });
    let actual = by_key(&run.frames, |id| run.keys[&id].clone());
    assert_eq!(actual.len(), expected.len());
    assert_eq!(actual, expected);
    assert_eq!(run.sections, trace.processes, "process rows, in order");
    assert_eq!(
        run.stats,
        FeedStats {
            frames_read: trace.frames.len() as u64,
            frames_replayed: trace.frames.len() as u64,
            frames_skipped: 0,
            sections_replayed: trace.processes.len() as u64,
        }
    );
}

/// Two runs of the same trace give the same frames: replay at maximum speed is deterministic.
#[test]
fn replay_at_maximum_speed_is_deterministic() {
    let bytes = scenario_with_processes().to_bytes().expect("encodes");
    let a = replay(bytes.clone());
    let b = replay(bytes);
    assert_eq!(a.frames, b.frames);
    assert_eq!(a.sections, b.sections);
}

fn desc(metric: &str, unit: Unit, lsb: f64, source: &str) -> SeriesDesc {
    SeriesDesc {
        key: SeriesKey {
            metric: MetricName::new(metric).expect("metric"),
            entity: EntityKey::system(),
            source: SourceName::new(source).expect("source"),
        },
        unit,
        kind: SeriesKind::Gauge,
        resolution: Resolution::new(lsb).expect("lsb"),
        counter_bits: None,
    }
}

fn frame(group: u16, tick: Timestamp, samples: &[(u32, f64)]) -> GroupFrame {
    GroupFrame {
        group: GroupId(group),
        tick,
        samples: samples
            .iter()
            .map(|&(id, v)| {
                (
                    SeriesId(id),
                    Sample {
                        value: Some(v),
                        flags: SampleFlags::NONE,
                    },
                )
            })
            .collect(),
    }
}

/// A trace with a catalogued series (memory.used) and an uncatalogued one in a 1 s group, and a 500 ms group.
fn mixed_trace(seconds: i64) -> Trace {
    let start = scenarios::START;
    let at = |s: i64| start.checked_add_micros(s * S).expect("tick");
    let mut frames = Vec::new();
    for s in 0..seconds {
        frames.push(frame(
            1,
            at(s),
            &[(1, 1e9 + s as f64 * 1_048_576.0), (2, s as f64)],
        ));
        frames.push(frame(3, at(s), &[(3, 0.5)]));
    }
    Trace {
        header: TraceHeader {
            origin: Origin::Recorded,
            note: "mixed".into(),
            groups: vec![
                TraceGroup::new(GroupId(1), S).expect("group"),
                TraceGroup::new(GroupId(3), S / 2).expect("group"),
            ],
            series: vec![
                TraceSeries {
                    id: SeriesId(1),
                    group: GroupId(1),
                    desc: metrics::desc("mem.used", EntityKey::memory(), "pdh-mem")
                        .expect("catalogue"),
                },
                TraceSeries {
                    id: SeriesId(2),
                    group: GroupId(1),
                    desc: desc("test.tick", Unit::Count, 1.0, "synthetic"),
                },
                TraceSeries {
                    id: SeriesId(3),
                    group: GroupId(3),
                    desc: desc("test.half", Unit::Ratio, 0.001, "synthetic"),
                },
            ],
        },
        frames,
        processes: vec![],
    }
}

#[test]
fn series_outside_the_catalogue_and_groups_outside_the_cadences_are_left_out() {
    let trace = mixed_trace(3);
    let replay = Replay::open(Cursor::new(trace.to_bytes().expect("encodes"))).expect("open");
    assert_eq!(replay.providers.len(), 1, "only the 1 s group");
    let p = &replay.providers[0];
    assert_eq!(p.source(), "replay-1s");
    assert_eq!(p.cadence(), Cadence::FAST_1S);
    let described: Vec<String> = p
        .describe()
        .iter()
        .map(|d| d.key.metric.as_str().to_owned())
        .collect();
    assert_eq!(described, ["mem.used"]);
    assert_eq!(replay.notes.len(), 2, "{:?}", replay.notes);
    assert!(
        replay.notes[0].contains("trace group 3 (period 500000 us) is not a collector cadence")
    );
    assert!(replay.notes[1].contains("test.tick"), "{:?}", replay.notes);
    let run = replay_run_of(&trace);
    assert_eq!(run.frames.len(), 3);
    assert!(run.frames.iter().all(|f| f.samples.len() == 1));
    assert_eq!(run.stats.frames_skipped, 3, "the 500 ms frames");
}

fn replay_run_of(trace: &Trace) -> Run {
    replay(trace.to_bytes().expect("encodes"))
}

#[test]
fn the_feed_drops_skipped_frames_and_bounds_the_queue_of_a_group_nobody_takes() {
    let trace = mixed_trace(400);
    let mut t = trace.clone();
    // A second 1 s group (id 2) nobody takes: its queue stays bounded.
    t.header
        .groups
        .insert(1, TraceGroup::new(GroupId(2), S).expect("group"));
    t.header.series.insert(
        2,
        TraceSeries {
            id: SeriesId(4),
            group: GroupId(2),
            desc: metrics::desc("mem.commit", EntityKey::memory(), "pdh-mem").expect("catalogue"),
        },
    );
    t.header.series.sort_by_key(|s| s.id);
    t.frames = t
        .frames
        .iter()
        .flat_map(|f| {
            let mut out = vec![f.clone()];
            if f.group == GroupId(1) {
                out.push(frame(2, f.tick, &[(4, 2e9)]));
            }
            out
        })
        .collect();
    t.frames.sort_by_key(|f| (f.tick, f.group));
    let replay = Replay::open(Cursor::new(t.to_bytes().expect("encodes"))).expect("open");
    let start = scenarios::START;
    let at = |s: i64| start.checked_add_micros(s * S).expect("tick");
    let feed = &replay.feed;
    assert_eq!(feed.next_tick(), Some(at(0)));
    let e = feed.take(GroupId(1), at(5)).expect("take").expect("frame");
    assert_eq!(e.frame.tick, at(5));
    assert_eq!(
        feed.stats().frames_skipped,
        5 + 6,
        "five 1 s frames skipped, six 500 ms frames"
    );
    assert!(
        feed.take(GroupId(1), at(5)).expect("take").is_none(),
        "taken once"
    );
    assert_eq!(feed.next_tick(), Some(at(0)), "group 2 still waits");
    feed.take(GroupId(1), at(399))
        .expect("take")
        .expect("last frame");
    let stats = feed.stats();
    assert_eq!(stats.frames_read, 400 * 3);
    let queued = stats.frames_read - stats.frames_replayed - stats.frames_skipped;
    assert_eq!(
        queued, QUEUE_CAP as u64,
        "group 2 keeps its last {QUEUE_CAP} frames"
    );
    assert!(!feed.finished());
    feed.discard_through(at(399));
    assert!(feed.finished());
    assert_eq!(feed.next_tick(), None);
}

#[test]
fn a_corrupt_trace_plays_up_to_the_bad_record_and_reports_it() {
    let trace = mixed_trace(10);
    let mut bytes = trace.to_bytes().expect("encodes");
    let cut = bytes.len() - 40;
    bytes.truncate(cut);
    let run = replay(bytes.clone());
    assert_eq!(run.drive, Drive::Finished);
    assert!(!run.frames.is_empty() && run.frames.len() < 10);
    let replay = Replay::open(Cursor::new(bytes)).expect("open");
    let group = GroupId(1);
    let mut last = None;
    let mut tick = replay.first_tick.expect("first");
    loop {
        match replay.feed.take(group, tick) {
            Ok(Some(e)) => last = Some(e.frame.tick),
            Ok(None) => {}
            Err(e) => {
                assert!(e.contains("truncated"), "{e}");
                break;
            }
        }
        tick = tick.checked_add_micros(S).expect("tick");
    }
    assert!(last.is_some());
    assert!(replay.feed.error().is_some());
}

#[test]
fn a_stop_request_ends_the_drive() {
    let replay =
        Replay::open(Cursor::new(mixed_trace(3).to_bytes().expect("encodes"))).expect("open");
    let clock = Arc::new(ManualClock::new(scenarios::START));
    let ticker = ManualTicker::new(clock);
    assert_eq!(
        drive_at_max_speed(&replay.feed, &ticker, 0, &AtomicBool::new(true)),
        Drive::Stopped
    );
}
