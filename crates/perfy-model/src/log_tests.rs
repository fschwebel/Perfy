#![allow(
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    clippy::unwrap_used
)]

use super::*;
use crate::time::ManualClock;
use perfy_testkit::{TestDir, check};

/// 2026-10-04T12:00:00Z.
const T0: i64 = 1_791_115_200;

fn clock() -> Arc<ManualClock> {
    Arc::new(ManualClock::new(Timestamp::from_secs(T0)))
}

fn logger(clock: &Arc<ManualClock>, level: Level, limit: RateLimit) -> (Logger, Memory) {
    let redaction = Redaction::new(Some(Path::new(r"D:\PerfyData\run")), &[]);
    let log = Logger::new(level, Arc::clone(clock) as Arc<dyn Clock>, redaction, limit);
    let memory = Memory::default();
    log.add_target(Box::new(memory.clone()), Level::Debug, false);
    (log, memory)
}

#[test]
fn records_are_one_redacted_sanitized_line_with_quoted_fields() {
    let c = clock();
    c.advance_micros(123_456);
    let (log, memory) = logger(&c, Level::Info, RateLimit::default());
    log.log(
        Level::Warn,
        "store",
        "write failed: D:\\PerfyData\\run\\perfy.db\r\n2026-10-04T00:00:00.000Z ERROR forged",
        &[
            ("image", "evil\u{1b}[2J\u{202e}exe.txt"),
            ("path", r"C:\Users\someone\x y.txt"),
            ("plain", "cpu"),
            ("empty", ""),
            ("bad key!", "a\"b"),
        ],
    );
    assert_eq!(
        memory.lines(),
        [
            "2026-10-04T12:00:00.123Z WARN  store: write failed: <data>\\perfy.db\\u{d}\\u{a}2026-10-04T00:00:00.000Z \
             ERROR forged image=evil\\u{1b}[2J\\u{202e}exe.txt path=\"%USERPROFILE%\\\\x y.txt\" plain=cpu empty=\"\" \
             bad_key_=\"a\\\"b\""
        ]
    );
}

#[test]
fn levels_filter_records_and_follow_a_reload() {
    let c = clock();
    let (log, memory) = logger(&c, Level::Warn, RateLimit::default());
    log.info("host", "not written");
    log.warn("host", "written");
    log.set_level(Level::Debug);
    log.debug("host", "written too");
    let lines = memory.lines();
    assert_eq!(lines.len(), 2, "{lines:?}");
    assert!(lines[0].contains("WARN  host: written"));
    assert!(lines[1].contains("DEBUG host: written too"));
}

#[test]
fn a_target_can_require_a_more_severe_level() {
    let c = clock();
    let (log, _all) = logger(&c, Level::Debug, RateLimit::default());
    let console = Memory::default();
    log.add_target(Box::new(console.clone()), Level::Warn, false);
    log.info("host", "file only");
    log.error("host", "both");
    assert_eq!(console.lines().len(), 1);
    assert!(console.lines()[0].contains("ERROR host: both"));
}

#[test]
fn the_rate_limit_counts_what_it_suppresses_per_key() {
    let c = clock();
    let limit = RateLimit {
        burst: 3,
        window_us: 10_000_000,
    };
    let (log, memory) = logger(&c, Level::Info, limit);
    for i in 0..5 {
        log.info("runtime", &format!("hang {i}"));
    }
    log.info("ipc", "another key is not limited");
    assert_eq!(memory.lines().len(), 4);
    c.advance_micros(10_000_000);
    log.info("runtime", "after the window");
    let last = memory.lines().pop().unwrap();
    assert!(
        last.ends_with("runtime: after the window suppressed=2"),
        "{last}"
    );
    log.info("runtime", "nothing suppressed since");
    assert!(
        memory
            .lines()
            .pop()
            .unwrap()
            .ends_with("nothing suppressed since")
    );
}

