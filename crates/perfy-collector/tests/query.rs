//! The `query` subcommands against a database filled through the store's own APIs: catalogue, latest
//! samples (sealed and staged), history from the tiered query, top processes, efficiency statistics, and
//! their errors.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use perfy_model::frame::{GroupFrame, GroupId, Sample, SampleFlags};
use perfy_model::identity::{
    EntityKey, MetricName, SeriesDesc, SeriesId, SeriesKey, SeriesKind, SourceName,
};
use perfy_model::process::{Activity, OtherBucket, ProcessRow, ProcessSection, ProcessTick};
use perfy_model::time::Timestamp;
use perfy_model::units::{Resolution, Unit};
use perfy_store::db::{Access, open};
use perfy_store::event::Event;
use perfy_store::writer::{StagePolicy, Writer};
use perfy_testkit::TestDir;
use std::path::Path;
use std::process::{Command, Output};

/// Commits on `w`'s connection no longer wait for the disk (`synchronous=OFF` in place of the store's `FULL`): this
/// test checks what the store holds, not its durability (BC-3334). The rows and what a reader sees stay the same.
fn no_flush(w: &Writer) {
    w.connection()
        .pragma_update(None, "synchronous", "OFF")
        .expect("synchronous");
}

/// 2026-10-04T07:50:00Z: the fixture crosses the 08:00 block boundary, so it holds a sealed block and
/// staged samples.
const START_S: i64 = 1_791_100_200;
/// Ticks of the fixture (1 Hz): 07:50:00 to 08:09:59.
const TICKS: i64 = 1200;
/// Ticks without a frame: 08:05:00 to 08:05:29.
const GAP: std::ops::Range<i64> = 900..930;
const MIB: f64 = 1_048_576.0;

/// A process row of the fixture: PID, CreateTime, parent PID, image, CPU time (100 ns), private MiB, I/O
/// bytes read.
fn process(
    pid: u64,
    create_time: i64,
    parent_pid: u64,
    image: &str,
    cpu: i64,
    private_mib: u64,
    read: u64,
) -> ProcessRow {
    ProcessRow {
        pid,
        create_time,
        parent_pid,
        image: std::sync::Arc::from(image),
        cpu_time: Some(cpu),
        working_set: (private_mib + 10) << 20,
        private_bytes: private_mib << 20,
        io_read_bytes: Some(read),
        io_write_bytes: Some(0),
        threads: 4,
        max_thread_busy: None,
        busiest_thread_id: None,
        saturated_threads: 0,
        gpu: None,
        session: None,
        in_run: false,
        run_render: false,
    }
}

/// The process rows of tick `i`: a build (cargo.exe and a rustc.exe restarted every two minutes) during the
/// first ten minutes, a browser holding memory, a service doing I/O, and the rest in the "other" bucket.
fn processes(i: i64) -> ProcessTick {
    let mut rows = vec![
        process(800, 1, 4, "svchost.exe", 156_250, 30, 2_000_000),
        process(2000, 2, 1500, "msedge.exe", 312_500, 1800, 0),
    ];
    if i < 600 {
        rows.push(process(1000, 3, 1500, "cargo.exe", 1_000_000, 200, 0));
        rows.push(process(
            1100 + (i / 120) as u64,
            10 + i / 120,
            1000,
            "rustc.exe",
            9_843_750,
            900,
            65_536,
        ));
    }
    ProcessTick {
        rows,
        other: OtherBucket {
            processes: 380,
            cpu_time: 2_000_000,
            private_bytes: 4 << 30,
            io_bytes: 0,
        },
        foreground: None,
    }
}

