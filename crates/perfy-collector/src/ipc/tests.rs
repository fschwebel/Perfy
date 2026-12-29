//! In-process tests of the pipe server with shortened limits (the end-to-end tests against the console host
//! are in `tests/ipc.rs`): lag accounting of a slow subscriber, a silent subscriber, the idle timeout, the
//! query timeout, the per-caller quota, subscription filters, and the ring/store seam with the real writer.

use super::*;
use crate::runtime::Sink;
use crate::store_thread;
use perfy_collect::runtime::FrameSink;
use perfy_ipc::client::{Client, ClientError, ServerCheck};
use perfy_ipc::name::test_name;
use perfy_model::frame::{GroupFrame, GroupId, Sample, SampleFlags};
use perfy_model::identity::{
    EntityKey, MetricName, SeriesDesc, SeriesId, SeriesKey, SeriesKind, SourceName,
};
use perfy_model::time::{ManualClock, Timestamp};
use perfy_model::units::{Resolution, Unit};
use perfy_store::db::{Access, open};
use perfy_store::view::StoreView;
use perfy_store::writer::{StagePolicy, Writer};
use perfy_testkit::TestDir;
use perfy_wire::ui::{ClientKind, ErrorCode, Push, Reply, Request, SeriesSelection, ServerMessage};

const WAIT: Duration = Duration::from_secs(5);
/// How long a test waits for the real writer thread to answer a barrier: far above the service's
/// `store_thread::STATUS_TIMEOUT`, which bounds a stalled thread, so that a loaded PC cannot exceed it.
const STORE_BARRIER_WAIT: Duration = Duration::from_secs(30);

pub(super) fn start(limits: Limits, ring: LiveRing, db: PathBuf) -> (IpcServer, String) {
    let name = test_name();
    let server = IpcServer::start(&name, db, ring, limits, crate::logging::null()).expect("server");
    (server, name)
}

fn connect(name: &str) -> Result<Client, ClientError> {
    Client::connect(name, &ServerCheck::console_host(), ClientKind::Cli, WAIT)
}

pub(super) fn client(name: &str) -> Client {
    connect(name).expect("client")
}

fn code(e: ClientError) -> ErrorCode {
    match e {
        ClientError::Server(r) => r.code,
        other => panic!("not a server error: {other}"),
    }
}

/// A frame of group 1 at `secs` with `n` samples of value `secs`.
fn frame(secs: i64, n: u32) -> GroupFrame {
    GroupFrame {
        group: GroupId(1),
        tick: Timestamp::from_secs(secs),
        samples: (0..n)
            .map(|i| {
                (
                    SeriesId(i + 1),
                    Sample {
                        value: Some(secs as f64),
                        flags: SampleFlags::NONE,
                    },
                )
            })
            .collect(),
    }
}

fn secs(f: &GroupFrame) -> i64 {
    f.tick.micros() / 1_000_000
}

fn subscribe(c: &mut Client, selection: SeriesSelection) -> u64 {
    match c
        .request(Request::Subscribe(selection), WAIT)
        .expect("subscribe")
    {
        Reply::Subscribed { sub_id } => sub_id,
        other => panic!("{other:?}"),
    }
}

fn small_buffers() -> Limits {
    Limits {
        buffer: 4096,
        ..Limits::default()
    }
}

/// A subscriber that stops reading while the ring moves on is told how many frames it lost, then continues
/// at the oldest frame kept; the frames it receives are in order, and pushing into the ring never waits.
#[test]
fn os_a_slow_subscriber_gets_lagged_with_the_exact_count() {
    let ring = LiveRing::new(ring::WINDOW_US, 8, ring::MAX_SAMPLES);
    let limits = Limits {
        write_timeout: Duration::from_secs(10),
        ..small_buffers()
    };
    let (server, name) = start(limits, ring.clone(), PathBuf::from("absent.db"));
    let mut c = client(&name);
    let sub = subscribe(&mut c, SeriesSelection::All);
    // Frame 0 (about 24 KB) does not fit the 4 KiB pipe buffer: the session blocks writing it. R477-F9: the pushes
    // below start once the session has taken it (a fixed sleep let a slow start lose frame 0 to the ring).
    ring.push(frame(0, 2000));
    let taken = Instant::now();
    while ring.served() < 1 {
        assert!(taken.elapsed() < WAIT, "the session takes frame 0");
        std::thread::sleep(Duration::from_millis(5));
    }
    let started = Instant::now();
    for s in 1..40 {
        ring.push(frame(s, 2000));
    }
    // Pushes that waited for the subscriber would wait for its 10 s write timeout.
    assert!(
        started.elapsed() < Duration::from_secs(5),
        "pushes never wait for a subscriber"
    );
    let mut got = Vec::new();
    let mut lagged = 0;
    while got.last() != Some(&39) {
        match c.next_push(WAIT).expect("push").expect("a push in time") {
            (id, Push::Frame(f)) => {
                assert_eq!(id, sub);
                got.push(secs(&f));
            }
            (_, Push::Lagged { dropped }) => lagged += dropped,
        }
    }
    assert_eq!(got.first(), Some(&0));
    assert!(got.windows(2).all(|w| w[0] < w[1]), "{got:?}");
    assert_eq!(lagged, 31, "frames 1..=31 left the 8-frame ring: {got:?}");
    assert_eq!(got.len() as u64 + lagged, 40);
    server.stop();
}

/// An error detail that names the store reaches the client with the data directory as `<data>` and no part of
/// the user's profile path (the test directory is under %TEMP%, inside the profile). `Catalog`: `Diagnostics`
/// answers without its totals when the store does not read (N4-F01-03).
#[test]
fn os_store_errors_reach_the_client_redacted() {
    let dir = TestDir::new("ipc-redacted-error");
    let data = dir.join("data");
    let (server, name) = start(
        Limits::default(),
        LiveRing::default(),
        data.join("perfy.db"),
    );
    let mut c = client(&name);
    let e = c
        .request(Request::Catalog { epoch: 0 }, WAIT)
        .expect_err("no database");
    let ClientError::Server(reply) = e else {
        panic!("not a server error: {e}");
    };
    assert_eq!(reply.code, ErrorCode::Unavailable);
    assert!(
        reply
            .detail
            .starts_with(r"the store <data>\perfy.db cannot be read: "),
        "{}",
        reply.detail
    );
    let profile = std::env::var("USERPROFILE").expect("profile");
    let leaf = std::path::Path::new(&profile)
        .file_name()
        .expect("profile folder")
        .to_string_lossy()
        .to_lowercase();
    assert!(
        !reply.detail.to_lowercase().contains(&leaf),
        "the user's folder name leaked"
    );
    server.stop();
}

