//! The History queries (UIR-04, UIR-D15): one `QuerySeries` per chart, sent together for the page range at the plot
//! width in pixels, each answer matched to its chart by request id, and the fitting passes of "All".
//!
//! One query holds at most [`MAX_QUERY_IDS`] series; a chart with more draws its first ones and says so
//! ([`shown_note`]). Before UIR-04 all charts shared one query, sorted by series id and cut at 64 ids, so the
//! highest ids of any chart were dropped without a message (UIF-18, BC-135).

use super::range::live_interval_us;
use super::{HistoryData, HistoryState, RangePreset};
use crate::ui::app::App;
use crate::ui::source::{Command, SourceError};
use perfy_model::identity::SeriesId;
use perfy_model::time::Timestamp;
use perfy_wire::ui::{MAX_QUERY_IDS, MAX_QUERY_PX, SeriesData, SeriesQuery};

/// Pixel columns asked for before the plot width is known.
pub const QUERY_PX: u16 = 832;

/// Pixel columns of the fitting passes of "All".
pub const FIT_PX: u16 = MAX_QUERY_PX;

/// The width step of queries, in pixels: a window resized by a few pixels does not query again.
const PX_STEP: f32 = 64.0;

/// The range, width and kind of one round of queries (one query per chart).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Round {
    pub from: Timestamp,
    pub to: Timestamp,
    pub px: u16,
    /// A fitting pass of "All": once every chart has answered, the range narrows to the data and the next round
    /// is sent.
    pub fitting: bool,
    /// The page's refresh count when the round was sent: "Refresh" (and F5) makes a round that differs from the
    /// answered one even when its range and width did not change, so that it is queried again (BC-221).
    pub refresh: u64,
}

/// The query width of a plot `width` points wide at `pixels_per_point`: its width in pixels rounded up to a
/// multiple of 64, from 64 to 8 192.
pub fn plot_px(width: f32, pixels_per_point: f32) -> u16 {
    let px = (width * pixels_per_point / PX_STEP).ceil() * PX_STEP;
    if px.is_nan() {
        return QUERY_PX;
    }
    px.clamp(PX_STEP, f32::from(MAX_QUERY_PX)) as u16
}

/// The series a chart queries: its distinct ids in chart order, at most [`MAX_QUERY_IDS`].
pub fn query_ids(chart: &[SeriesId]) -> Vec<SeriesId> {
    let mut ids: Vec<SeriesId> = Vec::with_capacity(chart.len().min(MAX_QUERY_IDS));
    for id in chart {
        if ids.len() == MAX_QUERY_IDS {
            break;
        }
        if !ids.contains(id) {
            ids.push(*id);
        }
    }
    ids
}

/// "64 of 70 series shown" when a chart has more distinct series than one query holds.
pub fn shown_note(chart: &[SeriesId]) -> Option<String> {
    let mut distinct = chart.to_vec();
    distinct.sort_unstable();
    distinct.dedup();
    (distinct.len() > MAX_QUERY_IDS)
        .then(|| format!("{MAX_QUERY_IDS} of {} series shown", distinct.len()))
}

impl HistoryState {
    /// Takes the answer of a query sent by this page; `false` if the request is not ours or was superseded.
    pub fn accept(&mut self, request: u64, result: &Result<SeriesData, SourceError>) -> bool {
        if self.nav.accept(request, result) || self.picker.accept(request, result) {
            return true;
        }
        let Some((chart, round)) = self.pending.remove(&request) else {
            return false;
        };
        let answer = result.clone().map(|d| HistoryData {
            request,
            from: round.from,
            to: round.to,
            px: round.px,
            tier: d.tier,
            envelopes: d.series.into_iter().map(|e| (e.id, e)).collect(),
        });
        self.answers.insert(chart, (round, answer));
        if self.pending.is_empty() {
            if round.fitting {
                self.narrow_to_data(round);
            }
            self.data = Some(self.status());
        }
        true
    }

    /// The page status once nothing is pending: the first error among the charts' answers, else answered.
    fn status(&self) -> Result<(), SourceError> {
        self.charts
            .iter()
            .filter_map(|c| self.answers.get(&c.series))
            .find_map(|(_, a)| a.as_ref().err().cloned())
            .map_or(Ok(()), Err)
    }

    /// Whether a query of this page awaits its answer.
    pub fn is_pending(&self) -> bool {
        !self.pending.is_empty()
    }

    /// The latest answer for the series of `chart`, if any (possibly of an earlier range while a new one loads).
    pub fn answer(&self, chart: &[SeriesId]) -> Option<&Result<HistoryData, SourceError>> {
        self.answers.get(chart).map(|(_, a)| a)
    }

    /// Forgets the answers of charts that were removed.
    pub(super) fn prune_answers(&mut self) {
        let charts = &self.charts;
        self.answers
            .retain(|k, _| charts.iter().any(|c| c.series == *k));
    }

    /// For "All": re-query the span of columns that hold data in any chart, at full width while that span is much
    /// shorter than the queried one (each pass divides the span by up to 8192), then once at the display width.
    fn narrow_to_data(&mut self, round: Round) {
        let indexes = self
            .answers
            .values()
            .filter(|(r, _)| *r == round)
            .filter_map(|(_, a)| a.as_ref().ok())
            .flat_map(|d| d.envelopes.values())
            .flat_map(|e| e.columns.iter().map(|c| c.index));
        let (lo, hi) = indexes.fold((u16::MAX, 0u16), |(lo, hi), i| (lo.min(i), hi.max(i)));
        if lo > hi {
            return;
        }
        let span = i128::from(round.to.micros()) - i128::from(round.from.micros());
        let at = |col: i128| {
            let us = i128::from(round.from.micros()) + col * span / i128::from(round.px);
            Timestamp::from_micros(i64::try_from(us).unwrap_or(i64::MAX))
        };
        let (from, to) = (at(i128::from(lo)), at(i128::from(hi) + 1));
        let again = i128::from(hi) + 1 - i128::from(lo) < i128::from(round.px) / 4;
        self.narrow = Some((from, to, again));
        self.dirty = true;
    }