fn desc(metric: &str, entity: EntityKey, source: &str, unit: Unit, lsb: f64) -> SeriesDesc {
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

/// Fills `dir` with a database of five series in one 1 Hz group; returns the data directory.
fn fill(dir: &TestDir) -> &Path {
    let conn = open(&dir.join("perfy.db"), Access::ReadWrite).expect("open");
    let mut w = Writer::new(conn, StagePolicy::default());
    no_flush(&w);
    let g = GroupId(1);
    w.register_group(g, "fast", 1_000_000).expect("group");
    let t0 = Timestamp::from_secs(START_S);
    let mut reg = |d: SeriesDesc| {
        // The fixture names its series as the providers do (docs/design/metrics.md).
        perfy_model::metrics::check(&d).expect("catalogued series");
        w.register_series(&d, g, t0).expect("series")
    };
    let busy = reg(desc(
        "cpu.busy",
        EntityKey::cpu_package(0),
        "pdh-cpu",
        Unit::Ratio,
        0.001,
    ));
    let busy_ccd = reg(desc(
        "cpu.busy",
        EntityKey::cpu_ccd(0, 1),
        "pdh-cpu",
        Unit::Ratio,
        0.001,
    ));
    let temp = reg(desc(
        "cpu.tctl",
        EntityKey::cpu_package(0),
        "rmsdk",
        Unit::Celsius,
        0.125,
    ));
    let mem = reg(desc(
        "mem.used",
        EntityKey::memory(),
        "pdh-mem",
        Unit::Byte,
        MIB,
    ));
    let power = reg(desc(
        "cpu.power.package",
        EntityKey::cpu_package(0),
        "emi",
        Unit::Watt,
        0.1,
    ));
    // The machine slept during the gap: the collector recorded the Suspend after the last tick before it and
    // the Resume before the first tick after it.
    let sleep = (
        Timestamp::from_micros((START_S + GAP.start - 1) * 1_000_000 + 400_000),
        Timestamp::from_micros((START_S + GAP.end) * 1_000_000 - 300_000),
    );
    for i in 0..TICKS {
        if i == GAP.start {
            w.record(Event::Suspend { ts: sleep.0 });
        }
        if i == GAP.end {
            w.record(Event::Resume {
                ts: sleep.1,
                suspended_at: Some(sleep.0),
                assumed: false,
            });
        }
        if GAP.contains(&i) {
            continue;
        }
        let last = i == TICKS - 1;
        let sample = |v: f64| Sample {
            value: Some(v),
            flags: SampleFlags::NONE,
        };
        let samples: Vec<(SeriesId, Sample)> = vec![
            (busy, sample(0.25 + 0.5 * (i % 60) as f64 / 60.0)),
            (busy_ccd, sample(0.1)),
            (
                temp,
                if last {
                    Sample {
                        value: None,
                        flags: SampleFlags::SOURCE_ERROR,
                    }
                } else {
                    sample(40.0 + ((i / 60) % 10) as f64 * 1.5 + (i % 2) as f64 * 0.5)
                },
            ),
            (mem, sample(8.0 * 1024.0 * MIB + i as f64 * MIB)),
            (power, sample(50.0 + (i % 10) as f64 * 1.25)),
        ];
        let tick = Timestamp::from_secs(START_S + i);
        let section = ProcessSection {
            group: g,
            tick,
            activity: Activity::Unknown,
            data: processes(i),
        };
        w.accept_with_processes(
            &GroupFrame {
                group: g,
                tick,
                samples,
            },
            Some(&section),
        )
        .expect("accept");
    }
    w.stage().expect("stage the rest");
    dir.path()
}

fn run(dir: &Path, query: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_perfy-collector"))
        .arg("query")
        .arg("--data-dir")
        .arg(dir)
        .args(query)
        .output()
        .expect("the binary starts")
}

fn stdout_of(out: &Output) -> String {
    assert!(
        out.status.success(),
        "exit {:?}, stderr: {}",
        out.status.code(),
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout.clone()).expect("UTF-8 output")
}

fn golden(name: &str, actual: &str) {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("golden")
        .join(name);
    perfy_testkit::golden::assert_text(&path, actual);
}

#[test]
fn series_lists_the_catalogue() {
    let dir = TestDir::new("collector-query-series");
    golden("series.txt", &stdout_of(&run(fill(&dir), &["series"])));
}

/// The last tick (08:09:59) is in the stage rows, not sealed: the reader rebuilds the open block.
#[test]
fn now_prints_the_latest_sample_of_every_series() {
    let dir = TestDir::new("collector-query-now");
    golden("now.txt", &stdout_of(&run(fill(&dir), &["now"])));
}

/// 20 minutes across the sealed block, the staged samples and the 30 s gap.
#[test]
fn history_prints_columns_gaps_and_a_sparkline() {
    let dir = TestDir::new("collector-query-history");
    let out = run(
        fill(&dir),
        &[
            "history",
            "cpu.tctl",
            "--minutes",
            "20",
            "--end",
            "2026-10-04T08:10:00Z",
        ],
    );
    golden("history-temperature.txt", &stdout_of(&out));
}

/// The 20 minutes of the fixture by each resource: across the sealed block and the staged rows, with the
/// rustc.exe instances summed under one image.
#[test]
fn top_lists_the_processes_by_cpu_memory_and_io() {
    let dir = TestDir::new("collector-query-top");
    let path = fill(&dir);
    for (by, golden_name) in [
        ("cpu", "top-cpu.txt"),
        ("memory", "top-memory.txt"),
        ("io", "top-io.txt"),
    ] {
        let out = run(
            path,
            &[
                "top",
                "--by",
                by,
                "--minutes",
                "20",
                "--end",
                "2026-10-04T08:10:00Z",
            ],
        );
        golden(golden_name, &stdout_of(&out));
    }
    let out = run(
        path,
        &["top", "--minutes", "5", "--end", "2026-10-04T07:40:00Z"],
    );
    assert!(
        stdout_of(&out).contains("no process data in this range"),
        "a range before the data"
    );
}

/// BC-16: an image name with terminal escapes, a line break, bidi and zero-width characters prints as one
/// escaped row (the earlier `format::text` kept U+200B, U+FEFF and U+2028 and had no length cap).
#[test]
fn top_prints_hostile_image_names_escaped_on_one_line() {
    let dir = TestDir::new("collector-query-top-hostile");
    let conn = open(&dir.join("perfy.db"), Access::ReadWrite).expect("open");
    let mut w = Writer::new(conn, StagePolicy::default());
    no_flush(&w);
    let g = GroupId(1);
    w.register_group(g, "fast", 1_000_000).expect("group");
    let t0 = Timestamp::from_secs(START_S);
    let id = w
        .register_series(
            &desc(
                "cpu.busy",
                EntityKey::cpu_package(0),
                "pdh-cpu",
                Unit::Ratio,
                0.001,
            ),
            g,
            t0,
        )
        .expect("series");
    let hostile = format!(
        "a\u{1b}[2J\u{200b}b\u{feff}\u{202e}exe.txt\u{2028}\r\nFORGED{}",
        "x".repeat(400)
    );
    for i in 0..10 {
        let tick = Timestamp::from_secs(START_S + i);
        let mut data = processes(i);
        data.rows = vec![process(77, 1, 4, &hostile, 10_000_000, 64, 0)];
        let section = ProcessSection {
            group: g,
            tick,
            activity: Activity::Unknown,
            data,
        };
        let sample = Sample {
            value: Some(0.5),
            flags: SampleFlags::NONE,
        };
        w.accept_with_processes(
            &GroupFrame {
                group: g,
                tick,
                samples: vec![(id, sample)],
            },
            Some(&section),
        )
        .expect("accept");
    }
    w.stage().expect("stage");
    let out = stdout_of(&run(
        dir.path(),
        &["top", "--minutes", "1", "--end", "2026-10-04T07:50:30Z"],
    ));
    let row = out
        .lines()
        .find(|l| l.contains("a\\u{1b}[2J"))
        .unwrap_or_else(|| panic!("no escaped row: {out}"));
    assert!(
        row.contains(
            "a\\u{1b}[2J\\u{200b}b\\u{feff}\\u{202e}exe.txt\\u{2028}\\u{d}\\u{a}FORGEDxxx"
        ),
        "{row}"
    );
    assert!(
        row.contains('\u{2026}'),
        "the name is cut at 260 bytes: {row}"
    );
    assert!(!out.contains("\nFORGED"), "{out}");
    assert!(
        !out.chars()
            .any(|c| c != '\n' && perfy_model::sanitize::needs_escape(c)),
        "{out:?}"
    );
}

#[test]
fn history_of_an_ambiguous_metric_needs_an_entity() {
    let dir = TestDir::new("collector-query-ambiguous");
    let path = fill(&dir);
    let out = run(path, &["history", "cpu.busy"]);
    assert_eq!(out.status.code(), Some(1));
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("--entity: cpu/pkg0 (source pdh-cpu), cpu/pkg0/ccd1 (source pdh-cpu)"),
        "{stderr}"
    );
    let out = run(
        path,
        &[
            "history",
            "cpu.busy",
            "--entity",
            "cpu/pkg0",
            "--minutes",
            "1",
            "--end",
            "2026-10-04T08:00:00Z",
        ],
    );
    golden("history-busy-pkg0.txt", &stdout_of(&out));
}

