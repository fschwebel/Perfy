//! The `eventlog` source on a fake of its OS boundary (a System log held in memory, read as `perfy_win::systemlog`
//! reads the real one) with a real writer thread on a test store, the real filter on this PC's System log, and the
//! source in the collector runtime next to another source while its read hangs (AGENTS.md section 15).

use super::*;
use perfy_collect::fault::{Fault, FaultProvider};
use perfy_collect::schedule::{ManualTicker, Ticker};
use perfy_model::status::SourceStatus;
use perfy_model::time::{Clock, ManualClock};
use perfy_store::db::{self, Access};
use perfy_store::writer::{StagePolicy, Writer};
use perfy_store::writer_thread::{self, ThreadConfig, WriterHandle};
use perfy_testkit::TestDir;
use std::sync::mpsc;

const S: i64 = 1_000_000;
const HOUR: i64 = 3_600 * S;
/// A UTC midnight (2026-11-01), a multiple of the 5-minute period.
const NOW: i64 = 1_793_491_200_000_000;
/// The FILETIME of the Unix epoch, in 100 ns intervals.
const EPOCH_FT: u64 = 116_444_736_000_000_000;

fn ft(us: i64) -> u64 {
    EPOCH_FT + u64::try_from(us).expect("after 1970") * 10
}

fn rec(id: u64, provider: &str, event: u16, us: i64) -> Record {
    Record {
        provider: provider.to_owned(),
        event_id: event,
        record_id: id,
        time_created: ft(us),
    }
}

/// An unrelated record (most of the System log).
fn other(id: u64, us: i64) -> Record {
    rec(id, "Service Control Manager", 7036, us)
}

fn restart(id: u64, us: i64) -> Record {
    rec(id, "Microsoft-Windows-Kernel-Power", 41, us)
}

fn stop_error(id: u64, us: i64) -> Record {
    rec(id, "Microsoft-Windows-WER-SystemErrorReporting", 1001, us)
}

/// What a call of the fake does.
#[derive(Clone)]
enum Answer {
    Log,
    Fail(perfy_win::Error),
    /// Blocks until the test drops the sender (or sends), after telling it that the call started.
    Hang(mpsc::Sender<()>, Arc<Mutex<mpsc::Receiver<()>>>),
}

/// A System log in memory: `*` reads every record, the source's filter the seven events (and, with its time
/// condition, those created within the given milliseconds of `now`), in record order after `after`.
#[derive(Clone)]
struct FakeLog {
    records: Arc<Mutex<Vec<Record>>>,
    now: Arc<Mutex<i64>>,
    answer: Arc<Mutex<Answer>>,
    calls: Arc<Mutex<Vec<String>>>,
}

impl FakeLog {
    fn new(records: Vec<Record>) -> FakeLog {
        FakeLog {
            records: Arc::new(Mutex::new(records)),
            now: Arc::new(Mutex::new(NOW)),
            answer: Arc::new(Mutex::new(Answer::Log)),
            calls: Arc::new(Mutex::new(Vec::new())),
        }
    }

    fn set(&self, answer: Answer) {
        *self.answer.lock().unwrap() = answer;
    }

    fn push(&self, r: Record) {
        self.records.lock().unwrap().push(r);
    }

    fn calls(&self) -> Vec<String> {
        std::mem::take(&mut *self.calls.lock().unwrap())
    }

    fn answer(&self) -> Result<(), perfy_win::Error> {
        let answer = self.answer.lock().unwrap().clone();
        match answer {
            Answer::Log => Ok(()),
            Answer::Fail(e) => Err(e),
            Answer::Hang(entered, release) => {
                let _ = entered.send(());
                let _ = release.lock().unwrap().recv();
                Err(perfy_win::Error::Timeout { api: "EvtNext" })
            }
        }
    }
}

