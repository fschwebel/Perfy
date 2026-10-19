//! Checks over inventory change events (`InventoryChange`, kind 6): the post-BIOS checks of D1, the 14-day
//! stability watch after a memory change (D2, advisor.md §5) and the D5 change history.
//!
//! The value a key had before a change event is the `old` value of the earliest change of that key at or
//! after the event; with no such change, the key had its current value.

use super::date::{Date, utc_minute_text};
use super::inputs::{ChangeEvent, SystemLogEvent};
use super::{Check, Evidence, Item, RuleId, Severity, Source, State, plural};
use crate::label::ConfidenceClass;
use perfy_model::inventory::Snapshot;
use perfy_model::time::Timestamp;

/// Length of the stability watch.
pub const STABILITY_DAYS: i64 = 14;
/// The D5 change history covers changes this recent [P].
pub const ALERT_DAYS: i64 = 7;

const DAY_US: i64 = 86_400_000_000;

/// The value of `key` just before `at`.
pub fn value_before(
    current: Option<&Snapshot>,
    changes: &[ChangeEvent],
    key: &str,
    at: Timestamp,
) -> Option<String> {
    changes
        .iter()
        .filter(|c| c.key == key && c.at >= at)
        .min_by_key(|c| c.at)
        .map_or_else(
            || current.and_then(|s| s.get(key)).map(str::to_owned),
            |c| c.old.clone(),
        )
}

/// The latest change accepted by `select` (ties: the smallest key).
fn latest(changes: &[ChangeEvent], select: impl Fn(&ChangeEvent) -> bool) -> Option<&ChangeEvent> {
    changes
        .iter()
        .filter(|c| select(c))
        .max_by(|a, b| a.at.cmp(&b.at).then_with(|| b.key.cmp(&a.key)))
}

fn change_evidence(c: &ChangeEvent) -> Evidence {
    Evidence {
        source: Source::Change {
            key: c.key.clone(),
            at: c.at,
        },
        value: format!(
            "{} -> {}",
            c.old.as_deref().unwrap_or("(absent)"),
            c.new.as_deref().unwrap_or("(absent)")
        ),
    }
}

/// Keys `<prefix>.<i>.<name>` that exist now or in a change event.
fn indexed_keys(
    current: Option<&Snapshot>,
    changes: &[ChangeEvent],
    prefix: &str,
    name: &str,
) -> Vec<String> {
    let matches = |k: &str| {
        k.strip_prefix(prefix)
            .and_then(|r| r.strip_prefix('.'))
            .and_then(|r| r.strip_suffix(name))
            .and_then(|r| r.strip_suffix('.'))
            .is_some_and(|i| !i.is_empty() && i.bytes().all(|b| b.is_ascii_digit()))
    };
    let mut keys: Vec<String> = current
        .map(|s| s.items().iter().map(|i| i.key.as_str()).collect::<Vec<_>>())
        .unwrap_or_default()
        .into_iter()
        .chain(changes.iter().map(|c| c.key.as_str()))
        .filter(|k| matches(k))
        .map(str::to_owned)
        .collect();
    keys.sort();
    keys.dedup();
    keys
}

/// The memory profile's name on the processor's platform: XMP on Intel, EXPO otherwise (CS-C6).
fn profile_name(current: Option<&Snapshot>) -> &'static str {
    match super::rules::cpu_vendor(super::rules::Inv(current)) {
        Some(super::cpus::CpuVendor::Intel) => "XMP",
        _ => "EXPO",
    }
}

fn running(v: Option<&str>) -> bool {
    v.is_some_and(|v| v.eq_ignore_ascii_case("running") || v.eq_ignore_ascii_case("on"))
}

