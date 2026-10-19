use super::*;
use crate::cli::{ConsoleArgs, Source};
use crate::host::HostCommand;
use perfy_collect::provider::{Cadence, FrameWriter, Lane, Provider, ProviderError, TickCtx};
use perfy_model::identity::{EntityKey, MetricName, SeriesDesc, SeriesKey, SeriesKind, SourceName};
use perfy_model::units::{Resolution, Unit};
use perfy_replay::trace::Trace;
use perfy_testkit::TestDir;
use std::sync::mpsc;
use std::time::Instant;

/// 2026-10-04T12:00:00Z.
const T0: i64 = 1_791_115_200;

fn at(s: i64) -> Timestamp {
    Timestamp::from_secs(T0 + s)
}

fn lossless() -> LosslessArgs {
    LosslessArgs::with_max_gb(DEFAULT_LOSSLESS_MAX_GB)
}

fn seen() -> Observed {
    Observed {
        now: at(0),
        stop_file: false,
        available: Some(500_000_000_000),
        data_bytes: Some(1_000_000),
    }
}

#[test]
fn nothing_ends_a_run_without_a_reason() {
    assert_eq!(check(&CaptureArgs::default(), &seen()), None);
    let all = CaptureArgs {
        lossless: Some(lossless()),
        until: Some(at(60)),
        min_free_bytes: Some(10_000_000_000),
    };
    assert_eq!(check(&all, &seen()), None);
}

#[test]
fn the_stop_file_and_the_end_time_are_planned_ends() {
    let until = CaptureArgs {
        until: Some(at(60)),
        ..CaptureArgs::default()
    };
    let stop = Observed {
        stop_file: true,
        ..seen()
    };
    assert_eq!(check(&CaptureArgs::default(), &stop), Some(End::StopFile));
    let late = Observed {
        now: at(60),
        ..seen()
    };
    assert_eq!(check(&until, &late), Some(End::Deadline(at(60))));
    assert_eq!(
        check(
            &until,
            &Observed {
                now: at(59),
                ..seen()
            }
        ),
        None
    );
    assert!(End::StopFile.planned());
    assert!(End::Deadline(at(60)).planned());
}

#[test]
fn free_space_and_size_guards_are_not_planned_ends() {
    let args = CaptureArgs {
        lossless: Some(LosslessArgs {
            max_total_bytes: 2_000_000,
            file_bytes: 1_000,
        }),
        until: None,
        min_free_bytes: Some(10_000_000_000),
    };
    let low = Observed {
        available: Some(9_999_999_999),
        ..seen()
    };
    let low_end = check(&args, &low).expect("an end");
    assert_eq!(
        low_end,
        End::LowDisk {
            available: 9_999_999_999,
            min: 10_000_000_000
        }
    );
    assert!(!low_end.planned());
    let full = Observed {
        data_bytes: Some(2_000_000),
        ..seen()
    };
    let full_end = check(&args, &full).expect("an end");
    assert_eq!(
        full_end,
        End::CaptureFull {
            bytes: 2_000_000,
            max: 2_000_000
        }
    );
    assert!(!full_end.planned());
    // Not measured this time: no decision.
    let unmeasured = Observed {
        available: None,
        data_bytes: None,
        ..seen()
    };
    assert_eq!(check(&args, &unmeasured), None);
}

#[test]
fn the_stop_file_comes_first() {
    let args = CaptureArgs {
        lossless: Some(lossless()),
        until: Some(at(0)),
        min_free_bytes: Some(u64::MAX),
    };
    let everything = Observed {
        stop_file: true,
        data_bytes: Some(u64::MAX),
        ..seen()
    };
    assert_eq!(check(&args, &everything), Some(End::StopFile));
}

#[test]
fn ends_are_described_with_their_numbers() {
    let dir = Path::new(r"C:\capture\data");
    assert_eq!(
        End::StopFile.describe(dir),
        r"the stop file C:\capture\data\stop exists (delete it to run again)"
    );
    assert_eq!(
        End::Deadline(at(0)).describe(dir),
        "the end time 2026-10-04T12:00:00Z has come"
    );
    assert_eq!(
        End::LowDisk {
            available: 9_950_000_000,
            min: 20_000_000_000
        }
        .describe(dir),
        "9.9 GB free on the volume of the data directory, under --min-free-gb 20.0"
    );
    assert_eq!(
        End::CaptureFull { bytes: 1, max: 1 }.reason(),
        "capture size limit reached"
    );
}

