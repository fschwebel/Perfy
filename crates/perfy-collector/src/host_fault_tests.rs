//! The host's part of the fault battery (docs/dev/testing.md, "Fault battery"; AGENTS.md §15): the console host
//! runs this machine's native providers next to faulty ones ([`perfy_collect::fault`]): one that panics, one that
//! hangs, one that writes absurd values, one that flaps and one that is absent. While they fail, the pipe answers,
//! the native sources stay Ok, the store keeps writing and the classifier keeps labelling. A second test starts the
//! host with every optional source absent (no agent, no broker, no frame-timing target) and checks that it serves
//! the pipe and stores native data.

use super::*;
use perfy_collect::fault::{Fault, FaultControl, FaultProvider};
use perfy_collect::provider::{Cadence, ProviderError};
use perfy_ipc::client::{Client, ServerCheck};
use perfy_ipc::name::test_name;
use perfy_model::status::{ReasonCode, SourceStatus};
use perfy_model::time::Timestamp;
use perfy_store::view::StoreView;
use perfy_testkit::TestDir;
use perfy_wire::ui::{ClientKind, Reply, Request};
use std::sync::Mutex;

/// The longest the faulty run may take to reach its counts once the pipe answers (it needs about 10 s on an idle
/// machine; a fixed 12 s run stored 7 CPU samples under gate load, BC-640).
const RUN_DEADLINE: Duration = Duration::from_secs(60);
/// The CPU samples and classifier records the faulty run must store.
const RUN_COUNT: usize = 8;
const WAIT: Duration = Duration::from_secs(60);

fn connect(name: &str) -> Client {
    let started = Instant::now();
    loop {
        match Client::connect(
            name,
            &ServerCheck::console_host(),
            ClientKind::Cli,
            Duration::from_secs(5),
        ) {
            Ok(c) => return c,
            Err(e) if started.elapsed() > WAIT => panic!("no pipe: {e}"),
            Err(_) => std::thread::sleep(Duration::from_millis(100)),
        }
    }
}

/// The sources' statuses through the pipe's `Status` request.
fn statuses(client: &mut Client) -> Vec<(String, SourceStatus)> {
    match client.request(Request::Status, Duration::from_secs(10)) {
        Ok(Reply::Status(s)) => s
            .sources
            .into_iter()
            .map(|e| (e.source.as_str().to_owned(), e.status))
            .collect(),
        other => panic!("no status: {other:?}"),
    }
}

fn status_of<'a>(all: &'a [(String, SourceStatus)], source: &str) -> Option<&'a SourceStatus> {
    all.iter().find(|(s, _)| s == source).map(|(_, st)| st)
}

/// Standard output, kept for the assertions.
#[derive(Clone, Default)]
struct Lines(Arc<Mutex<Vec<u8>>>);

