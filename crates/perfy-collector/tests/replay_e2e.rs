//! testing.md §5 and §7: the committed, scrubbed native trace `tests/fixtures/traces/` [`TRACE`] replayed through
//! the console host at maximum speed: the `query` outputs match their golden files, and the pipe server serves
//! exactly the trace's frames (in-process client) and the golden `client subscribe` listing, with the online
//! classifier's label frames between them (BC-310). Item 332: while the host serves the pipe after the replay, the
//! last label is the trace's last second, whatever ids the trace gives its groups, and the store already holds it.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use perfy_ipc::client::{Client, ExpectedOwner, ServerCheck, ServerPid};
use perfy_ipc::name::test_name;
use perfy_model::frame::{GroupFrame, GroupId};
use perfy_model::identity::{SeriesId, SeriesKey};
use perfy_replay::trace::Trace;
use perfy_testkit::TestDir;
use perfy_wire::ui::{CatalogReply, ClientKind, Push, Reply, Request, SeriesSelection};
use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

/// The committed trace (README row in `tests/fixtures/traces/README.md`).
const TRACE: &str = "e2e-native-20261004.ptrace";
/// One second after its last tick: the end of the query ranges.
const END: &str = "2026-10-04T08:27:23Z";
const WAIT: Duration = Duration::from_secs(10);

fn exe() -> Command {
    Command::new(env!("CARGO_BIN_EXE_perfy-collector"))
}

fn trace_path() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/fixtures/traces")
        .join(TRACE)
}

fn trace() -> Trace {
    Trace::from_bytes(&std::fs::read(trace_path()).expect("the committed trace")).expect("valid")
}

fn text(out: &Output) -> String {
    format!(
        "exit {:?}\n{}\n{}",
        out.status.code(),
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    )
}

fn golden(name: &str, actual: &str) {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("golden")
        .join(name);
    perfy_testkit::golden::assert_text(&path, actual);
}

fn query(data: &Path, args: &[&str]) -> String {
    let out = exe()
        .arg("query")
        .arg("--data-dir")
        .arg(data)
        .args(args)
        .output()
        .expect("the binary starts");
    assert!(out.status.success(), "{}", text(&out));
    String::from_utf8(out.stdout).expect("UTF-8")
}

/// The fixed end of the query ranges is one second after the trace's last tick.
#[test]
fn the_query_end_follows_the_committed_trace() {
    let t = trace();
    let last = t.frames.last().expect("frames").tick;
    let end = perfy_model::time::Timestamp::from_secs(1_791_102_443);
    assert_eq!(last.checked_add_micros(1_000_000), Some(end), "{END}");
}

#[test]
fn the_committed_trace_replays_into_the_query_goldens() {
    let dir = TestDir::new("collector-replay-goldens");
    let data = dir.join("data");
    let out = exe()
        .arg("--console")
        .arg("--data-dir")
        .arg(&data)
        .arg("--source")
        .arg(format!("replay:{}", trace_path().display()))
        .args(["--replay-speed", "max", "--interval-s", "3600"])
        .stdin(Stdio::null())
        .output()
        .expect("the binary starts");
    let all = text(&out);
    assert!(out.status.success(), "{all}");
    let t = trace();
    let n = t.frames.len();
    assert!(
        all.contains(&format!(
            "replay: {n} of {n} frame(s) read replayed, 0 skipped"
        )),
        "{all}"
    );
    golden("replay-series.txt", &query(&data, &["series"]));
    golden("replay-now.txt", &query(&data, &["now"]));
    golden(
        "replay-history-busy.txt",
        &query(
            &data,
            &[
                "history",
                "cpu.busy",
                "--entity",
                "cpu/pkg0",
                "--minutes",
                "2",
                "--end",
                END,
            ],
        ),
    );
    for by in ["cpu", "memory", "io"] {
        golden(
            &format!("replay-top-{by}.txt"),
            &query(&data, &["top", "--minutes", "2", "--by", by, "--end", END]),
        );
    }
}

/// A console host replaying the committed trace with a pipe.
struct Host {
    child: std::process::Child,
    lines: mpsc::Receiver<String>,
    name: String,
    _dir: TestDir,
}

impl Host {
    fn start() -> Host {
        Host::replaying(&trace_path(), TestDir::new("collector-replay-pipe"))
    }

