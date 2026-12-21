// Fixture times are small constants, far from overflow.
#![allow(clippy::arithmetic_side_effects, clippy::indexing_slicing)]

use super::*;
use crate::advice::inputs::{LogDay, SystemEvent, SystemLog};
use perfy_model::inventory::{Item as InvItem, Snapshot};

/// 2026-10-04T12:00:00Z.
const NOW: i64 = 1_791_115_200;
const DAY: i64 = 86_400;

/// [`post_bios`] evaluated at [`NOW`].
fn post_bios_at(current: Option<&Snapshot>, changes: &[ChangeEvent]) -> Option<Item> {
    post_bios(current, changes, Timestamp::from_secs(NOW))
}

fn snap(pairs: &[(&str, &str)]) -> Snapshot {
    let items = pairs
        .iter()
        .map(|(k, v)| InvItem::new(k, v).expect("valid item"))
        .collect();
    Snapshot::new(Timestamp::from_secs(NOW), items).expect("snapshot")
}

fn change(days_ago: i64, key: &str, old: Option<&str>, new: Option<&str>) -> ChangeEvent {
    ChangeEvent {
        at: Timestamp::from_secs(NOW - days_ago * DAY),
        key: key.to_owned(),
        old: old.map(str::to_owned),
        new: new.map(str::to_owned),
    }
}

fn after_flash() -> Snapshot {
    snap(&[
        ("bios.version", "1.A93"),
        ("cpu.microcode", "0x0B404032"),
        ("gpu.1.resizable_bar", "off"),
        ("memory.0.configured_speed", "4800 MT/s"),
        ("vbs.state", "running"),
    ])
}

#[test]
fn value_before_undoes_later_changes_only() {
    let s = after_flash();
    let changes = [
        change(5, "cpu.microcode", Some("0x0B404027"), Some("0x0B404032")),
        change(9, "cpu.microcode", Some("0x0B404010"), Some("0x0B404027")),
    ];
    let at = Timestamp::from_secs(NOW - 6 * DAY);
    assert_eq!(
        value_before(Some(&s), &changes, "cpu.microcode", at).as_deref(),
        Some("0x0B404027")
    );
    let today = Timestamp::from_secs(NOW);
    assert_eq!(
        value_before(Some(&s), &changes, "cpu.microcode", today).as_deref(),
        Some("0x0B404032")
    );
}

#[test]
fn post_bios_alerts_on_a_bar_and_memory_profile_reset() {
    let s = after_flash();
    let changes = [
        change(1, "bios.version", Some("1.A50"), Some("1.A93")),
        change(1, "cpu.microcode", Some("0x0B404027"), Some("0x0B404032")),
        change(1, "gpu.1.resizable_bar", Some("on"), Some("off")),
        change(
            1,
            "memory.0.configured_speed",
            Some("6000 MT/s"),
            Some("4800 MT/s"),
        ),
    ];
    let item = post_bios_at(Some(&s), &changes).expect("a BIOS change");
    assert_eq!(item.state, State::Alert);
    assert_eq!(item.actions.len(), 2, "{:?}", item.actions);
    assert!(item.notes.iter().any(|n| n.contains("HVCI")));
}

#[test]
fn post_bios_is_ok_when_settings_survive() {
    let s = snap(&[
        ("bios.version", "1.A93"),
        ("cpu.microcode", "0x0B404032"),
        ("gpu.1.resizable_bar", "on"),
        ("memory.0.configured_speed", "6000 MT/s"),
    ]);
    let changes = [
        change(1, "bios.version", Some("1.A50"), Some("1.A93")),
        change(1, "cpu.microcode", Some("0x0B404027"), Some("0x0B404032")),
    ];
    let item = post_bios_at(Some(&s), &changes).expect("a BIOS change");
    assert_eq!(item.state, State::Ok);
}

#[test]
fn post_bios_alerts_when_vbs_stops() {
    let s = snap(&[("bios.version", "1.A93"), ("vbs.state", "off")]);
    let changes = [
        change(1, "bios.version", Some("1.A50"), Some("1.A93")),
        change(1, "vbs.state", Some("running"), Some("off")),
    ];
    let item = post_bios_at(Some(&s), &changes).expect("a BIOS change");
    assert_eq!(item.state, State::Alert);
    assert!(item.actions.iter().any(|a| a.contains("SVM Mode")));
}

/// 382/T1-04 (BC-3080): the step named SVM Mode, an AMD setting, on an Intel processor, and gave one step per
/// feature when VBS and HVCI both stopped.
#[test]
fn post_bios_names_the_virtualization_setting_of_the_processors_vendor_once() {
    let s = snap(&[
        ("bios.version", "1.A93"),
        ("cpu.vendor", "GenuineIntel"),
        ("hvci.state", "off"),
        ("vbs.state", "off"),
    ]);
    let changes = [
        change(1, "bios.version", Some("1.A50"), Some("1.A93")),
        change(1, "hvci.state", Some("running"), Some("off")),
        change(1, "vbs.state", Some("running"), Some("off")),
    ];
    let item = post_bios_at(Some(&s), &changes).expect("a BIOS change");
    assert_eq!(item.actions.len(), 1, "{:?}", item.actions);
    assert!(
        item.actions[0].contains("Intel VT-x") && !item.actions[0].contains("SVM"),
        "{}",
        item.actions[0]
    );
}

#[test]
fn no_bios_change_gives_no_post_bios_item() {
    assert!(post_bios_at(Some(&after_flash()), &[]).is_none());
}

fn expo_on(days_ago: i64) -> Vec<ChangeEvent> {
    vec![change(
        days_ago,
        "memory.0.configured_speed",
        Some("4800 MT/s"),
        Some("6000 MT/s"),
    )]
}

fn event(days_ago: i64, kind: SystemEvent) -> (Timestamp, SystemEvent) {
    (Timestamp::from_secs(NOW - days_ago * DAY), kind)
}

/// The System log read over the 30 days before NOW, holding `events`.
fn log_of(events: &[(Timestamp, SystemEvent)]) -> SystemLog {
    SystemLog::of_events(
        Timestamp::from_secs(NOW - 30 * DAY),
        Timestamp::from_secs(NOW),
        events,
    )
}

/// The System log read over the 30 days before NOW, without an event.
fn quiet() -> SystemLog {
    log_of(&[])
}

#[test]
fn stability_watch_runs_for_fourteen_days_after_a_memory_change() {
    let item = stability_watch(None, &expo_on(3), Some(&quiet()), Timestamp::from_secs(NOW))
        .expect("watch");
    assert_eq!(
        item.state,
        State::Watching {
            until: Date::new(2026, 10, 15)
        }
    );
}

/// 432 (BC-3236): a System log read only after the change says from when it was read: "since the memory change" would
/// cover days the log did not.
#[test]
fn the_watch_names_the_day_a_late_log_was_read_from() {
    let late = SystemLog::of_events(
        Timestamp::from_secs(NOW - DAY),
        Timestamp::from_secs(NOW),
        &[],
    );
    let item =
        stability_watch(None, &expo_on(3), Some(&late), Timestamp::from_secs(NOW)).expect("watch");
    assert_eq!(
        item.summary,
        "No System-log error since the log was read from 2026-10-03, after the memory change on 2026-10-01; the \
         watch runs until 2026-10-15."
    );
    let whole = stability_watch(None, &expo_on(3), Some(&quiet()), Timestamp::from_secs(NOW))
        .expect("watch");
    assert_eq!(
        whole.summary,
        "No System-log error since the memory change on 2026-10-01; the watch runs until 2026-10-15."
    );
}

#[test]
fn stability_watch_alerts_on_whea_errors_in_the_window_only() {
    let log = log_of(&[
        event(5, SystemEvent::CorrectedHardwareError), // before the change: ignored
        event(2, SystemEvent::GraphicsDriverReset),    // read, but not a watched event
        event(1, SystemEvent::CorrectedHardwareError),
    ]);
    let item =
        stability_watch(None, &expo_on(3), Some(&log), Timestamp::from_secs(NOW)).expect("watch");
    assert_eq!(item.state, State::Alert);
    assert_eq!(item.evidence.len(), 2, "the change and one event");
    assert!(
        item.summary
            .starts_with("1 System-log error event since the memory change on 2026-10-01."),
        "{}",
        item.summary
    );
}

/// D-09: WHEA-Logger event 17 (a corrected error, usually of a PCI Express link) is not read at all (G-01), and the
/// events read for other checks (graphics driver resets, low virtual memory warnings) raise no alert; WHEA-Logger
/// 18, 19 and 47, Kernel-Power 41 and BugCheck 1001 do.
#[test]
fn stability_watch_counts_the_watched_events_only() {
    let watch = |kind: SystemEvent| {
        let log = log_of(&[event(1, kind)]);
        stability_watch(None, &expo_on(3), Some(&log), Timestamp::from_secs(NOW)).expect("watch")
    };
    assert_eq!(
        SystemEvent::classify("Microsoft-Windows-WHEA-Logger", 17),
        None
    );
    for kind in [
        SystemEvent::GraphicsDriverReset,
        SystemEvent::LowVirtualMemory,
    ] {
        let item = watch(kind);
        assert_eq!(
            item.state,
            State::Watching {
                until: Date::new(2026, 10, 15)
            },
            "{kind:?}"
        );
        assert_eq!(item.evidence.len(), 1, "the change only");
    }
    for kind in WATCHED {
        assert_eq!(watch(kind).state, State::Alert, "{kind:?}");
    }
}

const WATCHED: [SystemEvent; 5] = crate::advice::inputs::WATCHED_EVENTS;

/// G-01: the input is per UTC day: on the day of the change, a day whose last event is after the change counts as at
/// least one event, a day whose events are all before it counts none; a day at the store's cap counts as at least its
/// count.
#[test]
fn the_day_of_the_change_counts_only_what_is_after_the_change() {
    let at = |s: i64| Timestamp::from_secs(s);
    // expo_on(3): the change at NOW - 3 days, 12:00 UTC.
    let change = NOW - 3 * DAY;
    let day = (change / DAY) * DAY;
    let entry = |first: i64, last: i64, count: u32, capped: bool| LogDay {
        day: at(day),
        kind: SystemEvent::UnexpectedRestart,
        count,
        capped,
        first: at(first),
        last: at(last),
    };
    let watch = |days: Vec<LogDay>| {
        let log = SystemLog {
            from: at(NOW - 30 * DAY),
            to: at(NOW),
            days,
        };
        stability_watch(None, &expo_on(3), Some(&log), at(NOW)).expect("watch")
    };
    let before = watch(vec![entry(day + 60, change - 60, 3, false)]);
    assert!(matches!(before.state, State::Watching { .. }), "{before:?}");
    let around = watch(vec![entry(day + 60, change + 60, 3, false)]);
    assert_eq!(around.state, State::Alert);
    assert!(
        around
            .summary
            .starts_with("At least 1 System-log error event since the memory change"),
        "{}",
        around.summary
    );
    assert!(
        around
            .evidence
            .iter()
            .any(|e| e.value == "Kernel-Power 41: at least 1 on 2026-10-01"),
        "{:?}",
        around.evidence
    );
    let next = |n: u32, capped: bool| LogDay {
        day: at(day + DAY),
        kind: SystemEvent::CorrectedMemoryError,
        count: n,
        capped,
        first: at(day + DAY + 10),
        last: at(day + DAY + 20),
    };
    let exact = watch(vec![next(5, false)]);
    assert!(
        exact.summary.starts_with("5 System-log error events since"),
        "{}",
        exact.summary
    );
    let capped = watch(vec![next(100, true)]);
    assert!(
        capped
            .summary
            .starts_with("At least 100 System-log error events since"),
        "{}",
        capped.summary
    );
}

