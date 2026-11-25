//! The Super I/O chip IDs of the hardware report (DEC-248 HRS-5): the line `pawnio: Super I/O chip IDs 0x2E=<v>
//! 0x4E=<v>` that the broker writes to the Application log (provider `PerfyBroker`, event ID 4, one insertion string;
//! `<v>` is `0x` and four upper-case hex digits, `none` for no chip, or `-` for a slot not probed).
//!
//! Any user can write to the Application log under a registered source, so the event is read only when the process
//! that wrote it is the running broker service: the event log service stamps each event with the ID of the process
//! that wrote it (`Execution/@ProcessID`), which the writer cannot choose, and the XPath filter asks for the ID of the
//! `PerfyBroker` service's process (`perfy_win::scm::service_process_id`, a query any user may make). The events
//! carry no user SID (the broker passes none), so a filter on a SID cannot tell the broker's events from another
//! writer's, and a writer may put any SID in its own events anyway. An event of an older broker process is not
//! read: the broker writes its line again when it starts. The text is parsed strictly ([`parse`]) and the report
//! prints the parsed words only, never the event's own text.
//!
//! The log may be absent, refused, slow or hold hostile text: each case reads as a sentence and changes nothing else
//! in the report.

use perfy_model::time::Timestamp;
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
    /// The newest line of the running broker, with the time of its event.
    Logged { ids: ChipIds, at: Timestamp },
    /// No line of the running broker: the broker is not running, or has not detected a chip since it started.
    NotLogged,
    /// The log or the service could not be read, or the newest line is not the broker's form: why.
    NotRead(String),
}

