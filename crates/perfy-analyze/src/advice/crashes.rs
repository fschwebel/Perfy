//! D15 Crashes and restarts (G-01, RD-09; docs/design/advisor.md §3 D15): the stop errors, unexpected restarts,
//! graphics driver resets and fatal hardware errors of the System log over the last
//! [`super::lookback::SYSTEM_LOG_DAYS`] days, counted per kind with the date of the last one.
//!
//! Advice only where a documented source gives the step (DEC-247): a stop error gets the steps of Microsoft's support
//! page "Troubleshooting Windows unexpected restarts and stop code errors" (support.microsoft.com, no date shown, read
//! 2026-11-22: remove new hardware, Device Manager, free space and updates, restore Windows); a fatal hardware error
//! the steps of Microsoft Learn's "Bug Check 0x124 WHEA_UNCORRECTABLE_ERROR" (2022-12-12, read 2026-11-22: "If
//! over-clocking has been enabled, try disabling it. Confirm that any cooling systems such as fans are functional. Run
//! system diagnostics to confirm that the system memory isn't defective."). Unexpected restarts and graphics driver
//! resets alone are information that states the counts: Windows logs an unexpected restart after a stop error, a power
//! cut, the power button held down or a PC that stopped responding (Microsoft Learn, "Event ID 41 The system has
//! rebooted without cleanly shutting down first", 2026-02-12), and tells them apart only in the event data, which
//! Perfy does not read; a graphics driver reset is Windows restarting a driver that stopped responding for 2 seconds
//! (Timeout Detection and Recovery; Microsoft Learn, archived, "Event ID 4101 — Display Driver Timeout Detection and
//! Recovery", 2007-12-11), whose only current user step there is an update, which Perfy does not judge (RD-10).
//!
//! States: insufficient evidence without the System log (or with a read window that runs backwards); information
//! with no event; advised (Warning) with a stop error or a fatal hardware error; information otherwise. Entries that
//! cannot be a reading (no event, times outside their day) are left out ([`super::inputs::LogDay::usable`]).

use super::date::Date;
use super::inputs::{NotRead, SystemEvent, SystemLog, Tally};
use super::lookback::SYSTEM_LOG_DAYS;
use super::{Check, Evidence, Item, RuleId, Severity, Source, State};
use crate::label::ConfidenceClass;
use perfy_model::time::Timestamp;

/// The events D15 counts, in the order its texts name them.
pub const D15_KINDS: [SystemEvent; 4] = [
    SystemEvent::StopError,
    SystemEvent::FatalHardwareError,
    SystemEvent::UnexpectedRestart,
    SystemEvent::GraphicsDriverReset,
];

const DAY_US: i64 = 86_400_000_000;

/// D15's reason for its confidence (writing rule d).
const READ_FROM_LOG: &str = "read from the Windows System log";

/// "2 stop errors", "at least 100 graphics driver resets".
fn counted(kind: SystemEvent, t: &Tally) -> String {
    let (one, many) = kind.words();
    format!(
        "{}{} {}",
        if t.exact { "" } else { "at least " },
        t.count,
        if t.count == 1 { one } else { many }
    )
}

/// "2 stop errors (the last on 2026-11-20)", "1 stop error (on 2026-11-20)"; without the date in a log of `one_day`,
/// which the sentence names (review of item 623: "1 stop error (on 2026-11-22) on 2026-11-22").
fn counted_with_date(kind: SystemEvent, t: &Tally, one_day: bool) -> String {
    let last = t.last.filter(|_| !one_day).map(Date::of);
    let when = last.map_or_else(String::new, |d| {
        if t.count == 1 && t.exact {
            format!(" (on {d})")
        } else {
            format!(" (the last on {d})")
        }
    });
    format!("{}{when}", counted(kind, t))
}

/// "a, b and c".
fn and_list(items: &[String]) -> String {
    match items {
        [] => String::new(),
        [one] => one.clone(),
        [init @ .., last] => format!("{} and {last}", init.join(", ")),
    }
}

/// Review 558-tests-2 (BC-3443): the metric of the [`NotRead`] entry of a read of the stored System log that failed
/// whole.
pub const SYSTEM_LOG_READ: &str = "system.log";

