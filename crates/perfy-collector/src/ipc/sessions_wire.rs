//! `Sessions` (protocol 4, SESSIONS-PAGE; ipc.md §6.3, ui.md §3.4): the workload sessions of a range with their
//! summaries and the events of the range, read on the query pool from a shared view.
//!
//! - The range lies within 2000-2200 UTC and covers at most [`MAX_SESSIONS_RANGE_S`] (31 days, as a Timeline per
//!   minute); `BadRequest` otherwise, before any read.
//! - Sessions overlap the range; with a workload, only its sessions. Over [`MAX_SESSIONS`] the longest are kept
//!   (ties: the newest), ranked by the store over every row of the range, then sent by start with the count of
//!   the shorter ones left out (BC-820: a length ranking, so a long game session is never pushed out by many
//!   short builds).
//! - Events: every event row of the range, worded in English by the collector (no local time: the window places
//!   them by their `at`), ranked under [`MAX_SESSION_EVENTS`] as the Advice events are (setting and device changes
//!   and the store's own records first, then annotations, runs and marks, sleep and wake, then the newest minor
//!   changes), sent oldest first with the count left out.
//! - Resources are named by [`crate::timeline::resource_label`] (no serial number); image names, labels and
//!   annotation texts are external text the client escapes.

use super::advice_wire::{line_of, select_ranked};
use super::handlers::{Refusal, open_shared};
use super::timeline_wire::{bad, finite, fraction, internal, resource, shares};
use perfy_analyze::workload::Workload;
use perfy_model::change::ChangeTier;
use perfy_model::time::Timestamp;
use perfy_store::event::Event;
use perfy_store::labels::SessionRow;
use perfy_store::shared_open::SharedOpenBlock;
use perfy_store::view::StoreView;
use perfy_wire::advice::{EventKind, EventLine, Line, capped};
use perfy_wire::sessions::{
    MAX_PEAKS, MAX_SESSION_EVENTS, MAX_SESSIONS, MAX_SESSIONS_NOTES, Peak, SessionSummary,
    SessionsReply, SessionsRequest, StateSeconds,
};
use perfy_wire::timeline::{LabelState, MAX_SESSION_LIMITERS, NameSeconds};
use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;

/// Longest Sessions range: 31 days.
pub const MAX_SESSIONS_RANGE_S: i64 = 31 * 86_400;

/// The `Sessions` reply.
pub fn sessions(
    db: &Path,
    shared: &Arc<SharedOpenBlock>,
    req: &SessionsRequest,
) -> Result<SessionsReply, Refusal> {
    check(req)?;
    let view = open_shared(db, shared)?;
    reply(&view, req)
}

/// The range rules, checked before any read.
pub fn check(req: &SessionsRequest) -> Result<(), Refusal> {
    if req.from >= req.to {
        return Err(bad("a sessions range must end after it starts"));
    }
    if !perfy_store::query::range_is_valid(req.from, req.to) {
        return Err(bad(
            "the range must lie within 2000-01-01 and 2200-01-01 UTC",
        ));
    }
    if req.to.micros().saturating_sub(req.from.micros())
        > MAX_SESSIONS_RANGE_S.saturating_mul(1_000_000)
    {
        return Err(bad("a sessions range covers at most 31 days"));
    }
    if req
        .workload
        .is_some_and(|w| Workload::from_code(w).is_none())
    {
        return Err(bad("unknown workload code"));
    }
    Ok(())
}

fn reply(view: &StoreView, req: &SessionsRequest) -> Result<SessionsReply, Refusal> {
    let mut notes = Vec::new();
    // The longest are chosen by the store over every row of the range (Sessions review Info item).
    let workloads: Vec<u8> = match req.workload {
        Some(w) => vec![w],
        None => Workload::all().iter().map(|w| w.code()).collect(),
    };
    let ranked = view
        .longest_sessions(req.from, req.to, &workloads, MAX_SESSIONS)
        .map_err(internal)?;
    if !ranked.read.corrupt.is_empty() {
        notes.push(format!(
            "{} session row(s) could not be read",
            ranked.read.corrupt.len()
        ));
    }
    let mut rows: Vec<&SessionRow> = ranked.read.rows.iter().collect();
    rows.sort_by_key(|s| s.start);
    let seen =
        u64::try_from(rows.len().saturating_add(ranked.read.corrupt.len())).unwrap_or(u64::MAX);
    let sessions_left_out = u32::try_from(ranked.total.saturating_sub(seen)).unwrap_or(u32::MAX);
    let stored = view.events_read(req.from, req.to).map_err(internal)?;
    if stored.left_out > 0 {
        notes.push(events_note(stored.left_out));
    }
    // Item 519 (BC-3329): the rows the read refused are named, as the session rows that could not be read are.
    notes.extend(refused_events_notes(&stored));
    let (events, events_left_out) = select_ranked(
        &stored.events,
        MAX_SESSION_EVENTS,
        &|_, e, t| rank(e, t),
        session_line,
    );
    Ok(SessionsReply {
        from: req.from,
        to: req.to,
        workload: req.workload,
        sessions: rows.into_iter().map(summary).collect(),
        sessions_left_out,
        events,
        events_left_out: u32::try_from(events_left_out).unwrap_or(u32::MAX),
        notes: capped(notes, MAX_SESSIONS_NOTES),
    })
}

