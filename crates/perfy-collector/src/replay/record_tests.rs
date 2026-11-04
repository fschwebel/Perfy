use super::*;
use perfy_model::frame::{Sample, SampleFlags};
use perfy_model::identity::{EntityKey, MetricName, SeriesDesc, SeriesKey, SeriesKind, SourceName};
use perfy_model::process::{Activity, OtherBucket, ProcessRow, ProcessTick};
use perfy_model::units::{Resolution, Unit};
use perfy_replay::trace::Trace;
use perfy_testkit::TestDir;
use std::sync::Arc;

/// 2026-10-04T12:00:00Z.
const T0: i64 = 1_791_115_200;

fn at(s: i64) -> Timestamp {
    Timestamp::from_secs(T0 + s)
}

fn desc(metric: &str) -> SeriesDesc {
    SeriesDesc {
        key: SeriesKey {
            metric: MetricName::new(metric).expect("metric"),
            entity: EntityKey::system(),
            source: SourceName::new("test").expect("source"),
        },
        unit: Unit::Ratio,
        kind: SeriesKind::Gauge,
        resolution: Resolution::new(0.001).expect("lsb"),
        counter_bits: None,
    }
}

/// Groups 1 (1 s) and 2 (30 s); series 10 in group 1, series 20 in group 2.
fn test_header() -> TraceHeader {
    TraceHeader {
        origin: Origin::Recorded,
        note: "record test".into(),
        groups: vec![
            TraceGroup::new(GroupId(1), 1_000_000).expect("group"),
            TraceGroup::new(GroupId(2), 30_000_000).expect("group"),
        ],
        series: vec![
            TraceSeries {
                id: SeriesId(10),
                group: GroupId(1),
                desc: desc("test.a"),
            },
            TraceSeries {
                id: SeriesId(20),
                group: GroupId(2),
                desc: desc("test.b"),
            },
        ],
    }
}

fn frame(group: u16, s: i64, ids: &[u32]) -> GroupFrame {
    GroupFrame {
        group: GroupId(group),
        tick: at(s),
        samples: ids
            .iter()
            .map(|&id| {
                (
                    SeriesId(id),
                    Sample {
                        value: Some(0.25),
                        flags: SampleFlags::NONE,
                    },
                )
            })
            .collect(),
    }
}

fn section(group: u16, s: i64) -> ProcessSection {
    ProcessSection {
        group: GroupId(group),
        tick: at(s),
        activity: Activity::Unknown,
        data: ProcessTick {
            rows: vec![ProcessRow {
                pid: 7,
                create_time: 1,
                parent_pid: 4,
                image: Arc::from("cargo.exe"),
                cpu_time: Some(10),
                working_set: 1 << 20,
                private_bytes: 1 << 20,
                io_read_bytes: None,
                io_write_bytes: None,
                threads: 1,
                max_thread_busy: None,
                busiest_thread_id: None,
                saturated_threads: 0,
                gpu: None,
                session: None,
                in_run: false,
                run_render: false,
            }],
            other: OtherBucket::default(),
            foreground: None,
        },
    }
}

fn recorder(dir: &TestDir, max_bytes: u64) -> (Recorder, PathBuf) {
    let path = dir.join("run.ptrace");
    let args = RecordArgs {
        path: path.clone(),
        max_bytes,
        rotate: false,
    };
    (
        Recorder::create(&args, &test_header()).expect("create"),
        path,
    )
}

fn read(path: &Path) -> Trace {
    Trace::from_bytes(&std::fs::read(path).expect("read")).expect("a valid trace")
}

fn order(t: &Trace) -> Vec<(i64, u16)> {
    t.frames
        .iter()
        .map(|f| (f.tick.micros() / 1_000_000 - T0, f.group.0))
        .collect()
}

#[test]
fn frames_closing_out_of_order_are_written_in_tick_order() {
    let dir = TestDir::new("record-order");
    let (mut r, path) = recorder(&dir, u64::MAX);
    let log = crate::logging::null();
    r.frame(&frame(1, 0, &[10]), &log);
    r.frame(&frame(1, 1, &[10]), &log);
    r.frame(&frame(2, 0, &[20]), &log); // a slow group's frame closes after the next 1 s frame
    r.frame(&frame(1, 2, &[10]), &log);
    let line = r.finish(&log).expect("finish");
    assert_eq!(order(&read(&path)), [(0, 1), (0, 2), (1, 1), (2, 1)]);
    assert!(
        line.starts_with("record: 4 frame(s) and 0 process section(s) written to "),
        "{line}"
    );
}

