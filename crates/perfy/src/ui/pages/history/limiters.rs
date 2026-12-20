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
//!
//! Item 317: the answer is read from the cache only when the cache holds another one ([`cache::TimelineCache::revised`],
//! as Bottlenecks reads it since P-F21 of the 0.2.4 audit), and its revision ([`HistoryState::timeline_revision`])
//! keys what the lanes item builds from it, so that no pass reads the runs to tell whether they changed.

use super::HistoryState;
use crate::ui::app::App;
use crate::ui::kept::Tracked;
use crate::ui::pages::timeline::{self, cache};
use crate::ui::source::SourceError;
use perfy_model::time::Timestamp;
use perfy_wire::timeline::TimelineReply;

type Range = (Timestamp, Timestamp);

/// The latest answer read from the window's Timeline cache, with the range it was asked for.
#[derive(Debug, Clone, Default)]
pub(super) struct Limiters {
    /// The answer and its range, shared with the cache (`Arc`); its revision changes when another answer is read.
    answer: Tracked<Option<(Range, cache::Answer)>>,
    /// The cache's revision of the answer in `answer` ([`cache::TimelineCache::revised`]): it is read again only when
    /// the cache holds another.
    read: Option<u64>,
}

impl HistoryState {
    /// The Timeline runs of the page range (the seam of item 298's lanes item): the range the latest answer was asked
    /// for (the page range's last 31 days at most) and the answer, kept while a newer range is asked; `None` before an
    /// answer and after an error ([`HistoryState::timeline_error`]).
    pub(crate) fn timeline_runs(&self) -> Option<((Timestamp, Timestamp), &TimelineReply)> {
        match &*self.limiters.answer {
            Some((range, Ok(reply))) => Some((*range, reply)),
            _ => None,
        }
    }

    /// Why the latest Timeline request of Measurements failed, if it did (item 298).
    pub(crate) fn timeline_error(&self) -> Option<&SourceError> {
        match &*self.limiters.answer {
            Some((_, Err(e))) => Some(e),
            _ => None,
        }
    }

    /// The revision of the answer [`HistoryState::timeline_runs`] and [`HistoryState::timeline_error`] give: another
    /// one at each answer read from the window's Timeline cache, none at a pass that finds the same answer there
    /// (item 317).
    pub(super) fn timeline_revision(&self) -> u64 {
        self.limiters.answer.revision()
    }

    /// Holds `answer` for `range` as an answer read from the window's Timeline cache (tests).
    #[cfg(test)]
    pub(super) fn hold_timeline_answer(&mut self, range: Range, answer: cache::Answer) {
        *self.limiters.answer = Some((range, answer));
    }
}

/// The Timeline request of the shared range, as the lanes item draws it (SD9).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Asked {
    /// The range asked, the key's: the shared range's last 31 days at most, as the service accepts it.
    pub range: Range,
    /// Whether the shared range is clipped: longer than the service answers (`timeline::asked_part`), or its start
    /// moved later by the service's rounding to whole minutes (`timeline::service_range`). Only then does the lanes
    /// item hatch the part of the page range before the start asked (BC-2993): the range the charts show starts
    /// before the start asked for a few frames after any change that moves the shared start later, until the charts
    /// answer.
    pub clipped: bool,
    /// Whether a request of the key is in flight (`TimelineCache::is_pending`): only then does the lanes item say
    /// that it waits for the service's answer (BC-2925).
    pub in_flight: bool,
    /// While the shared range follows live data, how often it is asked again, µs: the charts' live interval, a
    /// sixtieth of its length from 10 s to 10 min ([`super::live_interval_us`], `HistoryState::timeline_range`).
    pub every: i64,
}

impl Asked {
    /// The request of the shared range `range` ([`HistoryState::timeline_range`]) by its key `key`, not in flight.
    fn of(range: Range, key: &cache::Key) -> Asked {
        Asked {
            range: key.range(),
            clipped: timeline::asked_part(range).1 || key.from > range.0,
            in_flight: false,
            every: super::live_interval_us(range.1.micros_since(range.0)),
        }
    }
}

/// Asks the runs of the page range of the window's Timeline cache, unless it holds them or a request of them is in
/// flight, while the page has the lanes item (item 298, whatever the view: "What limited my machine?" holds it too,
/// item 299), and keeps the latest answer for the page ([`HistoryState::timeline_runs`]), read again only when the cache
/// holds another (item 317); not during a burst of wheel steps, whose range is asked once it settles. Returns the
/// request ([`Asked`]), from which the lanes item tells the parts of the range it does not show (SD9).
pub(super) fn request(app: &mut App) -> Asked {
    let range = app.history.timeline_range(app.range_end());
    let key = timeline::runs_key(range, None, None);
    let asked = Asked::of(range, &key);
    let lanes = app.history.charts.iter().any(super::Chart::is_lanes);
    if !lanes || app.history.wheel_until.is_some() {
        return asked;
    }
    cache::ask(app, key);
    if let Some((revision, answer)) = app.timelines.revised(&key) {
        let limiters = &mut app.history.limiters;
        if limiters.read != Some(revision) {
            *limiters.answer = Some((key.range(), answer.clone()));
            limiters.read = Some(revision);
        }
    }
    Asked {
        in_flight: app.timelines.is_pending(&key),
        ..asked
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use perfy_wire::timeline::TimelinePer;

    /// SD9, BC-2993: the shared range is clipped past 31 days, or when the service's rounding to whole minutes moves
    /// the start of a range of 31 days later; a shorter range is not, whatever its length up to 31 days.
    #[test]
    fn the_range_is_clipped_past_31_days_or_when_the_service_moves_its_start() {
        // 1 790 000 000 s is 20 s after a whole minute.
        let t = |s: i64| Timestamp::from_secs(1_790_000_000 + s);
        let day = 86_400;
        let of = |range: Range| Asked::of(range, &timeline::runs_key(range, None, None));
        let hour = of((t(0), t(3_600)));
        assert_eq!(
            hour,
            Asked {
                range: (t(0), t(3_600)),
                clipped: false,
                in_flight: false,
                every: 60_000_000
            }
        );
        let month = of((t(0), t(30 * day)));
        assert!(
            !month.clipped && month.range == (t(0), t(30 * day)),
            "{month:?}"
        );
        let long = of((t(0), t(40 * day)));
        assert!(long.clipped, "{long:?}");
        assert_eq!(long.range.1, t(40 * day));
        // 31 days whose ends are not on whole minutes: the service would see 31 days and a minute.
        let rounded = of((t(0), t(31 * day)));
        assert!(rounded.clipped && rounded.range.0 > t(0), "{rounded:?}");
        assert_eq!(
            timeline::runs_key((t(0), t(31 * day)), None, None).per,
            TimelinePer::Minute
        );
        for (a, b) in [(i64::MIN, i64::MAX), (i64::MAX, i64::MIN), (0, 0)] {
            let _ = of((Timestamp::from_micros(a), Timestamp::from_micros(b)));
        }
    }
}