/// D1 post-BIOS checks after the latest BIOS change event; `None` without one.
pub fn post_bios(current: Option<&Snapshot>, changes: &[ChangeEvent]) -> Option<Item> {
    let bios = latest(changes, |c| c.key == "bios.version" || c.key == "bios.date")?;
    let at = bios.at;
    let now = |k: &str| current.and_then(|s| s.get(k)).map(str::to_owned);
    let mut item = Item::new(RuleId::D1, Check::PostBios, State::Ok, "");
    item.evidence.push(change_evidence(bios));
    let mut regressions = Vec::new();
    let mut unchecked = Vec::new();

    let (m0, m1) = (
        value_before(current, changes, "cpu.microcode", at),
        now("cpu.microcode"),
    );
    match (&m0, &m1) {
        (Some(a), Some(b)) if a != b => item.evidence.push(Evidence {
            source: Source::Inventory("cpu.microcode".to_owned()),
            value: format!("{a} before, {b} now"),
        }),
        (Some(_), Some(b)) => {
            item.evidence
                .push(Evidence::inventory("cpu.microcode", b.clone()));
            item.notes
                .push("The microcode did not change with this BIOS.".to_owned());
        }
        _ => unchecked.push("the microcode".to_owned()),
    }

    for (key, what) in [("vbs.state", "VBS"), ("hvci.state", "HVCI")] {
        let (before, after) = (value_before(current, changes, key, at), now(key));
        if before.is_none() && after.is_none() {
            unchecked.push(what.to_owned());
            continue;
        }
        item.evidence.push(Evidence::inventory(
            key,
            format!(
                "{} before, {} now",
                before.as_deref().unwrap_or("(absent)"),
                after.as_deref().unwrap_or("(absent)")
            ),
        ));
        if running(before.as_deref()) && !running(after.as_deref()) {
            regressions.push(format!(
                "{what} no longer runs: enable SVM Mode in the BIOS (VBS and HVCI need it)."
            ));
        }
    }

    let bars = indexed_keys(current, changes, "gpu", "resizable_bar");
    if bars.is_empty() {
        unchecked.push("the Resizable BAR state".to_owned());
    }
    for key in bars {
        let (before, after) = (value_before(current, changes, &key, at), now(&key));
        if before.as_deref() == Some("on") && after.as_deref() != Some("on") {
            item.evidence.push(Evidence::inventory(
                &key,
                format!("on before, {} now", after.as_deref().unwrap_or("(absent)")),
            ));
            let text = "Resizable BAR is off again: re-enable Re-Size BAR in the BIOS.".to_owned();
            if !regressions.contains(&text) {
                regressions.push(text);
            }
        }
    }

    let speeds = indexed_keys(current, changes, "memory", "configured_speed");
    if speeds.is_empty() {
        unchecked.push("the memory speed".to_owned());
    }
    for key in speeds {
        let before = value_before(current, changes, &key, at);
        let after = now(&key);
        let (Some(b), Some(a)) = (
            before.as_deref().and_then(super::value::mts),
            after.as_deref().and_then(super::value::mts),
        ) else {
            continue;
        };
        if a < b {
            item.evidence.push(Evidence::inventory(
                &key,
                format!("{b} MT/s before, {a} MT/s now"),
            ));
            let text = format!(
                "Memory runs at {a} MT/s instead of {b} MT/s: the flash reset the memory profile; re-enable {}.",
                profile_name(current)
            );
            if !regressions.contains(&text) {
                regressions.push(text);
            }
        }
    }

    item.confidence = Some(ConfidenceClass::High);
    let date = Date::of(at);
    if regressions.is_empty() {
        item.summary = format!("No regression after the BIOS change on {date}.");
    } else {
        item.state = State::Alert;
        item.severity = Severity::Warning;
        item.summary = format!(
            "{} after the BIOS change on {date}.",
            plural(regressions.len(), "setting regressed", "settings regressed")
        );
        item.actions = regressions;
    }
    if !unchecked.is_empty() {
        item.notes.push(format!(
            "Not checked (not in the inventory): {}.",
            unchecked.join(", ")
        ));
    }
    Some(item)
}

/// Whether a change starts the stability watch: a module's part number changed, or its configured speed or
/// voltage rose. A key that appears or disappears does not (a newer collector adds keys; a rollback to JEDEC
/// is the safe direction).
fn starts_watch(c: &ChangeEvent) -> bool {
    let Some(rest) = c.key.strip_prefix("memory.") else {
        return false;
    };
    let Some((index, name)) = rest.split_once('.') else {
        return false;
    };
    if index.is_empty() || !index.bytes().all(|b| b.is_ascii_digit()) {
        return false;
    }
    let (Some(old), Some(new)) = (c.old.as_deref(), c.new.as_deref()) else {
        return false;
    };
    let rose = |parse: fn(&str) -> Option<u32>| match (parse(old), parse(new)) {
        (Some(o), Some(n)) => n > o,
        _ => old != new,
    };
    match name {
        "part_number" => old != new,
        "configured_speed" => rose(super::value::mts),
        "configured_voltage" => rose(super::value::millivolts),
        _ => false,
    }
}

