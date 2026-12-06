//! The Super I/O chip IDs of the hardware report (DEC-248 HRS-5): the line `pawnio: Super I/O chip IDs 0x2E=<v>
//! 0x4E=<v>` that the broker writes to the Application log (provider `PerfyBroker`, event ID 4, one insertion string;
//! `<v>` is `0x` and four upper-case hex digits, `none` for no chip, or `-` for a slot not probed).
//!
//! Any user can write to the Application log under a registered source, so the event is read only when it comes from
//! the running broker process: the event log service stamps each event with the ID of the process that wrote it
//! (`Execution/@ProcessID`), which a writer using `ReportEventW` cannot choose, the XPath filter asks for the ID of the
//! `PerfyBroker` service's process (`perfy_win::scm::service_process_id`, a query any user may make) and for events
//! created since that process was created (its creation time comes from the process snapshot, which a user reads
//! without opening the process), and the reader checks the event's time again. Windows reuses process IDs and the
//! log keeps the events of ended processes, so the ID alone could pass a forged event of an earlier process that had
//! the same ID (R431-F01). The events carry no user SID (the broker passes none), so a filter on a SID cannot tell the
//! broker's events from another writer's. Residual (threat-model.md, AR8): a writer that calls the event log
//! service's RPC directly may choose the time of its event, and so pass the time check; the line is a hint for
//! maintainers and no action depends on it. The text is parsed strictly ([`parse`]) and
//! the report prints the parsed words only, never the event's own text and never its time (the broker's start or a
//! wake of the computer, R431-F06).
//!
//! The log may be absent, refused, slow or hold hostile text: each case reads as a sentence and changes nothing else
//! in the report. The read is bounded ([`read_within`]): a stalled log read does not hold the window's local checks.

use perfy_model::time::Timestamp;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

/// The provider of the broker's events (its event source).
pub const PROVIDER: &str = "PerfyBroker";
/// The broker's Windows service.
pub const SERVICE: &str = "PerfyBroker";
/// The event ID of the chip IDs line (`notice::id::CHIP_IDS` of the broker).
pub const EVENT_ID: u16 = 4;
/// What the line starts with.
const PREFIX: &str = "pawnio: Super I/O chip IDs 0x2E=";
/// The log read's budget.
pub const BUDGET: Duration = Duration::from_secs(2);
/// FILETIME ticks (100 ns) from 1601-01-01 to 1970-01-01.
const FILETIME_UNIX: u64 = 116_444_736_000_000_000;

/// What the broker read at one configuration slot.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Slot {
    /// The chip ID word.
    Id(u16),
    /// Nothing answered (the register read 0xFFFF or 0x0000).
    None,
    /// The slot was not probed.
    NotProbed,
}

impl Slot {
    /// The words of the report.
    fn text(self) -> String {
        match self {
            Slot::Id(id) => format!("0x{id:04X}"),
            Slot::None => "no chip answered".to_owned(),
            Slot::NotProbed => "not probed".to_owned(),
        }
    }
}

/// The IDs of the two configuration slots.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ChipIds {
    pub at_2e: Slot,
    pub at_4e: Slot,
}

fn slot(word: &str) -> Option<Slot> {
    match word {
        "none" => Some(Slot::None),
        "-" => Some(Slot::NotProbed),
        _ => {
            let digits = word.strip_prefix("0x")?;
            let upper = digits
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'A'..=b'F').contains(&b));
            (digits.len() == 4 && upper)
                .then(|| u16::from_str_radix(digits, 16).ok().map(Slot::Id))
                .flatten()
        }
    }
}

/// The IDs of an event text in exactly the broker's form, `None` for anything else (another word, a missing, extra or
/// repeated part, a lower-case or short hex number, trailing text).
pub fn parse(text: &str) -> Option<ChipIds> {
    let rest = text.strip_prefix(PREFIX)?;
    let (at_2e, rest) = rest.split_once(" 0x4E=")?;
    Some(ChipIds {
        at_2e: slot(at_2e)?,
        at_4e: slot(rest)?,
    })
}