    /// A console host replaying `trace` at maximum speed into a data directory in `dir`, with a pipe; returns once
    /// the replay finished (the host then serves the pipe until it is stopped).
    fn replaying(trace: &Path, dir: TestDir) -> Host {
        let name = test_name();
        let mut child = exe()
            .arg("--console")
            .arg("--data-dir")
            .arg(dir.join("data"))
            .args(["--pipe", &name, "--source"])
            .arg(format!("replay:{}", trace.display()))
            .args(["--replay-speed", "max", "--interval-s", "3600"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .expect("the binary starts");
        let stdout = child.stdout.take().expect("stdout");
        let (send, lines) = mpsc::channel();
        std::thread::spawn(move || {
            for line in BufReader::new(stdout).lines().map_while(Result::ok) {
                let _ = send.send(line);
            }
        });
        let host = Host {
            child,
            lines,
            name,
            _dir: dir,
        };
        host.expect_line("replay finished: the pipe is served until the host is stopped");
        host
    }

    /// A client of the host's pipe.
    fn connect(&self, kind: ClientKind) -> Client {
        let check = ServerCheck {
            owner: ExpectedOwner::CurrentUser,
            pid: ServerPid::Is(self.child.id()),
        };
        Client::connect(&self.name, &check, kind, WAIT).expect("client")
    }

    fn expect_line(&self, text: &str) {
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            match self.lines.recv_timeout(left) {
                Ok(line) if line.contains(text) => return,
                Ok(_) => {}
                Err(_) => panic!("no line with {text:?} from the console host"),
            }
        }
    }

    fn stop(mut self) {
        if let Some(stdin) = self.child.stdin.as_mut() {
            let _ = writeln!(stdin, "q");
        }
        let start = Instant::now();
        while self.child.try_wait().expect("try_wait").is_none() {
            assert!(start.elapsed() < WAIT, "the host did not stop");
            std::thread::sleep(Duration::from_millis(20));
        }
        self.expect_line("stopped (stop requested)");
    }
}

impl Drop for Host {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// A frame with its samples named by key, values bit for bit.
fn keyed(f: &GroupFrame, key: impl Fn(SeriesId) -> SeriesKey) -> String {
    let mut samples: Vec<String> = f
        .samples
        .iter()
        .map(|(id, s)| {
            format!(
                "{:?}={:?}/{:02x}",
                key(*id),
                s.value.map(f64::to_bits),
                s.flags.bits()
            )
        })
        .collect();
    samples.sort();
    format!("{} g{} {}", f.tick.micros(), f.group.0, samples.join(" "))
}

/// The stored group of the online classifier's label frames (`perfy_collect::groups::LABEL_GROUP`).
const LABEL_GROUP: u16 = 10;

/// Subscribes to every series and returns what the pipe serves: the replayed frames and the label frames. The
/// classifier may still be labelling the last seconds when the replay ends: reads until the `count` frames of the
/// trace are in and the pipe has been quiet for 2 s.
fn subscribed(c: &mut Client, count: usize) -> (Vec<GroupFrame>, Vec<GroupFrame>) {
    let Reply::Subscribed { .. } = c
        .request(Request::Subscribe(SeriesSelection::All), WAIT)
        .expect("subscribe")
    else {
        panic!("not subscribed");
    };
    let (mut frames, mut labels) = (Vec::new(), Vec::new());
    let deadline = Instant::now() + Duration::from_secs(30);
    let mut quiet_since = Instant::now();
    while Instant::now() < deadline
        && (frames.len() < count || quiet_since.elapsed() < Duration::from_secs(2))
    {
        match c.next_push(Duration::from_millis(200)).expect("push") {
            Some((_, Push::Frame(f))) if f.group.0 == LABEL_GROUP => {
                labels.push(f);
                quiet_since = Instant::now();
            }
            Some((_, Push::Frame(f))) => {
                frames.push(f);
                quiet_since = Instant::now();
            }
            Some((_, Push::Lagged { dropped })) => panic!("lagged by {dropped}"),
            None => {}
        }
    }
    (frames, labels)
}

/// The tick of the trace's last frame in its 1 s group(s), the one the online classifier analyses.
fn last_second(t: &Trace) -> Option<perfy_model::time::Timestamp> {
    t.frames
        .iter()
        .filter(|f| {
            t.header
                .group(f.group)
                .is_some_and(|g| g.grid.period_micros() == 1_000_000)
        })
        .map(|f| f.tick)
        .max()
}

/// The pipe's subscription serves the replayed frames from the live ring: exactly the trace's frames, in order,
/// and between them one label frame per second of the 1 s group (BC-310: the live label of UIR-08).
#[test]
fn os_the_pipe_serves_the_replayed_frames() {
    let t = trace();
    let host = Host::start();
    let mut c = host.connect(ClientKind::Cli);
    let Reply::Catalog(CatalogReply::Full { series, .. }) = c
        .request(Request::Catalog { epoch: 0 }, WAIT)
        .expect("catalog")
    else {
        panic!("no full catalogue");
    };
    let keys: BTreeMap<SeriesId, SeriesKey> =
        series.into_iter().map(|e| (e.id, e.desc.key)).collect();
    let (frames, labels) = subscribed(&mut c, t.frames.len());
    let served: Vec<String> = frames
        .iter()
        .map(|f| keyed(f, |id| keys[&id].clone()))
        .collect();
    let expected: Vec<String> = t
        .frames
        .iter()
        .map(|f| {
            keyed(f, |id| {
                t.header.series(id).expect("series").desc.key.clone()
            })
        })
        .collect();
    assert_eq!(served, expected);
    let seconds: Vec<i64> = t
        .frames
        .iter()
        .filter(|f| f.group.0 == 1)
        .map(|f| f.tick.micros())
        .collect();
    let labelled: Vec<i64> = labels.iter().map(|f| f.tick.micros()).collect();
    // LV-03: a second the idle gate cannot judge is unlabelled and pushes no label frame (this trace records CPU
    // busy time for the package only, which the classifier does not read), so the label frames are the trace's
    // judged seconds, in order. LV-SR-04: the list is exact (a golden of the labelled seconds, as offsets from the
    // trace's first second; `PERFY_BLESS=1` rewrites it), so a label frame lost for any other reason fails. DEC-224:
    // a label is settled with the two seconds after it; item 332: the trace's last second ends the classifier's
    // input, so the last two seconds are labelled with the samples that exist while the host serves the pipe on.
    assert!(
        labelled.iter().all(|t| seconds.contains(t)),
        "a label frame for a second of the trace only: {labelled:?}"
    );
    assert_eq!(
        labelled.last(),
        seconds.last(),
        "item 332: the trace's last second is labelled while the host serves the pipe"
    );
    let first = seconds.first().copied().unwrap_or_default();
    let offsets: String = labelled
        .iter()
        .map(|t| format!("{}\n", (t - first) / 1_000_000))
        .collect();
    perfy_testkit::golden::assert_text(
        &Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/golden/replay-e2e-labelled-seconds.txt"),
        &offsets,
    );
    let state = keys
        .iter()
        .find(|(_, k)| k.metric.as_str() == "label.state" && k.entity.as_str() == "sys")
        .map(|(id, _)| *id)
        .expect("label.state on sys");
    assert!(
        labels.iter().all(|f| f
            .samples
            .iter()
            .any(|(id, s)| *id == state && s.value.is_some())),
        "every label frame carries label.state"
    );

    // The listing of every frame in the ring, label frames left out (their place among the trace's frames
    // depends on the classifier thread's timing).
    let out = exe()
        .args(["client", "--pipe", &host.name, "subscribe"])
        .arg((t.frames.len() + labels.len()).to_string())
        .output()
        .expect("the binary starts");
    assert!(out.status.success(), "{}", text(&out));
    let listing = String::from_utf8(out.stdout).expect("UTF-8");
    let listing: String = listing
        .lines()
        .filter(|l| {
            !l.starts_with("subscription ") && !l.contains(&format!(" group {LABEL_GROUP}: "))
        })
        .map(|l| format!("{l}\n"))
        .collect();
    golden("replay-subscribe.txt", &listing);
    drop(c);
    host.stop();
}

/// UIR-39, UIR-40 (protocol 3): over a console-host pipe, `Processes` serves the rows of the trace's last process
/// tick with the time since the tick before; `Timeline` and `Explain` answer for the replayed range, and
/// `QuerySeriesMeans` returns the `QuerySeries` envelopes with means within each column; `QuerySeriesCoverage`
/// (protocol 6) the same with each series' period and each column's sample count.
#[test]
fn os_the_pipe_serves_process_rows_timeline_and_explain_of_the_replay() {
    use perfy_wire::timeline::{TimelinePer, TimelineRequest};
    use perfy_wire::ui::SeriesQuery;
    let t = trace();
    let host = Host::start();
    let mut c = host.connect(ClientKind::Ui);
    let Reply::Processes(Some(p)) = c.request(Request::Processes, WAIT).expect("processes") else {
        panic!("no process rows");
    };
    let mut sections: Vec<_> = t.processes.iter().filter(|s| s.group == p.group).collect();
    sections.sort_by_key(|s| s.tick);
    let last = sections.last().expect("the trace has process rows");
    let before = sections[sections.len() - 2];
    assert_eq!(p.tick, last.tick);
    assert_eq!(
        p.interval_us,
        u64::try_from(last.tick.micros_since(before.tick)).expect("positive")
    );
    let images = |rows: &[perfy_model::process::ProcessRow]| {
        let mut v: Vec<String> = rows.iter().map(|r| r.image.to_string()).collect();
        v.sort();
        v
    };
    assert_eq!(images(&p.data.rows), images(&last.data.rows));
    assert!(p.data.rows.iter().all(|r| r.session.is_none()));

    let first = t.frames.iter().map(|f| f.tick).min().expect("frames");
    let end = t.frames.iter().map(|f| f.tick).max().expect("frames");
    let to = perfy_model::time::Timestamp::from_micros(end.micros() + 1_000_000);
    for per in [TimelinePer::Second, TimelinePer::Minute] {
        let request = TimelineRequest {
            from: first,
            to,
            per,
            workload: None,
        };
        let reply = c
            .request(Request::Timeline(request), WAIT)
            .expect("timeline");
        let Reply::Timeline(tl) = reply else {
            panic!("not a timeline: {reply:?}");
        };
        assert!(tl.from <= first && tl.to >= to, "{per:?}");
    }
    match c.request(Request::Explain { at: end }, WAIT) {
        Ok(Reply::Explain(e)) => assert!(!e.lines.is_empty()),
        Err(perfy_ipc::client::ClientError::Server(e)) => {
            assert_eq!(e.code, perfy_wire::ui::ErrorCode::BadRequest, "{e:?}")
        }
        other => panic!("{other:?}"),
    }

    let Reply::Catalog(CatalogReply::Full { series, .. }) = c
        .request(Request::Catalog { epoch: 0 }, WAIT)
        .expect("catalog")
    else {
        panic!("no full catalogue");
    };
    let query = SeriesQuery {
        ids: series.iter().take(8).map(|e| e.id).collect(),
        from: first,
        to,
        px: 64,
    };
    // The writer commits the replay's last stage rows a few seconds after the replay ends: compare once two plain
    // queries around the means query agree.
    let plain = |c: &mut Client| {
        let Reply::SeriesData(d) = c
            .request(Request::QuerySeries(query.clone()), WAIT)
            .expect("query")
        else {
            panic!("no series data");
        };
        d
    };
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        let before = plain(&mut c);
        let Reply::SeriesMeans(means) = c
            .request(Request::QuerySeriesMeans(query.clone()), WAIT)
            .expect("means")
        else {
            panic!("no means");
        };
        // Protocol 6: the same envelopes and means with the sample counts.
        let Reply::SeriesCoverage(coverage) = c
            .request(Request::QuerySeriesCoverage(query.clone()), WAIT)
            .expect("coverage")
        else {
            panic!("no coverage");
        };
        let after = plain(&mut c);
        // Until the first stage commit both plain queries can be empty, and equal.
        let stored = before.series.iter().any(|e| !e.columns.is_empty());
        if before == after && stored {
            assert_eq!(coverage.clone().into_means(), means);
            let (data, m) = means.split();
            assert_eq!(data, before);
            assert!(m.iter().flatten().count() > 0, "the replay has values");
            let (_, _, counts) = coverage.split();
            assert!(counts.iter().all(|c| c.period_us > 0));
            assert!(counts.iter().flat_map(|c| &c.samples).all(|n| *n > 0));
            break;
        }
        assert!(
            Instant::now() < deadline,
            "the store kept changing or stayed empty"
        );
        std::thread::sleep(Duration::from_millis(500));
    }
    drop(c);
    host.stop();
}

/// Item 332 (BC-3416): while the host serves the pipe after the replay, the store has the labels of the trace's
/// last seconds: the per-second Timeline, which the pipe reads from the store, runs to the end of the trace's last
/// second. Without the writer's commit at the end of the classifier's input, they waited for the stop (the writer
/// commits a stage row once 5 s of ticks are pending, and a replay at maximum speed runs no maintenance after its
/// start, BC-2890).
#[test]
fn os_the_store_has_the_last_labels_while_the_host_serves_the_replay() {
    use perfy_wire::timeline::{TimelinePer, TimelineRequest};
    let t = trace();
    let first = t.frames.iter().map(|f| f.tick).min().expect("frames");
    let end = last_second(&t)
        .and_then(|s| s.checked_add_micros(1_000_000))
        .expect("a 1 s group");
    let host = Host::start();
    let mut c = host.connect(ClientKind::Ui);
    let mut stored_to = || {
        let request = TimelineRequest {
            from: first,
            to: end,
            per: TimelinePer::Second,
            workload: None,
        };
        let reply = c
            .request(Request::Timeline(request), WAIT)
            .expect("timeline");
        let Reply::Timeline(tl) = reply else {
            panic!("not a timeline: {reply:?}");
        };
        tl.runs.iter().map(|r| r.to).max()
    };
    let deadline = Instant::now() + Duration::from_secs(30);
    let mut seen = stored_to();
    while seen != Some(end) && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(200));
        seen = stored_to();
    }
    assert_eq!(
        seen,
        Some(end),
        "the stored labels run to the end of the trace's last second"
    );
    drop(c);
    host.stop();
}