#[test]
fn a_long_history_uses_the_rollup_tier() {
    let dir = TestDir::new("collector-query-rollup");
    let out = run(
        fill(&dir),
        &[
            "history",
            "mem.used",
            "--minutes",
            "525600",
            "--end",
            "2026-10-05T00:00:00Z",
        ],
    );
    let text = stdout_of(&out);
    assert!(
        text.contains(", tier 1-h rollups, 30 column(s) of 292 h\n"),
        "{text}"
    );
    assert!(text.contains("8.00 GiB"), "{text}");
}

#[test]
fn unknown_metrics_and_entities_are_errors() {
    let dir = TestDir::new("collector-query-unknown");
    let path = fill(&dir);
    let out = run(path, &["history", "gpu.util"]);
    assert_eq!(out.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&out.stderr).contains("no series has the metric \"gpu.util\""));
    let out = run(path, &["history", "mem.used", "--entity", "cpu/pkg0"]);
    assert_eq!(out.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&out.stderr).contains("entities: mem"));
}

#[test]
fn stats_prints_the_efficiency_statistics() {
    let dir = TestDir::new("collector-query-stats");
    golden("stats.txt", &stdout_of(&run(fill(&dir), &["stats"])));
}

/// Queries open the file read-only: they never create a database, and leave the file unchanged.
#[test]
fn queries_never_write() {
    let dir = TestDir::new("collector-query-readonly");
    let path = fill(&dir);
    let db = dir.join("perfy.db");
    let before = std::fs::read(&db).expect("read db");
    for q in ["series", "now", "stats"] {
        stdout_of(&run(path, &[q]));
    }
    assert_eq!(std::fs::read(&db).expect("read db"), before);

    let empty = TestDir::new("collector-query-empty");
    let out = run(empty.path(), &["now"]);
    assert_eq!(out.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&out.stderr).contains("holds no database"));
    assert!(!empty.join("perfy.db").exists());
}