/// The note of an event read that reached [`perfy_store::event::MAX_EVENT_ROWS`] (shared with Advice).
pub(crate) fn events_note(left_out: u64) -> String {
    format!(
        "the range holds more than {} events: the newest were read, {left_out} older one(s) were not",
        perfy_store::event::MAX_EVENT_ROWS
    )
}

/// Item 519 (BC-3329): the notes of the event rows that an event read refused (a payload that does not decode, too
/// long or no blob; shared with Advice and Timeline), so that the list of events is not read as complete (H3-07): the
/// rows of the range, and apart the disk-full rows before it that the read looked up for an episode reaching into it,
/// each with the newest one's reason. None when the read refused none.
pub(crate) fn refused_events_notes(read: &perfy_store::event::EventRead) -> Vec<String> {
    let newest = |why: &Option<perfy_store::bytes::DecodeError>| {
        why.as_ref()
            .map_or_else(String::new, |why| format!(" (the newest: {why})"))
    };
    let mut notes = Vec::new();
    if read.refused > 0 {
        // Item 554: the window counts these rows back from the note's text (`perfy_wire::advice`).
        notes.push(perfy_wire::advice::refused_events_note(
            u64::from(read.refused),
            read.reason.as_ref().map(ToString::to_string).as_deref(),
        ));
    }
    if read.refused_before > 0 {
        notes.push(format!(
            "{} disk-full event row(s) from before the range could not be read{}: a disk-full episode that reaches \
             into the range may be missing",
            read.refused_before,
            newest(&read.reason_before)
        ));
    }
    notes
}

/// The wire summary of a stored session; values outside their ranges are dropped or clamped, never refused.
fn summary(s: &SessionRow) -> SessionSummary {
    let mut states: BTreeMap<u8, u32> = BTreeMap::new();
    for (code, n) in &s.states {
        if LabelState::from_code(*code).is_some() {
            let slot = states.entry(*code).or_default();
            *slot = slot.saturating_add(*n);
        }
    }
    let mut limiters = s.limiters.clone();
    limiters.sort_by_key(|l| std::cmp::Reverse(l.2));
    let mut peaks: Vec<&(u8, String, f64)> = s.peaks.iter().collect();
    peaks.sort_by(|a, b| fraction(b.2).total_cmp(&fraction(a.2)));
    let fps = |v: Option<f64>| finite(v).filter(|f| *f >= 0.0);
    SessionSummary {
        start: s.start,
        end: s.end.max(s.start),
        workload: s.workload,
        seconds: s.seconds,
        states: states
            .into_iter()
            .filter_map(|(code, seconds)| {
                LabelState::from_code(code).map(|state| StateSeconds { state, seconds })
            })
            .collect(),
        limiters: limiters
            .iter()
            .take(MAX_SESSION_LIMITERS)
            .map(|(k, e, n)| NameSeconds {
                name: resource(*k, e),
                seconds: *n,
            })
            .collect(),
        peaks: peaks
            .into_iter()
            .take(MAX_PEAKS)
            .map(|(k, e, v)| Peak {
                name: resource(*k, e),
                score: fraction(*v),
            })
            .collect(),
        top: shares(&s.top),
        fps_p50: fps(s.fps_p50),
        fps_p1: fps(s.fps_p1),
    }
}

/// The rank of an event under the cap: 0 setting and device changes and the store's own records (disk full,
/// clock steps, data set aside), 1 annotations, 2 runs and marks, 3 sleep and wake, 4 minor changes.
fn rank(e: &Event, tier: Option<ChangeTier>) -> u8 {
    match (e, tier) {
        (Event::InventoryChange { .. }, Some(ChangeTier::Minor)) => 4,
        (Event::Suspend { .. } | Event::Resume { .. }, _) => 3,
        (Event::Mark { .. }, _) => 2,
        (Event::Annotation { .. }, _) => 1,
        _ => 0,
    }
}