    /// The next round: a further step of "All", the same range at a new width, the span chosen on a chart, or the
    /// preset ending `now`. While following live data, a span keeps its length and ends at `now`, and a new width
    /// queries the range ending `now` (UIR-27).
    fn next_round(&mut self, now: Timestamp) -> Round {
        let round = Round {
            refresh: self.refresh,
            ..self.round_at(now)
        };
        self.live_due = self.follow.then(|| {
            let interval = live_interval_us(round.to.micros_since(round.from));
            now.checked_add_micros(interval).unwrap_or(now)
        });
        round
    }

    fn round_at(&mut self, now: Timestamp) -> Round {
        let narrow = self.narrow.take();
        if let Some((from, to)) = self.view
            && self.follow
        {
            let len = to.micros_since(from);
            let from = now.checked_add_micros(-len).unwrap_or(from);
            self.view = Some((from, now));
        }
        match (narrow, self.view) {
            (Some((from, to, fitting)), _) if fitting || !self.follow => Round {
                from,
                to,
                px: if fitting { FIT_PX } else { self.px },
                fitting,
                refresh: 0,
            },
            (_, Some((from, to))) => Round {
                from,
                to,
                px: self.px,
                fitting: false,
                refresh: 0,
            },
            (_, None) => {
                let from = now
                    .checked_add_micros(-self.range.seconds() * 1_000_000)
                    .unwrap_or(Timestamp::from_micros(0));
                let fitting = self.range == RangePreset::All;
                Round {
                    from,
                    to: now,
                    px: if fitting { FIT_PX } else { self.px },
                    fitting,
                    refresh: 0,
                }
            }
        }
    }
}

/// Sends the page's queries when needed, for a plot `px` pixels wide: a new round for every chart when the range or
/// the width changed, and the query of a chart added since the round started.
pub(super) fn request(app: &mut App, px: u16) {
    // Ranges end at the wall clock, not at the newest sample, and at least just after the newest tick
    // (`App::range_end`, UIR-07, UIF-05).
    let now = app.range_end();
    let h = &mut app.history;
    h.px = px;
    // Following live data (UIR-27): the charts are queried again once the interval has passed and nothing is
    // pending; this round does not count as a range change on the range line.
    let live = h.follow
        && !h.dirty
        && h.pending.is_empty()
        && h.wheel_until.is_none()
        && h.live_due.is_some_and(|due| now >= due);
    if live {
        h.dirty = true;
    }
    // A new width queries the same range again at that width.
    if let Some(r) = h.round
        && !r.fitting
        && r.px != px
        && !h.dirty
    {
        h.narrow = Some((r.from, r.to, false));
        h.dirty = true;
    }
    if !app.model.is_connected() || app.history.charts.is_empty() {
        return;
    }
    let round = if app.history.dirty {
        let h = &mut app.history;
        let round = h.next_round(now);
        h.live_refresh = live;
        // Answers to the previous round are ignored when they arrive; the charts keep their former answer until
        // the new one replaces it.
        h.pending.clear();
        h.round = Some(round);
        h.dirty = false;
        h.data = None;
        round
    } else if let Some(round) = app.history.round {
        round
    } else {
        return;
    };
    let h = &app.history;
    let mut charts: Vec<Vec<SeriesId>> = Vec::new();
    for chart in h.charts.iter().map(|c| &c.series) {
        let answered = h.answers.get(chart).is_some_and(|(r, _)| *r == round);
        let waiting = h.pending.values().any(|(c, _)| c == chart);
        if !chart.is_empty() && !answered && !waiting && !charts.contains(chart) {
            charts.push(chart.clone());
        }
    }
    for chart in charts {
        let id = app.request_id();
        let query = SeriesQuery {
            ids: query_ids(&chart),
            from: round.from,
            to: round.to,
            px: round.px,
        };
        app.history.pending.insert(id, (chart, round));
        app.send(Command::Query { request: id, query });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_query_width_is_the_plot_width_in_pixels_rounded_up_to_64() {
        assert_eq!(plot_px(1080.0, 1.0), 1088);
        assert_eq!(plot_px(1024.0, 1.0), 1024);
        assert_eq!(plot_px(1080.0, 1.5), 1664);
        assert_eq!(plot_px(0.0, 1.0), 64);
        assert_eq!(plot_px(20_000.0, 2.0), MAX_QUERY_PX);
        assert_eq!(plot_px(f32::NAN, 1.0), QUERY_PX);
    }

    #[test]
    fn a_chart_queries_its_first_64_distinct_series_in_chart_order() {
        let chart: Vec<SeriesId> = (0..70u32).rev().chain([69]).map(SeriesId).collect();
        let ids = query_ids(&chart);
        assert_eq!(ids.len(), MAX_QUERY_IDS);
        assert_eq!(ids.first(), Some(&SeriesId(69)));
        assert_eq!(ids.last(), Some(&SeriesId(6)));
        assert_eq!(shown_note(&chart).as_deref(), Some("64 of 70 series shown"));
        assert_eq!(shown_note(&chart[..64]), None);
    }
}
