//! End-to-end tests of the UI pipe against the console host as a child process (testing.md §7, ipc.md
//! §6, §10): `perfy-collector --console --data-dir <TestDir> --pipe perfy-test-<uuid> --source synthetic`,
//! non-elevated, driven by the in-process client of `perfy-ipc` and by `perfy-collector client`.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use common::{Host, WAIT, cli, cli_until, code, series_id};
use perfy_ipc::client::{Client, ClientError};
use perfy_model::identity::SeriesId;
use perfy_model::time::Timestamp;
use perfy_store::view::StoreView;
use perfy_wire::ui::{
    CatalogReply, ErrorCode, PROTO_VERSION, Push, Reply, Request, SeriesData, SeriesQuery,
    SeriesSelection, ServiceState,
};
use std::time::{Duration, Instant};

/// testing.md §7: the CLI client drives the host: status, catalog, query and subscribe.
#[test]
fn os_the_cli_client_reads_status_catalog_history_and_live_frames() {
    let mut host = Host::start("ipc-cli");
    let status = cli_until(&host, &["status"], "source synthetic: ok");
    assert!(
        status.contains(&format!("server PID {}", host.pid())),
        "{status}"
    );
    assert!(status.contains("state running"), "{status}");
    assert!(status.contains("source synthetic: ok"), "{status}");
    let catalog = cli_until(&host, &["catalog"], "2 series (epoch 2)");
    assert!(catalog.starts_with("2 series (epoch 2)"), "{catalog}");
    assert!(
        catalog.contains("test.tick  sys  synthetic  count"),
        "{catalog}"
    );
    let live = cli(&host, &["subscribe", "2"]);
    assert_eq!(
        live.lines()
            .filter(|l| l.ends_with("group 1: 2 sample(s)"))
            .count(),
        2,
        "{live}"
    );
    let diagnostics = cli(&host, &["diagnostics"]);
    assert!(
        diagnostics.contains("provider synthetic: ok"),
        "{diagnostics}"
    );
    let history = cli(&host, &["query", "test.wave", "--minutes", "1"]);
    assert!(
        history.starts_with("test.wave sys (synthetic) from "),
        "{history}"
    );
    host.stop();
}

/// A rejected `config.toml` sets the configuration error of `Status` and the host runs on the compiled defaults;
/// `reload` with a good file clears it, and a rejected reload sets it again while the last good file stays.
#[test]
fn os_a_rejected_configuration_shows_in_status_until_a_good_reload() {
    let mut host = Host::start_with_config("ipc-config", "config_version = 2\n");
    let config = host.dir.join("data").join("config.toml");
    let status = cli_until(&host, &["status"], "configuration error yes");
    assert!(status.contains("configuration error yes"), "{status}");
    std::fs::write(&config, "config_version = 1\n[log]\nlevel = \"debug\"\n").expect("config");
    host.command("reload");
    let line = host.expect_line("reload: ");
    assert!(
        line.contains("changed;") && line.contains("log level debug"),
        "{line}"
    );
    let status = cli_until(&host, &["status"], "configuration error no");
    assert!(status.contains("configuration error no"), "{status}");
    std::fs::write(&config, "config_version = 1\n[log]\nlevel = 3\n").expect("config");
    host.command("reload");
    let line = host.expect_line("reload: ");
    assert!(
        line.contains("rejected, the previous configuration stays")
            && line.contains("line 3, column 1: `level` must be a string, not a integer"),
        "{line}"
    );
    let status = cli_until(&host, &["status"], "configuration error yes");
    assert!(status.contains("configuration error yes"), "{status}");
    host.stop();
}

/// Diagnostics reports the host's working set and private bytes, and the time of the writer's last stage commit
/// once there is one (the writer stages every 5 s of ticks; the host reads its status every 5 s).
#[test]
fn os_diagnostics_report_memory_and_the_last_stage_commit() {
    let mut host = Host::start("ipc-diagnostics");
    let mut c = host.client();
    let started = Instant::now();
    let d = loop {
        let Reply::Diagnostics(d) = c
            .request(Request::Diagnostics { quick_check: false }, WAIT)
            .expect("diagnostics")
        else {
            panic!("not diagnostics");
        };
        if d.last_stage_commit.is_some() || started.elapsed() > Duration::from_secs(25) {
            break d;
        }
        std::thread::sleep(Duration::from_millis(500));
    };
    assert!(d.working_set_bytes > (1 << 20), "{d:?}");
    assert!(d.private_bytes > (1 << 20), "{d:?}");
    let commit = d.last_stage_commit.expect("a stage commit within 25 s");
    let now = Timestamp::from_micros(
        i64::try_from(
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .expect("clock")
                .as_micros(),
        )
        .expect("micros"),
    );
    let age = now.micros() - commit.micros();
    assert!((0..30_000_000).contains(&age), "commit {age} µs ago");
    host.stop();
}