/// A duration in words: "45 s", "12 min", "2 h 05 min", "3 d 4 h". Item 387 (BC-3120): each unit is rounded, not
/// cut, and the form is chosen after rounding ("13 min" for 779 s, "1 h 00 min" for 3,590 s, "1 d 0 h" for 86,370 s).
pub(crate) fn span(us: u64) -> String {
    let s = us.saturating_add(500_000) / 1_000_000;
    if s < 60 {
        return format!("{s} s");
    }
    let minutes = s.saturating_add(30) / 60;
    if minutes < 60 {
        return format!("{minutes} min");
    }
    if minutes < 24 * 60 {
        return format!("{} h {:02} min", minutes / 60, minutes % 60);
    }
    let hours = s.saturating_add(1_800) / 3_600;
    format!("{} d {} h", hours / 24, hours % 24)
}

fn event(at: Timestamp, kind: EventKind, text: &str) -> Option<EventLine> {
    Some(EventLine {
        at,
        kind,
        text: Line::cut(text),
    })
}

/// The line of any stored event: the Advice lines for changes, annotations and runs, and the Sessions-only kinds
/// for the rest.
fn session_line(e: &Event) -> Option<EventLine> {
    match e {
        Event::InventoryChange { .. } | Event::Annotation { .. } => line_of(e),
        Event::Mark { run: Some(_), .. } => line_of(e),
        Event::Mark {
            ts, stop, label, ..
        } => event(
            *ts,
            EventKind::Mark,
            &format!("{}: {label}", if *stop { "stop" } else { "start" }),
        ),
        Event::Suspend { ts } => event(*ts, EventKind::Sleep, "the PC went to sleep"),
        Event::Resume { ts, assumed, .. } => event(
            *ts,
            EventKind::Wake,
            if *assumed {
                "the PC woke up (no wake-up notice arrived; the collector assumed it)"
            } else {
                "the PC woke up"
            },
        ),
        Event::TimeStep {
            ts,
            group,
            delta_us,
        } => {
            let by = span(delta_us.unsigned_abs());
            let text = match (group, *delta_us >= 0) {
                (None, true) => format!("the clock moved forward by {by}"),
                (None, false) => format!("the clock moved back by {by}"),
                (Some(_), _) => format!(
                    "a sample time went back by {by}; samples were refused until the clock caught up"
                ),
            };
            event(*ts, EventKind::ClockStep, &text)
        }
        Event::DiskFull {
            ts,
            until,
            dropped_frames,
        } => event(
            *ts,
            EventKind::DiskFull,
            &format!(
                "the disk was full for {}; {dropped_frames} frame(s) of samples were dropped",
                span(u64::try_from(until.micros().saturating_sub(ts.micros())).unwrap_or(0))
            ),
        ),
        Event::Quarantine { ts, .. } => event(
            *ts,
            EventKind::SetAside,
            "a stored block that could not be read was set aside",
        ),
        // #87, #88 (protocol 7): what changed, never the caller's SID. A change the collector recorded on its own
        // (items 189 and 192, `host::recording_record`) says why instead of naming Settings: a start for a rejected
        // or missing file, a stop for a file that says stopped without naming who stopped it.
        Event::RecordingChange { ts, on, sid } => event(
            *ts,
            EventKind::RecordingChange,
            match (*on, crate::settings_control::recorded_by_collector(sid)) {
                (true, true) => {
                    "recording was restarted by the collector: the settings file was rejected or missing, so \
                     the defaults apply"
                }
                (true, false) => "recording was restarted from Settings",
                (false, true) => {
                    "recording was stopped by the collector: the settings file says recording is stopped"
                }
                (false, false) => "recording was stopped from Settings",
            },
        ),
        // 208b: a history change the collector recorded at start (`host::retention_record`: the store had missed
        // the change the settings file holds) says so instead of reading as a reader's change.
        Event::RetentionChange { ts, old, new, sid } => event(
            *ts,
            EventKind::RetentionChange,
            &if crate::settings_control::recorded_by_collector(sid) {
                format!(
                    "the collector recorded the history size change from {} to {} that the settings file holds \
                     and the store had missed",
                    choice_name(*old),
                    choice_name(*new)
                )
            } else {
                format!(
                    "the history size was changed from {} to {}",
                    choice_name(*old),
                    choice_name(*new)
                )
            },
        ),
    }
}

/// The Settings wording of a stored history size code (`perfy_model::retention::Choice`); a code this build does
/// not know is named by its number.
pub(crate) fn choice_name(code: u8) -> String {
    use perfy_model::retention::Choice;
    match Choice::from_code(code) {
        Some(Choice::OneDay) => "1 day".to_owned(),
        Some(Choice::OneWeek) => "1 week".to_owned(),
        Some(Choice::OneMonth) => "1 month".to_owned(),
        Some(Choice::OneYear) => "1 year".to_owned(),
        Some(Choice::TwoYears) => "2 years".to_owned(),
        Some(Choice::KeepSummaries) => "1 year + summaries forever".to_owned(),
        Some(Choice::KeepEverything) => "Everything forever".to_owned(),
        None => format!("choice {code}"),
    }
}

#[cfg(test)]
#[path = "sessions_wire_tests.rs"]
mod tests;