#[test]
fn a_frame_later_than_the_reorder_window_is_dropped_and_counted() {
    let dir = TestDir::new("record-late");
    let (mut r, path) = recorder(&dir, u64::MAX);
    let log = crate::logging::null();
    for s in 0..10 {
        r.frame(&frame(1, s, &[10]), &log);
    }
    r.frame(&frame(2, 0, &[20]), &log);
    r.frame(&frame(1, 9, &[10]), &log); // a repeated tick
    let line = r.finish(&log).expect("finish");
    assert_eq!(read(&path).frames.len(), 10);
    assert_eq!(r.stats.late_frames, 2);
    assert!(line.contains("; 2 late frame(s) dropped"), "{line}");
}

#[test]
fn process_rows_go_with_their_frame_and_unknown_series_are_left_out() {
    let dir = TestDir::new("record-sections");
    let (mut r, path) = recorder(&dir, u64::MAX);
    let log = crate::logging::null();
    r.processes(section(1, 0));
    r.frame(&frame(1, 0, &[10, 11]), &log); // series 11 was registered after the header
    r.processes(section(1, 1));
    r.frame(&frame(2, 1, &[]), &log); // not the frame of that section
    r.frame(&frame(1, 1, &[10]), &log);
    let line = r.finish(&log).expect("finish");
    let t = read(&path);
    assert_eq!(t.processes, [section(1, 0)]);
    assert_eq!(t.frames[0].samples.len(), 1);
    assert_eq!(r.stats.unknown_samples, 1);
    assert!(
        line.contains("; 1 sample(s) of series registered after start left out"),
        "{line}"
    );
}

#[test]
fn the_size_limit_ends_the_recording_with_a_valid_trace() {
    let dir = TestDir::new("record-full");
    let (mut r, path) = recorder(&dir, 1_000_000);
    let log = crate::logging::null();
    let big: Vec<u32> = vec![10];
    let mut s = 0;
    while std::fs::metadata(&path).map_or(0, |m| m.len()) < 2_000_000 && s < 200_000 {
        r.frame(&frame(1, s, &big), &log);
        if r.writer.is_none() {
            break;
        }
        s += 1;
    }
    let line = r.finish(&log).expect("finish");
    let bytes = std::fs::metadata(&path).expect("file").len();
    assert!(bytes <= 1_000_000, "{bytes}");
    assert!(bytes > 990_000, "{bytes}");
    let t = read(&path);
    assert_eq!(t.frames.len() as u64, r.stats.frames);
    assert!(
        line.ends_with("; stopped at the size limit of 1 MB"),
        "{line}"
    );
}

#[test]
fn an_existing_file_is_never_overwritten() {
    let dir = TestDir::new("record-exists");
    let path = dir.join("run.ptrace");
    std::fs::write(&path, b"keep").expect("write");
    let args = RecordArgs {
        path: path.clone(),
        max_bytes: u64::MAX,
        rotate: false,
    };
    let e = Recorder::create(&args, &test_header()).expect_err("exists");
    assert!(e.contains("already exists"), "{e}");
    assert_eq!(std::fs::read(&path).expect("read"), b"keep");
}

/// A junction needs no privilege; `mklink /J` is a cmd built-in, run from System32.
#[test]
fn a_folder_that_is_a_junction_is_refused() {
    let dir = TestDir::new("record-junction");
    let target = dir.join("target");
    std::fs::create_dir(&target).expect("target");
    let link = dir.join("link");
    let system = std::env::var_os("SystemRoot").expect("SystemRoot is set");
    let cmd = Path::new(&system).join("System32").join("cmd.exe");
    let status = std::process::Command::new(cmd)
        .args(["/d", "/c", "mklink", "/J"])
        .arg(&link)
        .arg(&target)
        .stdout(std::process::Stdio::null())
        .status()
        .expect("run mklink");
    assert!(status.success(), "mklink /J failed");
    let args = RecordArgs {
        path: link.join("run.ptrace"),
        max_bytes: u64::MAX,
        rotate: false,
    };
    let e = Recorder::create(&args, &test_header()).expect_err("junction");
    assert!(e.contains("reparse point"), "{e}");
    assert!(!target.join("run.ptrace").exists());
}