/// What the report could read of the line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ChipRead {
    /// The newest line of the running broker process. Its time is not kept: it is the time of the broker's start or
    /// of a wake of the computer, which the report does not print (R431-F06).
    Logged { ids: ChipIds },
    /// No line of the running broker: the broker is not running, or has not detected a chip since it started.
    NotLogged,
    /// The log or the service could not be read, or the newest line is not the broker's form: why.
    NotRead(String),
}

/// The running broker process: its ID and its creation time (a FILETIME).
pub type Broker = (u32, u64);

/// The XPath filter of the broker's chip IDs events written by the process `pid` since the process was created at
/// `created` (a FILETIME): the filter bounds the log service's scan to the events of this run, and an event of an
/// earlier process that had the same ID is not in it (R431-F01, R431-F02).
pub fn query(pid: u32, created: u64) -> String {
    let since = filetime(created).map_or_else(
        || "1970-01-01T00:00:00.000Z".to_owned(),
        |t| {
            let micros = t.micros();
            let text = perfy_analyze::advice::date::utc_text(t);
            format!(
                "{}.{:03}Z",
                text.trim_end_matches('Z'),
                micros.div_euclid(1000).rem_euclid(1000)
            )
        },
    );
    format!(
        "*[System[Provider[@Name='{PROVIDER}'] and (EventID={EVENT_ID}) and Execution[@ProcessID={pid}] and TimeCreated[@SystemTime>='{since}']]]"
    )
}

/// The last microsecond of the year 9999 since 1970: later times are not a log's.
const LAST_MICROS: i64 = 253_402_300_799_000_000;

/// The time of a FILETIME, `None` before 1970 or after the year 9999.
fn filetime(ticks: u64) -> Option<Timestamp> {
    let since = ticks.checked_sub(FILETIME_UNIX)?;
    let micros = i64::try_from(since / 10).ok()?;
    (micros <= LAST_MICROS).then(|| Timestamp::from_micros(micros))
}

/// The line of the running broker `broker` (`Ok(None)`: not running), read by `newest` for the query text of
/// [`query`]: the newest matching event as its FILETIME and text, or none. An event from before the broker process
/// was created is not the running broker's, whatever its process ID says: Windows reuses process IDs and the log keeps
/// the events of ended processes. Separate from the operating system so that the cases can be tried.
pub fn read_with(
    broker: Result<Option<Broker>, String>,
    newest: impl FnOnce(&str) -> Result<Option<(u64, String)>, String>,
) -> ChipRead {
    let (pid, created) = match broker {
        Err(why) => {
            return ChipRead::NotRead(format!(
                "the hardware sensors service was not queried: {why}"
            ));
        }
        Ok(None) => return ChipRead::NotLogged,
        Ok(Some(broker)) => broker,
    };
    match newest(&query(pid, created)) {
        Err(why) => ChipRead::NotRead(format!("the Application log was not read: {why}")),
        Ok(None) => ChipRead::NotLogged,
        Ok(Some((ticks, _))) if ticks < created => ChipRead::NotLogged,
        Ok(Some((ticks, text))) => match (parse(&text), filetime(ticks)) {
            (Some(ids), Some(_)) => ChipRead::Logged { ids },
            _ => ChipRead::NotRead(
                "the newest event is not in the hardware sensors service's form".to_owned(),
            ),
        },
    }
}

