// Test fixtures use small constants, far from overflow, and index lists whose length they assert.
#![allow(clippy::arithmetic_side_effects, clippy::indexing_slicing)]

use super::*;
use crate::advice::words;
use perfy_model::inventory::{Item as InvItem, Snapshot};

/// 2026-10-04T12:00:00Z.
const NOW: i64 = 1_791_115_200;
const DAY: i64 = 86_400;

fn ts(days_ago: i64) -> Timestamp {
    Timestamp::from_secs(NOW - days_ago * DAY)
}

/// A SATA disk on D: and an NVMe drive on C:, as the inventory lists them.
fn inventory() -> Snapshot {
    let items = [
        ("disk.count", "2"),
        ("disk.0.model", "Fixture NVMe 2TB"),
        ("disk.0.class", "nvme"),
        ("disk.0.volumes", "C:"),
        ("disk.1.model", "Fixture HDD 6TB"),
        ("disk.1.class", "hdd"),
        ("disk.1.volumes", "D:"),
    ]
    .iter()
    .map(|(k, v)| InvItem::new(k, v).expect("valid item"))
    .collect();
    Snapshot::new(ts(0), items).expect("snapshot")
}

/// A count read from 7 days ago to now, with `rises` rises in the window, the last 1 day ago.
fn span(first: u64, last: u64, rises: u32) -> CounterSpan {
    CounterSpan {
        first,
        first_at: ts(7),
        last,
        last_at: ts(0),
        rises,
        last_rise_at: (rises > 0).then(|| ts(1)),
    }
}

/// A count read over `seconds` before now, with `rises` rises in the window.
fn span_over(first: u64, last: u64, rises: u32, seconds: i64) -> CounterSpan {
    CounterSpan {
        first_at: Timestamp::from_secs(NOW - seconds),
        ..span(first, last, rises)
    }
}

fn reading(value: f64) -> HealthReading {
    HealthReading { at: ts(0), value }
}

fn sata(reallocated: CounterSpan) -> DriveHealth {
    DriveHealth {
        reallocated: Some(reallocated),
        pending: Some(span(0, 0, 0)),
        uncorrectable: Some(span(0, 0, 0)),
        ..DriveHealth::new("Fixture HDD 6TB", DiskProtocol::Ata)
    }
}

fn nvme(warning: f64, spare: f64, wear: f64) -> DriveHealth {
    DriveHealth {
        media_errors: Some(span(0, 0, 0)),
        critical_warning: Some(reading(warning)),
        spare: Some(reading(spare)),
        wear: Some(reading(wear)),
        ..DriveHealth::new("Fixture NVMe 2TB", DiskProtocol::Nvme)
    }
}

fn eval(drives: Vec<DriveHealth>) -> Item {
    let inv = inventory();
    d16(
        Inv(Some(&inv)),
        &Telemetry {
            drive_health: drives,
            ..Telemetry::default()
        },
    )
}

/// Every text the user reads passes the wording check (advisor.md §12.7).
fn plain(item: &Item) {
    for t in item.user_texts() {
        assert_eq!(words::problems(t), Vec::<String>::new(), "{t}");
    }
}

#[test]
fn without_readings_the_check_names_what_is_missing() {
    let item = eval(Vec::new());
    assert_eq!(item.state, State::InsufficientEvidence);
    assert!(item.confidence.is_none() && !item.concludes());
    assert!(
        item.missing[0].starts_with("telemetry disk health"),
        "{:?}",
        item.missing
    );
}

