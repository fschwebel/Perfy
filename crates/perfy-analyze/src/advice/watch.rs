//! Checks over inventory change events (`InventoryChange`, kind 6): the post-BIOS checks of D1, the 14-day
//! stability watch after a memory change (D2, advisor.md §5) and the D5 change history.
//!
//! The value a key had before a change event is the `old` value of the earliest change of that key at or
//! after the event; with no such change, the key had its current value. The checks that compare one device at two
//! times (a GPU's Resizable BAR, a module's speed, part number or voltage) pair the devices of the two times by
//! identity ([`super::devices`], #85), not by inventory index.

use super::date::{Date, utc_minute_text, utc_text};
use super::devices::{self, Device, Family, When};
use super::inputs::{ChangeEvent, LogDay, SystemLog, WATCHED_EVENTS};
use super::lookback::{ALERT_DAYS, STABILITY_DAYS};
use super::{Check, Evidence, Item, RuleId, Severity, Source, State, plural};
use crate::label::ConfidenceClass;
use perfy_model::inventory::Snapshot;
use perfy_model::time::Timestamp;
use std::collections::BTreeSet;
use std::ops::ControlFlow;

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

/// The memory profile's name on the platform (CS-C6, #113): XMP on Intel, EXPO on AM5, XMP or DOCP on AM4; `None`
/// when the inventory tells neither ([`super::rules::memory_profile`]).
fn profile_name(current: Option<&Snapshot>) -> Option<&'static str> {
    super::rules::memory_profile(super::rules::Inv(current)).map(super::rules::MemoryProfile::name)
}

fn running(v: Option<&str>) -> bool {
    v.is_some_and(|v| v.eq_ignore_ascii_case("running") || v.eq_ignore_ascii_case("on"))
}

/// A GPU as the texts name it: its name in the snapshot it was read from (`gpu.<i>.name`; for a GPU listed before
/// the change only, the earlier one; LV-08, BC-2858), else its PCI ids, else its index.
fn gpu_name(d: &Device) -> String {
    d.fields
        .iter()
        .find(|(f, v)| *f == "name" && !v.trim().is_empty())
        .map(|(_, v)| v.clone())
        .or_else(|| d.id.clone())
        .unwrap_or_else(|| d.index.clone())
}

/// A memory module as the texts name it, by its slot as D9 does ("in DIMMA2 (P0 CHANNEL A)"), else by its index.
fn module_name(modules: &Family<'_>, d: &Device, when: When) -> String {
    match (
        modules.value(&d.index, "locator", when),
        modules.value(&d.index, "bank", when),
    ) {
        (Some(l), Some(b)) => format!("in {l} ({b})"),
        (Some(l), None) => format!("in {l}"),
        _ => d.index.clone(),
    }
}

/// The index a device had before, when it moved (" (as gpu.1)"); empty when it kept its index.
fn moved(before: &Device, now: &Device, family: &str) -> String {
    if before.index == now.index {
        String::new()
    } else {
        format!(" (as {family}.{})", before.index)
    }
}

/// The note on the devices listed before the BIOS change and not now (#85): they are not compared.
fn gone_note(names: &[String], one: &str, many: &str) -> Option<String> {
    match names {
        [] => None,
        [name] => Some(format!(
            "The {one} {name} was listed before the BIOS change and is not listed now; it was not compared."
        )),
        _ => Some(format!(
            "The {many} {} were listed before the BIOS change and are not listed now; they were not compared.",
            devices::and_list(names)
        )),
    }
}

/// D1 post-BIOS checks after the latest BIOS change event; `None` without one.
/// 250 (DEC-207): days after the BIOS change the post-BIOS check stays shown.
pub const POST_BIOS_DAYS: i64 = 14;