/// G-01, AGENTS.md section 15: entries that cannot be a reading (no event, the first after the last, times outside
/// their day, a day that is not a midnight, a day repeated) and a read window that runs backwards never raise the
/// alert and never fail; a log read only from after the change, or last read days ago, says so.
#[test]
fn absurd_log_entries_raise_nothing() {
    let at = |s: i64| Timestamp::from_secs(s);
    let day = ((NOW - DAY) / DAY) * DAY;
    let good = LogDay {
        day: at(day),
        kind: SystemEvent::StopError,
        count: 2,
        capped: false,
        first: at(day + 10),
        last: at(day + 20),
    };
    for bad in [
        LogDay { count: 0, ..good },
        LogDay {
            first: at(day + 30),
            ..good
        },
        LogDay {
            last: at(day + DAY + 5),
            ..good
        },
        LogDay {
            first: at(day - 5),
            ..good
        },
        LogDay {
            day: at(day + 7),
            ..good
        },
        LogDay { count: 1, ..good },
        LogDay {
            day: Timestamp::from_micros(i64::MAX),
            first: Timestamp::from_micros(i64::MAX),
            last: Timestamp::from_micros(i64::MAX),
            ..good
        },
    ] {
        let log = SystemLog {
            from: at(NOW - 30 * DAY),
            to: at(NOW),
            days: vec![bad],
        };
        let item = stability_watch(None, &expo_on(3), Some(&log), at(NOW)).expect("watch");
        assert!(
            matches!(item.state, State::Watching { .. }),
            "{bad:?}: {item:?}"
        );
    }
    let backwards = SystemLog {
        from: at(NOW),
        to: at(NOW - DAY),
        days: vec![good],
    };
    assert!(stability_watch(None, &expo_on(3), Some(&backwards), at(NOW)).is_none());
    let twice = SystemLog {
        from: at(NOW - 30 * DAY),
        to: at(NOW),
        days: vec![good, LogDay { count: 5, ..good }],
    };
    let item = stability_watch(None, &expo_on(3), Some(&twice), at(NOW)).expect("watch");
    assert!(
        matches!(item.state, State::Watching { .. }),
        "a day given twice: {item:?}"
    );
    let once = SystemLog {
        days: vec![good],
        ..twice
    };
    let item = stability_watch(None, &expo_on(3), Some(&once), at(NOW)).expect("watch");
    assert!(
        item.summary.starts_with("2 System-log error events"),
        "{}",
        item.summary
    );
    let late = SystemLog {
        from: at(NOW - DAY),
        to: at(NOW - 2 * 3600),
        days: Vec::new(),
    };
    let item = stability_watch(None, &expo_on(3), Some(&late), at(NOW)).expect("watch");
    assert!(
        item.notes
            .iter()
            .any(|n| n.starts_with("The System log was read from 2026-10-03 only")),
        "{:?}",
        item.notes
    );
    let stale = SystemLog {
        from: at(NOW - 30 * DAY),
        to: at(NOW - 2 * DAY),
        days: Vec::new(),
    };
    let item = stability_watch(None, &expo_on(3), Some(&stale), at(NOW)).expect("watch");
    assert!(
        item.notes
            .iter()
            .any(|n| n.starts_with("The System log was last read on 2026-10-02")),
        "{:?}",
        item.notes
    );
}

#[test]
fn stability_watch_completes_without_events() {
    // 250 (DEC-207): a time-bound check that found nothing expires after its window.
    assert!(
        stability_watch(
            None,
            &expo_on(20),
            Some(&quiet()),
            Timestamp::from_secs(NOW)
        )
        .is_none()
    );
}

/// 250 (DEC-207): the post-BIOS check is shown for 14 days after the BIOS change, then expires.
#[test]
fn post_bios_expires_after_its_window() {
    let (now, changes) = igpu_turned_off("on");
    let at = changes
        .iter()
        .filter(|c| c.key.starts_with("bios."))
        .map(|c| c.at)
        .max()
        .expect("a BIOS change");
    let day = |n: i64| Timestamp::from_micros(at.micros() + n * DAY * 1_000_000);
    assert!(post_bios(Some(&now), &changes, day(13)).is_some());
    assert!(post_bios(Some(&now), &changes, day(15)).is_none());
}

#[test]
fn only_a_higher_speed_or_voltage_or_new_modules_start_the_watch() {
    let now = Timestamp::from_secs(NOW);
    let starts = |c: ChangeEvent| stability_watch(None, &[c], Some(&quiet()), now).is_some();
    assert!(starts(change(
        1,
        "memory.0.configured_voltage",
        Some("1100 mV"),
        Some("1400 mV")
    )));
    assert!(starts(change(
        1,
        "memory.1.part_number",
        Some("A"),
        Some("B")
    )));
    assert!(!starts(change(
        1,
        "memory.0.configured_speed",
        Some("6000 MT/s"),
        Some("4800 MT/s")
    )));
    assert!(!starts(change(
        1,
        "memory.0.configured_speed",
        None,
        Some("6000 MT/s")
    )));
    assert!(!starts(change(1, "memory.count", Some("2"), Some("4"))));
}

/// N4-AFX-01 class hunt (BC-08): a part number that reads a placeholder ("Unknown", "Undefined", "NOT AVAILABLE",
/// in any case) on one side of a change is not read, as a key that appears or disappears, so it starts no watch;
/// a part number replaced by another still does. Before the fix, "Unknown" -> F5-6000J3040G32GX2-FX5 started it.
#[test]
fn a_part_number_that_reads_a_placeholder_on_one_side_starts_no_watch() {
    let now = Timestamp::from_secs(NOW);
    let starts = |old: &str, new: &str| {
        let slot = snap(&[
            ("memory.0.locator", "DIMMA2"),
            ("memory.0.bank", "P0 CHANNEL A"),
            ("memory.0.part_number", new),
        ]);
        let c = change(1, "memory.0.part_number", Some(old), Some(new));
        stability_watch(Some(&slot), &[c], Some(&quiet()), now).is_some()
    };
    assert!(
        !starts("Unknown", "F5-6000J3040G32GX2-FX5"),
        "a placeholder before"
    );
    assert!(
        !starts("F5-6000J3040G32GX2-FX5", "NOT AVAILABLE"),
        "a placeholder now"
    );
    assert!(!starts("undefined", "Undefined"), "two placeholders");
    assert!(
        starts("F5-6000J3040G32GX2-FX5", "KF560C36-16"),
        "another module"
    );
}

#[test]
fn stability_watch_needs_the_system_log() {
    // 250 (DEC-207): a watch without its data source is not shown.
    assert!(stability_watch(None, &expo_on(3), None, Timestamp::from_secs(NOW)).is_none());
}

#[test]
fn x3d_history_names_recent_regressions_only() {
    let changes = [
        change(1, "game_mode", Some("on"), Some("off")),
        change(2, "x3d.service", Some("stopped"), Some("running")), // a fix: no entry
        change(30, "power.plan", Some("Balanced"), Some("High performance")), // too old
    ];
    let history = x3d_history(&changes, Timestamp::from_secs(NOW));
    assert_eq!(history.len(), 1);
    assert!(x3d_history(&changes[1..], Timestamp::from_secs(NOW)).is_empty());
}

/// D-05: like the service, driver and Game Mode keys, the power plan lists only a regression: a change away from
/// Balanced (by name or by its GUID), across a value not read; a change to Balanced is a fix, and a change between
/// two other plans leaves nothing to undo that the card's own step does not already give.
#[test]
fn x3d_history_lists_only_power_plan_changes_away_from_balanced() {
    let plans = |old: &str, new: &str| {
        x3d_history(
            &[change(1, "power.plan", Some(old), Some(new))],
            Timestamp::from_secs(NOW),
        )
        .len()
    };
    assert_eq!(plans("Balanced", "High performance"), 1);
    assert_eq!(plans(crate::advice::rules::BALANCED_GUID, "custom"), 1);
    assert_eq!(plans("High performance", "Balanced"), 0, "a fix");
    assert_eq!(plans("custom", "balanced"), 0, "a fix, any case");
    assert_eq!(
        plans("High performance", "Power saver"),
        0,
        "not from Balanced"
    );
    let across_gap = [
        change(3, "power.plan", Some("High performance"), None),
        change(2, "power.plan", None, Some("Balanced")),
    ];
    assert!(x3d_history(&across_gap, Timestamp::from_secs(NOW)).is_empty());
}

/// BC-313 (LUI-08): a value that was not read in one snapshot (`on -> (absent) -> on` around an agent restart)
/// is no change of the X3D configuration; 6 of the 7 hits of the 2026-10-09 alert were such pairs.
#[test]
fn x3d_history_ignores_values_that_were_not_read() {
    let changes = [
        change(1, "game_mode", Some("on"), None),
        change(1, "game_mode", None, Some("on")),
        change(1, "x3d.service", Some("running"), None),
        change(1, "x3d.driver", Some("present"), None),
        change(1, "power.plan", Some("Balanced"), None),
    ];
    assert!(x3d_history(&changes, Timestamp::from_secs(NOW)).is_empty());
}

/// R18-F02: a key that was not read in one snapshot (an SCM or power query error) between two known values is
/// compared across the gap: `running -> (absent) -> stopped` is the service stopping, `on -> (absent) -> off`
/// Game Mode turned off, and a plan read again with another name a plan change; a value that comes back the
/// same, or a first value with nothing known before it, raises nothing.
#[test]
fn x3d_history_compares_the_last_known_value_across_a_value_not_read() {
    let changes = [
        change(3, "x3d.service", Some("running"), None),
        change(2, "x3d.service", None, Some("stopped")),
        change(3, "game_mode", Some("on"), None),
        change(1, "game_mode", None, Some("off")),
        change(20, "power.plan", Some("Balanced"), None),
        change(1, "power.plan", None, Some("High performance")),
        change(2, "x3d.driver", None, Some("absent")),
    ];
    let history = x3d_history(&changes, Timestamp::from_secs(NOW));
    let mut item = Item::new(RuleId::D5, Check::DayZero, State::Advised, "");
    x3d_merge_history(&mut item, &history, |_| None);
    let values: Vec<&str> = item.evidence.iter().map(|e| e.value.as_str()).collect();
    assert_eq!(
        values,
        [
            "running -> stopped (not read in between)",
            "on -> off (not read in between)",
            "Balanced -> High performance (not read in between)",
        ]
    );
    let back = [
        change(3, "x3d.service", Some("running"), None),
        change(2, "x3d.service", None, Some("running")),
    ];
    assert!(x3d_history(&back, Timestamp::from_secs(NOW)).is_empty());
}

