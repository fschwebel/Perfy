//! The limiter shares of the first History view, "What limited my machine?" (H2-18): the charts of that view plot the
//! classifier's nine pressure scores, which are not loads and answer the question only to someone who knows the
//! classifier. Above them the page says it in words, in one line (item 296), from the Timeline's runs of the range
//! shown: "Limited by, over the range shown: GPU 62 %, CPU (all cores) 20 %, ... over 2 h 08 min of activity", over
//! the seconds that were not idle; what it leaves out and what the scores are in its hover text.
//!
//! The runs are those of the range the page shares with Bottlenecks, read from the window's Timeline cache (item 297,
//! `timeline::cache`): the range as both pages ask it (`HistoryState::timeline_range`), its last 31 days at most (the
//! most the service answers, SD9), per second up to 6 hours, else per minute, without a workload filter; Bottlenecks
//! showing the same range asks the same key, so that the service is asked once. They are asked on that view or while
//! the page has the lanes item (item 298), which reads them through [`HistoryState::timeline_runs`] and
//! [`HistoryState::timeline_error`] only. An answer for another range stays on the page until the new one arrives. No
//! answer, an error or a store without runs give a short notice and the charts below go on.

use super::HistoryState;
use crate::ui::app::App;
use crate::ui::device_names::DeviceNames;
use crate::ui::format::{FormatProfile, with_unit};
use crate::ui::pages::timeline::{self, cache, share_key, state_of};
use crate::ui::source::SourceError;
use crate::ui::widgets;
use perfy_analyze::label::State;
use perfy_model::time::Timestamp;
use perfy_wire::timeline::TimelineReply;

/// The index of the view in the View row's options (0 is the Overview).
const VIEW: usize = 1;

/// The most limiters listed.
const MAX_ROWS: usize = 6;

type Range = (Timestamp, Timestamp);

/// The latest answer read from the window's Timeline cache, with the range it was asked for.
#[derive(Debug, Clone, Default)]
pub(super) struct Limiters {
    answer: Option<(Range, Result<std::sync::Arc<TimelineReply>, SourceError>)>,
}

impl HistoryState {
    /// The Timeline runs of the page range (the seam of item 298's context lanes): the range the latest answer was
    /// asked for (the page range's last 31 days at most) and the answer, kept while a newer range is asked; `None`
    /// before an answer and after an error.
    pub(crate) fn timeline_runs(&self) -> Option<((Timestamp, Timestamp), &TimelineReply)> {
        match &self.limiters.answer {
            Some((range, Ok(reply))) => Some((*range, reply)),
            _ => None,
        }
    }

    /// Why the latest Timeline request of Measurements failed, if it did (item 298).
    pub(crate) fn timeline_error(&self) -> Option<&SourceError> {
        match &self.limiters.answer {
            Some((_, Err(e))) => Some(e),
            _ => None,
        }
    }
}

/// Asks the runs of the page range of the window's Timeline cache, unless it holds them or a request of them is in
/// flight, while the page has the lanes item (item 298, any view) or the View row is on "What limited my machine?",
/// and keeps the latest answer for the page ([`HistoryState::timeline_runs`]). Not during a burst of wheel steps,
/// whose range is queried once it settles.
pub(super) fn request(app: &mut App) {
    let lanes = app.history.charts.iter().any(super::Chart::is_lanes);
    if !lanes && app.history.current_view(&app.model) != Some(VIEW) {
        return;
    }
    if app.history.wheel_until.is_some() {
        return;
    }
    let range = app.history.timeline_range(app.range_end());
    let key = timeline::runs_key(range, None, None);
    cache::ask(app, key);
    if let Some(answer) = app.timelines.answer(&key) {
        app.history.limiters.answer = Some((key.range(), answer.clone()));
    }
}