#[test]
fn trace_names_carry_the_start_second() {
    let start = at(0).checked_add_micros(123_456).expect("time");
    assert_eq!(stamp(start), "20261004T120000Z");
    let r = record_args(Path::new(r"C:\d"), &lossless(), start);
    assert_eq!(
        r.path,
        Path::new(r"C:\d\traces\capture-20261004T120000Z.ptrace")
    );
    assert_eq!(r.max_bytes, LOSSLESS_FILE_MB * 1_000_000);
    assert!(r.rotate);
}

#[test]
fn the_data_directory_size_counts_files_one_level_deep() {
    let dir = TestDir::new("capture-size");
    let data = dir.join("data");
    std::fs::create_dir_all(data.join("traces").join("deeper")).expect("folders");
    std::fs::write(data.join("perfy.db"), [0u8; 100]).expect("db");
    std::fs::write(data.join("traces").join("a.ptrace"), [0u8; 20]).expect("trace");
    std::fs::write(data.join("traces").join("deeper").join("x"), [0u8; 7]).expect("deeper");
    assert_eq!(data_bytes(&data), 120);
    assert_eq!(data_bytes(&dir.join("missing")), 0);
}

#[test]
fn run_log_lines_are_appended_with_safe_values() {
    let dir = TestDir::new("capture-runlog");
    let runs = RunLog::open(dir.path()).expect("open");
    runs.append("start", at(0), &[("pid", "42".to_owned())])
        .expect("append");
    runs.append(
        "stop",
        at(5),
        &[
            ("reason", "stop requested".to_owned()),
            ("x", "a\u{1b}[31mb".to_owned()),
        ],
    )
    .expect("append");
    let text = std::fs::read_to_string(dir.join(TRACES_DIR).join(RUNS_FILE)).expect("read");
    let lines: Vec<&str> = text.lines().collect();
    assert_eq!(lines[0], "start 2026-10-04T12:00:00Z pid=42");
    assert!(
        lines[1].starts_with("stop 2026-10-04T12:00:05Z reason=stop_requested x="),
        "{}",
        lines[1]
    );
    assert!(
        !lines[1].contains('\u{1b}'),
        "control characters are escaped"
    );
    assert_eq!(lines.len(), 2);
}

/// A junction needs no privilege; `mklink /J` is a cmd built-in, run from System32.
#[test]
fn a_traces_folder_that_is_a_junction_is_refused() {
    let dir = TestDir::new("capture-junction");
    let target = dir.join("elsewhere");
    std::fs::create_dir(&target).expect("target");
    let system = std::env::var_os("SystemRoot").expect("SystemRoot is set");
    let cmd = Path::new(&system).join("System32").join("cmd.exe");
    let status = std::process::Command::new(cmd)
        .args(["/d", "/c", "mklink", "/J"])
        .arg(dir.join(TRACES_DIR))
        .arg(&target)
        .stdout(std::process::Stdio::null())
        .status()
        .expect("run mklink");
    assert!(status.success(), "mklink /J failed");
    let e = RunLog::open(dir.path()).err().expect("refused");
    assert!(e.contains("reparse point"), "{e}");
}

#[test]
fn a_second_lock_on_the_same_data_directory_is_refused() {
    let dir = TestDir::new("capture-lock");
    let first = lock(dir.path()).expect("first lock");
    let e = lock(dir.path()).expect_err("second lock");
    assert!(e.contains("in use by another host or command"), "{e}");
    drop(first);
    lock(dir.path()).expect("the lock ends with the handle");
}

// Host-level behaviour: the console host with a test provider.

/// One series at 1 Hz whose values are not multiples of the stored resolution (0.001).
struct Fine;

/// The value of tick `secs`: the store rounds it to 0.001, the trace keeps every bit.
fn fine(secs: i64) -> f64 {
    0.123_456_789 + secs as f64 * 1e-7
}

impl Provider for Fine {
    fn source(&self) -> &str {
        "capture-test"
    }