/// D15 over the System log `log` at `now` (module documentation). `unread`: the read of the stored System log failed
/// whole ([`SYSTEM_LOG_READ`]): the events are not known, and D15 says that they could not be read, never that the log
/// has not been read yet.
pub fn d15(log: Option<&SystemLog>, unread: Option<&NotRead>, now: Timestamp) -> Item {
    let mut item = Item::new(RuleId::D15, Check::DayZero, State::InsufficientEvidence, "");
    if let (None, Some(n)) = (log, unread) {
        item.missing.push(format!(
            "System log: BugCheck 1001, WHEA-Logger 18, Kernel-Power 41 and Display 4101 events (could not be read: {})",
            n.cause
        ));
        item.summary = "The System log events Perfy stored could not be read, so crashes and restarts are not known."
            .to_owned();
        return item;
    }
    let Some(log) = log.filter(|l| l.usable()) else {
        item.missing.push(
            "System log: BugCheck 1001, WHEA-Logger 18, Kernel-Power 41 and Display 4101 events (not read yet)"
                .to_owned(),
        );
        item.summary =
            "The System log has not been read yet, so crashes and restarts are not known."
                .to_owned();
        return item;
    };
    let window_start = Timestamp::from_micros(
        now.micros()
            .saturating_sub(SYSTEM_LOG_DAYS.saturating_mul(DAY_US)),
    );
    let from = log.from.max(window_start);
    let to = log.to.min(now);
    let span = super::date::days_text(from, to);
    let end = to.checked_add_micros(1).unwrap_or(to);
    let tallies: Vec<(SystemEvent, Tally)> = D15_KINDS
        .iter()
        .map(|k| (*k, log.tally(&[*k], from, end)))
        .filter(|(_, t)| t.count > 0)
        .collect();
    item.confidence = Some(ConfidenceClass::High);
    item.why = Some(READ_FROM_LOG.to_owned());
    for (k, t) in &tallies {
        item.evidence.push(Evidence {
            source: Source::SystemLog(t.last.unwrap_or(to)),
            value: format!(
                "{} {}: {}{} {span}",
                k.source(),
                k.event_id(),
                if t.exact { "" } else { "at least " },
                t.count
            ),
        });
    }
    if tallies.is_empty() {
        item.state = State::Ok;
        item.summary = format!(
            "The System log records no stop error, fatal hardware error, unexpected restart or graphics driver \
             reset {span}."
        );
        return item;
    }
    let found = |kind: SystemEvent| tallies.iter().find(|(k, _)| *k == kind).map(|(_, t)| t);
    let stops = found(SystemEvent::StopError);
    let fatal = found(SystemEvent::FatalHardwareError);
    let restarts = found(SystemEvent::UnexpectedRestart);
    let resets = found(SystemEvent::GraphicsDriverReset);
    let listed: Vec<String> = tallies
        .iter()
        .map(|(k, t)| counted_with_date(*k, t, super::date::one_day(from, to)))
        .collect();
    let why = if stops.is_some() || fatal.is_some() || restarts.is_some() {
        "Windows stopped or restarted without closing the programs, which loses their unsaved work"
    } else {
        "the graphics driver stopped responding for 2 seconds or more and Windows reset it, which makes the display \
         freeze or flicker"
    };
    item.summary = format!(
        "The System log records {} {span}: {why}.",
        and_list(&listed)
    );
    if restarts.is_some() {
        item.notes.push(
            "Windows logs an unexpected restart after a stop error, a power cut, the power button held down or a PC \
             that stopped responding (Microsoft's page on event 41); the event tells them apart only in details \
             Perfy does not read."
                .to_owned(),
        );
    }
    if resets.is_some() {
        item.notes.push(
            "A graphics driver reset is Windows restarting the graphics driver when it stops responding for 2 \
             seconds (Timeout Detection and Recovery). The reset itself names no cause, so Perfy gives no step for \
             it."
                .to_owned(),
        );
    }
    if fatal.is_some() {
        // Microsoft Learn, "Bug Check 0x124 WHEA_UNCORRECTABLE_ERROR" (2022-12-12), its Cause section.
        item.actions.push(
            "If the processor or the memory is overclocked, turn the overclock off: Microsoft's first step for a \
             fatal hardware error."
                .to_owned(),
        );
        item.actions.push(
            "Check that the fans and the processor's cooler work, as Microsoft's guidance for a fatal hardware \
             error says."
                .to_owned(),
        );
        item.actions.push(
            "Test the memory with Windows Memory Diagnostic: type mdsched in Start, then choose to restart now and \
             check for problems."
                .to_owned(),
        );
    }
    if stops.is_some() {
        // Microsoft Support, "Troubleshooting Windows unexpected restarts and stop code errors" (read 2026-11-22).
        item.actions.push(
            "If you added hardware shortly before the first stop error, shut down, remove it and see whether the \
             stop errors end: the first of Microsoft's steps for stop errors."
                .to_owned(),
        );
        item.actions.push(
            "In Device Manager, look for a device marked with an exclamation point, and update its driver or \
             uninstall it."
                .to_owned(),
        );
        item.actions.push(
            "Install the waiting updates in Settings, Windows Update, and keep 10 % to 15 % of the Windows drive \
             free."
                .to_owned(),
        );
        item.actions.push(
            "If the stop errors go on, restore Windows to a restore point from before the first one (System \
             Restore)."
                .to_owned(),
        );
    }
    if item.actions.is_empty() {
        item.state = State::Ok;
    } else {
        item.state = State::Advised;
        item.severity = Severity::Warning;
    }
    item
}

#[cfg(test)]
#[path = "crashes_tests.rs"]
mod tests;