#[test]
fn keys_beyond_the_tracked_count_share_one_bucket() {
    let c = clock();
    let limit = RateLimit {
        burst: 2,
        window_us: 60_000_000,
    };
    let (log, memory) = logger(&c, Level::Info, limit);
    for k in 0..MAX_KEYS {
        log.info(&format!("k{k}"), "x");
    }
    for k in 0..10 {
        log.info(&format!("new{k}"), "y");
    }
    let y = memory.lines().iter().filter(|l| l.ends_with(": y")).count();
    assert_eq!(y, 2, "new keys share the overflow bucket");
}

#[test]
fn a_target_added_later_starts_with_the_backlog() {
    let c = clock();
    let unlimited = RateLimit {
        burst: u32::MAX,
        window_us: 1,
    };
    let (log, _) = logger(&c, Level::Info, unlimited);
    for i in 0..BACKLOG + 5 {
        log.info("host", &format!("early {i}"));
    }
    let late = Memory::default();
    log.add_target(Box::new(late.clone()), Level::Info, true);
    let lines = late.lines();
    assert_eq!(lines.len(), BACKLOG);
    assert!(lines[0].ends_with("early 5"), "{}", lines[0]);
}

#[derive(Default)]
struct Events(Mutex<Vec<(Level, String, String)>>);

impl EventLog for Events {
    fn report(&self, level: Level, key: &str, message: &str) {
        self.0
            .lock()
            .unwrap()
            .push((level, key.to_owned(), message.to_owned()));
    }
}

#[test]
fn events_reach_the_event_log_sanitized_and_records_stay_in_the_file() {
    let c = clock();
    let (log, memory) = logger(&c, Level::Error, RateLimit::default());
    let events = Arc::new(Events::default());
    log.set_event_log(Arc::clone(&events) as Arc<dyn EventLog>);
    log.event(Level::Info, "host", "started on D:\\PerfyData\\run\n", &[]);
    log.event(Level::Error, "config", "rejected", &[]);
    log.error("store", "not an event");
    let got = events.0.lock().unwrap().clone();
    assert_eq!(
        got,
        [
            (
                Level::Info,
                "host".to_owned(),
                "started on <data>\\u{a}".to_owned()
            ),
            (Level::Error, "config".to_owned(), "rejected".to_owned()),
        ]
    );
    // The info event is below the file's level: only the errors are written.
    assert_eq!(memory.lines().len(), 2);
}

#[test]
fn hostile_text_never_breaks_a_record() {
    let c = clock();
    let (log, memory) = logger(
        &c,
        Level::Debug,
        RateLimit {
            burst: u32::MAX,
            window_us: 1,
        },
    );
    let pool = [
        "\n",
        "\r",
        "\u{1b}",
        "\u{202e}",
        "\u{2028}",
        "\u{85}",
        "=",
        "\"",
        "\\",
        " ",
        "a",
        "é",
        "\u{0}",
        "x".repeat(700).leak(),
    ];
    check("log-hostile-text", 20_000, |rng, _| {
        let pick = |rng: &mut perfy_testkit::Rng| -> String {
            (0..rng.below(8))
                .map(|_| pool[rng.below(pool.len() as u64) as usize])
                .collect()
        };
        let message = pick(rng);
        let value = pick(rng);
        log.log(Level::Info, "fuzz", &message, &[("v", &value)]);
        let line = memory.0.lock().unwrap().pop().ok_or("no record")?;
        if line.chars().any(crate::sanitize::needs_escape) {
            return Err(format!("{line:?} keeps a control"));
        }
        if line.len() > 2 * sanitize::MAX_LOG_FIELD + 80 {
            return Err(format!("{} bytes", line.len()));
        }
        Ok(())
    });
}

#[test]
fn try_event_skips_a_busy_logger() {
    let c = clock();
    let (log, memory) = logger(&c, Level::Info, RateLimit::default());
    {
        let _busy = log.inner.lock().unwrap();
        assert!(!log.try_event(Level::Error, "panic", "while busy"));
    }
    assert!(log.try_event(Level::Error, "panic", "when free"));
    assert_eq!(memory.lines().len(), 1);
}