#[test]
fn a_dropped_recorder_still_ends_its_trace() {
    let dir = TestDir::new("record-drop");
    let (mut r, path) = recorder(&dir, u64::MAX);
    let log = crate::logging::null();
    for s in 0..10 {
        r.frame(&frame(1, s, &[10]), &log);
    }
    drop(r);
    assert_eq!(
        read(&path).frames.len(),
        5,
        "the frames outside the reorder window"
    );
}

#[test]
fn rotating_files_are_numbered_next_to_the_path_given() {
    let base = Path::new(r"C:\c\traces\capture-20261004T120000Z.ptrace");
    assert_eq!(
        part_path(base, 1),
        Path::new(r"C:\c\traces\capture-20261004T120000Z-001.ptrace")
    );
    assert_eq!(
        part_path(base, 1000),
        Path::new(r"C:\c\traces\capture-20261004T120000Z-1000.ptrace")
    );
    assert_eq!(
        part_path(Path::new(r"C:\c\run"), 7),
        Path::new(r"C:\c\run-007")
    );
}

/// A value that the store's quantisation (LSB 0.001 here) would change: the trace keeps its f64 bits.
fn fine(s: i64) -> f64 {
    0.1 + s as f64 * 1e-9
}

fn fine_frame(s: i64) -> GroupFrame {
    GroupFrame {
        group: GroupId(1),
        tick: at(s),
        samples: vec![(
            SeriesId(10),
            Sample {
                value: Some(fine(s)),
                flags: SampleFlags::NONE,
            },
        )],
    }
}

/// `--lossless`: at the size limit a file ends with its end record and the next one starts with the same header;
/// read in order, the files hold every frame once, with its exact f64 value.
#[test]
fn a_rotating_recording_continues_in_the_next_file() {
    let dir = TestDir::new("record-rotate");
    let base = dir.join("capture.ptrace");
    let header = test_header();
    let header_bytes = TraceWriter::new(Vec::new(), &header)
        .expect("header")
        .bytes_written();
    let args = RecordArgs {
        path: base.clone(),
        max_bytes: header_bytes + 400,
        rotate: true,
    };
    let mut r = Recorder::create(&args, &header).expect("create");
    let log = crate::logging::null();
    for s in 0..100 {
        r.frame(&fine_frame(s), &log);
    }
    let line = r.finish(&log).expect("finish");
    let mut frames = Vec::new();
    let mut part = 1;
    while part_path(&base, part).exists() {
        let path = part_path(&base, part);
        assert!(
            std::fs::metadata(&path).expect("file").len() <= args.max_bytes,
            "{}",
            path.display()
        );
        let t = read(&path);
        assert_eq!(t.header, header);
        frames.extend(t.frames);
        part += 1;
    }
    let files = part - 1;
    assert!(files >= 3, "{files} file(s)");
    assert!(
        !base.exists(),
        "the path given is only the base of the names"
    );
    let ticks: Vec<i64> = frames
        .iter()
        .map(|f| f.tick.micros() / 1_000_000 - T0)
        .collect();
    assert_eq!(ticks, (0..100).collect::<Vec<_>>());
    for (s, f) in frames.iter().enumerate() {
        let value = f.samples[0].1.value.expect("value");
        assert_eq!(value.to_bits(), fine(s as i64).to_bits(), "tick {s}");
    }
    assert!(
        line.contains(&format!("written to {files} file(s), ")),
        "{line}"
    );
}

/// The file is flushed every FLUSH_US of trace time, so a killed host leaves the frames up to the last flush
/// readable.
#[test]
fn the_file_is_flushed_every_ten_seconds_of_trace_time() {
    let dir = TestDir::new("record-flush");
    let (mut r, path) = recorder(&dir, u64::MAX);
    let log = crate::logging::null();
    for s in 0..=30 {
        r.frame(&fine_frame(s), &log);
    }
    // Frames up to tick 25 left the reordering window; the flushes came after the frames of ticks 0, 10 and 20.
    let bytes = std::fs::read(&path).expect("read");
    let mut reader = perfy_replay::trace::TraceReader::new(bytes.as_slice()).expect("header");
    let mut seen = 0;
    while let Ok(Some(_)) = reader.next_frame() {
        seen += 1;
    }
    assert_eq!(seen, 21);
    drop(r);
}
