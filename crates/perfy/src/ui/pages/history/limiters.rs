//! The Timeline runs of Measurements' page range (H2-18, item 298), which the lanes item (`context`) reads through
//! [`HistoryState::timeline_runs`] and [`HistoryState::timeline_error`] only, with the range asked for them
//! ([`request`], given to the item in `context::PageView`). They are the runs of the range the page shares with
//! Bottlenecks, read from the window's Timeline cache (item 297, `timeline::cache`): the range as both pages ask it
//! (`HistoryState::timeline_range`), its last 31 days at most (the most the service answers, SD9), per second up to 6
//! hours, else per minute, without a workload filter; Bottlenecks showing the same range asks the same key, so that the
//! service is asked once. They are asked while the page has the lanes item, whatever the view; an answer for another
//! range stays until the new one arrives. No answer, an error or a store without runs give a line in the item's place
//! and the charts go on.
//!
//! Item 299: the limiter shares of "What limited my machine?" in one line (item 296) left the page with the scores'
//! chart they stood over; the lanes' legend gives the shares, every one of them or an "Other" share (BC-135: the line
//! listed at most six and left out those under 0.5 % without counting them).

use super::HistoryState;
use crate::ui::app::App;
use crate::ui::pages::timeline::{self, cache};
use crate::ui::source::SourceError;
use perfy_model::time::Timestamp;
use perfy_wire::timeline::TimelineReply;

type Range = (Timestamp, Timestamp);

/// The latest answer read from the window's Timeline cache, with the range it was asked for.
#[derive(Debug, Clone, Default)]
pub(super) struct Limiters {
    answer: Option<(Range, Result<std::sync::Arc<TimelineReply>, SourceError>)>,
}

impl HistoryState {
    /// The Timeline runs of the page range (the seam of item 298's lanes item): the range the latest answer was asked
    /// for (the page range's last 31 days at most) and the answer, kept while a newer range is asked; `None` before an
    /// answer and after an error ([`HistoryState::timeline_error`]).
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
/// flight, while the page has the lanes item (item 298, whatever the view: "What limited my machine?" holds it too,
/// item 299), and keeps the latest answer for the page ([`HistoryState::timeline_runs`]); not during a burst of wheel
/// steps, whose range is asked once it settles. Returns the range asked for the page range (the key's), from which
/// the lanes item tells the part of the range not answered yet (SD9).
pub(super) fn request(app: &mut App) -> Range {
    let range = app.history.timeline_range(app.range_end());
    let key = timeline::runs_key(range, None, None);
    let lanes = app.history.charts.iter().any(super::Chart::is_lanes);
    if !lanes || app.history.wheel_until.is_some() {
        return key.range();
    }
    cache::ask(app, key);
    if let Some(answer) = app.timelines.answer(&key) {
        app.history.limiters.answer = Some((key.range(), answer.clone()));
    }
    key.range()
}