    fn describe(&self) -> Vec<SeriesDesc> {
        vec![SeriesDesc {
            key: SeriesKey {
                metric: MetricName::new("test.fine").expect("metric"),
                entity: EntityKey::system(),
                source: SourceName::new("capture-test").expect("source"),
            },
            unit: Unit::Ratio,
            kind: SeriesKind::Gauge,
            resolution: Resolution::new(0.001).expect("lsb"),
            counter_bits: None,
        }]
    }

    fn cadence(&self) -> Cadence {
        Cadence {
            period_us: 1_000_000,
            lane: Lane::Fast,
        }
    }

    fn sample(&mut self, ctx: &TickCtx, out: &mut FrameWriter) -> Result<(), ProviderError> {
        out.put(0, fine(ctx.tick.micros().div_euclid(1_000_000)));
        Ok(())
    }
}

fn console(dir: &TestDir, capture: CaptureArgs) -> ConsoleArgs {
    ConsoleArgs {
        data_dir: dir.join("data"),
        pipe: None,
        source: Source::None,
        interval_s: 3600,
        duration_s: Some(120),
        record: None,
        broker_pipe: None,
        capture,
        frame_target: None,
    }
}

/// Runs the host until `stop` returns true; returns its result and output.
fn run_host(args: &ConsoleArgs, stop: &dyn Fn() -> bool) -> (Result<(), String>, String) {
    let mut out = Vec::new();
    let (_keep, commands) = mpsc::channel::<HostCommand>();
    let result = crate::host::run(
        args,
        vec![Box::new(Fine)],
        stop,
        &commands,
        &mut out,
        &crate::logging::null(),
    );
    (result, String::from_utf8(out).expect("UTF-8"))
}

fn traces(data: &Path) -> Vec<PathBuf> {
    let mut found: Vec<PathBuf> = std::fs::read_dir(data.join(TRACES_DIR))
        .expect("traces folder")
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|x| x == "ptrace"))
        .collect();
    found.sort();
    found
}

/// `--lossless`: the trace holds the exact f64 value of every tick the store rounds, and runs.txt records the
/// start (version, executable hash, trace name) and the stop.
#[test]
fn os_lossless_keeps_the_exact_values_in_a_rotating_trace_and_logs_the_run() {
    let dir = TestDir::new("capture-lossless");
    let args = console(
        &dir,
        CaptureArgs {
            lossless: Some(lossless()),
            ..CaptureArgs::default()
        },
    );
    let (result, out) = run_host(
        &args,
        &crate::host::tests::stop_after_loop_start(Duration::from_secs(4)),
    );
    result.expect("host runs");
    assert!(out.contains("written to 1 file(s), "), "{out}");
    let data = dir.join("data");
    let files = traces(&data);
    assert_eq!(files.len(), 1, "{files:?}");
    let name = files[0]
        .file_name()
        .expect("name")
        .to_string_lossy()
        .into_owned();
    assert!(
        name.starts_with("capture-") && name.ends_with("Z-001.ptrace"),
        "{name}"
    );
    let trace =
        Trace::from_bytes(&std::fs::read(&files[0]).expect("read")).expect("a complete trace");
    assert!(
        trace.header.note.ends_with(", lossless capture"),
        "{}",
        trace.header.note
    );
    assert!(trace.frames.len() >= 2, "{} frame(s)", trace.frames.len());
    for f in &trace.frames {
        let secs = f.tick.micros().div_euclid(1_000_000);
        let value = f.samples[0].1.value.expect("value");
        assert_eq!(value.to_bits(), fine(secs).to_bits(), "tick {secs}");
        assert!(
            (value * 1000.0 - (value * 1000.0).round()).abs() > 1e-6,
            "the value is not on the store's grid"
        );
    }
    let runs = std::fs::read_to_string(data.join(TRACES_DIR).join(RUNS_FILE)).expect("runs.txt");
    let lines: Vec<&str> = runs.lines().collect();
    assert_eq!(lines.len(), 2, "{runs}");
    assert!(lines[0].starts_with("start "), "{runs}");
    assert!(lines[0].contains(&format!(" trace={name}")), "{runs}");
    assert!(lines[0].contains(" exe_sha256="), "{runs}");
    assert!(!lines[0].contains("unknown("), "{runs}");
    assert!(lines[1].starts_with("stop "), "{runs}");
    assert!(lines[1].contains(" reason=stop_requested "), "{runs}");
}