/// G-02: a rise of SMART 5 within 30 days is advised (Warning), with the backup first, then the maker's tool, the drive
/// named with its letter, and Backblaze's figures as the reason.
#[test]
fn a_rising_reallocated_count_is_advised_with_the_backup_first() {
    let item = eval(vec![sata(span(8, 16, 2)), nvme(0.0, 1.0, 0.03)]);
    assert_eq!(
        (item.state, item.severity),
        (State::Advised, Severity::Warning)
    );
    assert_eq!(
        item.summary,
        "On the Fixture HDD 6TB drive (D:), the count of reallocated sectors (sectors the drive replaced with spare \
         ones after errors) rose 2 times in the last 30 days, to 16, the last time on 2026-10-03: Backblaze, which \
         records the health of many thousands of its hard disks, found one of five such error counts, this one among \
         them, above zero on 77 % of its drives that failed and on 4 % of those still working."
    );
    assert_eq!(
        item.actions,
        [
            "Back up the files you need from the Fixture HDD 6TB drive (D:) to another drive now, before anything \
             else.",
            "Then run the diagnostic tool of the drive's maker (from the maker's support site) on the Fixture HDD 6TB \
             drive (D:), and follow what it finds: the maker decides whether the drive needs replacing."
        ]
    );
    assert_eq!(item.confidence, Some(ConfidenceClass::High));
    plain(&item);
}

/// The NVMe critical warning bits that concern health are named, with the spare left; a temperature bit alone is no
/// advice (a note points to the thermal item), and a bit Perfy does not know is not judged.
#[test]
fn nvme_critical_warnings_are_advised_and_a_temperature_alone_is_a_note() {
    let item = eval(vec![nvme(f64::from(SPARE_LOW | READ_ONLY), 0.05, 0.4)]);
    assert_eq!(
        (item.state, item.severity),
        (State::Advised, Severity::Warning)
    );
    assert!(
        item.summary.starts_with(
            "The Fixture NVMe 2TB drive (C:) reported at its latest reading, on 2026-10-04 12:00 UTC, that its spare \
             capacity, which replaces worn-out blocks, has fallen below the threshold its maker set (5.0 % spare \
             left) and it has made its storage read-only:"
        ),
        "{}",
        item.summary
    );
    plain(&item);
    let hot = eval(vec![nvme(f64::from(TEMPERATURE), 1.0, 0.4)]);
    assert_eq!(hot.state, State::Ok);
    assert!(
        hot.notes
            .iter()
            .any(|n| n.contains("temperature outside its limits")
                && n.contains("NVMe thermal throttling")),
        "{:?}",
        hot.notes
    );
    let unknown = eval(vec![nvme(32.0, 1.0, 0.4)]);
    assert_eq!(unknown.state, State::Ok);
    assert!(
        unknown
            .notes
            .iter()
            .any(|n| n.ends_with("a warning bit that Perfy does not know, so it is not judged.")),
        "{:?}",
        unknown.notes
    );
}

/// NVMe media errors that rose are data the drive could not recover (Warning); a percentage used at 100 % or more is
/// advised as information, since the specification says it need not mean a failure.
#[test]
fn media_errors_warn_and_a_used_up_endurance_is_information_advice() {
    let mut errors = nvme(0.0, 1.0, 0.4);
    errors.media_errors = Some(span(0, 3, 1));
    let item = eval(vec![errors]);
    assert_eq!(
        (item.state, item.severity),
        (State::Advised, Severity::Warning)
    );
    assert!(
        item.summary.contains(
            "rose 1 time in the last 30 days, to 3, the last time on 2026-10-03: each one is data"
        ),
        "{}",
        item.summary
    );
    let worn = eval(vec![nvme(0.0, 1.0, 1.03)]);
    assert_eq!(
        (worn.state, worn.severity),
        (State::Advised, Severity::Info)
    );
    assert!(
        worn.summary
            .starts_with("The Fixture NVMe 2TB drive (C:) has used 103 % of its rated endurance"),
        "{}",
        worn.summary
    );
    assert_eq!(worn.actions.len(), 2);
    plain(&item);
    plain(&worn);
}