impl LogOs for FakeLog {
    fn newest(&mut self) -> Result<Option<Record>, perfy_win::Error> {
        self.calls.lock().unwrap().push("newest".to_owned());
        self.answer()?;
        Ok(self.records.lock().unwrap().last().cloned())
    }

    fn read(&mut self, query: &str, after: u64, max: usize) -> Result<Read, perfy_win::Error> {
        let kind = if query == "*" {
            "all"
        } else if query.contains("timediff") {
            "events within"
        } else {
            "events"
        };
        self.calls
            .lock()
            .unwrap()
            .push(format!("{kind} after {after}"));
        self.answer()?;
        let within_us = query
            .split("<= ")
            .nth(1)
            .and_then(|t| t.split(']').next())
            .and_then(|t| t.parse::<i64>().ok())
            .map(|ms| ms * 1000);
        let now = *self.now.lock().unwrap();
        let matching: Vec<Record> = self
            .records
            .lock()
            .unwrap()
            .iter()
            .filter(|r| r.record_id > after)
            .filter(|r| query == "*" || SystemEvent::classify(&r.provider, r.event_id).is_some())
            .filter(|r| within_us.is_none_or(|w| micros_of(r.time_created) >= now - w))
            .cloned()
            .collect();
        let more = matching.len() > max;
        Ok(Read {
            records: matching.into_iter().take(max).collect(),
            malformed: 0,
            more,
        })
    }
}

/// A test store with its writer thread (no maintenance).
fn store(name: &str) -> (TestDir, WriterHandle) {
    let dir = TestDir::new(name);
    let conn = db::open(&dir.join("perfy.db"), Access::ReadWrite).expect("open");
    let writer = Writer::resume(conn, StagePolicy::default()).expect("writer");
    crate::analytics::tests::no_flush(&writer);
    let clock: Arc<dyn Clock> = Arc::new(ManualClock::new(Timestamp::from_micros(NOW)));
    let handle = writer_thread::spawn(
        writer,
        ThreadConfig {
            maintenance_every: None,
            ..ThreadConfig::new(clock)
        },
    )
    .expect("writer thread");
    (dir, handle)
}

fn ctx(us: i64) -> TickCtx {
    TickCtx {
        tick: Timestamp::from_micros(us),
        qpc: perfy_model::time::QpcInstant(0),
        qpc_frequency: 10_000_000,
    }
}

/// A source on `log`, attached to `store` with the stored state.
fn source(log: &FakeLog, store: &WriterHandle, state: ReaderState) -> SystemLogProvider {
    let link = Link::default();
    link.attach(store.sender(), state);
    SystemLogProvider::with_os(Box::new(log.clone()), link)
}

fn sample(p: &mut SystemLogProvider, us: i64) -> Result<(), ProviderError> {
    let mut out = FrameWriter::new();
    p.sample(&ctx(us), &mut out)
}

/// The stored events (time from NOW, kind, record), and the stored reader state.
fn stored(dir: &TestDir, store: &WriterHandle) -> (Vec<(i64, u8, i64)>, ReaderState) {
    store.flush().expect("flush");
    let conn = db::open(&dir.join("perfy.db"), Access::ReadOnly).expect("open");
    let mut st = conn
        .prepare("SELECT ts, kind, record FROM system_event ORDER BY ts, kind, record")
        .expect("prepare");
    let rows = st
        .query_map([], |r| {
            Ok((r.get::<_, i64>(0)? - NOW, r.get::<_, u8>(1)?, r.get(2)?))
        })
        .expect("query")
        .collect::<Result<Vec<_>, _>>()
        .expect("rows");
    let state = perfy_store::system_event::reader_state(&conn).expect("state");
    (rows, state)
}

