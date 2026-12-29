// Fixture times are small constants, far from overflow.
#![allow(clippy::arithmetic_side_effects, clippy::indexing_slicing)]

use super::*;
use crate::advice::inputs::LogDay;
use crate::advice::words;

/// 2026-11-22T12:00:00Z.
const NOW: i64 = 1_795_348_800;
const DAY: i64 = 86_400;

fn at(secs: i64) -> Timestamp {
    Timestamp::from_secs(secs)
}

fn now() -> Timestamp {
    at(NOW)
}

/// The log read over the 30 days before NOW with `events` (days ago, kind).
fn log(events: &[(i64, SystemEvent)]) -> SystemLog {
    let events: Vec<(Timestamp, SystemEvent)> = events
        .iter()
        .map(|(days_ago, k)| (at(NOW - days_ago * DAY), *k))
        .collect();
    SystemLog::of_events(at(NOW - 30 * DAY), now(), &events)
}

fn d15_of(events: &[(i64, SystemEvent)]) -> Item {
    d15(Some(&log(events)), None, now())
}

/// Every text the user reads passes the wording check (advisor.md §12.7).
fn assert_plain(item: &Item) {
    for text in item.user_texts() {
        assert_eq!(words::problems(text), Vec::<String>::new(), "{text}");
    }
}

#[test]
fn without_the_system_log_nothing_is_concluded() {
    let item = d15(None, None, now());
    assert_eq!(item.state, State::InsufficientEvidence);
    assert_eq!(item.confidence, None);
    assert!(
        item.missing
            .iter()
            .any(|m| m.contains("BugCheck 1001") && m.contains("Display 4101")),
        "{:?}",
        item.missing
    );
    assert_plain(&item);
}

/// Review 558-tests-2 (BC-3443): a read of the stored System log that failed whole passes no log; D15 says that the
/// events could not be read, never that the log has not been read yet (its missing input names the error). Before, it
/// said "The System log has not been read yet", while the Inputs paragraph named the read error.
#[test]
fn a_read_error_of_the_system_log_is_no_log_that_was_not_read_yet() {
    let failed = NotRead::read_error(SYSTEM_LOG_READ, "", "System log: disk I/O error");
    let item = d15(None, Some(&failed), now());
    assert_eq!(item.state, State::InsufficientEvidence);
    assert_eq!(
        item.summary,
        "The System log events Perfy stored could not be read, so crashes and restarts are not known."
    );
    assert_eq!(
        item.missing,
        [
            "System log: BugCheck 1001, WHEA-Logger 18, Kernel-Power 41 and Display 4101 events (could not be read: \
             System log: disk I/O error)"
        ]
    );
    assert_plain(&item);
}

#[test]
fn a_quiet_log_is_information_with_the_span_it_covers() {
    let item = d15_of(&[]);
    assert_eq!((item.state, item.severity), (State::Ok, Severity::Info));
    assert_eq!(item.confidence, Some(ConfidenceClass::High));
    assert_eq!(
        item.summary,
        "The System log records no stop error, fatal hardware error, unexpected restart or graphics driver reset \
         from 2026-10-23 to 2026-11-22."
    );
    assert!(item.actions.is_empty() && item.evidence.is_empty());
    assert_plain(&item);
}

/// Unexpected restarts and graphics driver resets alone are information: Perfy cannot tell a power cut from a hang,
/// and gives no step for a driver reset (DEC-247).
#[test]
fn restarts_and_driver_resets_alone_are_information_with_their_counts() {
    let item = d15_of(&[
        (9, SystemEvent::UnexpectedRestart),
        (2, SystemEvent::UnexpectedRestart),
        (5, SystemEvent::GraphicsDriverReset),
    ]);
    assert_eq!((item.state, item.severity), (State::Ok, Severity::Info));
    assert!(item.actions.is_empty());
    assert_eq!(
        item.summary,
        "The System log records 2 unexpected restarts (the last on 2026-11-20) and 1 graphics driver reset (on \
         2026-11-17) from 2026-10-23 to 2026-11-22: Windows stopped or restarted without closing the programs, which \
         loses their unsaved work."
    );
    assert_eq!(item.notes.len(), 2, "{:?}", item.notes);
    assert!(
        item.notes[0].contains("power cut")
            && item.notes[1].contains("Timeout Detection and Recovery")
    );
    let values: Vec<&str> = item.evidence.iter().map(|e| e.value.as_str()).collect();
    assert_eq!(
        values,
        [
            "Kernel-Power 41: 2 from 2026-10-23 to 2026-11-22",
            "Display 4101: 1 from 2026-10-23 to 2026-11-22"
        ]
    );
    let resets = d15_of(&[(5, SystemEvent::GraphicsDriverReset)]);
    assert!(
        resets
            .summary
            .ends_with("Windows reset it, which makes the display freeze or flicker."),
        "{}",
        resets.summary
    );
    assert_plain(&item);
    assert_plain(&resets);
}