fn files(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .collect();
    names.sort();
    names
}

#[test]
fn files_rotate_on_size_and_day_and_keep_a_bounded_number() {
    let dir = TestDir::new("log-rotation");
    std::fs::write(dir.join("notes.txt"), "not a log").unwrap();
    std::fs::write(dir.join("perfy-collector-2026.log"), "not ours").unwrap();
    let mut f = RotatingFile::new(dir.path(), "perfy-collector", 100, 3);
    let day1 = Timestamp::from_secs(T0);
    let record = "x".repeat(40);
    for _ in 0..5 {
        f.write_record(day1, &record).unwrap();
    }
    // 41 bytes per line, 100 per file: two lines per file, so parts 00, 01 and 02.
    assert_eq!(
        files(dir.path()),
        [
            "notes.txt",
            "perfy-collector-2026.log",
            "perfy-collector-20261004-00.log",
            "perfy-collector-20261004-01.log",
            "perfy-collector-20261004-02.log",
        ]
    );
    let day2 = Timestamp::from_secs(T0 + 86_400);
    f.write_record(day2, "next day").unwrap();
    assert_eq!(
        files(dir.path()),
        [
            "notes.txt",
            "perfy-collector-2026.log",
            "perfy-collector-20261004-01.log",
            "perfy-collector-20261004-02.log",
            "perfy-collector-20261005-00.log",
        ],
        "the oldest file goes, other files stay"
    );
    // A new writer (a restart) appends to the day's latest file.
    let mut again = RotatingFile::new(dir.path(), "perfy-collector", 100, 3);
    again.write_record(day2, "after restart").unwrap();
    let text = std::fs::read_to_string(dir.join("perfy-collector-20261005-00.log")).unwrap();
    assert_eq!(text, "next day\nafter restart\n");
}

/// Every file is opened through the opener; an opener that refuses (the service's, on a planted link) makes
/// the record fail without writing anything.
#[test]
fn files_are_opened_through_the_opener() {
    fn refuse(_: &Path) -> std::io::Result<std::fs::File> {
        Err(std::io::ErrorKind::PermissionDenied.into())
    }
    let dir = TestDir::new("log-opener");
    let mut f = RotatingFile::new(dir.path(), "p", 100, 3).with_opener(refuse);
    assert!(f.write_record(Timestamp::from_secs(T0), "x").is_err());
    assert!(files(dir.path()).is_empty());
    let mut plain = RotatingFile::new(dir.path(), "p", 100, 3).with_opener(open_append);
    plain.write_record(Timestamp::from_secs(T0), "x").unwrap();
    assert_eq!(files(dir.path()), ["p-20261004-00.log"]);
}

#[test]
fn a_record_larger_than_the_cap_gets_a_file_of_its_own() {
    let dir = TestDir::new("log-oversize");
    let mut f = RotatingFile::new(dir.path(), "p", 10, 5);
    let t = Timestamp::from_secs(T0);
    f.write_record(t, "a").unwrap();
    f.write_record(t, &"b".repeat(50)).unwrap();
    f.write_record(t, "c").unwrap();
    assert_eq!(
        files(dir.path()),
        [
            "p-20261004-00.log",
            "p-20261004-01.log",
            "p-20261004-02.log"
        ]
    );
}

#[test]
fn utc_texts_use_the_civil_calendar() {
    assert_eq!(
        utc_millis(Timestamp::from_micros(T0 * 1_000_000 + 7_999)),
        "2026-10-04T12:00:00.007Z"
    );
    assert_eq!(utc_day(Timestamp::from_secs(951_782_400)), "20000229");
    assert_eq!(
        utc_millis(Timestamp::from_secs(0)),
        "1970-01-01T00:00:00.000Z"
    );
}