/// A count above zero that did not rise in the window is watched (D6's form): unchanged since the oldest reading, or
/// not risen in the last 30 days; a pending count back to 0 is a note.
#[test]
fn old_errors_are_watched_and_a_count_back_to_zero_is_a_note() {
    let item = eval(vec![sata(span(8, 8, 0))]);
    assert_eq!(item.state, State::Watching { until: None });
    assert!(
        item.summary.starts_with(
            "On the Fixture HDD 6TB drive (D:), the count of reallocated sectors (sectors the drive replaced with \
             spare ones after errors) is 8, unchanged since the oldest reading Perfy keeps, on 2026-09-27."
        ),
        "{}",
        item.summary
    );
    assert!(item.actions.is_empty());
    // The rise left the window, so the readings go back past it.
    let older = eval(vec![sata(CounterSpan {
        first_at: ts(40),
        ..span(4, 8, 0)
    })]);
    assert!(
        older
            .summary
            .contains("is 8 and has not risen in the last 30 days."),
        "{}",
        older.summary
    );
    // 432: readings that cover less than the window say how long they cover.
    let young = eval(vec![sata(span(4, 8, 0))]);
    assert!(
        young
            .summary
            .contains("is 8 and has not risen in the 7 days of readings."),
        "{}",
        young.summary
    );
    let mut back = sata(span(0, 0, 0));
    back.pending = Some(span(0, 0, 1));
    let item = eval(vec![back]);
    assert_eq!(item.state, State::Ok);
    assert!(
        item.notes
            .iter()
            .any(|n| n.contains("pending sectors") && n.ends_with("and is back to 0.")),
        "{:?}",
        item.notes
    );
    plain(&item);
}

#[test]
fn healthy_drives_pass_and_name_their_wear() {
    let long = |count: CounterSpan| CounterSpan {
        first_at: ts(40),
        ..count
    };
    let mut hdd = sata(span(0, 0, 0));
    hdd.reallocated = Some(long(span(0, 0, 0)));
    hdd.pending = Some(long(span(0, 0, 0)));
    hdd.uncorrectable = Some(long(span(0, 0, 0)));
    let mut ssd = nvme(0.0, 1.0, 0.03);
    ssd.media_errors = Some(long(span(0, 0, 0)));
    let item = eval(vec![hdd, ssd]);
    assert_eq!(item.state, State::Ok);
    assert_eq!(
        item.summary,
        "No error count rose in the last 30 days and no drive reports a warning: the Fixture HDD 6TB drive (D:) and \
         the Fixture NVMe 2TB drive (C:) (3 % of its rated endurance used)."
    );
    plain(&item);
    // 432: readings over a week say "the 7 days of readings", not the 30 days that were not read.
    let item = eval(vec![sata(span(0, 0, 0)), nvme(0.0, 1.0, 0.03)]);
    assert_eq!(item.state, State::Ok);
    assert_eq!(
        item.summary,
        "No error count rose in the 7 days of readings and no drive reports a warning: the Fixture HDD 6TB drive \
         (D:) and the Fixture NVMe 2TB drive (C:) (3 % of its rated endurance used)."
    );
}

/// 432 (BC-3236): error counts read over minutes give no "no error count rose" verdict: the item waits, and says what
/// holds at once (no warning now) and what was read. The former code answered "No error count rose in the last 30
/// days" from these readings.
#[test]
fn error_counts_read_over_minutes_wait_for_more_readings() {
    let item = eval(vec![DriveHealth {
        reallocated: Some(span_over(0, 0, 0, 720)),
        pending: Some(span_over(0, 0, 0, 720)),
        uncorrectable: Some(span_over(0, 0, 0, 720)),
        ..DriveHealth::new("Fixture HDD 6TB", DiskProtocol::Ata)
    }]);
    assert_eq!(item.state, State::InsufficientEvidence, "{}", item.summary);
    assert!(item.confidence.is_none() && !item.concludes());
    assert_eq!(
        item.summary,
        "No drive reports a warning at its latest reading: the Fixture HDD 6TB drive (D:). Its error counts were \
         read over 12 min only, too little to tell whether one rises."
    );
    assert_eq!(
        item.missing,
        ["waiting for data: 12 min of error count readings (at least 24 h)"]
    );
    assert!(!item.summary.contains("30 days"), "{}", item.summary);
    plain(&item);
}