#[test]
fn a_watch_alert_says_when_the_configuration_changed_since() {
    let s = snap(&[("memory.0.configured_speed", "4800 MT/s")]);
    let log = log_of(&[event(1, SystemEvent::StopError)]);
    let now = Timestamp::from_secs(NOW);
    let item = stability_watch(Some(&s), &expo_on(3), Some(&log), now).expect("watch");
    assert_eq!(item.state, State::Alert);
    assert!(
        item.notes
            .iter()
            .any(|n| n.contains("The memory speed is now 4800 MT/s"))
    );
}

/// 382/T1-30: the memory already runs below the speed set at the change, yet the first step asked to roll it back.
#[test]
fn a_watch_alert_does_not_ask_to_roll_back_a_speed_already_lowered() {
    let s = snap(&[("memory.0.configured_speed", "4800 MT/s")]);
    let log = log_of(&[event(1, SystemEvent::StopError)]);
    let item = stability_watch(Some(&s), &expo_on(3), Some(&log), Timestamp::from_secs(NOW))
        .expect("watch");
    assert!(
        item.actions
            .first()
            .is_some_and(|a| a.starts_with("Keep the memory at 4800 MT/s")),
        "{:?}",
        item.actions
    );
    let raised = snap(&[("memory.0.configured_speed", "6000 MT/s")]);
    let item = stability_watch(
        Some(&raised),
        &expo_on(3),
        Some(&log),
        Timestamp::from_secs(NOW),
    )
    .expect("watch");
    assert!(
        item.actions
            .first()
            .is_some_and(|a| a.starts_with("Roll back the memory configuration")),
        "{:?}",
        item.actions
    );
}

/// 382/T1-49: "(now paused)" named the value set at the change next to "is running again"; a plan that left Balanced
/// and is Balanced now reads "is Balanced again".
#[test]
fn x3d_history_notes_say_again_only_for_a_value_that_was_good_before() {
    let notes = |changes: &[ChangeEvent], now: &'static str| {
        let history = x3d_history(changes, Timestamp::from_secs(NOW));
        let mut item = Item::new(RuleId::D5, Check::DayZero, State::Ok, "");
        x3d_merge_history(&mut item, &history, |_| Some(now));
        item.notes.join("\n")
    };
    let back = notes(
        &[change(
            1,
            "power.plan",
            Some("Balanced"),
            Some("High performance"),
        )],
        "Balanced",
    );
    assert!(back.contains("is Balanced again"), "{back}");
    let paused = notes(
        &[change(1, "x3d.service", Some("running"), Some("paused"))],
        "running",
    );
    assert!(
        !paused.contains("(now paused)") && paused.contains("is running again"),
        "{paused}"
    );
}

/// D-03: integrated graphics no longer listed after a BIOS change, with no setting regressed, are information with
/// the step: Perfy cannot tell a reset from a choice, and an alert would show for 14 days. With a regressed setting
/// the check stays an alert and keeps both steps.
#[test]
fn post_bios_shows_integrated_graphics_alone_no_longer_listed_as_information() {
    let (now, changes) = igpu_turned_off("on");
    let item = post_bios_at(Some(&now), &changes).expect("a BIOS change");
    assert_eq!(item.state, State::Ok, "{}", item.summary);
    assert_eq!(item.severity, Severity::Info);
    assert_eq!(item.confidence, Some(ConfidenceClass::Medium));
    assert_eq!(item.actions.len(), 1, "{:?}", item.actions);
    assert!(
        item.actions[0]
            .starts_with("The integrated graphics (AMD Radeon(TM) Graphics) are no longer listed"),
        "{:?}",
        item.actions
    );
    let (now, changes) = igpu_turned_off("off");
    let both = post_bios_at(Some(&now), &changes).expect("a BIOS change");
    assert_eq!(both.state, State::Alert, "{}", both.summary);
    assert_eq!(both.severity, Severity::Warning);
    assert_eq!(both.actions.len(), 2, "{:?}", both.actions);
}

/// 382/T1-20: with only the integrated graphics no longer listed, the summary said a setting regressed, and the
/// list of what was compared left them out.
#[test]
fn post_bios_tells_integrated_graphics_no_longer_listed_apart_from_a_regression() {
    let (now, changes) = igpu_turned_off("on");
    let item = post_bios_at(Some(&now), &changes).expect("a BIOS change");
    assert!(
        !item.summary.contains("regressed")
            && item
                .summary
                .starts_with("The integrated graphics are no longer listed")
            && item.summary.contains("the integrated graphics."),
        "{}",
        item.summary
    );
}

/// REL-F23 (BC-3139), follow-the-advice: Integrated graphics memory (D12) advises turning the integrated graphics off
/// when no screen uses the board's video outputs; integrated graphics turned off that way within 14 days of a BIOS
/// change do not read as "the flash may have turned them off" alone, and the condition of the step names that advice.
/// Seen failing before the fix: "the flash may have turned them off." and "if you did not turn them off on purpose,
/// turn them on again".
#[test]
fn post_bios_names_the_integrated_graphics_advice_when_they_are_no_longer_listed() {
    let (now, changes) = igpu_turned_off("on");
    let item = post_bios_at(Some(&now), &changes).expect("a BIOS change");
    assert!(
        item.summary.starts_with(
            "The integrated graphics are no longer listed after the BIOS change on 2026-09-29: they were turned off \
             on purpose, as Integrated graphics memory advises when no screen uses them, or by the flash."
        ),
        "{}",
        item.summary
    );
    assert_eq!(
        item.actions,
        [
            "The integrated graphics (AMD Radeon(TM) Graphics) are no longer listed: if you did not turn them off on \
             purpose, as Integrated graphics memory advises when no screen is connected to the board's video \
             outputs, turn them on again in the BIOS (often called Integrated Graphics or IGD)."
        ]
    );
    assert_plain(&item);
}

// --- #85 INVENTORY-BY-IDENTITY: devices paired by identity, not by index (BC-04, LE-03) ---

/// The inventory history of live audit LE-03: BIOS changed 5 days ago with both GPUs listed; 2 days
/// ago the integrated GPU (1002:13C0, `gpu.0`) was turned off, so the discrete GPU (1002:7550) moved from `gpu.1`
/// to `gpu.0`; `bar` is its Resizable BAR state now.
fn igpu_turned_off(bar: &str) -> (Snapshot, Vec<ChangeEvent>) {
    let now = snap(&[
        ("bios.version", "1.A93"),
        ("gpu.count", "1"),
        ("gpu.0.bar_max", "16 GiB"),
        ("gpu.0.device", "1002:7550"),
        ("gpu.0.kind", "discrete"),
        ("gpu.0.name", "AMD Radeon RX 9070"),
        ("gpu.0.resizable_bar", bar),
        ("gpu.0.vram", "16188.5 MiB"),
    ]);
    let mut changes = vec![
        change(5, "bios.version", Some("1.A50"), Some("1.A93")),
        change(2, "gpu.0.bar_max", Some("256 MiB"), Some("16 GiB")),
        change(2, "gpu.0.device", Some("1002:13C0"), Some("1002:7550")),
        change(2, "gpu.0.kind", Some("integrated"), Some("discrete")),
        change(
            2,
            "gpu.0.name",
            Some("AMD Radeon(TM) Graphics"),
            Some("AMD Radeon RX 9070"),
        ),
        change(2, "gpu.0.resizable_bar", Some("off"), Some("on")),
        change(2, "gpu.0.vram", Some("2021.8 MiB"), Some("16188.5 MiB")),
        change(2, "gpu.1.bar_max", Some("16 GiB"), None),
        change(2, "gpu.1.device", Some("1002:7550"), None),
        change(2, "gpu.1.kind", Some("discrete"), None),
        change(2, "gpu.1.name", Some("AMD Radeon RX 9070"), None),
        change(2, "gpu.1.resizable_bar", Some("on"), None),
        change(2, "gpu.1.vram", Some("16188.5 MiB"), None),
        change(2, "gpu.count", Some("2"), Some("1")),
    ];
    if bar != "on" {
        changes.push(change(1, "gpu.0.resizable_bar", Some("on"), Some(bar)));
    }
    (now, changes)
}

/// LE-03 regression test: the discrete GPU kept Resizable BAR on across the move from `gpu.1` to `gpu.0`; the
/// integrated GPU that is gone is not compared and never read as "off again". LV-08 (BC-2858): the note names it by
/// its name in the earlier snapshot, as the window does, not by its PCI id ("The graphics adapter 1002:13C0 ...").
#[test]
fn post_bios_pairs_gpus_by_identity_after_the_integrated_gpu_is_turned_off() {
    let (now, changes) = igpu_turned_off("on");
    let item = post_bios_at(Some(&now), &changes).expect("a BIOS change");
    // 250: the integrated GPU that is gone is a candidate regression at medium confidence (the BIOS defaults can turn
    // it off), never "Resizable BAR is off again"; D-03: information with its step, not an alert.
    assert_eq!(item.state, State::Ok, "{:?}", item.actions);
    assert_eq!(item.confidence, Some(ConfidenceClass::Medium));
    assert_eq!(item.actions.len(), 1, "{:?}", item.actions);
    assert!(
        item.actions[0].starts_with(
            "The integrated graphics (AMD Radeon(TM) Graphics) are no longer listed: if you did not turn them off"
        ),
        "{:?}",
        item.actions
    );
    assert!(!item.actions[0].contains("Resizable BAR"));
    assert!(!item.inventory_keys().any(|k| k.starts_with("gpu.")));
    assert_plain(&item);
}

/// A real regression of a GPU that moved is found at its new index, compared with its value at its old one.
#[test]
fn post_bios_alerts_on_a_moved_gpu_whose_bar_is_off_now() {
    let (now, changes) = igpu_turned_off("off");
    let item = post_bios_at(Some(&now), &changes).expect("a BIOS change");
    assert_eq!(item.state, State::Alert);
    let bar: Vec<(&str, &str)> = item
        .evidence
        .iter()
        .filter_map(|e| match &e.source {
            Source::Inventory(k) if k.ends_with(".resizable_bar") => {
                Some((k.as_str(), e.value.as_str()))
            }
            _ => None,
        })
        .collect();
    assert_eq!(
        bar,
        [("gpu.0.resizable_bar", "on before (as gpu.1), off now")]
    );
    // BC-3139: Resizable BAR's own last step turns it off again when a game runs worse with it, so that choice is the
    // condition of the step (it read "Resizable BAR is off again: in the BIOS, turn ... on").
    assert!(
        item.actions.iter().any(|a| a
            == "Resizable BAR is off again: unless you turned it off because a game ran worse with it, turn Above 4G \
                Decoding and Re-Size BAR on and CSM off in the BIOS."),
        "{:?}",
        item.actions
    );
}

