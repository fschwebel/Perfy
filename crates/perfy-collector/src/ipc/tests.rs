//! In-process tests of the pipe server with shortened limits (the end-to-end tests against the console host
//! are in `tests/ipc.rs`): lag accounting of a slow subscriber, a silent subscriber, the idle timeout, the
//! query timeout, the per-caller quota, subscription filters, and the ring/store seam with the real writer.

use super::*;
use crate::runtime::Sink;
use crate::store_thread::{self, STATUS_TIMEOUT};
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
use perfy_wire::ui::{ClientKind, ErrorCode, Push, Reply, Request, SeriesSelection};

const WAIT: Duration = Duration::from_secs(5);

fn start(limits: Limits, ring: LiveRing, db: PathBuf) -> (IpcServer, String) {
    let name = test_name();
    let server = IpcServer::start(&name, db, ring, limits, crate::logging::null()).expect("server");
    (server, name)
}

fn connect(name: &str) -> Result<Client, ClientError> {
    Client::connect(name, &ServerCheck::console_host(), ClientKind::Cli, WAIT)
}

fn client(name: &str) -> Client {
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
    // Frame 0 (about 24 KB) does not fit the 4 KiB pipe buffer: the session blocks writing it.
    ring.push(frame(0, 2000));
    std::thread::sleep(Duration::from_millis(300));
    let started = Instant::now();
    for s in 1..40 {
        ring.push(frame(s, 2000));
    }
    assert!(
        started.elapsed() < Duration::from_millis(500),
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
/// the user's profile path (the test directory is under %TEMP%, inside the profile).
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
        .request(Request::Diagnostics { quick_check: false }, WAIT)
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
    let store = store_thread::spawn(w, Arc::new(ManualClock::new(Timestamp::from_secs(t0))))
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
    store.status(STATUS_TIMEOUT).expect("status");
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
/// most once per `STORED_TOTALS_MAX_AGE` and reused in between.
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
    let totals = handlers::StoredTotals::default();
    let t0 = std::time::Instant::now();
    let samples = |at: std::time::Instant| {
        handlers::diagnostics(&db, Duration::ZERO, &host, &Redaction::none(), &totals, at)
            .expect("diagnostics")
            .stored_samples
    };
    assert_eq!(samples(t0), 100);
    add_chunk(&db, 2, 50);
    let reused = samples(t0 + Duration::from_secs(60));
    let refreshed = samples(t0 + handlers::STORED_TOTALS_MAX_AGE);
    assert_eq!((reused, refreshed), (100, 150));
}

/// BOUND: while one request scans the store for the stored-sample totals, another `Diagnostics` reply does not wait
/// for it: it answers at once with the last totals, or 0 before the first scan; once the scan is over, a stale value
/// is read again.
#[test]
fn diagnostics_do_not_wait_for_another_requests_scan_of_the_totals() {
    let dir = TestDir::new("ipc-diag-totals-busy");
    let db = dir.join("perfy.db");
    add_chunk(&db, 1, 100);
    let totals = handlers::StoredTotals::default();
    let t0 = std::time::Instant::now();
    {
        let _scan = totals.hold_scan();
        assert_eq!(
            totals.get(&db, t0),
            Ok((0, 0)),
            "pending before the first scan"
        );
    }
    let (samples, _) = totals.get(&db, t0).expect("scan");
    assert_eq!(samples, 100);
    add_chunk(&db, 2, 50);
    let stale = t0 + handlers::STORED_TOTALS_MAX_AGE;
    {
        let _scan = totals.hold_scan();
        let started = std::time::Instant::now();
        assert_eq!(
            totals.get(&db, stale).map(|t| t.0),
            Ok(100),
            "the last totals"
        );
        assert!(started.elapsed() < Duration::from_millis(100), "no wait");
    }
    assert_eq!(totals.get(&db, stale).map(|t| t.0), Ok(150), "read again");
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
            first: Duration::from_secs(3600),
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
        advice: super::advice_bg::Schedule {
            first: Duration::from_secs(3600),
            ..super::advice_bg::Schedule::default()
        },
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
            first: Duration::from_secs(3600),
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