/// The stop file stops a running host cleanly; while it exists, a new start exits at once (Ok: code 0) and
/// creates no database.
#[test]
fn os_the_stop_file_stops_the_host_and_keeps_it_stopped() {
    let dir = TestDir::new("capture-stopfile");
    let args = console(
        &dir,
        CaptureArgs {
            lossless: Some(lossless()),
            ..CaptureArgs::default()
        },
    );
    let data = dir.join("data");
    let stop_path = data.join(STOP_FILE);
    let start = Instant::now();
    let planted = std::cell::Cell::new(false);
    // The stop closure plants the stop file after 3 s and gives up (test failure) after 60 s.
    let (result, out) = run_host(&args, &|| {
        if !planted.get() && start.elapsed() >= Duration::from_secs(3) {
            std::fs::write(&stop_path, b"").expect("stop file");
            planted.set(true);
        }
        start.elapsed() >= Duration::from_secs(60)
    });
    result.expect("a planned end");
    assert!(out.contains("stopped (stop file)"), "{out}");
    assert!(
        start.elapsed() < Duration::from_secs(10),
        "{:?}",
        start.elapsed()
    );
    std::fs::remove_file(data.join(crate::datadir::DB_FILE)).expect("database of the first run");
    let (again, out) = run_host(&args, &|| true);
    again.expect("a planned end");
    assert!(out.contains("not started: the stop file"), "{out}");
    assert!(!data.join(crate::datadir::DB_FILE).exists(), "no database");
    let runs = std::fs::read_to_string(data.join(TRACES_DIR).join(RUNS_FILE)).expect("runs.txt");
    assert!(
        runs.lines()
            .last()
            .is_some_and(|l| l.starts_with("refused ") && l.ends_with(" reason=stop_file")),
        "{runs}"
    );
}

/// `--until`: a past end time exits at once; a near one stops the running host.
#[test]
fn os_the_end_time_stops_the_host_and_a_later_start_does_nothing() {
    let dir = TestDir::new("capture-until");
    let now = crate::format::utc_now();
    let past = console(
        &dir,
        CaptureArgs {
            until: now.checked_add_micros(-1_000_000),
            ..CaptureArgs::default()
        },
    );
    let (result, out) = run_host(&past, &|| true);
    result.expect("a planned end");
    assert!(out.contains("not started: the end time"), "{out}");
    assert!(!dir.join("data").join(crate::datadir::DB_FILE).exists());
    let soon = console(
        &dir,
        CaptureArgs {
            until: now.checked_add_micros(4_000_000),
            ..CaptureArgs::default()
        },
    );
    let start = Instant::now();
    let (result, out) = run_host(&soon, &move || start.elapsed() >= Duration::from_secs(60));
    result.expect("a planned end");
    assert!(out.contains("stopped (end time reached)"), "{out}");
}

#[test]
fn a_second_host_on_a_data_directory_in_use_is_refused() {
    let dir = TestDir::new("capture-inuse");
    let data = dir.join("data");
    std::fs::create_dir_all(&data).expect("data");
    let _held = lock(&data).expect("lock");
    let (result, _) = run_host(&console(&dir, CaptureArgs::default()), &|| true);
    let e = result.expect_err("refused");
    assert!(e.contains("in use by another host or command"), "{e}");
}

#[test]
fn os_the_guards_refuse_to_start_with_an_error() {
    let dir = TestDir::new("capture-guards");
    let low = console(
        &dir,
        CaptureArgs {
            min_free_bytes: Some(u64::MAX),
            ..CaptureArgs::default()
        },
    );
    let e = run_host(&low, &|| true).0.expect_err("refused");
    assert!(
        e.contains("not started: ") && e.contains("under --min-free-gb"),
        "{e}"
    );
    std::fs::write(dir.join("data").join("filler"), [0u8; 64]).expect("filler");
    let full = console(
        &dir,
        CaptureArgs {
            lossless: Some(LosslessArgs {
                max_total_bytes: 64,
                file_bytes: 1_000_000,
            }),
            ..CaptureArgs::default()
        },
    );
    let e = run_host(&full, &|| true).0.expect_err("refused");
    assert!(e.contains("at or over --lossless-max-gb"), "{e}");
}