/// Two cards of one model pair in index order: the Alert names the card whose BAR is off.
#[test]
fn post_bios_names_the_right_card_of_two_of_one_model() {
    let now = snap(&[
        ("gpu.0.device", "1002:7550"),
        ("gpu.0.resizable_bar", "on"),
        ("gpu.1.device", "1002:7550"),
        ("gpu.1.resizable_bar", "off"),
    ]);
    let changes = [
        change(3, "bios.version", Some("1.A50"), Some("1.A93")),
        change(3, "gpu.1.resizable_bar", Some("on"), Some("off")),
    ];
    let item = post_bios_at(Some(&now), &changes).expect("a BIOS change");
    assert_eq!(item.state, State::Alert);
    let keys: Vec<&str> = item
        .inventory_keys()
        .filter(|k| k.starts_with("gpu."))
        .collect();
    assert_eq!(keys, ["gpu.1.resizable_bar"]);
}

/// A state that is not known now (the BAR or VRAM read failed) or not listed now is not compared: only "off" is a
/// regression.
#[test]
fn post_bios_does_not_read_an_unknown_bar_state_as_off() {
    for value in ["unknown", "absent"] {
        let mut pairs = vec![("gpu.0.device", "1002:7550")];
        if value != "absent" {
            pairs.push(("gpu.0.resizable_bar", value));
        }
        let now = snap(&pairs);
        let changes = [
            change(3, "bios.version", Some("1.A50"), Some("1.A93")),
            change(
                2,
                "gpu.0.resizable_bar",
                Some("on"),
                (value != "absent").then_some(value),
            ),
        ];
        let item = post_bios_at(Some(&now), &changes).expect("a BIOS change");
        assert_eq!(item.state, State::Ok, "{value}");
        assert!(
            item.notes.iter().any(|n| n.contains(
                "The Resizable BAR state of the graphics adapter 1002:7550 is not known now"
            )),
            "{value}: {:?}",
            item.notes
        );
        assert_plain(&item);
    }
}

/// The writing rules of advisor.md §12.7 on every text of `item` (`words::problems`).
fn assert_plain(item: &Item) {
    for text in item.user_texts() {
        assert_eq!(
            crate::advice::words::problems(text),
            Vec::<String>::new(),
            "{text}"
        );
    }
}

/// Several gone devices are named in one note, in plain words.
#[test]
fn gone_devices_are_named_in_one_note() {
    let note = gone_note(
        &["1002:13C0".to_owned(), "10DE:2684".to_owned()],
        "graphics adapter",
        "graphics adapters",
    );
    assert_eq!(
        note.as_deref(),
        Some(
            "The graphics adapters 1002:13C0 and 10DE:2684 were listed before the BIOS change and are not listed \
             now; they were not compared."
        )
    );
    assert!(gone_note(&[], "graphics adapter", "graphics adapters").is_none());
    for text in note.iter() {
        assert_eq!(crate::advice::words::problems(text), Vec::<String>::new());
    }
}

/// The slots of [`four_modules`]: locator, bank and part number (kit X in DIMMA1 and DIMMB1, kit Y in DIMMA2 and
/// DIMMB2).
const SLOTS: [(&str, &str, &str); 4] = [
    ("DIMMA1", "P0 CHANNEL A", "X"),
    ("DIMMA2", "P0 CHANNEL A", "Y"),
    ("DIMMB1", "P0 CHANNEL B", "X"),
    ("DIMMB2", "P0 CHANNEL B", "Y"),
];

/// Four modules of [`SLOTS`]; the BIOS changed 5 days ago; `speed_now` is the speed of every module since 4 days
/// ago (6000 MT/s before); `removed_a1`: the module of DIMMA1 was taken out 2 days ago, so every later module moved
/// down one index.
fn four_modules(removed_a1: bool, speed_now: &str) -> (Snapshot, Vec<ChangeEvent>) {
    let listed: Vec<&(&str, &str, &str)> = SLOTS
        .iter()
        .filter(|s| !(removed_a1 && s.0 == "DIMMA1"))
        .collect();
    let mut items = vec![
        ("bios.version".to_owned(), "1.A93".to_owned()),
        ("cpu.vendor".to_owned(), "AuthenticAMD".to_owned()),
    ];
    for (i, (locator, bank, part)) in listed.iter().enumerate() {
        for (field, value) in [
            ("locator", *locator),
            ("bank", *bank),
            ("part_number", *part),
            ("configured_speed", speed_now),
        ] {
            items.push((format!("memory.{i}.{field}"), value.to_owned()));
        }
    }
    let pairs: Vec<(&str, &str)> = items
        .iter()
        .map(|(k, v)| (k.as_str(), v.as_str()))
        .collect();
    let now = snap(&pairs);
    let mut changes = vec![change(5, "bios.version", Some("1.A50"), Some("1.A93"))];
    if speed_now != "6000 MT/s" {
        for i in 0..4 {
            changes.push(change(
                4,
                &format!("memory.{i}.configured_speed"),
                Some("6000 MT/s"),
                Some(speed_now),
            ));
        }
    }
    if removed_a1 {
        for (i, pair) in SLOTS.windows(2).enumerate() {
            let [old, new] = pair else { continue };
            for (field, o, n) in [
                ("locator", old.0, new.0),
                ("bank", old.1, new.1),
                ("part_number", old.2, new.2),
            ] {
                if o != n {
                    changes.push(change(2, &format!("memory.{i}.{field}"), Some(o), Some(n)));
                }
            }
        }
        let &(locator, bank, part) = SLOTS.last().expect("four slots");
        for (field, value) in [
            ("locator", locator),
            ("bank", bank),
            ("part_number", part),
            ("configured_speed", speed_now),
        ] {
            changes.push(change(2, &format!("memory.3.{field}"), Some(value), None));
        }
    }
    (now, changes)
}

/// The memory-speed check pairs modules by slot: the removed module is not compared, and a speed drop of the same
/// slot is a regression found at its new index.
#[test]
fn post_bios_pairs_memory_modules_by_slot() {
    let (now, changes) = four_modules(true, "6000 MT/s");
    let item = post_bios_at(Some(&now), &changes).expect("a BIOS change");
    assert_eq!(item.state, State::Ok, "{:?}", item.actions);
    assert!(
        item.notes.iter().any(|n| n
            == "The memory module in DIMMA1 (P0 CHANNEL A) was listed before the BIOS change and is not listed \
                now; it was not compared."),
        "{:?}",
        item.notes
    );
    assert_plain(&item);
    let (now, changes) = four_modules(true, "4800 MT/s");
    let item = post_bios_at(Some(&now), &changes).expect("a BIOS change");
    assert_eq!(item.state, State::Alert);
    assert!(
        item.evidence
            .iter()
            .any(|e| e.value == "6000 MT/s before (as memory.1), 4800 MT/s now"),
        "{:?}",
        item.evidence
    );
}

/// BC-04 in the stability watch: a removed module moves the part numbers of the later slots down one index, which
/// starts no watch; a new part number in the same slot does, and so does a module replaced as it moved.
#[test]
fn a_shift_of_modules_starts_no_watch_but_a_new_module_in_a_slot_does() {
    let now = Timestamp::from_secs(NOW);
    let (snapshot, changes) = four_modules(true, "6000 MT/s");
    assert!(
        stability_watch(Some(&snapshot), &changes, Some(&quiet()), now).is_none(),
        "the shift is no memory change"
    );
    // A new kit Z in DIMMA2 (memory.0 since the removal) one day ago.
    let mut changes_z = changes.clone();
    changes_z.push(change(1, "memory.0.part_number", Some("Y"), Some("Z")));
    let items: Vec<InvItem> = snapshot
        .items()
        .iter()
        .map(|i| {
            if i.key == "memory.0.part_number" {
                InvItem::new(&i.key, "Z").expect("valid")
            } else {
                i.clone()
            }
        })
        .collect();
    let replaced = Snapshot::new(Timestamp::from_secs(NOW), items).expect("snapshot");
    let item = stability_watch(Some(&replaced), &changes_z, Some(&quiet()), now).expect("watch");
    assert_eq!(
        item.evidence.first().map(|e| e.source.clone()),
        Some(Source::Change {
            key: "memory.0.part_number".to_owned(),
            at: Timestamp::from_secs(NOW - DAY),
        })
    );
    // The module of DIMMA2 replaced by kit Z as it moved: compared at its old and its new index.
    let mut moved = changes;
    moved.retain(|c| c.key != "memory.0.part_number");
    moved.push(change(2, "memory.0.part_number", Some("X"), Some("Z")));
    let item = stability_watch(Some(&replaced), &moved, Some(&quiet()), now).expect("watch");
    assert!(
        item.evidence.first().is_some_and(
            |e| e.value == "Y -> Z (memory.1.part_number before, memory.0.part_number after)"
        ),
        "{:?}",
        item.evidence
    );
}

// --- N4-ANL-01: identity keys that appear, go unread or are rewritten (BC-04, identities from optional fields) ---

/// One kit in DIMMA2 and DIMMB2 at `speed` now, with the bank locators; the inventory after the BIOS update. Each
/// module also has the fields that keep two modules apart, with the values the collector writes on the reference
/// machine (`perfy-collect` `inventory_platform_tests.rs`): the manufacturer "Unknown", 32 GiB, DDR5 (N4-AFX-01).
fn kit_now(speed: &str) -> Snapshot {
    kit_made_by(speed, "Unknown")
}

/// [`kit_now`] with the manufacturer string `manufacturer`, on the reference machine's AMD processor (the profile is
/// named EXPO there, #113).
fn kit_made_by(speed: &str, manufacturer: &str) -> Snapshot {
    let mut items = vec![
        ("bios.version".to_owned(), "1.A93".to_owned()),
        ("cpu.vendor".to_owned(), "AuthenticAMD".to_owned()),
    ];
    for (i, (locator, bank)) in [("DIMMA2", "P0 CHANNEL A"), ("DIMMB2", "P0 CHANNEL B")]
        .into_iter()
        .enumerate()
    {
        for (field, value) in [
            ("locator", locator),
            ("bank", bank),
            ("configured_speed", speed),
            ("part_number", "F5-6000J3040G32GX2-FX5"),
            ("manufacturer", manufacturer),
            ("size", "32 GiB"),
            ("type", "DDR5"),
        ] {
            items.push((format!("memory.{i}.{field}"), value.to_owned()));
        }
    }
    let pairs: Vec<(&str, &str)> = items
        .iter()
        .map(|(k, v)| (k.as_str(), v.as_str()))
        .collect();
    snap(&pairs)
}