/// [`read_with`] on its own thread, waited for at most `limit`: a read that stalls (the event log service not
/// answering, a huge log) ends as `NotRead` when the limit passes, and the caller (the window's local-check job, the
/// command) goes on. The stalled thread is left to end by itself; while one has not, `guard` is set and a new read is
/// not started (it would stall too), so a repeated check cannot pile up threads.
pub fn read_within<B, N>(
    limit: Duration,
    guard: &'static AtomicBool,
    broker: B,
    newest: N,
) -> ChipRead
where
    B: FnOnce() -> Result<Option<Broker>, String> + Send + 'static,
    N: FnOnce(&str) -> Result<Option<(u64, String)>, String> + Send + 'static,
{
    if guard.swap(true, Ordering::SeqCst) {
        return ChipRead::NotRead(
            "an earlier read of the Application log has not ended".to_owned(),
        );
    }
    let (send, receive) = std::sync::mpsc::channel();
    let spawned = std::thread::Builder::new()
        .name("perfy-chip-ids".to_owned())
        .spawn(move || {
            let read = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                read_with(broker(), newest)
            }));
            guard.store(false, Ordering::SeqCst);
            let _ = send.send(read);
        });
    if let Err(e) = spawned {
        guard.store(false, Ordering::SeqCst);
        return ChipRead::NotRead(format!("no thread for the read: {e}"));
    }
    match receive.recv_timeout(limit) {
        Ok(Ok(read)) => read,
        Ok(Err(_)) => ChipRead::NotRead("the read failed".to_owned()),
        Err(_) => ChipRead::NotRead(format!(
            "the read of the Application log did not end within {} s",
            limit.as_secs().max(1)
        )),
    }
}

/// The one read of this process that may be running ([`read_within`]).
static READING: AtomicBool = AtomicBool::new(false);
/// How long [`read`] waits: the log read's budget and a second for the service query and the process list.
pub const LIMIT: Duration = Duration::from_secs(3);

/// The running broker: the service's process ID and that process's creation time from the process snapshot, which a
/// user may read without opening the process.
fn running_broker() -> Result<Option<Broker>, String> {
    let Some(pid) = perfy_win::scm::service_process_id(SERVICE).map_err(|e| e.to_string())? else {
        return Ok(None);
    };
    let processes = perfy_win::nt::processes().map_err(|e| e.to_string())?;
    let entry = processes
        .iter()
        .find(|p| p.info.pid == u64::from(pid))
        .ok_or_else(|| {
            "the hardware sensors service's process is not in the process list".to_owned()
        })?;
    let created = u64::try_from(entry.info.create_time)
        .map_err(|_| "the hardware sensors service's process has no creation time".to_owned())?;
    Ok(Some((pid, created)))
}

/// Reads the line from this computer: the running broker's process ID and creation time, then the newest event of
/// that process since its creation in the Application log, within [`BUDGET`] and at most [`LIMIT`] in all.
pub fn read() -> ChipRead {
    read_within(LIMIT, &READING, running_broker, |query| {
        perfy_win::systemlog::newest_with_text("Application", query, BUDGET)
            .map(|found| found.map(|f| (f.record.time_created, f.text)))
            .map_err(|e| e.to_string())
    })
}