/// Hello, Status, Diagnostics, Catalog (full, then unchanged at the same epoch), Inventory, clean stop; the
/// client checks the server's owner and PID.
#[test]
fn os_handshake_and_requests_then_a_clean_stop() {
    let mut host = Host::start("ipc-handshake");
    let mut c = host.client();
    assert_eq!(c.server_pid(), host.pid());
    assert_eq!(c.hello_ack().proto_version, PROTO_VERSION);
    let start = Instant::now();
    let status = loop {
        let Reply::Status(s) = c.request(Request::Status, WAIT).expect("status") else {
            panic!("not a status");
        };
        if s.state == ServiceState::Running || start.elapsed() > WAIT {
            break s;
        }
        std::thread::sleep(Duration::from_millis(100));
    };
    assert_eq!(status.state, ServiceState::Running);
    assert_eq!(status.sources.len(), 1);
    assert_eq!(status.sources[0].source.as_str(), "synthetic");
    let Reply::Diagnostics(d) = c
        .request(Request::Diagnostics { quick_check: false }, WAIT)
        .expect("diagnostics")
    else {
        panic!("not diagnostics");
    };
    assert_eq!(d.proto_version, PROTO_VERSION);
    assert!(d.db_bytes > 0);
    let epoch = match c
        .request(Request::Catalog { epoch: 0 }, WAIT)
        .expect("catalog")
    {
        Reply::Catalog(CatalogReply::Full { epoch, series }) => {
            assert_eq!(series.len(), 2);
            epoch
        }
        other => panic!("{other:?}"),
    };
    assert_eq!(
        c.request(Request::Catalog { epoch }, WAIT)
            .expect("catalog"),
        Reply::Catalog(CatalogReply::Unchanged { epoch })
    );
    assert_eq!(
        c.request(Request::Inventory, WAIT).expect("inventory"),
        Reply::Inventory(None)
    );
    host.stop();
    assert!(matches!(
        c.request(Request::Status, Duration::from_secs(2)),
        Err(ClientError::Closed | ClientError::Conn(_))
    ));
}