/// The filter names every provider with its ID, and the time condition only when asked.
#[test]
fn the_filter_names_each_provider_with_its_event_id() {
    let f = filter(None);
    assert!(f.starts_with("*[System[") && f.ends_with("]]"), "{f}");
    for k in SystemEvent::ALL {
        for p in k.providers() {
            assert!(f.contains(&format!("Provider[@Name='{p}']")), "{p} in {f}");
        }
        assert!(f.contains(&format!("EventID={})", k.event_id())), "{k:?}");
    }
    assert!(!f.contains("timediff"));
    assert!(
        filter(Some(2_592_000_000)).contains("TimeCreated[timediff(@SystemTime) <= 2592000000]")
    );
}

/// The real filter on this PC's System log: the event log service accepts it, the read stays within its bound and
/// every event it gives is one of the seven kinds (a provider's other IDs are not matched).
#[test]
fn os_the_filter_reads_this_pcs_system_log() {
    let mut log = WinLog;
    let newest = log
        .newest()
        .expect("the newest record")
        .expect("a System log holds records");
    assert!(newest.record_id > 0);
    let within = u64::try_from(FIRST_READ_DAYS * DAY_US / 1000).expect("ms");
    let read = log
        .read(&filter(Some(within)), 0, MAX_PER_READ)
        .expect("the service accepts the filter");
    assert_eq!(read.malformed, 0);
    for r in &read.records {
        assert!(
            SystemEvent::classify(&r.provider, r.event_id).is_some(),
            "{} {}",
            r.provider,
            r.event_id
        );
    }
    let after = log
        .read(&filter(None), newest.record_id, MAX_PER_READ)
        .expect("a read after the newest record");
    assert!(after.records.iter().all(|r| r.record_id > newest.record_id));
}

/// The first read covers the last 30 days with the time condition and stores the seven kinds only; the next poll
/// checks the record it stopped at and reads after it only; a later event is stored once.
#[test]
fn the_first_read_covers_30_days_and_the_next_polls_read_after_the_position() {
    let (dir, store) = store("eventlog-first");
    let log = FakeLog::new(vec![
        restart(1, NOW - 40 * 24 * HOUR),
        other(2, NOW - 40 * 24 * HOUR),
        restart(3, NOW - 2 * HOUR),
        stop_error(4, NOW - 2 * HOUR + S),
        rec(5, "Microsoft-Windows-WindowsUpdateClient", 19, NOW - HOUR),
        other(6, NOW - 60 * S),
    ]);
    let mut p = source(&log, &store, ReaderState::default());
    sample(&mut p, NOW).expect("first poll");
    assert_eq!(
        log.calls(),
        ["newest", "all after 0", "events within after 0"]
    );
    let (rows, state) = stored(&dir, &store);
    assert_eq!(rows, [(-2 * HOUR, 4, 3), (-2 * HOUR + S, 5, 4)]);
    assert_eq!(
        (state.from, state.until, state.position.map(|p| p.record)),
        (
            Some(Timestamp::from_micros(NOW - 30 * 24 * HOUR)),
            Some(Timestamp::from_micros(NOW)),
            Some(6)
        )
    );
    log.push(other(7, NOW + 10 * S));
    log.push(restart(8, NOW + 20 * S));
    sample(&mut p, NOW + 300 * S).expect("second poll");
    assert_eq!(log.calls(), ["newest", "all after 5", "events after 6"]);
    sample(&mut p, NOW + 600 * S).expect("third poll");
    assert_eq!(log.calls(), ["newest", "all after 7", "events after 8"]);
    let (rows, state) = stored(&dir, &store);
    assert_eq!(rows.len(), 3);
    assert_eq!(rows.last(), Some(&(20 * S, 4, 8)));
    assert_eq!(state.until, Some(Timestamp::from_micros(NOW + 600 * S)));
    assert_eq!(p.counts().full_reads, 1);
    store.shutdown().expect("shutdown");
}