/// The D2 stability watch after the latest memory change that [`starts_watch`]; `None` without one.
pub fn stability_watch(
    current: Option<&Snapshot>,
    changes: &[ChangeEvent],
    system_log: Option<&[SystemLogEvent]>,
    now: Timestamp,
) -> Option<Item> {
    let change = latest(changes, starts_watch)?;
    let start = change.at;
    let end = start
        .checked_add_micros(STABILITY_DAYS.saturating_mul(DAY_US))
        .unwrap_or(start);
    let until = Date::of(start).add_days(STABILITY_DAYS);
    let mut item = Item::new(RuleId::D2, Check::StabilityWatch, State::Ok, "");
    item.evidence.push(change_evidence(change));
    item.notes.push(
        "No event is not proof of stability: non-ECC DDR5 memory errors are not reported to Windows, so the \
         stress test stays necessary."
            .to_owned(),
    );
    item.notes.push(
        "The Application log is advisory only (any user can write it) and is not used.".to_owned(),
    );
    let Some(log) = system_log else {
        item.state = State::InsufficientEvidence;
        item.missing.push(
            "System log events (WHEA-Logger 17, 18, 19, 47; Kernel-Power 41; BugCheck 1001)"
                .to_owned(),
        );
        item.summary = format!(
            "The memory configuration changed on {}; the System log is not read, so the watch cannot run.",
            Date::of(start)
        );
        return Some(item);
    };
    let mut events: Vec<&SystemLogEvent> = log
        .iter()
        .filter(|e| e.at >= start && e.at < end && e.provider.counts(e.id))
        .collect();
    events.sort();
    item.confidence = Some(ConfidenceClass::Medium);
    for e in &events {
        item.evidence.push(Evidence {
            source: Source::SystemLog(e.at),
            value: format!("{} {}", e.provider.name(), e.id),
        });
    }
    if !events.is_empty() {
        item.state = State::Alert;
        item.severity = Severity::Warning;
        item.summary = format!(
            "{} since the memory change on {}.",
            plural(
                events.len(),
                "System-log error event",
                "System-log error events"
            ),
            Date::of(start)
        );
        let now_value = current.and_then(|s| s.get(&change.key));
        if now_value != change.new.as_deref() {
            item.notes.push(format!(
                "{} is now {}: the events concern the configuration set on {}.",
                setting_name(&change.key),
                now_value.unwrap_or("(absent)"),
                Date::of(start)
            ));
        }
        item.actions = vec![
            format!(
                "Roll back the memory configuration: the CPU's official speed or JEDEC (disable {}).",
                profile_name(current)
            ),
            "Run the memory stress test again before trying a higher speed.".to_owned(),
        ];
    } else if now < end {
        item.state = State::Watching { until: Some(until) };
        item.summary = format!(
            "No System-log error since the memory change on {}; the watch runs until {until}.",
            Date::of(start)
        );
    } else {
        item.summary = format!(
            "No System-log error in the {STABILITY_DAYS} days after the memory change on {}.",
            Date::of(start)
        );
    }
    Some(item)
}

/// One regression of the X3D configuration found in the change history.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct X3dChange {
    pub event: ChangeEvent,
    /// The key was not read in a snapshot between the old and the new value.
    pub bridged: bool,
}

