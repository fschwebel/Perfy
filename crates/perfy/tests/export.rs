//! `perfy export` end to end (M10): a console host replays the F2 compile fixture (400 s, written with the
//! reference machine's series by `perfy_analyze::synth`), a second console host serves the stored data on a
//! test pipe, and `perfy export` writes the window as CSV. The values are those of the fixture, the label
//! series carry their names, entities carry no serial number, and an existing output file is never replaced.
//! The window crosses a 2 h boundary of UTC, where the export cuts its requests (item 506), and the export of every
//! series asks them in groups of 64.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

#[path = "../../perfy-analyze/tests/common/mod.rs"]
#[allow(dead_code, unused_imports, clippy::all)]
mod fixture_common;

use common::TempDir;
use perfy_model::time::Timestamp;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

fn collector_exe() -> PathBuf {
    perfy_testkit::built_artifact(
        "perfy-collector.exe",
        "build the workspace first (cargo build -p perfy-collector)",
    )
}

/// The F2 fixture as a trace of the reference machine starting at `t0` (whole seconds, UTC).
fn f2_trace(path: &Path, t0: i64) {
    use perfy_analyze::synth::{self, Synth};
    use perfy_model::frame::{GroupFrame, GroupId, Sample, SampleFlags};
    use perfy_model::identity::SeriesId;
    use perfy_model::process::{Activity, ProcessSection};
    use perfy_replay::trace::{Origin, TraceGroup, TraceHeader, TraceSeries, TraceWriter};
    let group = GroupId(1);
    let series: Vec<TraceSeries> = synth::reference_series()
        .into_iter()
        .enumerate()
        .map(|(i, desc)| TraceSeries {
            id: SeriesId(u32::try_from(i).expect("ids") + 1),
            group,
            desc,
        })
        .collect();
    let ids: std::collections::HashMap<_, _> =
        series.iter().map(|s| (s.desc.key.clone(), s.id)).collect();
    let header = TraceHeader {
        origin: Origin::Synthetic,
        note: "perfy export test: the F2 compile fixture".to_owned(),
        groups: vec![TraceGroup::new(group, 1_000_000).expect("group")],
        series,
    };
    let file = std::fs::File::create(path).expect("trace file");
    let mut w = TraceWriter::new(std::io::BufWriter::new(file), &header).expect("header");
    let mut s = Synth::new();
    for mut i in fixture_common::traces::f2() {
        i.t = Timestamp::from_micros(i.t.micros() + t0 * 1_000_000);
        let mut samples: Vec<(SeriesId, Sample)> = s
            .values(&i)
            .into_iter()
            .filter_map(|(k, v)| {
                Some((
                    *ids.get(&k)?,
                    Sample {
                        value: v,
                        flags: SampleFlags::NONE,
                    },
                ))
            })
            .collect();
        samples.sort_by_key(|(id, _)| *id);
        let section = synth::process_tick(&i).map(|data| ProcessSection {
            group,
            tick: i.t,
            activity: Activity::Unknown,
            data,
        });
        w.write_entry(
            &GroupFrame {
                group,
                tick: i.t,
                samples,
            },
            section.as_ref(),
        )
        .expect("entry");
    }
    w.finish().expect("trace end").flush().expect("flush");
}

/// Waits for a stdout line of `child` containing `text`.
fn wait_for(child: &mut std::process::Child, text: &str, limit: Duration) {
    let stdout = child.stdout.take().expect("stdout");
    let (send, lines) = std::sync::mpsc::channel::<String>();
    std::thread::spawn(move || {
        for line in BufReader::new(stdout).lines().map_while(Result::ok) {
            let _ = send.send(line);
        }
    });
    let deadline = Instant::now() + limit;
    loop {
        match lines.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
            Ok(l) if l.contains(text) => return,
            Ok(_) => {}
            Err(_) => {
                let _ = child.kill();
                panic!("no line with {text:?}");
            }
        }
    }
}

/// The store's raw blocks: 4 hours.
const BLOCK_S: i64 = 4 * 3600;

