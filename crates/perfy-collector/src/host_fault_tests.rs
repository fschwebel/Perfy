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
    let name = test_name();
    let args = args(dir, &name);
    let (send, commands) = mpsc::channel();
    let out = Lines::default();
    let host = {
        let mut out = out.clone();
        std::thread::spawn(move || {
            run_with(
                &Layout::console(),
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

/// T4-F01: a host started on a store of an older schema version that has a migration step (here v0, as every
/// store collected before the M2c freeze) migrates it in place after taking the lock and before the writer
/// resumes, then serves the pipe; the stored rows are kept.
#[test]
fn os_a_host_started_on_an_older_store_migrates_it_and_serves() {
    let dir = TestDir::new("host-older-store");
    let db_path = dir.join("data").join(crate::datadir::DB_FILE);
    std::fs::create_dir_all(dir.join("data")).expect("data dir");
    db::open(&db_path, Access::ReadWrite)
        .expect("create")
        .execute_batch(
            "INSERT INTO event (ts, kind, data) VALUES (1, 99, X'00'); PRAGMA user_version = 0;",
        )
        .expect("older store");
    assert_eq!(db::probe(&db_path).expect("probe"), (db::APPLICATION_ID, 0));
    let (status, result, out) = with_host(&dir, Vec::new(), |name| {
        let mut client = connect(name);
        client.request(Request::Status, Duration::from_secs(10))
    });
    assert!(matches!(status, Ok(Reply::Status(_))), "{status:?}\n{out}");
    assert_eq!(result, Ok(()), "{out}");
    assert_eq!(
        db::probe(&db_path).expect("probe"),
        (db::APPLICATION_ID, db::SCHEMA_VERSION),
        "migrated"
    );
    let conn = db::open(&db_path, Access::ReadOnly).expect("open");
    let kept: i64 = conn
        .query_row("SELECT count(*) FROM event WHERE kind = 99", [], |r| {
            r.get(0)
        })
        .expect("count");
    assert_eq!(kept, 1, "the stored rows are kept");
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
    conn.execute_batch("PRAGMA user_version = 0;")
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
        .execute_batch("ALTER TABLE event ADD COLUMN extra INTEGER; PRAGMA user_version = 0;")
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
            "INSERT INTO event (ts, kind, data) VALUES (1, 99, X'00'); PRAGMA user_version = 0;",
        )
        .expect("v0 store");
    legacy
}

/// FZ-6: a host started on a data directory that holds only `perfy.v0.db` (schema v0) moves it to `perfy.db`
/// after taking the lock, migrates it to schema v1 and serves the pipe; the stored rows are kept and the old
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