/// A log younger than 30 days: the coverage starts at its oldest record, so that no day before it is said to hold no
/// event.
#[test]
fn the_coverage_starts_at_the_oldest_record_of_a_younger_log() {
    let (dir, store) = store("eventlog-young");
    let log = FakeLog::new(vec![other(1, NOW - 3 * 24 * HOUR), restart(2, NOW - HOUR)]);
    let mut p = source(&log, &store, ReaderState::default());
    sample(&mut p, NOW).expect("poll");
    let (_, state) = stored(&dir, &store);
    assert_eq!(
        state.from,
        Some(Timestamp::from_micros(NOW - 3 * 24 * HOUR))
    );
    store.shutdown().expect("shutdown");
}

/// A service restart resumes at the stored position; a log cleared since (the record at the position is gone, or
/// another record has its ID) is read again from its oldest record, from the end of the covered time less the
/// margin, and its events are stored although their record IDs were used before.
#[test]
fn a_restart_resumes_at_the_stored_position_and_a_cleared_log_is_read_again() {
    let (dir, store) = store("eventlog-cleared");
    let log = FakeLog::new(vec![other(1, NOW - HOUR), restart(2, NOW - 30 * 60 * S)]);
    let mut p = source(&log, &store, ReaderState::default());
    sample(&mut p, NOW).expect("poll");
    let (_, state) = stored(&dir, &store);
    drop(p);
    // A new source (a service restart) with the stored state.
    log.push(stop_error(3, NOW + 10 * S));
    let mut p = source(&log, &store, state);
    log.calls();
    sample(&mut p, NOW + 300 * S).expect("after a restart");
    assert_eq!(log.calls(), ["newest", "all after 1", "events after 2"]);
    // The log is cleared: its records start again at 1 with later times, fewer than the position (3), which no read
    // needs to look at.
    *log.records.lock().unwrap() = vec![other(1, NOW + 400 * S), restart(2, NOW + 500 * S)];
    *log.now.lock().unwrap() = NOW + 600 * S;
    sample(&mut p, NOW + 600 * S).expect("after a clear");
    assert_eq!(log.calls(), ["newest", "events within after 0"]);
    // Cleared again, and grown past the position (2): the record of that ID has another time.
    *log.records.lock().unwrap() = vec![
        other(1, NOW + 700 * S),
        other(2, NOW + 710 * S),
        stop_error(3, NOW + 720 * S),
    ];
    *log.now.lock().unwrap() = NOW + 900 * S;
    sample(&mut p, NOW + 900 * S).expect("after a second clear");
    assert_eq!(
        log.calls(),
        ["newest", "all after 1", "events within after 0"]
    );
    let (rows, state) = stored(&dir, &store);
    assert_eq!(
        rows,
        [
            (-30 * 60 * S, 4, 2),
            (10 * S, 5, 3),
            (500 * S, 4, 2),
            (720 * S, 5, 3)
        ]
    );
    assert_eq!(state.position.map(|p| p.record), Some(3));
    assert_eq!(
        p.counts().full_reads,
        2,
        "the two clears (the first read was the first source's)"
    );
    store.shutdown().expect("shutdown");
}

/// A flood is read in bounded reads: a poll takes at most `MAX_PER_READ` events, the position and the coverage stop
/// at the last one read, the next poll goes on from there; the store keeps at most its cap per kind and day, and the
/// other kinds of that day are stored.
#[test]
fn a_flood_is_read_in_bounded_reads_and_capped_per_day() {
    let (dir, store) = store("eventlog-flood");
    let mut records: Vec<Record> = (1..=3000u64)
        .map(|i| {
            rec(
                i,
                "Microsoft-Windows-WHEA-Logger",
                19,
                NOW - 2 * HOUR + i64::try_from(i).unwrap() * 1000,
            )
        })
        .collect();
    records.push(restart(3001, NOW - HOUR));
    let log = FakeLog::new(records);
    let mut p = source(&log, &store, ReaderState::default());
    sample(&mut p, NOW).expect("first bounded read");
    let (rows, state) = stored(&dir, &store);
    assert_eq!(
        rows.len(),
        perfy_store::system_event::MAX_PER_KIND_DAY as usize
    );
    assert_eq!(state.position.map(|p| p.record), Some(MAX_PER_READ as u64));
    assert!(state.until < Some(Timestamp::from_micros(NOW)), "{state:?}");
    sample(&mut p, NOW + 300 * S).expect("the rest");
    let (rows, state) = stored(&dir, &store);
    assert_eq!(
        rows.len(),
        perfy_store::system_event::MAX_PER_KIND_DAY as usize + 1,
        "the restart of the same day is stored"
    );
    assert_eq!(state.position.map(|p| p.record), Some(3001));
    assert_eq!(p.counts().stored.over_cap, 3000 - MAX_PER_READ as u32);
    store.shutdown().expect("shutdown");
}