/// The BIOS update 5 days ago reset the memory profile in the same snapshot (6000 to 4800 MT/s).
fn flash_reset_the_profile() -> Vec<ChangeEvent> {
    vec![
        change(5, "bios.version", Some("1.A50"), Some("1.A93")),
        change(
            5,
            "memory.0.configured_speed",
            Some("6000 MT/s"),
            Some("4800 MT/s"),
        ),
        change(
            5,
            "memory.1.configured_speed",
            Some("6000 MT/s"),
            Some("4800 MT/s"),
        ),
    ]
}

/// BC-3139: the SoC voltage item, the stability watch and D2's rollback lower the memory speed on purpose, so the
/// lower speed reads as a possible reset with the choice as the step's condition; it read "the flash reset the memory
/// profile; re-enable EXPO", which undid those steps.
fn assert_profile_reset_found(item: &Item) {
    assert_eq!(item.state, State::Alert, "{:?}", item.notes);
    assert_eq!(
        item.actions,
        [
            "Memory runs at 4800 MT/s instead of 6000 MT/s: the flash may have reset the memory profile. Unless you \
             lowered the speed on purpose, re-enable EXPO."
        ]
    );
    assert!(
        !item.notes.iter().any(|n| n.contains("not listed now")),
        "{:?}",
        item.notes
    );
    assert_plain(item);
}

/// N4-ANL-01 (review probe P1): `memory.<i>.bank` was first stored 3 days ago, after the BIOS change (a collector
/// that adds the key, as M7a.14 did): the modules pair by their locator, the key read on both sides, and the
/// profile reset is found. Before the fix, "DIMMA2" and "DIMMA2 / P0 CHANNEL A" were two identities: both modules
/// were "not listed now" and the check said "No regression".
#[test]
fn post_bios_pairs_modules_by_locator_when_the_bank_key_appeared_later() {
    let mut changes = flash_reset_the_profile();
    let control = post_bios_at(Some(&kit_now("4800 MT/s")), &changes).expect("a BIOS change");
    assert_profile_reset_found(&control);
    changes.push(change(3, "memory.0.bank", None, Some("P0 CHANNEL A")));
    changes.push(change(3, "memory.1.bank", None, Some("P0 CHANNEL B")));
    let item = post_bios_at(Some(&kit_now("4800 MT/s")), &changes).expect("a BIOS change");
    assert_profile_reset_found(&item);
}

/// [`flash_reset_the_profile`] where the same flash also rewrote the slot labels (firmware strings, SMBIOS type 17):
/// "DIMM 1" / "BANK 0" and "DIMM 2" / "BANK 1" before, the labels of [`kit_now`] after.
fn flash_reset_the_profile_and_rewrote_the_labels() -> Vec<ChangeEvent> {
    let mut changes = flash_reset_the_profile();
    for (i, locator, bank, new_locator, new_bank) in [
        (0, "DIMM 1", "BANK 0", "DIMMA2", "P0 CHANNEL A"),
        (1, "DIMM 2", "BANK 1", "DIMMB2", "P0 CHANNEL B"),
    ] {
        changes.push(change(
            5,
            &format!("memory.{i}.locator"),
            Some(locator),
            Some(new_locator),
        ));
        changes.push(change(
            5,
            &format!("memory.{i}.bank"),
            Some(bank),
            Some(new_bank),
        ));
    }
    changes
}

/// N4-ANL-01 (probe P1b): the flash rewrote the slot labels in the snapshot that reset the profile: as many modules
/// are left on each side, so they pair by index, the same modules (same part numbers) whose labels changed.
#[test]
fn post_bios_pairs_modules_whose_slot_labels_the_flash_rewrote() {
    let changes = flash_reset_the_profile_and_rewrote_the_labels();
    let item = post_bios_at(Some(&kit_now("4800 MT/s")), &changes).expect("a BIOS change");
    assert_profile_reset_found(&item);
}

/// N4-AFX-01 (review probe B): the flash of P1b also changed the manufacturer string, which the firmware decodes
/// from the module's JEDEC id, from the placeholder "Unknown" (the reference machine's) to "G.Skill". A placeholder
/// names no maker, so it keeps no two modules apart: the modules pair by their part number and the reset is found.
/// Before the fix, the manufacturer kept them apart: "The memory modules in DIMM 1 (BANK 0) and in DIMM 2 (BANK 1)
/// were listed before the BIOS change and are not listed now; they were not compared."
#[test]
fn post_bios_pairs_relabelled_modules_whose_manufacturer_string_the_flash_changed() {
    let mut changes = flash_reset_the_profile_and_rewrote_the_labels();
    for i in 0..2 {
        changes.push(change(
            5,
            &format!("memory.{i}.manufacturer"),
            Some("Unknown"),
            Some("G.Skill"),
        ));
    }
    let now = kit_made_by("4800 MT/s", "G.Skill");
    let item = post_bios_at(Some(&now), &changes).expect("a BIOS change");
    assert_profile_reset_found(&item);
}

/// N4-ANL-01 (probe P2): `gpu.0.device` was not read in the latest snapshot: the GPU pairs by its name, and its
/// unknown Resizable BAR state gets the "not known now" note, not the "not listed now" one.
#[test]
fn post_bios_pairs_a_gpu_by_name_when_its_device_id_is_not_read_now() {
    let now = snap(&[
        ("bios.version", "1.A93"),
        ("gpu.0.kind", "discrete"),
        ("gpu.0.name", "AMD Radeon RX 9070"),
        ("gpu.0.resizable_bar", "unknown"),
    ]);
    let changes = [
        change(5, "bios.version", Some("1.A50"), Some("1.A93")),
        change(1, "gpu.0.device", Some("1002:7550"), None),
        change(1, "gpu.0.resizable_bar", Some("on"), Some("unknown")),
    ];
    let item = post_bios_at(Some(&now), &changes).expect("a BIOS change");
    assert_eq!(item.state, State::Ok);
    assert_eq!(
        item.notes
            .iter()
            .filter(|n| n.contains("graphics adapter"))
            .collect::<Vec<_>>(),
        [
            "The Resizable BAR state of the graphics adapter AMD Radeon RX 9070 is not known now; it was not \
             compared."
        ]
    );
    assert_plain(&item);
}

/// N4-AFX-06 (review probe G): a GPU read with its device id only at the BIOS change (a snapshot before the collector
/// stored `gpu.<i>.name`, M5.202) and with its name only now (the device id not read, as in P2) has no field read on
/// both sides, so no pass pairs it (N4-DSR-D-01: the last pass needs a field that names the hardware read on both
/// sides). It is "not listed now", its unknown Resizable BAR state is not compared, and nothing is raised. Before
/// N4-DSR-D-01 the last pass paired it by index and the note said its BAR state "is not known now".
#[test]
fn post_bios_does_not_pair_a_gpu_read_by_its_device_id_then_and_by_its_name_now() {
    let now = snap(&[
        ("bios.version", "1.A93"),
        ("gpu.0.kind", "discrete"),
        ("gpu.0.name", "AMD Radeon RX 9070"),
        ("gpu.0.resizable_bar", "unknown"),
    ]);
    let changes = [
        change(5, "bios.version", Some("1.A50"), Some("1.A93")),
        change(3, "gpu.0.name", None, Some("AMD Radeon RX 9070")),
        change(1, "gpu.0.device", Some("1002:7550"), None),
        change(1, "gpu.0.resizable_bar", Some("on"), Some("unknown")),
    ];
    let item = post_bios_at(Some(&now), &changes).expect("a BIOS change");
    assert_eq!(
        (item.state, item.actions.as_slice()),
        (State::Ok, [].as_slice())
    );
    assert_eq!(
        item.notes
            .iter()
            .filter(|n| n.contains("graphics adapter"))
            .collect::<Vec<_>>(),
        [
            "The graphics adapter 1002:7550 was listed before the BIOS change and is not listed now; it was not \
             compared."
        ]
    );
    assert_plain(&item);
}

/// A field that names the hardware, read on both sides with another value, keeps two devices of one index apart:
/// another kit (another part number) in other slots, or a GPU with another device id, is gone, not compared, and
/// raises no alert. Without such a field on both sides, see the N4-DSR-D-01 tests below.
#[test]
fn post_bios_never_pairs_another_part_number_or_device_id_at_one_index() {
    let mut changes = flash_reset_the_profile();
    for (i, locator, part) in [
        (0, "DIMMA1", "F5-6000J3038F16GX2-TZ5N"),
        (1, "DIMMB1", "F5-6000J3038F16GX2-TZ5N"),
    ] {
        let new_locator = if i == 0 { "DIMMA2" } else { "DIMMB2" };
        changes.push(change(
            3,
            &format!("memory.{i}.locator"),
            Some(locator),
            Some(new_locator),
        ));
        changes.push(change(
            3,
            &format!("memory.{i}.part_number"),
            Some(part),
            Some("F5-6000J3040G32GX2-FX5"),
        ));
    }
    let item = post_bios_at(Some(&kit_now("4800 MT/s")), &changes).expect("a BIOS change");
    assert_eq!(item.state, State::Ok, "{:?}", item.actions);
    assert!(
        item.notes.iter().any(|n| n
            == "The memory modules in DIMMA1 (P0 CHANNEL A) and in DIMMB1 (P0 CHANNEL B) were listed before the \
                BIOS change and are not listed now; they were not compared."),
        "{:?}",
        item.notes
    );
    // The integrated GPU (BAR on: an adapter that maps its small VRAM) replaced at `gpu.0` by a discrete card whose
    // BAR is off: two adapters, not one whose BAR was turned off.
    let now = snap(&[
        ("bios.version", "1.A93"),
        ("gpu.0.device", "1002:7550"),
        ("gpu.0.name", "AMD Radeon RX 9070"),
        ("gpu.0.resizable_bar", "off"),
    ]);
    let changes = [
        change(5, "bios.version", Some("1.A50"), Some("1.A93")),
        change(2, "gpu.0.device", Some("1002:13C0"), Some("1002:7550")),
        change(
            2,
            "gpu.0.name",
            Some("AMD Radeon(TM) Graphics"),
            Some("AMD Radeon RX 9070"),
        ),
        change(2, "gpu.0.resizable_bar", Some("on"), Some("off")),
    ];
    let item = post_bios_at(Some(&now), &changes).expect("a BIOS change");
    assert_eq!(item.state, State::Ok, "{:?}", item.actions);
    assert!(
        item.notes.iter().any(|n| n
            == "The graphics adapter AMD Radeon(TM) Graphics was listed before the BIOS change and is not listed \
                now; it was not compared."),
        "{:?}",
        item.notes
    );
}

