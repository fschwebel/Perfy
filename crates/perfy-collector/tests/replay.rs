//! `--source replay:<trace>` end to end: the console host process replays a trace file through the replay
//! providers, the runtime and the store, with the recorded UTC ticks, and stops at the end of the trace.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use perfy_model::frame::GroupId;
use perfy_model::identity::SeriesKey;
use perfy_model::process::{Activity, OtherBucket, ProcessRow, ProcessSection, ProcessTick};
use perfy_model::time::Timestamp;
use perfy_replay::scenario::scenarios;
use perfy_replay::trace::Trace;
use perfy_store::view::StoreView;
use perfy_testkit::TestDir;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};

fn exe() -> Command {
    Command::new(env!("CARGO_BIN_EXE_perfy-collector"))
}

fn row(pid: u64, image: &str, cpu: i64, private_mib: u64) -> ProcessRow {
    ProcessRow {
        pid,
        create_time: 133_000_000_000_000_000 + pid as i64,
        parent_pid: 4,
        image: Arc::from(image),
        cpu_time: Some(cpu),
        working_set: (private_mib + 16) << 20,
        private_bytes: private_mib << 20,
        io_read_bytes: Some(1 << 20),
        io_write_bytes: Some(0),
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

/// The `sensor_dropout` scenario (1 s and 30 s groups, STALE and SOURCE_ERROR samples), cut to `seconds`, with
/// process rows on every 1 s frame.
fn scenario(seconds: i64) -> Trace {
    let mut t = scenarios::sensor_dropout()
        .expect("scenario")
        .build()
        .expect("trace");
    let end = scenarios::START
        .checked_add_micros(seconds * 1_000_000)
        .expect("end");
    t.frames.retain(|f| f.tick < end);
    t.processes = t
        .frames
        .iter()
        .filter(|f| f.group == scenarios::FAST)
        .map(|f| ProcessSection {
            group: f.group,
            tick: f.tick,
            activity: Activity::Unknown,
            data: ProcessTick {
                rows: vec![
                    row(1000, "cargo.exe", 2_500_000, 200),
                    row(2000, "msedge.exe", 300_000, 1800),
                ],
                other: OtherBucket {
                    processes: 300,
                    cpu_time: 1_000_000,
                    private_bytes: 4 << 30,
                    io_bytes: 0,
                },
                foreground: None,
            },
        })
        .collect();
    t
}

fn write_trace(dir: &TestDir, trace: &Trace) -> PathBuf {
    let path = dir.join("scenario.ptrace");
    std::fs::write(&path, trace.to_bytes().expect("encodes")).expect("write the trace");
    path
}

fn replay(data: &Path, trace: &Path, speed: &str) -> Output {
    exe()
        .arg("--console")
        .arg("--data-dir")
        .arg(data)
        .arg("--source")
        .arg(format!("replay:{}", trace.display()))
        .args(["--replay-speed", speed, "--interval-s", "3600"])
        .stdin(Stdio::null())
        .output()
        .expect("the binary starts")
}

fn text(out: &Output) -> String {
    format!(
        "exit {:?}\n{}\n{}",
        out.status.code(),
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    )
}

/// Every stored sample of the series that have one in the window, by key: (tick, value, flags).
type Stored = BTreeMap<SeriesKey, Vec<(Timestamp, Option<f64>, u8)>>;
/// The same without flags, by key text.
type Values = Vec<(String, Vec<(Timestamp, Option<f64>)>)>;

fn stored(db: &Path, from: Timestamp, to: Timestamp) -> Stored {
    let view = StoreView::open(db).expect("view");
    let mut out = BTreeMap::new();
    for s in view.series().expect("series") {
        if s.metric.starts_with("label.") {
            continue; // the online classifier's labels: derived from the trace, not in it
        }
        let key = SeriesKey {
            metric: perfy_model::identity::MetricName::new(&s.metric).expect("metric"),
            entity: perfy_model::identity::EntityKey::parse(&s.entity).expect("entity"),
            source: perfy_model::identity::SourceName::new(&s.source).expect("source"),
        };
        let points = view.read_series(s.id, from, to).expect("read");
        if points.points.is_empty() {
            continue; // registered, without a sample in the window (a slow group)
        }
        out.insert(
            key,
            points
                .points
                .iter()
                .map(|p| (p.ts, p.value, p.flags.bits()))
                .collect(),
        );
    }
    out
}

/// The trace's samples, quantized to each series' resolution as the store keeps them. A series of the frame's
/// group that the frame leaves out (its provider missed that tick, as a native provider may under load) is stored
/// as an invalid, unflagged sample at that tick (storage: a series missing from a frame gets an invalid sample), so
/// the oracle has one too (BC-87: the native record-and-replay test failed when the disk lane missed a tick).
fn expected(trace: &Trace) -> Stored {
    let mut out: Stored = BTreeMap::new();
    for f in &trace.frames {
        for series in trace.header.series.iter().filter(|s| s.group == f.group) {
            let sample = f
                .samples
                .iter()
                .find(|(id, _)| *id == series.id)
                .map(|(_, s)| s);
            let lsb = series.desc.resolution.lsb();
            let (value, flags) = match sample {
                Some(s) => (s.value.map(|v| (v / lsb).round() * lsb), s.flags.bits()),
                None => (None, 0),
            };
            out.entry(series.desc.key.clone())
                .or_default()
                .push((f.tick, value, flags));
        }
    }
    out
}

fn assert_same(actual: &Stored, expected: &Stored) {
    assert_eq!(
        actual.keys().collect::<Vec<_>>(),
        expected.keys().collect::<Vec<_>>()
    );
    for (key, want) in expected {
        let got = &actual[key];
        assert_eq!(got.len(), want.len(), "{key:?}");
        for (g, w) in got.iter().zip(want) {
            let close = match (g.1, w.1) {
                (Some(a), Some(b)) => (a - b).abs() <= 1e-9 * b.abs().max(1.0),
                (a, b) => a == b,
            };
            assert!(close && g.0 == w.0 && g.2 == w.2, "{key:?}: {g:?} != {w:?}");
        }
    }
}

/// The stored process ticks are the trace's, thinned as the online classifier's keep hint says (M6b, storage.md
/// §5): every ACTIVE second, IDLE seconds on the 10 s grid only; so every section on the grid is stored.
fn assert_process_ticks(procs: &perfy_store::proc_query::ProcRead, trace: &Trace) {
    let stored: std::collections::BTreeSet<Timestamp> =
        procs.ticks.iter().map(|(_, t)| t.tick).collect();
    let recorded: std::collections::BTreeSet<Timestamp> =
        trace.processes.iter().map(|s| s.tick).collect();
    assert!(
        stored.is_subset(&recorded),
        "only recorded ticks are stored"
    );
    let on_grid: Vec<&Timestamp> = recorded
        .iter()
        .filter(|t| t.micros().rem_euclid(10_000_000) == 0)
        .collect();
    assert!(
        on_grid.iter().all(|t| stored.contains(t)),
        "every section on the 10 s grid is stored"
    );
    assert!(stored.len() >= on_grid.len());
}

fn window(trace: &Trace) -> (Timestamp, Timestamp) {
    let first = trace.frames.first().expect("frames").tick;
    let last = trace.frames.last().expect("frames").tick;
    (first, last.checked_add_micros(1).expect("end"))
}

/// The replayed store holds every sample of the trace (values at the series' resolution, missing samples and
/// flags) at the recorded UTC ticks, the process rows, and nothing else; the host stops by itself.
#[test]
fn replay_at_maximum_speed_stores_the_trace_and_stops() {
    let dir = TestDir::new("collector-replay-max");
    let trace = scenario(120);
    let path = write_trace(&dir, &trace);
    let data = dir.join("data");
    let start = Instant::now();
    let out = replay(&data, &path, "max");
    let all = text(&out);
    assert!(out.status.success(), "{all}");
    assert!(
        start.elapsed() < Duration::from_secs(30),
        "120 s of trace at maximum speed"
    );
    assert!(all.contains("replay: trace version 6, Synthetic"), "{all}");
    assert!(all.contains("stopped (replay finished)"), "{all}");
    let frames = trace.frames.len();
    let sections = trace.processes.len();
    assert!(
        all.contains(&format!(
            "replay: {frames} of {frames} frame(s) read replayed, 0 skipped, {sections} process section(s)"
        )),
        "{all}"
    );
    let db = data.join("perfy.db");
    let (from, to) = window(&trace);
    assert_same(&stored(&db, from, to), &expected(&trace));
    let view = StoreView::open(&db).expect("view");
    let procs = view.read_procs(from, to).expect("procs");
    assert_process_ticks(&procs, &trace);
    assert!(sections > 0);
    let groups: Vec<GroupId> = view
        .groups()
        .expect("groups")
        .iter()
        .map(|g| g.id)
        .collect();
    // Group 10: the online classifier's labels (M6b), which replays run too.
    assert_eq!(groups, [GroupId(1), GroupId(2), GroupId(10)]);
}

/// BC-87: a series that a frame leaves out (its provider missed the tick) is replayed and stored as an invalid,
/// unflagged sample at that tick, which the oracle models; a native recording under load has such frames.
#[test]
fn a_series_missing_from_a_frame_is_stored_as_an_invalid_sample() {
    let dir = TestDir::new("collector-replay-missing-series");
    let mut trace = scenario(5);
    let frame = trace
        .frames
        .iter_mut()
        .filter(|f| f.group == scenarios::FAST)
        .nth(2)
        .expect("a third 1 s frame");
    let left_out = frame.samples.remove(0).0;
    let tick = frame.tick;
    let path = write_trace(&dir, &trace);
    let out = replay(&dir.join("data"), &path, "max");
    assert!(out.status.success(), "{}", text(&out));
    let (from, to) = window(&trace);
    let actual = stored(&dir.join("data").join("perfy.db"), from, to);
    let key = &trace.header.series(left_out).expect("series").desc.key;
    assert!(
        actual[key].contains(&(tick, None, 0)),
        "{key:?}: {:?}",
        actual[key]
    );
    assert_same(&actual, &expected(&trace));
}

/// At the recorded pace a trace takes its own duration, and stores the same samples as at maximum speed. At this pace
/// a busy machine may skip a tick (testing.md section 5, "Replay in the console host"), which the store shows as an
/// absent or empty sample. A run that left some out, each value it stored being the trace's, is therefore followed by
/// another, at most four in all (item 601, BC-87); one run must store them all.
#[test]
fn replay_at_the_recorded_pace_takes_the_trace_duration() {
    let dir = TestDir::new("collector-replay-paced");
    let trace = scenario(3);
    let path = write_trace(&dir, &trace);
    let (from, to) = window(&trace);
    // The values are those of the trace; a slow machine may flag a late tick, so flags are not compared here.
    let strip = |s: &Stored| -> Values {
        s.iter()
            .map(|(k, v)| (format!("{k:?}"), v.iter().map(|p| (p.0, p.1)).collect()))
            .collect()
    };
    let want = strip(&expected(&trace));
    let begun = Instant::now();
    for run in 1..=4 {
        let data = dir.join(&format!("paced-{run}"));
        let start = Instant::now();
        let out = replay(&data, &path, "recorded");
        let elapsed = start.elapsed();
        assert!(out.status.success(), "{}", text(&out));
        assert!(
            elapsed >= Duration::from_millis(2_400),
            "3 ticks, 1 s apart, after a 0.5 s lead: {elapsed:?}"
        );
        let paced = strip(&stored(&data.join("perfy.db"), from, to));
        let only_left_out = paced.iter().all(|(key, got)| {
            want.iter()
                .find(|(k, _)| k == key)
                .is_some_and(|(_, w)| got.iter().all(|p| p.1.is_none() || w.contains(p)))
        });
        // The last run, or one past half of nextest's limit, is judged as it is.
        let again = only_left_out && run < 4 && begun.elapsed() < Duration::from_secs(60);
        if paced == want || !again {
            assert_eq!(paced, want, "run {run}: {}", text(&out));
            return;
        }
    }
}

/// The store refuses ticks at or before its last one, so a replay needs a data directory without data at or
/// after the trace start: a second replay into the same directory is refused before anything runs.
#[test]
fn a_data_directory_with_later_data_is_refused() {
    let dir = TestDir::new("collector-replay-refused");
    let path = write_trace(&dir, &scenario(5));
    let data = dir.join("data");
    let first = replay(&data, &path, "max");
    assert!(first.status.success(), "{}", text(&first));
    let second = replay(&data, &path, "max");
    let all = text(&second);
    assert_eq!(second.status.code(), Some(1), "{all}");
    assert!(
        all.contains(
            "the data directory holds data up to 2026-09-23T10:00:04Z, at or after the trace start"
        ),
        "{all}"
    );
    assert!(all.contains("replay into a new data directory"), "{all}");
}

/// Item 632 (BC-3800): a store that holds SQLite's planner statistics (an `ANALYZE` left them) is replayed into,
/// and the statistics are gone afterwards. The replay's check of the store opened it read-only before the writer,
/// was refused for the statistics, and stopped the host before the writer's open could remove them, so every later
/// replay start failed the same way.
#[test]
fn a_replay_into_a_store_with_planner_statistics_removes_them() {
    use perfy_store::db::{self, Access};
    let dir = TestDir::new("collector-replay-statistics");
    let path = write_trace(&dir, &scenario(3));
    let data = dir.join("data");
    std::fs::create_dir_all(&data).expect("data directory");
    let db_path = data.join("perfy.db");
    db::open(&db_path, Access::ReadWrite)
        .expect("create")
        .execute_batch("ANALYZE")
        .expect("analyze");
    let before = StoreView::open(&db_path).err().map(|e| e.to_string());
    let out = replay(&data, &path, "max");
    let after = StoreView::open(&db_path).err().map(|e| e.to_string());
    assert_eq!(
        (
            before.is_some_and(|e| e.contains("planner statistics (sqlite_stat1)")),
            out.status.code(),
            after
        ),
        (true, Some(0), None),
        "{}",
        text(&out)
    );
}

#[test]
fn a_corrupt_trace_is_replayed_up_to_the_bad_record_then_reported() {
    let dir = TestDir::new("collector-replay-corrupt");
    let mut bytes = scenario(20).to_bytes().expect("encodes");
    bytes.truncate(bytes.len() * 2 / 3);
    let path = dir.join("cut.ptrace");
    std::fs::write(&path, &bytes).expect("write");
    let out = replay(&dir.join("data"), &path, "max");
    let all = text(&out);
    assert_eq!(out.status.code(), Some(1), "{all}");
    assert!(all.contains("the trace is corrupt: trace record"), "{all}");
    assert!(all.contains("truncated"), "{all}");
    assert!(all.contains("stopped (replay finished)"), "{all}");
}

#[test]
fn a_missing_or_foreign_trace_file_stops_the_host_before_it_starts() {
    let dir = TestDir::new("collector-replay-missing");
    let out = replay(&dir.join("data"), &dir.join("absent.ptrace"), "max");
    let all = text(&out);
    assert_eq!(out.status.code(), Some(1), "{all}");
    assert!(all.contains("cannot open the trace"), "{all}");
    let foreign = dir.join("foreign.ptrace");
    std::fs::write(&foreign, b"not a trace").expect("write");
    let out = replay(&dir.join("data"), &foreign, "max");
    let all = text(&out);
    assert_eq!(out.status.code(), Some(1), "{all}");
    assert!(all.contains("not a Perfy trace (bad magic)"), "{all}");
}

fn record(data: &Path, source: &str, record: &Path, extra: &[&str]) -> Output {
    exe()
        .arg("--console")
        .arg("--data-dir")
        .arg(data)
        .args(["--source", source, "--interval-s", "3600", "--record"])
        .arg(record)
        .args(extra)
        .stdin(Stdio::null())
        .output()
        .expect("the binary starts")
}

/// One frame with its samples named by key: (tick, group, [(key, value bits, flags)]).
type KeyedFrame = (i64, u16, Vec<(String, Option<u64>, u8)>);

/// The frames of a trace with series named by key (store ids differ from trace ids).
fn frames_by_key(t: &Trace) -> Vec<KeyedFrame> {
    t.frames
        .iter()
        .map(|f| {
            let mut samples: Vec<(String, Option<u64>, u8)> = f
                .samples
                .iter()
                .map(|(id, s)| {
                    let key = &t.header.series(*id).expect("series").desc.key;
                    (
                        format!("{key:?}"),
                        s.value.map(f64::to_bits),
                        s.flags.bits(),
                    )
                })
                .collect();
            samples.sort();
            (f.tick.micros(), f.group.0, samples)
        })
        .collect()
}

/// `--record` of a replay gives back the replayed trace: the same frames (f64 values bit for bit, flags, both
/// groups) and process rows, as a recorded trace.
#[test]
fn a_replay_recorded_again_gives_back_the_trace() {
    let dir = TestDir::new("collector-replay-record");
    let trace = scenario(60);
    let path = write_trace(&dir, &trace);
    let out_path = dir.join("again.ptrace");
    let out = record(
        &dir.join("data"),
        &format!("replay:{}", path.display()),
        &out_path,
        &["--replay-speed", "max"],
    );
    let all = text(&out);
    assert!(out.status.success(), "{all}");
    let frames = trace.frames.len();
    let sections = trace.processes.len();
    assert!(
        all.contains(&format!(
            "record: {frames} frame(s) and {sections} process section(s) written to "
        )),
        "{all}"
    );
    let again = Trace::from_bytes(&std::fs::read(&out_path).expect("read")).expect("valid");
    assert_eq!(again.header.origin, perfy_replay::trace::Origin::Recorded);
    assert!(
        again
            .header
            .note
            .starts_with("recorded by perfy-collector ")
            && again.header.note.ends_with(", source replay"),
        "{}",
        again.header.note
    );
    assert_eq!(frames_by_key(&again), frames_by_key(&trace));
    assert_eq!(again.processes, trace.processes);
}

/// A native run of this machine is recorded, and its replay stores what the trace holds.
#[test]
fn os_a_native_run_is_recorded_and_replays() {
    let dir = TestDir::new("collector-record-native");
    let path = dir.join("native.ptrace");
    let out = record(&dir.join("live"), "native", &path, &["--duration-s", "3"]);
    assert!(out.status.success(), "{}", text(&out));
    let trace = Trace::from_bytes(&std::fs::read(&path).expect("read")).expect("valid");
    assert!(trace.frames.len() >= 2, "{} frames", trace.frames.len());
    assert!(
        !trace.processes.is_empty(),
        "the process provider writes rows"
    );
    let replayed = replay(&dir.join("replayed"), &path, "max");
    assert!(replayed.status.success(), "{}", text(&replayed));
    let (from, to) = window(&trace);
    let db = dir.join("replayed").join("perfy.db");
    assert_same(&stored(&db, from, to), &expected(&trace));
    let procs = StoreView::open(&db)
        .expect("view")
        .read_procs(from, to)
        .expect("procs");
    assert_process_ticks(&procs, &trace);
}

#[test]
fn an_existing_record_file_is_never_overwritten() {
    let dir = TestDir::new("collector-record-exists");
    let path = dir.join("taken.ptrace");
    std::fs::write(&path, b"keep").expect("write");
    let out = record(&dir.join("data"), "none", &path, &["--duration-s", "1"]);
    let all = text(&out);
    assert_eq!(out.status.code(), Some(1), "{all}");
    assert!(all.contains("the record file already exists"), "{all}");
    assert_eq!(std::fs::read(&path).expect("read"), b"keep");
}