pub fn post_bios(
    current: Option<&Snapshot>,
    changes: &[ChangeEvent],
    now: Timestamp,
) -> Option<Item> {
    let bios = latest(changes, |c| c.key == "bios.version" || c.key == "bios.date")?;
    let at = bios.at;
    // 250 (AR-11): a time-bound check expires after its window.
    if now.micros_since(at) > POST_BIOS_DAYS.saturating_mul(DAY_US) {
        return None;
    }
    let now = |k: &str| current.and_then(|s| s.get(k)).map(str::to_owned);
    let mut item = Item::new(RuleId::D1, Check::PostBios, State::Ok, "");
    item.evidence.push(change_evidence(bios));
    let mut regressions = Vec::new();
    // 382/T1-20: the settings that regressed, counted in the summary apart from the steps (one step can cover two).
    let mut regressed: Vec<&str> = Vec::new();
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

    // 382/T1-04 (BC-3080): the virtualization setting of the processor's vendor, and one step for both features.
    let mut stopped = Vec::new();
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
            stopped.push(what);
            regressed.push(what);
        }
    }
    if !stopped.is_empty() {
        let setting = super::rules::virtualization_setting(super::rules::Inv(current));
        regressions.push(match stopped.as_slice() {
            ["VBS"] => format!(
                "Virtualization-based security (VBS) no longer runs: turn {setting} on in the BIOS, which it needs, and \
                 check that Secure Boot is still on."
            ),
            ["HVCI"] => format!(
                "Memory integrity (HVCI) no longer runs: turn {setting} on in the BIOS, which it needs, and check that \
                 Secure Boot is still on."
            ),
            _ => format!(
                "Virtualization-based security (VBS) and Memory integrity (HVCI) no longer run: turn {setting} on in the \
                 BIOS, which they need, and check that Secure Boot is still on."
            ),
        });
    }

    // Each GPU is compared with itself, paired by identity (#85): a GPU listed before the change and not now (the
    // integrated GPU turned off, which moves the discrete GPU down one index) is not compared, and only a state
    // read as off now is a regression.
    if indexed_keys(current, changes, "gpu", "resizable_bar").is_empty() {
        unchecked.push("the Resizable BAR state".to_owned());
    }
    let gpus = Family::new("gpu", current, changes);
    let (gpus_then, gpus_now) = (gpus.devices(When::Before(at)), gpus.devices(When::Now));
    let mut gone = Vec::new();
    // 250: the integrated GPU that the flash turned off is a candidate regression (the BIOS defaults can disable
    // it), at medium confidence: Perfy cannot tell a reset from a choice.
    let mut igpu_gone = Vec::new();
    for p in devices::pairs(&gpus_then, &gpus_now) {
        let (b, n) = match (p.before, p.after) {
            (Some(b), Some(n)) => (b, n),
            (Some(b), None) => {
                if gpus.value(&b.index, "kind", When::Before(at)) == Some("integrated") {
                    igpu_gone.push(gpu_name(b));
                } else {
                    gone.push(gpu_name(b));
                }
                continue;
            }
            _ => continue,
        };
        let before = gpus.value(&b.index, "resizable_bar", When::Before(at));
        let after = gpus.value(&n.index, "resizable_bar", When::Now);
        if before != Some("on") || after == Some("on") {
            continue;
        }
        if after != Some("off") {
            item.notes.push(format!(
                "The Resizable BAR state of the graphics adapter {} is not known now; it was not compared.",
                gpu_name(n)
            ));
            continue;
        }
        item.evidence.push(Evidence::inventory(
            &gpus.key(&n.index, "resizable_bar"),
            format!("on before{}, off now", moved(b, n, "gpu")),
        ));
        // 382/T1-21: the BIOS defaults can also turn Above 4G Decoding off and CSM on, and many BIOSes hide Re-Size BAR
        // until Above 4G Decoding is on. BC-3139: Resizable BAR's own last step turns it off when a game runs worse
        // with it, so that choice is the step's condition.
        let text = "Resizable BAR is off again: unless you turned it off because a game ran worse with it, turn Above \
                    4G Decoding and Re-Size BAR on and CSM off in the BIOS."
            .to_owned();
        if !regressions.contains(&text) {
            regressions.push(text);
            regressed.push("the Resizable BAR state");
        }
    }
    item.notes
        .extend(gone_note(&gone, "graphics adapter", "graphics adapters"));

    if indexed_keys(current, changes, "memory", "configured_speed").is_empty() {
        unchecked.push("the memory speed".to_owned());
    }
    let modules = Family::new("memory", current, changes);
    let (modules_then, modules_now) = (
        modules.devices(When::Before(at)),
        modules.devices(When::Now),
    );
    let mut gone = Vec::new();
    for p in devices::pairs(&modules_then, &modules_now) {
        let (b, n) = match (p.before, p.after) {
            // N4-AFX-05: two modules without a slot label that only their index paired, whose part number,
            // manufacturer, size or type differs, are two modules: the one before is gone, not compared.
            (Some(b), Some(n)) if !devices::index_pair_differs(b, n) => (b, n),
            (Some(b), _) => {
                gone.push(module_name(&modules, b, When::Before(at)));
                continue;
            }
            _ => continue,
        };
        let speed = |d: &Device, when| {
            modules
                .value(&d.index, "configured_speed", when)
                .and_then(super::value::mts)
        };
        let (Some(was), Some(is)) = (speed(b, When::Before(at)), speed(n, When::Now)) else {
            continue;
        };
        if is < was {
            item.evidence.push(Evidence::inventory(
                &modules.key(&n.index, "configured_speed"),
                format!("{was} MT/s before{}, {is} MT/s now", moved(b, n, "memory")),
            ));
            // BC-3139: the SoC voltage item, the stability watch and D2's rollback lower the speed on purpose, so the
            // flash is a possible cause, and keeping the lower speed is the step's condition.
            let text = format!(
                "Memory runs at {is} MT/s instead of {was} MT/s: the flash may have reset the memory profile. Unless \
                 you lowered the speed on purpose, re-enable {}.",
                profile_name(current).unwrap_or("it")
            );
            if !regressions.contains(&text) {
                regressions.push(text);
            }
            if !regressed.contains(&"the memory speed") {
                regressed.push("the memory speed");
            }
        }
    }
    item.notes
        .extend(gone_note(&gone, "memory module", "memory modules"));

    item.confidence = Some(ConfidenceClass::High);
    item.why = Some(
        "the values before and after the change come from the inventory Perfy stored at each change".to_owned(),
    );
    if !igpu_gone.is_empty() {
        item.confidence = Some(ConfidenceClass::Medium);
        item.why = Some(
            "the values before and after the change come from the inventory Perfy stored at each change; whether \
             the integrated graphics were turned off on purpose is not known"
                .to_owned(),
        );
        // REL-F23 (BC-3139): Integrated graphics memory (D12) advises turning them off when no screen uses the board's
        // video outputs, so the condition names that advice.
        regressions.push(format!(
            "The integrated graphics ({}) are no longer listed: if you did not turn them off on purpose, as \
             Integrated graphics memory advises when no screen is connected to the board's video outputs, turn them \
             on again in the BIOS (often called Integrated Graphics or IGD).",
            igpu_gone.join(", ")
        ));
    }
    let date = Date::of(at);
    // 250 (AR-11): what was compared and what was not, named in the summary; 382/T1-20: the integrated graphics when
    // one was listed before the change.
    let igpu_before = gpus_then
        .iter()
        .any(|d| gpus.value(&d.index, "kind", When::Before(at)) == Some("integrated"));
    let all = [
        "the microcode",
        "VBS",
        "HVCI",
        "the Resizable BAR state",
        "the memory speed",
        "the integrated graphics",
    ];
    let compared: Vec<&str> = all
        .iter()
        .copied()
        .filter(|w| !unchecked.iter().any(|u| u == w))
        .filter(|w| *w != "the integrated graphics" || igpu_before)
        .collect();
    let scope = if compared.is_empty() {
        " Nothing could be compared.".to_owned()
    } else {
        format!(" Compared: {}.", compared.join(", "))
    };
    if regressions.is_empty() {
        item.summary = format!("No regression after the BIOS change on {date}.{scope}");
    } else {
        // D-03 (2026-11-22): integrated graphics no longer listed, with no regressed setting, are information with
        // their step: Perfy cannot tell a reset from a choice, and an alert would show for POST_BIOS_DAYS days.
        if !regressed.is_empty() {
            item.state = State::Alert;
            item.severity = Severity::Warning;
        }
        // 382/T1-20: integrated graphics no longer listed may be a choice: told apart from a regressed setting.
        let igpu = "the integrated graphics are no longer listed";
        item.summary = match (regressed.len(), igpu_gone.is_empty()) {
            // REL-F23: turned off as Integrated graphics memory advises, or by the flash; Perfy cannot tell which.
            (0, _) => format!(
                "The integrated graphics are no longer listed after the BIOS change on {date}: they were turned off \
                 on purpose, as Integrated graphics memory advises when no screen uses them, or by the flash.{scope}"
            ),
            (n, true) => format!(
                "{} after the BIOS change on {date}.{scope}",
                plural(n, "setting regressed", "settings regressed")
            ),
            (n, false) => format!(
                "{} after the BIOS change on {date}, and {igpu}.{scope}",
                plural(n, "setting regressed", "settings regressed")
            ),
        };
        item.actions = regressions;
    }
    if !unchecked.is_empty() {
        item.notes.push(format!(
            "Not compared (not in the inventory): {}.",
            unchecked.join(", ")
        ));
    }
    item.notes.push(format!(
        "This check is shown for {POST_BIOS_DAYS} days after the BIOS change."
    ));
    Some(item)
}