/// Absurd and unrelated records are left out and counted: a time before 2000 or more than a day ahead, another
/// provider's ID, an ID of a known provider that is not one of the seven.
#[test]
fn absurd_and_unrelated_records_are_left_out() {
    let now = Timestamp::from_micros(NOW);
    let records = [
        restart(1, NOW - HOUR),
        Record {
            time_created: 0,
            ..restart(2, NOW)
        },
        restart(3, 946_684_800_000_000 - S),
        restart(4, NOW + 2 * 24 * HOUR),
        rec(5, "Microsoft-Windows-Kernel-Power", 42, NOW),
        rec(6, "Microsoft-Windows-Kernel-Boot", 18, NOW),
        Record {
            time_created: u64::MAX,
            ..restart(7, NOW)
        },
        restart(8, NOW + 23 * HOUR),
    ];
    let (rows, left_out) = rows_of(&records, now);
    let ids: Vec<u64> = rows.iter().map(|r| r.record).collect();
    assert_eq!((ids, left_out), (vec![1, 8], 6));
}

/// Each failure of the event log gives the source its status: a refused read is Unavailable for lack of rights, an
/// absent channel Not present, a refused filter Not supported, an unreachable service and a time-out Transient; the
/// store gets nothing, and the next poll after a transient failure reads normally.
#[test]
fn each_failure_of_the_event_log_gives_its_status() {
    let (dir, store) = store("eventlog-errors");
    let log = FakeLog::new(vec![restart(1, NOW - HOUR)]);
    let mut p = source(&log, &store, ReaderState::default());
    let cases = [
        (
            perfy_win::Error::win32("EvtQuery", 5),
            Some(ReasonCode::NeedsElevation),
        ),
        (
            perfy_win::Error::win32("EvtQuery", 15007),
            Some(ReasonCode::NotPresent),
        ),
        (
            perfy_win::Error::win32("EvtQuery", 15001),
            Some(ReasonCode::NotSupported),
        ),
        (perfy_win::Error::win32("EvtQuery", 1722), None),
        (perfy_win::Error::Timeout { api: "EvtNext" }, None),
        (perfy_win::Error::win32("EvtNext", 87), None),
    ];
    for (e, reason) in cases {
        log.set(Answer::Fail(e.clone()));
        let status = match sample(&mut p, NOW) {
            Err(ProviderError::Unavailable { reason, .. }) => Some(reason),
            Err(ProviderError::Transient(_)) => None,
            other => panic!("{e}: {other:?}"),
        };
        assert_eq!(status, reason, "{e}");
    }
    assert_eq!(stored(&dir, &store).0, []);
    log.set(Answer::Log);
    sample(&mut p, NOW).expect("the service is back");
    assert_eq!(stored(&dir, &store).0.len(), 1);
    store.shutdown().expect("shutdown");
}