/// `t` with its group ids changed by `to`; its groups, frames and process rows put back in the order the format
/// requires (group ids, then (tick, group id)).
fn renumbered(t: &Trace, to: impl Fn(GroupId) -> GroupId) -> Trace {
    let mut t = t.clone();
    for g in &mut t.header.groups {
        g.id = to(g.id);
    }
    t.header.groups.sort_by_key(|g| g.id);
    for s in &mut t.header.series {
        s.group = to(s.group);
    }
    for f in &mut t.frames {
        f.group = to(f.group);
    }
    t.frames.sort_by_key(|f| (f.tick, f.group));
    for p in &mut t.processes {
        p.group = to(p.group);
    }
    t.processes.sort_by_key(|p| (p.tick, p.group));
    t
}

/// Item 332 (BC-3417): a trace numbers its groups as it likes (its ids are local to it, sensors.md §14). With the
/// committed trace's 1 s group numbered 6 and its 10 min group, which has no frame, numbered 1, the trace's last
/// second still ends the classifier's input: the last label the pipe serves while the host serves it on is the
/// trace's last second (a lookup by the trace's own id 1 named no second, and the last two seconds waited for the
/// stop).
#[test]
fn os_the_last_second_is_labelled_whatever_ids_the_trace_gives_its_groups() {
    let original = trace();
    let groups: Vec<(u16, i64)> = original
        .header
        .groups
        .iter()
        .map(|g| (g.id.0, g.grid.period_micros()))
        .collect();
    assert_eq!(
        groups,
        [(1, 1_000_000), (2, 30_000_000), (6, 600_000_000)],
        "the committed trace's groups"
    );
    let t = renumbered(&original, |g| match g.0 {
        1 => GroupId(6),
        6 => GroupId(1),
        _ => g,
    });
    let dir = TestDir::new("collector-replay-renumbered");
    let path = dir.join("renumbered.ptrace");
    std::fs::write(&path, t.to_bytes().expect("encodes")).expect("the trace is written");
    let host = Host::replaying(&path, dir);
    let mut c = host.connect(ClientKind::Cli);
    let (_, labels) = subscribed(&mut c, t.frames.len());
    assert_eq!(
        labels.last().map(|f| f.tick),
        last_second(&t),
        "the last label is the trace's last second"
    );
    drop(c);
    host.stop();
}