/// A stop error gets Microsoft's steps for stop errors: advised, a Warning.
#[test]
fn a_stop_error_is_advised_with_microsofts_steps() {
    let item = d15_of(&[
        (3, SystemEvent::StopError),
        (3, SystemEvent::UnexpectedRestart),
    ]);
    assert_eq!(
        (item.state, item.severity),
        (State::Advised, Severity::Warning)
    );
    assert!(
        item.summary.starts_with(
            "The System log records 1 stop error (on 2026-11-19) and 1 unexpected restart (on 2026-11-19)"
        ),
        "{}",
        item.summary
    );
    assert_eq!(item.actions.len(), 4, "{:?}", item.actions);
    assert!(
        item.actions[0].starts_with("If you added hardware shortly before the first stop error")
    );
    assert!(item.actions[3].contains("restore point"));
    assert_plain(&item);
}

/// A fatal hardware error gets the steps of Microsoft's page on fatal hardware errors first (overclock, cooling,
/// memory test), then the steps for the stop error it causes.
#[test]
fn a_fatal_hardware_error_gets_the_hardware_steps_first() {
    let item = d15_of(&[
        (1, SystemEvent::FatalHardwareError),
        (1, SystemEvent::StopError),
    ]);
    assert_eq!(item.state, State::Advised);
    assert_eq!(item.actions.len(), 7, "{:?}", item.actions);
    assert!(item.actions[0].starts_with("If the processor or the memory is overclocked"));
    assert!(item.actions[2].contains("mdsched"));
    assert!(item.actions[3].starts_with("If you added hardware"));
    let alone = d15_of(&[(1, SystemEvent::FatalHardwareError)]);
    assert_eq!((alone.state, alone.actions.len()), (State::Advised, 3));
    assert_plain(&item);
}

/// Events older than the 30 days, outside the read window, and the other kinds of the log (corrected errors, low
/// virtual memory warnings) are not counted.
#[test]
fn only_d15s_events_of_the_last_30_days_count() {
    let mut l = log(&[
        (40, SystemEvent::StopError),
        (2, SystemEvent::CorrectedHardwareError),
        (2, SystemEvent::CorrectedMemoryError),
        (2, SystemEvent::LowVirtualMemory),
    ]);
    l.from = at(NOW - 45 * DAY);
    let item = d15(Some(&l), None, now());
    assert_eq!(item.state, State::Ok);
    assert!(item.evidence.is_empty(), "{:?}", item.evidence);
    let late = SystemLog {
        from: at(NOW - 2 * DAY),
        ..log(&[(5, SystemEvent::StopError)])
    };
    let item = d15(Some(&late), None, now());
    assert_eq!(
        item.state,
        State::Ok,
        "the stop error is before the read window"
    );
    assert!(
        item.summary.contains("from 2026-11-20 to 2026-11-22"),
        "{}",
        item.summary
    );
}

/// Item 623 (R-B-24): a System log that begins on the day of the reading (a new installation of Windows, a cleared log)
/// is one day, not a range of one date to itself.
#[test]
fn a_log_that_began_today_names_the_day_once() {
    let l = SystemLog {
        from: at(NOW - 60),
        ..log(&[])
    };
    let item = d15(Some(&l), None, now());
    assert!(
        item.summary.ends_with(" reset on 2026-11-22."),
        "{}",
        item.summary
    );
}