/// A subscriber that never reads is disconnected after the write timeout; the ring keeps filling.
#[test]
fn os_a_silent_subscriber_is_disconnected() {
    let ring = LiveRing::new(ring::WINDOW_US, 8, ring::MAX_SAMPLES);
    let limits = Limits {
        write_timeout: Duration::from_millis(300),
        ..small_buffers()
    };
    let (server, name) = start(limits, ring.clone(), PathBuf::from("absent.db"));
    let mut c = client(&name);
    subscribe(&mut c, SeriesSelection::All);
    let started = Instant::now();
    let mut s = 0;
    while server.connections() > 0 && started.elapsed() < WAIT {
        ring.push(frame(s, 2000));
        s += 1;
        std::thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(server.connections(), 0, "the silent subscriber was dropped");
    server.stop();
}

#[test]
fn os_an_idle_connection_is_closed() {
    let limits = Limits {
        idle_timeout: Duration::from_millis(300),
        ..Limits::default()
    };
    let (server, name) = start(limits, LiveRing::default(), PathBuf::from("absent.db"));
    let mut c = client(&name);
    let e = c.next_push(WAIT).expect_err("closed");
    assert_eq!(code(e), ErrorCode::Timeout);
    server.stop();
}

#[test]
fn os_a_query_that_times_out_returns_an_error() {
    let limits = Limits {
        query_timeout: Duration::ZERO,
        ..Limits::default()
    };
    let (server, name) = start(limits, LiveRing::default(), PathBuf::from("absent.db"));
    let mut c = client(&name);
    let e = c
        .request(Request::Catalog { epoch: 0 }, WAIT)
        .expect_err("timeout");
    assert_eq!(code(e), ErrorCode::Timeout);
    // The connection stays usable.
    assert!(matches!(
        c.request(Request::Status, WAIT),
        Ok(Reply::Status(_))
    ));
    server.stop();
}

/// ipc.md §6.2: at most 4 connections per caller SID; a slot is free again once a connection closes.
#[test]
fn os_a_fifth_connection_of_one_caller_is_refused() {
    let (server, name) = start(
        Limits::default(),
        LiveRing::default(),
        PathBuf::from("absent.db"),
    );
    let mut held: Vec<Client> = (0..4).map(|_| client(&name)).collect();
    let e = connect(&name).err().expect("refused");
    assert_eq!(code(e), ErrorCode::QuotaExceeded);
    held.pop();
    let start = Instant::now();
    loop {
        match connect(&name) {
            Ok(_) => break,
            Err(e) if start.elapsed() < WAIT => {
                assert_eq!(code(e), ErrorCode::QuotaExceeded);
                std::thread::sleep(Duration::from_millis(20));
            }
            Err(e) => panic!("{e}"),
        }
    }
    server.stop();
}

#[test]
fn os_subscriptions_filter_series_and_can_be_cancelled() {
    let ring = LiveRing::default();
    let (server, name) = start(Limits::default(), ring.clone(), PathBuf::from("absent.db"));
    let mut c = client(&name);
    let sub = subscribe(&mut c, SeriesSelection::Ids(vec![SeriesId(3), SeriesId(1)]));
    ring.push(frame(10, 5));
    let (id, push) = c.next_push(WAIT).expect("push").expect("in time");
    assert_eq!(id, sub);
    let Push::Frame(f) = push else {
        panic!("{push:?}")
    };
    assert_eq!(
        f.samples.iter().map(|(id, _)| id.0).collect::<Vec<_>>(),
        [1, 3]
    );
    assert_eq!(
        c.request(Request::Unsubscribe { sub_id: sub }, WAIT)
            .expect("ack"),
        Reply::Ack
    );
    let e = c
        .request(Request::Unsubscribe { sub_id: sub }, WAIT)
        .expect_err("unknown");
    assert_eq!(code(e), ErrorCode::BadRequest);
    ring.push(frame(11, 5));
    assert_eq!(c.next_push(Duration::from_millis(300)).expect("none"), None);
    server.stop();
}

/// ipc.md §6.3: no hole or duplicate at the seam between the live ring and the store. Frames go through
/// the host's sink (writer queue, then ring) with a ring shorter than the run; a client that takes the
/// committed store data before the ring's first tick and the ring's frames from there gets every tick
/// exactly once, with the same values.
#[test]
fn the_ring_and_the_store_meet_without_hole_or_duplicate() {
    let dir = TestDir::new("ipc-seam");
    let db = dir.join("perfy.db");
    let mut w = Writer::resume(
        open(&db, Access::ReadWrite).expect("open"),
        StagePolicy::default(),
    )
    .expect("writer");
    crate::analytics::tests::no_flush(&w);
    w.register_group(GroupId(1), "1s", 1_000_000)
        .expect("group");
    let desc = SeriesDesc {
        key: SeriesKey {
            metric: MetricName::new("test.tick").expect("metric"),
            entity: EntityKey::system(),
            source: SourceName::new("synthetic").expect("source"),
        },
        unit: Unit::Count,
        kind: SeriesKind::Gauge,
        resolution: Resolution::new(1.0).expect("lsb"),
        counter_bits: None,
    };
    let id = w
        .register_series(&desc, GroupId(1), Timestamp::from_secs(0))
        .expect("series");
    let t0 = 1_791_100_000i64;
    let store = store_thread::spawn(
        w,
        Arc::new(ManualClock::new(Timestamp::from_secs(t0))),
        store_thread::Cadence::Every(store_thread::MAINTENANCE_EVERY),
    )
    .expect("writer thread");
    let ring = LiveRing::new(10_000_000, 1000, 100_000);
    let mut sink = Sink::new(store.sender(), Some(ring.clone()), crate::logging::null());
    for s in 0..60 {
        let f = GroupFrame {
            group: GroupId(1),
            tick: Timestamp::from_secs(t0 + s),
            samples: vec![(
                id,
                Sample {
                    value: Some(s as f64),
                    flags: SampleFlags::NONE,
                },
            )],
        };
        sink.frame(f).expect("frame");
    }
    // The writer thread has applied every frame once a status request comes back.
    store.status(STORE_BARRIER_WAIT).expect("status");
    // A client: the ring from its oldest frame, the store before that frame's tick.
    let live = ring.read_from(ring.oldest(), usize::MAX);
    assert_eq!(live.dropped, 0);
    let first_live = live.frames.first().expect("frames").1.tick;
    assert!(
        first_live > Timestamp::from_secs(t0),
        "the ring is shorter than the run"
    );
    let view = StoreView::open(&db).expect("view");
    let stored = view
        .read_series(id, Timestamp::from_secs(t0), first_live)
        .expect("read");
    let mut merged: Vec<(i64, f64)> = stored
        .points
        .iter()
        .filter_map(|p| Some((p.ts.micros() / 1_000_000 - t0, p.value?)))
        .collect();
    merged.extend(
        live.frames
            .iter()
            .map(|(_, f)| (secs(f) - t0, f.samples[0].1.value.expect("value"))),
    );
    let expected: Vec<(i64, f64)> = (0..60).map(|s| (s, s as f64)).collect();
    assert_eq!(merged, expected);
    store.shutdown().expect("shutdown");
}

/// V5.11 (overhead.md §4.7 P1): pipe queries take the open block from the context's shared copy: the first
/// rebuilds it, a query after a stage commit extends it with the new row, and both see every committed sample.
#[test]
fn os_pipe_queries_share_one_open_block() {
    let dir = TestDir::new("ipc-shared-open");
    let db = dir.join("perfy.db");
    let mut w = Writer::resume(
        open(&db, Access::ReadWrite).expect("open"),
        StagePolicy::default(),
    )
    .expect("writer");
    crate::analytics::tests::no_flush(&w);
    w.register_group(GroupId(1), "1s", 1_000_000)
        .expect("group");
    let desc = SeriesDesc {
        key: SeriesKey {
            metric: MetricName::new("test.tick").expect("metric"),
            entity: EntityKey::system(),
            source: SourceName::new("synthetic").expect("source"),
        },
        unit: Unit::Count,
        kind: SeriesKind::Gauge,
        resolution: Resolution::new(1.0).expect("lsb"),
        counter_bits: None,
    };
    let id = w
        .register_series(&desc, GroupId(1), Timestamp::from_secs(0))
        .expect("series");
    let t0 = 1_791_100_000i64;
    let mut accept = |from: i64, to: i64| {
        for s in from..to {
            let f = GroupFrame {
                group: GroupId(1),
                tick: Timestamp::from_secs(t0 + s),
                samples: vec![(
                    id,
                    Sample {
                        value: Some(s as f64),
                        flags: SampleFlags::NONE,
                    },
                )],
            };
            w.accept(&f).expect("accept");
        }
        w.stage().expect("stage");
    };
    accept(0, 20);
    let (server, name) = start(Limits::default(), LiveRing::default(), db.clone());
    let mut c = client(&name);
    let mut points = || {
        let q = perfy_wire::ui::SeriesQuery {
            ids: vec![id],
            from: Timestamp::from_secs(t0),
            to: Timestamp::from_secs(t0 + 3_600),
            px: 3_600,
        };
        let Reply::SeriesData(data) = c.request(Request::QuerySeries(q), WAIT).expect("query")
        else {
            panic!("not series data");
        };
        let columns = &data.series[0].columns;
        (columns.len(), columns.last().map(|k| k.last))
    };
    assert_eq!(points(), (20, Some(19.0)));
    accept(20, 30);
    assert_eq!(points(), (30, Some(29.0)));
    let stats = server.ctx.open_block.stats();
    assert_eq!((stats.rebuilt, stats.extended), (1, 1), "{stats:?}");
    server.stop();
}

/// SG3a decision D3: at most 10 notes per SID per minute and 1000 per SID per UTC day; another SID and the next
/// day have their own counts.
fn process_section(secs: i64) -> perfy_model::process::ProcessSection {
    perfy_model::process::ProcessSection {
        group: GroupId(2),
        tick: Timestamp::from_secs(secs),
        activity: perfy_model::process::Activity::Active,
        data: perfy_model::process::ProcessTick {
            rows: vec![perfy_model::process::ProcessRow {
                pid: 4242,
                create_time: 1,
                parent_pid: 4,
                image: std::sync::Arc::from("game.exe"),
                cpu_time: Some(5_000_000),
                working_set: 1,
                private_bytes: 2,
                io_read_bytes: None,
                io_write_bytes: None,
                threads: 8,
                max_thread_busy: Some(0.5),
                busiest_thread_id: None,
                saturated_threads: 0,
                session: Some(1),
                in_run: false,
                run_render: false,
                gpu: None,
            }],
            other: perfy_model::process::OtherBucket {
                processes: 318,
                ..Default::default()
            },
            foreground: Some((4242, 1)),
        },
    }
}

/// UIR-39, UIR-34 (protocol 3): `Processes` answers from the live ring (nothing before a group's second tick) and
/// `Health` with the counters the host published; without a readable store it has no page counts.
#[test]
fn os_processes_and_health_are_served_over_the_pipe() {
    let dir = TestDir::new("ipc-v3-processes");
    let ring = LiveRing::default();
    let (server, name) = start(Limits::default(), ring.clone(), dir.join("perfy.db"));
    let mut c = client(&name);
    let none = c.request(Request::Processes, WAIT).expect("processes");
    assert!(matches!(none, Reply::Processes(None)), "{none:?}");
    ring.set_processes(process_section(10));
    ring.set_processes(process_section(11));
    let Reply::Processes(Some(p)) = c.request(Request::Processes, WAIT).expect("processes") else {
        panic!("no rows");
    };
    assert_eq!(
        (p.tick, p.interval_us),
        (Timestamp::from_secs(11), 1_000_000)
    );
    assert_eq!(p.data.rows[0].image.as_ref(), "game.exe");
    assert_eq!(p.data.rows[0].session, None, "the session is never sent");
    assert_eq!(p.data.other.processes, 318);
    assert_eq!(p.data.foreground, Some((4242, 1)));
    let host = server.ctx.host();
    server.set_host(HostView {
        frame_timing: Some(perfy_wire::health::FrameTimingCounters {
            targets_gone: 3,
            unconfirmed: 1,
            session_stop_failures: 2,
        }),
        store_error: true,
        ..host
    });
    let Reply::Health(h) = c.request(Request::Health, WAIT).expect("health") else {
        panic!("not a health reply");
    };
    assert_eq!(h.pages, None);
    assert_eq!(h.frame_timing.map(|f| f.targets_gone), Some(3));
    assert!(h.store_error && !h.disk_full);
    drop(c);
    server.stop();
}

/// Protocol 7 (#87, #88): until the host connects its settings (`IpcServer::set_settings`, once its runtime runs),
/// `Settings`, `SetRetention` and `SetRecording` are answered `Unavailable` and the connection keeps serving.
#[test]
fn os_the_settings_requests_are_refused_until_they_are_served() {
    let dir = TestDir::new("ipc-v7-settings");
    let (server, name) = start(Limits::default(), LiveRing::default(), dir.join("perfy.db"));
    let mut c = client(&name);
    for request in [
        Request::Settings,
        Request::SetRetention {
            choice: perfy_model::retention::Choice::OneDay,
        },
        Request::SetRecording { on: false },
    ] {
        let refused = c.request(request.clone(), WAIT).map(|_| ());
        assert_eq!(
            refused.map_err(code),
            Err(ErrorCode::Unavailable),
            "{request:?}"
        );
    }
    let status = c.request(Request::Status, WAIT).expect("status");
    assert!(matches!(status, Reply::Status(_)), "{status:?}");
    drop(c);
    server.stop();
}

/// 2026-11-08T10:00:00Z.
const SETTINGS_NOW: Timestamp = Timestamp::from_secs(1_794_132_000);

/// The settings of a host whose data directory is `dir`, without a store or runtime.
fn settings_control(dir: &TestDir) -> Arc<crate::settings_control::Control> {
    let loaded = crate::settings_file::load(dir.path(), SETTINGS_NOW);
    Arc::new(crate::settings_control::Control::new(
        dir.path(),
        &loaded,
        Arc::new(ManualClock::new(SETTINGS_NOW)),
        crate::logging::null(),
        crate::settings_control::Parts {
            can_stop: true,
            ..crate::settings_control::Parts::default()
        },
        true,
    ))
}

fn settings_of(reply: Reply) -> perfy_wire::settings::SettingsReply {
    match reply {
        Reply::Settings(s) => *s,
        other => panic!("not a Settings reply: {other:?}"),
    }
}

/// Item 219 (protocol 8): any client reads the age of the stored history; an empty store has none, and the reply
/// is read as of the service's clock.
#[test]
fn os_any_client_reads_the_history_span() {
    let dir = TestDir::new("ipc-history-span");
    drop(
        perfy_store::db::open(&dir.join("perfy.db"), perfy_store::db::Access::ReadWrite)
            .expect("an empty store"),
    );
    let name = test_name();
    let server = IpcServer::start_readers(&name, dir.join("perfy.db"), Vec::new()).expect("server");
    server.set_settings(settings_control(&dir));
    let mut c = client(&name);
    match c.request(Request::HistorySpan, WAIT).expect("a span") {
        Reply::HistorySpan(s) => {
            assert_eq!((s.raw, s.minute, s.history), (None, None, None), "{s:?}");
        }
        other => panic!("not a HistorySpan reply: {other:?}"),
    }
}

/// Item 531 (protocol 10): any client asks `TimelineNotRead` over the pipe and gets the Timeline reply with its not-read
/// spans (none on an empty store); a range the Timeline refuses is refused the same way, and the connection stays.
#[test]
fn os_any_client_asks_the_timeline_with_its_not_read_spans() {
    use perfy_wire::timeline::{TimelinePer, TimelineRequest};
    let dir = TestDir::new("ipc-timeline-not-read");
    drop(
        perfy_store::db::open(&dir.join("perfy.db"), perfy_store::db::Access::ReadWrite)
            .expect("an empty store"),
    );
    let name = test_name();
    let server = IpcServer::start_readers(&name, dir.join("perfy.db"), Vec::new()).expect("server");
    let mut c = client(&name);
    let ask = |hours: i64| {
        Request::TimelineNotRead(TimelineRequest {
            from: Timestamp::from_secs(1_790_000_000),
            to: Timestamp::from_secs(1_790_000_000 + hours * 3600),
            per: TimelinePer::Second,
            workload: None,
        })
    };
    let refused = c.request(ask(7), WAIT).expect_err("over 6 hours");
    assert_eq!(code(refused), ErrorCode::BadRequest);
    match c.request(ask(1), WAIT).expect("a timeline") {
        Reply::TimelineNotRead(t) => {
            assert_eq!(
                (t.reply.runs.len(), t.not_read.len(), t.not_read_left_out),
                (0, 0, 0),
                "{t:?}"
            );
        }
        other => panic!("not a TimelineNotRead reply: {other:?}"),
    }
    drop(server);
}

/// Item 479 (protocol 9): any client asks the records of groups of series over the pipe; a series outside the
/// catalogue is refused with `UnknownSeries` and the connection stays usable.
#[test]
fn os_any_client_asks_the_records_over_the_pipe() {
    use perfy_wire::records::{Component, RecordGroup, RecordsQuery};
    let dir = TestDir::new("ipc-records");
    let db = dir.join("perfy.db");
    let mut w = Writer::resume(
        open(&db, Access::ReadWrite).expect("open"),
        StagePolicy::default(),
    )
    .expect("writer");
    crate::analytics::tests::no_flush(&w);
    w.register_group(GroupId(1), "1s", 1_000_000)
        .expect("group");
    let desc = SeriesDesc {
        key: SeriesKey {
            metric: MetricName::new("net.rx").expect("metric"),
            entity: EntityKey::system(),
            source: SourceName::new("synthetic").expect("source"),
        },
        unit: Unit::BytePerSecond,
        kind: SeriesKind::Gauge,
        resolution: Resolution::new(1.0).expect("lsb"),
        counter_bits: None,
    };
    let id = w
        .register_series(&desc, GroupId(1), Timestamp::from_secs(0))
        .expect("series");
    w.stage().expect("stage");
    drop(w);
    let name = test_name();
    let server = IpcServer::start_readers(&name, db, Vec::new()).expect("server");
    let mut c = client(&name);
    let ask = |ids: Vec<SeriesId>| {
        Request::QueryRecords(RecordsQuery {
            groups: vec![RecordGroup {
                component: Component::NetworkAdapters,
                ids,
            }],
        })
    };
    let refused = c
        .request(ask(vec![id, SeriesId(id.0 + 1)]), WAIT)
        .expect_err("an unknown series");
    assert_eq!(code(refused), ErrorCode::UnknownSeries);
    match c.request(ask(vec![id]), WAIT).expect("records") {
        Reply::Records(r) => {
            assert_eq!(r.groups.len(), 1, "{r:?}");
            assert_eq!(r.groups[0].record, None, "no sample: {r:?}");
        }
        other => panic!("not a Records reply: {other:?}"),
    }
    drop(server);
}

/// ipc.md §6.2 (#87, #88): a caller whose SID is not a configured reader gets `NotAllowed` for both changes and
/// nothing changes; it may still read the settings.
#[test]
fn os_a_caller_that_is_not_a_reader_may_not_change_the_settings() {
    let dir = TestDir::new("ipc-settings-not-reader");
    let name = test_name();
    let server = IpcServer::start_readers(
        &name,
        dir.join("perfy.db"),
        vec!["S-1-5-21-1-2-3-1001".to_owned()],
    )
    .expect("server");
    let control = settings_control(&dir);
    server.set_settings(Arc::clone(&control));
    let mut c = client(&name);
    for request in [
        Request::SetRetention {
            choice: perfy_model::retention::Choice::OneDay,
        },
        Request::SetRecording { on: false },
    ] {
        let refused = c.request(request.clone(), WAIT).map(|_| ());
        assert_eq!(
            refused.map_err(code),
            Err(ErrorCode::NotAllowed),
            "{request:?}"
        );
    }
    let s = settings_of(c.request(Request::Settings, WAIT).expect("settings"));
    assert_eq!(
        (
            s.choice,
            s.recording,
            dir.join(crate::settings_file::FILE_NAME).exists()
        ),
        (
            perfy_model::retention::Choice::KeepSummaries,
            perfy_wire::settings::Recording::On,
            false
        )
    );
    drop(c);
    server.stop();
}

/// ipc.md §6.2: at most 10 settings changes per caller SID per minute; the next is `QuotaExceeded` and changes
/// nothing, and reading the settings is not counted.
#[test]
fn os_settings_changes_are_limited_per_caller_and_reads_are_not() {
    use perfy_model::retention::Choice;
    let dir = TestDir::new("ipc-settings-quota");
    let (server, name) = start(Limits::default(), LiveRing::default(), dir.join("perfy.db"));
    server.set_settings(settings_control(&dir));
    let mut c = client(&name);
    for i in 0..CHANGES_PER_MINUTE {
        let choice = if i % 2 == 0 {
            Choice::OneYear
        } else {
            Choice::KeepSummaries
        };
        let s = settings_of(
            c.request(Request::SetRetention { choice }, WAIT)
                .expect("a change within the quota"),
        );
        assert_eq!(s.choice, choice, "change {i}");
    }
    let refused = c.request(
        Request::SetRetention {
            choice: Choice::OneDay,
        },
        WAIT,
    );
    assert_eq!(
        refused.map(|_| ()).map_err(code),
        Err(ErrorCode::QuotaExceeded)
    );
    for _ in 0..3 {
        let s = settings_of(c.request(Request::Settings, WAIT).expect("a read"));
        assert_eq!(
            s.choice,
            Choice::KeepSummaries,
            "the refused change changed nothing"
        );
    }
    drop(c);
    server.stop();
}

#[test]
fn the_change_quota_is_10_a_minute_and_100_a_day() {
    let mut changes = Notes::changes();
    let start = Instant::now();
    let day = 20_400;
    for i in 0..CHANGES_PER_MINUTE {
        assert_eq!(changes.admit("S-1-5-21-1", start, day), Ok(()), "{i}");
    }
    assert_eq!(
        changes.admit("S-1-5-21-1", start, day),
        Err(NoteLimit::Minute)
    );
    // Once the first minute is over, one change every 7 s stays within the minute limit up to the daily one.
    let mut at = start + Duration::from_secs(61);
    for i in CHANGES_PER_MINUTE..CHANGES_PER_DAY as usize {
        assert_eq!(changes.admit("S-1-5-21-1", at, day), Ok(()), "{i}");
        at += Duration::from_secs(7);
    }
    at += Duration::from_secs(120);
    assert_eq!(
        (
            changes.admit("S-1-5-21-1", at, day),
            changes.admit("S-1-5-21-1", at, day + 1)
        ),
        (Err(NoteLimit::Day), Ok(()))
    );
}

/// S6 (#88): a gap that starts while recording is stopped is sent with the reason `RecordingStopped`; the gaps no
/// event explains (between the data and after it) stay `Unknown`.
#[test]
fn gaps_are_sent_with_their_stored_cause() {
    let dir = TestDir::new("ipc-gap-reasons");
    let db = dir.join("perfy.db");
    let mut w = Writer::resume(
        open(&db, Access::ReadWrite).expect("open"),
        StagePolicy::default(),
    )
    .expect("writer");
    crate::analytics::tests::no_flush(&w);
    w.register_group(GroupId(1), "1s", 1_000_000)
        .expect("group");
    let desc = SeriesDesc {
        key: SeriesKey {
            metric: MetricName::new("test.tick").expect("metric"),
            entity: EntityKey::system(),
            source: SourceName::new("synthetic").expect("source"),
        },
        unit: Unit::Count,
        kind: SeriesKind::Gauge,
        resolution: Resolution::new(1.0).expect("lsb"),
        counter_bits: None,
    };
    let id = w
        .register_series(&desc, GroupId(1), Timestamp::from_secs(0))
        .expect("series");
    let t0 = 1_791_100_000i64;
    let ticks = |w: &mut Writer, from: i64, to: i64| {
        for s in from..to {
            w.accept(&GroupFrame {
                group: GroupId(1),
                tick: Timestamp::from_secs(t0 + s),
                samples: vec![(
                    id,
                    Sample {
                        value: Some(1.0),
                        flags: SampleFlags::NONE,
                    },
                )],
            })
            .expect("accept");
        }
    };
    ticks(&mut w, 0, 20);
    w.record(perfy_store::event::Event::RecordingChange {
        ts: Timestamp::from_secs(t0 + 20),
        on: false,
        sid: "S-1-5-21-1-2-3-1001".to_owned(),
    });
    w.record(perfy_store::event::Event::RecordingChange {
        ts: Timestamp::from_secs(t0 + 119),
        on: true,
        sid: "S-1-5-21-1-2-3-1001".to_owned(),
    });
    ticks(&mut w, 120, 140);
    ticks(&mut w, 240, 260);
    w.stage().expect("stage");
    let q = perfy_wire::ui::SeriesQuery {
        ids: vec![id],
        from: Timestamp::from_secs(t0),
        to: Timestamp::from_secs(t0 + 300),
        px: 600,
    };
    let shared = Arc::new(perfy_store::shared_open::SharedOpenBlock::new());
    let coverage = handlers::query_coverage(&db, &shared, &q).expect("query");
    let reasons: Vec<perfy_wire::ui::GapReason> =
        coverage.series[0].gaps.iter().map(|g| g.reason).collect();
    assert_eq!(
        reasons,
        [
            perfy_wire::ui::GapReason::RecordingStopped,
            perfy_wire::ui::GapReason::Unknown,
            perfy_wire::ui::GapReason::Unknown
        ]
    );
}

/// Item 311: on minute buckets, a series' hole of 20 minutes around a sleep of a minute is sent as three gaps that
/// touch, no data, sleep and no data; and the gap of a series that sampled up to the sleep, which lies between the
/// minutes of its Suspend and of its Resume, as the sleep. Before, the hole was one sleep and the other gap no data.
#[test]
fn a_hole_around_a_sleep_is_sent_in_parts_with_their_causes() {
    use perfy_wire::ui::GapReason::{Suspend, Unknown};
    let dir = TestDir::new("ipc-gap-parts");
    let db = dir.join("perfy.db");
    let mut w = Writer::resume(
        open(&db, Access::ReadWrite).expect("open"),
        StagePolicy::default(),
    )
    .expect("writer");
    crate::analytics::tests::no_flush(&w);
    w.register_group(GroupId(1), "1s", 1_000_000)
        .expect("group");
    let desc = |metric: &str| SeriesDesc {
        key: SeriesKey {
            metric: MetricName::new(metric).expect("metric"),
            entity: EntityKey::system(),
            source: SourceName::new("synthetic").expect("source"),
        },
        unit: Unit::Count,
        kind: SeriesKind::Gauge,
        resolution: Resolution::new(1.0).expect("lsb"),
        counter_bits: None,
    };
    let [holed, whole] = ["test.holed", "test.whole"].map(|m| {
        w.register_series(&desc(m), GroupId(1), Timestamp::from_secs(0))
            .expect("series")
    });
    // A whole minute; asleep from 895 s to 962 s (ticks up to 890 s and from 970 s), and no sample of the first
    // series from 300 s to 1500 s.
    let t0 = 1_791_100_800i64;
    let at = |s: i64| Timestamp::from_secs(t0 + s);
    let sample = |id: SeriesId| {
        (
            id,
            Sample {
                value: Some(1.0),
                flags: SampleFlags::NONE,
            },
        )
    };
    for s in (0..=890).chain(970..1_800) {
        let mut samples = vec![sample(whole)];
        if !(300..1_500).contains(&s) {
            samples.push(sample(holed));
        }
        w.accept(&GroupFrame {
            group: GroupId(1),
            tick: at(s),
            samples,
        })
        .expect("accept");
    }
    w.record(perfy_store::event::Event::Suspend { ts: at(895) });
    w.record(perfy_store::event::Event::Resume {
        ts: at(962),
        suspended_at: Some(at(895)),
        assumed: false,
    });
    w.stage().expect("stage");
    let q = perfy_wire::ui::SeriesQuery {
        ids: vec![holed, whole],
        from: at(0),
        to: at(1_800),
        px: 10,
    };
    let shared = Arc::new(perfy_store::shared_open::SharedOpenBlock::new());
    let coverage = handlers::query_coverage(&db, &shared, &q).expect("query");
    let gaps: Vec<Vec<(i64, i64, perfy_wire::ui::GapReason)>> = coverage
        .series
        .iter()
        .map(|e| {
            e.gaps
                .iter()
                .map(|g| {
                    (
                        g.from.micros_since(at(0)) / 1_000_000,
                        g.to.micros_since(at(0)) / 1_000_000,
                        g.reason,
                    )
                })
                .collect()
        })
        .collect();
    assert_eq!(
        (coverage.tier, gaps),
        (
            perfy_wire::ui::Tier::Minute,
            vec![
                vec![
                    (300, 895, Unknown),
                    (895, 962, Suspend),
                    (962, 1_500, Unknown)
                ],
                vec![(900, 960, Suspend)]
            ]
        )
    );
    assert!(
        perfy_wire::codec::to_bytes(&coverage.into_means().split().0).is_ok(),
        "the reply fits the wire"
    );
}

/// Item 548: on the raw tier, a 30 s series whose first tick after a resume comes 19.4 s after the Resume and the
/// next one 109.4 s after it is sent as the sleep up to that first tick and 90 s of no data after it, so the window
/// draws the first value after the sleep as data. Before, the two raw gaps were merged and sent as the sleep up to
/// the Resume and 109.4 s of no data over that value.
#[test]
fn a_lone_tick_after_a_resume_is_sent_between_its_gaps() {
    use perfy_wire::ui::GapReason::{Suspend, Unknown};
    let dir = TestDir::new("ipc-gap-lone-tick");
    let db = dir.join("perfy.db");
    let mut w = Writer::resume(
        open(&db, Access::ReadWrite).expect("open"),
        StagePolicy::default(),
    )
    .expect("writer");
    crate::analytics::tests::no_flush(&w);
    w.register_group(GroupId(1), "30s", 30_000_000)
        .expect("group");
    let desc = SeriesDesc {
        key: SeriesKey {
            metric: MetricName::new("test.slow").expect("metric"),
            entity: EntityKey::system(),
            source: SourceName::new("synthetic").expect("source"),
        },
        unit: Unit::Count,
        kind: SeriesKind::Gauge,
        resolution: Resolution::new(1.0).expect("lsb"),
        counter_bits: None,
    };
    let id = w
        .register_series(&desc, GroupId(1), Timestamp::from_secs(0))
        .expect("series");
    // Times in milliseconds after t0: ticks up to 300 s, asleep from 305 s to 900 s, a lone tick at 919.4 s and
    // ticks again from 1009.4 s.
    let t0 = 1_791_100_800i64;
    let at = |ms: i64| Timestamp::from_micros((t0 * 1_000 + ms) * 1_000);
    let ticks = (0..=10)
        .map(|i| i * 30_000)
        .chain([919_400])
        .chain((0..10).map(|i| 1_009_400 + i * 30_000));
    for ms in ticks {
        w.accept(&GroupFrame {
            group: GroupId(1),
            tick: at(ms),
            samples: vec![(
                id,
                Sample {
                    value: Some(1.0),
                    flags: SampleFlags::NONE,
                },
            )],
        })
        .expect("accept");
    }
    w.record(perfy_store::event::Event::Suspend { ts: at(305_000) });
    w.record(perfy_store::event::Event::Resume {
        ts: at(900_000),
        suspended_at: Some(at(305_000)),
        assumed: false,
    });
    w.stage().expect("stage");
    let q = perfy_wire::ui::SeriesQuery {
        ids: vec![id],
        from: at(0),
        to: at(1_279_400),
        px: 600,
    };
    let shared = Arc::new(perfy_store::shared_open::SharedOpenBlock::new());
    let coverage = handlers::query_coverage(&db, &shared, &q).expect("query");
    let gaps: Vec<(i64, i64, perfy_wire::ui::GapReason)> = coverage.series[0]
        .gaps
        .iter()
        .map(|g| {
            (
                g.from.micros_since(at(0)) / 1_000,
                g.to.micros_since(at(0)) / 1_000,
                g.reason,
            )
        })
        .collect();
    assert_eq!(
        (coverage.tier, gaps),
        (
            perfy_wire::ui::Tier::Raw,
            vec![(300_000, 919_400, Suspend), (919_400, 1_009_400, Unknown)]
        )
    );
}

/// Item 539: the `QuerySeries` reply, built without the means and counts, is the coverage reply less them (values,
/// invalid samples, a hole, a sleep), and each envelope's columns are held in a list of their own count, on a range
/// with one column per second and on one with several seconds per column.
#[test]
fn the_series_reply_is_the_coverage_reply_less_its_means_and_counts() {
    let dir = TestDir::new("ipc-series-reply");
    let db = dir.join("perfy.db");
    let mut w = Writer::resume(
        open(&db, Access::ReadWrite).expect("open"),
        StagePolicy::default(),
    )
    .expect("writer");
    crate::analytics::tests::no_flush(&w);
    w.register_group(GroupId(1), "1s", 1_000_000)
        .expect("group");
    let desc = |metric: &str| SeriesDesc {
        key: SeriesKey {
            metric: MetricName::new(metric).expect("metric"),
            entity: EntityKey::system(),
            source: SourceName::new("synthetic").expect("source"),
        },
        unit: Unit::Count,
        kind: SeriesKind::Gauge,
        resolution: Resolution::new(0.5).expect("lsb"),
        counter_bits: None,
    };
    let [holed, whole] = ["test.holed", "test.whole"].map(|m| {
        w.register_series(&desc(m), GroupId(1), Timestamp::from_secs(0))
            .expect("series")
    });
    let t0 = 1_791_100_800i64;
    let at = |s: i64| Timestamp::from_secs(t0 + s);
    for s in (0..=890).chain(970..1_800) {
        let value = |k: i64| Some(((s * 37 + k * 11) % 200) as f64 / 2.0);
        let mut samples = vec![(
            whole,
            Sample {
                value: if s % 13 == 0 { None } else { value(1) },
                flags: SampleFlags::NONE,
            },
        )];
        if !(300..1_500).contains(&s) {
            samples.push((
                holed,
                Sample {
                    value: value(2),
                    flags: SampleFlags::NONE,
                },
            ));
        }
        w.accept(&GroupFrame {
            group: GroupId(1),
            tick: at(s),
            samples,
        })
        .expect("accept");
    }
    w.record(perfy_store::event::Event::Suspend { ts: at(895) });
    w.record(perfy_store::event::Event::Resume {
        ts: at(962),
        suspended_at: Some(at(895)),
        assumed: false,
    });
    w.stage().expect("stage");
    let shared = Arc::new(perfy_store::shared_open::SharedOpenBlock::new());
    let answers: Vec<(bool, bool)> = [1_800u16, 97]
        .into_iter()
        .map(|px| {
            let q = perfy_wire::ui::SeriesQuery {
                ids: vec![whole, holed],
                from: at(0),
                to: at(1_800),
                px,
            };
            let data = handlers::query_series(&db, &shared, &q, None).expect("series");
            let coverage = handlers::query_coverage(&db, &shared, &q).expect("coverage");
            let exact = data
                .series
                .iter()
                .all(|e| e.columns.capacity() == e.columns.len());
            (data == coverage.into_means().split().0, exact)
        })
        .collect();
    assert_eq!(answers, vec![(true, true); 2]);
}

/// Item 539 (`Out::send`, `Out::reply`): an answer that does not encode (here a `SeriesData` reply of more envelopes
/// than the wire's list cap) is sent as an `Internal` error for the same request, so the connection stays usable;
/// an answer that encodes is sent as its own frame.
#[test]
fn an_answer_that_does_not_encode_is_sent_as_an_internal_error_of_its_request() {
    let envelopes = |n: usize| {
        Reply::SeriesData(perfy_wire::ui::SeriesData {
            tier: perfy_wire::ui::Tier::Raw,
            series: (0..n)
                .map(|i| perfy_wire::ui::SeriesEnvelope {
                    id: SeriesId(u32::try_from(i).expect("id")),
                    columns: Vec::new(),
                    gaps: Vec::new(),
                })
                .collect(),
        })
    };
    let answer = |n: usize| {
        let m = ServerMessage::Reply {
            req_id: 7,
            reply: envelopes(n),
        };
        let frame = session::encode(&m, &Redaction::none()).expect("a frame");
        match ServerMessage::from_frame(&frame).expect("one frame") {
            ServerMessage::Error(e) => Some((e.req_id, e.code)),
            ServerMessage::Reply { req_id: 7, .. } => None,
            other => panic!("{other:?}"),
        }
    };
    let cap = perfy_wire::ui::MAX_QUERY_IDS;
    assert_eq!(
        (answer(cap), answer(cap + 1)),
        (None, Some((Some(7), ErrorCode::Internal)))
    );
}

/// Records an inventory snapshot taken at `secs` with `items` in the store at `db`.
fn record_inventory(db: &std::path::Path, secs: i64, items: &[(&str, &str)]) {
    let mut conn = open(db, Access::ReadWrite).expect("open");
    let snapshot = perfy_model::inventory::Snapshot::new(
        Timestamp::from_secs(secs),
        items
            .iter()
            .map(|(k, v)| perfy_model::inventory::Item::new(k, v).expect("item"))
            .collect(),
    )
    .expect("snapshot");
    perfy_store::inventory::record(&mut conn, &snapshot).expect("record");
}

/// Makes the newest inventory row of the store at `db` undecodable in place: the store's inventory identity (row
/// count, last time) stays, so a reply built again is the older snapshot, and a kept reply is the newest one.
fn spoil_the_latest_inventory_row(db: &std::path::Path) {
    let conn = open(db, Access::ReadWrite).expect("open");
    let changed = conn
        .execute(
            "UPDATE inventory_snapshot SET data = x'ff' \
             WHERE id = (SELECT max(id) FROM inventory_snapshot)",
            [],
        )
        .expect("update");
    assert_eq!(changed, 1, "one row spoiled");
}

/// Item 258, P-F12 (recommendation 16): the `Inventory` reply is built once for the snapshots the store holds and
/// kept: a second request reads no snapshot row (here the newest row no longer decodes, and the reply is still
/// the first one, where a reply built again is the older snapshot), and a new snapshot is served at the next
/// request. Before, every request of the window's 5 s refresh fetched the 16 newest rows and decoded the latest.
#[test]
fn the_inventory_reply_is_kept_until_the_store_holds_another_snapshot() {
    let dir = TestDir::new("ipc-inventory-kept");
    let db = dir.join("perfy.db");
    record_inventory(&db, 100, &[("gpu.0.name", "Old name")]);
    record_inventory(&db, 200, &[("gpu.0.name", "AMD Radeon RX 9070")]);
    let names = last_names::LastNames::default();
    let kept = handlers::KeptInventory::default();
    let first = handlers::inventory(&db, &names, &kept);
    spoil_the_latest_inventory_row(&db);
    let again = handlers::inventory(&db, &names, &kept);
    let built_again = handlers::inventory(&db, &names, &handlers::KeptInventory::default());
    record_inventory(&db, 300, &[("gpu.0.name", "Third name")]);
    let newer = handlers::inventory(&db, &names, &kept);
    let secs =
        |reply: &Option<perfy_wire::ui::InventorySnapshot>| reply.as_ref().map(|s| s.taken_at);
    assert_eq!(
        (
            secs(&first),
            again == first,
            secs(&built_again),
            secs(&newer)
        ),
        (
            Some(Timestamp::from_secs(200)),
            true,
            Some(Timestamp::from_secs(100)),
            Some(Timestamp::from_secs(300))
        )
    );
}

/// BC-3413 (item 598): each part of the kept inventory reply's identity has a change of its own. A snapshot stored
/// at the same time as the kept one (a clock set back can give one) has another row id, and the next request serves
/// it, not the kept reply.
#[test]
fn an_inventory_snapshot_stored_at_the_kept_ones_time_gives_a_fresh_reply() {
    let dir = TestDir::new("ipc-inventory-same-time");
    let db = dir.join("perfy.db");
    record_inventory(&db, 200, &[("gpu.0.name", "First name")]);
    let names = last_names::LastNames::default();
    let kept = handlers::KeptInventory::default();
    let first = handlers::inventory(&db, &names, &kept);
    record_inventory(&db, 200, &[("gpu.0.name", "Second name")]);
    let second = handlers::inventory(&db, &names, &kept);
    let name = |reply: &Option<perfy_wire::ui::InventorySnapshot>| {
        reply.as_ref().and_then(|s| {
            s.items
                .iter()
                .find(|i| i.key.as_str() == "gpu.0.name")
                .map(|i| i.value.clone())
        })
    };
    assert_eq!(
        (name(&first), name(&second)),
        (
            Some("First name".to_owned()),
            Some("Second name".to_owned())
        )
    );
}

/// Item 258: a reply whose last-known names are not final (their read was cut short: used, and read again after
/// its back-off) is not kept, so the names of a later read reach the window. Here the second request builds its
/// reply again (the newest row no longer decodes: it is the older snapshot).
#[test]
fn an_inventory_reply_whose_last_names_are_not_final_is_not_kept() {
    let dir = TestDir::new("ipc-inventory-not-final");
    let db = dir.join("perfy.db");
    record_inventory(&db, 100, &[("gpu.0.name", "Old name")]);
    record_inventory(&db, 200, &[("gpu.0.name", "AMD Radeon RX 9070")]);
    let names = last_names::LastNames::default();
    let latest = StoreView::open(&db)
        .expect("view")
        .latest_inventory()
        .expect("read")
        .expect("a snapshot");
    let cut = names.items(&latest, std::time::Instant::now(), || {
        Ok(perfy_store::last_names::LastNames {
            names: Vec::new(),
            cut: true,
            ..perfy_store::last_names::LastNames::default()
        })
    });
    let kept = handlers::KeptInventory::default();
    let first = handlers::inventory(&db, &names, &kept).map(|s| s.taken_at);
    spoil_the_latest_inventory_row(&db);
    let second = handlers::inventory(&db, &names, &kept).map(|s| s.taken_at);
    assert_eq!(
        (cut.len(), first, second),
        (
            0,
            Some(Timestamp::from_secs(200)),
            Some(Timestamp::from_secs(100))
        )
    );
}

/// The cost of one `Inventory` reply (item 258): 24 snapshots of 300 items, the reply kept against built again.
#[test]
fn slow_bench_inventory_reply() {
    let dir = TestDir::new("ipc-inventory-bench");
    let db = dir.join("perfy.db");
    for n in 0..24_i64 {
        let items: Vec<(String, String)> = (0..300)
            .map(|i| {
                (
                    format!("dev.{i}.name"),
                    format!("Device number {i} of snapshot {n}, with a model name"),
                )
            })
            .collect();
        let borrowed: Vec<(&str, &str)> = items
            .iter()
            .map(|(k, v)| (k.as_str(), v.as_str()))
            .collect();
        record_inventory(&db, 1_000 + n, &borrowed);
    }
    let names = last_names::LastNames::default();
    let median = |reply: &dyn Fn() -> Option<perfy_wire::ui::InventorySnapshot>| {
        let mut times: Vec<Duration> = (0..200)
            .map(|_| {
                let started = std::time::Instant::now();
                let items = reply().map_or(0, |s| s.items.len());
                assert_eq!(items, 300);
                started.elapsed()
            })
            .collect();
        times.sort();
        times[times.len() / 2].as_secs_f64() * 1e3
    };
    let kept = handlers::KeptInventory::default();
    let with_kept = median(&|| handlers::inventory(&db, &names, &kept));
    let built = median(&|| handlers::inventory(&db, &names, &handlers::KeptInventory::default()));
    println!(
        "BENCH inventory reply (24 snapshots of 300 items, median of 200): kept {with_kept:.3} ms, \
         built again {built:.3} ms"
    );
}

/// A gauge of `metric` on the system entity, as a catalogue entry describes it.
fn catalog_desc(metric: &str) -> SeriesDesc {
    SeriesDesc {
        key: SeriesKey {
            metric: MetricName::new(metric).expect("metric"),
            entity: EntityKey::system(),
            source: SourceName::new("synthetic").expect("source"),
        },
        unit: Unit::Count,
        kind: SeriesKind::Gauge,
        resolution: Resolution::new(1.0).expect("lsb"),
        counter_bits: None,
    }
}

/// A writer of the store at `db` with `n` series of group 1 (`test.s0` and on).
fn catalog_writer(db: &std::path::Path, n: usize) -> Writer {
    let mut w = Writer::resume(
        open(db, Access::ReadWrite).expect("open"),
        StagePolicy::default(),
    )
    .expect("writer");
    crate::analytics::tests::no_flush(&w);
    w.register_group(GroupId(1), "1s", 1_000_000)
        .expect("group");
    for i in 0..n {
        w.register_series(
            &catalog_desc(&format!("test.s{i}")),
            GroupId(1),
            Timestamp::from_secs(0),
        )
        .expect("series");
    }
    w
}

/// The `Catalog` reply built again from the store, nothing kept.
fn catalog_unkept(db: &std::path::Path, client_epoch: u64) -> perfy_wire::ui::CatalogReply {
    handlers::catalog(db, client_epoch, &handlers::KeptCatalog::default(), None).expect("catalog")
}

/// Item 258, P-F12 (recommendation 16): the `Catalog` reply is kept while the writer's catalogue revision does not
/// advance: the requests after the first read nothing from the store, whatever epoch the client holds, and their
/// replies are those of a reply built again. Registering a series the catalogue already holds keeps it too.
#[test]
fn a_kept_catalog_reply_is_answered_without_a_store_read() {
    let dir = TestDir::new("ipc-catalog-kept");
    let db = dir.join("perfy.db");
    let mut w = catalog_writer(&db, 3);
    let revision = w.catalogue_revision();
    let kept = handlers::KeptCatalog::default();
    let ask = |epoch| handlers::catalog(&db, epoch, &kept, Some(&revision)).expect("catalog");
    let first = ask(0);
    w.register_series(
        &catalog_desc("test.s1"),
        GroupId(1),
        Timestamp::from_secs(5),
    )
    .expect("a known series");
    let again = ask(0);
    let unchanged = ask(3);
    assert_eq!(
        (
            kept.reads(),
            &first,
            again == first,
            unchanged,
            first == catalog_unkept(&db, 0)
        ),
        (
            1,
            &first,
            true,
            perfy_wire::ui::CatalogReply::Unchanged { epoch: 3 },
            true
        )
    );
}

/// Item 258: a new series advances the writer's revision, and the next request reads the store again: its reply
/// holds the new series and equals a reply built again.
#[test]
fn a_new_series_gives_a_fresh_catalog_reply() {
    let dir = TestDir::new("ipc-catalog-new");
    let db = dir.join("perfy.db");
    let mut w = catalog_writer(&db, 2);
    let revision = w.catalogue_revision();
    let kept = handlers::KeptCatalog::default();
    let before = handlers::catalog(&db, 2, &kept, Some(&revision)).expect("catalog");
    w.register_series(
        &catalog_desc("test.new"),
        GroupId(1),
        Timestamp::from_secs(5),
    )
    .expect("a new series");
    let after = handlers::catalog(&db, 2, &kept, Some(&revision)).expect("catalog");
    let epoch = |r: &perfy_wire::ui::CatalogReply| match r {
        perfy_wire::ui::CatalogReply::Unchanged { epoch }
        | perfy_wire::ui::CatalogReply::Full { epoch, .. } => *epoch,
    };
    assert_eq!(
        (
            epoch(&before),
            epoch(&after),
            kept.reads(),
            after == catalog_unkept(&db, 2)
        ),
        (2, 3, 2, true)
    );
}

/// BC-3413 (item 598): a reply kept for one writer's revision is not served for another writer's revision at the
/// same value (each writer's value starts at 0, `Revision::is`): the request reads the store again, and its reply
/// holds the series added meanwhile.
#[test]
fn another_writers_revision_at_the_same_value_gives_a_fresh_catalog_reply() {
    let dir = TestDir::new("ipc-catalog-other-writer");
    let db = dir.join("perfy.db");
    let mut w = catalog_writer(&db, 2);
    let (first, second) = (
        perfy_store::catalogue::Revision::default(),
        perfy_store::catalogue::Revision::default(),
    );
    let kept = handlers::KeptCatalog::default();
    let before = handlers::catalog(&db, 0, &kept, Some(&first)).expect("catalog");
    w.register_series(
        &catalog_desc("test.new"),
        GroupId(1),
        Timestamp::from_secs(5),
    )
    .expect("a new series");
    let after = handlers::catalog(&db, 0, &kept, Some(&second)).expect("catalog");
    let epoch = |r: &perfy_wire::ui::CatalogReply| match r {
        perfy_wire::ui::CatalogReply::Unchanged { epoch }
        | perfy_wire::ui::CatalogReply::Full { epoch, .. } => *epoch,
    };
    assert_eq!(
        (
            first.value() == second.value(),
            epoch(&before),
            epoch(&after),
            after == catalog_unkept(&db, 0)
        ),
        (true, 2, 3, true)
    );
}

/// Item 258: a series row changed or removed (no code of this build does either; [`perfy_store::catalogue::Revision`]
/// says that code which ever does advances the revision after its commit) gives a fresh reply once the revision
/// advanced, equal to a reply built again.
#[test]
fn a_changed_or_removed_series_gives_a_fresh_catalog_reply() {
    let dir = TestDir::new("ipc-catalog-changed");
    let db = dir.join("perfy.db");
    let w = catalog_writer(&db, 3);
    let revision = w.catalogue_revision();
    let kept = handlers::KeptCatalog::default();
    let ask = || handlers::catalog(&db, 0, &kept, Some(&revision)).expect("catalog");
    let first = ask();
    let conn = open(&db, Access::ReadWrite).expect("open");
    conn.execute("UPDATE series SET source = 'changed' WHERE id = 1", [])
        .expect("change");
    revision.advance();
    let changed = ask();
    let changed_unkept = catalog_unkept(&db, 0);
    conn.execute("DELETE FROM series WHERE id = 3", [])
        .expect("remove");
    revision.advance();
    let removed = ask();
    let removed_unkept = catalog_unkept(&db, 0);
    let sources = |r: &perfy_wire::ui::CatalogReply| match r {
        perfy_wire::ui::CatalogReply::Full { series, .. } => series
            .iter()
            .map(|e| e.desc.key.source.as_str().to_owned())
            .collect::<Vec<_>>(),
        perfy_wire::ui::CatalogReply::Unchanged { .. } => Vec::new(),
    };
    assert_eq!(
        (
            sources(&first),
            sources(&changed),
            changed == changed_unkept,
            sources(&removed),
            removed == removed_unkept,
            kept.reads()
        ),
        (
            vec!["synthetic".to_owned(); 3],
            vec![
                "changed".to_owned(),
                "synthetic".to_owned(),
                "synthetic".to_owned()
            ],
            true,
            vec!["changed".to_owned(), "synthetic".to_owned()],
            true,
            3
        )
    );
}

/// Item 258: a request that cannot read the store, or that finds a series without a valid description, keeps
/// nothing: the next request reads the store again, and once the store reads, its reply is served and kept.
#[test]
fn a_catalog_store_error_is_not_kept() {
    let dir = TestDir::new("ipc-catalog-error");
    let db = dir.join("perfy.db");
    let revision = perfy_store::catalogue::Revision::default();
    let kept = handlers::KeptCatalog::default();
    let ask = || handlers::catalog(&db, 0, &kept, Some(&revision));
    let absent = (ask().map_err(|e| e.0), ask().map_err(|e| e.0), kept.reads());
    let w = catalog_writer(&db, 2);
    let conn = open(&db, Access::ReadWrite).expect("open");
    // A scale no build writes (the check is bypassed as a damaged file would).
    conn.execute_batch(
        "PRAGMA ignore_check_constraints = ON; UPDATE series SET scale = -1.0 WHERE id = 2; \
         PRAGMA ignore_check_constraints = OFF;",
    )
    .expect("spoil");
    let invalid = (ask().map_err(|e| e.0), ask().map_err(|e| e.0), kept.reads());
    conn.execute("UPDATE series SET scale = 1.0 WHERE id = 2", [])
        .expect("repair");
    let read = ask().is_ok();
    let kept_after = (ask().is_ok(), kept.reads());
    drop(w);
    assert_eq!(
        (absent, invalid, read, kept_after),
        (
            (Err(ErrorCode::Unavailable), Err(ErrorCode::Unavailable), 2),
            (Err(ErrorCode::Internal), Err(ErrorCode::Internal), 4),
            true,
            (true, 5)
        )
    );
}

/// Item 258: the connections share the kept `Catalog` reply: two clients and three requests read the store once;
/// a series registered through the writer thread is served at the next request.
#[test]
fn os_two_connections_share_the_kept_catalog_reply() {
    let dir = TestDir::new("ipc-catalog-shared");
    let db = dir.join("perfy.db");
    let w = catalog_writer(&db, 2);
    let catalogue = w.catalogue_revision();
    let clock = Arc::new(ManualClock::new(Timestamp::from_secs(1_791_100_000)));
    let store = store_thread::spawn(
        w,
        clock.clone(),
        store_thread::Cadence::Every(store_thread::MAINTENANCE_EVERY),
    )
    .expect("writer thread");
    let (server, name) = start(Limits::default(), LiveRing::default(), db);
    server.set_store(StoreLink {
        sender: store.sender(),
        clock,
        catalogue,
    });
    let (mut a, mut b) = (client(&name), client(&name));
    let full_a = a.request(Request::Catalog { epoch: 0 }, WAIT).expect("a");
    let full_b = b.request(Request::Catalog { epoch: 0 }, WAIT).expect("b");
    let unchanged = a.request(Request::Catalog { epoch: 2 }, WAIT).expect("a");
    let reads = server.ctx.kept_catalog.reads();
    store
        .sender()
        .register_series(&catalog_desc("test.new"), GroupId(1), WAIT)
        .expect("register");
    let after = b.request(Request::Catalog { epoch: 2 }, WAIT).expect("b");
    let epoch_after = match after {
        Reply::Catalog(perfy_wire::ui::CatalogReply::Full { epoch, .. }) => Some(epoch),
        _ => None,
    };
    let reads_after = server.ctx.kept_catalog.reads();
    server.stop();
    drop(store);
    assert_eq!(
        (full_a == full_b, unchanged, reads, epoch_after, reads_after),
        (
            true,
            Reply::Catalog(perfy_wire::ui::CatalogReply::Unchanged { epoch: 2 }),
            1,
            Some(3),
            2
        )
    );
}

/// The cost of one `Catalog` request (item 258): 300 series, a client that holds the current epoch (the window's
/// 5 s refresh), the reply kept against read again.
#[test]
fn slow_bench_catalog_reply() {
    let dir = TestDir::new("ipc-catalog-bench");
    let db = dir.join("perfy.db");
    let w = catalog_writer(&db, 300);
    let revision = w.catalogue_revision();
    let median = |reply: &dyn Fn() -> perfy_wire::ui::CatalogReply| {
        let mut times: Vec<Duration> = (0..200)
            .map(|_| {
                let started = std::time::Instant::now();
                assert_eq!(
                    reply(),
                    perfy_wire::ui::CatalogReply::Unchanged { epoch: 300 }
                );
                started.elapsed()
            })
            .collect();
        times.sort();
        times[times.len() / 2].as_secs_f64() * 1e3
    };
    let kept = handlers::KeptCatalog::default();
    let with_kept =
        median(&|| handlers::catalog(&db, 300, &kept, Some(&revision)).expect("catalog"));
    let read = median(&|| catalog_unkept(&db, 300));
    // The request before item 258: every series row loaded to count them.
    let counted = median(&|| {
        let rows = StoreView::open(&db).expect("view").series().expect("rows");
        perfy_wire::ui::CatalogReply::Unchanged {
            epoch: rows.len() as u64,
        }
    });
    println!(
        "BENCH catalog reply (300 series, client epoch current, median of 200): kept {with_kept:.4} ms, \
         read again {read:.3} ms, rows counted (before) {counted:.3} ms"
    );
}

/// UIR-23: `Inventory` serves the last stored snapshot (none before the first one, or without a store).
#[test]
fn os_inventory_serves_the_last_stored_snapshot() {
    let dir = TestDir::new("ipc-inventory");
    let db = dir.join("perfy.db");
    let (server, name) = start(Limits::default(), LiveRing::default(), db.clone());
    let mut c = client(&name);
    let none = c.request(Request::Inventory, WAIT).expect("inventory");
    assert!(matches!(none, Reply::Inventory(None)), "{none:?}");
    let mut conn = open(&db, Access::ReadWrite).expect("open");
    for (secs, name) in [(100, "Old name"), (200, "AMD Radeon RX 9070")] {
        let snapshot = perfy_model::inventory::Snapshot::new(
            Timestamp::from_secs(secs),
            vec![
                perfy_model::inventory::Item::new("gpu.0.name", name).expect("item"),
                perfy_model::inventory::Item::new("net.count", "0").expect("item"),
            ],
        )
        .expect("snapshot");
        perfy_store::inventory::record(&mut conn, &snapshot).expect("record");
    }
    drop(conn);
    let Reply::Inventory(Some(s)) = c.request(Request::Inventory, WAIT).expect("inventory") else {
        panic!("no snapshot");
    };
    assert_eq!(s.taken_at, Timestamp::from_secs(200));
    let items: Vec<(&str, &str)> = s
        .items
        .iter()
        .map(|i| (i.key.as_str(), i.value.as_str()))
        .collect();
    assert_eq!(
        items,
        [("gpu.0.name", "AMD Radeon RX 9070"), ("net.count", "0")]
    );
    drop(c);
    server.stop();
}

/// LE-11 (DEC-173): the reply appends the last-known name of a GPU an older snapshot lists and the latest does not
/// (the integrated GPU turned off), after the latest snapshot's items; the GPU still listed gets none. A new latest
/// snapshot that lists it again drops it.
#[test]
fn os_inventory_appends_the_last_name_of_a_gpu_the_latest_snapshot_no_longer_lists() {
    let dir = TestDir::new("ipc-inventory-gone");
    let db = dir.join("perfy.db");
    let (server, name) = start(Limits::default(), LiveRing::default(), db.clone());
    let mut c = client(&name);
    let dgpu = [
        ("gpu.0.device", "1002:7550"),
        ("gpu.0.kind", "discrete"),
        ("gpu.0.name", "AMD Radeon RX 9070"),
    ];
    let mut both = dgpu.to_vec();
    both.extend([
        ("gpu.1.device", "1002:13c0"),
        ("gpu.1.kind", "integrated"),
        ("gpu.1.name", "AMD Radeon 780M Graphics"),
    ]);
    let record = |secs: i64, items: &[(&str, &str)]| {
        let mut conn = open(&db, Access::ReadWrite).expect("open");
        let snapshot = perfy_model::inventory::Snapshot::new(
            Timestamp::from_secs(secs),
            items
                .iter()
                .map(|(k, v)| perfy_model::inventory::Item::new(k, v).expect("item"))
                .collect(),
        )
        .expect("snapshot");
        perfy_store::inventory::record(&mut conn, &snapshot).expect("record");
    };
    record(100, &both);
    record(200, &dgpu);
    let items = |c: &mut Client| -> Vec<(String, String)> {
        let Reply::Inventory(Some(s)) = c.request(Request::Inventory, WAIT).expect("inventory")
        else {
            panic!("no snapshot");
        };
        s.items
            .iter()
            .map(|i| (i.key.as_str().to_owned(), i.value.clone()))
            .collect()
    };
    let owned = |pairs: &[(&str, &str)]| -> Vec<(String, String)> {
        pairs
            .iter()
            .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
            .collect()
    };
    let mut expected = owned(&dgpu);
    expected.extend(owned(&[
        ("gone.gpu.0.device", "1002:13C0"),
        ("gone.gpu.0.name", "AMD Radeon 780M Graphics"),
        ("gone.gpu.0.kind", "integrated"),
    ]));
    assert_eq!(items(&mut c), expected);
    assert_eq!(items(&mut c), expected, "kept for the same snapshot");
    record(300, &both);
    assert_eq!(items(&mut c), owned(&both), "listed again: no last name");
    drop(c);
    server.stop();
}

/// ipc.md §6.2: one `Explain` at a time per caller SID; the slot is freed when its job ends.
#[test]
fn a_second_explain_of_one_caller_is_refused() {
    let dir = TestDir::new("ipc-explain-slot");
    let (server, _name) = start(Limits::default(), LiveRing::default(), dir.join("perfy.db"));
    let first = server.ctx.begin_explain("S-1-5-21-1").expect("free");
    assert!(
        server.ctx.begin_explain("S-1-5-21-1").is_none(),
        "one at a time"
    );
    assert!(
        server.ctx.begin_explain("S-1-5-21-2").is_some(),
        "another caller has its own slot"
    );
    drop(first);
    assert!(server.ctx.begin_explain("S-1-5-21-1").is_some(), "freed");
    server.stop();
}

/// R2-F01 (BC-790): the request budget belongs to the caller SID, not to one connection: closing the connection
/// and connecting again does not refill it, and a second connection of the same caller shares it.
#[test]
fn a_reconnect_does_not_refill_the_callers_request_budget() {
    use super::budget::{BURST, Priority};
    let dir = TestDir::new("ipc-budget-sid");
    let (server, _name) = start(Limits::default(), LiveRing::default(), dir.join("perfy.db"));
    let now = Instant::now();
    let first = server.ctx.acquire("S-1-5-21-1").expect("first");
    for _ in 0..BURST {
        first.take(now);
    }
    drop(first);
    let again = server.ctx.acquire("S-1-5-21-1").expect("again");
    let other = server.ctx.acquire("S-1-5-21-2").expect("other caller");
    assert_eq!(
        [again.take(now), other.take(now)],
        [Priority::Normal, Priority::AboveNormal]
    );
    server.stop();
}

/// The requests of the caller that the budget serves above normal right after its subscription replayed a ring of
/// 12 800 frames (200 tokens of frames, more than the burst and the refill of the replay's few seconds).
fn requests_above_normal_after_a_full_replay() -> usize {
    use super::budget::{BURST, Priority};
    let frames = 64 * 200;
    let ring = LiveRing::new(20_000_000_000, 16_384, ring::MAX_SAMPLES);
    for s in 0..frames {
        ring.push(frame(s, 1));
    }
    let (server, name) = start(Limits::default(), ring, PathBuf::from("absent.db"));
    let mut c = client(&name);
    subscribe(&mut c, SeriesSelection::All);
    let mut last = -1;
    while last < frames - 1 {
        if let (_, Push::Frame(f)) = c.next_push(WAIT).expect("push").expect("a push in time") {
            last = secs(&f);
        }
    }
    let sid = perfy_win::token::process_user_sid().expect("own SID");
    let other = server
        .ctx
        .acquire(&sid)
        .expect("another connection of the caller");
    let now = Instant::now();
    let above = (0..BURST)
        .filter(|_| other.take(now) == Priority::AboveNormal)
        .count();
    drop(other);
    drop(c);
    server.stop();
    above
}

/// R476-B4: the frames a subscription's pushes read take from the caller's request budget, one token per 64, so a
/// replay of the ring well beyond the budget spends its burst down to the requests' reserve. Only the `Subscribe` was
/// charged before, and the caller still had its burst.
#[test]
fn os_a_subscriptions_replay_takes_from_the_callers_budget() {
    let above = requests_above_normal_after_a_full_replay();
    assert!(
        above < super::budget::BURST as usize / 2,
        "{above} requests above normal after the replay"
    );
}

/// R476b2 (review of R476-B4): the window subscribes, then refreshes on the same connection; after a full replay
/// the budget still serves its requests above normal (`PUSH_RESERVE`). The replay took every token before, and the
/// window's start refresh ran at normal priority.
#[test]
fn os_the_windows_start_refresh_keeps_its_priority_after_a_full_replay() {
    let above = requests_above_normal_after_a_full_replay();
    assert!(
        above >= super::budget::PUSH_RESERVE as usize,
        "{above} requests above normal after the replay"
    );
}

/// R476-B5: connections count against their client's Windows session from their start: silent ones (no `Hello`)
/// at the session's limit make the next one answered `QuotaExceeded` at once, without waiting for their `Hello`
/// time-out, and one that closes frees its place. They were counted per caller SID only, after the `Hello`.
#[test]
fn os_connections_count_against_their_session_from_their_start() {
    let limits = Limits {
        per_session: 2,
        ..Limits::default()
    };
    let (server, name) = start(limits, LiveRing::default(), PathBuf::from("absent.db"));
    let counted = || lock(&server.ctx.sessions).values().sum::<usize>();
    let wait_for = |n: usize| {
        let start = Instant::now();
        while counted() != n {
            assert!(
                start.elapsed() < Duration::from_secs(30),
                "{} counted",
                counted()
            );
            std::thread::sleep(Duration::from_millis(10));
        }
    };
    let mut silent: Vec<perfy_win::pipe::Pipe> = (0..2)
        .map(|_| perfy_win::pipe::Pipe::open_client(&name, WAIT).expect("open"))
        .collect();
    wait_for(2);
    let refused = connect(&name).map(|_| ()).map_err(code);
    silent.pop();
    wait_for(1);
    let admitted = connect(&name).map(|_| ());
    assert_eq!(
        (refused, admitted.is_ok()),
        (Err(ErrorCode::QuotaExceeded), true)
    );
    drop(silent);
    server.stop();
}

/// CR-R10-F02 (BC-249): costly pool jobs of one caller are capped across request kinds, per SID, and a slot
/// is free again when its job ends.
#[test]
fn a_caller_runs_at_most_two_costly_store_jobs() {
    let dir = TestDir::new("ipc-job-slots");
    let (server, _name) = start(Limits::default(), LiveRing::default(), dir.join("perfy.db"));
    let a = server.ctx.begin_job("S-1-5-21-1").expect("first");
    let _b = server.ctx.begin_job("S-1-5-21-1").expect("second");
    assert!(server.ctx.begin_job("S-1-5-21-1").is_none(), "third");
    assert!(
        server.ctx.begin_job("S-1-5-21-2").is_some(),
        "another caller has its own count"
    );
    drop(a);
    assert!(server.ctx.begin_job("S-1-5-21-1").is_some(), "freed");
    server.stop();
}

/// CR-R10-F02 (BC-249): while two store jobs of the caller still run (held here, as two timed-out requests
/// whose jobs continue on the pool would hold them), a further `Explain` over the pipe is answered `Unavailable`
/// without reaching the pool; once one job ends, it is served again. Before the fix nothing bounded the jobs a
/// caller left running after its timeouts, except the one `Explain` slot.
#[test]
fn os_a_caller_with_two_running_store_jobs_is_answered_unavailable() {
    let dir = TestDir::new("ipc-job-slots-pipe");
    let (server, name) = start(Limits::default(), LiveRing::default(), dir.join("perfy.db"));
    let me = perfy_win::token::process_user_sid().expect("sid");
    let held = [
        server.ctx.begin_job(&me).expect("first"),
        server.ctx.begin_job(&me).expect("second"),
    ];
    let mut c = client(&name);
    let at = Timestamp::from_secs(1_790_000_000);
    let e = c
        .request(Request::Explain { at }, WAIT)
        .expect_err("capped");
    let ClientError::Server(r) = e else {
        panic!("not a server error: {e}");
    };
    assert_eq!(r.code, ErrorCode::Unavailable);
    assert!(r.detail.contains("still running"), "{}", r.detail);
    drop(held);
    let e = c
        .request(Request::Explain { at }, WAIT)
        .expect_err("no store");
    let ClientError::Server(r) = e else {
        panic!("not a server error: {e}");
    };
    assert!(!r.detail.contains("still running"), "{}", r.detail);
    drop(c);
    server.stop();
}

/// An `Explain` without stored data is a `BadRequest` over the pipe, and the slot is free again afterwards.
#[test]
fn os_an_explain_without_data_is_refused_and_frees_its_slot() {
    let dir = TestDir::new("ipc-explain-none");
    let (server, name) = start(Limits::default(), LiveRing::default(), dir.join("perfy.db"));
    let mut c = client(&name);
    let at = Timestamp::from_secs(1_790_000_000);
    for _ in 0..2 {
        let e = c
            .request(Request::Explain { at }, WAIT)
            .expect_err("no store");
        assert_ne!(code(e), ErrorCode::QuotaExceeded);
    }
    drop(c);
    server.stop();
}

/// The store of the `Explain` tests: an idle minute, two minutes of an all-core compile, an idle minute (as
/// `timeline_wire_tests`), and the second explained.
fn explain_store(name: &str) -> (crate::analytics::tests::Harness, Timestamp) {
    use crate::analytics::tests::{Harness, T0, second};
    let mut h = Harness::new(name, true);
    for t in 0..240 {
        h.feed(&second(t, if t < 180 { 60 } else { i64::MAX }));
    }
    h.stop();
    (h, Timestamp::from_secs(T0 + 150))
}

/// Item 572 (BC-3625): an `Explain` that arrives while an Advice evaluation reads waits for its read turn, so the
/// machine facts of its range are never held beside the evaluation's peak, and once the evaluation ends it gives the
/// reply it gives alone. Before the item it read at once.
#[test]
fn os_an_explain_during_an_evaluation_waits_for_its_turn_and_gives_the_reply_it_gives_alone() {
    let (h, at) = explain_store("ipc-explain-turn");
    let (server, name) = start(
        Limits::default(),
        LiveRing::default(),
        h.dir.join("perfy.db"),
    );
    let alone = client(&name)
        .request(Request::Explain { at }, WAIT)
        .expect("alone");
    let evaluation = server.ctx.turns.advice(crate::read_turns::ADVICE_WAIT);
    let (tx, rx) = std::sync::mpsc::channel();
    let asker = {
        let name = name.clone();
        std::thread::spawn(move || {
            let answer = client(&name).request(Request::Explain { at }, WAIT);
            let _ = tx.send(answer.map(|r| format!("{r:?}")).map_err(|e| e.to_string()));
        })
    };
    let before_the_end = rx.recv_timeout(Duration::from_millis(500)).is_ok();
    drop(evaluation);
    let during = rx.recv_timeout(WAIT).expect("an answer");
    asker.join().expect("asker");
    server.stop();
    assert_eq!((before_the_end, during), (false, Ok(format!("{alone:?}"))));
}

/// Item 572 (BC-3625): an `Explain` still waiting for its turn at its request's deadline is answered `Timeout`, as a
/// request that runs past the query timeout is, and leaves the turns free.
#[test]
fn os_an_explain_still_waiting_at_its_deadline_times_out_and_leaves_the_turns_free() {
    let (h, at) = explain_store("ipc-explain-deadline");
    let limits = Limits {
        query_timeout: Duration::from_millis(300),
        ..Limits::default()
    };
    let (server, name) = start(limits, LiveRing::default(), h.dir.join("perfy.db"));
    // A relabel step holds the turn until the job gave up, so the job cannot find it free late.
    assert!(
        server
            .ctx
            .turns
            .take_relabel(&std::sync::atomic::AtomicBool::new(false))
    );
    let e = client(&name)
        .request(Request::Explain { at }, WAIT)
        .expect_err("the turn is held");
    // The job ends at its deadline once it gives up; its turn is then free.
    let t = Instant::now();
    while server.ctx.turns.evaluation_waits() && t.elapsed() < WAIT {
        std::thread::sleep(Duration::from_millis(10));
    }
    let free = !server.ctx.turns.evaluation_waits();
    server.ctx.turns.release_relabel();
    server.stop();
    assert_eq!((code(e), free), (ErrorCode::Timeout, true));
}

/// Item 572 (BC-3625): two callers' `Explain`s asked while an Advice evaluation reads both wait for it, take their
/// turns one after the other (`read_turns::tests::explains_of_several_callers_never_read_together` proves that two
/// turns are never held at once), and give the reply each gives alone.
#[test]
fn two_callers_explains_during_an_evaluation_each_give_the_reply_given_alone() {
    let (h, at) = explain_store("ipc-explain-two-callers");
    let (server, _name) = start(
        Limits::default(),
        LiveRing::default(),
        h.dir.join("perfy.db"),
    );
    let ask = |sid: &str| session::explain(&server.ctx, sid, at).map(|r| format!("{r:?}"));
    let alone = ask("S-1-5-21-1").expect("alone");
    let evaluation = server.ctx.turns.advice(crate::read_turns::ADVICE_WAIT);
    let answers = std::thread::scope(|scope| {
        let callers: Vec<_> = ["S-1-5-21-1", "S-1-5-21-2"]
            .into_iter()
            .map(|sid| scope.spawn(move || ask(sid)))
            .collect();
        std::thread::sleep(Duration::from_millis(300));
        let waiting = callers.iter().all(|c| !c.is_finished());
        drop(evaluation);
        let answers: Vec<_> = callers
            .into_iter()
            .map(|c| c.join().expect("caller").map_err(|e| e.1))
            .collect();
        (waiting, answers)
    });
    server.stop();
    assert_eq!(answers, (true, vec![Ok(alone.clone()), Ok(alone)]));
}

/// Item 572 (BC-3625): the `Explain` job still holds its turn while it reads, so an Advice evaluation that asks then
/// would read beside it only late (after its bound), and no other caller's Explain reads meanwhile.
#[test]
fn the_explain_job_holds_its_turn_while_it_reads() {
    let turns = crate::read_turns::ReadTurns::default();
    let mut held_while_reading = None;
    let reply = session::explain_in_turn(&turns, Instant::now() + WAIT, || {
        held_while_reading = Some(turns.advice(Duration::ZERO).late_explain);
        Ok(Reply::Ack)
    });
    assert_eq!((held_while_reading, reply.is_ok()), (Some(true), true));
}

/// Item 572 (BC-3625): an `Explain` job whose turn is not free at its deadline answers `Timeout` and never reads.
#[test]
fn the_explain_job_never_reads_when_its_turn_is_not_free_at_its_deadline() {
    let turns = crate::read_turns::ReadTurns::default();
    assert!(turns.take_relabel(&std::sync::atomic::AtomicBool::new(false)));
    let mut reads = 0;
    let reply =
        session::explain_in_turn(&turns, Instant::now() + Duration::from_millis(50), || {
            reads += 1;
            Ok(Reply::Ack)
        });
    assert_eq!(
        (reply.map_err(|e| e.0).err(), reads),
        (Some(ErrorCode::Timeout), 0)
    );
}

/// Item 572 (BC-3625): an `Advice` evaluated on the query pool (the background worker did not start) waits while an
/// `Explain` reads, so their peaks do not add up, then answers as it does alone.
#[test]
fn os_an_advice_on_the_pool_waits_while_an_explain_reads() {
    let (h, _) = explain_store("ipc-pool-advice-turn");
    let (server, _name) = start(
        Limits::default(),
        LiveRing::default(),
        h.dir.join("perfy.db"),
    );
    let ask = || session::advice_on_pool(&server.ctx, "S-1-5-21-1", None).is_ok();
    let alone = ask();
    let explain = server.ctx.turns.explain(Instant::now() + WAIT);
    let (waiting, during) = std::thread::scope(|scope| {
        let asker = scope.spawn(ask);
        std::thread::sleep(Duration::from_millis(300));
        let waiting = !asker.is_finished();
        drop(explain);
        (waiting, asker.join().expect("asker"))
    });
    server.stop();
    assert_eq!((waiting, during), (true, alone));
}

/// A server on `name`'s store with a query timeout of 300 ms, whose read turn a relabel step holds (item 602). The
/// 1 MiB of blocks parked under that turn only stand in for "the turn was not taken", since taking it frees them: the
/// relabel worker parks only as it gives its turn back (`Pacer::rest`), so in production nothing is parked while a
/// step holds it.
fn pool_advice_held_past_its_deadline(name: &str) -> (crate::analytics::tests::Harness, IpcServer) {
    let (h, _) = explain_store(name);
    let limits = Limits {
        query_timeout: Duration::from_millis(300),
        ..Limits::default()
    };
    let (server, _name) = start(limits, LiveRing::default(), h.dir.join("perfy.db"));
    let turns = &server.ctx.turns;
    assert!(turns.take_relabel(&std::sync::atomic::AtomicBool::new(false)));
    turns.park(Some(perfy_store::kept_blocks::DecodedBlocks::new(1 << 20)));
    (h, server)
}

/// Item 602 (BC-3625): an `Advice` on the query pool whose turn a relabel step holds past the query timeout answers
/// `Timeout`, and its job leaves its query thread and its caller's job slots by its deadline instead of waiting the
/// whole `ADVICE_WAIT` (10 s). Before the item the job waited 10 s, holding a thread and a slot.
#[test]
fn os_a_pool_advice_held_past_its_deadline_times_out_and_leaves_its_thread_and_slot() {
    let (_h, server) = pool_advice_held_past_its_deadline("ipc-pool-advice-deadline");
    let sid = "S-1-5-21-1";
    let answer = session::advice_on_pool(&server.ctx, sid, None).map_err(|e| e.0);
    // Both job slots of the caller are free once the job has ended (its slot is dropped as its closure returns).
    let t = Instant::now();
    let both_slots_free = || {
        let first = server.ctx.begin_job(sid);
        first.is_some() && server.ctx.begin_job(sid).is_some()
    };
    let mut left = both_slots_free();
    while !left && t.elapsed() < Duration::from_secs(1) {
        std::thread::sleep(Duration::from_millis(10));
        left = both_slots_free();
    }
    server.ctx.turns.release_relabel();
    server.stop();
    assert_eq!((answer.err(), left), (Some(ErrorCode::Timeout), true));
}

/// Item 602 (BC-3625): the job of a pool `Advice` whose deadline passed while it waited never takes the turn nor
/// evaluates: the blocks parked under the relabel's turn are still there (the helper's stand-in for the turn not
/// taken) and `AdviceStatus` records no evaluation (before the item it took the turn late, which freed them, and
/// recorded a failed evaluation 'past its deadline').
#[test]
fn os_a_pool_advice_past_its_deadline_neither_takes_the_turn_nor_records_an_evaluation() {
    let (_h, server) = pool_advice_held_past_its_deadline("ipc-pool-advice-no-turn");
    let answer = session::advice_on_pool(&server.ctx, "S-1-5-21-1", None).map_err(|e| e.0);
    // Wait for the job to end, whichever way it ends (before the item: after `ADVICE_WAIT`).
    let t = Instant::now();
    while server.ctx.turns.evaluation_waits() && t.elapsed() < Duration::from_secs(20) {
        std::thread::sleep(Duration::from_millis(10));
    }
    let status = server.ctx.advice.status();
    let parked = server.ctx.turns.unpark().is_some();
    server.ctx.turns.release_relabel();
    server.stop();
    assert_eq!(
        (answer.err(), status.evaluations, status.last, parked),
        (Some(ErrorCode::Timeout), 0, None, true)
    );
}

#[test]
fn notes_are_limited_per_minute_and_per_utc_day() {
    let mut notes = Notes::default();
    let start = Instant::now();
    let day = 20_000;
    for i in 0..NOTES_PER_DAY {
        // Ten a minute: one every 6 s.
        let at = start + Duration::from_secs(6 * u64::from(i));
        assert_eq!(notes.admit("S-1-5-21-1", at, day), Ok(()), "note {i}");
    }
    let later = start + Duration::from_secs(6 * u64::from(NOTES_PER_DAY) + 60);
    assert_eq!(notes.admit("S-1-5-21-1", later, day), Err(NoteLimit::Day));
    assert_eq!(
        notes.admit("S-1-5-21-2", later, day),
        Ok(()),
        "another account"
    );
    assert_eq!(
        notes.admit("S-1-5-21-1", later, day + 1),
        Ok(()),
        "the next day"
    );
    for _ in 1..NOTES_PER_MINUTE {
        assert_eq!(notes.admit("S-1-5-21-1", later, day + 1), Ok(()));
    }
    assert_eq!(
        notes.admit("S-1-5-21-1", later, day + 1),
        Err(NoteLimit::Minute)
    );
}

/// Protocol 4: `Sessions` is answered over the pipe from the store (an empty one here), and a range over 31 days
/// is refused with `BadRequest` before any read, keeping the connection.
#[test]
fn os_sessions_are_served_and_long_ranges_refused_over_the_pipe() {
    use perfy_wire::sessions::SessionsRequest;
    let dir = TestDir::new("ipc-v4-sessions");
    drop(open(&dir.join("perfy.db"), Access::ReadWrite).expect("store"));
    let (server, name) = start(Limits::default(), LiveRing::default(), dir.join("perfy.db"));
    let mut c = client(&name);
    let t = |s: i64| Timestamp::from_secs(1_790_000_000 + s);
    let too_long = SessionsRequest {
        from: t(0),
        to: t(31 * 86_400 + 1),
        workload: None,
    };
    let e = c
        .request(Request::Sessions(too_long), WAIT)
        .expect_err("too long");
    assert_eq!(code(e), ErrorCode::BadRequest);
    let ok = SessionsRequest {
        to: t(86_400),
        ..too_long
    };
    let Reply::Sessions(r) = c.request(Request::Sessions(ok), WAIT).expect("sessions") else {
        panic!("not a sessions reply");
    };
    assert!(r.sessions.is_empty() && r.events.is_empty());
    assert_eq!((r.from, r.to), (ok.from, ok.to));
    drop(c);
    server.stop();
}

/// Adds one sealed chunk of `valid` samples (and its series) to the store at `db`.
fn add_chunk(db: &std::path::Path, series: i64, valid: i64) {
    let conn = open(db, Access::ReadWrite).expect("open");
    let unit: i64 = conn
        .query_row("SELECT id FROM unit LIMIT 1", [], |r| r.get(0))
        .expect("unit");
    conn.execute(
        "INSERT OR IGNORE INTO metric (id, name, unit, kind) VALUES (1, 'cpu.util', ?1, 1)",
        [unit],
    )
    .expect("metric");
    conn.execute(
        "INSERT OR IGNORE INTO sample_group (id, name, period_us) VALUES (1, 'fast', 1000000)",
        [],
    )
    .expect("group");
    conn.execute(
        "INSERT INTO entity (id, stable_key, first_seen, last_seen) VALUES (?1, ?2, 0, 0)",
        (series, format!("e{series}")),
    )
    .expect("entity");
    conn.execute(
        "INSERT INTO series (id, metric, entity, source, sample_group, scale) VALUES (?1, 1, ?1, 'x', 1, 1.0)",
        [series],
    )
    .expect("series");
    conn.execute(
        "INSERT INTO raw_chunk (series, block_start, valid_count, data) VALUES (?1, 0, ?2, zeroblob(64))",
        [series, valid],
    )
    .expect("chunk");
}

/// N3-CPU (BC-980): the Diagnostics reply's stored-sample totals scan every raw chunk, process block and rollup
/// of the store (about 13 ms per day of data); the UI asks for Diagnostics every 5 s, so they are computed at
/// most once per `STORED_TOTALS_MAX_AGE` and reused in between. N4-F01-04: the request that finds them stale
/// answers with the last ones; the scan it starts stores the new ones.
#[test]
fn diagnostics_reuse_the_stored_totals_for_their_max_age() {
    let dir = TestDir::new("ipc-diag-totals");
    let db = dir.join("perfy.db");
    add_chunk(&db, 1, 100);
    let host = HostView {
        state: perfy_wire::ui::ServiceState::Running,
        providers: Vec::new(),
        config_error: false,
        last_stage_commit: None,
        analytics: None,
        frame_timing: None,
        disk_full: false,
        store_error: false,
    };
    let totals = handlers::StoredTotals::new(crate::logging::null());
    let t0 = std::time::Instant::now();
    let samples = |at: std::time::Instant| {
        handlers::diagnostics(&db, Duration::ZERO, &host, &Redaction::none(), &totals, at)
            .expect("diagnostics")
            .stored_samples
    };
    let first = totals.get_waiting(&db, t0, Duration::from_secs(30));
    add_chunk(&db, 2, 50);
    let reused = samples(t0 + Duration::from_secs(60));
    let stale = samples(t0 + handlers::STORED_TOTALS_MAX_AGE);
    let idle = totals.wait_idle();
    let refreshed = samples(t0 + handlers::STORED_TOTALS_MAX_AGE);
    assert_eq!(
        (first.map(|t| t.0), reused, stale, idle, refreshed),
        (Ok(100), 100, 100, true, 150)
    );
}

/// A totals scan that waits while the file `slow-scan` lies next to the database (at most 20 s), then reads the
/// store; interrupted, it fails as a scan cut short.
fn scan_after_marker(
    db: &std::path::Path,
    wall: Timestamp,
) -> Result<handlers::Scanned, handlers::Refusal> {
    let until = std::time::Instant::now() + Duration::from_secs(20);
    while db.with_file_name("slow-scan").exists() && std::time::Instant::now() < until {
        if perfy_store::interrupt::interrupted() {
            return Err((ErrorCode::Internal, "the scan was interrupted".to_owned()));
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    handlers::scan_store(db, wall)
}

/// BOUND, N4-F01-04 (BC-1001): no `Diagnostics` reply waits for the scan of the stored-sample totals once totals
/// exist: a request that finds them stale answers at once with the last totals while the scan thread reads the
/// store, and a request after that scan gets its totals. Regression (next step 45): before the first totals, a
/// request waits for the scan in progress and answers with its real totals, never 0, which the window showed as an
/// empty store. Event-driven (FLAKY-LOAD): the scan is released once the request waits.
#[test]
fn diagnostics_do_not_wait_for_another_requests_scan_of_the_totals() {
    let dir = TestDir::new("ipc-diag-totals-busy");
    let db = dir.join("perfy.db");
    let marker = dir.join("slow-scan");
    add_chunk(&db, 1, 100);
    std::fs::write(&marker, b"").expect("marker");
    let totals = handlers::StoredTotals::with_scan(
        Duration::from_secs(60),
        scan_after_marker,
        crate::logging::null(),
    );
    let t0 = std::time::Instant::now();
    let first = std::thread::scope(|s| {
        let request = s.spawn(|| totals.get_waiting(&db, t0, Duration::from_secs(60)));
        let deadline = std::time::Instant::now() + Duration::from_secs(30);
        while totals.waiting() == 0 && std::time::Instant::now() < deadline {
            std::thread::yield_now();
        }
        std::fs::remove_file(&marker).expect("marker removed");
        request.join().expect("request").map(|t| t.0)
    });
    add_chunk(&db, 2, 50);
    std::fs::write(&marker, b"").expect("marker");
    let stale = t0 + handlers::STORED_TOTALS_MAX_AGE;
    let during = totals.get(&db, stale).map(|t| t.0);
    std::fs::remove_file(&marker).expect("marker removed");
    let idle = totals.wait_idle();
    let after = totals.get(&db, stale).map(|t| t.0);
    assert_eq!(
        (first, during, idle, after),
        (Ok(100), Ok(100), true, Ok(150)),
        "the first totals, the last ones during the scan, the scan's"
    );
}

/// N4-COL-05 (BC-1001): before the first totals, a request that meets a scan which does not end (a scan longer than
/// the query time-out) waits at most its bound and answers with 0 totals, so the rest of the `Diagnostics` reply
/// still arrives; the scan, once it ends, stores its totals for the next request.
#[test]
fn a_request_before_the_first_totals_waits_for_another_scan_at_most_its_bound() {
    let dir = TestDir::new("ipc-diag-totals-bound");
    let db = dir.join("perfy.db");
    let marker = dir.join("slow-scan");
    add_chunk(&db, 1, 100);
    std::fs::write(&marker, b"").expect("marker");
    let totals = handlers::StoredTotals::with_scan(
        Duration::from_secs(60),
        scan_after_marker,
        crate::logging::null(),
    );
    let t0 = std::time::Instant::now();
    let got = totals.get_waiting(&db, t0, Duration::from_millis(50));
    std::fs::remove_file(&marker).expect("marker removed");
    let idle = totals.wait_idle();
    assert_eq!(
        (got, idle, totals.get(&db, t0).map(|t| t.0)),
        (Ok((0, 0)), true, Ok(100)),
        "an answer without totals while the scan goes on, then its totals"
    );
}

/// A totals scan that runs until its job is interrupted (at most 120 s, longer than every time-out of the tests that
/// use it) while the file `slow-scan` lies next to the database, as a scan of a large store on a slow disk does; the
/// store's own scan otherwise.
fn slow_while_marked(
    db: &std::path::Path,
    wall: Timestamp,
) -> Result<handlers::Scanned, handlers::Refusal> {
    if db.with_file_name("slow-scan").exists() {
        let until = std::time::Instant::now() + Duration::from_secs(120);
        while !perfy_store::interrupt::interrupted() && std::time::Instant::now() < until {
            std::thread::sleep(Duration::from_millis(2));
        }
        return Err((ErrorCode::Internal, "the scan was interrupted".to_owned()));
    }
    handlers::scan_store(db, wall)
}

/// N4-DSR-F-03 (BC-1001): a request before the first totals answers within the query time-out even when the scan
/// would outlast it: the scan is interrupted at its bound, and the `Diagnostics` reply comes with 0 totals and the
/// rest of its fields. The scan stores nothing, so a later scan that finishes ([`handlers::TOTALS_RETRY`] after it,
/// N4-F01-04) stores the totals. Before, the request itself timed out (and the window's refresh stopped at
/// `Diagnostics`). BC-2891: the query time-out is 100 times the scan's bound and shorter than the scan unbounded, so
/// that load cannot change the answer; the later scan is asked for once the cut-short one has ended (its thread runs
/// below normal priority, and a request while it still runs starts no scan).
#[test]
fn a_totals_scan_longer_than_the_query_time_out_still_gives_a_diagnostics_reply() {
    let dir = TestDir::new("ipc-diag-totals-slow-scan");
    let db = dir.join("perfy.db");
    add_chunk(&db, 1, 100);
    std::fs::write(dir.join("slow-scan"), b"").expect("marker");
    let totals = Arc::new(handlers::StoredTotals::with_scan(
        Duration::from_millis(200),
        slow_while_marked,
        crate::logging::null(),
    ));
    let host = HostView {
        state: perfy_wire::ui::ServiceState::Running,
        providers: Vec::new(),
        config_error: false,
        last_stage_commit: None,
        analytics: None,
        frame_timing: None,
        disk_full: false,
        store_error: false,
    };
    let pool = pool::QueryPool::start(1, 1, crate::logging::null()).expect("pool");
    let (t, path) = (Arc::clone(&totals), db.clone());
    // A query time-out of 20 s, 100 times the scan's bound.
    let reply = pool.run(Duration::from_secs(20), move || {
        handlers::diagnostics(
            &path,
            Duration::ZERO,
            &host,
            &Redaction::none(),
            &t,
            std::time::Instant::now(),
        )
        .map(|r| (r.stored_samples, r.proto_version, r.db_bytes > 0))
    });
    assert_eq!(
        reply,
        Ok(Ok((0, perfy_wire::ui::PROTO_VERSION, true))),
        "a reply with 0 totals and the rest of its fields"
    );
    std::fs::remove_file(dir.join("slow-scan")).expect("marker removed");
    assert!(totals.wait_idle(), "the cut-short scan ended");
    let mut now = std::time::Instant::now() + handlers::TOTALS_RETRY;
    let mut later = totals.get(&db, now).map(|t| t.0);
    // #147 (BC-2910): under a full gate's load the later scan, on its below-normal thread, can outlast the test's
    // 200 ms bound and store nothing; it is asked again at its next retry time, as the service would, until one
    // finishes.
    for _ in 0..5 {
        if later == Ok(100) {
            break;
        }
        assert!(totals.wait_idle(), "the later scan ended");
        now += handlers::STORED_TOTALS_MAX_AGE;
        later = totals.get(&db, now).map(|t| t.0);
    }
    assert_eq!(later, Ok(100), "a later scan");
    add_chunk(&db, 2, 50);
    assert_eq!(
        totals.get(&db, now).map(|t| t.0),
        Ok(100),
        "the later scan stored its totals"
    );
    assert_eq!(pool.stop_within(Duration::from_secs(5)), 0);
}

/// The scans of [`cut_short_every_time`].
static CUT_SHORT_SCANS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

/// A totals scan that never finishes within its bound (a large store on a slow disk): it runs until it is
/// interrupted (at most 20 s).
fn cut_short_every_time(
    _: &std::path::Path,
    _: Timestamp,
) -> Result<handlers::Scanned, handlers::Refusal> {
    CUT_SHORT_SCANS.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    let until = std::time::Instant::now() + Duration::from_secs(20);
    while !perfy_store::interrupt::interrupted() && std::time::Instant::now() < until {
        std::thread::sleep(Duration::from_millis(2));
    }
    Err((ErrorCode::Internal, "the scan was interrupted".to_owned()))
}

/// N4-F01-04 (BC-980, review probe PR4): a store whose totals scan is always cut short is not scanned again by each
/// `Diagnostics` request (the window asks every 5 s): the requests answer 0 totals and one scan runs. Before, every
/// request without fresh totals scanned for the whole bound (4 scans of 4 requests).
#[test]
fn a_totals_scan_always_cut_short_is_not_run_again_by_every_request() {
    let dir = TestDir::new("ipc-diag-totals-cut-short");
    let db = dir.join("perfy.db");
    add_chunk(&db, 1, 100);
    let totals = handlers::StoredTotals::with_scan(
        Duration::from_millis(300),
        cut_short_every_time,
        crate::logging::null(),
    );
    let t0 = std::time::Instant::now();
    let replies: Vec<_> = (0..4u64)
        .map(|n| totals.get(&db, t0 + Duration::from_secs(5 * n)))
        .collect();
    let scans = CUT_SHORT_SCANS.load(std::sync::atomic::Ordering::SeqCst);
    assert_eq!((replies, scans), (vec![Ok((0, 0)); 4], 1));
}

/// N4-F01-05 (review probe PR3): the totals scan is not request work. A `Diagnostics` request that finds the
/// totals stale while their scan would outlast its time-out (10 s against the scan's 60 s bound) answers with the
/// last totals, and its query thread is free for the next job at once, so the pool's bound (a request's time-out
/// plus `INTERRUPT_REPEAT`) holds. Before, the request scanned in its own interrupt scope, which the job's time-out
/// did not reach: it was answered `Timeout` and its thread stayed in the scan until the scan's bound. BC-2891: the
/// time-outs were 300 ms against a 2 s bound, which a loaded machine could exceed without any scan in the way.
#[test]
fn a_stale_totals_scan_holds_no_query_thread() {
    let dir = TestDir::new("ipc-diag-totals-no-thread");
    let db = dir.join("perfy.db");
    add_chunk(&db, 1, 100);
    let totals = Arc::new(handlers::StoredTotals::with_scan(
        Duration::from_secs(60),
        slow_while_marked,
        crate::logging::null(),
    ));
    let t0 = std::time::Instant::now();
    let first = totals.get_waiting(&db, t0, Duration::from_secs(30));
    std::fs::write(dir.join("slow-scan"), b"").expect("marker");
    let host = HostView {
        state: perfy_wire::ui::ServiceState::Running,
        providers: Vec::new(),
        config_error: false,
        last_stage_commit: None,
        analytics: None,
        frame_timing: None,
        disk_full: false,
        store_error: false,
    };
    let pool = pool::QueryPool::start(1, 1, crate::logging::null()).expect("pool");
    let (t, path) = (Arc::clone(&totals), db.clone());
    let stale = t0 + handlers::STORED_TOTALS_MAX_AGE;
    let reply = pool.run(Duration::from_secs(10), move || {
        handlers::diagnostics(&path, Duration::ZERO, &host, &Redaction::none(), &t, stale)
            .map(|r| r.stored_samples)
    });
    // The next job gets the thread within its own 10 s, while the scan runs on.
    let next = pool.run(Duration::from_secs(10), || 1u8);
    std::fs::remove_file(dir.join("slow-scan")).expect("marker removed");
    assert_eq!(
        (first.map(|t| t.0), reply, next),
        (Ok(100), Ok(Ok(100)), Ok(1))
    );
    assert_eq!(pool.stop_within(Duration::from_secs(5)), 0);
    assert_eq!(
        totals.stop_within(Duration::from_secs(10)),
        0,
        "the scan ends at the stop"
    );
}

/// The scans of [`runs_until_stopped`].
static STOPPED_SCANS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

/// A totals scan that runs until it is interrupted (at most 120 s, longer than its test waits for the stop).
fn runs_until_stopped(
    _: &std::path::Path,
    _: Timestamp,
) -> Result<handlers::Scanned, handlers::Refusal> {
    STOPPED_SCANS.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    let until = std::time::Instant::now() + Duration::from_secs(120);
    while !perfy_store::interrupt::interrupted() && std::time::Instant::now() < until {
        std::thread::sleep(Duration::from_millis(2));
    }
    Err((ErrorCode::Internal, "the scan was interrupted".to_owned()))
}

/// N4-F01R-02: the service stop interrupts the totals scan in progress (its bound is 30 s, and before the scan left
/// the query pool its thread was waited for and counted), and a request after the stop starts no scan. Before, the
/// scan read on until its bound and a queued `Diagnostics` started a new one. Item 601 (BC-3668): the scan's thread
/// runs below normal priority, so the test waits until the scan has begun before it stops it. The scan's bound and its
/// own end lie beyond the wait for the stop, so only the stop's interrupt ends it in time.
#[test]
fn the_stop_interrupts_the_totals_scan_and_starts_no_other() {
    let dir = TestDir::new("ipc-diag-totals-stop");
    let db = dir.join("perfy.db");
    add_chunk(&db, 1, 100);
    let totals = handlers::StoredTotals::with_scan(
        Duration::from_secs(120),
        runs_until_stopped,
        crate::logging::null(),
    );
    let scans = || STOPPED_SCANS.load(std::sync::atomic::Ordering::SeqCst);
    // Two such waits stay below nextest's limit of 120 s.
    let cap = Duration::from_secs(50);
    let t0 = std::time::Instant::now();
    let before = totals.get_waiting(&db, t0, Duration::from_millis(50));
    while scans() == 0 {
        assert!(t0.elapsed() < cap, "no scan began within {cap:?}");
        std::thread::sleep(Duration::from_millis(2));
    }
    let left = totals.stop_within(cap);
    let scanning = totals.scanning();
    // Due again, long after the scan that stored nothing.
    let after = totals.get_waiting(&db, t0 + handlers::STORED_TOTALS_MAX_AGE, Duration::ZERO);
    assert_eq!(
        (before, left, scanning, after, scans()),
        (Ok((0, 0)), 0, false, Ok((0, 0)), 1)
    );
}

/// A log target that panics on every record: a fault outside the totals scan's own panic boundary.
struct PanickingTarget;

impl perfy_model::log::LogWriter for PanickingTarget {
    fn write_record(&mut self, _: Timestamp, _: &str) -> std::io::Result<()> {
        panic!("the log target failed")
    }
}

/// What the scripted scans store: 7 samples of 70 bytes, and no profile.
fn seven() -> handlers::Scanned {
    handlers::Scanned {
        samples: 7,
        bytes: 70,
        ..Default::default()
    }
}

/// The scans of [`fails_then_seven`].
static PANIC_SCANS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

/// A totals scan that fails the first time, then gives 7 samples of 70 bytes.
fn fails_then_seven(
    _: &std::path::Path,
    _: Timestamp,
) -> Result<handlers::Scanned, handlers::Refusal> {
    if PANIC_SCANS.fetch_add(1, std::sync::atomic::Ordering::SeqCst) == 0 {
        return Err((ErrorCode::Internal, "disk I/O error".to_owned()));
    }
    Ok(seven())
}

/// N4-F01R-03: a panic in the totals scan thread outside the scan itself (here in the log of its failure) still ends
/// the scan: the waiting request answers, and a later one starts a scan that stores the totals. Before, `running`
/// stayed set for the service's lifetime: no scan started again, and every request before the first totals waited
/// its whole bound.
#[test]
fn a_panic_in_the_totals_scan_thread_still_ends_the_scan() {
    let dir = TestDir::new("ipc-diag-totals-panic");
    let db = dir.join("perfy.db");
    add_chunk(&db, 1, 100);
    let log = crate::logging::null();
    log.set_level(perfy_model::log::Level::Warn);
    log.add_target(
        Box::new(PanickingTarget),
        perfy_model::log::Level::Warn,
        false,
    );
    let totals = handlers::StoredTotals::with_scan(Duration::from_secs(60), fails_then_seven, log);
    let t0 = std::time::Instant::now();
    let first = totals.get_waiting(&db, t0, Duration::from_secs(2));
    let idle = totals.wait_idle();
    // BC-2891: the wait ends when the scan does; 1 s was too short for a below-normal scan thread under load.
    let later = totals.get_waiting(
        &db,
        t0 + handlers::STORED_TOTALS_MAX_AGE,
        Duration::from_secs(30),
    );
    assert_eq!((first, idle, later), (Ok((0, 0)), true, Ok((7, 70))));
}

/// The scans of [`fails_but_the_third_time`].
static FAILING_SCANS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

/// A totals scan that fails without an interrupt (an SQLite I/O or corruption error), except the third time, which
/// gives 7 samples of 70 bytes.
fn fails_but_the_third_time(
    _: &std::path::Path,
    _: Timestamp,
) -> Result<handlers::Scanned, handlers::Refusal> {
    if FAILING_SCANS.fetch_add(1, std::sync::atomic::Ordering::SeqCst) == 2 {
        return Ok(seven());
    }
    Err((
        ErrorCode::Internal,
        "database disk image is malformed".to_owned(),
    ))
}

/// N4-F01-03 (BC-1001, review probe PR2): a totals scan that fails without an interrupt does not fail the
/// `Diagnostics` reply: it comes with the last totals (0 before the first ones) and the rest of its fields, nothing
/// is stored, and the error is logged once per run of failed scans. Before, the request was answered `Internal`
/// and the window dropped its connection, to scan again on the next one.
#[test]
fn a_failed_totals_scan_still_gives_a_diagnostics_reply() {
    let dir = TestDir::new("ipc-diag-totals-failed-scan");
    let db = dir.join("perfy.db");
    add_chunk(&db, 1, 100);
    let memory = perfy_model::log::Memory::default();
    let log = crate::logging::null();
    log.set_level(perfy_model::log::Level::Warn);
    log.add_target(
        Box::new(memory.clone()),
        perfy_model::log::Level::Warn,
        false,
    );
    let totals = handlers::StoredTotals::with_scan(
        Duration::from_secs(3),
        fails_but_the_third_time,
        Arc::clone(&log),
    );
    let host = HostView {
        state: perfy_wire::ui::ServiceState::Running,
        providers: Vec::new(),
        config_error: false,
        last_stage_commit: None,
        analytics: None,
        frame_timing: None,
        disk_full: false,
        store_error: false,
    };
    let t0 = std::time::Instant::now();
    // Each request finds no fresh totals: failed, failed, the totals, failed.
    let replies: Vec<_> = (0..4u32)
        .map(|n| {
            let at = t0 + handlers::STORED_TOTALS_MAX_AGE * n;
            handlers::diagnostics(&db, Duration::ZERO, &host, &Redaction::none(), &totals, at)
                .map(|r| (r.stored_samples, r.db_bytes > 0))
        })
        .collect();
    assert!(totals.wait_idle(), "the last scan ended");
    let logged = memory
        .lines()
        .iter()
        .filter(|l| l.contains("database disk image is malformed"))
        .count();
    assert_eq!(
        (replies, logged),
        (
            vec![Ok((0, true)), Ok((0, true)), Ok((7, true)), Ok((7, true))],
            2
        )
    );
}

/// The totals of the store, each scan noted with the time it was dated with ([`counted_scan`]).
static SHARED_SCAN_TIMES: Mutex<Vec<Timestamp>> = Mutex::new(Vec::new());

fn counted_scan(
    db: &std::path::Path,
    wall: Timestamp,
) -> Result<handlers::Scanned, handlers::Refusal> {
    lock(&SHARED_SCAN_TIMES).push(wall);
    handlers::scan_store(db, wall)
}

/// Item 258, P-F07 (recommendation 11): the `Diagnostics` totals and the measured profile of the `Settings` reply
/// come from one scan of the store. Two rounds of both replies inside the totals' age run one scan. After that age
/// the `Settings` request starts the next scan and waits for it, so its profile is the new one, and the
/// `Diagnostics` reply after it reads the same scan. Before, each reply read the store for itself: three walks of
/// the chunk table per round. The scans are dated by the clock the totals were given (the store's).
#[test]
fn the_diagnostics_totals_and_the_settings_profile_come_from_one_scan() {
    let dir = TestDir::new("ipc-shared-totals");
    let db = dir.join("perfy.db");
    add_chunk(&db, 1, 100);
    let totals = handlers::StoredTotals::with_scan(
        Duration::from_secs(60),
        counted_scan,
        crate::logging::null(),
    );
    let day_one = Timestamp::from_secs(1_791_100_000);
    let clock = Arc::new(ManualClock::new(day_one));
    totals.set_clock(clock.clone());
    let wait = Duration::from_secs(30);
    let t0 = std::time::Instant::now();
    let at = |seconds: u64| t0 + Duration::from_secs(seconds);
    let first_profile = handlers::scan_store(&db, day_one)
        .expect("the first store")
        .profile;
    let first = (
        totals.get_waiting(&db, at(0), wait).map(|t| t.0),
        totals.profile(&db, at(1), wait),
        totals.get_waiting(&db, at(300), wait).map(|t| t.0),
        totals.profile(&db, at(301), wait),
        lock(&SHARED_SCAN_TIMES).len(),
    );
    add_chunk(&db, 2, 50);
    clock.advance_micros(600_000_000);
    let later = Timestamp::from_micros(day_one.micros() + 600_000_000);
    let second_profile = handlers::scan_store(&db, later)
        .expect("the second store")
        .profile;
    let stale = handlers::STORED_TOTALS_MAX_AGE.as_secs();
    let second = (
        totals.profile(&db, at(stale), wait),
        totals.get_waiting(&db, at(stale + 1), wait).map(|t| t.0),
    );
    let dated = lock(&SHARED_SCAN_TIMES).clone();
    assert_ne!(
        first_profile, second_profile,
        "the second chunk must change the profile, or the test cannot tell the scans apart"
    );
    assert_eq!(
        (first, second, dated),
        (
            (
                Ok(100),
                Some(first_profile),
                Ok(100),
                Some(first_profile),
                1
            ),
            (Some(second_profile), Ok(150)),
            vec![day_one, later],
        )
    );
}

/// Item 258: a `Settings` request waits for the scan it started at most its wait (the query time-out in the
/// service) and then carries the last profile read: none before the first scan ended. The scan goes on, and the
/// next request gets its profile.
#[test]
fn a_settings_profile_waits_for_the_scan_at_most_its_wait() {
    let dir = TestDir::new("ipc-profile-wait");
    let db = dir.join("perfy.db");
    add_chunk(&db, 1, 100);
    std::fs::write(dir.join("slow-scan"), b"").expect("the marker");
    let totals = handlers::StoredTotals::with_scan(
        Duration::from_secs(60),
        scan_after_marker,
        crate::logging::null(),
    );
    let t0 = std::time::Instant::now();
    let during = totals.profile(&db, t0, Duration::from_millis(50));
    let waited = t0.elapsed() >= Duration::from_millis(50);
    let scanning = totals.scanning();
    std::fs::remove_file(dir.join("slow-scan")).expect("remove the marker");
    let idle = totals.wait_idle();
    let after = totals.profile(&db, t0, Duration::ZERO);
    assert_eq!(
        (during, waited, scanning, idle, after.is_some()),
        (None, true, true, true, true)
    );
}

/// H3-06 (BC-1054): a series with 2000 gaps in the range (a 1 s series with two samples, then three seconds
/// without) is answered with `MAX_GAPS` merged gaps that still hold every missing second, in a reply that fits
/// the wire; before, the whole query was refused as too large.
#[test]
fn a_series_with_more_gaps_than_the_wire_carries_is_answered_with_merged_gaps() {
    let dir = TestDir::new("ipc-many-gaps");
    let db = dir.join("perfy.db");
    let mut w = Writer::resume(
        open(&db, Access::ReadWrite).expect("open"),
        StagePolicy::default(),
    )
    .expect("writer");
    crate::analytics::tests::no_flush(&w);
    w.register_group(GroupId(1), "1s", 1_000_000)
        .expect("group");
    let desc = |metric: &str| SeriesDesc {
        key: SeriesKey {
            metric: MetricName::new(metric).expect("metric"),
            entity: EntityKey::system(),
            source: SourceName::new("synthetic").expect("source"),
        },
        unit: Unit::Count,
        kind: SeriesKind::Gauge,
        resolution: Resolution::new(1.0).expect("lsb"),
        counter_bits: None,
    };
    let sparse = w
        .register_series(&desc("test.sparse"), GroupId(1), Timestamp::from_secs(0))
        .expect("series");
    let t0 = 1_791_100_000i64;
    // Two samples a second apart, then three seconds without one: 2000 separate gaps.
    for t in (0..2001i64).flat_map(|n| [5 * n, 5 * n + 1]) {
        let f = GroupFrame {
            group: GroupId(1),
            tick: Timestamp::from_secs(t0 + t),
            samples: vec![(
                sparse,
                Sample {
                    value: Some(t as f64),
                    flags: SampleFlags::NONE,
                },
            )],
        };
        w.accept(&f).expect("accept");
    }
    w.stage().expect("stage");
    drop(w);
    let to = t0 + 5 * 2001;
    let q = perfy_wire::ui::SeriesQuery {
        ids: vec![sparse],
        from: Timestamp::from_secs(t0),
        to: Timestamp::from_secs(to),
        px: 8192,
    };
    let means = handlers::query_means(
        &db,
        &std::sync::Arc::new(perfy_store::shared_open::SharedOpenBlock::new()),
        &q,
    )
    .expect("answered, not refused");
    let gaps = &means.series[0].gaps;
    assert_eq!(
        gaps.len(),
        perfy_wire::ui::MAX_GAPS,
        "2000 gaps merged to the cap"
    );
    // The seconds t0 + 5n + 2 to + 4 are missing; each stays inside a gap.
    let inside = |t: i64| {
        gaps.iter()
            .any(|g| g.from.micros() <= t * 1_000_000 && t * 1_000_000 < g.to.micros())
    };
    assert!(
        (0..2000i64).all(|n| (2..5).all(|k| inside(t0 + 5 * n + k))),
        "every missing second stays inside a gap"
    );
    assert!(
        perfy_wire::codec::to_bytes(&means.clone().split().0).is_ok(),
        "the reply fits the wire"
    );
    // POWER-COVERAGE (v6): the same envelopes with the 1 s period and one sample per filled column.
    let shared = std::sync::Arc::new(perfy_store::shared_open::SharedOpenBlock::new());
    let coverage = handlers::query_coverage(&db, &shared, &q).expect("answered");
    assert_eq!(coverage.clone().into_means(), means);
    let (_, _, counts) = coverage.split();
    assert_eq!(counts[0].period_us, 1_000_000);
    assert_eq!(
        counts[0].samples.iter().map(|n| u64::from(*n)).sum::<u64>(),
        2 * 2001,
        "every sample counted once"
    );
}

/// ADVICE-BG: the worker's evaluation is timed per part and its times come back from `AdviceStatus` (protocol 5),
/// from memory; before any evaluation the status has none.
#[test]
fn os_advice_status_returns_the_part_times_of_the_last_evaluation() {
    use perfy_wire::advice::EvaluationOutcome;
    let dir = TestDir::new("ipc-v5-advice-status");
    drop(open(&dir.join("perfy.db"), Access::ReadWrite).expect("store"));
    let limits = Limits {
        advice: super::advice_bg::Schedule {
            min_gap: Duration::ZERO,
            ..super::advice_bg::Schedule::default()
        },
        ..Limits::default()
    };
    let (server, name) = start(limits, LiveRing::default(), dir.join("perfy.db"));
    let mut c = client(&name);
    let Reply::AdviceStatus(before) = c.request(Request::AdviceStatus, WAIT).expect("status")
    else {
        panic!("not an advice status");
    };
    assert_eq!((before.evaluations, before.last.is_none()), (0, true));
    // The first request brings the worker's first evaluation forward.
    let started = Instant::now();
    let a = loop {
        match c.request(Request::Advice { at: None }, WAIT) {
            Ok(Reply::Advice(a)) => break a,
            Err(ClientError::Server(r)) if r.is_preparing() && started.elapsed() < WAIT * 4 => {
                std::thread::sleep(Duration::from_millis(20));
            }
            other => panic!("{other:?}"),
        }
    };
    let at = a.at;
    let Reply::AdviceStatus(s) = c.request(Request::AdviceStatus, WAIT).expect("status") else {
        panic!("not an advice status");
    };
    let last = s.last.expect("last evaluation");
    let names: Vec<&str> = last.parts.iter().map(|p| p.name.as_str()).collect();
    for part in [
        "memory (D4)",
        "cross scan",
        "game VRAM",
        "X3D placement",
        "workload rules",
    ] {
        assert!(names.contains(&part), "{part} in {names:?}");
    }
    let sum: u64 = last.parts.iter().map(|p| p.us).sum();
    assert!(sum <= last.total_us, "{sum} > {}", last.total_us);
    assert_eq!(
        (s.evaluations, last.outcome, s.computed_at),
        (1, EvaluationOutcome::Done, Some(at))
    );
    drop(c);
    server.stop();
}

/// ADVICE-PARTS: an `Advice` with a time is evaluated by the worker, not on the query pool: with a query time-out
/// far below the evaluation it is refused as "being prepared" (a busy reply) and then answered as of that time; a
/// time outside 2000-2200 is refused at once.
#[test]
fn os_advice_for_a_given_time_is_prepared_by_the_worker_past_the_query_time_out() {
    let dir = TestDir::new("ipc-advice-timed");
    drop(open(&dir.join("perfy.db"), Access::ReadWrite).expect("store"));
    let limits = Limits {
        query_timeout: Duration::from_millis(1),
        ..Limits::default()
    };
    let (server, name) = start(limits, LiveRing::default(), dir.join("perfy.db"));
    let mut c = client(&name);
    let at = Timestamp::from_secs(1_791_115_200);
    let first = c
        .request(Request::Advice { at: Some(at) }, WAIT)
        .expect_err("not ready yet");
    let ClientError::Server(r) = first else {
        panic!("not a refusal: {first}");
    };
    assert!(r.is_preparing() && r.is_busy(), "{r:?}");
    let started = Instant::now();
    let reply = loop {
        match c.request(Request::Advice { at: Some(at) }, WAIT) {
            Ok(Reply::Advice(a)) => break a,
            Err(ClientError::Server(r)) if r.is_preparing() && started.elapsed() < WAIT * 4 => {
                std::thread::sleep(Duration::from_millis(20));
            }
            other => panic!("{other:?}"),
        }
    };
    assert_eq!(reply.at, at);
    let early = c
        .request(
            Request::Advice {
                at: Some(Timestamp::from_secs(900_000_000)),
            },
            WAIT,
        )
        .expect_err("before 2000");
    let ClientError::Server(r) = early else {
        panic!("not a refusal: {early}");
    };
    assert_eq!(r.code, ErrorCode::BadRequest, "{r:?}");
    drop(c);
    server.stop();
}

/// ADVICE-BG: before the worker's first result an `Advice` without a time is refused as "being prepared" (a busy
/// reply) and brings the evaluation forward; once a result exists the request is answered from it within 100 ms.
#[test]
fn os_advice_answers_from_the_background_result_within_100_ms() {
    let dir = TestDir::new("ipc-advice-background");
    drop(open(&dir.join("perfy.db"), Access::ReadWrite).expect("store"));
    let limits = Limits {
        advice: super::advice_bg::Schedule {
            min_gap: Duration::ZERO,
            ..super::advice_bg::Schedule::default()
        },
        ..Limits::default()
    };
    let (server, name) = start(limits, LiveRing::default(), dir.join("perfy.db"));
    let mut c = client(&name);
    let first = c
        .request(Request::Advice { at: None }, WAIT)
        .expect_err("no result yet");
    let ClientError::Server(r) = first else {
        panic!("not a refusal: {first}");
    };
    assert!(r.is_preparing() && r.is_busy(), "{r:?}");
    let started = Instant::now();
    let reply = loop {
        match c.request(Request::Advice { at: None }, WAIT) {
            Ok(Reply::Advice(a)) => break a,
            Err(ClientError::Server(r)) if r.is_preparing() && started.elapsed() < WAIT * 4 => {
                std::thread::sleep(Duration::from_millis(20));
            }
            other => panic!("{other:?}"),
        }
    };
    let Reply::AdviceStatus(s) = c.request(Request::AdviceStatus, WAIT).expect("status") else {
        panic!("not an advice status");
    };
    assert_eq!(s.computed_at, Some(reply.at));
    // The best of three: one request on a loaded test machine may wait for a time slice.
    let fastest = (0..3)
        .map(|_| {
            let t = Instant::now();
            let r = c
                .request(Request::Advice { at: None }, WAIT)
                .expect("advice");
            assert!(matches!(r, Reply::Advice(_)));
            t.elapsed()
        })
        .min()
        .unwrap_or(Duration::MAX);
    assert!(fastest < Duration::from_millis(100), "took {fastest:?}");
    drop(c);
    server.stop();
}

/// Item 254 (P-F01): a server no client asks for the advice evaluates nothing, and still has the facts a user fixes
/// in Windows read again at their pace from the stored snapshot (each evaluation read them while it ran every 10
/// minutes); the first `Advice` then starts the first evaluation.
#[test]
fn os_the_facts_are_read_again_without_a_client_and_nothing_is_evaluated_until_one_asks() {
    use perfy_model::inventory::{Item, Snapshot};
    use std::sync::atomic::{AtomicU32, Ordering};
    let dir = TestDir::new("ipc-advice-facts");
    let db = dir.join("perfy.db");
    let mut w = Writer::new(
        open(&db, Access::ReadWrite).expect("open"),
        StagePolicy::default(),
    );
    crate::analytics::tests::no_flush(&w);
    let stored = Snapshot::new(
        Timestamp::from_secs(1_791_100_000),
        vec![Item::new("power.plan", "Balanced").expect("item")],
    )
    .expect("snapshot");
    w.record_inventory(&stored).expect("inventory");
    w.stage().expect("stage");
    drop(w);
    let limits = Limits {
        advice: super::advice_bg::Schedule {
            facts_every: Duration::from_millis(100),
            min_gap: Duration::ZERO,
            ..super::advice_bg::Schedule::default()
        },
        ..Limits::default()
    };
    let (server, name) = start(limits, LiveRing::default(), db);
    let readings = Arc::new(AtomicU32::new(0));
    let seen = Arc::clone(&readings);
    let read_from = stored.clone();
    server.set_refresh(Arc::new(move |previous: &Snapshot| {
        // The reading starts from the store's latest snapshot.
        assert!(previous.same_facts(&read_from), "{previous:?}");
        seen.fetch_add(1, Ordering::SeqCst);
        crate::advice_cmd::Refreshed::Fresh(previous.clone())
    }));
    let started = Instant::now();
    while readings.load(Ordering::SeqCst) < 3 && started.elapsed() < WAIT * 2 {
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(
        readings.load(Ordering::SeqCst) >= 3,
        "the facts were read {} times",
        readings.load(Ordering::SeqCst)
    );
    let mut c = client(&name);
    let Reply::AdviceStatus(before) = c.request(Request::AdviceStatus, WAIT).expect("status")
    else {
        panic!("not an advice status");
    };
    assert_eq!(
        (before.evaluations, before.running, before.computed_at),
        (0, false, None),
        "evaluated without a request"
    );
    let first = c
        .request(Request::Advice { at: None }, WAIT)
        .expect_err("no result yet");
    assert!(
        matches!(&first, ClientError::Server(r) if r.is_preparing()),
        "{first}"
    );
    let asked = Instant::now();
    loop {
        match c.request(Request::Advice { at: None }, WAIT) {
            Ok(Reply::Advice(_)) => break,
            Err(ClientError::Server(r)) if r.is_preparing() && asked.elapsed() < WAIT * 4 => {
                std::thread::sleep(Duration::from_millis(20));
            }
            other => panic!("{other:?}"),
        }
    }
    let Reply::AdviceStatus(after) = c.request(Request::AdviceStatus, WAIT).expect("status") else {
        panic!("not an advice status");
    };
    assert_eq!(after.evaluations, 1);
    drop(c);
    server.stop();
}

/// RND-SR-04 (DEC-172): a code-5 start mark of the caller's own process opens a render root, a code-3 one a BUILD
/// root, and a code-5 mark naming another process is refused without opening anything (the root rule of DEC-99
/// item 4). The run table is process-wide; nextest runs each test in a process of its own.
#[test]
fn a_render_start_mark_opens_a_render_root_of_the_caller_only() {
    use perfy_wire::ui::{Mark, MarkAction, MarkLabel, RunRoot, RunWorkload};
    let dir = TestDir::new("ipc-render-root");
    let db = dir.join("perfy.db");
    let w = Writer::resume(
        open(&db, Access::ReadWrite).expect("open"),
        StagePolicy::default(),
    )
    .expect("writer");
    crate::analytics::tests::no_flush(&w);
    let clock = Arc::new(ManualClock::new(Timestamp::from_secs(1_791_100_000)));
    let store = store_thread::spawn(
        w,
        clock.clone(),
        store_thread::Cadence::Every(store_thread::MAINTENANCE_EVERY),
    )
    .expect("writer thread");
    let (server, name) = start(
        Limits::default(),
        LiveRing::new(10_000_000, 1000, 100_000),
        db,
    );
    server.set_store(StoreLink {
        sender: store.sender(),
        clock,
        catalogue: perfy_store::catalogue::Revision::default(),
    });
    let mut c = client(&name);
    let own = RunRoot {
        pid: std::process::id(),
        create_time: perfy_win::selfproc::creation_time(perfy_win::selfproc::current())
            .expect("own creation time"),
    };
    let mark = |root: RunRoot, workload| {
        Request::Mark(Mark {
            action: MarkAction::Start,
            label: MarkLabel::new("render").expect("label"),
            run: None,
            root: Some(root),
            workload,
        })
    };
    let key = (u64::from(own.pid), own.create_time);
    let other = RunRoot {
        pid: own.pid.wrapping_add(4),
        ..own
    };
    let refused = c
        .request(mark(other, Some(RunWorkload::Render)), WAIT)
        .expect_err("not the caller");
    assert_eq!(code(refused), ErrorCode::BadRequest);
    assert!(
        perfy_collect::runs::roots().is_empty(),
        "a refused mark opens nothing"
    );
    assert_eq!(
        c.request(mark(own, Some(RunWorkload::Render)), WAIT)
            .expect("stored"),
        Reply::Ack
    );
    assert_eq!(perfy_collect::runs::roots(), [(key, true)]);
    perfy_collect::runs::close(key);
    assert_eq!(
        c.request(mark(own, None), WAIT).expect("stored"),
        Reply::Ack
    );
    assert_eq!(
        perfy_collect::runs::roots(),
        [(key, false)],
        "a start without a workload is BUILD"
    );
    perfy_collect::runs::close(key);
    drop(c);
    server.stop();
}

/// A pipe server whose notes go to a writer thread on a new store in `dir`, and that thread's handle.
fn notes_server(dir: &TestDir) -> (IpcServer, String, perfy_store::writer_thread::WriterHandle) {
    let db = dir.join("perfy.db");
    let w = Writer::resume(
        open(&db, Access::ReadWrite).expect("open"),
        StagePolicy::default(),
    )
    .expect("writer");
    crate::analytics::tests::no_flush(&w);
    let clock = Arc::new(ManualClock::new(Timestamp::from_secs(1_791_100_000)));
    let store = store_thread::spawn(
        w,
        clock.clone(),
        store_thread::Cadence::Every(store_thread::MAINTENANCE_EVERY),
    )
    .expect("writer thread");
    let (server, name) = start(Limits::default(), LiveRing::default(), db);
    server.set_store(StoreLink {
        sender: store.sender(),
        clock,
        catalogue: perfy_store::catalogue::Revision::default(),
    });
    (server, name, store)
}

/// A stop mark of `perfy run` with the wall time `wall_us`.
fn stop_mark(wall_us: u64) -> Request {
    use perfy_wire::ui::{Mark, MarkAction, MarkLabel, RunResult};
    Request::Mark(Mark {
        action: MarkAction::Stop,
        label: MarkLabel::new("build").expect("label"),
        run: Some(RunResult {
            wall_us,
            exit_code: 0,
            cpu_us: None,
        }),
        root: None,
        workload: None,
    })
}

/// R476-B1 (BC-66): a stop mark's wall time sets the span a `Compare` by its label reads, so a run longer than the
/// longest compare window is refused with `BadRequest` before the quota counts it; a run of 31 days is stored. Every
/// `u64` was stored before.
#[test]
fn a_stop_mark_of_a_run_longer_than_31_days_is_refused() {
    let dir = TestDir::new("ipc-long-run");
    let (server, name, _store) = notes_server(&dir);
    let mut c = client(&name);
    let refused = [u64::MAX, handlers::MAX_RUN_WALL_US + 1]
        .map(|wall| c.request(stop_mark(wall), WAIT).map_err(code).err());
    let stored = c.request(stop_mark(handlers::MAX_RUN_WALL_US), WAIT).ok();
    assert_eq!(
        (refused, stored),
        (
            [Some(ErrorCode::BadRequest), Some(ErrorCode::BadRequest)],
            Some(Reply::Ack)
        )
    );
    drop(c);
    server.stop();
}

/// R476-B9: a start mark that the writer's queue refuses (here: the writer thread has stopped) is answered
/// `Unavailable` and opens no run, so no process row is marked `in_run` for a run the store never heard of. The run
/// table is process-wide; nextest runs each test in a process of its own.
#[test]
fn a_start_mark_the_writer_refuses_opens_no_run() {
    use perfy_wire::ui::{Mark, MarkAction, MarkLabel, RunRoot};
    let dir = TestDir::new("ipc-refused-root");
    let (server, name, store) = notes_server(&dir);
    store.shutdown().expect("writer stopped");
    let mut c = client(&name);
    let own = RunRoot {
        pid: std::process::id(),
        create_time: perfy_win::selfproc::creation_time(perfy_win::selfproc::current())
            .expect("own creation time"),
    };
    let answer = c
        .request(
            Request::Mark(Mark {
                action: MarkAction::Start,
                label: MarkLabel::new("build").expect("label"),
                run: None,
                root: Some(own),
                workload: None,
            }),
            WAIT,
        )
        .map_err(code);
    assert_eq!(
        (answer, perfy_collect::runs::roots()),
        (Err(ErrorCode::Unavailable), Vec::new())
    );
    drop(c);
    server.stop();
}

/// R476b2 (review of R476-B9): a stop mark that is refused (here a run over 31 days) still closes the caller's own
/// run, whose command has ended; it returned before the close. The run table is process-wide; nextest runs each test
/// in a process of its own.
#[test]
fn a_refused_stop_mark_closes_the_callers_run() {
    use perfy_wire::ui::{Mark, MarkAction, MarkLabel, RunResult, RunRoot};
    let dir = TestDir::new("ipc-refused-stop");
    let (server, name, _store) = notes_server(&dir);
    let mut c = client(&name);
    let own = RunRoot {
        pid: std::process::id(),
        create_time: perfy_win::selfproc::creation_time(perfy_win::selfproc::current())
            .expect("own creation time"),
    };
    let mark = |action, run| {
        Request::Mark(Mark {
            action,
            label: MarkLabel::new("build").expect("label"),
            run,
            root: Some(own),
            workload: None,
        })
    };
    c.request(mark(MarkAction::Start, None), WAIT)
        .expect("started");
    let opened = perfy_collect::runs::roots().len();
    let refused = c
        .request(
            mark(
                MarkAction::Stop,
                Some(RunResult {
                    wall_us: handlers::MAX_RUN_WALL_US + 1,
                    exit_code: 0,
                    cpu_us: None,
                }),
            ),
            WAIT,
        )
        .map_err(code)
        .err();
    assert_eq!(
        (opened, refused, perfy_collect::runs::roots()),
        (1, Some(ErrorCode::BadRequest), Vec::new())
    );
    drop(c);
    server.stop();
}

/// The connection threads' loop turns so far (item 255).
fn session_turns(server: &IpcServer) -> u64 {
    server
        .ctx
        .session_turns
        .load(std::sync::atomic::Ordering::SeqCst)
}

/// The turn count once it no longer changes over 300 ms (the threads reached their waits); a thread that turns on a
/// timer never settles, and the test fails after 20 s.
pub(super) fn settled(turns: impl Fn() -> u64) -> u64 {
    let start = Instant::now();
    let mut last = turns();
    loop {
        std::thread::sleep(Duration::from_millis(300));
        let now = turns();
        if now == last {
            return now;
        }
        assert!(
            start.elapsed() < Duration::from_secs(20),
            "the turns never settle"
        );
        last = now;
    }
}

/// Item 255 (BC-2975): idle connection threads, one subscribed to an empty ring and one without a subscription,
/// make no loop turn over 1.5 s (before: about 30 each, a read with a 50 ms deadline); frames pushed into the ring
/// reach the subscriber in order without a poll period, a few turns for three frames; the subscription's wake-up is
/// registered with the ring while it exists.
#[test]
fn os_idle_connection_threads_do_not_wake_and_a_push_wakes_the_subscriber() {
    let ring = LiveRing::default();
    let (server, name) = start(Limits::default(), ring.clone(), PathBuf::from("absent.db"));
    let mut subscriber = client(&name);
    let sub = subscribe(&mut subscriber, SeriesSelection::All);
    let mut idle = client(&name);
    assert!(matches!(
        idle.request(Request::Status, WAIT),
        Ok(Reply::Status(_))
    ));
    let before = settled(|| session_turns(&server));
    std::thread::sleep(Duration::from_millis(1500));
    assert_eq!(session_turns(&server), before, "no turn while idle");
    assert_eq!(ring.wakers_registered(), 1, "the subscriber only");
    for s in 1..=3 {
        ring.push(frame(s, 5));
    }
    let mut got = Vec::new();
    while got.len() < 3 {
        match subscriber
            .next_push(WAIT)
            .expect("push")
            .expect("a push in time")
        {
            (id, Push::Frame(f)) => {
                assert_eq!(id, sub);
                got.push(secs(&f));
            }
            (_, other) => panic!("{other:?}"),
        }
    }
    assert_eq!(got, [1, 2, 3]);
    let after = settled(|| session_turns(&server));
    assert!(
        (1..=4).contains(&(after - before)),
        "{} turns for three frames",
        after - before
    );
    assert_eq!(
        subscriber
            .request(Request::Unsubscribe { sub_id: sub }, WAIT)
            .expect("ack"),
        Reply::Ack
    );
    let start = Instant::now();
    while ring.wakers_registered() != 0 {
        assert!(
            start.elapsed() < Duration::from_secs(20),
            "still registered"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
    server.stop();
}

/// Item 255: a request that arrives while a push is pending is answered and the push is sent.
#[test]
fn os_a_request_while_a_push_is_pending_is_answered_and_the_push_sent() {
    let ring = LiveRing::default();
    let (server, name) = start(Limits::default(), ring.clone(), PathBuf::from("absent.db"));
    let mut c = client(&name);
    let sub = subscribe(&mut c, SeriesSelection::All);
    for round in 0..20 {
        ring.push(frame(100 + round, 5));
        assert!(matches!(
            c.request(Request::Status, WAIT),
            Ok(Reply::Status(_))
        ));
        match c.next_push(WAIT).expect("push").expect("a push in time") {
            (id, Push::Frame(f)) => assert_eq!((id, secs(&f)), (sub, 100 + round)),
            (_, other) => panic!("{other:?}"),
        }
    }
    server.stop();
}

/// Item 255: the stop ends connection threads that wait without a deadline (a subscriber) or with the idle deadline
/// only, at once and not at a time-out of their own: the bounded stop finds none still running.
#[test]
fn os_the_stop_ends_idle_connection_threads() {
    let (server, name) = start(
        Limits::default(),
        LiveRing::default(),
        PathBuf::from("absent.db"),
    );
    let mut subscriber = client(&name);
    subscribe(&mut subscriber, SeriesSelection::All);
    let _idle = client(&name);
    settled(|| session_turns(&server));
    assert_eq!(server.stop_within(Duration::from_secs(20)), 0);
}

/// Review 531-tests-7 (CR-R10-F02): `TimelineNotRead` is one of the caller's costly store reads: while two store jobs of
/// the caller still run, it is answered `Unavailable` without reaching the pool, and served once they end.
#[test]
fn os_a_timeline_not_read_takes_one_of_the_callers_job_slots() {
    use perfy_wire::timeline::{TimelinePer, TimelineRequest};
    let dir = TestDir::new("ipc-job-slots-not-read");
    drop(
        perfy_store::db::open(&dir.join("perfy.db"), perfy_store::db::Access::ReadWrite)
            .expect("an empty store"),
    );
    let (server, name) = start(Limits::default(), LiveRing::default(), dir.join("perfy.db"));
    let me = perfy_win::token::process_user_sid().expect("sid");
    let ask = || {
        Request::TimelineNotRead(TimelineRequest {
            from: Timestamp::from_secs(1_790_000_000),
            to: Timestamp::from_secs(1_790_000_000 + 3600),
            per: TimelinePer::Second,
            workload: None,
        })
    };
    let held = [
        server.ctx.begin_job(&me).expect("first"),
        server.ctx.begin_job(&me).expect("second"),
    ];
    let mut c = client(&name);
    let capped = match c.request(ask(), WAIT) {
        Err(ClientError::Server(r)) => (r.code, r.detail.contains("still running")),
        other => panic!("not a refusal: {other:?}"),
    };
    drop(held);
    let served = matches!(c.request(ask(), WAIT), Ok(Reply::TimelineNotRead(_)));
    drop(c);
    server.stop();
    assert_eq!((capped, served), ((ErrorCode::Unavailable, true), true));
}

/// Item 585 (protocol 11): any client asks `QuerySeriesNotRead` and `QuerySeriesCoverageNotRead` over the pipe and gets
/// the `QuerySeries` and `QuerySeriesCoverage` replies with, per series, their not-read spans (none on a store intact)
/// over the query's range; a series outside the catalogue is refused with `UnknownSeries`, and the connection stays.
#[test]
fn os_any_client_asks_the_chart_replies_with_their_not_read_spans() {
    let dir = TestDir::new("ipc-chart-not-read");
    let db = dir.join("perfy.db");
    let mut w = Writer::resume(
        open(&db, Access::ReadWrite).expect("open"),
        StagePolicy::default(),
    )
    .expect("writer");
    crate::analytics::tests::no_flush(&w);
    w.register_group(GroupId(1), "1s", 1_000_000)
        .expect("group");
    let desc = SeriesDesc {
        key: SeriesKey {
            metric: MetricName::new("test.tick").expect("metric"),
            entity: EntityKey::system(),
            source: SourceName::new("synthetic").expect("source"),
        },
        unit: Unit::Count,
        kind: SeriesKind::Gauge,
        resolution: Resolution::new(1.0).expect("lsb"),
        counter_bits: None,
    };
    let id = w
        .register_series(&desc, GroupId(1), Timestamp::from_secs(0))
        .expect("series");
    let t0 = 1_791_100_000i64;
    for s in 0..20 {
        w.accept(&GroupFrame {
            group: GroupId(1),
            tick: Timestamp::from_secs(t0 + s),
            samples: vec![(
                id,
                Sample {
                    value: Some(s as f64),
                    flags: SampleFlags::NONE,
                },
            )],
        })
        .expect("accept");
    }
    w.stage().expect("stage");
    let (server, name) = start(Limits::default(), LiveRing::default(), db.clone());
    let mut c = client(&name);
    let q = |ids: Vec<SeriesId>| perfy_wire::ui::SeriesQuery {
        ids,
        from: Timestamp::from_secs(t0),
        to: Timestamp::from_secs(t0 + 3_600),
        px: 360,
    };
    let range = (Timestamp::from_secs(t0), Timestamp::from_secs(t0 + 3_600));
    let plain = c
        .request(Request::QuerySeries(q(vec![id])), WAIT)
        .expect("QuerySeries");
    let with_spans = c
        .request(Request::QuerySeriesNotRead(q(vec![id])), WAIT)
        .expect("QuerySeriesNotRead");
    match (plain, with_spans) {
        (Reply::SeriesData(plain), Reply::SeriesDataNotRead(r)) => {
            assert_eq!(r.data, plain);
            assert_eq!(
                r.not_read,
                perfy_wire::ui::ChartNotRead::none(range.0, range.1, 1)
            );
        }
        other => panic!("not the series replies: {other:?}"),
    }
    let plain = c
        .request(Request::QuerySeriesCoverage(q(vec![id])), WAIT)
        .expect("QuerySeriesCoverage");
    let with_spans = c
        .request(Request::QuerySeriesCoverageNotRead(q(vec![id])), WAIT)
        .expect("QuerySeriesCoverageNotRead");
    match (plain, with_spans) {
        (Reply::SeriesCoverage(plain), Reply::SeriesCoverageNotRead(r)) => {
            assert_eq!(r.data, plain);
            assert_eq!(
                r.not_read,
                perfy_wire::ui::ChartNotRead::none(range.0, range.1, 1)
            );
        }
        other => panic!("not the coverage replies: {other:?}"),
    }
    for request in [
        Request::QuerySeriesNotRead(q(vec![SeriesId(9_999)])),
        Request::QuerySeriesCoverageNotRead(q(vec![SeriesId(9_999)])),
    ] {
        let refused = c.request(request, WAIT).expect_err("unknown series");
        assert_eq!(code(refused), ErrorCode::UnknownSeries);
    }
    assert!(matches!(
        c.request(Request::Status, WAIT),
        Ok(Reply::Status(_))
    ));
    server.stop();
}

/// Item 585: `QuerySeriesNotRead` and `QuerySeriesCoverageNotRead` are among the caller's costly store reads: while two
/// store jobs of the caller still run, each is answered `Unavailable` without reaching the pool.
#[test]
fn os_the_chart_replies_with_not_read_spans_take_one_of_the_callers_job_slots() {
    let dir = TestDir::new("ipc-job-slots-chart-not-read");
    drop(
        perfy_store::db::open(&dir.join("perfy.db"), perfy_store::db::Access::ReadWrite)
            .expect("an empty store"),
    );
    let (server, name) = start(Limits::default(), LiveRing::default(), dir.join("perfy.db"));
    let me = perfy_win::token::process_user_sid().expect("sid");
    let q = perfy_wire::ui::SeriesQuery {
        ids: vec![SeriesId(1)],
        from: Timestamp::from_secs(1_790_000_000),
        to: Timestamp::from_secs(1_790_000_000 + 3600),
        px: 60,
    };
    let held = [
        server.ctx.begin_job(&me).expect("first"),
        server.ctx.begin_job(&me).expect("second"),
    ];
    let mut c = client(&name);
    let capped: Vec<(ErrorCode, bool)> = [
        Request::QuerySeriesNotRead(q.clone()),
        Request::QuerySeriesCoverageNotRead(q),
    ]
    .into_iter()
    .map(|request| match c.request(request, WAIT) {
        Err(ClientError::Server(r)) => (r.code, r.detail.contains("still running")),
        other => panic!("not a refusal: {other:?}"),
    })
    .collect();
    drop(held);
    drop(c);
    server.stop();
    assert_eq!(capped, [(ErrorCode::Unavailable, true); 2]);
}
