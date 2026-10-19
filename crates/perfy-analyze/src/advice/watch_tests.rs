// Fixture times are small constants, far from overflow.
#![allow(clippy::arithmetic_side_effects)]

use super::*;
use crate::advice::inputs::LogProvider;
use perfy_model::inventory::{Item as InvItem, Snapshot};

/// 2026-10-04T12:00:00Z.
const NOW: i64 = 1_791_115_200;
const DAY: i64 = 86_400;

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
    let item = post_bios(Some(&s), &changes).expect("a BIOS change");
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
    let item = post_bios(Some(&s), &changes).expect("a BIOS change");
    assert_eq!(item.state, State::Ok);
}

#[test]
fn post_bios_alerts_when_vbs_stops() {
    let s = snap(&[("bios.version", "1.A93"), ("vbs.state", "off")]);
    let changes = [
        change(1, "bios.version", Some("1.A50"), Some("1.A93")),
        change(1, "vbs.state", Some("running"), Some("off")),
    ];
    let item = post_bios(Some(&s), &changes).expect("a BIOS change");
    assert_eq!(item.state, State::Alert);
    assert!(item.actions.iter().any(|a| a.contains("SVM Mode")));
}

#[test]
fn no_bios_change_gives_no_post_bios_item() {
    assert!(post_bios(Some(&after_flash()), &[]).is_none());
}

fn expo_on(days_ago: i64) -> Vec<ChangeEvent> {
    vec![change(
        days_ago,
        "memory.0.configured_speed",
        Some("4800 MT/s"),
        Some("6000 MT/s"),
    )]
}

fn event(days_ago: i64, provider: LogProvider, id: u32) -> SystemLogEvent {
    SystemLogEvent {
        at: Timestamp::from_secs(NOW - days_ago * DAY),
        provider,
        id,
    }
}

#[test]
fn stability_watch_runs_for_fourteen_days_after_a_memory_change() {
    let item =
        stability_watch(None, &expo_on(3), Some(&[]), Timestamp::from_secs(NOW)).expect("watch");
    assert_eq!(
        item.state,
        State::Watching {
            until: Date::new(2026, 10, 15)
        }
    );
}

#[test]
fn stability_watch_alerts_on_whea_errors_in_the_window_only() {
    let log = [
        event(5, LogProvider::WheaLogger, 19), // before the change: ignored
        event(2, LogProvider::WheaLogger, 1),  // not a watched event id
        event(1, LogProvider::WheaLogger, 19),
    ];
    let item =
        stability_watch(None, &expo_on(3), Some(&log), Timestamp::from_secs(NOW)).expect("watch");
    assert_eq!(item.state, State::Alert);
    assert_eq!(item.evidence.len(), 2, "the change and one event");
}

#[test]
fn stability_watch_completes_without_events() {
    let item =
        stability_watch(None, &expo_on(20), Some(&[]), Timestamp::from_secs(NOW)).expect("watch");
    assert_eq!(item.state, State::Ok);
}

#[test]
fn only_a_higher_speed_or_voltage_or_new_modules_start_the_watch() {
    let now = Timestamp::from_secs(NOW);
    let starts = |c: ChangeEvent| stability_watch(None, &[c], Some(&[]), now).is_some();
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

#[test]
fn stability_watch_needs_the_system_log() {
    let item = stability_watch(None, &expo_on(3), None, Timestamp::from_secs(NOW)).expect("watch");
    assert_eq!(item.state, State::InsufficientEvidence);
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
    let log = [event(1, LogProvider::BugCheck, 1001)];
    let now = Timestamp::from_secs(NOW);
    let item = stability_watch(Some(&s), &expo_on(3), Some(&log), now).expect("watch");
    assert_eq!(item.state, State::Alert);
    assert!(
        item.notes
            .iter()
            .any(|n| n.contains("The memory speed is now 4800 MT/s"))
    );
}