/// Review of item 623: with events in it, a log of one day still names the day once; each event's date stood beside
/// it ("1 stop error (on 2026-11-22) on 2026-11-22").
#[test]
fn the_events_of_a_log_that_began_today_name_the_day_once() {
    let l = SystemLog {
        from: at(NOW - 60),
        ..log(&[
            (0, SystemEvent::StopError),
            (0, SystemEvent::UnexpectedRestart),
            (0, SystemEvent::UnexpectedRestart),
        ])
    };
    let item = d15(Some(&l), None, now());
    assert!(
        item.summary.starts_with(
            "The System log records 1 stop error and 2 unexpected restarts on 2026-11-22: "
        ),
        "{}",
        item.summary
    );
    assert_eq!(item.summary.matches("2026-11-22").count(), 1);
    assert_plain(&item);
}

/// A day at the store's cap counts as at least its count.
#[test]
fn a_day_at_the_cap_reads_as_at_least() {
    let day = ((NOW - DAY) / DAY) * DAY;
    let l = SystemLog {
        from: at(NOW - 30 * DAY),
        to: now(),
        days: vec![LogDay {
            day: at(day),
            kind: SystemEvent::GraphicsDriverReset,
            count: 100,
            capped: true,
            first: at(day + 60),
            last: at(day + 3_600),
        }],
    };
    let item = d15(Some(&l), None, now());
    assert!(
        item.summary
            .contains("at least 100 graphics driver resets (the last on 2026-11-21)"),
        "{}",
        item.summary
    );
    assert_eq!(
        item.evidence[0].value,
        "Display 4101: at least 100 from 2026-10-23 to 2026-11-22"
    );
}

/// AGENTS.md section 15: entries that cannot be a reading never fire the item and never fail it; a read window that
/// runs backwards is no reading at all.
#[test]
fn absurd_entries_never_fire() {
    let day = ((NOW - DAY) / DAY) * DAY;
    let good = LogDay {
        day: at(day),
        kind: SystemEvent::StopError,
        count: 3,
        capped: false,
        first: at(day + 10),
        last: at(day + 20),
    };
    let window = |days: Vec<LogDay>| SystemLog {
        from: at(NOW - 30 * DAY),
        to: now(),
        days,
    };
    for bad in [
        LogDay { count: 0, ..good },
        LogDay {
            first: at(day + 30),
            ..good
        },
        LogDay {
            last: at(day + DAY),
            ..good
        },
        LogDay {
            day: at(day + 1),
            ..good
        },
        LogDay {
            day: Timestamp::from_micros(i64::MIN),
            first: Timestamp::from_micros(i64::MIN),
            last: Timestamp::from_micros(i64::MAX),
            count: u32::MAX,
            ..good
        },
    ] {
        let item = d15(Some(&window(vec![bad])), None, now());
        assert_eq!(item.state, State::Ok, "{bad:?}");
        assert!(item.actions.is_empty(), "{bad:?}");
    }
    let backwards = SystemLog {
        from: now(),
        to: at(NOW - 30 * DAY),
        days: vec![good],
    };
    assert_eq!(
        d15(Some(&backwards), None, now()).state,
        State::InsufficientEvidence
    );
    let huge = window(vec![LogDay {
        count: u32::MAX,
        capped: true,
        ..good
    }]);
    let item = d15(Some(&huge), None, now());
    assert_eq!(item.state, State::Advised);
    assert!(
        item.summary.contains("at least 4294967295 stop errors"),
        "{}",
        item.summary
    );
}

/// D15 through `evaluate`: its certainty sentence ends its summary, and it never ends advised without a step.
#[test]
fn d15_through_evaluate_ends_with_its_certainty() {
    let telemetry = crate::advice::Telemetry {
        system_log: Some(log(&[(1, SystemEvent::StopError)])),
        ..crate::advice::Telemetry::default()
    };
    let advice = crate::advice::evaluate(&crate::advice::Inputs {
        now: now(),
        inventory: None,
        changes: &[],
        telemetry: &telemetry,
        facts: &crate::advice::PlatformFacts::none(),
    });
    let item = advice.item(RuleId::D15, Check::DayZero).expect("D15");
    assert!(
        item.summary
            .ends_with("Confidence high: read from the Windows System log."),
        "{}",
        item.summary
    );
    assert_eq!(advice.without_step(), Vec::<String>::new());
    assert_eq!(advice.wording_problems(), Vec::<String>::new());
}
