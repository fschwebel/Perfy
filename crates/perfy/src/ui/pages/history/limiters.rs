//! The limiter shares of the first History view, "What limited my machine?" (H2-18): the charts of that view plot the
//! classifier's nine pressure scores, which are not loads and answer the question only to someone who knows the
//! classifier. Above them the page says it in words, in one line (item 296), from the Timeline's runs of the range
//! shown: "Limited by, over the range shown: GPU 62 %, CPU (all cores) 20 %, ... over 2 h 08 min of activity", over
//! the seconds that were not idle; what it leaves out and what the scores are in its hover text.
//!
//! The runs are asked of the service with the Timeline command (per second up to 6 hours, else per minute, at most 31
//! days, the range rounded as the service rounds it, TL-31D) whenever the range shown changes by more than a unit; an
//! answer for another range stays on the page until the new one arrives. No answer, an error or a store without runs
//! give a short notice and the charts below go on.

use super::HistoryState;
use crate::ui::app::App;
use crate::ui::device_names::DeviceNames;
use crate::ui::format::{FormatProfile, with_unit};
use crate::ui::pages::timeline::{per_of, service_range, share_key, state_of};
use crate::ui::source::{Command, SourceError};
use crate::ui::widgets;
use perfy_analyze::label::State;
use perfy_model::time::Timestamp;
use perfy_wire::timeline::{TimelinePer, TimelineReply, TimelineRequest};

/// The index of the view in the View row's options (0 is the Overview).
const VIEW: usize = 1;

/// The most limiters listed.
const MAX_ROWS: usize = 6;

type Range = (Timestamp, Timestamp);

/// The request in flight and the latest answer.
#[derive(Debug, Clone, Default)]
pub(super) struct Limiters {
    pending: Option<(u64, Range)>,
    answer: Option<(Range, Result<TimelineReply, SourceError>)>,
}

impl HistoryState {
    /// Takes the answer of the limiter request of this page; `false` if the request is not ours.
    pub fn accept_limiters(
        &mut self,
        request: u64,
        result: &Result<TimelineReply, SourceError>,
    ) -> bool {
        match self.limiters.pending {
            Some((id, range)) if id == request => {
                self.limiters.pending = None;
                self.limiters.answer = Some((range, result.clone()));
                true
            }
            _ => false,
        }
    }

    /// Forgets the limiter request `request`, which the session did not send because a newer Timeline request
    /// replaced it (BC-2963: Bottlenecks asks the Timeline too): the shares are asked again while the view is shown.
    /// `false` if the request is not ours.
    pub fn limiters_superseded(&mut self, request: u64) -> bool {
        let ours = self.limiters.pending.is_some_and(|(id, _)| id == request);
        if ours {
            self.limiters.pending = None;
        }
        ours
    }
}

/// The range of the request for the range shown: both ends rounded down to a unit of the resolution (10 s per second,
/// 1 min per minute) so that a range that follows the clock is not asked for every frame, then as the service accepts
/// it. Never panics, whatever the range.
pub fn request_range((from, to): Range) -> (Range, TimelinePer) {
    let seconds = to.micros_since(from).max(0) / 1_000_000;
    let per = per_of(seconds);
    let unit: i64 = match per {
        TimelinePer::Second => 10_000_000,
        TimelinePer::Minute => 60_000_000,
    };
    let floor = |t: Timestamp| t.micros().div_euclid(unit).saturating_mul(unit);
    let start = floor(from);
    let end = floor(to).max(start.saturating_add(unit));
    let range = service_range(
        (Timestamp::from_micros(start), Timestamp::from_micros(end)),
        per,
    );
    (range, per)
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

/// The node of the shares' line.
pub const NAME: &str = "Measurements limiter shares";

/// The shares in one line (item 296): "Limited by, over the range shown: CPU (all cores) 60 %, CPU (single thread)
/// 30 %, Not limited 10 % over 1 min 40 s of activity": a limiter by its resource's name (the line starts with
/// "Limited by"), the other states by theirs, the largest share first, at most [`MAX_ROWS`] of them; a share that
/// rounds to 0 % is left out. Before, each share was a line of its own under a heading, up to ten lines.
pub fn line(profile: &FormatProfile, reply: &TimelineReply, devices: &DeviceNames) -> String {
    let (rows, total) = shares(reply, devices);
    if total == 0 {
        return format!("{HEAD}: no limited or unconstrained second");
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
        "{HEAD}: {} over {} of activity",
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

/// Asks the runs of `range` if they are not asked for it, and draws the shares in words; only while the View row is on
/// "What limited my machine?".
pub(super) fn show(ui: &mut eframe::egui::Ui, app: &mut App, range: Range) {
    if app.history.current_view(&app.model) != Some(VIEW) {
        return;
    }
    let (key, per) = request_range(range);
    let l = &app.history.limiters;
    let asked = l.pending.is_some_and(|(_, r)| r == key)
        || l.answer.as_ref().is_some_and(|(r, _)| *r == key);
    if app.model.is_connected() && !asked && l.pending.is_none() {
        let id = app.request_id();
        app.history.limiters.pending = Some((id, key));
        app.send(Command::Timeline {
            request: id,
            query: TimelineRequest {
                from: key.0,
                to: key.1,
                per,
                workload: None,
            },
        });
    }
    // Item 296: one line, cut to the page's width (the whole text in its node and hover text), its notes on hover.
    let devices = DeviceNames::from_snapshot(app.model.inventory.as_ref().and_then(Option::as_ref));
    let (text, reply) = match &app.history.limiters.answer {
        None => (format!("{HEAD}: waiting for the service's answer"), None),
        Some((_, Err(e))) => (format!("{HEAD}: not available, {}", e.cause_text()), None),
        Some((_, Ok(reply))) => (line(&app.profile, reply, &devices), Some(reply)),
    };
    widgets::named_value_truncated(ui, NAME, &text, false).on_hover_text(notes(reply));
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The request is rounded to the resolution, never longer than the service accepts, and never panics.
    #[test]
    fn the_request_range_is_whole_units_within_the_service_limit() {
        let t = |s: i64| Timestamp::from_micros(1_790_000_000_000_000 + s * 1_000_000 + 123_456);
        let ((from, to), per) = request_range((t(0), t(3_600)));
        assert_eq!(per, TimelinePer::Second);
        assert_eq!(from.micros() % 10_000_000, 0);
        assert_eq!(to.micros() % 10_000_000, 0);
        assert!(from < to);
        let ((from, to), per) = request_range((t(0), t(40 * 86_400)));
        assert_eq!(per, TimelinePer::Minute);
        assert!(to.micros() - from.micros() <= 31 * 86_400 * 1_000_000);
        for (a, b) in [(i64::MIN, i64::MAX), (i64::MAX, i64::MIN), (0, 0), (-1, 1)] {
            let (range, _) = request_range((Timestamp::from_micros(a), Timestamp::from_micros(b)));
            let _ = range;
        }
    }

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
            line(&p, &reply, &devices),
            "Limited by, over the range shown: CPU (all cores) 60\u{a0}%, CPU (single thread) 30\u{a0}%, Not \
             limited 10\u{a0}% over 1\u{a0}min\u{a0}40\u{a0}s of activity"
        );
        assert!(notes(Some(&reply)).starts_with("Idle seconds are left out.\n"));
        assert!(notes(Some(&reply)).ends_with(SCORES_NOTE));
        let idle = reply_of(&[(600, Idle, None)], 0);
        assert_eq!(
            line(&p, &idle, &devices),
            "Limited by, over the range shown: no limited or unconstrained second"
        );
    }
}