/// The seconds of each limiter or state over the runs of `reply`, idle seconds left out, the largest first, with the
/// total of the seconds counted.
pub fn shares(reply: &TimelineReply, devices: &DeviceNames) -> (Vec<(String, u64)>, u64) {
    let mut rows: Vec<(String, u64)> = Vec::new();
    let mut total = 0u64;
    for run in &reply.runs {
        if state_of(run.state) == State::Idle {
            continue;
        }
        let seconds = u64::from(run.seconds);
        total = total.saturating_add(seconds);
        let (text, _) = share_key(run, devices);
        match rows.iter_mut().find(|(t, _)| *t == text) {
            Some((_, s)) => *s = s.saturating_add(seconds),
            None => rows.push((text, seconds)),
        }
    }
    rows.sort_by_key(|(_, s)| std::cmp::Reverse(*s));
    (rows, total)
}

/// The start of the shares' line, which says what it counts.
pub const HEAD: &str = "Limited by, over the range shown";

/// The start of the shares' line over a range longer than the 31 days the service answers (SD9).
pub const HEAD_LAST: &str = "Limited by, over the last 31 days of the range shown";

/// The node of the shares' line.
pub const NAME: &str = "Measurements limiter shares";

/// The shares in one line (item 296), after `head` ([`HEAD`] or [`HEAD_LAST`]): "Limited by, over the range shown: CPU
/// (all cores) 60 %, CPU (single thread) 30 %, Not limited 10 % over 1 min 40 s of activity": a limiter by its
/// resource's name (the line starts with "Limited by"), the other states by theirs, the largest share first, at most
/// [`MAX_ROWS`] of them; a share that rounds to 0 % is left out. Before, each share was a line of its own under a
/// heading, up to ten lines.
pub fn line(
    profile: &FormatProfile,
    reply: &TimelineReply,
    devices: &DeviceNames,
    head: &str,
) -> String {
    let (rows, total) = shares(reply, devices);
    if total == 0 {
        return format!("{head}: no limited or unconstrained second");
    }
    let parts: Vec<String> = rows
        .iter()
        .filter(|(_, s)| *s as f64 / total as f64 * 100.0 >= 0.5)
        .take(MAX_ROWS)
        .map(|(text, s)| {
            format!(
                "{} {}",
                text.strip_prefix("Limited by ").unwrap_or(text),
                with_unit(&profile.number(*s as f64 / total as f64 * 100.0, 0), "%")
            )
        })
        .collect();
    format!(
        "{head}: {} over {} of activity",
        parts.join(", "),
        profile.duration(total as f64)
    )
}

/// The hover text of the shares' line: what it leaves out (idle seconds, and the runs the service left out of its
/// answer) and what the scores of the view's chart are.
pub fn notes(reply: Option<&TimelineReply>) -> String {
    let mut out = vec!["Idle seconds are left out.".to_owned()];
    if let Some(r) = reply.filter(|r| r.runs_left_out > 0) {
        out.push(format!(
            "The service left out {} runs of the range: they are not counted.",
            r.runs_left_out
        ));
    }
    out.push(SCORES_NOTE.to_owned());
    out.join("\n")
}

/// What the scores below mean, one line.
const SCORES_NOTE: &str = "The chart shows how close each resource came to its limit, from 0 (unused) to 1 (at its limit). It is not a load.";

/// Draws the shares in words, only while the View row is on "What limited my machine?" (the runs are asked by
/// [`request`]). `range` is the range shown: longer than 31 days, the line says it counts its last 31 days (SD9).
pub(super) fn show(ui: &mut eframe::egui::Ui, app: &mut App, range: Range) {
    if app.history.current_view(&app.model) != Some(VIEW) {
        return;
    }
    // Item 296: one line, cut to the page's width (the whole text in its node and hover text), its notes on hover.
    let devices = app.model.device_names();
    let l = &app.history.limiters;
    let head = if timeline::asked_part(range).1 {
        HEAD_LAST
    } else {
        HEAD
    };
    // The runs through the page's one accessor (item 297), which the context lanes read too.
    let (text, reply) = match (app.history.timeline_runs(), &l.answer) {
        (Some((_, reply)), _) => (line(&app.profile, reply, &devices, head), Some(reply)),
        (None, Some((_, Err(e)))) => (format!("{head}: not available, {}", e.cause_text()), None),
        (None, _) => (format!("{head}: waiting for the service's answer"), None),
    };
    widgets::named_value_truncated(ui, NAME, &text, false).on_hover_text(notes(reply));
}