/// The XPath filter of the broker's chip IDs events written by the process `pid`.
pub fn query(pid: u32) -> String {
    format!(
        "*[System[Provider[@Name='{PROVIDER}'] and (EventID={EVENT_ID}) and Execution[@ProcessID={pid}]]]"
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

/// The line of the broker service `pid` (`Ok(None)`: not running), read by `newest` for the query text of
/// [`query`]: the newest matching event and its text, or none. Separate from the operating system so that the cases
/// can be tried.
pub fn read_with(
    pid: Result<Option<u32>, String>,
    newest: impl FnOnce(&str) -> Result<Option<(u64, String)>, String>,
) -> ChipRead {
    let pid = match pid {
        Err(why) => return ChipRead::NotRead(format!("the broker service was not queried: {why}")),
        Ok(None) => return ChipRead::NotLogged,
        Ok(Some(pid)) => pid,
    };
    match newest(&query(pid)) {
        Err(why) => ChipRead::NotRead(format!("the Application log was not read: {why}")),
        Ok(None) => ChipRead::NotLogged,
        Ok(Some((ticks, text))) => match (parse(&text), filetime(ticks)) {
            (Some(ids), Some(at)) => ChipRead::Logged { ids, at },
            _ => ChipRead::NotRead("the newest event is not in the broker's form".to_owned()),
        },
    }
}

/// Reads the line from this computer: the broker service's process ID, then the newest event of that process in the
/// Application log, within [`BUDGET`].
pub fn read() -> ChipRead {
    read_with(
        perfy_win::scm::service_process_id(SERVICE).map_err(|e| e.to_string()),
        |query| {
            perfy_win::systemlog::newest_with_text("Application", query, BUDGET)
                .map(|found| found.map(|f| (f.record.time_created, f.text)))
                .map_err(|e| e.to_string())
        },
    )
}

/// The report's line, after the dash of a list item: the IDs and the time of the event (UTC), or why there are none.
/// Only the parsed words are written, with a fixed text around them, so no event text is ever repeated. The reason of
/// a failure is the system's text: the report escapes the whole line as it does any text.
pub fn line(read: &ChipRead) -> String {
    match read {
        ChipRead::Logged { ids, at } => format!(
            "Super I/O chip IDs the broker read: at 0x2E {}; at 0x4E {} (logged {})",
            ids.at_2e.text(),
            ids.at_4e.text(),
            perfy_analyze::advice::date::utc_text(*at)
        ),
        ChipRead::NotLogged => "Super I/O chip IDs the broker read: not logged".to_owned(),
        ChipRead::NotRead(why) => format!("Super I/O chip IDs the broker read: not read ({why})"),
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

    #[test]
    fn the_filter_names_the_provider_the_event_and_the_writer_s_process() {
        assert_eq!(
            query(37544),
            "*[System[Provider[@Name='PerfyBroker'] and (EventID=4) and Execution[@ProcessID=37544]]]"
        );
    }

    const GOOD: &str = "pawnio: Super I/O chip IDs 0x2E=0xD802 0x4E=none";

    #[test]
    fn a_line_of_the_running_broker_is_read_with_its_time() {
        // 2026-11-25T10:00:00Z as a FILETIME.
        let ticks = (1_795_600_800u64 * 10_000_000) + FILETIME_UNIX;
        let asked = std::cell::RefCell::new(String::new());
        let got = read_with(Ok(Some(100)), |q| {
            *asked.borrow_mut() = q.to_owned();
            Ok(Some((ticks, GOOD.to_owned())))
        });
        assert_eq!(
            got,
            ChipRead::Logged {
                ids: ChipIds {
                    at_2e: Slot::Id(0xD802),
                    at_4e: Slot::None
                },
                at: Timestamp::from_secs(1_795_600_800)
            }
        );
        assert!(asked.borrow().contains("ProcessID=100"));
        assert_eq!(
            line(&got),
            "Super I/O chip IDs the broker read: at 0x2E 0xD802; at 0x4E no chip answered (logged 2026-11-25T10:00:00Z)"
        );
    }

    #[test]
    fn no_line_no_service_and_failures_each_read_as_a_sentence() {
        let never = |_: &str| -> Result<Option<(u64, String)>, String> {
            Err("must not be asked".to_owned())
        };
        assert_eq!(read_with(Ok(None), never), ChipRead::NotLogged);
        assert_eq!(read_with(Ok(Some(5)), |_| Ok(None)), ChipRead::NotLogged);
        let not_read = |why: &str| ChipRead::NotRead(why.to_owned());
        assert_eq!(
            read_with(Err("access denied".to_owned()), never),
            not_read("the broker service was not queried: access denied")
        );
        assert_eq!(
            read_with(Ok(Some(5)), |_| Err("timed out".to_owned())),
            not_read("the Application log was not read: timed out")
        );
        assert_eq!(
            line(&ChipRead::NotLogged),
            "Super I/O chip IDs the broker read: not logged"
        );
        assert_eq!(
            line(&not_read("the Application log was not read: timed out")),
            "Super I/O chip IDs the broker read: not read (the Application log was not read: timed out)"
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
        let ticks = FILETIME_UNIX + 10_000_000;
        for text in hostile {
            let got = read_with(Ok(Some(1)), |_| Ok(Some((ticks, text.to_owned()))));
            let ChipRead::NotRead(why) = &got else {
                panic!("{got:?}");
            };
            assert_eq!(why, "the newest event is not in the broker's form");
            let shown = line(&got);
            for part in ["evil", "jdoe", "Jdoe", "script", "secret", "\u{1b}"] {
                assert!(!shown.contains(part), "{part}: {shown}");
            }
        }
        // A time before 1970 or not representable: not read, whatever the text.
        for ticks in [
            0,
            FILETIME_UNIX - 1,
            u64::MAX,
            FILETIME_UNIX + LAST_MICROS as u64 * 10 + 10,
        ] {
            let got = read_with(Ok(Some(1)), |_| Ok(Some((ticks, GOOD.to_owned()))));
            assert!(matches!(got, ChipRead::NotRead(_)), "{ticks}: {got:?}");
        }
        let last = FILETIME_UNIX + LAST_MICROS as u64 * 10;
        let got = read_with(Ok(Some(1)), |_| Ok(Some((last, GOOD.to_owned()))));
        assert!(matches!(got, ChipRead::Logged { .. }), "{got:?}");
        assert!(
            line(&got).ends_with("(logged 9999-12-31T23:59:59Z)"),
            "{}",
            line(&got)
        );
    }

    /// This computer: the broker service may or may not be installed and running; the read gives one of the three
    /// states and never panics or waits longer than its budget.
    #[test]
    fn os_reading_this_computer_gives_a_state() {
        let started = std::time::Instant::now();
        let got = read();
        assert!(started.elapsed() < BUDGET * 4, "{:?}", started.elapsed());
        assert!(!line(&got).is_empty());
    }
}
