//! Broker client tests against fake brokers on console-host pipes (`perfy-test-<uuid>`): the record checks,
//! the provider's values and statuses, a squatted pipe, and an absent broker.

use super::*;
use perfy_ipc::name::test_name;
use perfy_ipc::sddl::console_host;
use perfy_win::pipe::ServerOptions;
use perfy_win::sddl::SecurityDescriptor;
use perfy_wire::broker::HELLO_LEN;
use std::time::Instant;

/// No bound on the sample times (the bound has its own test).
const ANY: u64 = u64::MAX;

fn rec(seq: u64, source: Source, qpc: u64, body: Body) -> Record {
    Record {
        source,
        seq,
        qpc,
        body,
    }
}

fn ack(seq: u64) -> Record {
    rec(
        seq,
        Source::Broker,
        0,
        Body::HelloAck {
            proto_version: PROTO_VERSION,
        },
    )
}

fn running(seq: u64) -> Record {
    rec(
        seq,
        Source::Rmsdk,
        0,
        Body::Status(Status::new(State::Running, None, 0, "")),
    )
}

fn sample_body(temp: f64) -> Body {
    let mut raw = [-1.0; RmField::COUNT];
    raw[0] = temp;
    raw[1] = 77.7;
    raw[2] = 200.0;
    raw[8] = 1.35;
    Body::Sample(RmSample::from_raw(16, &raw))
}

/// SG3b-01: the stream must start with the HelloAck, number its records one by one, carry statuses and
/// samples from the rmsdk source only, and keep sample times in order.
#[test]
fn the_record_stream_is_checked() {
    let mut s = Stream::default();
    assert_eq!(s.accept(ack(0), ANY), Ok(Event::Acked));
    assert!(matches!(s.accept(running(1), ANY), Ok(Event::Status(_))));
    assert!(matches!(
        s.accept(rec(2, Source::Rmsdk, 100, sample_body(60.0)), ANY),
        Ok(Event::Sample(100, _))
    ));
    assert!(
        s.accept(rec(3, Source::Rmsdk, 99, sample_body(60.0)), ANY)
            .is_err(),
        "QPC order"
    );

    let mut s = Stream::default();
    assert!(s.accept(running(0), ANY).is_err(), "no HelloAck first");
    let mut s = Stream::default();
    let mut wrong = ack(0);
    wrong.body = Body::HelloAck { proto_version: 1 };
    assert!(s.accept(wrong, ANY).is_err(), "the protocol before PawnIO");
    let mut s = Stream::default();
    s.accept(ack(0), ANY).unwrap();
    assert!(s.accept(running(2), ANY).is_err(), "a gap in the sequence");
    let mut s = Stream::default();
    s.accept(ack(0), ANY).unwrap();
    assert!(s.accept(ack(1), ANY).is_err(), "a second HelloAck");
}

/// M9 (protocol 2): statuses and board samples of the pawnio source are accepted, with their own QPC order;
/// a board sample from the rmsdk source is refused by the decoder before the stream sees it.
#[test]
fn pawnio_records_are_accepted_in_their_own_order() {
    use perfy_wire::broker::{BoardGroup, BoardSample};
    let board = |seq: u64, qpc: u64| {
        rec(
            seq,
            Source::Pawnio,
            qpc,
            Body::Board(Box::new(BoardSample::new(
                BoardGroup::CpuTemperature,
                &[Some(55.0)],
            ))),
        )
    };
    let mut s = Stream::default();
    s.accept(ack(0), ANY).unwrap();
    assert!(matches!(
        s.accept(
            rec(
                1,
                Source::Pawnio,
                0,
                Body::Status(Status::new(State::Running, None, 0, ""))
            ),
            ANY
        ),
        Ok(Event::PawnioStatus(_))
    ));
    assert!(matches!(
        s.accept(board(2, 50), ANY),
        Ok(Event::Board(50, _))
    ));
    assert!(matches!(
        s.accept(rec(3, Source::Rmsdk, 10, sample_body(60.0)), ANY),
        Ok(Event::Sample(10, _))
    ));
    assert!(s.accept(board(4, 49), ANY).is_err(), "QPC order per source");
}

/// SG5-F09: a sample or board sample whose time is later than the collector's clock plus one second is refused
/// (it would otherwise stay "fresh" until a real sample replaces it); a time at the bound is accepted.
#[test]
fn a_sample_time_ahead_of_the_collector_clock_is_refused() {
    use perfy_wire::broker::{BoardGroup, BoardSample};
    let board = |seq: u64, qpc: u64| {
        rec(
            seq,
            Source::Pawnio,
            qpc,
            Body::Board(Box::new(BoardSample::new(
                BoardGroup::CpuTemperature,
                &[Some(55.0)],
            ))),
        )
    };
    let frequency = 10_000_000;
    let now = 5_000_000_000;
    let bound = latest_sample_qpc(now, frequency);
    assert_eq!(bound, now + frequency, "one second ahead");
    let mut s = Stream::default();
    s.accept(ack(0), bound).unwrap();
    assert!(
        s.accept(rec(1, Source::Rmsdk, bound, sample_body(60.0)), bound)
            .is_ok()
    );
    assert!(
        s.accept(rec(2, Source::Rmsdk, bound + 1, sample_body(60.0)), bound)
            .is_err()
    );
    let mut s = Stream::default();
    s.accept(ack(0), bound).unwrap();
    assert!(s.accept(board(1, bound), bound).is_ok());
    assert!(s.accept(board(2, bound + 1), bound).is_err());
    assert_eq!(latest_sample_qpc(u64::MAX - 1, frequency), u64::MAX);
}

/// A fake broker: one server instance owned by this user; the closure serves the connection after the
/// client's Hello was read. Returns the name and the thread (which yields the bytes received).
fn fake_broker(
    serve: impl FnOnce(&mut Pipe) + Send + 'static,
) -> (String, std::thread::JoinHandle<Vec<u8>>) {
    let name = test_name();
    let me = perfy_win::token::process_user_sid().unwrap();
    let mut sd = SecurityDescriptor::from_sddl(&console_host(&me).unwrap()).unwrap();
    let mut server = Pipe::create_server(
        &name,
        Some(&mut sd),
        &ServerOptions {
            first_instance: true,
            max_instances: 4,
            out_buffer: 4096,
            in_buffer: 4096,
        },
    )
    .unwrap();
    let t = std::thread::spawn(move || {
        if !server.connect(&|| false).unwrap_or(false) {
            return Vec::new();
        }
        let mut got = Vec::new();
        let end = Instant::now() + Duration::from_secs(5);
        while got.len() < HELLO_LEN && Instant::now() < end {
            match server.read(Duration::from_millis(100)) {
                Ok(ReadOutcome::Data(d)) => got.extend_from_slice(d),
                Ok(ReadOutcome::TimedOut) => {}
                _ => return got,
            }
        }
        if got.len() == HELLO_LEN {
            serve(&mut server);
        }
        got
    });
    (name, t)
}

fn write(p: &mut Pipe, r: &Record) {
    p.write_all(&r.encode().unwrap(), Duration::from_secs(5))
        .unwrap();
}

fn ctx() -> TickCtx {
    TickCtx {
        tick: perfy_model::time::Timestamp::from_micros(0),
        qpc: QpcInstant(perfy_win::clock::qpc_now()),
        qpc_frequency: perfy_win::clock::qpc_frequency(),
    }
}

/// A tick 10 ms after the newest board sample the connection holds (now without one): the pawnio tests judge the
/// samples a fake broker sent at a known age, whatever the load delays the test thread by.
fn ctx_after(p: &PawnioProvider) -> TickCtx {
    let newest = lock(&p.shared).boards.iter().map(|(q, _)| *q).max();
    let mut c = ctx();
    if let Some(q) = newest {
        c.qpc = QpcInstant(q + c.qpc_frequency / 100);
    }
    c
}

/// A tick 10 ms after the connection's latest rmsdk sample (now without one), so a test judges a sample a fake broker
/// sent at a known age, whatever the load delays the test thread by.
fn ctx_after_sample(p: &BrokerClient) -> TickCtx {
    let latest = lock(&p.shared).sample.as_ref().map(|(q, _)| *q);
    let mut c = ctx();
    if let Some(q) = latest {
        c.qpc = QpcInstant(q + c.qpc_frequency / 100);
    }
    c
}