#[test]
fn bad_data_directories_are_refused() {
    let dir = TestDir::new("collector-query-baddir");
    let out = run(&dir.join("missing"), &["now"]);
    assert_eq!(out.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&out.stderr).contains("does not exist"));
    let out = run(Path::new("relative"), &["now"]);
    assert_eq!(out.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&out.stderr).contains("absolute path"));
}

#[test]
fn a_foreign_file_is_refused() {
    let dir = TestDir::new("collector-query-foreign");
    std::fs::write(dir.join("perfy.db"), b"not a database at all, just text").expect("write");
    let out = run(dir.path(), &["series"]);
    assert_eq!(out.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&out.stderr).contains("cannot open the database"));
}

/// A stage row that cannot be replayed is skipped with a note; the other samples are still shown.
#[test]
fn a_broken_stage_row_is_skipped_with_a_note() {
    let dir = TestDir::new("collector-query-broken-stage");
    let path = fill(&dir);
    let conn = open(&dir.join("perfy.db"), Access::ReadWrite).expect("open");
    conn.execute(
        "INSERT INTO stage (t0, t1, data) VALUES (?1, ?1, ?2)",
        ((START_S + TICKS) * 1_000_000, vec![0xffu8; 12]),
    )
    .expect("insert a broken row");
    drop(conn);
    let now = stdout_of(&run(path, &["now"]));
    assert!(now.contains("74.2 %"), "{now}");
    assert!(
        now.ends_with("note: 1 stage row(s) could not be read and were skipped\n"),
        "{now}"
    );
}