// --- N4-DSR-D-01: equal index only on a field that names the hardware, read on both sides (BC-04) ---

/// The delta review's history (N4-DSR-D-01, probe `watch_pair_probe.rs`): at the BIOS change 5 days ago, a kit in
/// DIMMA2 and DIMMB2 at 6000 MT/s; 2 days ago, another kit in DIMMA1 and DIMMB1 at 4800 MT/s at the same indices.
/// `then` and `now` are the other fields of each module of the first and of the second kit (a field not listed is
/// not read).
fn another_kit_in_other_slots(
    then: &[(&str, &str)],
    now: &[(&str, &str)],
) -> (Snapshot, Vec<ChangeEvent>) {
    let mut items = vec![
        ("bios.version".to_owned(), "1.A93".to_owned()),
        ("cpu.vendor".to_owned(), "AuthenticAMD".to_owned()),
    ];
    let mut changes = vec![change(5, "bios.version", Some("1.A50"), Some("1.A93"))];
    for (i, (old_locator, locator, bank)) in [
        ("DIMMA2", "DIMMA1", "P0 CHANNEL A"),
        ("DIMMB2", "DIMMB1", "P0 CHANNEL B"),
    ]
    .into_iter()
    .enumerate()
    {
        let key = |field: &str| format!("memory.{i}.{field}");
        for (field, value) in [
            ("locator", locator),
            ("bank", bank),
            ("configured_speed", "4800 MT/s"),
        ]
        .into_iter()
        .chain(now.iter().copied())
        {
            items.push((key(field), value.to_owned()));
        }
        changes.push(change(2, &key("locator"), Some(old_locator), Some(locator)));
        changes.push(change(
            2,
            &key("configured_speed"),
            Some("6000 MT/s"),
            Some("4800 MT/s"),
        ));
        let fields: BTreeSet<&str> = then.iter().chain(now).map(|(f, _)| *f).collect();
        for field in fields {
            let old = then.iter().find(|(f, _)| *f == field).map(|(_, v)| *v);
            let new = now.iter().find(|(f, _)| *f == field).map(|(_, v)| *v);
            if old != new {
                changes.push(change(2, &key(field), old, new));
            }
        }
    }
    let pairs: Vec<(&str, &str)> = items
        .iter()
        .map(|(k, v)| (k.as_str(), v.as_str()))
        .collect();
    (snap(&pairs), changes)
}

/// The first kit of [`another_kit_in_other_slots`] is gone, not compared with the second, and raises no alert.
fn assert_first_kit_not_compared(item: &Item) {
    assert_eq!(
        (item.state, item.actions.as_slice()),
        (State::Ok, [].as_slice())
    );
    assert!(
        item.notes.iter().any(|n| n
            == "The memory modules in DIMMA2 (P0 CHANNEL A) and in DIMMB2 (P0 CHANNEL B) were listed before the \
                BIOS change and are not listed now; they were not compared."),
        "{:?}",
        item.notes
    );
    assert_plain(item);
}

/// N4-DSR-D-01 (delta review probe): neither kit has a part number (the collector writes none for an empty SMBIOS
/// string), so no field that names the hardware is read on both sides: the modules of one index in other slots are
/// not paired. Before the fix, the last pass paired them and said "Memory runs at 4800 MT/s instead of 6000 MT/s:
/// the flash reset the memory profile; re-enable EXPO."
#[test]
fn post_bios_does_not_compare_modules_in_other_slots_without_part_numbers() {
    let (now, changes) = another_kit_in_other_slots(&[], &[]);
    let item = post_bios_at(Some(&now), &changes).expect("a BIOS change");
    assert_first_kit_not_compared(&item);
}

/// N4-DSR-D-01: two kits that report one placeholder part number are not one model; a size read on both sides with
/// another value keeps their modules apart, as another part number does. Before the fix, the shared text paired
/// them and the speed drop read as a profile reset. The text here is one that `devices::PLACEHOLDERS` does not
/// list (no list holds every firmware's), so the size alone keeps the kits apart (N4-AFX-02).
#[test]
fn post_bios_does_not_compare_kits_of_two_sizes_that_report_one_placeholder_part_number() {
    let (now, changes) = another_kit_in_other_slots(
        &[("part_number", "PartNum0"), ("size", "32 GiB")],
        &[("part_number", "PartNum0"), ("size", "16 GiB")],
    );
    let item = post_bios_at(Some(&now), &changes).expect("a BIOS change");
    assert_first_kit_not_compared(&item);
}

/// N4-AFX-02 (review probe A): both kits report the placeholder part number "Undefined" and the placeholder
/// manufacturer "Unknown" (the reference machine's), with one size and type. A placeholder names no model, so no
/// field that names the hardware is read on both sides, and the modules of one index in other slots are not paired,
/// as without part numbers. Before the fix, the shared placeholder paired them and the speed drop read as a profile
/// reset: "Memory runs at 4800 MT/s instead of 6000 MT/s: the flash reset the memory profile; re-enable EXPO."
#[test]
fn post_bios_does_not_compare_kits_that_report_placeholder_part_numbers_and_makers() {
    let fields = [
        ("part_number", "Undefined"),
        ("manufacturer", "Unknown"),
        ("size", "32 GiB"),
        ("type", "DDR5"),
    ];
    let (now, changes) = another_kit_in_other_slots(&fields, &fields);
    let item = post_bios_at(Some(&now), &changes).expect("a BIOS change");
    assert_first_kit_not_compared(&item);
}

/// N4-DSR-D-01: the speeds are not among the fields that keep two modules apart, since the firmware of this machine
/// reported `memory.<i>.speed` 4800 -> 6000 MT/s with the configured speed when EXPO was turned on (2026-10-10): the
/// modules whose slot labels the flash rewrote, with one part number, manufacturer, size and type, still pair when
/// the reset moves both speeds, and the reset is found.
#[test]
fn post_bios_pairs_relabelled_modules_whose_reported_speed_followed_the_profile() {
    let mut changes = flash_reset_the_profile();
    let mut items = vec![
        ("bios.version".to_owned(), "1.A93".to_owned()),
        ("cpu.vendor".to_owned(), "AuthenticAMD".to_owned()),
    ];
    for (i, (old_locator, old_bank, locator, bank)) in [
        ("DIMM 1", "BANK 0", "DIMMA2", "P0 CHANNEL A"),
        ("DIMM 2", "BANK 1", "DIMMB2", "P0 CHANNEL B"),
    ]
    .into_iter()
    .enumerate()
    {
        let key = |field: &str| format!("memory.{i}.{field}");
        for (field, value) in [
            ("locator", locator),
            ("bank", bank),
            ("configured_speed", "4800 MT/s"),
            ("speed", "4800 MT/s"),
            ("part_number", "F5-6000J3040G32GX2-FX5"),
            ("manufacturer", "Unknown"),
            ("size", "32 GiB"),
            ("type", "DDR5"),
        ] {
            items.push((key(field), value.to_owned()));
        }
        for (field, old, new) in [
            ("locator", old_locator, locator),
            ("bank", old_bank, bank),
            ("speed", "6000 MT/s", "4800 MT/s"),
        ] {
            changes.push(change(5, &key(field), Some(old), Some(new)));
        }
    }
    let pairs: Vec<(&str, &str)> = items
        .iter()
        .map(|(k, v)| (k.as_str(), v.as_str()))
        .collect();
    let item = post_bios_at(Some(&snap(&pairs)), &changes).expect("a BIOS change");
    assert_profile_reset_found(&item);
}

/// N4-ANL-01 in the stability watch: the profile turned on in the snapshot whose collector added the bank locators
/// is a higher speed of the same slots, and starts the watch.
#[test]
fn a_profile_enabled_in_the_snapshot_that_added_the_bank_key_starts_the_watch() {
    let mut changes = Vec::new();
    for (i, bank) in [(0, "P0 CHANNEL A"), (1, "P0 CHANNEL B")] {
        changes.push(change(3, &format!("memory.{i}.bank"), None, Some(bank)));
        changes.push(change(
            3,
            &format!("memory.{i}.configured_speed"),
            Some("4800 MT/s"),
            Some("6000 MT/s"),
        ));
    }
    let item = stability_watch(
        Some(&kit_now("6000 MT/s")),
        &changes,
        Some(&quiet()),
        Timestamp::from_secs(NOW),
    )
    .expect("watch");
    assert_eq!(
        item.state,
        State::Watching {
            until: Date::new(2026, 10, 15)
        }
    );
    assert_eq!(
        item.evidence.first().map(|e| e.value.as_str()),
        Some("4800 MT/s -> 6000 MT/s")
    );
}

// --- N4-AFX-05: modules without a slot label pair by their index (the first pass, as before #85) ---

/// The review's probe C (N4-AFX-05): module 0 has no locator or bank (the collector writes none for an empty SMBIOS
/// string). At the BIOS change 5 days ago it had the part number and size `then` at 6000 MT/s; 2 days ago the module
/// at its index got `now`, at 4800 MT/s.
fn module_without_a_slot(then: (&str, &str), now: (&str, &str)) -> (Snapshot, Vec<ChangeEvent>) {
    let snapshot = snap(&[
        ("bios.version", "1.A93"),
        // #113: an AM5 processor, so the profile is named EXPO.
        ("cpu.name", "AMD Ryzen 9 9950X3D 16-Core Processor"),
        ("memory.0.configured_speed", "4800 MT/s"),
        ("memory.0.part_number", now.0),
        ("memory.0.size", now.1),
    ]);
    let mut changes = vec![
        change(5, "bios.version", Some("1.A50"), Some("1.A93")),
        change(
            2,
            "memory.0.configured_speed",
            Some("6000 MT/s"),
            Some("4800 MT/s"),
        ),
    ];
    for (field, old, new) in [("part_number", then.0, now.0), ("size", then.1, now.1)] {
        if old != new {
            changes.push(change(
                2,
                &format!("memory.0.{field}"),
                Some(old),
                Some(new),
            ));
        }
    }
    (snapshot, changes)
}