/// [`until`] with the tick of [`ctx_after_sample`].
fn until_after_sample(
    p: &mut BrokerClient,
    what: &str,
    f: impl Fn(&Result<(), ProviderError>, &FrameWriter) -> bool,
) -> FrameWriter {
    let end = Instant::now() + Duration::from_secs(20);
    loop {
        let mut out = FrameWriter::new();
        let c = ctx_after_sample(p);
        let r = p.sample(&c, &mut out);
        if f(&r, &out) {
            return out;
        }
        assert!(Instant::now() < end, "{what}: {r:?}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// Polls the provider until `f` accepts its outcome (at most 20 s).
fn until(
    p: &mut BrokerClient,
    what: &str,
    f: impl Fn(&Result<(), ProviderError>, &FrameWriter) -> bool,
) -> FrameWriter {
    let end = Instant::now() + Duration::from_secs(20);
    loop {
        let mut out = FrameWriter::new();
        let r = p.sample(&ctx(), &mut out);
        if f(&r, &out) {
            return out;
        }
        assert!(Instant::now() < end, "{what}: {r:?}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// The provider writes the broker's values on the catalogue series, then follows the broker's status, then
/// reports BrokerNotRunning once the broker is gone.
#[test]
fn the_provider_writes_values_then_follows_statuses_and_the_link() {
    let (name, broker) = fake_broker(|p| {
        write(p, &ack(0));
        write(p, &running(1));
        write(
            p,
            &rec(
                2,
                Source::Rmsdk,
                perfy_win::clock::qpc_now(),
                sample_body(78.25),
            ),
        );
        std::thread::sleep(Duration::from_millis(1500));
        let down = Status::new(
            State::Unavailable,
            Some(ReasonCode::CrashLoop),
            5,
            "restarting",
        );
        write(p, &rec(3, Source::Rmsdk, 0, Body::Status(down)));
        std::thread::sleep(Duration::from_millis(1500));
    });
    let mut p = BrokerClient::start(Target::Console(name), spawn_thread).unwrap();
    assert_eq!(
        p.describe().len(),
        SERIES.len(),
        "every series is in the catalogue"
    );
    for d in p.describe() {
        perfy_model::metrics::check(&d).unwrap();
    }
    let out = until_after_sample(&mut p, "values", |r, o| {
        r.is_ok() && o.entries().iter().any(|e| e.1.is_some())
    });
    let values: Vec<(usize, Option<f64>)> =
        out.entries().iter().map(|(i, v, _)| (*i, *v)).collect();
    assert_eq!(values[0], (0, Some(78.25)), "cpu.tctl");
    assert_eq!(values[1].0, 1);
    assert!((values[1].1.unwrap() - 77.7).abs() < 1e-4, "cpu.ppt");
    assert_eq!(values[2], (2, Some(200.0)), "cpu.ppt.limit");
    assert_eq!(values.len(), 4, "absent fields are not written: {values:?}");
    until(&mut p, "crash loop", |r, _| {
        matches!(
            r,
            Err(ProviderError::Absent {
                reason: ReasonCode::CrashLoop,
                ..
            })
        )
    });
    let received = broker.join().unwrap();
    assert_eq!(
        Hello::decode(&received).unwrap(),
        Hello::new(perfy_ipc::BUILD_ID)
    );
    until(&mut p, "broker gone", |r, _| {
        matches!(
            r,
            Err(ProviderError::Absent {
                reason: ReasonCode::BrokerNotRunning,
                ..
            })
        )
    });
}

/// Integration follow-up review SR-05 (DEC-217, DEC-125): the provider writes each value as the store keeps it, so the
/// assembler's flag (`metrics::plausibility` on what the provider writes) is the flag of the stored value. A SoC voltage
/// read at 0.4996 V, within half a step (0.5 mV) below its range of 0.5 to 2 V, is written as 0.500 V and not flagged
/// IMPLAUSIBLE; a Tctl read at -40.1 °C is written as -40.125 °C (a step of 0.125 °C), outside its range, and flagged.
/// Before, the value as read was written, and the SoC voltage was flagged although stored inside its range: a flag the
/// repair's rule takes for its own.
#[test]
fn the_provider_writes_each_value_as_the_store_keeps_it() {
    let at = |field: RmField| {
        RmField::ALL
            .iter()
            .position(|f| *f == field)
            .expect("a field")
    };
    let mut raw = [-1.0; RmField::COUNT];
    raw[at(RmField::SocVoltage)] = 0.4996;
    raw[at(RmField::Temperature)] = -40.1;
    let body = Body::Sample(RmSample::from_raw(16, &raw));
    let (name, broker) = fake_broker(move |p| {
        write(p, &ack(0));
        write(p, &running(1));
        write(p, &rec(2, Source::Rmsdk, perfy_win::clock::qpc_now(), body));
        std::thread::sleep(Duration::from_millis(1500));
    });
    let mut p = BrokerClient::start(Target::Console(name), spawn_thread).unwrap();
    let out = until_after_sample(&mut p, "values", |r, o| {
        r.is_ok() && o.entries().iter().any(|e| e.1.is_some())
    });
    let written = |metric: &str| {
        let index = SERIES
            .iter()
            .position(|(m, _)| *m == metric)
            .expect("a series");
        let (_, value, _) = out
            .entries()
            .iter()
            .find(|(i, _, _)| *i == index)
            .copied()
            .unwrap_or_else(|| panic!("{metric} not written: {:?}", out.entries()));
        let value = value.expect("a value");
        let range = perfy_model::metrics::plausible_range(metric);
        (value, perfy_model::metrics::plausibility(range, value).1)
    };
    assert_eq!(
        written("cpu.voltage.soc"),
        (0.5, SampleFlags::NONE),
        "on the range's edge as stored"
    );
    assert_eq!(
        written("cpu.tctl"),
        (-40.125, SampleFlags::IMPLAUSIBLE),
        "outside the range as stored"
    );
    drop(p);
    broker.join().unwrap();
}

/// A sample older than MAX_AGE gives STALE samples, not values.
#[test]
fn an_old_sample_is_stale() {
    let (name, broker) = fake_broker(|p| {
        write(p, &ack(0));
        write(p, &running(1));
        let old =
            perfy_win::clock::qpc_now().saturating_sub(10 * perfy_win::clock::qpc_frequency());
        write(p, &rec(2, Source::Rmsdk, old, sample_body(60.0)));
        std::thread::sleep(Duration::from_millis(1500));
    });
    let mut p = BrokerClient::start(Target::Console(name), spawn_thread).unwrap();
    let out = until(&mut p, "stale", |r, o| r.is_ok() && !o.entries().is_empty());
    assert!(
        out.entries()
            .iter()
            .all(|(_, v, f)| v.is_none() && *f == SampleFlags::STALE)
    );
    drop(p);
    broker.join().unwrap();
}

/// BC-351 (svc2, 2026-10-10): the rmsdk helper sends `Unavailable{Contended}` when another tool holds
/// `Global\Access_PCI` for its whole 100 ms wait, and `Running` with the next sample about 265 ms later (its
/// retry). A tick in between used to write SOURCE_ERROR for every rmsdk series (`cpu.tctl` in 122 of 1,081
/// seconds, single seconds 9-10 s apart: the beat of a hold every ~2.3 s against the 1 s tick). While the
/// latest sample is within MAX_AGE it is carried; once it is older, the source is Absent with the reason Contended.
/// Item 309 (ING-12, DEC-223): the carried sample is not written again (it was, flagged ESTIMATED): a tick under the
/// Contended status writes nothing once the sample was written.
#[test]
fn a_contended_status_carries_the_fresh_sample_without_writing_it_again() {
    let (next_tx, next_rx) = std::sync::mpsc::channel::<()>();
    let (name, broker) = fake_broker(move |p| {
        write(p, &ack(0));
        write(p, &running(1));
        write(
            p,
            &rec(
                2,
                Source::Rmsdk,
                perfy_win::clock::qpc_now(),
                sample_body(61.5),
            ),
        );
        let _ = next_rx.recv_timeout(Duration::from_secs(20));
        let held = Status::new(
            State::Unavailable,
            Some(ReasonCode::Contended),
            0,
            r"1 skipped, Global\Access_PCI held for the whole wait",
        );
        write(p, &rec(3, Source::Rmsdk, 0, Body::Status(held)));
        std::thread::sleep(Duration::from_millis(4000));
    });
    let mut p = BrokerClient::start(Target::Console(name), spawn_thread).unwrap();
    let out = until_after_sample(&mut p, "the sample", |r, o| {
        r.is_ok() && o.entries().iter().any(|e| e.1.is_some())
    });
    assert_eq!(out.entries()[0], (0, Some(61.5), SampleFlags::NONE));
    next_tx.send(()).unwrap();
    let end = Instant::now() + Duration::from_secs(20);
    while !lock(&p.shared)
        .status
        .as_ref()
        .is_some_and(|s| s.reason == Some(ReasonCode::Contended))
    {
        assert!(Instant::now() < end, "the Contended status never arrived");
        std::thread::sleep(Duration::from_millis(20));
    }
    let mut out = FrameWriter::new();
    let r = p.sample(&ctx_after_sample(&p), &mut out);
    assert!(r.is_ok(), "{r:?}");
    assert_eq!(
        out.entries(),
        [],
        "carried: the window keeps showing the sample, nothing is stored again"
    );
    until(&mut p, "contended once the sample is old", |r, _| {
        matches!(
            r,
            Err(ProviderError::Absent {
                reason: ReasonCode::Contended,
                ..
            })
        )
    });
    drop(p);
    broker.join().unwrap();
}

/// The sample of [`sample_body`] with Tctl `temp`.
fn rm_sample(temp: f64) -> RmSample {
    match sample_body(temp) {
        Body::Sample(s) => s,
        other => panic!("{other:?}"),
    }
}

/// Item 309 (ING-12, DEC-223, BC-3047): an rmsdk sample is written once, at the first tick that finds it; the next
/// tick writes nothing while it is within MAX_AGE (one second and 0.5 s), and the series are STALE after it (before:
/// written again at every tick for 2.5 s); the next sample is written. Deterministic: the provider's connection
/// state is set directly, and each tick has its own QPC time.
#[test]
fn an_rmsdk_sample_is_written_once_and_carried_one_period_and_the_slack() {
    let shared = Arc::new(Mutex::new(Shared::new()));
    let f = perfy_win::clock::qpc_frequency();
    let q0 = 1_000 * f;
    {
        let mut s = lock(&shared);
        s.link = Link::Up;
        s.status = Some(Status::new(State::Running, None, 0, ""));
        s.sample = Some((q0, rm_sample(61.5)));
    }
    let mut p = BrokerClient {
        shared: Arc::clone(&shared),
        stop: Arc::new(AtomicBool::new(false)),
        events: None,
        thread: None,
        written: None,
    };
    let tick = |p: &mut BrokerClient, ms: u64| {
        let c = TickCtx {
            tick: perfy_model::time::Timestamp::from_micros(0),
            qpc: QpcInstant(q0 + ms * f / 1000),
            qpc_frequency: f,
        };
        let mut out = FrameWriter::new();
        p.sample(&c, &mut out).unwrap();
        out.entries().to_vec()
    };
    assert_eq!(tick(&mut p, 100)[0], (0, Some(61.5), SampleFlags::NONE));
    assert_eq!(tick(&mut p, 1100), [], "the same sample 1.1 s old");
    assert_eq!(tick(&mut p, 1800), [], "the same sample 1.8 s old");
    let stale = tick(&mut p, 1900);
    assert!(
        stale.len() == SERIES.len() && stale.iter().all(|e| *e == (e.0, None, SampleFlags::STALE)),
        "1.9 s old: {stale:?}"
    );
    lock(&shared).sample = Some((q0 + 2000 * f / 1000, rm_sample(62.0)));
    assert_eq!(tick(&mut p, 2100)[0], (0, Some(62.0), SampleFlags::NONE));
}

/// SG3b-02: a squatter that owns a pipe of the broker's shape is refused by the production check (owner
/// SYSTEM, server PID of PerfyBroker) before a byte is written.
#[test]
fn a_squatted_broker_pipe_is_refused_before_any_byte() {
    let (name, squatter) = fake_broker(|_| panic!("the squatter must not get a Hello"));
    let e = connect_with(&name, &ServerCheck::broker_service())
        .err()
        .unwrap();
    assert!(e.contains("not authentic"), "{e}");
    assert!(e.contains("S-1-5-18"), "the owner check: {e}");
    assert!(squatter.join().unwrap().is_empty(), "nothing was written");
}

/// A record that breaks the stream drops the connection; with no broker the source is BrokerNotRunning.
#[test]
fn a_broken_stream_or_no_broker_is_broker_not_running() {
    let (name, broker) = fake_broker(|p| {
        write(p, &ack(0));
        write(p, &running(5));
        std::thread::sleep(Duration::from_millis(500));
    });
    let mut p = BrokerClient::start(Target::Console(name), spawn_thread).unwrap();
    until(
        &mut p,
        "dropped",
        |r, _| matches!(r, Err(ProviderError::Absent { reason: ReasonCode::BrokerNotRunning, detail }) if detail.contains("due")),
    );
    drop(p);
    broker.join().unwrap();
    let mut p = BrokerClient::start(Target::Console(test_name()), spawn_thread).unwrap();
    let mut out = FrameWriter::new();
    assert!(matches!(
        p.sample(&ctx(), &mut out),
        Err(ProviderError::Absent {
            reason: ReasonCode::BrokerNotRunning,
            ..
        })
    ));
}

/// The fault battery (AGENTS.md §15): a broker that accepts the connection and never answers the Hello is
/// left after [`HELLO_ACK_WAIT`] and reported with the reason; before, the client waited for ever.
#[test]
fn a_broker_that_never_answers_the_hello_is_left_and_reported() {
    let (name, broker) = fake_broker(|_| std::thread::sleep(Duration::from_secs(8)));
    let mut p = BrokerClient::start(Target::Console(name), spawn_thread).unwrap();
    until(
        &mut p,
        "no HelloAck",
        |r, _| matches!(r, Err(ProviderError::Absent { reason: ReasonCode::BrokerNotRunning, detail }) if detail.contains("no HelloAck")),
    );
    drop(p);
    let _ = broker.join();
}

/// The service provider starts only where the broker service is installed (not on this development machine
/// unless the Broker feature is).
#[test]
fn the_service_provider_needs_the_installed_broker() {
    match perfy_win::scm::query_service(SERVICE_NAME).unwrap() {
        None => {
            let e = service_providers(&RecordingSwitch::default(), &mut Vec::new())
                .err()
                .unwrap();
            assert!(matches!(
                e,
                ProviderError::Unavailable {
                    reason: ReasonCode::BrokerNotRunning,
                    ..
                }
            ));
        }
        Some(_) => assert_eq!(
            service_providers(&RecordingSwitch::default(), &mut Vec::new())
                .map(|p| p.len())
                .ok(),
            Some(2)
        ),
    }
}

/// A connection thread spawn that fails (a thread spawn cannot be made to fail for real).
fn no_thread(_: String, _: Box<dyn FnOnce() + Send>) -> std::io::Result<JoinHandle<()>> {
    Err(std::io::Error::other("no thread (test)"))
}

/// Regression (BC-2917): a connection thread that cannot start leaves both sources with a status that says so
/// (`Unavailable{Transient}` at every sample) and one line for the host's log; before, the spawn error was dropped
/// and the sources read as a broker that is not running.
#[test]
fn a_connection_thread_that_cannot_start_is_reported_for_both_sources() {
    let mut skipped = Vec::new();
    let providers = providers_with(
        Target::Console(test_name()),
        no_thread,
        &RecordingSwitch::default(),
        &mut skipped,
    );
    let mut seen = Vec::new();
    for mut p in providers {
        let answer = p.sample(&ctx(), &mut FrameWriter::new());
        let reported = matches!(
            &answer,
            Err(ProviderError::Unavailable {
                reason: ReasonCode::Transient,
                detail,
            }) if detail.contains("hardware sensors service could not be started: no thread (test)")
        );
        seen.push((p.source().to_owned(), reported, format!("{answer:?}")));
    }
    let logged = skipped.len() == 1 && skipped[0].contains("could not be started");
    assert_eq!(
        (
            seen.iter()
                .map(|(s, r, _)| (s.as_str(), *r))
                .collect::<Vec<_>>(),
            logged
        ),
        (vec![(SOURCE, true), (PAWNIO_SOURCE, true)], true),
        "{seen:?} {skipped:?}"
    );
}

/// The source and the sample answer of each provider of `providers`.
fn answers(providers: Vec<Box<dyn Provider>>) -> Vec<(String, Result<(), ProviderError>)> {
    providers
        .into_iter()
        .map(|mut p| {
            let answer = p.sample(&ctx(), &mut FrameWriter::new());
            (p.source().to_owned(), answer)
        })
        .collect()
}

/// Item 619 (BC-3786): a failed query of the service manager lists both broker sources, as
/// `Unavailable{BrokerNotRunning}` with the "could not be queried" detail and Windows' error, and logs one line;
/// before, both were left out of the status, which the window reads as the hardware sensors service not installed.
#[test]
fn a_failed_query_of_the_service_manager_lists_both_sources_as_not_queried() {
    let mut skipped = Vec::new();
    let providers = service_providers_for(
        Err("Win32 error 1722".to_owned()),
        &RecordingSwitch::default(),
        &mut skipped,
    )
    .unwrap_or_default();
    let detail = format!(
        "{}: Win32 error 1722",
        perfy_model::source_names::BROKER_NOT_QUERIED
    );
    let expected = |source: &str| {
        (
            source.to_owned(),
            Err(ProviderError::Unavailable {
                reason: ReasonCode::BrokerNotRunning,
                detail: detail.clone(),
            }),
        )
    };
    assert_eq!(
        (answers(providers), skipped.len()),
        (vec![expected(SOURCE), expected(PAWNIO_SOURCE)], 1),
        "{skipped:?}"
    );
}

/// Item 619: the service manager's answer that the broker service is not installed still starts no provider, so that
/// the status leaves both sources out ("not installed" in the window stays for this answer only).
#[test]
fn the_service_manager_s_not_installed_answer_lists_neither_source() {
    let answer = service_providers_for(Ok(false), &RecordingSwitch::default(), &mut Vec::new())
        .map(|p| p.len());
    assert!(
        matches!(
            answer,
            Err(ProviderError::Unavailable {
                reason: ReasonCode::BrokerNotRunning,
                ..
            })
        ),
        "{answer:?}"
    );
}

/// Item 619 (BC-3786): a console host started without `--broker-pipe` lists both broker sources as
/// `Unavailable{DisabledByConfig}` with its own detail, as #181 lists PresentMon without `--frame-target`.
#[test]
fn a_console_host_without_a_broker_pipe_lists_both_sources_with_its_own_reason() {
    let expected = |source: &str| {
        (
            source.to_owned(),
            Err(ProviderError::Unavailable {
                reason: ReasonCode::DisabledByConfig,
                detail: perfy_model::source_names::BROKER_NOT_CONNECTED.to_owned(),
            }),
        )
    };
    assert_eq!(
        answers(console_without_pipe()),
        vec![expected(SOURCE), expected(PAWNIO_SOURCE)]
    );
}

/// The core entities of a 24-core layout split in two groups (ranks 0-7 in ccd0, 8-23 in ccd1).
fn cores24() -> CoreEntities {
    CoreEntities(
        (0u16..24)
            .map(|k| EntityKey::cpu_core(0, u16::from(k >= 8), k))
            .collect(),
    )
}

/// Item 301: the store's one-time repair judges the stored `rmsdk` series with `perfy_model::rmsdk::judge`, which
/// must see each value in its own field: the wire's record order is the model's (variants of the same names), and
/// the provider stores exactly the model's stored fields, each from the wire field of the same name.
#[test]
fn the_series_are_the_stored_fields_of_the_record_judgement() {
    use perfy_model::rmsdk::{FIELDS, Field};
    assert_eq!(
        RmField::ALL.map(|f| format!("{f:?}")),
        FIELDS.map(|f| format!("{f:?}"))
    );
    for (metric, field) in SERIES {
        let model = Field::from_metric(metric).unwrap_or_else(|| panic!("{metric}"));
        assert_eq!(format!("{model:?}"), format!("{field:?}"), "{metric}");
    }
    let stored: Vec<&str> = FIELDS.into_iter().filter_map(Field::metric).collect();
    assert_eq!(SERIES.map(|(metric, _)| metric).to_vec(), stored);
}

/// M9.7: every input of every group maps to a catalogued series of source `pawnio` (chip inputs named
/// `chip/nct6687d-r.<kind><n>` and `chip/spd5118-5X`, Intel cores on the collector's core entity of their rank),
/// and indexes beyond a group's capacity map to none.
#[test]
fn every_board_input_is_a_catalogued_series() {
    use perfy_wire::broker::BoardGroup;
    let cores = cores24();
    let board_series = |g, i| super::board_series(g, i, &cores);
    for group in BoardGroup::ALL {
        for input in 0..group.capacity() {
            let (metric, entity) = board_series(group, input).unwrap();
            let d = perfy_model::metrics::desc(metric, entity.clone(), PAWNIO_SOURCE)
                .unwrap_or_else(|e| panic!("{group:?} {input}: {e:?}"));
            perfy_model::metrics::check(&d).unwrap();
        }
        assert_eq!(board_series(group, group.capacity()), None);
    }
    let name = |g, i| board_series(g, i).unwrap().1.to_string();
    assert_eq!(
        name(BoardGroup::SuperIoTemperature, 3),
        "chip/nct6687d-r.temp3"
    );
    assert_eq!(name(BoardGroup::SuperIoFanDuty, 1), "chip/nct6687d-r.fan1");
    assert_eq!(name(BoardGroup::CpuTemperature, 0), "cpu/pkg0");
    assert_eq!(name(BoardGroup::CpuTemperature, 2), "cpu/pkg0/ccd1");
    assert_eq!(name(BoardGroup::DimmTemperature, 3), "chip/spd5118-53");
}

/// cpu-support.md §4.3: the Intel package fields map to their package series, and a core rank to the collector's
/// core entity of that rank; without core entities (or beyond them) a per-core input is not a series.
#[test]
fn intel_inputs_map_to_the_package_and_the_core_of_their_rank() {
    use perfy_wire::broker::BoardGroup;
    let cores = cores24();
    let series = |g, i| board_series(g, i, &cores).map(|(m, e)| format!("{m} {e}"));
    let package: Vec<String> = (0..6)
        .map(|i| series(BoardGroup::IntelPackage, i).unwrap())
        .collect();
    assert_eq!(
        package,
        [
            "cpu.temp.package cpu/pkg0",
            "cpu.temp.limit cpu/pkg0",
            "cpu.throttle cpu/pkg0",
            "cpu.pl1.limit cpu/pkg0",
            "cpu.pl2.limit cpu/pkg0",
            "cpu.pl1.time cpu/pkg0"
        ]
    );
    assert_eq!(series(BoardGroup::IntelPackage, 6), None);
    assert_eq!(
        series(BoardGroup::IntelCoreTemperature, 12).unwrap(),
        "cpu.temp.core cpu/pkg0/ccd1/core12"
    );
    assert_eq!(
        series(BoardGroup::IntelCoreVoltage, 3).unwrap(),
        "cpu.voltage.core cpu/pkg0/ccd0/core3"
    );
    let few = CoreEntities(vec![EntityKey::cpu_core(0, 0, 0)]);
    assert!(board_series(BoardGroup::IntelCoreTemperature, 1, &few).is_none());
    assert!(
        board_series(
            BoardGroup::IntelCoreTemperature,
            0,
            &CoreEntities::default()
        )
        .is_none()
    );
    for g in [
        BoardGroup::IntelPackage,
        BoardGroup::IntelCoreTemperature,
        BoardGroup::IntelCoreVoltage,
    ] {
        assert_eq!(board_period(g), Duration::from_secs(1), "{g:?}");
        assert_eq!(board_carry(g), Duration::from_millis(1800), "{g:?}");
    }
}

/// N3B-F09: the throttle mask is written only as an exact integer from 0 to 2^24 - 1; a fractional, negative or
/// too large value is SOURCE_ERROR, measured or carried, while the other Intel package inputs pass as decoded
/// (DEC-125).
#[test]
fn a_throttle_value_that_is_not_a_mask_is_a_source_error() {
    use perfy_wire::broker::{BoardGroup, BoardSample};
    assert_eq!(INTEL_PACKAGE_SERIES[THROTTLE_INPUT], "cpu.throttle");
    let c = ctx();
    let q = c.qpc.0;
    let entry = |mask: f32| {
        let sample = BoardSample::new(BoardGroup::IntelPackage, &[Some(-300.5), None, Some(mask)]);
        let latest = (q, sample);
        (
            board_entry(Some(&latest), None, THROTTLE_INPUT, &c, None),
            board_entry(Some(&latest), None, 0, &c, None),
        )
    };
    for mask in [0.0, 9.0, 511.0, 16_777_215.0] {
        assert_eq!(
            entry(mask),
            (
                BoardEntry::Reading {
                    qpc: q,
                    value: f64::from(mask)
                },
                BoardEntry::Reading {
                    qpc: q,
                    value: -300.5
                }
            ),
            "{mask}"
        );
    }
    for bad in [2.5, -1.0, 16_777_216.0, 1.0e30, f32::MIN_POSITIVE] {
        assert_eq!(entry(bad).0, BoardEntry::Failed { qpc: q }, "{bad:e}");
        assert_eq!(
            entry(bad).1,
            BoardEntry::Reading {
                qpc: q,
                value: -300.5
            }
        );
    }
    // A contended cycle writes a measured mask that no tick wrote yet only when it is one.
    let busy = (q, BoardSample::contended(BoardGroup::IntelPackage));
    let before = q - c.qpc_frequency / 2;
    for (mask, want) in [
        (
            9.0,
            BoardEntry::Reading {
                qpc: before,
                value: 9.0,
            },
        ),
        (2.5, BoardEntry::Failed { qpc: q }),
    ] {
        let measured = Measured {
            qpc: before,
            sample: BoardSample::new(BoardGroup::IntelPackage, &[None, None, Some(mask)]),
            contended_after: 1,
        };
        assert_eq!(
            board_entry(Some(&busy), Some(&measured), THROTTLE_INPUT, &c, None),
            want,
            "{mask}"
        );
    }
}

/// TM-59, SG5-01: only an exposed device (or a failed check) gives a warning; the warning names the code.
#[test]
fn only_an_exposed_pawnio_device_warns() {
    use perfy_win::exposure::Exposure;
    let w = pawnio_exposure_warning(Exposure::Exposed).unwrap();
    assert!(w.starts_with("PawnIoExposedToNonAdmins"), "{w}");
    assert_eq!(pawnio_exposure_warning(Exposure::NotExposed), None);
    assert_eq!(pawnio_exposure_warning(Exposure::Absent), None);
    assert!(
        pawnio_exposure_warning(Exposure::Unknown(31))
            .unwrap()
            .contains("31")
    );
}

/// M9.7: the pawnio provider over the same connection: no series before data; the inputs that report a value
/// become series (absent ones never do); values, SOURCE_ERROR for a contended cycle, and the broker's reason
/// while the helper is not running.
#[test]
fn the_pawnio_provider_describes_reported_inputs_and_writes_their_values() {
    use perfy_wire::broker::{BoardGroup, BoardSample};
    let (name, broker) = fake_broker(|p| {
        let now = perfy_win::clock::qpc_now;
        write(p, &ack(0));
        write(
            p,
            &rec(
                1,
                Source::Pawnio,
                0,
                Body::Status(Status::new(State::Running, None, 0, "")),
            ),
        );
        let cpu = BoardSample::new(
            BoardGroup::CpuTemperature,
            &[Some(48.5), Some(44.0), None, Some(45.0)],
        );
        write(
            p,
            &rec(2, Source::Pawnio, now(), Body::Board(Box::new(cpu))),
        );
        std::thread::sleep(Duration::from_millis(1500));
        // Two contended cycles in a row: the first carries the reading (LUI-04), the second is an error.
        for seq in [3, 4] {
            let busy = BoardSample::contended(BoardGroup::CpuTemperature);
            write(
                p,
                &rec(seq, Source::Pawnio, now(), Body::Board(Box::new(busy))),
            );
        }
        std::thread::sleep(Duration::from_millis(1500));
        let down = Status::new(State::Unavailable, Some(ReasonCode::Contended), 0, "bus");
        write(p, &rec(5, Source::Pawnio, 0, Body::Status(down)));
        std::thread::sleep(Duration::from_millis(1500));
    });
    let client = BrokerClient::start(Target::Console(name), spawn_thread).unwrap();
    let mut p = client.pawnio();
    assert!(p.describe().is_empty(), "no series before data");
    let end = Instant::now() + Duration::from_secs(20);
    while !p.description_changed() {
        assert!(Instant::now() < end, "no inputs reported");
        std::thread::sleep(Duration::from_millis(20));
    }
    let described: Vec<String> = p
        .describe()
        .iter()
        .map(|d| format!("{} {}", d.key.metric.as_str(), d.key.entity))
        .collect();
    assert_eq!(
        described,
        [
            "cpu.tctl cpu/pkg0",
            "cpu.temp.ccd cpu/pkg0/ccd0",
            "cpu.temp.ccd cpu/pkg0/ccd2"
        ]
    );
    let poll = |p: &mut PawnioProvider,
                f: &dyn Fn(&Result<(), ProviderError>, &FrameWriter) -> bool| {
        let end = Instant::now() + Duration::from_secs(20);
        loop {
            let mut out = FrameWriter::new();
            let r = p.sample(&ctx_after(p), &mut out);
            if f(&r, &out) {
                return out;
            }
            assert!(Instant::now() < end, "{r:?}");
            std::thread::sleep(Duration::from_millis(20));
        }
    };
    let out = poll(&mut p, &|r, o| {
        r.is_ok() && o.entries().iter().any(|e| e.1.is_some())
    });
    let values: Vec<(usize, Option<f64>)> = out.entries().iter().map(|e| (e.0, e.1)).collect();
    assert_eq!(values, [(0, Some(48.5)), (1, Some(44.0)), (2, Some(45.0))]);
    // Each entry is written once (item 309, ING-12): the ticks between show nothing.
    let out = poll(&mut p, &|r, o| {
        r.is_ok()
            && !o.entries().is_empty()
            && o.entries()
                .iter()
                .all(|e| e.1.is_none() && e.2 == SampleFlags::SOURCE_ERROR)
    });
    assert_eq!(
        out.entries().len(),
        3,
        "a second contended cycle in a row marks every series"
    );
    poll(&mut p, &|r, _| {
        matches!(
            r,
            Err(ProviderError::Absent {
                reason: ReasonCode::Contended,
                ..
            })
        )
    });
    drop(p);
    drop(client);
    broker.join().unwrap();
}

/// cpu-support.md §4.3 (CS-B4): the Intel groups become the package series and, through the collector's core
/// entities, the per-core series of the ranks that reported a value; a garbage value is passed on as decoded (the
/// assembler flags it IMPLAUSIBLE, DEC-125) and the CPU temperature group of the same stream keeps its series.
#[test]
fn the_pawnio_provider_maps_the_intel_groups_to_their_series() {
    use perfy_wire::broker::{BoardGroup, BoardSample};
    let (name, broker) = fake_broker(|p| {
        let now = perfy_win::clock::qpc_now;
        write(p, &ack(0));
        write(
            p,
            &rec(
                1,
                Source::Pawnio,
                0,
                Body::Status(Status::new(State::Running, None, 0, "")),
            ),
        );
        let package = BoardSample::new(
            BoardGroup::IntelPackage,
            &[
                Some(71.0),
                Some(100.0),
                Some(9.0),
                Some(125.0),
                None,
                Some(28.0),
            ],
        );
        let temps = BoardSample::new(
            BoardGroup::IntelCoreTemperature,
            &[Some(70.0), None, Some(1.0e30)],
        );
        let tctl = BoardSample::new(BoardGroup::CpuTemperature, &[Some(48.5)]);
        for (seq, b) in [(2, package), (3, temps), (4, tctl)] {
            write(
                p,
                &rec(seq, Source::Pawnio, now(), Body::Board(Box::new(b))),
            );
        }
        std::thread::sleep(Duration::from_millis(1500));
    });
    let client = BrokerClient::start(Target::Console(name), spawn_thread).unwrap();
    let mut p = client.pawnio_with_cores(cores24());
    let end = Instant::now() + Duration::from_secs(20);
    while p.describe().len() < 8 {
        p.description_changed();
        assert!(Instant::now() < end, "{:?}", p.describe().len());
        std::thread::sleep(Duration::from_millis(20));
    }
    let described: Vec<String> = p
        .describe()
        .iter()
        .map(|d| format!("{} {}", d.key.metric.as_str(), d.key.entity))
        .collect();
    assert_eq!(
        described,
        [
            "cpu.temp.package cpu/pkg0",
            "cpu.temp.limit cpu/pkg0",
            "cpu.throttle cpu/pkg0",
            "cpu.pl1.limit cpu/pkg0",
            "cpu.pl1.time cpu/pkg0",
            "cpu.temp.core cpu/pkg0/ccd0/core0",
            "cpu.temp.core cpu/pkg0/ccd0/core2",
            "cpu.tctl cpu/pkg0"
        ]
    );
    let mut out = FrameWriter::new();
    p.sample(&ctx_after(&p), &mut out).unwrap();
    let values: Vec<Option<f64>> = out.entries().iter().map(|e| e.1).collect();
    assert_eq!(
        values,
        [
            Some(71.0),
            Some(100.0),
            Some(9.0),
            Some(125.0),
            Some(28.0),
            Some(70.0),
            Some(f64::from(1.0e30f32)),
            Some(48.5)
        ]
    );
    drop(p);
    drop(client);
    broker.join().unwrap();
}

/// N3B-F12: the provider the service and the console host start (`pawnio()`) holds this machine's core entities,
/// those the `cpu` provider names, so an Intel core rank becomes `cpu.temp.core` or `cpu.voltage.core` on that core;
/// a rank beyond this machine's cores is not a series.
#[test]
fn os_the_shipped_pawnio_provider_maps_intel_core_ranks_to_this_machines_cores() {
    use perfy_wire::broker::{BOARD_VALUES, BoardGroup, BoardSample};
    let cores = CoreEntities::of_this_machine();
    let expected =
        perfy_collect::providers::cpu::core_entities(&perfy_win::cpu::topology().unwrap()).unwrap();
    assert_eq!(cores, CoreEntities(expected.clone()));
    assert_eq!(expected[0].as_str(), "cpu/pkg0/ccd0/core0");
    let last = BOARD_VALUES - 1;
    let (name, broker) = fake_broker(move |p| {
        let now = perfy_win::clock::qpc_now;
        write(p, &ack(0));
        let running = Body::Status(Status::new(State::Running, None, 0, ""));
        write(p, &rec(1, Source::Pawnio, 0, running));
        let mut temps = vec![None; BOARD_VALUES];
        temps[0] = Some(60.0);
        temps[last] = Some(61.0);
        let temps = BoardSample::new(BoardGroup::IntelCoreTemperature, &temps);
        let vid = BoardSample::new(BoardGroup::IntelCoreVoltage, &[Some(1.125)]);
        for (seq, b) in [(2, temps), (3, vid)] {
            write(
                p,
                &rec(seq, Source::Pawnio, now(), Body::Board(Box::new(b))),
            );
        }
        std::thread::sleep(Duration::from_millis(1500));
    });
    let client = BrokerClient::start(Target::Console(name), spawn_thread).unwrap();
    let mut p = client.pawnio();
    let mut want = vec![format!("cpu.temp.core {}", expected[0])];
    if let Some(e) = expected.get(last) {
        want.push(format!("cpu.temp.core {e}"));
    }
    want.push(format!("cpu.voltage.core {}", expected[0]));
    let end = Instant::now() + Duration::from_secs(20);
    while p.describe().len() < want.len() {
        p.description_changed();
        assert!(Instant::now() < end, "{:?}", p.describe().len());
        std::thread::sleep(Duration::from_millis(20));
    }
    let described: Vec<String> = p
        .describe()
        .iter()
        .map(|d| format!("{} {}", d.key.metric.as_str(), d.key.entity))
        .collect();
    assert_eq!(described, want);
    drop(p);
    drop(client);
    broker.join().unwrap();
}

/// LUI-04 with item 309 (ING-12, DEC-223): a single contended cycle (another tool held the bus mutex for the whole
/// wait, about one second in five on this machine with HWiNFO and a board vendor's utility running) writes
/// nothing, so the CPU card keeps showing Tctl and the CCD temperatures of the last reading for that second
/// without the reading being stored twice; a second contended cycle in a row is SOURCE_ERROR, as before.
#[test]
fn one_contended_cycle_writes_nothing_and_a_second_is_an_error() {
    use perfy_wire::broker::{BoardGroup, BoardSample};
    use std::sync::mpsc;
    let (next_tx, next_rx) = mpsc::channel::<()>();
    let (name, broker) = fake_broker(move |p| {
        let now = perfy_win::clock::qpc_now;
        write(p, &ack(0));
        let running = Body::Status(Status::new(State::Running, None, 0, ""));
        write(p, &rec(1, Source::Pawnio, 0, running));
        let cpu = BoardSample::new(BoardGroup::CpuTemperature, &[Some(48.5), Some(44.0)]);
        write(
            p,
            &rec(2, Source::Pawnio, now(), Body::Board(Box::new(cpu))),
        );
        let _ = next_rx.recv();
        let busy = || Body::Board(Box::new(BoardSample::contended(BoardGroup::CpuTemperature)));
        write(p, &rec(3, Source::Pawnio, now(), busy()));
        let _ = next_rx.recv();
        write(p, &rec(4, Source::Pawnio, now(), busy()));
        let _ = next_rx.recv();
    });
    let client = BrokerClient::start(Target::Console(name), spawn_thread).unwrap();
    let mut p = client.pawnio();
    let poll = |p: &mut PawnioProvider,
                f: &dyn Fn(&FrameWriter) -> bool|
     -> Vec<(Option<f64>, SampleFlags)> {
        let end = Instant::now() + Duration::from_secs(20);
        loop {
            p.description_changed();
            let mut out = FrameWriter::new();
            let r = p.sample(&ctx_after(p), &mut out);
            if r.is_ok() && !out.entries().is_empty() && f(&out) {
                return out.entries().iter().map(|e| (e.1, e.2)).collect();
            }
            assert!(Instant::now() < end, "{r:?} {:?}", out.entries());
            std::thread::sleep(Duration::from_millis(10));
        }
    };
    let measured = poll(&mut p, &|o| {
        o.entries().len() == 2 && o.entries().iter().all(|e| e.1.is_some())
    });
    assert_eq!(
        measured,
        [
            (Some(48.5), SampleFlags::NONE),
            (Some(44.0), SampleFlags::NONE)
        ]
    );
    next_tx.send(()).unwrap();
    let end = Instant::now() + Duration::from_secs(20);
    while !lock(&p.shared)
        .measured
        .iter()
        .any(|m| m.contended_after == 1)
    {
        assert!(Instant::now() < end, "the contended cycle did not arrive");
        std::thread::sleep(Duration::from_millis(10));
    }
    let mut out = FrameWriter::new();
    p.sample(&ctx_after(&p), &mut out).unwrap();
    assert_eq!(
        out.entries(),
        [],
        "one contended cycle writes nothing: the reading is not stored twice"
    );
    next_tx.send(()).unwrap();
    let failed = poll(&mut p, &|o| o.entries().iter().all(|e| e.1.is_none()));
    assert_eq!(
        failed,
        [
            (None, SampleFlags::SOURCE_ERROR),
            (None, SampleFlags::SOURCE_ERROR)
        ],
        "a second contended cycle in a row is an error"
    );
    next_tx.send(()).unwrap();
    drop(p);
    drop(client);
    broker.join().unwrap();
}

/// LUI-04 with item 309 (DEC-223): the measurement a contended cycle follows is carried over that one cycle as a
/// tick without a sample, and written there only if no tick wrote it yet; it is never older than two periods and
/// 0.5 s, and a group without a measurement has nothing to carry.
#[test]
fn a_contended_cycle_carries_no_reading_older_than_the_group_limit() {
    use perfy_wire::broker::{BoardGroup, BoardSample};
    let ctx = ctx();
    let f = ctx.qpc_frequency;
    let ago = |ms: u64| ctx.qpc.0 - ms * f / 1000;
    let cpu = BoardSample::new(BoardGroup::CpuTemperature, &[Some(48.5)]);
    let busy = (ago(0), BoardSample::contended(BoardGroup::CpuTemperature));
    let measured = |ms: u64| Measured {
        qpc: ago(ms),
        sample: cpu.clone(),
        contended_after: 1,
    };
    assert_eq!(
        board_entry(Some(&busy), Some(&measured(1000)), 0, &ctx, Some(ago(1000))),
        BoardEntry::Written,
        "written at its own tick: nothing again"
    );
    assert_eq!(
        board_entry(Some(&busy), Some(&measured(1000)), 0, &ctx, None),
        BoardEntry::Reading {
            qpc: ago(1000),
            value: 48.5
        },
        "no tick wrote it yet"
    );
    assert_eq!(
        board_entry(Some(&busy), Some(&measured(2900)), 0, &ctx, Some(ago(2900))),
        BoardEntry::Failed { qpc: ago(0) },
        "older than the 2.8 s of the CPU group's period, a skipped cycle and the slack"
    );
    assert_eq!(
        board_entry(Some(&busy), None, 0, &ctx, None),
        BoardEntry::Failed { qpc: ago(0) },
        "nothing measured yet"
    );
    assert_eq!(
        board_entry(Some(&busy), Some(&measured(1000)), 1, &ctx, None),
        BoardEntry::Failed { qpc: ago(0) },
        "an input the measurement does not carry"
    );
    assert_eq!(
        board_entry(Some(&busy), None, 0, &ctx, Some(ago(0))),
        BoardEntry::Written,
        "the cycle's SOURCE_ERROR is written once as well"
    );
}

/// R28-F07: only an acknowledged connection starts the backoff again; a broker that accepts and never answers
/// is retried at 1 s doubling to 30 s.
#[test]
fn the_backoff_restarts_only_after_a_hello_ack() {
    let s = Duration::from_secs;
    let mut backoff = s(1);
    let mut waits = Vec::new();
    for acked in [false, false, false, false, false, false, true, false] {
        let (wait, next) = backoff_after(backoff, acked);
        waits.push(wait.as_secs());
        backoff = next;
    }
    assert_eq!(waits, [1, 2, 4, 8, 16, 30, 1, 2]);
}

/// BC-524 class: a panic while a connection is up (a defect in the record handling) does not end the connection
/// thread with the link frozen `Up`: the link is marked down with a reason and the next attempt follows.
#[test]
fn a_panic_in_a_connection_marks_the_link_down_and_the_thread_retries() {
    let shared = Mutex::new(Shared::new());
    let stop = AtomicBool::new(false);
    let mut attempts = 0u32;
    let mut seen_between: Option<Link> = None;
    run_loop(&shared, &stop, &RecordingSwitch::default(), || {
        attempts += 1;
        if attempts == 1 {
            lock(&shared).link = Link::Up;
            panic!("injected defect in the record handling");
        }
        seen_between = Some(lock(&shared).link.clone());
        stop.store(true, Ordering::Relaxed);
        ("stopping".to_owned(), true)
    });
    assert_eq!(
        (attempts, seen_between),
        (
            2,
            Some(Link::Down(
                "the connection to the hardware sensors service failed (internal error)".to_owned()
            ))
        )
    );
}

/// OFF-EDGE (#120, DEC-173): the reason of a broker status that is not Running. Only the broker's `Disabled` safety
/// stop with the named code is `StopNotRecorded`; the same code on a republished helper status (`Unavailable`) or
/// on another reason, a recorded stop (0) and a code this build does not name keep the broker's reason.
#[test]
fn the_unwritten_mark_code_alone_makes_a_stop_not_recorded() {
    let st = |state, reason, code| Status::new(state, reason, code, "");
    let side = Some(ReasonCode::UnexpectedSideEffect);
    assert_eq!(
        absent_reason(&st(State::Disabled, side, CODE_MARK_NOT_WRITTEN)),
        ReasonCode::StopNotRecorded
    );
    for code in [0, 2, 0x8000_4005, u32::MAX] {
        assert_eq!(
            absent_reason(&st(State::Disabled, side, code)),
            ReasonCode::UnexpectedSideEffect,
            "code {code}"
        );
    }
    assert_eq!(
        absent_reason(&st(State::Unavailable, side, CODE_MARK_NOT_WRITTEN)),
        ReasonCode::UnexpectedSideEffect,
        "a helper's status, republished as Unavailable"
    );
    assert_eq!(
        absent_reason(&st(
            State::Disabled,
            Some(ReasonCode::CrashLoop),
            CODE_MARK_NOT_WRITTEN
        )),
        ReasonCode::CrashLoop
    );
    assert_eq!(
        absent_reason(&st(State::Unavailable, None, CODE_MARK_NOT_WRITTEN)),
        ReasonCode::Transient
    );
    // Item 499: a source the switch in config.toml turned off keeps the broker's reason, which the window words; the
    // reason on a helper's relayed status (Unavailable) is Transient (review R499-6).
    let by_config = Some(ReasonCode::DisabledByConfig);
    assert_eq!(
        absent_reason(&st(State::Disabled, by_config, 0)),
        ReasonCode::DisabledByConfig
    );
    assert_eq!(
        absent_reason(&st(State::Unavailable, by_config, 0)),
        ReasonCode::Transient
    );
    // Item 648 (BC-3896): BrokerNotRunning (its link, its query of the service manager), NoAgentInSession (its count
    // of the console session's agents) and PartRestarting (its host's parts) are the collector's own, so a status of
    // any state that carries one of them is Transient.
    for reason in [
        ReasonCode::BrokerNotRunning,
        ReasonCode::NoAgentInSession,
        ReasonCode::PartRestarting,
    ] {
        for state in [State::Disabled, State::Unavailable, State::Starting] {
            assert_eq!(
                absent_reason(&st(state, Some(reason), 0)),
                ReasonCode::Transient,
                "{reason:?} {state:?}"
            );
        }
    }
    // L-1 (security review of #120): StopNotRecorded is derived here only. Sent by the broker itself, or by a
    // helper whose status the broker republishes, it is Transient, with or without the code.
    let not_recorded = Some(ReasonCode::StopNotRecorded);
    for state in [State::Disabled, State::Unavailable] {
        for code in [CODE_MARK_NOT_WRITTEN, 0] {
            assert_eq!(
                absent_reason(&st(state, not_recorded, code)),
                ReasonCode::Transient,
                "{state:?} code {code}"
            );
        }
    }
}

/// OFF-EDGE (#120, DEC-173): both providers forward the broker's code of a safety stop through the pipe: the
/// unwritten mark is `StopNotRecorded` with the broker's detail, and the same stop once written (code 0) or with a
/// code this build does not name is the recorded `UnexpectedSideEffect`.
#[test]
fn both_providers_forward_a_stop_whose_mark_is_not_written() {
    let (go, wait) = std::sync::mpsc::channel::<()>();
    let (name, broker) = fake_broker(move |p| {
        let stop = |code, value: &str| {
            Body::Status(Status::new(
                State::Disabled,
                Some(ReasonCode::UnexpectedSideEffect),
                code,
                &format!("{value} not written: UnexpectedSideEffect: 1 side effect(s)"),
            ))
        };
        write(p, &ack(0));
        write(
            p,
            &rec(
                1,
                Source::Pawnio,
                0,
                stop(CODE_MARK_NOT_WRITTEN, "PawnioDisabled"),
            ),
        );
        write(
            p,
            &rec(
                2,
                Source::Rmsdk,
                0,
                stop(CODE_MARK_NOT_WRITTEN, "RmsdkDisabled"),
            ),
        );
        let _ = wait.recv();
        let recorded = |code| {
            Body::Status(Status::new(
                State::Disabled,
                Some(ReasonCode::UnexpectedSideEffect),
                code,
                "UnexpectedSideEffect: 1 side effect(s): new service X",
            ))
        };
        write(p, &rec(3, Source::Pawnio, 0, recorded(0)));
        write(p, &rec(4, Source::Rmsdk, 0, recorded(7)));
        let _ = wait.recv();
    });
    let mut client = BrokerClient::start(Target::Console(name), spawn_thread).unwrap();
    let mut pawnio = client.pawnio();
    let poll = |p: &mut dyn Provider, want: ReasonCode, starts: &str| {
        let end = Instant::now() + Duration::from_secs(20);
        loop {
            let r = p.sample(&ctx(), &mut FrameWriter::new());
            if let Err(ProviderError::Absent { reason, detail }) = &r
                && *reason == want
            {
                assert!(detail.starts_with(starts), "{detail}");
                return;
            }
            assert!(Instant::now() < end, "{want:?}: {r:?}");
            std::thread::sleep(Duration::from_millis(20));
        }
    };
    poll(
        &mut pawnio,
        ReasonCode::StopNotRecorded,
        "PawnioDisabled not written: ",
    );
    poll(
        &mut client,
        ReasonCode::StopNotRecorded,
        "RmsdkDisabled not written: ",
    );
    go.send(()).unwrap();
    poll(
        &mut pawnio,
        ReasonCode::UnexpectedSideEffect,
        "UnexpectedSideEffect: ",
    );
    poll(
        &mut client,
        ReasonCode::UnexpectedSideEffect,
        "UnexpectedSideEffect: ",
    );
    go.send(()).unwrap();
    drop(pawnio);
    drop(client);
    broker.join().unwrap();
}

/// The reasons the PawnIO and the Ryzen Master SDK providers answer once a fake broker relays, for both sources,
/// `Unavailable{reason}` with `detail` (a detail that starts with `prefix`, which the answers before the status
/// arrives do not carry).
fn answers_to_a_relayed_status(reason: ReasonCode, detail: &str, prefix: &str) -> [ReasonCode; 2] {
    let (go, wait) = std::sync::mpsc::channel::<()>();
    let relayed = detail.to_owned();
    let (name, broker) = fake_broker(move |p| {
        let status =
            |detail: &str| Body::Status(Status::new(State::Unavailable, Some(reason), 0, detail));
        write(p, &ack(0));
        write(p, &rec(1, Source::Pawnio, 0, status(&relayed)));
        write(p, &rec(2, Source::Rmsdk, 0, status(&relayed)));
        let _ = wait.recv();
    });
    let mut client = BrokerClient::start(Target::Console(name), spawn_thread).unwrap();
    let mut pawnio = client.pawnio();
    // The wire caps a status's detail: the start of the received text is what the answer carries.
    let poll = |p: &mut dyn Provider| {
        let end = Instant::now() + Duration::from_secs(20);
        loop {
            let r = p.sample(&ctx(), &mut FrameWriter::new());
            if let Err(ProviderError::Absent { reason, detail }) = &r
                && detail.starts_with(prefix)
            {
                return *reason;
            }
            assert!(Instant::now() < end, "{r:?}");
            std::thread::sleep(Duration::from_millis(20));
        }
    };
    let answers = [poll(&mut pawnio), poll(&mut client)];
    go.send(()).unwrap();
    drop(pawnio);
    drop(client);
    broker.join().unwrap();
    answers
}

/// Item 648 (BC-3896): a helper whose vendor code sends `Unavailable{BrokerNotRunning}` with the detail of the
/// collector's own failed query of the service manager (item 619) cannot make a provider answer with that reason:
/// it reaches the answer of both providers as `Transient`, with the detail it carried.
#[test]
fn a_relayed_not_running_reason_with_the_not_queried_detail_is_transient() {
    let prefix = perfy_model::source_names::BROKER_NOT_QUERIED;
    let detail = format!("{prefix}: Win32 error 1722");
    assert_eq!(
        answers_to_a_relayed_status(ReasonCode::BrokerNotRunning, &detail, prefix),
        [ReasonCode::Transient; 2]
    );
}

/// Item 648 (BC-3896): `PartRestarting` is the collector host's own part that it tries again within the hour (D30,
/// R28-F02). A helper that sends `Unavailable{PartRestarting}` cannot make a provider answer with it, so the window
/// never promises a retry that the broker does not make.
#[test]
fn a_relayed_part_restarting_reason_is_transient() {
    let detail = "relayed part restarting";
    assert_eq!(
        answers_to_a_relayed_status(ReasonCode::PartRestarting, detail, detail),
        [ReasonCode::Transient; 2]
    );
}

/// #88 (plan review §3.1): while recording is stopped the connection thread makes no attempt and the link is down
/// with the reason; once recording restarts, the next attempt follows at once.
#[test]
fn no_connection_is_made_while_recording_is_stopped() {
    let shared = Mutex::new(Shared::new());
    let stop = AtomicBool::new(false);
    let recording = RecordingSwitch::default();
    recording.set_stopped(true);
    let attempts = std::sync::atomic::AtomicU32::new(0);
    let (before, link, after) = std::thread::scope(|s| {
        let thread = s.spawn(|| {
            run_loop(&shared, &stop, &recording, || {
                attempts.fetch_add(1, Ordering::SeqCst);
                stop.store(true, Ordering::SeqCst);
                ("stopping".to_owned(), true)
            });
        });
        std::thread::sleep(Duration::from_millis(400));
        let before = attempts.load(Ordering::SeqCst);
        let link = lock(&shared).link.clone();
        let restarted = Instant::now();
        recording.set_stopped(false);
        thread.join().unwrap();
        (before, link, restarted.elapsed())
    });
    assert_eq!(
        (before, link, attempts.load(Ordering::SeqCst)),
        (0, Link::Down(RECORDING_STOPPED.to_owned()), 1)
    );
    assert!(after < Duration::from_secs(1), "{after:?}");
}

/// S6-L1 (DEC-184): the service's and the console host's broker client makes no connection before the host has read
/// the settings file (the broker would start its helpers, and their hardware reads, while recording is stopped).
#[test]
fn no_connection_is_made_before_the_host_applied_the_settings() {
    let paths = crate::layout::ServicePaths {
        root: std::path::PathBuf::from(r"C:\absent"),
    };
    let service = crate::layout::Layout::service(
        &paths,
        std::sync::Arc::new(crate::layout::SuspendAck::default()),
    );
    let shared = Mutex::new(Shared::new());
    let stop = AtomicBool::new(false);
    let attempts = std::sync::atomic::AtomicU32::new(0);
    let ended = std::thread::scope(|s| {
        let thread = s.spawn(|| {
            run_loop(&shared, &stop, &service.recording, || {
                attempts.fetch_add(1, Ordering::SeqCst);
                ("refused".to_owned(), false)
            });
        });
        std::thread::sleep(Duration::from_millis(400));
        // The stop of the client's drop: the flag, then the unpark of the thread that waits parked (item 255).
        let at = Instant::now();
        stop.store(true, Ordering::SeqCst);
        thread.thread().unpark();
        thread.join().unwrap();
        at.elapsed()
    });
    assert_eq!(
        (
            attempts.load(Ordering::SeqCst),
            crate::layout::Layout::console().recording.stopped()
        ),
        (0, true)
    );
    assert!(ended < Duration::from_secs(1), "{ended:?}");
}

/// Item 255 (P-F03): between two attempts the connection thread waits parked for its back-off, where it woke every
/// 100 ms: a refused attempt is not repeated before the back-off of one second, and a stop with an unpark (the
/// client's drop) ends the wait at once.
#[test]
fn a_stop_ends_the_wait_between_two_attempts_at_once() {
    let shared = Mutex::new(Shared::new());
    let stop = AtomicBool::new(false);
    let recording = RecordingSwitch::default();
    let attempts = std::sync::atomic::AtomicU32::new(0);
    let ended = std::thread::scope(|s| {
        let thread = s.spawn(|| {
            run_loop(&shared, &stop, &recording, || {
                attempts.fetch_add(1, Ordering::SeqCst);
                ("refused".to_owned(), false)
            });
        });
        std::thread::sleep(Duration::from_millis(300));
        let at = Instant::now();
        stop.store(true, Ordering::SeqCst);
        thread.thread().unpark();
        thread.join().unwrap();
        at.elapsed()
    });
    assert_eq!(
        attempts.load(Ordering::SeqCst),
        1,
        "one attempt, then the back-off"
    );
    assert!(ended < Duration::from_millis(500), "{ended:?}");
}

/// Item 255 (P-F03): stopping recording while the thread waits for its back-off ends the wait at once (the
/// switch's hook unparks the thread): the link then names the stopped recording, not the refused attempt.
#[test]
fn stopping_recording_ends_the_wait_between_two_attempts() {
    let shared = Mutex::new(Shared::new());
    let stop = AtomicBool::new(false);
    let recording = RecordingSwitch::default();
    let link = std::thread::scope(|s| {
        let thread = s.spawn(|| {
            run_loop(&shared, &stop, &recording, || ("refused".to_owned(), false));
        });
        std::thread::sleep(Duration::from_millis(300));
        recording.set_stopped(true);
        // Well within the back-off of one second.
        std::thread::sleep(Duration::from_millis(300));
        let link = lock(&shared).link.clone();
        stop.store(true, Ordering::SeqCst);
        thread.thread().unpark();
        thread.join().unwrap();
        link
    });
    assert_eq!(link, Link::Down(RECORDING_STOPPED.to_owned()));
}

/// #88 (plan review §3.1, RS-3): stopping recording ends the broker connection, so the broker sees no subscriber
/// and idles its helpers.
#[test]
fn stopping_recording_ends_the_broker_subscription() {
    let (closed_tx, closed) = std::sync::mpsc::channel();
    let (name, broker) = fake_broker(move |p| {
        write(p, &ack(0));
        write(p, &running(1));
        let end = Instant::now() + Duration::from_secs(20);
        while Instant::now() < end {
            match p.read(Duration::from_millis(50)) {
                Ok(ReadOutcome::TimedOut | ReadOutcome::Data(_)) => {}
                _ => {
                    let _ = closed_tx.send(Instant::now());
                    return;
                }
            }
        }
    });
    let recording = RecordingSwitch::default();
    let mut p =
        BrokerClient::start_with(Target::Console(name), spawn_thread, recording.clone()).unwrap();
    until(&mut p, "connected", |r, _| r.is_ok());
    let stopped = Instant::now();
    recording.set_stopped(true);
    let seen = closed
        .recv_timeout(Duration::from_secs(5))
        .expect("the broker sees the connection end");
    assert!(seen.duration_since(stopped) < Duration::from_secs(2));
    broker.join().unwrap();
}

/// The read loop's turn count once it no longer changes over 300 ms; a loop that turns on a timer never settles, and
/// the test fails after 20 s.
fn settled_turns(shared: &Mutex<Shared>) -> u64 {
    let start = Instant::now();
    let mut last = lock(shared).turns;
    loop {
        std::thread::sleep(Duration::from_millis(300));
        let now = lock(shared).turns;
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

/// Item 255 (BC-2975): a connected read waits for the next record, the stop or a change of the recording switch.
/// Over 1.5 s without a record it makes no turn (before: a read with a 200 ms deadline, about 7 turns); a record
/// wakes it; the client's drop ends a read that has no deadline (only the stop event can end it).
#[test]
fn a_connected_read_wakes_only_for_a_record_or_the_stop() {
    let (more_tx, more) = std::sync::mpsc::channel::<()>();
    let (name, broker) = fake_broker(move |p| {
        write(p, &ack(0));
        write(p, &running(1));
        if more.recv_timeout(Duration::from_secs(20)).is_ok() {
            write(p, &running(2));
        }
        // Until the client leaves.
        let end = Instant::now() + Duration::from_secs(20);
        while Instant::now() < end
            && matches!(
                p.read(Duration::from_millis(50)),
                Ok(ReadOutcome::TimedOut | ReadOutcome::Data(_))
            )
        {}
    });
    let mut p = BrokerClient::start(Target::Console(name), spawn_thread).unwrap();
    until(&mut p, "connected", |r, _| r.is_ok());
    let shared = Arc::clone(&p.shared);
    let before = settled_turns(&shared);
    std::thread::sleep(Duration::from_millis(1500));
    assert_eq!(lock(&shared).turns, before, "no turn while no record comes");
    more_tx.send(()).unwrap();
    let start = Instant::now();
    while lock(&shared).turns == before {
        assert!(
            start.elapsed() < Duration::from_secs(20),
            "the record woke nothing"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
    let after = settled_turns(&shared);
    assert!((1..=3).contains(&(after - before)), "{}", after - before);
    let (done_tx, done) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        drop(p);
        let _ = done_tx.send(());
    });
    done.recv_timeout(Duration::from_secs(20))
        .expect("the drop ends the connected read");
    broker.join().unwrap();
}