/// Whether a change starts the stability watch: a module's part number changed, or its configured speed or
/// voltage rose. A key that appears or disappears does not (a newer collector adds keys; a rollback to JEDEC
/// is the safe direction), nor does a part number that reads a firmware placeholder on one side
/// ([`devices::placeholder`]: "Unknown" is no part number, so it is a key not read; N4-AFX-01, BC-08).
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
        "part_number" => old != new && !devices::placeholder(old) && !devices::placeholder(new),
        "configured_speed" => rose(super::value::mts),
        "configured_voltage" => rose(super::value::millivolts),
        _ => false,
    }
}

/// The memory change that starts the stability watch.
struct WatchStart {
    at: Timestamp,
    evidence: Evidence,
    /// The key of the changed field at the slot's index after the change, and the value set then.
    key: String,
    new: Option<String>,
    /// The slot's index now; `None` when it is not listed now.
    index_now: Option<String>,
    field: String,
}

/// The latest memory change that starts the watch: at the newest time of a `memory.<i>` change at which a module
/// of the same slot ([`devices::pairs`] by `locator` and `bank`) got another part number or a higher configured
/// speed or voltage ([`starts_watch`]; ties: the smallest key). A slot that kept its index cites its own change
/// event; one that moved (a module removed from an earlier slot) is compared at its old and its new index, so the
/// shift of the later modules starts no watch by itself (#85, BC-04). Only a time with a change that starts the watch
/// at its own index, or with a slot label that changed (modules that moved), can start it, so the other times are
/// not paired (N4-ANL-05: a field that flaps adds no work per change). The module lists of each of these times are
/// built once, from those of the newer time visited before ([`Family::newest_first`]), and a module that kept its
/// index is looked at only at a time with a change that starts the watch (N4-DSR-D-02: a slot label that flaps
/// costs a few steps per change, not a reading of every module).
fn watch_start(current: Option<&Snapshot>, changes: &[ChangeEvent]) -> Option<WatchStart> {
    const FIELDS: [&str; 3] = ["configured_speed", "configured_voltage", "part_number"];
    let modules = Family::new("memory", current, changes);
    // The times with a change that starts the watch at its own index, and those with one or a slot label change.
    let mut own: BTreeSet<Timestamp> = BTreeSet::new();
    let mut candidates: Vec<Timestamp> = Vec::new();
    for c in changes {
        let starts = starts_watch(c);
        if starts {
            own.insert(c.at);
        }
        if starts
            || modules
                .field_of(&c.key)
                .is_some_and(|f| f == "locator" || f == "bank")
        {
            candidates.push(c.at);
        }
    }
    let now = modules.devices(When::Now);
    modules.newest_first(&candidates, |t, then, after| {
        let mut found: Option<WatchStart> = None;
        for p in devices::pairs(then, after) {
            let (Some(b), Some(a)) = (p.before, p.after) else {
                continue;
            };
            // A module that kept its index starts the watch only with a change of its own at `t`.
            if b.index == a.index && !own.contains(&t) {
                continue;
            }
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
                let index_now = devices::pairs(after, &now)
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
        match found {
            Some(start) => ControlFlow::Break(start),
            None => ControlFlow::Continue(()),
        }
    })
}

/// The D2 stability watch after the latest memory change that starts it ([`watch_start`]); `None` without one.
///
/// G-01 (REL-F10, item 409): its input is the System log as the collector stored it, per UTC day and kind
/// ([`SystemLog`]): the events of [`super::inputs::WATCHED_EVENTS`] from the change to the end of the watch. On the
/// day of the change, an event counts when the first or the last of that day is after it (a lower bound, "at least");
/// a day at the store's cap counts as at least its count.
pub fn stability_watch(
    current: Option<&Snapshot>,
    changes: &[ChangeEvent],
    system_log: Option<&SystemLog>,
    now: Timestamp,
) -> Option<Item> {
    let change = watch_start(current, changes)?;
    let start = change.at;
    let end = start
        .checked_add_micros(STABILITY_DAYS.saturating_mul(DAY_US))
        .unwrap_or(start);
    let until = Date::of(start).add_days(STABILITY_DAYS);
    let mut item = Item::new(RuleId::D2, Check::StabilityWatch, State::Ok, "");
    item.evidence.push(change.evidence);
    // 382/T1-29: no double negative; DDR4 platforms are watched too.
    item.notes.push(
        "The absence of error events does not prove stability: errors in non-ECC memory are not reported to \
         Windows, so the stress test is still needed."
            .to_owned(),
    );
    item.notes
        .push("Perfy does not use the Application log: any program can write to it.".to_owned());
    // 250 (AR-11, DEC-207): a watch without its data source is not shown (D2's step names the events to look for
    // instead, H1-08). A read window that runs backwards is no source.
    let log = system_log.filter(|l| l.usable())?;
    let mut found: Vec<(&LogDay, u64, bool, Timestamp)> =
        log.in_span(&WATCHED_EVENTS, start, end).collect();
    found.sort_by_key(|(d, ..)| (d.day, d.kind));
    item.confidence = Some(ConfidenceClass::Medium);
    item.why = Some(
        "the System log is read, but non-ECC memory errors are not reported to Windows".to_owned(),
    );
    let (mut count, mut exact) = (0u64, true);
    for (d, n, whole, last) in &found {
        count = count.saturating_add(*n);
        exact &= *whole;
        item.evidence.push(Evidence {
            source: Source::SystemLog(*last),
            value: format!(
                "{} {}: {}{n} on {}",
                d.kind.source(),
                d.kind.event_id(),
                if *whole { "" } else { "at least " },
                Date::of(d.day)
            ),
        });
    }
    // G-01: the log read after the change, or not read in recent days, is said; events outside the read are not known.
    if log.from > start {
        item.notes.push(format!(
            "The System log was read from {} only: events between the change and that day are not known.",
            Date::of(log.from)
        ));
    }
    if log
        .to
        .checked_add_micros(DAY_US)
        .is_some_and(|fresh| fresh < now.min(end))
    {
        item.notes.push(format!(
            "The System log was last read on {}: later events are not known yet.",
            Date::of(log.to)
        ));
    }
    if count > 0 {
        item.state = State::Alert;
        item.severity = Severity::Warning;
        let events = usize::try_from(count).unwrap_or(usize::MAX);
        item.summary = format!(
            "{}{} since the memory change on {}.",
            if exact { "" } else { "At least " },
            plural(events, "System-log error event", "System-log error events"),
            Date::of(start)
        );
        // The slot's value now, at its index now (#85).
        let now_value = change
            .index_now
            .as_deref()
            .and_then(|i| current.and_then(|s| s.get(&format!("memory.{i}.{}", change.field))));
        if now_value != change.new.as_deref() {
            item.notes.push(format!(
                "{} is now {}: the events concern the configuration set on {}.",
                setting_name(&change.key),
                now_value.unwrap_or("(absent)"),
                Date::of(start)
            ));
        }
        // 382/T1-30: a speed already lowered since the change is kept, not rolled back again.
        let lowered = change.field == "configured_speed"
            && match (
                now_value.and_then(super::value::mts),
                change.new.as_deref().and_then(super::value::mts),
            ) {
                (Some(is), Some(set)) => is < set,
                _ => false,
            };
        item.actions = vec![
            match now_value.filter(|_| lowered) {
                Some(speed) => format!(
                    "Keep the memory at {speed} or at the CPU's official speed until a stress test passes at a \
                     higher speed."
                ),
                None => format!(
                    "Roll back the memory configuration: the CPU's official speed or JEDEC (disable {}).",
                    profile_name(current).unwrap_or("the memory profile")
                ),
            },
            "Run the memory stress test again before trying a higher speed.".to_owned(),
        ];
    } else if now < end {
        item.state = State::Watching { until: Some(until) };
        // 432 (BC-3236): a log read only after the change says from when it was read, not "since the change".
        item.summary = if log.from > start {
            format!(
                "No System-log error since the log was read from {}, after the memory change on {}; the watch runs \
                 until {until}.",
                Date::of(log.from),
                Date::of(start)
            )
        } else {
            format!(
                "No System-log error since the memory change on {}; the watch runs until {until}.",
                Date::of(start)
            )
        };
    } else {
        // 250 (DEC-207): a time-bound check expires after its window when it found nothing.
        return None;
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

/// D5 change history: within the last [`ALERT_DAYS`], the power plan left Balanced, the V-Cache service stopped, its
/// driver was removed or Game Mode was turned off, oldest first: only changes away from the good value (D-05,
/// 2026-11-22: a change of the plan to Balanced is a fix, as a service started again is). Empty when nothing
/// qualifies.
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
        "power.plan" => x3d_value_is_good(key, Some(old)) && !x3d_value_is_good(key, Some(new)),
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
                    // 382/T1-49: the value set at that change, not the one now.
                    format!("The V-Cache service left the running state on {at} (it became {new})")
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
            // D-05: only a change away from Balanced is listed, so the plan was Balanced before it.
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
/// speed, "The memory voltage" and "The module's part number" for the other fields that start the watch
/// (382/T1-30: a part number is not a setting).
fn setting_name(key: &str) -> &'static str {
    if key.ends_with(".configured_speed") {
        "The memory speed"
    } else if key.ends_with(".configured_voltage") {
        "The memory voltage"
    } else if key.ends_with(".part_number") {
        "The module's part number"
    } else {
        "The setting"
    }
}

#[cfg(test)]
#[path = "watch_tests.rs"]
mod tests;