/// ipc.md §6.3: QuerySeries over the pipe equals a direct read of the store.
#[test]
fn os_query_series_equals_direct_store_reads() {
    let mut host = Host::start("ipc-query");
    let mut c = host.client();
    let id = series_id(&mut c, "test.tick");
    // Stage rows commit in batches of 5 s of ticks, in tick order, so a range is complete once a tick after its
    // end is committed: the range is taken only when it holds data and a later range does too. A fixed sleep, or
    // the first reply that held data, could cover only the first seconds of the range when the host's ticks ran
    // late, and the direct read after the stop's flush then held more columns (BC-2891).
    let has_data = |data: &SeriesData| data.series.first().is_some_and(|s| !s.columns.is_empty());
    let query = |c: &mut Client, from: Timestamp, to: Timestamp| {
        let q = SeriesQuery {
            ids: vec![id],
            from,
            to,
            px: 4,
        };
        match c.request(Request::QuerySeries(q), WAIT).expect("query") {
            Reply::SeriesData(data) => data,
            other => panic!("not series data: {other:?}"),
        }
    };
    let deadline = Instant::now() + common::LOAD_WAIT;
    let (data, from, to) = loop {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("clock")
            .as_secs() as i64;
        let (from, to) = (
            Timestamp::from_secs(now - 10),
            Timestamp::from_secs(now - 6),
        );
        let after = query(
            &mut c,
            Timestamp::from_secs(now - 5),
            Timestamp::from_secs(now),
        );
        if has_data(&after) {
            let data = query(&mut c, from, to);
            if has_data(&data) {
                break (data, from, to);
            }
        }
        assert!(
            Instant::now() < deadline,
            "the range and a later one never both held data"
        );
        std::thread::sleep(Duration::from_millis(500));
    };
    host.stop();
    let direct = StoreView::open(&host.db())
        .expect("view")
        .query_series(id, from, to, 4)
        .expect("direct read");
    let env = &data.series[0];
    assert_eq!(env.id, id);
    assert!(!env.columns.is_empty(), "the range has data");
    assert_eq!(
        env.columns
            .iter()
            .map(|c| (u32::from(c.index), c.first, c.min, c.max, c.last))
            .collect::<Vec<_>>(),
        direct
            .columns
            .iter()
            .map(|c| (
                c.index,
                c.first as f32,
                c.min as f32,
                c.max as f32,
                c.last as f32
            ))
            .collect::<Vec<_>>()
    );
    assert_eq!(
        env.gaps.iter().map(|g| (g.from, g.to)).collect::<Vec<_>>(),
        direct
            .gaps
            .iter()
            .map(|g| (g.from, g.to))
            .collect::<Vec<_>>()
    );
    // An unknown series and an empty range are request errors; the connection stays open.
    let other = Host::start("ipc-query-errors");
    let mut c = other.client();
    let bad = SeriesQuery {
        ids: vec![SeriesId(9999)],
        from,
        to,
        px: 4,
    };
    assert_eq!(
        code(
            c.request(Request::QuerySeries(bad), WAIT)
                .expect_err("unknown")
        ),
        ErrorCode::UnknownSeries
    );
    let empty = SeriesQuery {
        ids: vec![id],
        from: to,
        to: from,
        px: 4,
    };
    assert_eq!(
        code(
            c.request(Request::QuerySeries(empty), WAIT)
                .expect_err("empty")
        ),
        ErrorCode::BadRequest
    );
}

/// BC-66 (SG2 B1-F01): `QuerySeries` ranges at the ends of the `i64` range are refused with `BadRequest`
/// before any store read (they used to overflow in the store and end a query thread); after more such
/// requests than the pool has threads, a normal query and a catalogue request still succeed.
#[test]
fn os_extreme_query_timestamps_are_refused_and_queries_keep_working() {
    let mut host = Host::start("ipc-query-extremes");
    let mut c = host.client();
    let id = series_id(&mut c, "test.tick");
    let ts = Timestamp::from_micros;
    let day = 86_400_000_000i64;
    let extremes = [
        (i64::MIN, 0),
        (i64::MIN, i64::MIN + 1),
        (i64::MIN + day - 1, i64::MIN + day),
        (i64::MIN, i64::MAX),
        (i64::MAX - 1, i64::MAX),
        (0, 1),
        (946_684_799_999_999, 946_684_800_000_001),
        (7_258_118_399_999_999, 7_258_118_400_000_001),
    ];
    for round in 0..2 {
        for (from, to) in extremes {
            let q = SeriesQuery {
                ids: vec![id],
                from: ts(from),
                to: ts(to),
                px: 4,
            };
            assert_eq!(
                code(
                    c.request(Request::QuerySeries(q), WAIT)
                        .expect_err("refused")
                ),
                ErrorCode::BadRequest,
                "round {round}: {from}..{to}"
            );
        }
    }
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("clock")
        .as_secs() as i64;
    let q = SeriesQuery {
        ids: vec![id],
        from: Timestamp::from_secs(now - 60),
        to: Timestamp::from_secs(now),
        px: 4,
    };
    assert!(matches!(
        c.request(Request::QuerySeries(q), WAIT),
        Ok(Reply::SeriesData(_))
    ));
    assert!(matches!(
        c.request(Request::Catalog { epoch: 0 }, WAIT),
        Ok(Reply::Catalog(_))
    ));
    host.stop();
}