/// The report's line, after the dash of a list item: the IDs, or why there are none. Only the parsed words are
/// written, with a fixed text around them, so no event text is ever repeated, and no time: the event's time is that of
/// the broker's start or of a wake. The reason of a failure is the system's text: the report escapes the whole line as
/// it does any text.
pub fn line(read: &ChipRead) -> String {
    match read {
        ChipRead::Logged { ids } => format!(
            "Super I/O chip IDs the hardware sensors service read: at 0x2E {}; at 0x4E {} (from the Application log)",
            ids.at_2e.text(),
            ids.at_4e.text()
        ),
        ChipRead::NotLogged => {
            "Super I/O chip IDs the hardware sensors service read: not logged".to_owned()
        }
        ChipRead::NotRead(why) => {
            format!("Super I/O chip IDs the hardware sensors service read: not read ({why})")
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_broker_s_four_cases_parse() {
        assert_eq!(
            parse("pawnio: Super I/O chip IDs 0x2E=0xD592 0x4E=-"),
            Some(ChipIds {
                at_2e: Slot::Id(0xD592),
                at_4e: Slot::NotProbed
            })
        );
        assert_eq!(
            parse("pawnio: Super I/O chip IDs 0x2E=0xD802 0x4E=none"),
            Some(ChipIds {
                at_2e: Slot::Id(0xD802),
                at_4e: Slot::None
            })
        );
        assert_eq!(
            parse("pawnio: Super I/O chip IDs 0x2E=none 0x4E=none"),
            Some(ChipIds {
                at_2e: Slot::None,
                at_4e: Slot::None
            })
        );
        assert_eq!(
            parse("pawnio: Super I/O chip IDs 0x2E=none 0x4E=0xAB0C"),
            Some(ChipIds {
                at_2e: Slot::None,
                at_4e: Slot::Id(0xAB0C)
            })
        );
    }

    #[test]
    fn anything_but_the_exact_form_is_refused() {
        for text in [
            "",
            "pawnio: Super I/O chip IDs",
            "pawnio: Super I/O chip IDs 0x2E=0xD592",
            "pawnio: Super I/O chip IDs 0x2E=0xD592 0x4E=",
            "pawnio: Super I/O chip IDs 0x2E=0xd592 0x4E=-",
            "pawnio: Super I/O chip IDs 0x2E=0xD59 0x4E=-",
            "pawnio: Super I/O chip IDs 0x2E=0xD5922 0x4E=-",
            "pawnio: Super I/O chip IDs 0x2E=D592 0x4E=-",
            "pawnio: Super I/O chip IDs 0x2E=0xD592 0x4E=--",
            "pawnio: Super I/O chip IDs 0x2E=0xD592 0x4E=- ",
            "pawnio: Super I/O chip IDs 0x2E=0xD592 0x4E=-\n",
            "pawnio: Super I/O chip IDs 0x2E=0xD592  0x4E=-",
            "pawnio: Super I/O chip IDs 0x2E=0xD592 0x4E=0xD592 0x4E=-",
            "pawnio: Super I/O chip IDs 0x2E=0x+D59 0x4E=-",
            "pawnio: Super I/O chip IDs 0x2E=0xD59\u{0662} 0x4E=-",
            "pawnio: Super I/O chip IDs 0x2E=None 0x4E=none",
            "PAWNIO: Super I/O chip IDs 0x2E=none 0x4E=none",
            " pawnio: Super I/O chip IDs 0x2E=none 0x4E=none",
            "rmsdk: Running",
        ] {
            assert_eq!(parse(text), None, "{text:?}");
        }
    }

    /// 2026-11-25T08:00:00Z as a FILETIME: the creation time of the running broker in these tests.
    const CREATED: u64 = (1_795_593_600u64 * 10_000_000) + FILETIME_UNIX;

    #[test]
    fn the_filter_names_the_provider_the_event_the_writer_s_process_and_its_creation() {
        assert_eq!(
            query(37544, CREATED),
            "*[System[Provider[@Name='PerfyBroker'] and (EventID=4) and Execution[@ProcessID=37544] \
             and TimeCreated[@SystemTime>='2026-11-25T08:00:00.000Z']]]"
        );
        // Milliseconds are kept; a creation time that is no time of the log is the start of 1970.
        assert!(query(1, CREATED + 1_234_567).contains(">='2026-11-25T08:00:00.123Z'"));
        assert!(query(1, 0).contains(">='1970-01-01T00:00:00.000Z'"));
    }

    const GOOD: &str = "pawnio: Super I/O chip IDs 0x2E=0xD802 0x4E=none";
    const IDS: ChipIds = ChipIds {
        at_2e: Slot::Id(0xD802),
        at_4e: Slot::None,
    };

    #[test]
    fn a_line_of_the_running_broker_is_read_and_printed_without_a_time() {
        let asked = std::cell::RefCell::new(String::new());
        let got = read_with(Ok(Some((100, CREATED))), |q| {
            *asked.borrow_mut() = q.to_owned();
            Ok(Some((CREATED + 50_000_000, GOOD.to_owned())))
        });
        assert_eq!(got, ChipRead::Logged { ids: IDS });
        assert!(asked.borrow().contains("ProcessID=100"));
        // R431-F06: the event's time is the broker's start or a wake of the computer: no time, no date.
        let line = line(&got);
        assert_eq!(
            line,
            "Super I/O chip IDs the hardware sensors service read: at 0x2E 0xD802; at 0x4E no chip answered (from the Application log)"
        );
        assert!(!line.contains("20") && !line.contains("logged"), "{line}");
    }

    /// R431-F01: the log keeps the events of ended processes and Windows reuses process IDs, so an event of an earlier
    /// process that had the running broker's ID is not the running broker's: an event from before the broker process
    /// was created reads "not logged", whatever its text and ID.
    #[test]
    fn an_event_of_an_earlier_process_with_the_same_id_is_not_read() {
        for before in [
            CREATED - 1,
            CREATED - 10_000_000,
            CREATED - 86_400 * 10_000_000,
            FILETIME_UNIX,
        ] {
            let got = read_with(Ok(Some((100, CREATED))), |_| {
                Ok(Some((before, GOOD.to_owned())))
            });
            assert_eq!(got, ChipRead::NotLogged, "{before}");
        }
        // At the creation time itself, or after it, the event is the run's.
        let at = read_with(Ok(Some((100, CREATED))), |_| {
            Ok(Some((CREATED, GOOD.to_owned())))
        });
        assert_eq!(at, ChipRead::Logged { ids: IDS });
    }

    #[test]
    fn no_line_no_service_and_failures_each_read_as_a_sentence() {
        let never = |_: &str| -> Result<Option<(u64, String)>, String> {
            Err("must not be asked".to_owned())
        };
        assert_eq!(read_with(Ok(None), never), ChipRead::NotLogged);
        assert_eq!(
            read_with(Ok(Some((5, CREATED))), |_| Ok(None)),
            ChipRead::NotLogged
        );
        let not_read = |why: &str| ChipRead::NotRead(why.to_owned());
        assert_eq!(
            read_with(Err("access denied".to_owned()), never),
            not_read("the hardware sensors service was not queried: access denied")
        );
        assert_eq!(
            read_with(Ok(Some((5, CREATED))), |_| Err("timed out".to_owned())),
            not_read("the Application log was not read: timed out")
        );
        assert_eq!(
            line(&ChipRead::NotLogged),
            "Super I/O chip IDs the hardware sensors service read: not logged"
        );
        assert_eq!(
            line(&not_read("the Application log was not read: timed out")),
            "Super I/O chip IDs the hardware sensors service read: not read (the Application log was not read: timed out)"
        );
    }

    /// A hostile text, an event before 1970 or a text that only looks like the form reads as "not in the broker's
    /// form"; the hostile text is never printed.
    #[test]
    fn a_hostile_or_malformed_event_is_not_printed() {
        let hostile = [
            "pawnio: Super I/O chip IDs 0x2E=0xD802 0x4E=none [x](http://evil.example) jdoe@example.org",
            "\u{1b}[2J pawnio: Super I/O chip IDs 0x2E=none 0x4E=none",
            "<script>alert(1)</script>",
            "C:\\Users\\Jdoe\\secret",
        ];
        let ticks = CREATED + 10_000_000;
        for text in hostile {
            let got = read_with(Ok(Some((1, CREATED))), |_| {
                Ok(Some((ticks, text.to_owned())))
            });
            let ChipRead::NotRead(why) = &got else {
                panic!("{got:?}");
            };
            assert_eq!(
                why,
                "the newest event is not in the hardware sensors service's form"
            );
            let shown = line(&got);
            for part in ["evil", "jdoe", "Jdoe", "script", "secret", "\u{1b}"] {
                assert!(!shown.contains(part), "{part}: {shown}");
            }
        }
        // A time not representable as a time of the log: not read, whatever the text.
        let after_9999 = FILETIME_UNIX + LAST_MICROS as u64 * 10 + 10;
        for ticks in [u64::MAX, after_9999] {
            let got = read_with(Ok(Some((1, CREATED))), |_| {
                Ok(Some((ticks, GOOD.to_owned())))
            });
            assert!(matches!(got, ChipRead::NotRead(_)), "{ticks}: {got:?}");
        }
        let last = FILETIME_UNIX + LAST_MICROS as u64 * 10;
        let got = read_with(Ok(Some((1, CREATED))), |_| {
            Ok(Some((last, GOOD.to_owned())))
        });
        assert_eq!(got, ChipRead::Logged { ids: IDS });
    }

    static SLOW: AtomicBool = AtomicBool::new(false);
    static FAST: AtomicBool = AtomicBool::new(false);
    static BROKEN: AtomicBool = AtomicBool::new(false);

    /// R431-F02: a read that stalls (a huge log, an event log service that does not answer) ends as `NotRead` when
    /// the limit passes, so the window's local-check job and the command go on; a second read is not started while
    /// the stalled one runs (it would stall too), and a read that panics reads as a failure, not a crash. The seam is
    /// the closure that stands for the log read.
    #[test]
    fn a_stalled_log_read_ends_at_the_limit_and_does_not_pile_up() {
        let started = std::time::Instant::now();
        let got = read_within(
            Duration::from_millis(200),
            &SLOW,
            || Ok(Some((1, CREATED))),
            |_| {
                std::thread::sleep(Duration::from_secs(3));
                Ok(None)
            },
        );
        assert!(
            started.elapsed() < Duration::from_secs(2),
            "{:?}",
            started.elapsed()
        );
        let ChipRead::NotRead(why) = &got else {
            panic!("{got:?}");
        };
        assert!(why.contains("did not end"), "{why}");
        // While the stalled read runs, another is not started.
        let again = read_within(Duration::from_millis(200), &SLOW, || Ok(None), |_| Ok(None));
        assert_eq!(
            again,
            ChipRead::NotRead("an earlier read of the Application log has not ended".to_owned())
        );
        // A slow service query is bounded the same way.
        let slow_service = read_within(
            Duration::from_millis(200),
            &FAST,
            || {
                std::thread::sleep(Duration::from_secs(2));
                Ok(None)
            },
            |_| Ok(None),
        );
        assert!(
            matches!(slow_service, ChipRead::NotRead(_)),
            "{slow_service:?}"
        );
        // A read that panics.
        let broken = read_within(
            Duration::from_secs(5),
            &BROKEN,
            || Ok(Some((1, CREATED))),
            |_| panic!("the log read panicked"),
        );
        assert_eq!(broken, ChipRead::NotRead("the read failed".to_owned()));
        assert!(!BROKEN.load(Ordering::SeqCst), "the guard is released");
    }

    static QUICK: AtomicBool = AtomicBool::new(false);

    #[test]
    fn a_read_that_ends_in_time_gives_its_answer_and_releases_the_guard() {
        let got = read_within(
            Duration::from_secs(5),
            &QUICK,
            || Ok(Some((1, CREATED))),
            |_| Ok(Some((CREATED + 1, GOOD.to_owned()))),
        );
        assert_eq!(got, ChipRead::Logged { ids: IDS });
        assert!(!QUICK.load(Ordering::SeqCst));
    }

    /// This computer: the broker service may or may not be installed and running; the read gives one of the three
    /// states and never panics or waits longer than its limit.
    #[test]
    fn os_reading_this_computer_gives_a_state() {
        let started = std::time::Instant::now();
        let got = read();
        assert!(
            started.elapsed() < LIMIT + Duration::from_secs(1),
            "{:?}",
            started.elapsed()
        );
        assert!(!line(&got).is_empty());
    }
}