/// N4-AFX-05 (review probe C): two modules without a slot label pair by their index alone, a guess. When a field read
/// on both sides differs (here the part number and the size), they are two modules, and the post-BIOS check does not
/// compare the speed of one with the speed of the other. Before the fix it said "Memory runs at 4800 MT/s instead of
/// 6000 MT/s: the flash reset the memory profile; re-enable EXPO." The same module at its index is still compared.
#[test]
fn post_bios_does_not_compare_another_module_at_the_index_of_a_module_without_a_slot() {
    let (now, changes) = module_without_a_slot(
        ("F5-6000J3040G32GX2-FX5", "32 GiB"),
        ("KF560C36-16", "16 GiB"),
    );
    let item = post_bios_at(Some(&now), &changes).expect("a BIOS change");
    assert_eq!(
        (item.state, item.actions.as_slice()),
        (State::Ok, [].as_slice())
    );
    assert!(
        item.notes.iter().any(|n| n
            == "The memory module 0 was listed before the BIOS change and is not listed now; it was not \
                compared."),
        "{:?}",
        item.notes
    );
    assert_plain(&item);
    let (now, changes) = module_without_a_slot(
        ("F5-6000J3040G32GX2-FX5", "32 GiB"),
        ("F5-6000J3040G32GX2-FX5", "32 GiB"),
    );
    let control = post_bios_at(Some(&now), &changes).expect("a BIOS change");
    assert_profile_reset_found(&control);
}

/// N4-AFX-05: the stability watch keeps the pairing by index of modules without a slot label, so the module replaced
/// at its index in probe C is a memory change that starts the watch (a veto in the pairing itself would stop it).
#[test]
fn a_module_replaced_at_the_index_of_a_module_without_a_slot_starts_the_watch() {
    let (now, changes) = module_without_a_slot(
        ("F5-6000J3040G32GX2-FX5", "32 GiB"),
        ("KF560C36-16", "16 GiB"),
    );
    let item = stability_watch(
        Some(&now),
        &changes,
        Some(&quiet()),
        Timestamp::from_secs(NOW),
    )
    .expect("watch");
    assert_eq!(
        item.evidence.first().map(|e| e.value.as_str()),
        Some("F5-6000J3040G32GX2-FX5 -> KF560C36-16")
    );
}

// --- N4-ANL-05: run time over long change histories (slow tier) ---

/// N4-ANL-05 (review probe P4, slow tier): D3's change evidence and the stability watch over 10 000 change events of
/// a key that flaps (a value not read in every snapshot) stay under a bound: each value is found by a binary search
/// among its own key's events, and the watch looks only at the times with a change that can start it. Before, each
/// lookup scanned every event of the family, so the run time grew with the square of the history (0.4 s and 1.5 s
/// in a release build for 10 000 events).
#[test]
fn slow_d3_and_the_stability_watch_stay_fast_over_10000_change_events() {
    use std::time::{Duration, Instant};
    const N: i64 = 10_000;
    let bound = Duration::from_secs(2);
    let hour = |i: i64| Timestamp::from_secs(NOW - (N - i) * 3600);
    let gpus = snap(&[
        ("gpu.0.bar_max", "16 GiB"),
        ("gpu.0.device", "1002:7550"),
        ("gpu.0.kind", "discrete"),
        ("gpu.0.name", "AMD Radeon RX 9070"),
        ("gpu.0.resizable_bar", "on"),
        ("gpu.0.vram", "16188.5 MiB"),
        ("gpu.1.bar_max", "256 MiB"),
        ("gpu.1.device", "1002:13C0"),
        ("gpu.1.kind", "integrated"),
        ("gpu.1.name", "AMD Radeon(TM) Graphics"),
        ("gpu.1.resizable_bar", "off"),
        ("gpu.1.vram", "2021.8 MiB"),
    ]);
    let bar: Vec<ChangeEvent> = (0..N)
        .map(|i| {
            let (old, new) = if i % 2 == 0 {
                ("on", "unknown")
            } else {
                ("unknown", "on")
            };
            ChangeEvent {
                at: hour(i),
                key: "gpu.0.resizable_bar".to_owned(),
                old: Some(old.to_owned()),
                new: Some(new.to_owned()),
            }
        })
        .collect();
    let started = Instant::now();
    let item = crate::advice::rules::d3(crate::advice::rules::Inv(Some(&gpus)), &bar);
    let d3_time = started.elapsed();
    assert!(d3_time < bound, "D3 over {N} events: {d3_time:?}");
    assert_eq!(item.state, State::Ok);
    // Four modules: a field that is not read in every snapshot, then the configured speed not read in every one.
    let mut items: Vec<(String, String)> = Vec::new();
    for (i, (locator, bank, part)) in SLOTS.iter().enumerate() {
        for (field, value) in [
            ("locator", *locator),
            ("bank", *bank),
            ("part_number", *part),
            ("configured_speed", "6000 MT/s"),
            ("manufacturer", "Unknown"),
        ] {
            items.push((format!("memory.{i}.{field}"), value.to_owned()));
        }
    }
    let pairs: Vec<(&str, &str)> = items
        .iter()
        .map(|(k, v)| (k.as_str(), v.as_str()))
        .collect();
    let modules = snap(&pairs);
    for (field, value) in [
        ("manufacturer", "Unknown"),
        ("configured_speed", "6000 MT/s"),
    ] {
        let flaps: Vec<ChangeEvent> = (0..N)
            .map(|i| {
                let (old, new) = if (i / 4) % 2 == 0 {
                    (Some(value), None)
                } else {
                    (None, Some(value))
                };
                ChangeEvent {
                    at: hour(i),
                    key: format!("memory.{}.{field}", i % 4),
                    old: old.map(str::to_owned),
                    new: new.map(str::to_owned),
                }
            })
            .collect();
        let started = Instant::now();
        let watch = stability_watch(
            Some(&modules),
            &flaps,
            Some(&quiet()),
            Timestamp::from_secs(NOW),
        );
        let watch_time = started.elapsed();
        assert!(
            watch_time < bound,
            "the watch over {N} {field} events: {watch_time:?}"
        );
        assert!(watch.is_none(), "{field}: a value not read starts no watch");
    }
}

/// Item 100: the start of the stability watch as [`watch_start`] found it before item 100: at each candidate time,
/// newest first, the module lists built anew ([`Family::devices`]) and every pair looked at for every field. The
/// reference of the differential test below; the family's own reading is compared with the one it replaced in
/// `devices_tests.rs`.
fn reference_watch_start(
    current: Option<&Snapshot>,
    changes: &[ChangeEvent],
) -> Option<WatchStart> {
    const FIELDS: [&str; 3] = ["configured_speed", "configured_voltage", "part_number"];
    let modules = Family::new("memory", current, changes);
    let candidates: BTreeSet<Timestamp> = changes
        .iter()
        .filter(|c| {
            starts_watch(c)
                || modules
                    .field_of(&c.key)
                    .is_some_and(|f| f == "locator" || f == "bank")
        })
        .map(|c| c.at)
        .collect();
    let now = modules.devices(When::Now);
    let mut times: Vec<Timestamp> = changes
        .iter()
        .filter(|c| modules.field_of(&c.key).is_some())
        .map(|c| c.at)
        .collect();
    times.sort_unstable_by(|a, b| b.cmp(a));
    times.dedup();
    for t in times {
        if !candidates.contains(&t) {
            continue;
        }
        let (then, after) = (
            modules.devices(When::Before(t)),
            modules.devices(When::After(t)),
        );
        let mut found: Option<WatchStart> = None;
        for p in devices::pairs(&then, &after) {
            let (Some(b), Some(a)) = (p.before, p.after) else {
                continue;
            };
            for field in FIELDS {
                let key = modules.key(&a.index, field);
                let start = if b.index == a.index {
                    modules
                        .changes_at(&key, t)
                        .iter()
                        .find(|c| starts_watch(c))
                        .map(|c| (change_evidence(c), c.new.clone()))
                } else {
                    let old = modules.value(&b.index, field, When::Before(t));
                    let new = modules.value(&a.index, field, When::After(t));
                    let synthetic = ChangeEvent {
                        at: t,
                        key: key.clone(),
                        old: old.map(str::to_owned),
                        new: new.map(str::to_owned),
                    };
                    starts_watch(&synthetic).then(|| {
                        let evidence = Evidence::derived(
                            &format!(
                                "change of the memory module {} at {}",
                                module_name(&modules, a, When::After(t)),
                                utc_text(t)
                            ),
                            format!(
                                "{} -> {} ({} before, {key} after)",
                                old.unwrap_or("(absent)"),
                                new.unwrap_or("(absent)"),
                                modules.key(&b.index, field)
                            ),
                        );
                        (evidence, synthetic.new)
                    })
                };
                let Some((evidence, new)) = start else {
                    continue;
                };
                if found.as_ref().is_some_and(|f| f.key <= key) {
                    continue;
                }
                let index_now = devices::pairs(&after, &now)
                    .iter()
                    .find(|p| p.before.is_some_and(|x| x.index == a.index))
                    .and_then(|p| p.after)
                    .map(|n| n.index.clone());
                found = Some(WatchStart {
                    at: t,
                    evidence,
                    key,
                    new,
                    index_now,
                    field: field.to_owned(),
                });
            }
        }
        if found.is_some() {
            return found;
        }
    }
    None
}

/// What a start of the watch says: its time, evidence, key, value set, index now and field.
type StartView = (
    Timestamp,
    Evidence,
    String,
    Option<String>,
    Option<String>,
    String,
);

fn start_view(start: Option<WatchStart>) -> Option<StartView> {
    start.map(|s| (s.at, s.evidence, s.key, s.new, s.index_now, s.field))
}

/// Item 100 (N4-DSR-D-02): on random memory histories (`devices_tests.rs`: slot labels read again or not, modules
/// that move, placeholders, ties, repeated events, events after now), the watch starts at the change where the reading
/// it replaced started it, with the same evidence, key, value, index now and field, or at none where it found none;
/// modules that moved and a change at its own index both start it in these histories (checked on the whole campaign
/// only: one replayed case starts it once at most, BC-3412).
#[test]
fn the_watch_starts_where_the_reference_starts_it_on_random_histories() {
    let (mut moved, mut own) = (0, 0);
    perfy_testkit::check("watch-start-differential", 2_000, |rng, _| {
        let (now, changes) = crate::advice::devices::tests::random_history(rng, "memory");
        let want = start_view(reference_watch_start(Some(&now), &changes));
        let got = start_view(watch_start(Some(&now), &changes));
        match &want {
            Some((_, e, ..)) if matches!(e.source, Source::Derived(_)) => moved += 1,
            Some(_) => own += 1,
            None => {}
        }
        if got != want {
            return Err(format!("{got:?}, expected {want:?}"));
        }
        Ok(())
    });
    if perfy_testkit::prop::whole_campaigns() {
        assert!(moved > 0 && own > 0, "moved {moved}, own {own}");
    }
}

/// Item 100 (N4-DSR-D-02): change events in one evaluation at most, the store's cap of event rows
/// (`perfy_store::event::MAX_EVENT_ROWS`).
const EVENT_CAP: i64 = 50_000;

/// Item 100: devices of one model in the bench (a rig of 16 cards, a board with 16 memory slots).
const BENCH_DEVICES: i64 = 16;