impl Write for Lines {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .extend_from_slice(buf);
        Ok(buf.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

fn args(dir: &TestDir, pipe: &str) -> ConsoleArgs {
    ConsoleArgs {
        data_dir: dir.join("data"),
        pipe: Some(pipe.to_owned()),
        broker_pipe: None,
        source: crate::cli::Source::Native,
        interval_s: 3600,
        duration_s: Some(300),
        record: None,
        capture: crate::capture::CaptureArgs::default(),
        frame_target: None,
    }
}

/// Runs the console host with `providers` until `body` returns (given the pipe's name); returns its result and
/// its standard output.
fn with_host<T>(
    dir: &TestDir,
    providers: Vec<Box<dyn Provider>>,
    body: impl FnOnce(&str) -> T,
) -> (T, Result<(), String>, String) {
    with_host_in(None, dir, providers, body)
}

/// [`with_host`] with an agent hub (item 406): the console pipe then also serves the agent message set, as with
/// `--pipe` (`main.rs`).
fn with_host_in<T>(
    agents: Option<Arc<crate::agent_hub::AgentHub>>,
    dir: &TestDir,
    providers: Vec<Box<dyn Provider>>,
    body: impl FnOnce(&str) -> T,
) -> (T, Result<(), String>, String) {
    let name = test_name();
    let args = args(dir, &name);
    let (send, commands) = mpsc::channel();
    let out = Lines::default();
    let host = {
        let mut out = out.clone();
        std::thread::spawn(move || {
            run_with(
                &Layout {
                    agents,
                    ..Layout::console()
                },
                &args,
                providers,
                &|| false,
                &commands,
                &mut out,
                &crate::logging::null(),
            )
        })
    };
    let value = body(&name);
    let _ = send.send(HostCommand::Stop);
    let result = host
        .join()
        .unwrap_or_else(|_| Err("the host panicked".to_owned()));
    let text = String::from_utf8_lossy(
        &out.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner),
    )
    .into_owned();
    (value, result, text)
}

/// The native providers of this machine (those that can run here).
fn native() -> Vec<Box<dyn Provider>> {
    let mut skipped = Vec::new();
    crate::runtime::providers(&crate::cli::Source::Native, &mut skipped)
}

/// What the store holds for the run: stored samples of the `cpu` source and classifier records.
fn stored(dir: &TestDir, from: Timestamp) -> (usize, usize) {
    stored_now(dir, from).expect("view")
}

/// [`stored`] while the host may still be creating the database: `None` until a view opens.
fn stored_now(dir: &TestDir, from: Timestamp) -> Option<(usize, usize)> {
    let view = StoreView::open(&dir.join("data").join(crate::datadir::DB_FILE)).ok()?;
    let to = format::utc_now();
    let labels = crate::analytics::tests::stored_labels(&view, from, to).len();
    let series = view.series().expect("series");
    let samples = series
        .iter()
        .filter(|s| s.source == "pdh-cpu")
        .map(|s| {
            view.read_series(s.id, from, to)
                .map(|r| r.points.iter().filter(|p| p.value.is_some()).count())
                .unwrap_or(0)
        })
        .max()
        .unwrap_or(0);
    Some((samples, labels))
}

/// Calls `probe` every 250 ms until it returns `Some(true)` with its value or `deadline` passes; returns the
/// last value probed. A run that waits for its counts instead of sleeping a fixed time passes under load as soon
/// as the counts are reached, and fails only when they are not reached within the deadline (BC-640).
fn poll_until<T>(deadline: Duration, mut probe: impl FnMut() -> (bool, T)) -> T {
    let started = Instant::now();
    loop {
        let (done, value) = probe();
        if done || started.elapsed() > deadline {
            return value;
        }
        std::thread::sleep(Duration::from_millis(250));
    }
}

#[test]
fn os_faulty_sources_next_to_the_native_ones_leave_the_pipe_the_store_and_the_classifier_working() {
    let dir = TestDir::new("host-faults");
    let mut providers = native();
    let faults: [(&str, Fault); 5] = [
        ("fpanic", Fault::Panic),
        ("fhang", Fault::Hang),
        ("fgarbage", Fault::Garbage),
        ("fflap", Fault::Flap),
        (
            "fabsent",
            Fault::Error(ProviderError::Absent {
                reason: ReasonCode::NotPresent,
                detail: "injected".into(),
            }),
        ),
    ];
    let mut controls: Vec<FaultControl> = Vec::new();
    for (source, fault) in faults {
        let (p, c) = FaultProvider::new(source, Cadence::FAST_1S, 2, fault);
        providers.push(Box::new(p));
        controls.push(c);
    }
    let from = format::utc_now();
    let summary = |all: &[(String, SourceStatus)]| {
        (
            status_of(all, "pdh-cpu").map(SourceStatus::is_ok),
            status_of(all, "fpanic").and_then(SourceStatus::reason),
            status_of(all, "fhang").and_then(SourceStatus::reason),
            status_of(all, "fgarbage").map(SourceStatus::is_ok),
            status_of(all, "fabsent").and_then(SourceStatus::reason),
        )
    };
    let expected = (
        Some(true),
        Some(ReasonCode::Panicked),
        Some(ReasonCode::Hung),
        Some(true),
        Some(ReasonCode::NotPresent),
    );
    let ((first, last), result, out) = with_host(&dir, providers, |name| {
        let mut client = connect(name);
        let first = statuses(&mut client);
        let last = poll_until(RUN_DEADLINE, || {
            let last = statuses(&mut client);
            let (samples, labels) = stored_now(&dir, from).unwrap_or((0, 0));
            let done = samples >= RUN_COUNT && labels >= RUN_COUNT && summary(&last) == expected;
            (done, last)
        });
        (first, last)
    });
    for c in &controls {
        c.release();
    }
    let (samples, labels) = stored(&dir, from);
    assert!(result.is_ok(), "{result:?}\n{out}");
    assert_eq!(
        summary(&last),
        expected,
        "first: {first:?}\nlast: {last:?}\n{out}"
    );
    assert!(
        samples >= RUN_COUNT && labels >= RUN_COUNT,
        "cpu samples {samples}, classifier records {labels}\n{out}"
    );
}

#[test]
fn os_with_every_optional_source_absent_the_host_serves_the_pipe_and_stores_native_data() {
    let dir = TestDir::new("host-absent");
    let from = format::utc_now();
    let (status, result, out) = with_host(&dir, native(), |name| {
        let mut client = connect(name);
        poll_until(RUN_DEADLINE, || {
            let status = statuses(&mut client);
            let (samples, _) = stored_now(&dir, from).unwrap_or((0, 0));
            let ok = status_of(&status, "pdh-cpu").map(SourceStatus::is_ok) == Some(true);
            (ok && samples >= 2, status)
        })
    });
    let (samples, _) = stored(&dir, from);
    assert!(result.is_ok(), "{result:?}\n{out}");
    assert_eq!(
        status_of(&status, "pdh-cpu").map(SourceStatus::is_ok),
        Some(true),
        "{status:?}"
    );
    assert!(samples >= 2, "cpu samples {samples}\n{out}");
}

// --- The agent's refresh rate (item 406) --------------------------------------------------------------------

/// The refresh series of the agent's session values (item 406).
const REFRESH: &str = "session.display.refresh";
/// The display index series that comes with it (item 466).
const INDEX: &str = "session.display.index";

/// An agent hub whose console session is this process's session, as the agents of these tests run here.
fn console_hub() -> Arc<crate::agent_hub::AgentHub> {
    let mine = perfy_win::session::current_session().expect("session");
    Arc::new(crate::agent_hub::AgentHub::with(
        crate::agent_hub::DEFAULT_CONFIGURE,
        Box::new(move || Some(mine)),
        Box::new(|| Some(Ok(Vec::new()))),
        Box::new(|| {
            (
                perfy_win::clock::qpc_now(),
                perfy_win::clock::qpc_frequency(),
            )
        }),
    ))
}

/// The stored points of `metric` of the `agent` source from `from` to now; `None` until the store and the series
/// exist.
fn agent_points(
    dir: &TestDir,
    metric: &str,
    from: Timestamp,
) -> Option<Vec<perfy_store::reader::RawPoint>> {
    let view = StoreView::open(&dir.join("data").join(crate::datadir::DB_FILE)).ok()?;
    let series = view.series().ok()?;
    let s = series
        .iter()
        .find(|s| s.metric == metric && s.source == crate::agent_source::SOURCE)?;
    Some(view.read_series(s.id, from, format::utc_now()).ok()?.points)
}

/// The values of the stored points of `metric` of the `agent` source from `from` on (none while not stored).
fn agent_values(dir: &TestDir, metric: &str, from: Timestamp) -> Vec<f64> {
    agent_points(dir, metric, from)
        .unwrap_or_default()
        .iter()
        .filter_map(|p| p.value)
        .collect()
}

/// A connection to the pipe `name` in the agent's role whose `Hello` carries agent protocol `proto`, and the
/// collector's answer.
fn agent_hello(
    name: &str,
    proto: u32,
) -> (
    perfy_ipc::conn::FrameConn,
    Option<perfy_wire::agent::CollectorMessage>,
) {
    use perfy_wire::agent::AgentMessage;
    use perfy_wire::ui::Hello;
    let mut conn = perfy_ipc::client::open_authenticated(
        name,
        &ServerCheck::console_host(),
        Duration::from_secs(5),
    )
    .expect("authentic server")
    .0;
    agent_send(
        &mut conn,
        &AgentMessage::Hello {
            req_id: 1,
            hello: Hello {
                proto_version: proto,
                build_id: perfy_ipc::client::build_id(),
                client_kind: ClientKind::Agent,
            },
        },
    );
    let answer = agent_receive(&mut conn);
    (conn, answer)
}

fn agent_send(conn: &mut perfy_ipc::conn::FrameConn, m: &perfy_wire::agent::AgentMessage) {
    conn.write_payload(
        &m.to_payload().expect("encodes"),
        perfy_wire::agent::MAX_AGENT_PAYLOAD,
        Duration::from_secs(5),
    )
    .expect("sent");
}

fn agent_receive(
    conn: &mut perfy_ipc::conn::FrameConn,
) -> Option<perfy_wire::agent::CollectorMessage> {
    match conn.read_frame(Instant::now() + Duration::from_secs(10)) {
        Ok(perfy_ipc::conn::Incoming::Frame(p)) => {
            perfy_wire::agent::CollectorMessage::from_payload(&p).ok()
        }
        _ => None,
    }
}

/// An agent of this protocol, accepted (`HelloAck`, then `Configure`).
fn agent_connected(name: &str) -> perfy_ipc::conn::FrameConn {
    use perfy_wire::agent::{CollectorMessage, PROTO_VERSION};
    let (mut conn, answer) = agent_hello(name, PROTO_VERSION);
    assert!(
        matches!(answer, Some(CollectorMessage::HelloAck { req_id: 1, .. })),
        "{answer:?}"
    );
    assert!(
        matches!(
            agent_receive(&mut conn),
            Some(CollectorMessage::Configure(_))
        ),
        "no Configure"
    );
    conn
}

/// The `agent` provider of a build before item 406, which described three session series (fixed values): the
/// collector before the upgrade, in the test of the stored data.
struct SessionBefore406;

impl Provider for SessionBefore406 {
    fn source(&self) -> &str {
        crate::agent_source::SOURCE
    }

    fn describe(&self) -> Vec<perfy_model::identity::SeriesDesc> {
        [
            "session.interactive",
            "session.game_mode",
            "session.game_listed",
        ]
        .iter()
        .filter_map(|m| {
            perfy_model::metrics::desc(
                m,
                perfy_model::identity::EntityKey::system(),
                crate::agent_source::SOURCE,
            )
            .ok()
        })
        .collect()
    }

    fn cadence(&self) -> Cadence {
        Cadence::FAST_1S
    }