/// 432: the minimum is one day of readings, tested on both sides.
#[test]
fn a_day_of_readings_is_the_least_that_says_no_count_rose() {
    let at = |seconds: i64| {
        eval(vec![DriveHealth {
            reallocated: Some(span_over(0, 0, 0, seconds)),
            ..DriveHealth::new("Fixture HDD 6TB", DiskProtocol::Ata)
        }])
    };
    let short = at(86_399);
    assert_eq!(
        short.state,
        State::InsufficientEvidence,
        "{}",
        short.summary
    );
    let day = at(86_400);
    assert_eq!(day.state, State::Ok, "{}", day.summary);
    assert!(
        day.summary.starts_with(
            "No error count rose in the 24 h of readings and no drive reports a warning"
        ),
        "{}",
        day.summary
    );
}

/// 432: what is known at once is kept while the counts wait: a warning, or a drive worn out, is advised from the
/// first reading; the shortest span over every drive decides the rest.
#[test]
fn a_warning_is_advised_at_once_and_the_shortest_span_decides_the_rest() {
    let mut worn = nvme(f64::from(RELIABILITY), 0.5, 0.3);
    worn.media_errors = Some(span_over(0, 0, 0, 60));
    let item = eval(vec![worn]);
    assert_eq!(item.state, State::Advised, "{}", item.summary);
    // A long span on one drive does not cover a short one on another.
    let mixed = eval(vec![
        DriveHealth {
            reallocated: Some(span_over(0, 0, 0, 40 * 86_400)),
            ..DriveHealth::new("Fixture HDD 6TB", DiskProtocol::Ata)
        },
        DriveHealth {
            media_errors: Some(span_over(0, 0, 0, 600)),
            ..DriveHealth::new("Fixture NVMe 2TB", DiskProtocol::Nvme)
        },
    ]);
    assert_eq!(
        mixed.state,
        State::InsufficientEvidence,
        "{}",
        mixed.summary
    );
    assert!(
        mixed.summary.contains("read over 10 min only"),
        "{}",
        mixed.summary
    );
}

/// 432: a drive with no error count (only the warning and the endurance) claims no rise: the verdict is the warning
/// state alone.
#[test]
fn a_drive_without_error_counts_claims_no_rise() {
    let item = eval(vec![DriveHealth {
        critical_warning: Some(reading(0.0)),
        wear: Some(reading(0.03)),
        ..DriveHealth::new("Fixture NVMe 2TB", DiskProtocol::Nvme)
    }]);
    assert_eq!(item.state, State::Ok, "{}", item.summary);
    assert_eq!(
        item.summary,
        "No drive reports a warning at its latest reading: the Fixture NVMe 2TB drive (C:) (3 % of its rated \
         endurance used)."
    );
}

/// AGENTS.md §15: readings no drive reports (NaN, infinities, negative, huge, fractional bits) never fire, never
/// panic and never show a number that is not one; a drive whose every reading is unusable counts as not read.
#[test]
fn absurd_readings_never_fire_nor_panic() {
    for v in [
        f64::NAN,
        f64::INFINITY,
        f64::NEG_INFINITY,
        -1.0,
        1e300,
        2.5,
        256.0,
    ] {
        let mut d = DriveHealth::new("Fixture NVMe 2TB", DiskProtocol::Nvme);
        d.critical_warning = Some(reading(v));
        d.spare = Some(reading(v));
        d.wear = Some(reading(if v == 2.5 { 2.6 } else { v }));
        let item = eval(vec![d]);
        assert!(!item.state.fires(), "{v}: {}", item.summary);
        assert_eq!(item.state, State::InsufficientEvidence, "{v}");
        for t in item.user_texts() {
            assert!(!t.contains("NaN") && !t.contains("inf"), "{t}");
        }
    }
    let mut huge = sata(span(u64::MAX, u64::MAX, u32::MAX));
    huge.pending = Some(span(1 << 60, 1 << 61, 3));
    huge.uncorrectable = None;
    let item = eval(vec![huge]);
    assert_eq!(item.state, State::InsufficientEvidence, "{}", item.summary);
}