/// ipc.md §6.3: a subscription replays the live ring's backlog, then follows the live frames; across the
/// backlog/live boundary and a 3 s pause of the reader, the pushed ticks rise without a duplicate and equal what
/// the store holds for the same ticks, so none is missing. FLAKY-LOAD (BC-2510): the ticks are compared with the
/// store's, not required to be consecutive: a lane that wakes more than a second late skips the missed tick by
/// design (`schedule.rs`), and the frame is then in neither.
#[test]
fn os_subscribe_continues_without_hole_or_duplicate() {
    let mut host = Host::start("ipc-subscribe");
    std::thread::sleep(Duration::from_secs(3));
    let mut c = host.client();
    let tick_id = series_id(&mut c, "test.tick");
    let Reply::Subscribed { sub_id } = c
        .request(
            Request::Subscribe(SeriesSelection::Ids(vec![tick_id])),
            WAIT,
        )
        .expect("subscribe")
    else {
        panic!("not subscribed");
    };
    let mut ticks: Vec<(i64, f64)> = Vec::new();
    // Reads for `d`, then on until `at_least` ticks are held or 30 s more have passed: under load the host may
    // tick late, and a fixed read window would then hold too few (BC-640).
    let mut read_for = |c: &mut perfy_ipc::client::Client, d: Duration, at_least: usize| {
        let until = Instant::now() + d;
        let deadline = until + Duration::from_secs(30);
        while Instant::now() < until || (ticks.len() < at_least && Instant::now() < deadline) {
            if let Some((id, push)) = c.next_push(Duration::from_millis(200)).expect("push") {
                assert_eq!(id, sub_id);
                match push {
                    Push::Frame(f) => {
                        assert_eq!(f.samples.len(), 1);
                        assert_eq!(f.samples[0].0, tick_id);
                        ticks.push((
                            f.tick.micros() / 1_000_000,
                            f.samples[0].1.value.expect("value"),
                        ));
                    }
                    Push::Lagged { dropped } => panic!("lagged by {dropped}"),
                }
            }
        }
    };
    read_for(&mut c, Duration::from_secs(2), 0);
    std::thread::sleep(Duration::from_secs(3));
    read_for(&mut c, Duration::from_secs(3), 7);
    host.stop();
    assert!(ticks.len() >= 7, "{ticks:?}");
    assert!(
        ticks.windows(2).all(|w| w[1].0 > w[0].0),
        "rising ticks without a duplicate: {ticks:?}"
    );
    assert!(ticks.iter().all(|(t, v)| *t as f64 == *v), "{ticks:?}");
    let (first, last) = (ticks[0].0, ticks[ticks.len() - 1].0);
    // The seconds the runtime skipped (late wake-ups), which the store lacks as well.
    eprintln!(
        "ticks {first} to {last}: {} pushed, {} skipped",
        ticks.len(),
        (last - first + 1) as usize - ticks.len()
    );
    let stored: Vec<(i64, f64)> = StoreView::open(&host.db())
        .expect("view")
        .read_series(
            tick_id,
            Timestamp::from_secs(first - 60),
            Timestamp::from_secs(last + 1),
        )
        .expect("read")
        .points
        .iter()
        .filter_map(|p| Some((p.ts.micros() / 1_000_000, p.value?)))
        .collect();
    assert_eq!(
        stored.first().map(|s| s.0),
        Some(first),
        "the backlog starts at the first frame"
    );
    assert_eq!(stored, ticks);
}

/// BC-310 (LUI-01, UIR-08): with the native source the online classifier labels every second, and a
/// `Subscribe(All)` subscriber receives `label.state` on `sys` within 4 s of the first frame of the 1 s group
/// (before the fix the labels went to the store only, so the UI read "Waiting for the classifier"): 2 s, and the
/// 2 s after the first second that its label is settled with (DEC-224, `pipeline::LOOKAHEAD`).
#[test]
fn os_a_subscriber_receives_the_live_label_within_4_s() {
    let mut host = Host::start_native("ipc-live-label");
    let mut c = host.client();
    let state = series_id(&mut c, "label.state");
    let Reply::Subscribed { sub_id } = c
        .request(Request::Subscribe(SeriesSelection::All), WAIT)
        .expect("subscribe")
    else {
        panic!("not subscribed");
    };
    let deadline = Instant::now() + Duration::from_secs(30);
    let mut first_frame: Option<Instant> = None;
    let mut label_after: Option<Duration> = None;
    while label_after.is_none() && Instant::now() < deadline {
        let Some((id, push)) = c.next_push(Duration::from_millis(100)).expect("push") else {
            continue;
        };
        assert_eq!(id, sub_id);
        let Push::Frame(f) = push else {
            panic!("lagged: {push:?}");
        };
        let at = *first_frame.get_or_insert_with(Instant::now);
        if f.samples
            .iter()
            .any(|(id, s)| *id == state && s.value.is_some())
        {
            label_after = Some(at.elapsed());
        }
    }
    host.stop();
    let after = label_after.expect("no label.state frame within 30 s");
    let ahead = u64::try_from(perfy_analyze::pipeline::LOOKAHEAD).expect("look-ahead");
    assert!(
        after <= Duration::from_secs(2 + ahead),
        "label.state after {after:?}"
    );
}