/// Item 100: [`EVENT_CAP`] changes of `<family>.<i>.<field>`, ten minutes apart (the 400 days of changes that the
/// collector passes hold them), device by device in turn: each device's value is not read in one snapshot of two
/// (`absent`, then `value` again), and the last change of each device writes `value`, its value now.
fn flaps(
    family: &str,
    field: &str,
    absent: Option<&str>,
    value: impl Fn(i64) -> String,
) -> Vec<ChangeEvent> {
    (0..EVENT_CAP)
        .map(|n| {
            let (device, turn) = (n % BENCH_DEVICES, n / BENCH_DEVICES);
            let set = Some(value(device));
            let unset = absent.map(str::to_owned);
            let (old, new) = if turn % 2 == 0 {
                (unset, set)
            } else {
                (set, unset)
            };
            ChangeEvent {
                at: Timestamp::from_secs(NOW - (EVENT_CAP - n) * 600),
                key: format!("{family}.{device}.{field}"),
                old,
                new,
            }
        })
        .collect()
}

/// Item 100 (N4-DSR-D-02, delta review D): D3 and the stability watch at the store's cap of change events, with
/// 16 discrete GPUs of one model whose Resizable BAR state is not known in one snapshot of two, and 16 memory modules
/// whose slot label is not read in one snapshot of two, so that every change time is one the watch pairs and none
/// starts it. Prints the time of each of three runs (`cargo nextest run -p perfy-analyze --profile slow -E
/// 'test(slow_bench_d3)' --no-capture`); asserts the results (D3 cites each GPU's latest change by its key, time and
/// values; the watch starts at no time) and that the fastest run of each check takes under 2 s. On the commit before
/// item 100 the fastest of three runs took 17.6 to 29.3 s for D3 and 2.9 to 5.3 s for the watch, by build profile
/// and the PC's load, and single runs up to 37 s (overhead.md §8.8).
#[test]
fn slow_bench_d3_and_the_stability_watch_at_the_event_cap() {
    use std::time::{Duration, Instant};
    let mut gpu_items: Vec<(String, String)> = Vec::new();
    let mut module_items: Vec<(String, String)> = Vec::new();
    for i in 0..BENCH_DEVICES {
        for (field, value) in [
            ("bar_max", "16 GiB"),
            ("device", "1002:7550"),
            ("kind", "discrete"),
            ("name", "AMD Radeon RX 9070"),
            ("resizable_bar", "on"),
            ("vram", "16188.5 MiB"),
        ] {
            gpu_items.push((format!("gpu.{i}.{field}"), value.to_owned()));
        }
        for (field, value) in [
            ("locator", format!("DIMM{i}")),
            ("bank", format!("P0 CHANNEL {i}")),
            ("part_number", "KF560C36-16".to_owned()),
            ("manufacturer", "Kingston".to_owned()),
            ("size", "16 GiB".to_owned()),
            ("type", "DDR5".to_owned()),
            ("speed", "6000 MT/s".to_owned()),
            ("configured_speed", "6000 MT/s".to_owned()),
            ("configured_voltage", "1.35 V".to_owned()),
        ] {
            module_items.push((format!("memory.{i}.{field}"), value));
        }
    }
    fn pairs(items: &[(String, String)]) -> Vec<(&str, &str)> {
        items
            .iter()
            .map(|(k, v)| (k.as_str(), v.as_str()))
            .collect()
    }
    let gpus = snap(&pairs(&gpu_items));
    let modules = snap(&pairs(&module_items));
    let bar = flaps("gpu", "resizable_bar", Some("unknown"), |_| "on".to_owned());
    let slots = flaps("memory", "locator", None, |i| format!("DIMM{i}"));
    // What D3 cites: each GPU's latest change, the last of the history's turns (event 49 984 + d of GPU d).
    let mut latest: Vec<(String, Timestamp, String)> = (0..BENCH_DEVICES)
        .map(|d| {
            (
                format!("gpu.{d}.resizable_bar"),
                Timestamp::from_secs(NOW - (BENCH_DEVICES - d) * 600),
                "unknown -> on".to_owned(),
            )
        })
        .collect();
    latest.sort();
    let (mut d3_best, mut watch_best) = (Duration::MAX, Duration::MAX);
    for run in 1..=3 {
        let started = Instant::now();
        let item = crate::advice::rules::d3(crate::advice::rules::Inv(Some(&gpus)), &bar);
        let d3_time = started.elapsed();
        let started = Instant::now();
        let watch = stability_watch(
            Some(&modules),
            &slots,
            Some(&quiet()),
            Timestamp::from_secs(NOW),
        );
        let watch_time = started.elapsed();
        eprintln!(
            "run {run}: D3 over {EVENT_CAP} events of {BENCH_DEVICES} GPUs {d3_time:?}; the stability watch over \
             {EVENT_CAP} events of {BENCH_DEVICES} modules {watch_time:?}"
        );
        (d3_best, watch_best) = (d3_best.min(d3_time), watch_best.min(watch_time));
        let mut cited: Vec<(String, Timestamp, String)> = item
            .evidence
            .iter()
            .filter_map(|e| match &e.source {
                Source::Change { key, at } => Some((key.clone(), *at, e.value.clone())),
                _ => None,
            })
            .collect();
        cited.sort();
        assert_eq!(
            (item.state, cited, watch.is_none()),
            (State::Ok, latest.clone(), true),
            "{:?}",
            item.evidence
        );
    }
    let bound = Duration::from_secs(2);
    assert!(
        d3_best < bound && watch_best < bound,
        "D3 {d3_best:?}, the watch {watch_best:?}"
    );
}

/// #85: a module that moved to index 0 when the module before it was removed is compared by its slot: its speed rose
/// from 6000 to 6200 MT/s although the speed at index 0 fell, so the time of the slot label change starts the watch.
#[test]
fn a_slot_label_change_lets_a_moved_module_start_the_watch() {
    let s = snap(&[
        ("memory.0.locator", "DIMMB1"),
        ("memory.0.configured_speed", "6200 MT/s"),
    ]);
    let changes = [
        change(1, "memory.0.locator", Some("DIMMA1"), Some("DIMMB1")),
        change(
            1,
            "memory.0.configured_speed",
            Some("6400 MT/s"),
            Some("6200 MT/s"),
        ),
        change(1, "memory.1.locator", Some("DIMMB1"), None),
        change(1, "memory.1.configured_speed", Some("6000 MT/s"), None),
    ];
    assert!(
        stability_watch(
            Some(&s),
            &changes,
            Some(&quiet()),
            Timestamp::from_secs(NOW)
        )
        .is_some()
    );
}

/// A speed change whose old value does not parse cannot be told a rise: it starts the watch.
#[test]
fn a_speed_change_from_an_unreadable_value_starts_the_watch() {
    let c = change(
        1,
        "memory.0.configured_speed",
        Some("Unknown"),
        Some("6000 MT/s"),
    );
    assert!(stability_watch(None, &[c], Some(&quiet()), Timestamp::from_secs(NOW)).is_some());
}

/// After a BIOS change: an unchanged microcode is said; VBS or HVCI alone that stopped gets its own step; a setting
/// read only after the change is compared, not counted as not checked.
#[test]
fn post_bios_says_what_each_setting_did() {
    let flash = change(1, "bios.version", Some("1.A50"), Some("1.A93"));
    let s = snap(&[("bios.version", "1.A93"), ("cpu.microcode", "0x0B404032")]);
    let item = post_bios_at(Some(&s), std::slice::from_ref(&flash)).expect("a BIOS change");
    assert!(
        item.notes
            .iter()
            .any(|n| n == "The microcode did not change with this BIOS."),
        "{:?}",
        item.notes
    );
    // Without GPU or memory keys, neither the Resizable BAR state nor the memory speed was compared.
    assert_eq!(
        item.summary,
        "No regression after the BIOS change on 2026-10-03. Compared: the microcode."
    );
    // A module listed by its slot label alone, gone after the change, is named by that label.
    let s = snap(&[
        ("bios.version", "1.A93"),
        ("memory.0.locator", "DIMMA2"),
        ("memory.0.configured_speed", "6000 MT/s"),
    ]);
    let changes = [
        change(2, "bios.version", Some("1.A50"), Some("1.A93")),
        change(1, "memory.1.locator", Some("DIMMB2"), None),
        change(1, "memory.1.configured_speed", Some("6000 MT/s"), None),
    ];
    let item = post_bios_at(Some(&s), &changes).expect("a BIOS change");
    assert!(
        item.notes.iter().any(|n| n.contains("in DIMMB2")),
        "{:?}",
        item.notes
    );
    for (key, step) in [
        (
            "vbs.state",
            "Virtualization-based security (VBS) no longer runs",
        ),
        ("hvci.state", "Memory integrity (HVCI) no longer runs"),
    ] {
        let s = snap(&[("bios.version", "1.A93"), (key, "off")]);
        let changes = [flash.clone(), change(1, key, Some("running"), Some("off"))];
        let item = post_bios_at(Some(&s), &changes).expect("a BIOS change");
        assert!(
            item.actions.iter().any(|a| a.starts_with(step)),
            "{key}: {:?}",
            item.actions
        );
    }
    let s = snap(&[("bios.version", "1.A93"), ("vbs.state", "running")]);
    let changes = [
        change(2, "bios.version", Some("1.A50"), Some("1.A93")),
        change(1, "vbs.state", None, Some("running")),
    ];
    let item = post_bios_at(Some(&s), &changes).expect("a BIOS change");
    assert!(
        item.evidence
            .iter()
            .any(|e| e.value == "(absent) before, running now"),
        "{:?}",
        item.evidence
    );
}

/// D5's history: a V-Cache driver removed is a regression, a driver update is none, and nothing after the time of the
/// evaluation counts; a driver or Game Mode good again is said.
#[test]
fn x3d_history_reads_the_driver_and_game_mode_as_they_are() {
    let now = Timestamp::from_secs(NOW);
    let driver = |old: &str, new: &str| {
        x3d_history(&[change(1, "x3d.driver", Some(old), Some(new))], now).len()
    };
    assert_eq!(driver("1.0", "absent"), 1);
    assert_eq!(driver("1.0", "1.1"), 0, "an update");
    assert!(
        x3d_history(&[change(-1, "game_mode", Some("on"), Some("off"))], now).is_empty(),
        "after the evaluation"
    );
    let notes = |c: ChangeEvent, value_now: &'static str| {
        let history = x3d_history(&[c], now);
        let mut item = Item::new(RuleId::D5, Check::DayZero, State::Ok, "");
        x3d_merge_history(&mut item, &history, |_| Some(value_now));
        item.notes.join("\n")
    };
    let removed = notes(change(1, "x3d.driver", Some("1.0"), Some("absent")), "1.0");
    assert!(
        removed.starts_with("The V-Cache driver was removed on")
            && removed.contains("is present again"),
        "{removed}"
    );
    let off = notes(change(1, "game_mode", Some("on"), Some("off")), "on");
    assert!(off.contains("is on again"), "{off}");
}