/// The text does not depend on the order of the drives.
#[test]
fn the_order_of_the_drives_does_not_change_the_text() {
    let a = vec![sata(span(8, 16, 2)), nvme(f64::from(RELIABILITY), 0.5, 1.2)];
    let mut b = a.clone();
    b.reverse();
    assert_eq!(eval(a), eval(b));
}

/// Follow the advice: once the counts stop rising for 30 days (a replaced cable does not matter here; the backup and
/// the maker's verdict do), the rise leaves the window and the item is watched, not advised.
#[test]
fn the_advice_ends_when_the_count_stops_rising_for_30_days() {
    let before = eval(vec![sata(span(8, 16, 2))]);
    assert_eq!(before.state, State::Advised);
    let after = eval(vec![sata(span(8, 16, 0))]);
    assert_eq!(after.state, State::Watching { until: None });
}

/// Item 530 (BC-977): an entry of `Telemetry::not_read` for `metric` of the drive `model`, of 4 h.
fn not_read(metric: &str, model: &str) -> NotRead {
    NotRead {
        metric: metric.to_owned(),
        entity: model.to_owned(),
        seconds: 4 * 3600,
        cause: format!(
            "{metric}: the block of 2026-10-03T04:00:00Z does not decode (bad checksum)"
        ),
        oldest: false,
    }
}

/// [`eval`] with `entries` not read.
fn eval_not_read(drives: Vec<DriveHealth>, entries: Vec<NotRead>) -> Item {
    let inv = inventory();
    d16(
        Inv(Some(&inv)),
        &Telemetry {
            drive_health: drives,
            not_read: entries,
            ..Telemetry::default()
        },
    )
}

/// Item 530 (BC-977): a drive with readings that could not be read (its newest warning here) is never among the drives
/// that report nothing: with no other finding the item concludes nothing and says what holds for the others. Before,
/// the same drives gave "No error count rose ... and no drive reports a warning".
#[test]
fn a_drive_with_readings_not_read_is_never_one_that_reports_nothing() {
    let drives = || vec![sata(span(0, 0, 0)), nvme(0.0, 1.0, 0.03)];
    assert_eq!(eval(drives()).state, State::Ok);
    let item = eval_not_read(
        drives(),
        vec![not_read("disk.critical_warning", "Fixture NVMe 2TB")],
    );
    assert_eq!(item.state, State::InsufficientEvidence, "{}", item.summary);
    assert!(item.confidence.is_none() && !item.concludes());
    assert_eq!(
        item.summary,
        "No drive reports a warning at its latest reading: the Fixture HDD 6TB drive (D:). The health readings of the \
         Fixture NVMe 2TB drive (C:) could not all be read, so it is not judged."
    );
    assert!(
        item.missing.iter().any(|m| m.starts_with(
            "telemetry disk.critical_warning of Fixture NVMe 2TB: 4.0 h of readings could not be read"
        )),
        "{:?}",
        item.missing
    );
    plain(&item);
    // The only drive not judged, and one without a reading read at all: named, never "not stored".
    let item = eval_not_read(
        vec![DriveHealth::new("Fixture NVMe 2TB", DiskProtocol::Nvme)],
        vec![not_read("disk.media_errors", "Fixture NVMe 2TB")],
    );
    assert_eq!(item.state, State::InsufficientEvidence, "{}", item.summary);
    assert_eq!(
        item.summary,
        "The health readings of the Fixture NVMe 2TB drive (C:) could not all be read, so it is not judged."
    );
}