/// ipc.md §6.2: `Annotate` and `Mark` are stored as events with the caller's SID from its token, at most 10 per
/// minute per caller; the 11th is refused with `QuotaExceeded` and stores nothing.
#[test]
fn os_annotations_and_marks_are_stored_with_the_caller_sid_and_rate_limited() {
    use perfy_store::event::{Event, RunRecord};
    use perfy_wire::ui::{
        Annotation, AnnotationKind, AnnotationText, Mark, MarkAction, MarkLabel, RunResult,
    };
    let mut host = Host::start("ipc-notes");
    let mut c = host.client();
    let t = Timestamp::from_secs(1_791_115_200);
    let label = MarkLabel::new("cargo build -r").expect("label");
    let mut requests = vec![
        Request::Annotate(Annotation {
            from: t,
            to: Timestamp::from_secs(1_791_115_260),
            kind: AnnotationKind::Change,
            text: AnnotationText::new("EXPO on").expect("text"),
        }),
        Request::Mark(Mark {
            action: MarkAction::Start,
            label: label.clone(),
            run: None,
            root: None,
            workload: None,
        }),
        Request::Mark(Mark {
            action: MarkAction::Stop,
            label: label.clone(),
            run: Some(RunResult {
                wall_us: 2_000_000,
                exit_code: 3,
                cpu_us: Some(1_500_000),
            }),
            root: None,
            workload: None,
        }),
    ];
    for n in 0..7 {
        requests.push(Request::Annotate(Annotation {
            from: t,
            to: t,
            kind: AnnotationKind::Note,
            text: AnnotationText::new(&format!("note {n}")).expect("text"),
        }));
    }
    for r in requests {
        assert_eq!(c.request(r, WAIT).expect("stored"), Reply::Ack);
    }
    let refused = c
        .request(
            Request::Annotate(Annotation {
                from: t,
                to: t,
                kind: AnnotationKind::Note,
                text: AnnotationText::new("one too many").expect("text"),
            }),
            WAIT,
        )
        .expect_err("over the limit");
    assert_eq!(code(refused), ErrorCode::QuotaExceeded);
    let out_of_range = c
        .request(
            Request::Annotate(Annotation {
                from: Timestamp::from_secs(0),
                to: Timestamp::from_secs(0),
                kind: AnnotationKind::Note,
                text: AnnotationText::new("1970").expect("text"),
            }),
            WAIT,
        )
        .expect_err("before 2000");
    assert_eq!(code(out_of_range), ErrorCode::BadRequest);
    drop(c);
    host.stop();
    let sid = perfy_win::token::process_user_sid().expect("own SID");
    let view = StoreView::open(&host.db()).expect("view");
    let events = view
        .events(Timestamp::from_secs(0), Timestamp::from_micros(i64::MAX))
        .expect("events");
    let notes: Vec<&Event> = events
        .iter()
        .filter(|e| matches!(e, Event::Annotation { .. } | Event::Mark { .. }))
        .collect();
    assert_eq!(notes.len(), 10, "{notes:?}");
    assert!(notes.iter().all(|e| match e {
        Event::Annotation { sid: s, .. } | Event::Mark { sid: s, .. } => *s == sid,
        _ => false,
    }));
    assert!(notes.iter().any(|e| matches!(
        e,
        Event::Mark {
            stop: true,
            run: Some(RunRecord {
                exit_code: 3,
                cpu_us: Some(1_500_000),
                ..
            }),
            ..
        }
    )));
    assert!(notes.iter().any(|e| matches!(
        e,
        Event::Annotation { kind: 2, text, .. } if text == "EXPO on"
    )));
}