/// A store that does not take the batch (its queue full: a stalled writer) makes the poll Transient without waiting,
/// and the batch is sent first at the next poll, before any read; until the source is attached it does nothing.
#[test]
fn a_batch_the_store_refused_is_sent_again_first() {
    let log = FakeLog::new(vec![restart(1, NOW - HOUR)]);
    let link = Link::default();
    let mut p = SystemLogProvider::with_os(Box::new(log.clone()), link.clone())
        .with_store_wait(Duration::from_millis(50));
    assert!(matches!(
        sample(&mut p, NOW),
        Err(ProviderError::Transient(_))
    ));
    assert_eq!(
        log.calls(),
        Vec::<String>::new(),
        "nothing read before the store"
    );
    let (stalled, queue) = writer_thread::unread(1);
    stalled
        .try_event(perfy_store::event::Event::Suspend {
            ts: Timestamp::from_micros(NOW),
        })
        .expect("the queue is filled");
    link.attach(stalled, ReaderState::default());
    assert!(matches!(
        sample(&mut p, NOW),
        Err(ProviderError::Transient(_))
    ));
    log.calls();
    drop(queue);
    let (dir, store) = store("eventlog-refused");
    link.attach(store.sender(), ReaderState::default());
    // The short wait only serves the full queue above. The batch that must reach a real writer thread waits as the
    // service does, so that a loaded PC delaying that thread past 50 ms does not fail the test (BC-87).
    p = p.with_store_wait(STORE_WAIT);
    sample(&mut p, NOW + 300 * S).expect("sent again, then read");
    let (rows, _) = stored(&dir, &store);
    assert_eq!(rows, [(-HOUR, 4, 1)]);
    store.shutdown().expect("shutdown");
}

/// The collector runtime with this source and a 1 s source, both writing to a test store: the source's read hangs,
/// the lane watchdog gives it up after 60 s with `Unavailable{Hung}`, and the other source's samples reach the store
/// every second meanwhile.
#[test]
fn a_hung_read_is_given_up_and_the_other_source_keeps_writing() {
    let dir = TestDir::new("eventlog-hang");
    let path = dir.join("perfy.db");
    let conn = db::open(&path, Access::ReadWrite).expect("open");
    let mut writer = Writer::resume(conn, StagePolicy::default()).expect("writer");
    crate::analytics::tests::no_flush(&writer);
    let start = NOW - 600_000;
    let clock = Arc::new(ManualClock::new(Timestamp::from_micros(start)));
    let ticker = Arc::new(ManualTicker::new(Arc::clone(&clock)));
    let log = FakeLog::new(vec![restart(1, NOW - HOUR)]);
    let (entered, started) = mpsc::channel();
    let (release, blocked) = mpsc::channel::<()>();
    log.set(Answer::Hang(entered, Arc::new(Mutex::new(blocked))));
    let link = Link::default();
    let (ticking, _control) = FaultProvider::new("fticker", Cadence::FAST_1S, 1, Fault::None);
    let providers: Vec<Box<dyn Provider>> = vec![
        Box::new(ticking),
        Box::new(SystemLogProvider::with_os(
            Box::new(log.clone()),
            link.clone(),
        )),
    ];
    let registration =
        crate::runtime::register(&mut writer, providers, Timestamp::from_micros(start))
            .expect("register");
    let store = writer_thread::spawn(
        writer,
        ThreadConfig {
            maintenance_every: None,
            ..ThreadConfig::new(Arc::clone(&clock) as Arc<dyn Clock>)
        },
    )
    .expect("writer thread");
    link.attach(store.sender(), ReaderState::default());
    struct ToStore(FrameSender);
    impl perfy_collect::runtime::FrameSink for ToStore {
        fn frame(
            &mut self,
            frame: perfy_model::frame::GroupFrame,
        ) -> Result<(), perfy_collect::register::SinkError> {
            self.0
                .send(frame)
                .map_err(perfy_collect::register::SinkError)
        }
    }
    let rt = perfy_collect::runtime::start(
        registration,
        Arc::clone(&clock) as Arc<dyn Clock>,
        Arc::clone(&ticker) as Arc<dyn Ticker>,
        ToStore(store.sender()),
        perfy_collect::runtime::RuntimeConfig::default(),
    )
    .expect("runtime");
    let wait = Duration::from_secs(30);
    assert!(ticker.wait_for_idle(2, wait), "lanes idle");
    ticker.advance_micros(600_000);
    started
        .recv_timeout(wait)
        .expect("the read started at the first tick");
    for _ in 0..62 {
        assert!(ticker.wait_for_idle(1, wait), "the fast lane is idle");
        ticker.advance_micros(S);
    }
    let start_wait = std::time::Instant::now();
    let status = loop {
        let s = rt
            .statuses()
            .into_iter()
            .find(|s| s.source == SOURCE)
            .map(|s| s.status);
        if matches!(s, Some(SourceStatus::Unavailable { .. })) || start_wait.elapsed() > wait {
            break s;
        }
        std::thread::sleep(Duration::from_millis(5));
    };
    drop(release);
    rt.stop().expect("stop");
    store.flush().expect("flush");
    let view = perfy_store::view::StoreView::open(&path).expect("view");
    let series = view
        .series()
        .expect("series")
        .into_iter()
        .find(|e| e.metric == "fault.m0")
        .expect("the 1 s series");
    let read = view
        .read_series(
            series.id,
            Timestamp::from_micros(NOW),
            Timestamp::from_micros(NOW + 62 * S),
        )
        .expect("read");
    let written = read.points.iter().filter(|p| p.usable().is_some()).count();
    store.shutdown().expect("shutdown");
    assert_eq!(
        status,
        Some(SourceStatus::Unavailable {
            reason: ReasonCode::Hung,
            detail: "sample() did not return within 60000 ms".into()
        })
    );
    assert!(written >= 60, "{written} samples of the 1 s source");
}