#[cfg(test)]
mod tests {
    use super::*;
    use perfy_wire::timeline::TimelinePer;

    /// A reply of `runs`: (seconds, state, limiter), one after the other, and `left_out` runs left out.
    fn reply_of(
        runs: &[(u32, perfy_wire::timeline::LabelState, Option<&str>)],
        left_out: u32,
    ) -> TimelineReply {
        use perfy_wire::timeline::{Name, TimelineRun};
        let t = |s: i64| Timestamp::from_secs(1_790_000_000 + s);
        let mut clock = 0i64;
        let runs = runs
            .iter()
            .map(|(seconds, state, limiter)| {
                let run = TimelineRun {
                    from: t(clock),
                    to: t(clock + i64::from(*seconds)),
                    seconds: *seconds,
                    state: *state,
                    limiter: limiter.map(|l| Name::cut(l).expect("a name")),
                    also_on: Vec::new(),
                    workload: None,
                    confidence: Some(0.8),
                    reason: None,
                    tags: Vec::new(),
                };
                clock += i64::from(*seconds);
                run
            })
            .collect();
        TimelineReply {
            from: t(0),
            to: t(clock),
            per: TimelinePer::Second,
            workload: None,
            runs,
            runs_left_out: left_out,
            episodes: Vec::new(),
            episodes_left_out: 0,
            sessions: Vec::new(),
            sessions_left_out: 0,
            events: Vec::new(),
            notes: Vec::new(),
        }
    }

    /// H3-01 (BC-1056): the runs a reply leaves out are not "later" ones (the service merges runs and keeps the
    /// newest); the hover text says only that they are not counted.
    #[test]
    fn left_out_runs_are_said_without_a_direction() {
        use perfy_wire::timeline::LabelState;
        let reply = reply_of(&[(60, LabelState::Unconstrained, None)], 5);
        let text = notes(Some(&reply));
        assert!(
            text.contains("\nThe service left out 5 runs of the range: they are not counted.\n"),
            "{text}"
        );
        assert!(!notes(None).contains("left out 5"));
    }

    /// Item 296: the shares are one line, the largest first, each limiter by its resource's name after the line's
    /// "Limited by", the time counted at its end; idle seconds are left out and named in the hover text; a range
    /// without a counted second says so.
    #[test]
    fn the_shares_are_one_line_and_their_notes_go_to_the_hover_text() {
        use perfy_wire::timeline::LabelState::{Idle, Limited, Unconstrained};
        let p = FormatProfile::en_us();
        let devices = DeviceNames::default();
        let reply = reply_of(
            &[
                (600, Idle, None),
                (60, Limited, Some("CPU_ALL")),
                (30, Limited, Some("CPU_1T")),
                (10, Unconstrained, None),
            ],
            0,
        );
        assert_eq!(
            line(&p, &reply, &devices, HEAD),
            "Limited by, over the range shown: CPU (all cores) 60\u{a0}%, CPU (single thread) 30\u{a0}%, Not \
             limited 10\u{a0}% over 1\u{a0}min\u{a0}40\u{a0}s of activity"
        );
        assert!(notes(Some(&reply)).starts_with("Idle seconds are left out.\n"));
        assert!(notes(Some(&reply)).ends_with(SCORES_NOTE));
        let idle = reply_of(&[(600, Idle, None)], 0);
        assert_eq!(
            line(&p, &idle, &devices, HEAD),
            "Limited by, over the range shown: no limited or unconstrained second"
        );
        // SD9: over a range longer than 31 days, the line says it counts the last 31 days.
        assert!(line(&p, &reply, &devices, HEAD_LAST).starts_with(
            "Limited by, over the last 31 days of the range shown: CPU (all cores) 60"
        ));
    }
}