/// Waits until the serving host has sealed the replayed stage rows (it does so within a second of its start for
/// a block that has ended). A query that overlaps that seal can read the same ticks from the stage replay and
/// from the new block, and the store refuses them as "items are not in time order" (`StoreView` reads the
/// stage rows and the blocks in two SQLite snapshots; found by this test, reported for perfy-store).
fn wait_for_seal(data: &Path) {
    let deadline = Instant::now() + Duration::from_secs(60);
    loop {
        let out = Command::new(collector_exe())
            .arg("query")
            .arg("--data-dir")
            .arg(data)
            .arg("stats")
            .output()
            .expect("query stats");
        let text = String::from_utf8_lossy(&out.stdout);
        let stage = text.lines().find(|l| l.starts_with("stage"));
        if stage.is_some_and(|l| l.split_whitespace().nth(1) == Some("0")) {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "the stage rows were not sealed: {stage:?}"
        );
        std::thread::sleep(Duration::from_millis(200));
    }
}

fn utc(t: i64) -> String {
    perfy_analyze::advice::date::utc_text(Timestamp::from_secs(t))
}

/// One CSV row (the export quotes no field of these series).
struct Row {
    utc: String,
    metric: String,
    entity: String,
    source: String,
    unit: String,
    value: f64,
    text: String,
}

fn rows(csv: &str) -> Vec<Row> {
    csv.lines()
        .skip(1)
        .map(|l| {
            let f: Vec<&str> = l.split(',').collect();
            assert_eq!(f.len(), 7, "{l}");
            Row {
                utc: f[0].to_owned(),
                metric: f[1].to_owned(),
                entity: f[2].to_owned(),
                source: f[3].to_owned(),
                unit: f[4].to_owned(),
                value: f[5].parse().unwrap_or_else(|_| panic!("value of {l}")),
                text: f[6].to_owned(),
            }
        })
        .collect()
}

/// The seconds of the `label.state` rows, in the order of the CSV.
fn state_seconds(rows: &[Row]) -> Vec<&str> {
    rows.iter()
        .filter(|r| r.metric == "label.state")
        .map(|r| r.utc.as_str())
        .collect()
}