/// From the source to the Advice: before any read, D15 lacks the System log and the Inputs paragraph says it was not
/// read; once the source stored a stop error and an unexpected restart, the evaluation of the store gives D15 their
/// counts and Microsoft's steps, and the Inputs paragraph the span read (from the log's oldest record, 2 days back).
#[test]
fn the_stored_events_reach_the_advice() {
    use perfy_analyze::advice::{Check, RuleId, State};
    let (dir, store) = store("eventlog-advice");
    let evaluate = |at: i64| {
        store.flush().expect("flush");
        let view = perfy_store::view::StoreView::open(&dir.join("perfy.db")).expect("view");
        crate::advice_cmd::evaluate(&view, Timestamp::from_micros(at)).expect("advice")
    };
    let before = evaluate(NOW);
    let d15 = before
        .day0
        .item(RuleId::D15, Check::DayZero)
        .expect("D15")
        .clone();
    assert_eq!(d15.state, State::InsufficientEvidence);
    assert!(
        before
            .inputs
            .contains("System log: not read in the last 30 days"),
        "{}",
        before.inputs
    );
    let log = FakeLog::new(vec![
        restart(1, NOW - 2 * 24 * HOUR),
        stop_error(2, NOW - 2 * 24 * HOUR + 90 * S),
        other(3, NOW - HOUR),
    ]);
    let mut p = source(&log, &store, ReaderState::default());
    sample(&mut p, NOW).expect("poll");
    let after = evaluate(NOW + 300 * S);
    let d15 = after
        .day0
        .item(RuleId::D15, Check::DayZero)
        .expect("D15")
        .clone();
    assert_eq!(d15.state, State::Advised);
    assert!(
        d15.summary.starts_with(
            "The System log records 1 stop error (on 2026-10-30) and 1 unexpected restart (on 2026-10-30) from \
             2026-10-30 to 2026-11-01"
        ),
        "{}",
        d15.summary
    );
    assert!(
        after
            .inputs
            .contains("System log from 2026-10-30T00:00:00Z to 2026-11-01T00:00:00Z: 2 event(s)"),
        "{}",
        after.inputs
    );
    store.shutdown().expect("shutdown");
}