    fn sample(
        &mut self,
        _ctx: &perfy_collect::provider::TickCtx,
        out: &mut perfy_collect::provider::FrameWriter,
    ) -> Result<(), ProviderError> {
        out.put(0, 1.0);
        out.put(1, 1.0);
        out.put(2, 0.0);
        Ok(())
    }
}

/// Item 406 (storage-format.md §10, decide-brief §2): a store written by a collector from before the refresh series
/// opens after the upgrade and keeps the session values it holds; the new series is registered beside them and has no
/// sample before the upgrade, so those seconds read as not measured (no value and no flag, never 0: the reader gives
/// one point per tick of the series' sample group, and a tick without a sample of the series is such a point), and it
/// holds values from the agent's first report on.
#[test]
fn os_seconds_stored_before_the_refresh_series_read_as_not_measured() {
    let dir = TestDir::new("host-refresh-upgrade");
    let before = format::utc_now();
    let old: Vec<Box<dyn Provider>> = vec![Box::new(SessionBefore406)];
    let (stored_before, result, out) = with_host(&dir, old, |_| {
        poll_until(RUN_DEADLINE, || {
            let n = agent_values(&dir, "session.game_mode", before).len();
            (n >= 3, n)
        })
    });
    assert!(result.is_ok(), "{result:?}\n{out}");
    assert!(
        stored_before >= 3,
        "game mode samples {stored_before}\n{out}"
    );
    assert!(
        agent_points(&dir, REFRESH, before).is_none(),
        "the series did not exist before"
    );
    let upgrade = format::utc_now();
    let hub = console_hub();
    let providers: Vec<Box<dyn Provider>> = vec![Box::new(
        crate::agent_source::SessionProvider::new(Arc::clone(&hub)),
    )];
    let (seen, result, out) = with_host_in(Some(hub), &dir, providers, |name| {
        let _ = connect(name);
        let mut agent = agent_connected(name);
        agent_send(
            &mut agent,
            &perfy_wire::agent::AgentMessage::GameMode(perfy_wire::agent::GameMode::On),
        );
        poll_until(RUN_DEADLINE, || {
            agent_send(
                &mut agent,
                &perfy_wire::agent::AgentMessage::ForegroundRefresh(Some(144.0)),
            );
            let values = agent_values(&dir, REFRESH, before);
            (values.contains(&144.0), values)
        })
    });
    assert!(result.is_ok(), "{result:?}\n{out}");
    assert!(seen.contains(&144.0), "{seen:?}\n{out}");
    let refresh = agent_points(&dir, REFRESH, before).expect("the series after the upgrade");
    let (earlier, later): (Vec<&perfy_store::reader::RawPoint>, Vec<_>) =
        refresh.iter().partition(|p| p.ts < upgrade);
    assert!(
        earlier
            .iter()
            .all(|p| p.value.is_none() && p.flags == perfy_model::frame::SampleFlags::NONE),
        "a sample before the upgrade: {earlier:?}"
    );
    assert!(later.iter().any(|p| p.value == Some(144.0)), "{later:?}");
    assert!(!refresh.iter().any(|p| p.value == Some(0.0)), "{refresh:?}");
    let view = StoreView::open(&dir.join("data").join(crate::datadir::DB_FILE)).expect("view");
    let first = view
        .series()
        .expect("series")
        .into_iter()
        .find(|s| s.metric == REFRESH && s.source == crate::agent_source::SOURCE)
        .and_then(|s| s.first_ts);
    assert!(
        first.is_some_and(|t| t >= upgrade),
        "the series' first sample is after the upgrade: {first:?}"
    );
    let mode = agent_points(&dir, "session.game_mode", before).expect("game mode");
    assert!(
        mode.iter().any(|p| p.ts < upgrade && p.value == Some(1.0))
            && mode.iter().any(|p| p.ts >= upgrade && p.value == Some(1.0)),
        "the session values stored before the upgrade are kept, and written after it: {mode:?}"
    );
}

/// Item 406 (fault battery, AGENTS.md §15): this machine's native providers and the agent providers, first with no
/// agent (the `agent` source Unavailable with `NoAgentInSession`, its series without a value), then with an agent of
/// the previous protocol (refused at its `Hello`), an agent that sends no refresh rate, then garbage rates (0, a
/// negative, below 1 Hz, above 10 000 Hz, 2^32 - 1, the largest double), a plausible rate, and a failed read (no
/// rate). Throughout, the CPU source stays Ok and stored, the agent's Game Mode keeps being stored, the refresh series
/// holds a value only for the plausible rate, and each garbage rate is counted as rejected. Item 466: the display index
/// series holds no value from an agent that sends none, and the index an agent sends. NaN and the infinities
/// cannot be encoded (the codec refuses them, `perfy-wire` `the_foreground_refresh_carries_a_finite_rate_or_none`);
/// the hub's own check of them is `agent_source` `the_refresh_rate_is_written_only_when_plausible_and_the_other_values_go_on`.
#[test]
fn os_an_agents_missing_or_garbage_refresh_rates_leave_the_other_sources_and_the_store_working() {
    use perfy_wire::agent::{AgentMessage, CollectorMessage, GameMode, PROTO_VERSION};
    let dir = TestDir::new("host-refresh-faults");
    let hub = console_hub();
    let mut providers = native();
    providers.extend(crate::agent_hub::providers(&hub));
    let garbage = [0.0, -60.0, 0.5, 10_000.5, 4_294_967_295.0, f64::MAX];
    let from = format::utc_now();
    let (checks, result, out) = with_host_in(Some(Arc::clone(&hub)), &dir, providers, |name| {
        let mut client = connect(name);
        // No agent: the refresh series is stored without a value while the CPU source samples.
        let no_agent = poll_until(RUN_DEADLINE, || {
            let points = agent_points(&dir, REFRESH, from).unwrap_or_default();
            let (cpu, _) = stored_now(&dir, from).unwrap_or((0, 0));
            (points.len() >= 2 && cpu >= 2, (points, cpu))
        });
        let status_without_agent = statuses(&mut client);
        // An agent of the previous protocol is refused with a reply naming both versions, and not registered.
        let (_old, answer) = agent_hello(name, PROTO_VERSION - 1);
        let refused = match &answer {
            Some(CollectorMessage::Error(e)) => {
                e.code == perfy_wire::ui::ErrorCode::ProtocolMismatch
                    && e.detail
                        .contains(&format!("agent protocol {}", PROTO_VERSION - 1))
            }
            _ => false,
        };
        let registered_after_refusal = hub.connected();
        let mut agent = agent_connected(name);
        agent_send(&mut agent, &AgentMessage::GameMode(GameMode::On));
        let keep_alive = |agent: &mut perfy_ipc::conn::FrameConn| {
            agent_send(agent, &AgentMessage::InputIdle { idle_ms: 0 });
        };
        // An agent that never sends the rate: Game Mode is stored, the rate is not.
        let phase_start = format::utc_now();
        let without = poll_until(RUN_DEADLINE, || {
            keep_alive(&mut agent);
            let modes = agent_values(&dir, "session.game_mode", phase_start).len();
            let points = agent_points(&dir, REFRESH, phase_start).map_or(0, |p| p.len());
            (modes >= 3 && points >= 3, (modes, points))
        });
        let rate_without = agent_values(&dir, REFRESH, phase_start);
        let index_without = agent_values(&dir, INDEX, phase_start);
        // Garbage rates, each after a plausible one, end with no rate.
        let garbage_start = format::utc_now();
        for hz in garbage {
            agent_send(&mut agent, &AgentMessage::ForegroundRefresh(Some(60.0)));
            agent_send(&mut agent, &AgentMessage::ForegroundRefresh(Some(hz)));
        }
        let rejected = poll_until(RUN_DEADLINE, || {
            keep_alive(&mut agent);
            // The hub numbers its agents from 1 and never registered the refused one: this agent is 1.
            let rejected = hub.counters_of(1).map_or(0, |c| c.rejected);
            (rejected >= garbage.len() as u64, rejected)
        });
        let after_garbage = format::utc_now();
        let modes_after_garbage = poll_until(RUN_DEADLINE, || {
            keep_alive(&mut agent);
            let n = agent_values(&dir, "session.game_mode", after_garbage).len();
            (n >= 3, n)
        });
        let rate_after_garbage = agent_values(&dir, REFRESH, after_garbage);
        // A plausible rate is stored at the store's 0.01 Hz step.
        let plausible = poll_until(RUN_DEADLINE, || {
            keep_alive(&mut agent);
            agent_send(&mut agent, &AgentMessage::ForegroundRefresh(Some(143.856)));
            let values = agent_values(&dir, REFRESH, garbage_start);
            (values.iter().any(|v| (v - 143.86).abs() < 1e-6), values)
        });
        // Item 466: the display that shows the foreground window is stored as its index.
        let shown = poll_until(RUN_DEADLINE, || {
            keep_alive(&mut agent);
            agent_send(&mut agent, &AgentMessage::ForegroundDisplay(Some(1)));
            let values = agent_values(&dir, INDEX, garbage_start);
            (values.contains(&1.0), values)
        });
        // A failed read (no rate): the series has no value again; Game Mode goes on.
        agent_send(&mut agent, &AgentMessage::ForegroundRefresh(None));
        let failed = format::utc_now();
        let after_failure = poll_until(RUN_DEADLINE, || {
            keep_alive(&mut agent);
            let points = agent_points(&dir, REFRESH, failed).unwrap_or_default();
            let modes = agent_values(&dir, "session.game_mode", failed).len();
            let done = modes >= 3 && points.iter().filter(|p| p.value.is_none()).count() >= 3;
            (done, (modes, points))
        });
        let status = statuses(&mut client);
        (
            (no_agent, status_without_agent),
            refused,
            registered_after_refusal,
            without,
            (rate_without, index_without),
            rejected,
            modes_after_garbage,
            rate_after_garbage,
            (plausible, shown),
            after_failure,
            status,
        )
    });
    let (
        ((no_agent_points, no_agent_cpu), status_without_agent),
        refused,
        registered_after_refusal,
        without,
        (rate_without, index_without),
        rejected,
        modes_after_garbage,
        rate_after_garbage,
        (plausible, shown),
        (modes_after_failure, points_after_failure),
        status,
    ) = checks;
    assert!(result.is_ok(), "{result:?}\n{out}");
    assert!(
        no_agent_points.len() >= 2 && no_agent_points.iter().all(|p| p.value.is_none()),
        "no value without an agent: {no_agent_points:?}"
    );
    assert!(
        no_agent_cpu >= 2,
        "cpu samples without an agent {no_agent_cpu}"
    );
    assert_eq!(
        status_of(&status_without_agent, crate::agent_source::SOURCE)
            .and_then(SourceStatus::reason),
        Some(ReasonCode::NoAgentInSession),
        "{status_without_agent:?}"
    );
    assert_eq!(
        status_of(&status_without_agent, "pdh-cpu").map(SourceStatus::is_ok),
        Some(true),
        "{status_without_agent:?}"
    );
    assert!(refused, "the previous protocol is refused\n{out}");
    assert_eq!(registered_after_refusal, 0, "not registered");
    assert!(
        without.0 >= 3 && without.1 >= 3,
        "game mode samples and refresh points without a rate: {without:?}"
    );
    assert!(rate_without.is_empty(), "{rate_without:?}");
    assert!(index_without.is_empty(), "{index_without:?}");
    assert!(
        !shown.is_empty() && shown.iter().all(|v| *v == 1.0),
        "{shown:?}"
    );
    assert_eq!(rejected, garbage.len() as u64, "each garbage rate counted");
    assert!(modes_after_garbage >= 3, "{modes_after_garbage}");
    assert!(rate_after_garbage.is_empty(), "{rate_after_garbage:?}");
    assert!(
        plausible
            .iter()
            .all(|v| (v - 143.86).abs() < 1e-6 || *v == 60.0),
        "only the plausible rates are stored: {plausible:?}"
    );
    assert!(
        plausible.iter().any(|v| (v - 143.86).abs() < 1e-6),
        "{plausible:?}"
    );
    assert!(modes_after_failure >= 3, "{modes_after_failure}");
    assert!(
        points_after_failure.iter().any(|p| p.value.is_none()),
        "{points_after_failure:?}"
    );
    assert_eq!(
        status_of(&status, "pdh-cpu").map(SourceStatus::is_ok),
        Some(true),
        "{status:?}"
    );
    assert_eq!(
        status_of(&status, crate::agent_source::SOURCE).map(SourceStatus::is_ok),
        Some(true),
        "{status:?}"
    );
    let (samples, _) = stored(&dir, from);
    assert!(samples >= RUN_COUNT, "cpu samples {samples}\n{out}");
}

/// A factory that finds no device (the fault battery's "absent" at start, SIDE-01).
fn no_device() -> Result<Box<dyn Provider>, ProviderError> {
    Err(ProviderError::Unavailable {
        reason: ReasonCode::NotPresent,
        detail: "no such device (injected)".into(),
    })
}

/// Regression (SIDE-01, BC-2684): a source whose factory fails at start is listed in the pipe's `Status` with its
/// reason and detail, next to the native sources, which stay Ok; before, it was left out and the window read it as
/// "not known".
#[test]
fn os_a_source_whose_factory_fails_has_its_reason_in_the_status() {
    let dir = TestDir::new("host-factory-fails");
    let mut skipped = Vec::new();
    let mut providers = native();
    providers.extend(crate::runtime::from_factories(
        [(
            "injected device",
            "fdevice",
            no_device as perfy_collect::provider::Factory,
        )],
        &mut skipped,
    ));
    assert_eq!(skipped.len(), 1, "{skipped:?}");
    let (status, result, out) = with_host(&dir, providers, |name| {
        let mut client = connect(name);
        poll_until(RUN_DEADLINE, || {
            let status = statuses(&mut client);
            let cpu = status_of(&status, "pdh-cpu").map(SourceStatus::is_ok) == Some(true);
            let reason = status_of(&status, "fdevice").and_then(SourceStatus::reason);
            (cpu && reason.is_some(), status)
        })
    });
    assert!(result.is_ok(), "{result:?}\n{out}");
    match status_of(&status, "fdevice") {
        Some(SourceStatus::Unavailable { reason, detail }) => {
            assert_eq!(*reason, ReasonCode::NotPresent);
            assert!(detail.contains("no such device"), "{detail}");
        }
        other => panic!("fdevice: {other:?} in {status:?}"),
    }
    assert_eq!(
        status_of(&status, "pdh-cpu").map(SourceStatus::is_ok),
        Some(true),
        "{status:?}"
    );
}

/// Five slow providers that hang: more abandoned threads than the runtime allows.
fn five_hanging() -> (Vec<Box<dyn Provider>>, Vec<FaultControl>) {
    let slow = Cadence {
        period_us: 1_000_000,
        lane: perfy_collect::provider::Lane::Slow,
    };
    let mut providers: Vec<Box<dyn Provider>> = Vec::new();
    let mut controls = Vec::new();
    for source in ["fhang1", "fhang2", "fhang3", "fhang4", "fhang5"] {
        let (p, c) = FaultProvider::new(source, slow, 1, Fault::Hang);
        providers.push(Box::new(p));
        controls.push(c);
    }
    (providers, controls)
}

/// More hung provider threads than the runtime allows (sensors.md §14: more than 4) make the host exit with an
/// error, so that the service manager restarts it, and the exit is recorded with its cause; before, nothing read
/// `too_many_abandoned`.
#[test]
fn os_too_many_hung_providers_end_the_host_with_an_error() {
    let dir = TestDir::new("host-hung");
    let (providers, controls) = five_hanging();
    let name = test_name();
    let mut args = args(&dir, &name);
    args.source = crate::cli::Source::None;
    let (_send, commands) = mpsc::channel::<HostCommand>();
    let mut out = Lines::default();
    let started = Instant::now();
    let result = run_with(
        &Layout::console(),
        &args,
        providers,
        &|| started.elapsed() > WAIT,
        &commands,
        &mut out,
        &crate::logging::null(),
    );
    for c in &controls {
        c.release();
    }
    assert!(
        result
            .as_ref()
            .is_err_and(|e| e.contains("hung and were abandoned")),
        "{result:?}"
    );
    assert_eq!(
        crate::exits::recent(&args.data_dir, crate::exits::Cause::Hung, format::utc_now()),
        1
    );
}

/// A writer-thread spawn that fails (a thread spawn cannot be made to fail for real).
fn no_writer_thread(
    _: Writer,
    _: Arc<dyn perfy_model::time::Clock>,
    _: store_thread::Cadence,
    _: store_thread::Retention,
) -> std::io::Result<perfy_store::writer_thread::WriterHandle> {
    Err(std::io::Error::other("no thread (test)"))
}

/// Regression (BC-2917): a writer thread that cannot start ends the start with its error, and the pipe that was
/// already serving is stopped first: when the host returns, no thread of its start is left running (the pipe's,
/// the query pool's, the Advice worker's).
#[test]
fn os_a_writer_thread_that_cannot_start_leaves_no_thread_of_the_start_running() {
    let dir = TestDir::new("host-no-writer");
    let mut args = args(&dir, &test_name());
    args.source = crate::cli::Source::None;
    let layout = Layout {
        store_spawn: no_writer_thread,
        ..Layout::console()
    };
    let (_send, commands) = mpsc::channel::<HostCommand>();
    let mut out = Lines::default();
    let before = perfy_win::selfproc::thread_count().unwrap();
    let result = run_with(
        &layout,
        &args,
        Vec::new(),
        &|| false,
        &commands,
        &mut out,
        &crate::logging::null(),
    );
    let after = perfy_win::selfproc::thread_count().unwrap();
    assert_eq!(
        (result, after),
        (
            Err("cannot start the writer thread: no thread (test)".to_owned()),
            before
        )
    );
}

/// The history the host gave the writer thread, captured by [`capturing_spawn`] (nextest runs each test in its own
/// process).
static GIVEN: Mutex<Option<store_thread::Retention>> = Mutex::new(None);

/// A writer-thread spawn that keeps the history it is given and fails, ending the start there.
fn capturing_spawn(
    _: Writer,
    _: Arc<dyn perfy_model::time::Clock>,
    _: store_thread::Cadence,
    retention: store_thread::Retention,
) -> std::io::Result<perfy_store::writer_thread::WriterHandle> {
    *GIVEN.lock().unwrap() = Some(retention);
    Err(std::io::Error::other("captured (test)"))
}

/// Plan review 2026-11-09 §3.1 (Medium): a host started within the grace of a shortening gives the writer thread
/// the stored history size and the grace from the settings file, so the restart deletes nothing before the grace
/// ends.
#[test]
fn os_a_restart_within_a_grace_gives_the_store_the_grace_from_the_settings_file() {
    use crate::settings_file::{LastChange, PendingGrace, Settings, policy_for};
    use perfy_model::retention::Choice;
    let dir = TestDir::new("host-grace-restart");
    let mut args = args(&dir, &test_name());
    args.source = crate::cli::Source::None;
    std::fs::create_dir_all(&args.data_dir).expect("data dir");
    let now = format::utc_now();
    let not_before = Timestamp::from_micros(now.micros() + 6 * 3_600_000_000);
    let stored = Settings {
        retention: Choice::OneWeek,
        grace: Some(PendingGrace {
            kept: Choice::KeepSummaries,
            not_before,
        }),
        last_change: Some(LastChange {
            at: now,
            sid: "S-1-5-21-1-2-3-1001".to_owned(),
        }),
        ..Settings::default()
    };
    crate::settings_file::write(&args.data_dir, &stored, now).expect("settings");
    let layout = Layout {
        store_spawn: capturing_spawn,
        ..Layout::console()
    };
    let (_send, commands) = mpsc::channel::<HostCommand>();
    let result = run_with(
        &layout,
        &args,
        Vec::new(),
        &|| false,
        &commands,
        &mut Lines::default(),
        &crate::logging::null(),
    );
    assert!(result.is_err(), "{result:?}");
    assert_eq!(
        *GIVEN.lock().unwrap(),
        Some(store_thread::Retention {
            jobs: policy_for(Choice::OneWeek),
            grace: Some(perfy_store::retention::Grace {
                kept: policy_for(Choice::KeepSummaries),
                not_before,
            }),
        })
    );
}

/// The distinct UTC days of raw ticks and of minute rollups.
type Days = (usize, usize);

/// The raw and minute days the store held before and after the daily run [`daily_run_spawn`] made.
static TIERS: Mutex<Option<(Days, Days)>> = Mutex::new(None);

/// The distinct UTC days of raw ticks and of minute rollups.
fn raw_and_minute_days(writer: &Writer) -> (usize, usize) {
    let count = |sql: &str| -> usize {
        writer
            .connection()
            .query_row(sql, [], |r| r.get::<_, i64>(0))
            .map(|n| usize::try_from(n).unwrap())
            .unwrap()
    };
    (
        count("SELECT count(DISTINCT block_start / 86400000000) FROM raw_ticks"),
        count("SELECT count(DISTINCT day) FROM rollup WHERE level = 60"),
    )
}

/// A writer-thread spawn that runs the daily job with the policy the host gives it (what the writer thread would
/// apply at its first maintenance), keeps the raw and minute days before and after, and fails, ending the start.
fn daily_run_spawn(
    mut writer: Writer,
    _: Arc<dyn perfy_model::time::Clock>,
    _: store_thread::Cadence,
    retention: store_thread::Retention,
) -> std::io::Result<perfy_store::writer_thread::WriterHandle> {
    let now = format::utc_now();
    let before = raw_and_minute_days(&writer);
    let policy =
        perfy_store::retention::policy_in_force(&retention.jobs, retention.grace.as_ref(), now);
    writer.run_daily(now, &policy).expect("daily job");
    *TIERS.lock().unwrap() = Some((before, raw_and_minute_days(&writer)));
    Err(std::io::Error::other("captured (test)"))
}

/// A store in `data_dir` with raw samples on four days 400, 200, 60 and 10 days ago, rolled up into minute
/// rollups and kept whole (Keep everything), and the history change to the choice `stored` recorded.
fn store_with_old_days(data_dir: &std::path::Path, stored: perfy_model::retention::Choice) {
    use perfy_model::frame::{GroupFrame, GroupId, Sample, SampleFlags};
    use perfy_model::identity::EntityKey;
    std::fs::create_dir_all(data_dir).expect("data dir");
    let conn = perfy_store::db::open(
        &data_dir.join(datadir::DB_FILE),
        perfy_store::db::Access::ReadWrite,
    )
    .expect("open");
    let mut w = Writer::new(conn, perfy_store::writer::StagePolicy::default());
    crate::analytics::tests::no_flush(&w);
    let now = format::utc_now().micros();
    let today = now - now.rem_euclid(86_400_000_000);
    let first = today - 400 * 86_400_000_000;
    let group = GroupId(1);
    w.register_group(group, "fast", 1_000_000).expect("group");
    let desc =
        perfy_model::metrics::desc("cpu.tctl", EntityKey::cpu_package(0), "rmsdk").expect("series");
    let series = w
        .register_series(&desc, group, Timestamp::from_micros(first))
        .expect("series");
    for days_ago in [400, 200, 60, 10] {
        let noon = today - days_ago * 86_400_000_000 + 12 * 3_600_000_000;
        for s in 0..120 {
            w.accept(&GroupFrame {
                group,
                tick: Timestamp::from_micros(noon + s * 1_000_000),
                samples: vec![(
                    series,
                    Sample {
                        value: Some(50.0),
                        flags: SampleFlags::NONE,
                    },
                )],
            })
            .expect("accept");
        }
        w.stage().expect("stage");
    }
    w.record(perfy_store::event::Event::RetentionChange {
        ts: Timestamp::from_micros(today - 100 * 86_400_000_000),
        old: perfy_model::retention::Choice::KeepSummaries.code(),
        new: stored.code(),
        sid: "S-1-5-21-1-2-3-1001".to_owned(),
    });
    let everything =
        crate::settings_file::policy_for(perfy_model::retention::Choice::KeepEverything);
    w.run_daily(Timestamp::from_micros(now), &everything)
        .expect("daily job");
    assert_eq!(raw_and_minute_days(&w), (4, 4), "the fixture's days");
}

/// The raw and minute days before and after the first daily run of a host started over [`store_with_old_days`]
/// (the choice `stored` recorded) with the settings file `file` (`None`: no file), the file held open without
/// sharing while the host reads it when `locked`.
fn tiers_after_start(
    label: &str,
    stored: perfy_model::retention::Choice,
    file: Option<&str>,
    locked: bool,
) -> (Days, Days) {
    let dir = TestDir::new(label);
    let mut args = args(&dir, &test_name());
    args.source = crate::cli::Source::None;
    store_with_old_days(&args.data_dir, stored);
    let path = crate::settings_file::path(&args.data_dir);
    if let Some(text) = file {
        std::fs::write(&path, text).expect("settings");
    }
    let _held = locked.then(|| {
        use std::os::windows::fs::OpenOptionsExt;
        std::fs::OpenOptions::new()
            .read(true)
            .share_mode(0)
            .open(&path)
            .expect("hold the settings file")
    });
    first_daily_run(&args)
}

/// The raw and minute days before and after the first daily run of a host started with `args`.
fn first_daily_run(args: &ConsoleArgs) -> (Days, Days) {
    let layout = Layout {
        store_spawn: daily_run_spawn,
        ..Layout::console()
    };
    let (_send, commands) = mpsc::channel::<HostCommand>();
    let result = run_with(
        &layout,
        args,
        Vec::new(),
        &|| false,
        &commands,
        &mut Lines::default(),
        &crate::logging::null(),
    );
    assert!(result.is_err(), "{result:?}");
    TIERS.lock().unwrap().take().expect("the daily run")
}

/// Runs the console host with `args` and its real writer thread through one pass of its loop, then stops it (the
/// writer commits what it holds).
fn run_once(args: &ConsoleArgs) {
    let (_send, commands) = mpsc::channel::<HostCommand>();
    run_with(
        &Layout::console(),
        args,
        Vec::new(),
        &|| true,
        &commands,
        &mut Lines::default(),
        &crate::logging::null(),
    )
    .expect("host");
}

/// The new choices of the history changes stored in `data_dir`, in the order they were stored.
fn stored_choices(data_dir: &std::path::Path) -> Vec<u8> {
    let conn = perfy_store::db::open(
        &data_dir.join(datadir::DB_FILE),
        perfy_store::db::Access::ReadWrite,
    )
    .expect("open");
    perfy_store::event::load(&conn)
        .expect("events")
        .into_iter()
        .filter_map(|e| match e {
            Ok(perfy_store::event::Event::RetentionChange { new, .. }) => Some(new),
            _ => None,
        })
        .collect()
}

/// 208 (L-1): the store lost the change to Keep everything that the valid settings file holds (queued, not
/// committed before a crash), so it records Keep summaries. The next start records the file's choice once (a
/// second start records nothing more), and a later corrupt file then deletes no raw or minute day. Before the fix,
/// the corrupt file gave the defaults and the daily run deleted the raw days older than 30 days.
#[test]
fn os_a_lost_keep_everything_change_is_recorded_at_start_and_a_later_rejection_deletes_nothing() {
    use perfy_model::retention::Choice;
    let dir = TestDir::new("host-retention-lost");
    let mut args = args(&dir, &test_name());
    args.source = crate::cli::Source::None;
    store_with_old_days(&args.data_dir, Choice::KeepSummaries);
    let path = crate::settings_file::path(&args.data_dir);
    std::fs::write(&path, keep_everything_file()).expect("settings");
    run_once(&args);
    let after_first = stored_choices(&args.data_dir);
    run_once(&args);
    let after_second = stored_choices(&args.data_dir);
    std::fs::write(&path, "garbage").expect("corrupt settings");
    let tiers = first_daily_run(&args);
    assert_eq!(
        (after_first, after_second, tiers),
        (vec![6, 7], vec![6, 7], ((4, 4), (4, 4)))
    );
}

/// A valid Keep everything settings file written now.
fn keep_everything_file() -> String {
    let s = crate::settings_file::Settings {
        retention: perfy_model::retention::Choice::KeepEverything,
        ..crate::settings_file::Settings::default()
    };
    crate::settings_file::to_toml(&s, format::utc_now()).expect("text")
}

/// 206b (M1): a Keep everything settings file that is corrupt, or that cannot be read at start (another process
/// holds it without sharing: an antivirus, a backup), gives RS-4's defaults, but the first daily run deletes no raw
/// or minute day: the store keeps what the history change it recorded (Keep everything) keeps.
#[test]
fn os_a_rejected_or_unreadable_keep_everything_file_deletes_nothing() {
    use perfy_model::retention::Choice;
    let unreadable = tiers_after_start(
        "host-rejected-everything-locked",
        Choice::KeepEverything,
        Some(&keep_everything_file()),
        true,
    );
    let corrupt = tiers_after_start(
        "host-rejected-everything-corrupt",
        Choice::KeepEverything,
        Some("settings_version = 1\nretention = 7\nrecording = maybe\n"),
        false,
    );
    assert_eq!(unreadable, ((4, 4), (4, 4)), "unreadable");
    assert_eq!(corrupt, ((4, 4), (4, 4)), "corrupt");
}

/// 206b: with Keep summaries recorded in the store, a corrupt file, and a valid Keep summaries file, run as before
/// 206b: the raw days older than 30 days go and the minute days of the last year stay. A valid Keep everything
/// file keeps everything.
#[test]
fn os_a_stored_keep_summaries_choice_behaves_as_before_after_a_rejected_file() {
    use perfy_model::retention::Choice;
    let summaries = crate::settings_file::to_toml(
        &crate::settings_file::Settings::default(),
        format::utc_now(),
    )
    .expect("text");
    assert_eq!(
        [
            tiers_after_start(
                "host-rejected-summaries",
                Choice::KeepSummaries,
                Some("garbage"),
                false
            ),
            tiers_after_start(
                "host-valid-summaries",
                Choice::KeepSummaries,
                Some(&summaries),
                false
            ),
            tiers_after_start(
                "host-valid-everything",
                Choice::KeepEverything,
                Some(&keep_everything_file()),
                false
            ),
        ],
        [((4, 4), (1, 3)), ((4, 4), (1, 3)), ((4, 4), (4, 4))]
    );
}

/// The broker switch as the host's loop first sees it, with `prepare` run on the data directory first.
fn switch_once_running(label: &str, prepare: impl FnOnce(&std::path::Path)) -> bool {
    let dir = TestDir::new(label);
    let mut args = args(&dir, &test_name());
    args.source = crate::cli::Source::None;
    std::fs::create_dir_all(&args.data_dir).expect("data dir");
    prepare(&args.data_dir);
    let layout = Layout::console();
    let switch = layout.recording.clone();
    let seen = Mutex::new(None);
    let (_send, commands) = mpsc::channel::<HostCommand>();
    run_with(
        &layout,
        &args,
        Vec::new(),
        &|| {
            seen.lock().unwrap().get_or_insert(switch.stopped());
            true
        },
        &commands,
        &mut Lines::default(),
        &crate::logging::null(),
    )
    .expect("host");
    seen.into_inner().unwrap().expect("the loop ran")
}

/// S6-L1: the broker switch starts not yet known (no connection) and the host opens it once it has read a settings
/// file that records, or keeps it closed for one that is stopped.
#[test]
fn os_the_host_opens_the_broker_switch_only_after_reading_the_settings() {
    let stopped = |dir: &std::path::Path| {
        let s = crate::settings_file::Settings {
            recording: crate::settings_file::Recording::Stopped {
                since: format::utc_now(),
            },
            ..crate::settings_file::Settings::default()
        };
        crate::settings_file::write(dir, &s, format::utc_now()).expect("settings");
    };
    assert_eq!(
        (
            Layout::console().recording.stopped(),
            switch_once_running("host-switch-on", |_| {}),
            switch_once_running("host-switch-stopped", stopped)
        ),
        (true, false, true)
    );
}

/// R28-F02: after three exits for the same cause within an hour, the host stays up degraded instead of exiting
/// again (no restart every minute for a cause that comes back): the pipe answers and its status names the failed
/// part.
#[test]
fn os_after_repeated_exits_for_one_cause_the_host_stays_up_degraded() {
    let dir = TestDir::new("host-degraded");
    let name = test_name();
    let mut args = args(&dir, &name);
    args.source = crate::cli::Source::None;
    std::fs::create_dir_all(&args.data_dir).expect("data dir");
    for _ in 0..crate::exits::MAX_REPEATS {
        crate::exits::record(&args.data_dir, crate::exits::Cause::Hung, format::utc_now())
            .expect("record");
    }
    let (providers, controls) = five_hanging();
    let (send, commands) = mpsc::channel();
    let host = {
        let args = args.clone();
        std::thread::spawn(move || {
            run_with(
                &Layout::console(),
                &args,
                providers,
                &|| false,
                &commands,
                &mut Lines::default(),
                &crate::logging::null(),
            )
        })
    };
    let mut client = connect(&name);
    let end = Instant::now() + WAIT;
    let part = loop {
        let all = statuses(&mut client);
        if let Some(st) = status_of(&all, "host-runtime") {
            break st.clone();
        }
        assert!(Instant::now() < end, "no degraded part: {all:?}");
        std::thread::sleep(Duration::from_millis(200));
    };
    let still_up = !host.is_finished();
    let _ = send.send(HostCommand::Stop);
    let result = host
        .join()
        .unwrap_or_else(|_| Err("the host panicked".to_owned()));
    for c in &controls {
        c.release();
    }
    assert_eq!(
        (part.reason(), still_up, result.is_ok()),
        (Some(ReasonCode::PartRestarting), true, true),
        "{part:?} {result:?}"
    );
}

/// T4-F01: a host started on a store of an older schema version that has a migration step (v0, as every store
/// collected before the M2c freeze, v1, as every store before the System-log events of G-01, and v2, as every store
/// before the quarantine kept a raw row's series, item 529) migrates it in
/// place after taking the lock and before the writer resumes, then serves the pipe; the stored rows are kept.
#[test]
fn os_a_host_started_on_an_older_store_migrates_it_and_serves() {
    for version in [0, 1, 2] {
        let dir = TestDir::new(&format!("host-older-store-v{version}"));
        let db_path = dir.join("data").join(crate::datadir::DB_FILE);
        std::fs::create_dir_all(dir.join("data")).expect("data dir");
        // The objects v3 added (item 529) and, before v2, those v2 added (G-01).
        let v2_objects = if version < 2 {
            "DROP TABLE system_event;"
        } else {
            ""
        };
        db::open(&db_path, Access::ReadWrite)
            .expect("create")
            .execute_batch(&format!(
                "INSERT INTO event (ts, kind, data) VALUES (1, 99, X'00'); ALTER TABLE quarantine DROP COLUMN block_end; \
                 ALTER TABLE quarantine DROP COLUMN series; ALTER TABLE quarantine DROP COLUMN sample_group; \
                 {v2_objects} PRAGMA user_version = {version};"
            ))
            .expect("older store");
        assert_eq!(
            db::probe(&db_path).expect("probe"),
            (db::APPLICATION_ID, version)
        );
        let (status, result, out) = with_host(&dir, Vec::new(), |name| {
            let mut client = connect(name);
            client.request(Request::Status, Duration::from_secs(10))
        });
        assert!(matches!(status, Ok(Reply::Status(_))), "{status:?}\n{out}");
        assert_eq!(result, Ok(()), "{out}");
        assert_eq!(
            db::probe(&db_path).expect("probe"),
            (db::APPLICATION_ID, db::SCHEMA_VERSION),
            "migrated from v{version}"
        );
        let conn = db::open(&db_path, Access::ReadOnly).expect("open");
        let kept: i64 = conn
            .query_row("SELECT count(*) FROM event WHERE kind = 99", [], |r| {
                r.get(0)
            })
            .expect("count");
        assert_eq!(kept, 1, "the stored rows are kept (v{version})");
    }
}

/// BC-3976: a host started on a store of schema v2 whose quarantine is damaged, one row of it or its whole page,
/// migrates it, serves and keeps the other rows. The start stopped on `store-migrate-failed`, at every start.
#[test]
fn os_a_host_started_on_a_v2_store_with_a_damaged_quarantine_serves() {
    for page in [false, true] {
        let dir = TestDir::new("host-damaged-quarantine");
        let db_path = dir.join("data").join(crate::datadir::DB_FILE);
        std::fs::create_dir_all(dir.join("data")).expect("data dir");
        db::open(&db_path, Access::ReadWrite)
            .expect("create")
            .execute_batch(
                "INSERT INTO event (ts, kind, data) VALUES (1, 99, X'00'); PRAGMA ignore_check_constraints = ON; \
                 INSERT INTO quarantine (ts, origin, origin_id, reason, data) VALUES (5, 'raw_chunj', 7, 'r', x'01');",
            )
            .expect("rows");
        if page {
            crate::doctor::tests::damaged_v2_quarantine(&db_path);
        } else {
            db::open(&db_path, Access::ReadWrite)
                .expect("open")
                .execute_batch(
                    "ALTER TABLE quarantine DROP COLUMN block_end; ALTER TABLE quarantine DROP COLUMN series; \
                     ALTER TABLE quarantine DROP COLUMN sample_group; PRAGMA user_version = 2;",
                )
                .expect("v2 store");
        }
        let (status, result, out) = with_host(&dir, Vec::new(), |name| {
            let mut client = connect(name);
            client.request(Request::Status, Duration::from_secs(10))
        });
        assert!(matches!(status, Ok(Reply::Status(_))), "{status:?}\n{out}");
        assert_eq!(result, Ok(()), "{out}");
        let conn = db::open(&db_path, Access::ReadOnly).expect("a v3 store");
        let count = |sql: &str| -> i64 { conn.query_row(sql, [], |r| r.get(0)).expect("count") };
        assert_eq!(
            (
                count("SELECT count(*) FROM event WHERE kind = 99"),
                count("SELECT count(*) FROM quarantine WHERE origin = 'raw_chunk'"),
                count("SELECT count(*) FROM sqlite_schema WHERE name = 'quarantine_damaged'"),
            ),
            (1, i64::from(!page), i64::from(page)),
            "the page damaged: {page}"
        );
    }
}

/// R2-F02: a host started on an older store runs only the schema step before it serves; the blob rewrite is
/// the writer's, later. Here the store holds a process blob of a version newer than this build's, which stops
/// the rewrite: the host still starts, serves and migrates the schema, and the blob stays as it is.
#[test]
fn os_a_host_serves_an_older_store_before_its_blobs_are_rewritten() {
    let dir = TestDir::new("host-older-blobs");
    let db_path = dir.join("data").join(crate::datadir::DB_FILE);
    std::fs::create_dir_all(dir.join("data")).expect("data dir");
    let newer = [
        b'P',
        b'F',
        perfy_store::envelope::BlobKind::Processes as u8,
        perfy_store::procs::BLOCK_RENDER_VERSION + 1,
        0,
        0,
    ];
    let conn = db::open(&db_path, Access::ReadWrite).expect("create");
    conn.execute(
        "INSERT INTO sample_group (id, name, period_us) VALUES (1, 'test-older', 1000000)",
        [],
    )
    .expect("group");
    conn.execute(
        "INSERT INTO proc_block (sample_group, block_start, tick_count, row_count, data) \
         VALUES (1, ?1, 1, 1, ?2)",
        // Today's block: the daily job at start neither aggregates nor deletes it.
        (format::utc_now().micros(), newer.as_slice()),
    )
    .expect("newer blob");
    conn.execute_batch("ALTER TABLE quarantine DROP COLUMN block_end; ALTER TABLE quarantine DROP COLUMN series; ALTER TABLE quarantine DROP COLUMN sample_group; DROP TABLE system_event; PRAGMA user_version = 0;")
        .expect("older store");
    drop(conn);
    let (status, result, out) = with_host(&dir, Vec::new(), |name| {
        let mut client = connect(name);
        client.request(Request::Status, Duration::from_secs(10))
    });
    assert!(matches!(status, Ok(Reply::Status(_))), "{status:?}\n{out}");
    assert_eq!(result, Ok(()), "{out}");
    assert_eq!(
        db::probe(&db_path).expect("probe"),
        (db::APPLICATION_ID, db::SCHEMA_VERSION),
        "the schema step ran"
    );
    let conn = db::open(&db_path, Access::ReadOnly).expect("open");
    let kept: Vec<u8> = conn
        .query_row("SELECT data FROM proc_block", [], |r| r.get(0))
        .expect("blob");
    assert_eq!(
        kept, newer,
        "the blob the rewrite cannot read is left as it is"
    );
}

/// R28b-F01: a host that stays up degraded exits again (an error, so that the service manager restarts it) once
/// the oldest exit for the cause leaves the hour, instead of running without the part for the rest of its uptime.
/// The oldest record is dated 20 s inside the hour, so the degraded phase ends during the test.
#[test]
fn os_a_degraded_host_exits_again_once_the_oldest_exit_leaves_the_hour() {
    let dir = TestDir::new("host-degraded-retry");
    let name = test_name();
    let mut args = args(&dir, &name);
    args.source = crate::cli::Source::None;
    std::fs::create_dir_all(&args.data_dir).expect("data dir");
    let now = format::utc_now().micros();
    for at in [now - crate::exits::WINDOW_US + 20_000_000, now - 2, now - 1] {
        crate::exits::record(
            &args.data_dir,
            crate::exits::Cause::Hung,
            Timestamp::from_micros(at),
        )
        .expect("record");
    }
    let (providers, controls) = five_hanging();
    let (_send, commands) = mpsc::channel();
    let host = {
        let args = args.clone();
        std::thread::spawn(move || {
            run_with(
                &Layout::console(),
                &args,
                providers,
                &|| false,
                &commands,
                &mut Lines::default(),
                &crate::logging::null(),
            )
        })
    };
    let mut client = connect(&name);
    let end = Instant::now() + WAIT;
    let degraded = loop {
        let all = statuses(&mut client);
        if status_of(&all, "host-runtime").is_some() {
            break true;
        }
        if host.is_finished() || Instant::now() >= end {
            break false;
        }
        std::thread::sleep(Duration::from_millis(200));
    };
    drop(client);
    let end = Instant::now() + WAIT;
    while !host.is_finished() && Instant::now() < end {
        std::thread::sleep(Duration::from_millis(200));
    }
    let finished = host.is_finished();
    for c in &controls {
        c.release();
    }
    let result = host
        .join()
        .unwrap_or_else(|_| Err("the host panicked".to_owned()));
    assert_eq!(
        (
            degraded,
            finished,
            result
                .as_ref()
                .err()
                .is_some_and(|e| e.contains("degraded mode is over")),
            crate::exits::recent(&args.data_dir, crate::exits::Cause::Hung, format::utc_now()),
        ),
        (true, true, true, 3),
        "{result:?}"
    );
}

/// R2-F05: a schema step that fails (here a v0 file whose objects differ from the build's, which `open_older`
/// refuses) stops the start with the stable code, records an exit of cause `migrate` in the data directory,
/// and `doctor` reports it while the store does not open.
#[test]
fn os_a_failed_schema_step_is_recorded_and_reported_by_doctor() {
    let dir = TestDir::new("host-migrate-fails");
    let name = test_name();
    let args = args(&dir, &name);
    std::fs::create_dir_all(&args.data_dir).expect("data dir");
    let db_path = args.data_dir.join(crate::datadir::DB_FILE);
    db::open(&db_path, Access::ReadWrite)
        .expect("create")
        .execute_batch("ALTER TABLE quarantine DROP COLUMN block_end; ALTER TABLE quarantine DROP COLUMN series; ALTER TABLE quarantine DROP COLUMN sample_group; DROP TABLE system_event; ALTER TABLE event ADD COLUMN extra INTEGER; PRAGMA user_version = 0;")
        .expect("changed v0 file");
    let (_send, commands) = mpsc::channel();
    let result = run_with(
        &Layout::console(),
        &args,
        Vec::new(),
        &|| false,
        &commands,
        &mut Lines::default(),
        &crate::logging::null(),
    );
    let now = format::utc_now();
    let report = crate::doctor::gather(&db_path, Vec::new(), now);
    let problems = crate::doctor::problems(&report);
    assert_eq!(
        (
            result
                .as_ref()
                .err()
                .is_some_and(|e| e.starts_with(MIGRATE_FAILED)),
            crate::exits::recent(&args.data_dir, crate::exits::Cause::Migrate, now),
            problems.iter().any(|p| p.contains(MIGRATE_FAILED)),
        ),
        (true, 1, true),
        "{result:?}\n{problems:?}"
    );
}

/// A development store (schema v0, one marker event) under the old file name `perfy.v0.db`.
fn legacy_v0_store(data: &std::path::Path) -> std::path::PathBuf {
    std::fs::create_dir_all(data).expect("data dir");
    let legacy = data.join(crate::datadir::LEGACY_DB_FILE);
    db::open(&legacy, Access::ReadWrite)
        .expect("create")
        .execute_batch(
            "INSERT INTO event (ts, kind, data) VALUES (1, 99, X'00'); ALTER TABLE quarantine DROP COLUMN block_end; ALTER TABLE quarantine DROP COLUMN series; ALTER TABLE quarantine DROP COLUMN sample_group; DROP TABLE system_event; PRAGMA user_version = 0;",
        )
        .expect("v0 store");
    legacy
}

/// FZ-6: a host started on a data directory that holds only `perfy.v0.db` (schema v0) moves it to `perfy.db`
/// after taking the lock, migrates it to the current schema and serves the pipe; the stored rows are kept and the old
/// name is gone.
#[test]
fn os_a_host_started_on_the_v0_file_name_renames_it_migrates_it_and_serves() {
    let dir = TestDir::new("host-v0-name");
    let data = dir.join("data");
    let legacy = legacy_v0_store(&data);
    let db_path = data.join(crate::datadir::DB_FILE);
    let (status, result, out) = with_host(&dir, Vec::new(), |name| {
        let mut client = connect(name);
        client.request(Request::Status, Duration::from_secs(10))
    });
    assert!(matches!(status, Ok(Reply::Status(_))), "{status:?}\n{out}");
    assert_eq!(result, Ok(()), "{out}");
    assert!(!legacy.exists(), "the old name is gone");
    assert_eq!(
        db::probe(&db_path).expect("probe"),
        (db::APPLICATION_ID, db::SCHEMA_VERSION),
        "renamed and migrated"
    );
    let conn = db::open(&db_path, Access::ReadOnly).expect("open");
    let kept: i64 = conn
        .query_row("SELECT count(*) FROM event WHERE kind = 99", [], |r| {
            r.get(0)
        })
        .expect("count");
    assert_eq!(kept, 1, "the stored rows are kept");
}

/// FZ-6: with both files present the host opens `perfy.db` and leaves `perfy.v0.db` exactly as it was.
#[test]
fn os_a_host_with_both_store_files_uses_perfy_db_and_leaves_the_old_one() {
    let dir = TestDir::new("host-both-names");
    let data = dir.join("data");
    let legacy = legacy_v0_store(&data);
    let before = std::fs::read(&legacy).expect("read");
    let db_path = data.join(crate::datadir::DB_FILE);
    drop(db::open(&db_path, Access::ReadWrite).expect("create the v1 store"));
    let (status, result, out) = with_host(&dir, Vec::new(), |name| {
        let mut client = connect(name);
        client.request(Request::Status, Duration::from_secs(10))
    });
    assert!(matches!(status, Ok(Reply::Status(_))), "{status:?}\n{out}");
    assert_eq!(result, Ok(()), "{out}");
    assert_eq!(std::fs::read(&legacy).expect("read"), before, "untouched");
    assert_eq!(
        db::probe(&db_path).expect("probe"),
        (db::APPLICATION_ID, db::SCHEMA_VERSION)
    );
    let conn = db::open(&db_path, Access::ReadOnly).expect("open");
    let marker: i64 = conn
        .query_row("SELECT count(*) FROM event WHERE kind = 99", [], |r| {
            r.get(0)
        })
        .expect("count");
    assert_eq!(marker, 0, "the host served perfy.db, not the old file");
}

/// FZ-6, AGENTS.md section 15: a rename that fails (here another program holds `perfy.v0.db` open without
/// sharing deletion) stops the start with the stable code and a clear reason, records an exit of cause
/// `rename`, and leaves the store usable under its old name; once the holder is gone the next start moves it.
#[test]
fn os_a_failed_rename_refuses_the_start_and_leaves_the_store_usable() {
    use std::os::windows::fs::OpenOptionsExt;
    let dir = TestDir::new("host-rename-fails");
    let name = test_name();
    let args = args(&dir, &name);
    let legacy = legacy_v0_store(&args.data_dir);
    let holder = std::fs::OpenOptions::new()
        .read(true)
        .share_mode(0x3) // FILE_SHARE_READ | FILE_SHARE_WRITE, not FILE_SHARE_DELETE
        .open(&legacy)
        .expect("holder");
    let start = |args: &ConsoleArgs| {
        let (_send, commands) = mpsc::channel();
        run_with(
            &Layout::console(),
            args,
            Vec::new(),
            &|| true,
            &commands,
            &mut Lines::default(),
            &crate::logging::null(),
        )
    };
    let refused = start(&args).expect_err("the rename fails");
    assert!(
        refused.starts_with(RENAME_FAILED)
            && refused.contains("cannot rename perfy.v0.db")
            && refused.contains("another program holds it open (sharing violation)"),
        "{refused}"
    );
    let now = format::utc_now();
    assert_eq!(
        (
            crate::exits::recent(&args.data_dir, crate::exits::Cause::Rename, now),
            crate::exits::recent(&args.data_dir, crate::exits::Cause::Migrate, now),
        ),
        (1, 0),
        "H4-02: the rename has its own exit cause"
    );
    // H4-02 (BC-1052): doctor names the failed rename, not a missing database or a schema migration.
    let db_path = args.data_dir.join(crate::datadir::DB_FILE);
    let problems = crate::doctor::problems(&crate::doctor::gather(&db_path, Vec::new(), now));
    assert!(
        problems.iter().any(|p| p.contains(RENAME_FAILED))
            && !problems.iter().any(|p| p.contains(MIGRATE_FAILED)),
        "{problems:?}"
    );
    assert!(!args.data_dir.join(crate::datadir::DB_FILE).exists());
    assert_eq!(db::probe(&legacy).expect("probe"), (db::APPLICATION_ID, 0));
    drop(holder);
    start(&args).expect("the next start moves the store and runs");
    assert!(!legacy.exists());
    assert_eq!(
        db::probe(&args.data_dir.join(crate::datadir::DB_FILE)).expect("probe"),
        (db::APPLICATION_ID, db::SCHEMA_VERSION)
    );
}