#[test]
fn os_the_replayed_f2_window_exports_its_values_and_labels_as_csv() {
    let dir = TempDir::new("export");
    // 200 s before the middle of the previous 4-hour block, so that the 400 s cross its 2 h boundary, where the
    // export cuts its requests: well within the 30 days of raw data, and in a block that has ended, so the serving
    // host seals it at start (see `wait_for_seal`).
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("clock")
        .as_secs();
    let t0 = i64::try_from(now).expect("seconds") / BLOCK_S * BLOCK_S - BLOCK_S + 7_200 - 200;
    let trace = dir.0.join("f2.ptrace");
    f2_trace(&trace, t0);
    let data = dir.0.join("data");
    let replay = Command::new(collector_exe())
        .arg("--console")
        .arg("--data-dir")
        .arg(&data)
        .arg("--source")
        .arg(format!("replay:{}", trace.display()))
        .args(["--replay-speed", "max", "--interval-s", "3600"])
        .stdin(Stdio::null())
        .output()
        .expect("the replay runs");
    assert!(
        replay.status.success(),
        "{}",
        String::from_utf8_lossy(&replay.stderr)
    );
    let name = perfy_ipc::name::test_name();
    let mut host = Command::new(collector_exe())
        .arg("--console")
        .arg("--data-dir")
        .arg(&data)
        .args(["--pipe", &name, "--source", "none", "--interval-s", "3600"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .expect("the collector starts");
    wait_for(&mut host, "listening", Duration::from_secs(30));
    wait_for_seal(&data);
    let out = dir.0.join("f2.csv");
    let out_text = out.to_str().expect("UTF-8 path").to_owned();
    let export = |extra: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_perfy"))
            .args(["export", "--pipe", &name])
            .args(["--from", &utc(t0), "--to", &utc(t0 + 400)])
            .args(extra)
            .output()
            .expect("perfy starts")
    };
    let first = export(&[
        "--metric",
        "cpu.ppt",
        "--metric",
        "label.*",
        "--metric",
        "disk.busy",
        "--out",
        &out_text,
    ]);
    let again = export(&["--metric", "cpu.ppt", "--out", &out_text]);
    let all = export(&["--metric", "cpu.ppt"]);
    let every = export(&[]);
    if let Some(stdin) = host.stdin.as_mut() {
        let _ = writeln!(stdin, "q");
    }
    let _ = host.wait();
    assert!(
        first.status.success(),
        "{}",
        String::from_utf8_lossy(&first.stderr)
    );
    let csv = std::fs::read_to_string(&out).expect("the CSV");
    assert_eq!(
        csv.lines().next(),
        Some("utc,metric,entity,source,unit,value,text")
    );
    let rows = rows(&csv);
    // The fixture's SDK PPT: 160 W from second 30 to 329 of the build.
    let ppt: Vec<&Row> = rows.iter().filter(|r| r.metric == "cpu.ppt").collect();
    assert!(!ppt.is_empty(), "no cpu.ppt row");
    for r in &ppt {
        assert_eq!(r.entity, "cpu/pkg0");
        assert_eq!(r.unit, "W");
    }
    for s in 30..330 {
        let at = utc(t0 + s);
        let r = ppt
            .iter()
            .find(|r| r.utc == at)
            .unwrap_or_else(|| panic!("no cpu.ppt row at {at}"));
        assert_eq!(r.value, 160.0, "{at}");
    }
    // Every second has a stored state, and its code is named.
    let states: Vec<&Row> = rows.iter().filter(|r| r.metric == "label.state").collect();
    assert_eq!(states.len(), 400, "one label.state row per second");
    for r in &states {
        let expected = match r.value as u8 {
            1 => "IDLE",
            2 => "LIMITED",
            3 => "UNCONSTRAINED",
            4 => "CAPPED",
            other => panic!("state code {other}"),
        };
        assert_eq!(r.text, expected);
    }
    assert!(
        rows.iter()
            .any(|r| r.metric == "label.role.cpu_all" && r.text == "dominant"),
        "CPU_ALL dominates the build"
    );
    // Disks by model only: the fixture's serials (0 and 1) never appear.
    let disks: std::collections::BTreeSet<&str> = rows
        .iter()
        .filter(|r| r.metric == "disk.busy")
        .map(|r| r.entity.as_str())
        .collect();
    assert_eq!(
        disks.into_iter().collect::<Vec<_>>(),
        ["disk/A Fixture NVMe", "disk/B Fixture HDD"]
    );
    // Rows are in time order.
    assert!(rows.windows(2).all(|w| w[0].utc <= w[1].utc));
    // An existing file is never replaced; standard output works without --out.
    assert!(
        !again.status.success(),
        "the second export replaced the file"
    );
    assert_eq!(std::fs::read_to_string(&out).expect("the CSV"), csv);
    assert!(all.status.success());
    let stdout = String::from_utf8(all.stdout).expect("UTF-8");
    assert_eq!(stdout.lines().count(), 1 + ppt.len());
    // Item 506: every series, more than the 64 of one request, across the 2 h cut: each second of the state once,
    // and the rows in time order.
    assert!(
        every.status.success(),
        "{}",
        String::from_utf8_lossy(&every.stderr)
    );
    let csv = String::from_utf8(every.stdout).expect("UTF-8");
    let every = self::rows(&csv);
    let series: std::collections::BTreeSet<(&str, &str, &str)> = every
        .iter()
        .map(|r| (r.metric.as_str(), r.entity.as_str(), r.source.as_str()))
        .collect();
    assert!(series.len() > 64, "{} series", series.len());
    let seconds: Vec<String> = (0..400).map(|s| utc(t0 + s)).collect();
    assert_eq!(state_seconds(&every), seconds);
    assert!(every.windows(2).all(|w| w[0].utc <= w[1].utc));
}