/// Item 530 (BC-977, BC-3404): what the readings read show stays: a rise of the other drive is advised, a count with
/// readings not read gives no "has not risen", and the drive not judged is a note.
#[test]
fn a_drive_not_judged_leaves_the_others_findings() {
    let item = eval_not_read(
        vec![sata(span(8, 16, 2)), nvme(0.0, 1.0, 0.03)],
        vec![not_read("disk.wear", "Fixture NVMe 2TB")],
    );
    assert_eq!(item.state, State::Advised, "{}", item.summary);
    assert!(
        item.notes.iter().any(|n| n
            == "The health readings of the Fixture NVMe 2TB drive (C:) could not all be read, so it is not judged."),
        "{:?}",
        item.notes
    );
    plain(&item);
    // A count above zero that did not rise in the readings read: no "has not risen" while some did not read.
    let watched = || vec![sata(span(16, 16, 0))];
    assert_eq!(eval(watched()).state, State::Watching { until: None });
    let item = eval_not_read(
        watched(),
        vec![not_read("disk.reallocated", "Fixture HDD 6TB")],
    );
    assert_eq!(item.state, State::InsufficientEvidence, "{}", item.summary);
    assert!(
        !item.summary.contains("has not risen") && !item.summary.contains("unchanged"),
        "{}",
        item.summary
    );
    // A rise in the readings read is still advised.
    let item = eval_not_read(
        vec![sata(span(8, 16, 2))],
        vec![not_read("disk.reallocated", "Fixture HDD 6TB")],
    );
    assert_eq!(item.state, State::Advised, "{}", item.summary);
}

/// Item 558 (BC-3443): a read of the drives' health that failed whole passes no drive; D16 says that the readings could
/// not be read, never that none is stored (its missing input names the error). Before, the empty list read "No drive
/// health readings of the last 30 days are stored."
#[test]
fn a_read_error_of_the_drive_health_is_no_reading_that_is_not_stored() {
    let stored = eval_not_read(Vec::new(), Vec::new());
    assert_eq!(
        stored.summary,
        "No drive health readings of the last 30 days are stored."
    );
    let item = eval_not_read(
        Vec::new(),
        vec![NotRead::read_error(HEALTH_READ, "", "read: disk I/O error")],
    );
    assert_eq!(item.state, State::InsufficientEvidence, "{}", item.summary);
    assert_eq!(
        item.summary,
        "The drive health readings of the last 30 days could not be read, so the drives are not judged."
    );
    assert_eq!(
        item.missing,
        ["telemetry disk.health: could not be read (read: disk I/O error)"]
    );
    plain(&item);
}

/// Review 557-correctness-1: a count whose oldest kept readings could not be read, with readings read after them before
/// the window ([`NotRead::oldest`]), is judged over its window: it is watched as unchanged since the oldest reading
/// Perfy could read, and the drive is not left out as not judged. Before, every such entry withheld the drive's verdict
/// for as long as the oldest kept day stayed in the store.
#[test]
fn oldest_readings_not_read_leave_the_drive_judged_over_its_window() {
    let oldest = NotRead {
        oldest: true,
        ..not_read("disk.reallocated", "Fixture HDD 6TB")
    };
    let item = eval_not_read(vec![sata(span(8, 8, 0))], vec![oldest]);
    assert_eq!(
        item.state,
        State::Watching { until: None },
        "{}",
        item.summary
    );
    assert!(
        item.summary.starts_with(
            "On the Fixture HDD 6TB drive (D:), the count of reallocated sectors (sectors the drive replaced with \
             spare ones after errors) is 8, unchanged since the oldest reading Perfy could read, on 2026-09-27 (the \
             older readings Perfy keeps could not be read)."
        ),
        "{}",
        item.summary
    );
    assert!(!item.summary.contains("not judged"), "{}", item.summary);
    assert!(
        item.missing
            .iter()
            .any(|m| m.starts_with("telemetry disk.reallocated of Fixture HDD 6TB: 4.0 h")),
        "{:?}",
        item.missing
    );
    plain(&item);
}