/// D5 change history: within the last [`ALERT_DAYS`], the power plan changed, the V-Cache service stopped, its
/// driver was removed or Game Mode was turned off, oldest first. Empty when nothing qualifies.
///
/// A key that was not read in a snapshot (`(absent)`: the agent not yet connected, LUI-08, BC-313; an SCM or
/// power query error) is no change by itself: each key's value is compared with the last value known before it,
/// across such gaps (R18-F02: `running -> (absent) -> stopped` is the service stopping), and a first value with
/// nothing known before it raises nothing.
pub fn x3d_history(changes: &[ChangeEvent], now: Timestamp) -> Vec<X3dChange> {
    const KEYS: [&str; 4] = ["power.plan", "x3d.service", "x3d.driver", "game_mode"];
    let since = now
        .checked_add_micros(ALERT_DAYS.saturating_mul(DAY_US).saturating_neg())
        .unwrap_or(now);
    let regression = |key: &str, old: &str, new: &str| match key {
        "power.plan" => old != new,
        "x3d.service" => old == "running" && new != "running",
        "x3d.driver" => !old.eq_ignore_ascii_case("absent") && new.eq_ignore_ascii_case("absent"),
        "game_mode" => old == "on" && new == "off",
        _ => false,
    };
    let mut ordered: Vec<&ChangeEvent> = changes
        .iter()
        .filter(|c| KEYS.contains(&c.key.as_str()) && c.at <= now)
        .collect();
    ordered.sort_by_key(|c| c.at);
    let mut known: std::collections::BTreeMap<&str, &str> = std::collections::BTreeMap::new();
    let mut hits: Vec<X3dChange> = Vec::new();
    for c in ordered {
        let Some(new) = c.new.as_deref() else {
            // Not read in this snapshot: the last known value stays.
            if let Some(old) = c.old.as_deref() {
                known.entry(c.key.as_str()).or_insert(old);
            }
            continue;
        };
        let (old, bridged) = match c.old.as_deref() {
            Some(old) => (Some(old), false),
            None => (known.get(c.key.as_str()).copied(), true),
        };
        if let Some(old) = old
            && c.at >= since
            && regression(&c.key, old, new)
        {
            let event = ChangeEvent {
                old: Some(old.to_owned()),
                ..c.clone()
            };
            hits.push(X3dChange { event, bridged });
        }
        known.insert(c.key.as_str(), new);
    }
    hits.sort_by(|a, b| {
        a.event
            .at
            .cmp(&b.event.at)
            .then_with(|| a.event.key.cmp(&b.event.key))
    });
    hits
}

/// Whether the current value of a watched D5 key is the good one.
fn x3d_value_is_good(key: &str, now: Option<&str>) -> bool {
    match key {
        "power.plan" => now.is_some_and(|p| {
            p.eq_ignore_ascii_case("balanced")
                || p.eq_ignore_ascii_case(super::rules::BALANCED_GUID)
        }),
        "x3d.service" => now == Some("running"),
        "x3d.driver" => now.is_some_and(|d| !d.eq_ignore_ascii_case("absent")),
        "game_mode" => now == Some("on"),
        _ => false,
    }
}

/// Merges the change history into the D5 configuration card: the evidence lists the changes and one note tells
/// each, saying whether the setting is back to the good value (`current` gives the value now of a key). The
/// card's own state and severity come from the current values only: a change that was undone is information,
/// not a warning (BC-590).
pub fn x3d_merge_history<'a>(
    item: &mut Item,
    history: &[X3dChange],
    current: impl Fn(&str) -> Option<&'a str>,
) {
    for h in history {
        let c = &h.event;
        let mut e = change_evidence(c);
        if h.bridged {
            e.value.push_str(" (not read in between)");
        }
        item.evidence.push(e);
        let back = x3d_value_is_good(&c.key, current(&c.key));
        let new = c.new.as_deref().unwrap_or("(absent)");
        let old = c.old.as_deref().unwrap_or("(absent)");
        let at = utc_minute_text(c.at);
        let (what, again, still) = match c.key.as_str() {
            "x3d.service" => (
                if new == "stopped" {
                    format!("The V-Cache service was stopped on {at}")
                } else {
                    format!("The V-Cache service left the running state on {at} (now {new})")
                },
                "is running again",
                "is still not running",
            ),
            "x3d.driver" => (
                format!("The V-Cache driver was removed on {at}"),
                "is present again",
                "is still absent",
            ),
            "game_mode" => (
                format!("Game Mode was turned off on {at}"),
                "is on again",
                "is still not on",
            ),
            _ => (
                format!("The power plan changed from {old} to {new} on {at}"),
                "is Balanced again",
                "is still not Balanced",
            ),
        };
        item.notes.push(if back {
            format!("{what} and {again}; nothing to do.")
        } else {
            format!("{what} and {still}.")
        });
    }
}

/// A watched inventory key as the user reads it (advisor.md §12.7): "The memory speed" for a module's configured
/// speed, "The setting" otherwise.
fn setting_name(key: &str) -> &'static str {
    if key.ends_with(".configured_speed") {
        "The memory speed"
    } else {
        "The setting"
    }
}

#[cfg(test)]
#[path = "watch_tests.rs"]
mod tests;