/// DEC-99 item 4: a mark may carry the root of a `perfy run` tree only when the root is the calling process; it
/// is stored with the mark.
#[test]
fn os_a_run_root_must_be_the_calling_process() {
    use perfy_store::event::{Event, RunRoot as StoredRoot};
    use perfy_wire::ui::{Mark, MarkAction, MarkLabel, RunRoot};
    let mut host = Host::start("ipc-run-root");
    let mut c = host.client();
    let own = RunRoot {
        pid: std::process::id(),
        create_time: perfy_win::selfproc::creation_time(perfy_win::selfproc::current())
            .expect("own creation time"),
    };
    let mark = |root| {
        Request::Mark(Mark {
            action: MarkAction::Start,
            label: MarkLabel::new("build").expect("label"),
            run: None,
            root: Some(root),
            workload: None,
        })
    };
    assert_eq!(c.request(mark(own), WAIT).expect("stored"), Reply::Ack);
    let other = RunRoot {
        pid: own.pid.wrapping_add(4),
        ..own
    };
    let refused = c.request(mark(other), WAIT).expect_err("not the caller");
    assert_eq!(code(refused), ErrorCode::BadRequest);
    drop(c);
    host.stop();
    let view = StoreView::open(&host.db()).expect("view");
    let roots: Vec<Option<StoredRoot>> = view
        .events(Timestamp::from_secs(0), Timestamp::from_micros(i64::MAX))
        .expect("events")
        .into_iter()
        .filter_map(|e| match e {
            Event::Mark { root, .. } => Some(root),
            _ => None,
        })
        .collect();
    assert_eq!(
        roots,
        [Some(StoredRoot {
            pid: u64::from(own.pid),
            create_time: own.create_time,
        })]
    );
}

/// v2 `Advice` and `Compare` (ipc.md §6.3), the advice from the console host's background worker: the day-0 items come back as structured items (D1-D9 at least),
/// a store without labels has no workload section, Compare answers its not-comparable warning, and times outside
/// 2000-2200 UTC are refused.
#[test]
fn os_advice_and_compare_are_answered_as_bounded_documents() {
    use perfy_wire::advice::CompareRequest;
    let mut host = Host::start("ipc-advice");
    let mut c = host.client();
    // ADVICE-BG: the first request is told the advice is being prepared and brings the evaluation forward.
    let started = std::time::Instant::now();
    let a = loop {
        match c.request(Request::Advice { at: None }, WAIT) {
            Ok(Reply::Advice(a)) => break a,
            Err(perfy_ipc::client::ClientError::Server(r))
                if r.is_preparing() && started.elapsed() < WAIT * 6 =>
            {
                std::thread::sleep(std::time::Duration::from_millis(50));
            }
            other => panic!("not an advice reply: {other:?}"),
        }
    };
    let ids: Vec<&str> = a.day0.iter().map(|i| i.id.as_str()).collect();
    for rule in [
        "D1", "D2", "D3", "D4", "D5", "D6", "D7", "D8", "D9", "D10", "D11",
    ] {
        assert!(ids.contains(&rule), "{rule} in {ids:?}");
    }
    assert!(a.workloads.is_empty() && a.cross.is_empty());
    assert!(
        a.inputs
            .iter()
            .any(|l| l.as_str().starts_with("labels over the last 30 days")),
        "{:?}",
        a.inputs
    );
    let refused = c
        .request(
            Request::Advice {
                at: Some(Timestamp::from_secs(0)),
            },
            WAIT,
        )
        .expect_err("1970");
    assert_eq!(code(refused), ErrorCode::BadRequest);
    let t = |s: i64| Timestamp::from_secs(1_791_115_200 + s);
    let Reply::Compare(cmp) = c
        .request(
            Request::Compare(CompareRequest {
                a_from: t(-7200),
                a_to: t(-3600),
                b_from: t(-3600),
                b_to: t(0),
                workload: Some(3),
                label: None,
            }),
            WAIT,
        )
        .expect("compare")
    else {
        panic!("not a compare reply");
    };
    assert_eq!((cmp.a.units, cmp.b.units), (0, 0));
    assert!(
        cmp.warnings
            .iter()
            .any(|w| w.as_str().starts_with("No unit on")),
        "{:?}",
        cmp.warnings
    );
    drop(c);
    host.stop();
}
