//! The navigator of Measurements (UIR-27; item 295 NAV-RANGE, DEC-214): the overview of the whole stored history,
//! opened under the range row by its "Whole history overview" toggle (`range::bar`; closed by default, its state kept in
//! ui.toml's `[sections]`). Over the retained span it shows the whole machine's Load per column: the column mean as
//! the bar and the column maximum as a light band above it, from one `QuerySeriesMeans` of at most [`NAV_PX`]
//! columns. Before, the strip stood under the range line on the page, each bar was the column maximum (so that most
//! bars were full height), its two date labels were painted over the bars and nothing marked the days between them
//! (E4 of the 2026-11-16 review note). On several processors (#186, DEC-190) each column is the mean of the
//! processors' Load weighted by their logical processors, a processor without a value in the column left out; one
//! processor's Load is drawn as it is.
//!
//! Over the bars: the gaps of its series by cause, as on the charts (UIR-28), and the page range as a brush with a
//! handle at each end, the time outside it dimmed. Under the bars: time marks with their labels, outside the bars
//! ([`overview_marks`]): the steps of the charts' axes (hours, local days, weeks), a midnight read with its month,
//! and over long spans the starts of months or years; a label that would touch the one before it is left out.
//! Dragging the brush pans the range, dragging one of its handles resizes it, dragging outside it selects a new
//! range, and a click outside it centres the range there. The range chosen applies on release, as a selection on a
//! chart does (`ViewChange::Select`).
//!
//! The retained span is not known in advance: like "All", the navigator first looks one year back at [`FIT_PX`]
//! columns and narrows to the first column with data, then queries from there to the clock on a fixed grid
//! ([`on_grid`]). It queries again every [`REFRESH_S`] seconds of the wall clock while Measurements is shown, whether
//! the overview is open or not, so that it opens at once; a refused query, the first look back included, is asked
//! again then, from the year back, and "Refresh" or F5 on either page and a new connection ask again the next time
//! Measurements is drawn (at once while it is shown), a pass found before them up to the clock (item 310).
//!
//! The same series, with the memory in use and the collector's own working set as further witnesses
//! ([`page_series`]), give the status line the page's gaps (item 296, [`page_gaps`]): with each round of the charts'
//! queries the navigator asks them over the round's range in the round's columns ([`request_page`]), so that the
//! status line counts the collector's own gaps (sleep, the service stopped, the time before its first sample) at the
//! charts' resolution, whatever the charts shown, and never one provider's hole (BC-2974). The retained span's answer
//! cannot serve: over weeks it comes from hour rollups, whose gaps are whole empty hours, so a sleep of minutes is not
//! in it.

use super::axis::{month_name, months_of, time_marks_at, time_step, time_ticks};
use super::query::FIT_PX;
use super::{HistoryData, HistoryState, ViewChange, gaps};
use crate::ui::app::App;
use crate::ui::cpu_view::{CpuEntity, Topology, parse_entity, weighted_mean};
use crate::ui::format::FormatProfile;
use crate::ui::model::Domain;
use crate::ui::source::{ColumnMeans, Command, SourceError};
use crate::ui::tz::civil;
use crate::ui::widgets;
use eframe::egui;
use perfy_model::identity::SeriesId;
use perfy_model::time::Timestamp;
use perfy_wire::ui::{SeriesData, SeriesQuery};
use std::collections::BTreeMap;

/// The columns of the navigator's query.
pub const NAV_PX: u16 = 400;

/// The height of the overview's bars, in points.
pub const HEIGHT: f32 = 40.0;

/// The name of the overview's node: the span, and the page range on it.
pub const NAME: &str = "Measurements whole history";

/// Seconds between two queries of the navigator.
pub const REFRESH_S: i64 = 300;

/// [`REFRESH_S`] in microseconds.
const REFRESH_US: i64 = REFRESH_S * 1_000_000;

/// How far back the navigator first looks, in seconds.
const LOOK_BACK_S: i64 = 366 * 86_400;

/// The most fitting passes before the navigator shows what it found.
const MAX_FITS: u8 = 6;

/// Points within which a press grips an edge of the brush.
const GRIP: f32 = 5.0;

/// The shortest range the brush makes, in microseconds.
const MIN_SPAN_US: i64 = 10_000_000;

/// The room kept at each end of the bars for the brush's handles, in points.
pub const INSET: f32 = 6.0;

/// The narrowest brush drawn, in points: a 15-minute range over six weeks is a fraction of a point wide.
const MIN_BRUSH: f32 = 4.0;

/// The width of the brush's handles, in points.
const HANDLE: f32 = 6.0;

/// The length of a time mark under the bars, in points.
const TICK: f32 = 4.0;

/// The least distance between two unlabelled day or week marks, in points.
const MIN_DAY_GAP: f32 = 4.0;

/// Seconds in a day and in a week.
const DAY_S: i64 = 86_400;
const WEEK_S: i64 = 7 * DAY_S;

/// One query of the navigator.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct NavRound {
    from: Timestamp,
    to: Timestamp,
    px: u16,
    /// A fitting pass: the answer only tells where the data starts.
    fitting: bool,
}

/// The Load the overview draws in one column (#186): its mean and its maximum, each combined over the processors.
#[derive(Debug, Clone, Copy, PartialEq)]
struct ColumnLoad {
    index: u16,
    /// The mean of the column; `None` when the answer carried no mean for it.
    mean: Option<f64>,
    max: f64,
}

/// An answered navigator query: the envelopes and the Load of each column with data.
#[derive(Debug, Clone)]
struct Answer {
    data: HistoryData,
    loads: Vec<ColumnLoad>,
}

/// What a query of the navigator's series over the page range asks (item 296): the round's range, columns and
/// refresh count, and the series.
#[derive(Debug, Clone, PartialEq, Eq)]
struct PageKey {
    from: Timestamp,
    to: Timestamp,
    px: u16,
    refresh: u64,
    ids: Vec<SeriesId>,
}

/// The query of the navigator's series over the page range and its latest answer (item 296).
#[derive(Debug, Clone, Default)]
struct PageGaps {
    /// The query in flight.
    pending: Option<(u64, PageKey)>,
    /// What was asked last.
    asked: Option<PageKey>,
    /// The latest answer.
    answer: Option<Result<HistoryData, SourceError>>,
}

/// The navigator's queries, latest answer and open state.
#[derive(Debug, Clone, Default)]
pub(super) struct Navigator {
    /// The query awaiting its answer.
    pending: Option<(u64, NavRound)>,
    /// The next query to send.
    next: Option<NavRound>,
    /// Fitting passes made since the last answer shown.
    fits: u8,
    /// The latest answer shown.
    answer: Option<Result<Answer, SourceError>>,
    /// When the next refresh is due on the wall clock: [`REFRESH_S`] after the latest query sent, whatever it was, so
    /// that an error answer of any query, the first look back included, is asked again (item 310).
    due: Option<Timestamp>,
    /// "Refresh" or F5 was asked since the latest query was sent (item 310).
    refreshed: bool,
    /// The connection (`Model::connected_at`) the latest query was sent on: a new connection asks again (item 310).
    connection: Option<Timestamp>,
    /// The logical processors of each processor's Load series, the weight of its Load in the machine's (#186).
    weights: Vec<(SeriesId, usize)>,
    /// Whether the overview is open under the range row (item 295).
    open: bool,
    /// The same series over the page range, for the status line's gaps (item 296).
    page: PageGaps,
}

impl Navigator {
    /// Whether the overview is open under the range row.
    pub(super) fn is_open(&self) -> bool {
        self.open
    }

    /// Opens or closes the overview.
    pub(super) fn set_open(&mut self, open: bool) {
        self.open = open;
    }

    /// "Refresh" or F5 on either page: the overview is asked again the next time Measurements is drawn (item 310).
    pub(super) fn refresh(&mut self) {
        self.refreshed = true;
    }

    /// The query to send on `connection`, if one is due (none while one is in flight), `end` being the end of the
    /// ranges ending now (`App::range_end`) and `clock` the wall clock: a further fitting pass; the first look back
    /// while nothing is answered; and once the refresh is due, after "Refresh" or F5, or on a new connection, the
    /// answered span again up to `end`, or after an error the first look back again, the overview saying "Loading"
    /// meanwhile. A pass kept from before them is then asked up to `end` too ([`up_to`]). The refresh time is read on
    /// `clock`: a clock gone back before the latest query makes it due at once, and a smaller step back delays it by
    /// the step, so by less than [`REFRESH_S`].
    ///
    /// Item 310: only a query that was not a fitting pass set the refresh time, so an error answer of the first look
    /// back (or of a later fitting pass) was shown for good: nothing asked the overview again in the session. The time
    /// was then read on `end`, which the latest tick holds while the service records, so that a clock set back an
    /// hour held a refusal an hour longer; and a pass kept while Measurements was not shown was sent with its own end
    /// after "Refresh" or F5.
    fn due_round(
        &mut self,
        end: Timestamp,
        clock: Timestamp,
        connection: Option<Timestamp>,
    ) -> Option<NavRound> {
        if self.pending.is_some() {
            return None;
        }
        let timed = self
            .due
            .is_some_and(|due| clock >= due || due.micros_since(clock) > REFRESH_US);
        let again = timed || self.refreshed || self.connection != connection;
        if let Some(round) = self.next.take() {
            if !again {
                return Some(round);
            }
            if let Some(round) = up_to(round, end) {
                return Some(round);
            }
            // A fitting pass that starts after the clock (gone back): the search starts again.
            self.fits = 0;
        }
        match &self.answer {
            None => Some(first_look_back(end)),
            Some(Ok(answer)) if again => Some(on_grid(answer.data.from, end)),
            Some(Err(_)) if again => {
                self.answer = None;
                Some(first_look_back(end))
            }
            Some(_) => None,
        }
    }

    /// Records `round`, sent as `request` on `connection` when the wall clock read `clock`: the next refresh is due
    /// [`REFRESH_S`] later.
    fn sent(
        &mut self,
        request: u64,
        round: NavRound,
        clock: Timestamp,
        connection: Option<Timestamp>,
    ) {
        self.pending = Some((request, round));
        self.due = clock.checked_add_micros(REFRESH_US);
        self.refreshed = false;
        self.connection = connection;
    }

    /// Takes the answer of a navigator query; `false` if the request is not the navigator's.
    fn accept(
        &mut self,
        request: u64,
        result: &Result<(SeriesData, ColumnMeans), SourceError>,
    ) -> bool {
        if let Some((_, key)) = self.page.pending.take_if(|(id, _)| *id == request) {
            self.page.answer = Some(match result {
                Ok((data, means)) => Ok(HistoryData {
                    request,
                    from: key.from,
                    to: key.to,
                    px: key.px,
                    tier: data.tier,
                    envelopes: data.series.iter().map(|e| (e.id, e.clone())).collect(),
                    // Item 585: the spans of the witnesses whose stored data were not read.
                    not_read: super::NotRead::of(
                        (key.from, key.to),
                        data.series.iter().map(|e| e.id),
                        &means.not_read,
                    ),
                }),
                Err(e) => Err(e.clone()),
            });
            return true;
        }
        let Some((_, round)) = self.pending.filter(|(id, _)| *id == request) else {
            return false;
        };
        self.pending = None;
        let answer = match result {
            Ok((data, means)) => Ok(Answer {
                data: HistoryData {
                    request,
                    from: round.from,
                    to: round.to,
                    px: round.px,
                    tier: data.tier,
                    envelopes: data.series.iter().map(|e| (e.id, e.clone())).collect(),
                    // Review 585-correctness-3: the strip draws the witnesses' time not read as the charts do.
                    not_read: super::NotRead::of(
                        (round.from, round.to),
                        data.series.iter().map(|e| e.id),
                        &means.not_read,
                    ),
                },
                loads: column_loads(data, means, &self.weights),
            }),
            Err(e) => Err(e.clone()),
        };
        match answer {
            Ok(a) if round.fitting && self.fits < MAX_FITS => {
                self.fits += 1;
                self.next = Some(narrowed(&a.data, round));
            }
            other => {
                self.fits = 0;
                self.answer = Some(other);
            }
        }
        true
    }
}

impl HistoryState {
    /// Takes the answer of a navigator query (a `QuerySeriesMeans`); `false` if the request is not the navigator's.
    pub fn accept_navigator(
        &mut self,
        request: u64,
        result: &Result<(SeriesData, ColumnMeans), SourceError>,
    ) -> bool {
        self.nav.accept(request, result)
    }
}

/// The next query after a fitting pass: from the first column with data to the pass's end, fitting again while
/// that span covers less than a quarter of the columns; the whole pass when it found no data. A column past the
/// pass's columns is not its data (AGENTS.md section 15, BC-66: the answer comes from the pipe).
fn narrowed(data: &HistoryData, round: NavRound) -> NavRound {
    let first = data
        .envelopes
        .values()
        .flat_map(|e| e.columns.iter().map(|c| c.index))
        .filter(|&index| index < round.px)
        .min();
    let Some(lo) = first else {
        return on_grid(round.from, round.to);
    };
    let span = i128::from(round.to.micros_since(round.from));
    let from = i128::from(round.from.micros()) + i128::from(lo) * span / i128::from(round.px);
    let from = Timestamp::from_micros(i64::try_from(from).unwrap_or(round.from.micros()));
    let fitting = lo > 0 && i128::from(round.px.saturating_sub(lo)) < i128::from(round.px) / 4;
    if fitting {
        NavRound {
            from,
            to: round.to,
            px: FIT_PX,
            fitting,
        }
    } else {
        on_grid(from, round.to)
    }
}

/// The column widths of the navigator, in seconds: whole multiples of the store's tiers where the store reads them
/// (raw 1 s samples up to 50 s columns, 1-minute rollups up to 3 000 s, 1-hour rollups beyond), so that a column
/// never falls between two buckets and stays empty.
const COLUMN_STEPS_S: [i64; 22] = [
    1, 2, 5, 10, 15, 30, 60, 120, 300, 600, 900, 1_800, 3_600, 7_200, 10_800, 21_600, 43_200,
    86_400, 172_800, 604_800, 1_209_600, 2_592_000,
];

/// Item 238 (BC-1801): the navigator's query of `[from, to)` on a fixed grid: columns of the first of
/// [`COLUMN_STEPS_S`] that covers the span in [`NAV_PX`] columns, counted from the epoch, from the column holding
/// `from` to the one holding `to`. Before, every refresh asked `[from, now)` in exactly [`NAV_PX`] columns, so each
/// refresh changed the width and the boundaries of every column and a past peak moved and changed height.
fn on_grid(from: Timestamp, to: Timestamp) -> NavRound {
    let span = to.micros_since(from).max(1);
    let px_max = i64::from(NAV_PX);
    let step_s = COLUMN_STEPS_S
        .iter()
        .copied()
        .find(|s| s.saturating_mul(1_000_000).saturating_mul(px_max) >= span)
        .unwrap_or(2_592_000);
    let w = step_s.saturating_mul(1_000_000);
    // BC-3573, BC-1801: whole columns of `w` on the epoch's grid, rounded without a sum that can saturate. Where no
    // multiple of `w` at or after `to` fits in an `i64` (a time beyond the window's limit), the columns end at the
    // last one that does, short of `to`, rather than in columns of another width.
    let (start, px) = crate::ui::sane::columns(from.micros(), to.micros(), w);
    let px = px.clamp(1, i64::from(perfy_wire::ui::MAX_QUERY_PX));
    NavRound {
        from: Timestamp::from_micros(start),
        to: Timestamp::from_micros(start.saturating_add(px.saturating_mul(w))),
        px: u16::try_from(px).unwrap_or(NAV_PX),
        fitting: false,
    }
}

/// The navigator's series (#186): every processor package's Load series (the first of each package), in package
/// order, with the package's logical processors in the catalogue's topology.
pub(super) fn series(app: &App) -> Vec<(SeriesId, usize)> {
    let mut loads: BTreeMap<u16, SeriesId> = BTreeMap::new();
    for s in app.model.series_of(super::cpu::LOAD) {
        if let Some(CpuEntity::Package { package }) = parse_entity(s.desc.key.entity.as_str()) {
            loads.entry(package).or_insert(s.id);
        }
    }
    let topology = Topology::from_keys(
        app.model
            .series
            .values()
            .filter(|s| s.domain == Domain::Cpu)
            .map(|s| s.desc.key.entity.as_str()),
    );
    loads
        .into_iter()
        .map(|(p, id)| (id, topology.logical().filter(|l| l.package == p).count()))
        .collect()
}

/// The Load the overview draws in each column of an answer (#186): the column mean (the bar) and the column maximum
/// (the light band) of each processor's Load, each combined over the processors weighted by their logical processors
/// (`cpu_view::weighted_mean`); a processor without the column is left out, one processor's value is drawn as it is,
/// and a value that is not finite counts as none. `means` holds each series' column means in the order of `data`'s
/// envelopes and columns. In column order; a column without a finite maximum is left out.
fn column_loads(
    data: &SeriesData,
    means: &ColumnMeans,
    weights: &[(SeriesId, usize)],
) -> Vec<ColumnLoad> {
    type Values = Vec<(f64, usize)>;
    let mut by_column: BTreeMap<u16, (Values, Values)> = BTreeMap::new();
    for (i, env) in data.series.iter().enumerate() {
        let weight = weights
            .iter()
            .find(|(id, _)| *id == env.id)
            .map_or(0, |(_, w)| *w);
        let column_means = means.means.get(i).map_or(&[][..], Vec::as_slice);
        for (j, c) in env.columns.iter().enumerate() {
            let (mean, max) = by_column.entry(c.index).or_default();
            max.push((f64::from(c.max), weight));
            if let Some(m) = column_means.get(j) {
                mean.push((f64::from(*m), weight));
            }
        }
    }
    let combine = |values: &[(f64, usize)]| match values {
        [(v, _)] => Some(*v).filter(|v| v.is_finite()),
        _ => weighted_mean(values),
    };
    by_column
        .into_iter()
        .filter_map(|(index, (mean, max))| {
            Some(ColumnLoad {
                index,
                mean: combine(&mean),
                max: combine(&max)?,
            })
        })
        .collect()
}

/// Item 310 (BC-3394): `round`, a pass kept from before a refresh that is now due, asked up to `end` instead of its own
/// end: a fitting pass from its start, a final pass on the grid from its start; `None` for a fitting pass that does not
/// start before `end` (a clock gone back). Before, the kept pass was sent as it was: the answer of a fitting pass taken
/// while another page was shown kept the next pass, and "Refresh" a day later asked the span up to the day before, so
/// that the overview drew the day since without data.
fn up_to(round: NavRound, end: Timestamp) -> Option<NavRound> {
    if !round.fitting {
        Some(on_grid(round.from, end))
    } else if round.from < end {
        Some(NavRound { to: end, ..round })
    } else {
        None
    }
}

/// The first look back from `now`: [`LOOK_BACK_S`] at [`FIT_PX`] columns, to find where the data starts.
fn first_look_back(now: Timestamp) -> NavRound {
    NavRound {
        from: now
            .checked_add_micros(-LOOK_BACK_S * 1_000_000)
            .unwrap_or(super::range::OLDEST)
            .max(super::range::OLDEST),
        to: now,
        px: FIT_PX,
        fitting: true,
    }
}

/// Sends the navigator's next query when one is due (`Navigator::due_round`): the first look back, a further fitting
/// pass, or a refresh.
pub(super) fn request(app: &mut App) {
    if !app.model.is_connected() || app.history.nav.pending.is_some() {
        return;
    }
    let series = series(app);
    if series.is_empty() {
        return;
    }
    let ids: Vec<SeriesId> = series.iter().map(|(id, _)| *id).collect();
    let end = app.range_end();
    // Item 310 (BC-155): the refresh time is read on the wall clock, not on the range end, which the latest tick holds
    // while the service records, also when the clock is set back.
    let clock = app.clock.now_utc();
    let connection = app.model.connected_at;
    let Some(round) = app.history.nav.due_round(end, clock, connection) else {
        return;
    };
    let request = app.request_id();
    app.history.nav.sent(request, round, clock, connection);
    app.history.nav.weights = series;
    app.send(Command::QueryMeans {
        request,
        query: SeriesQuery {
            ids,
            from: round.from,
            to: round.to,
            px: round.px,
        },
    });
}

/// The witnesses of the collector's own gaps besides the processors' Load (item 296, BC-2974), as (metric, source):
/// the memory in use (any source) and the collector's own working set (its self-cost, `collector`), each read by
/// another provider than the Load, every second whenever the collector records.
const WITNESSES: [(&str, Option<&str>); 2] = [
    ("mem.used", None),
    ("self.mem.working_set", Some("collector")),
];

/// The series whose gaps are the collector's own (item 296, BC-2974): the processors' Load ([`series`]) and the first
/// series of each of the [`WITNESSES`] the catalogue has. Where every one of them lacks data the collector did not
/// record (not running, asleep, recording stopped); a hole of one of them alone, a provider that failed for a while,
/// is not the page's (`gaps::collector_lacking`).
fn page_series(app: &App) -> Vec<SeriesId> {
    let mut ids: Vec<SeriesId> = series(app).into_iter().map(|(id, _)| id).collect();
    for (metric, source) in WITNESSES {
        let witness = app
            .model
            .series_of(metric)
            .find(|s| source.is_none_or(|src| s.desc.key.source.as_str() == src));
        if let Some(s) = witness {
            ids.push(s.id);
        }
    }
    ids
}

/// Item 296: asks the collector's witness series ([`page_series`]) over the range of the charts' latest round, in its
/// columns, once per round (a new range, width, live refresh or "Refresh"), as a `QuerySeriesMeans` (its answer comes
/// back with the overview's); a fitting pass of "All" waits for the range it narrows to. A query of an earlier round
/// still in flight is left unanswered: its answer is not this page's any more.
pub(super) fn request_page(app: &mut App) {
    if !app.model.is_connected() {
        return;
    }
    let Some(round) = app.history.round.filter(|r| !r.fitting) else {
        return;
    };
    // Asked for this round already: the series are looked up for a new round only, not at every frame.
    let asked = |k: &PageKey| {
        (k.from, k.to, k.px, k.refresh) == (round.from, round.to, round.px, round.refresh)
    };
    if app.history.nav.page.asked.as_ref().is_some_and(asked) {
        return;
    }
    let ids = page_series(app);
    if ids.is_empty() {
        return;
    }
    let key = PageKey {
        from: round.from,
        to: round.to,
        px: round.px,
        refresh: round.refresh,
        ids,
    };
    let request = app.request_id();
    let query = SeriesQuery {
        ids: key.ids.clone(),
        from: key.from,
        to: key.to,
        px: key.px,
    };
    let page = &mut app.history.nav.page;
    page.asked = Some(key.clone());
    page.pending = Some((request, key));
    app.send(Command::QueryMeans { request, query });
}

/// The page's gaps for the status line (item 296): the collector's own gaps in the latest answer of its witness series
/// over the page range (`gaps::collector_lacking`); `None` before an answer or after an error (the page then
/// counts the charts' shared gaps). While a new range is asked, the answer of the former one still counts what it
/// covers, and the status line counts it over the range shown, so that nothing outside an answer is counted.
pub(super) fn page_gaps(state: &HistoryState) -> Option<Vec<gaps::Interval>> {
    match &state.nav.page.answer {
        Some(Ok(data)) => Some(gaps::collector_lacking(data)),
        _ => None,
    }
}

/// Item 585: the not-read spans of the witness series in the answer [`page_gaps`] reads (`gaps::all_not_read`): the
/// status line counts the page's gaps of no data inside them as not read; review 585-window-3: with the largest count
/// of older spans those series left out. `None` when [`page_gaps`] is.
pub(super) fn page_not_read(state: &HistoryState) -> Option<(Vec<(i64, i64)>, u32)> {
    match &state.nav.page.answer {
        Some(Ok(data)) => Some(gaps::all_not_read([data])),
        _ => None,
    }
}

/// What a drag on the navigator holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Grip {
    /// The brush's start.
    Left,
    /// The brush's end.
    Right,
    /// The whole brush.
    Pan,
    /// A new range, from the press to the pointer.
    New,
}

/// The range a drag makes of `(from, to)` with `grip`, from time `origin` (the press) to time `at` (the pointer),
/// within `(lo, hi)`: a pan keeps the length; an edge stops [`MIN_SPAN_US`] before the other.
pub(super) fn dragged(
    grip: Grip,
    (from, to): (Timestamp, Timestamp),
    origin: Timestamp,
    at: Timestamp,
    (lo, hi): (Timestamp, Timestamp),
) -> (Timestamp, Timestamp) {
    let at = at.clamp(lo, hi);
    let us = Timestamp::from_micros;
    match grip {
        Grip::Left => (
            at.min(us(to.micros().saturating_sub(MIN_SPAN_US))).max(lo),
            to,
        ),
        Grip::Right => (
            from,
            at.max(us(from.micros().saturating_add(MIN_SPAN_US)))
                .min(hi),
        ),
        Grip::Pan => {
            let len = to.micros_since(from);
            let start = from.micros().saturating_add(at.micros_since(origin));
            let start = start.min(hi.micros().saturating_sub(len)).max(lo.micros());
            (us(start), us(start.saturating_add(len)))
        }
        Grip::New => {
            let origin = origin.clamp(lo, hi);
            let (a, b) = (origin.min(at), origin.max(at));
            if b.micros_since(a) >= MIN_SPAN_US {
                (a, b)
            } else {
                (from, to)
            }
        }
    }
}

/// The grip of a press at screen x `x` on a brush drawn from `x0` to `x1`: within [`GRIP`] points of an edge, that
/// edge; inside, the whole brush; else a new range. On a brush narrower than two grips, a press inside pans it and a
/// press just outside an edge takes that edge, so that a short range can still be moved.
pub(super) fn grip_at(x: f32, x0: f32, x1: f32) -> Grip {
    let inside = x0 < x && x < x1;
    if x1 - x0 <= 2.0 * GRIP {
        if inside {
            Grip::Pan
        } else if x <= x0 && x0 - x <= GRIP {
            Grip::Left
        } else if x >= x1 && x - x1 <= GRIP {
            Grip::Right
        } else {
            Grip::New
        }
    } else if (x - x0).abs() <= GRIP {
        Grip::Left
    } else if (x - x1).abs() <= GRIP {
        Grip::Right
    } else if inside {
        Grip::Pan
    } else {
        Grip::New
    }
}

/// A drag in progress: the grip, the time pressed and the range when it started.
#[derive(Debug, Clone, Copy)]
struct Drag {
    grip: Grip,
    origin: Timestamp,
    range: (Timestamp, Timestamp),
}

/// The screen x range `(a, b)` of a brush drawn at least [`MIN_BRUSH`] points wide around its middle, within
/// `(left, right)`.
fn brush_span((a, b): (f32, f32), (left, right): (f32, f32)) -> (f32, f32) {
    if b - a >= MIN_BRUSH || !(a.is_finite() && b.is_finite()) {
        return (a, b);
    }
    let half = MIN_BRUSH / 2.0;
    let centre = ((a + b) / 2.0).clamp(left + half, (right - half).max(left + half));
    (centre - half, centre + half)
}

/// Draws the overview under the range row: the bars, the gaps, the marks and the brush of the page range, and
/// returns the range a released drag or a click chose. Without an answer it keeps its height and says why.
pub(super) fn show(ui: &mut egui::Ui, app: &App) -> Option<ViewChange> {
    let now = app.range_end();
    let state = &app.history;
    // UIR-19: the labels are body text, as every informational text of the window.
    let font = egui::TextStyle::Body.resolve(ui.style());
    let marks_height = TICK + ui.text_style_height(&egui::TextStyle::Body);
    let (outer, response) = ui.allocate_exact_size(
        egui::vec2(ui.available_width(), HEIGHT + marks_height),
        egui::Sense::click_and_drag(),
    );
    let bars = egui::Rect::from_min_size(outer.min, egui::vec2(outer.width(), HEIGHT));
    ui.painter()
        .rect_filled(bars, 2.0, ui.visuals().extreme_bg_color);
    let answer = match state.nav.answer.as_ref() {
        Some(Ok(answer)) => answer,
        other => {
            let text = match other {
                Some(Err(e)) => format!("Not available: {}", e.cause_text()),
                _ if app.model.is_connected() => "Loading the whole history".to_owned(),
                _ => "Waiting for the Perfy service".to_owned(),
            };
            // BC-3249: a cause longer than the bars is cut to them with an ellipsis, whole on hover and in the value.
            let room = (bars.width() - 2.0 * INSET).max(0.0);
            let shown = ui
                .ctx()
                .fonts_mut(|f| crate::ui::lanes::elide(f, &text, room, &font));
            ui.painter().with_clip_rect(bars).text(
                bars.center(),
                egui::Align2::CENTER_CENTER,
                &shown,
                font.clone(),
                ui.visuals().weak_text_color(),
            );
            response.widget_info(|| {
                let mut info = egui::WidgetInfo::labeled(egui::Role::Unknown, true, NAME);
                info.current_text_value = Some(text.clone());
                info
            });
            if shown != text {
                response.on_hover_text(&text);
            }
            return None;
        }
    };
    let data = &answer.data;
    let range = Some(state.current(now));
    // The retained span, and room for a quarter of the range before it when the range starts earlier, so that its
    // start can still be dragged earlier.
    let room = range.map_or(data.from, |(from, to)| {
        from.checked_add_micros(-to.micros_since(from) / 4)
            .unwrap_or(from)
    });
    let lo = data.from.min(room).max(super::range::OLDEST);
    let hi = now
        .max(range.map_or(now, |(_, to)| to))
        .max(Timestamp::from_micros(lo.micros().saturating_add(1)));
    let span = hi.micros_since(lo).max(1) as f64;
    let track = egui::Rect::from_x_y_ranges(
        bars.left() + INSET..=(bars.right() - INSET).max(bars.left() + INSET + 1.0),
        bars.y_range(),
    );
    let x_of =
        |t: Timestamp| track.left() + track.width() * (t.micros_since(lo) as f64 / span) as f32;
    let t_of = |x: f32| {
        let share = f64::from(((x - track.left()) / track.width().max(1.0)).clamp(0.0, 1.0));
        Timestamp::from_micros(lo.micros().saturating_add((share * span) as i64))
    };
    let key = response.id.with("drag");
    let mut chosen = None;
    let mut brush = range;
    if let Some(range) = range {
        let drawn = brush_span(
            (x_of(range.0), x_of(range.1)),
            (track.left(), track.right()),
        );
        if response.drag_started_by(egui::PointerButton::Primary)
            && let Some(p) = ui.input(|i| i.pointer.press_origin())
        {
            let drag = Drag {
                grip: grip_at(p.x, drawn.0, drawn.1),
                origin: t_of(p.x),
                range,
            };
            ui.data_mut(|d| d.insert_temp(key, drag));
        }
        let drag: Option<Drag> = ui.data(|d| d.get_temp(key));
        if let (Some(drag), Some(p)) = (drag, ui.input(|i| i.pointer.latest_pos())) {
            let moved = dragged(drag.grip, drag.range, drag.origin, t_of(p.x), (lo, hi));
            brush = Some(moved);
            if response.drag_stopped() {
                ui.data_mut(|d| d.remove::<Drag>(key));
                if moved != range {
                    chosen = Some(ViewChange::Select {
                        from: moved.0,
                        to: moved.1,
                    });
                }
            }
        } else if response.clicked()
            && let Some(p) = response.interact_pointer_pos()
            && grip_at(p.x, drawn.0, drawn.1) == Grip::New
        {
            // A click outside the brush centres the range there.
            let half = range.1.micros_since(range.0) / 2;
            let centre = t_of(p.x);
            let origin = Timestamp::from_micros(range.0.micros().saturating_add(half));
            let (from, to) = dragged(Grip::Pan, range, origin, centre, (lo, hi));
            chosen = Some(ViewChange::Select { from, to });
            brush = Some((from, to));
        }
    }
    if ui.is_rect_visible(outer) {
        let marks = egui::Rect::from_min_max(egui::pos2(outer.left(), bars.bottom()), outer.max);
        paint_marks(ui, (track, marks), (lo, hi), &font, &app.profile);
        paint_bars(ui, track, answer, x_of);
        let (missing, unread) = lacking(data);
        gaps::paint_all(ui, track, &missing, x_of);
        gaps::paint_not_read(ui, track, &unread, x_of);
        if let Some(brush) = brush {
            paint_brush(ui, (bars, track), (x_of(brush.0), x_of(brush.1)));
        }
    }
    let profile = &app.profile;
    response.widget_info(|| {
        let mut info = egui::WidgetInfo::labeled(egui::Role::Unknown, true, NAME);
        let shown = format!("{} to {}", profile.date_time(lo), profile.date_time(hi));
        info.current_text_value = Some(match brush {
            Some((a, b)) => format!(
                "{shown}, range {} to {}",
                profile.date_time(a),
                profile.date_time(b)
            ),
            None => shown,
        });
        info
    });
    chosen
}

/// The intervals of the navigator's answer without data: the gaps of its series by cause, and the span before its
/// first sample; an interval that several processors' series share is listed once (#186). Review 585-correctness-3:
/// a series' parts of no data (cause unknown) inside its own not-read spans are taken out of them
/// (`gaps::split_not_read`) and returned apart, in time order and merged, for the strip to draw in the not-read grey
/// as the charts above it do.
fn lacking(data: &HistoryData) -> (Vec<gaps::Interval>, Vec<(i64, i64)>) {
    let mut out: Vec<gaps::Interval> = Vec::new();
    let mut unread: Vec<(i64, i64)> = Vec::new();
    for e in data.envelopes.values() {
        let (kept, read) =
            gaps::split_not_read(&gaps::lacking(e, data), data.not_read.of_series(e.id));
        for i in kept {
            if !out.contains(&i) {
                out.push(i);
            }
        }
        unread.extend(read);
    }
    unread.sort_unstable();
    let mut merged: Vec<(i64, i64)> = Vec::with_capacity(unread.len());
    for (a, b) in unread {
        match merged.last_mut() {
            Some(last) if a <= last.1 => last.1 = last.1.max(b),
            _ => merged.push((a, b)),
        }
    }
    (out, merged)
}

/// Paints the machine's Load per column from the bottom of `track` ([`column_loads`]): the column maximum as a light
/// band, the column mean as the bar in front of it.
fn paint_bars(ui: &egui::Ui, track: egui::Rect, answer: &Answer, x_of: impl Fn(Timestamp) -> f32) {
    let painter = ui.painter().with_clip_rect(track);
    let text = ui.visuals().text_color();
    let (band, bar) = (text.gamma_multiply(0.3), text.gamma_multiply(0.75));
    let data = &answer.data;
    let span = i128::from(data.to.micros_since(data.from));
    let column_time = |c: i128| {
        let us = i128::from(data.from.micros()) + c * span / i128::from(data.px.max(1));
        Timestamp::from_micros(i64::try_from(us).unwrap_or(i64::MAX))
    };
    let top = |v: f64| track.bottom() - track.height() * (v as f32).clamp(0.0, 1.0);
    for load in &answer.loads {
        let (a, b) = (
            x_of(column_time(i128::from(load.index))),
            x_of(column_time(i128::from(load.index) + 1)),
        );
        let x = a..=b.max(a + 1.0);
        painter.rect_filled(
            egui::Rect::from_x_y_ranges(x.clone(), top(load.max)..=track.bottom()),
            0.0,
            band,
        );
        if let Some(mean) = load.mean {
            painter.rect_filled(
                egui::Rect::from_x_y_ranges(x, top(mean)..=track.bottom()),
                0.0,
                bar,
            );
        }
    }
}

/// The time marks of the overview (item 295): the labelled ones as (µs since 1970, label), and the unlabelled ones
/// between them (µs since 1970).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct Marks {
    labelled: Vec<(i64, String)>,
    unlabelled: Vec<i64>,
}

/// The overview's time marks over `(lo, hi)` on a track `width` points wide (item 295, BC-2967): the labelled marks
/// of the charts' time axes ([`time_ticks`]: hours, local days, every second day, weeks on Mondays, then the local
/// start of every 1, 2, 3 or 6 months or of every 1, 2, 5 or 10 years, the first step whose marks stand at least
/// 90 points apart), a local midnight read with its month ("Mon 05 Oct") and a month mark as the axes read it
/// ("Oct 2026"). The unlabelled marks are the local midnights, or else the Mondays, between the labelled ones while
/// they are at least [`MIN_DAY_GAP`] points apart. Before, a week was the longest step and a midnight read "Mon 05":
/// a year of history on a 1 078-point track had a labelled mark every 20.6 points, and no label named its month.
fn overview_marks(profile: &FormatProfile, (lo, hi): (Timestamp, Timestamp), width: f32) -> Marks {
    let (a, b) = (lo.micros() as f64 / 1e6, hi.micros() as f64 / 1e6);
    if !(b > a && width > 0.0 && width.is_finite()) {
        return Marks::default();
    }
    let pps = f64::from(width) / (b - a);
    let apart = |seconds: i64| seconds as f64 * pps;
    let step = time_step(pps);
    let monthly = months_of(step).is_some();
    let labelled = time_ticks(profile, (lo, hi), width)
        .into_iter()
        .map(|(us, label)| match month_of_midnight(profile, us) {
            Some(month) if !monthly => (us, format!("{label} {month}")),
            _ => (us, label),
        })
        .collect();
    let unlabelled = [DAY_S, WEEK_S]
        .into_iter()
        .find(|&s| s < step && apart(s) >= f64::from(MIN_DAY_GAP))
        .map(|s| {
            time_marks_at(&profile.zone, a, b, s)
                .into_iter()
                .map(|t| t.saturating_mul(1_000_000))
                .collect()
        })
        .unwrap_or_default();
    Marks {
        labelled,
        unlabelled,
    }
}

/// The name of the month of `us` when it is a local midnight; `None` at another time.
fn month_of_midnight(profile: &FormatProfile, us: i64) -> Option<&'static str> {
    let local = civil(profile.zone.to_local_us(us));
    ((local.hour, local.minute, local.second) == (0, 0, 0)).then(|| month_name(local.month))
}

/// Paints the overview's time marks over `(lo, hi)` ([`overview_marks`]): a faint line through the bars and a short
/// mark under them at each labelled mark, a short mark at each unlabelled one, and the labels under the bars, each
/// centred on its mark, kept within the overview and left out where it would come within `widgets::LABEL_SPACE`
/// points of the label before it (`widgets::spaced_labels`, BC-2967).
fn paint_marks(
    ui: &egui::Ui,
    (track, marks): (egui::Rect, egui::Rect),
    (lo, hi): (Timestamp, Timestamp),
    font: &egui::FontId,
    profile: &FormatProfile,
) {
    let painter = ui.painter();
    let visuals = ui.visuals();
    let weak = visuals.weak_text_color();
    let span = hi.micros_since(lo).max(1) as f64;
    let x_at = |us: i64| {
        track.left() + track.width() * (us.saturating_sub(lo.micros()) as f64 / span) as f32
    };
    let tick = |x: f32| {
        painter.line_segment(
            [
                egui::pos2(x, marks.top()),
                egui::pos2(x, marks.top() + TICK),
            ],
            egui::Stroke::new(1.0, weak),
        );
    };
    let Marks {
        labelled,
        unlabelled,
    } = overview_marks(profile, (lo, hi), track.width());
    for us in unlabelled {
        tick(x_at(us));
    }
    let line = egui::Stroke::new(1.0, visuals.widgets.noninteractive.bg_stroke.color);
    let labels: Vec<(f32, std::sync::Arc<egui::Galley>)> = labelled
        .into_iter()
        .map(|(us, label)| {
            let x = x_at(us);
            painter.line_segment(
                [egui::pos2(x, track.top()), egui::pos2(x, track.bottom())],
                line,
            );
            tick(x);
            let galley = painter.layout_no_wrap(label, font.clone(), visuals.text_color());
            (x, galley)
        })
        .collect();
    let wanted: Vec<(f32, f32)> = labels
        .iter()
        .map(|(x, galley)| (x - galley.size().x / 2.0, galley.size().x))
        .collect();
    let lefts =
        widgets::spaced_labels(&wanted, (marks.left(), marks.right()), widgets::LABEL_SPACE);
    for ((_, galley), left) in labels.into_iter().zip(lefts) {
        if let Some(left) = left {
            painter.galley(
                egui::pos2(left, marks.top() + TICK),
                galley,
                visuals.text_color(),
            );
        }
    }
}

/// Paints the brush drawn from screen x `a` to `b`: the time outside it dimmed, its frame, and a handle at each end.
fn paint_brush(ui: &egui::Ui, (bars, track): (egui::Rect, egui::Rect), (a, b): (f32, f32)) {
    let painter = ui.painter().with_clip_rect(bars);
    let visuals = ui.visuals();
    let (a, b) = brush_span((a, b), (track.left(), track.right()));
    let dim = visuals.extreme_bg_color.gamma_multiply(0.55);
    for x in [bars.left()..=a, b..=bars.right()] {
        if x.end() > x.start() {
            painter.rect_filled(egui::Rect::from_x_y_ranges(x, bars.y_range()), 0.0, dim);
        }
    }
    let frame = egui::Rect::from_x_y_ranges(a..=b, bars.y_range());
    painter.rect_filled(frame, 0.0, visuals.selection.bg_fill.gamma_multiply(0.15));
    painter.rect_stroke(
        frame,
        0.0,
        visuals.selection.stroke,
        egui::StrokeKind::Inside,
    );
    let height = bars.height() * 0.6;
    for x in [a, b] {
        let handle = egui::Rect::from_center_size(
            egui::pos2(x, bars.center().y),
            egui::vec2(HANDLE, height),
        );
        painter.rect_filled(handle, 2.0, visuals.selection.stroke.color);
    }
}

#[cfg(test)]
mod tests {
    use super::super::axis::{MONTHS, TIME_LABEL_GAP};
    use super::*;
    use crate::ui::tz::days_from_civil;

    fn t(s: i64) -> Timestamp {
        Timestamp::from_micros((1_790_000_000 + s) * 1_000_000)
    }

    /// UIR-27: dragging the brush pans it, an edge resizes it, and outside it a new range is drawn, within the
    /// navigator's span.
    #[test]
    fn dragging_the_brush_pans_resizes_or_draws_a_range() {
        let bounds = (t(0), t(1000));
        let range = (t(600), t(800));
        assert_eq!(
            dragged(Grip::Pan, range, t(700), t(650), bounds),
            (t(550), t(750))
        );
        assert_eq!(
            dragged(Grip::Pan, range, t(700), t(990), bounds),
            (t(800), t(1000))
        );
        assert_eq!(
            dragged(Grip::Left, range, t(600), t(500), bounds),
            (t(500), t(800))
        );
        assert_eq!(
            dragged(Grip::Left, range, t(600), t(900), bounds),
            (t(790), t(800))
        );
        assert_eq!(
            dragged(Grip::Right, range, t(800), t(2000), bounds),
            (t(600), t(1000))
        );
        assert_eq!(
            dragged(Grip::New, range, t(100), t(50), bounds),
            (t(50), t(100))
        );
        assert_eq!(
            dragged(Grip::New, range, t(100), t(105), bounds),
            range,
            "too short"
        );
    }

    #[test]
    fn a_press_grips_an_edge_the_brush_or_the_outside() {
        assert_eq!(grip_at(101.0, 100.0, 200.0), Grip::Left);
        assert_eq!(grip_at(196.0, 100.0, 200.0), Grip::Right);
        assert_eq!(grip_at(150.0, 100.0, 200.0), Grip::Pan);
        assert_eq!(grip_at(50.0, 100.0, 200.0), Grip::New);
    }

    /// Item 295: a brush narrower than two grips (a short range over weeks) pans from inside and takes an edge from
    /// just outside it; before, every press near it took its start.
    #[test]
    fn a_narrow_brush_pans_from_inside_and_resizes_from_its_edges() {
        assert_eq!(grip_at(102.0, 100.0, 104.0), Grip::Pan);
        assert_eq!(grip_at(97.0, 100.0, 104.0), Grip::Left);
        assert_eq!(grip_at(107.0, 100.0, 104.0), Grip::Right);
        assert_eq!(grip_at(120.0, 100.0, 104.0), Grip::New);
        assert_eq!(grip_at(80.0, 100.0, 104.0), Grip::New);
    }

    /// Item 295: a brush of a fraction of a point is drawn [`MIN_BRUSH`] points wide around its middle, within the
    /// track; a wider one as it is.
    #[test]
    fn a_short_range_is_drawn_as_a_visible_brush() {
        assert_eq!(brush_span((50.0, 50.5), (0.0, 100.0)), (48.25, 52.25));
        assert_eq!(brush_span((0.0, 0.5), (0.0, 100.0)), (0.0, 4.0));
        assert_eq!(brush_span((99.8, 100.0), (0.0, 100.0)), (96.0, 100.0));
        assert_eq!(brush_span((10.0, 30.0), (0.0, 100.0)), (10.0, 30.0));
        let (a, b) = brush_span((f32::NAN, f32::NAN), (0.0, 100.0));
        assert!(a.is_nan() && b.is_nan(), "left as it is");
    }

    /// A fitting pass of 8 192 columns from `t(0)`.
    const FIT_ROUND: NavRound = NavRound {
        from: Timestamp::from_micros(1_790_000_000 * 1_000_000),
        to: Timestamp::from_micros((1_790_000_000 + 8192) * 1_000_000),
        px: 8192,
        fitting: true,
    };

    /// The answer of `round` with one series whose columns are `indexes`.
    fn fit_answer(round: NavRound, indexes: &[u16]) -> HistoryData {
        use perfy_wire::ui::{Column, SeriesEnvelope, Tier};
        HistoryData {
            request: 1,
            from: round.from,
            to: round.to,
            px: round.px,
            tier: Tier::Raw,
            envelopes: [(
                SeriesId(1),
                SeriesEnvelope {
                    id: SeriesId(1),
                    columns: indexes
                        .iter()
                        .map(|&index| Column {
                            index,
                            first: 0.5,
                            min: 0.5,
                            max: 0.5,
                            last: 0.5,
                        })
                        .collect(),
                    gaps: Vec::new(),
                },
            )]
            .into_iter()
            .collect(),
            not_read: Default::default(),
        }
    }

    /// A fitting pass narrows to the first column with data and fits again while that is under a quarter of the
    /// columns; a pass without data ends the fitting.
    #[test]
    fn a_fitting_pass_narrows_to_the_first_data() {
        let round = FIT_ROUND;
        let late = narrowed(&fit_answer(round, &[8000]), round);
        assert_eq!((late.from, late.to, late.fitting), (t(8000), t(8192), true));
        let early = narrowed(&fit_answer(round, &[100]), round);
        assert_eq!(early, on_grid(t(100), t(8192)));
        let none = narrowed(&fit_answer(round, &[]), round);
        assert_eq!(none, on_grid(t(0), t(8192)));
    }

    /// AGENTS.md section 15 (BC-66): the answer comes from the pipe, and a column of it past the pass's columns is
    /// not data of the pass. Alone (column `px + 5`, or the last index), it ends the fitting as an answer without
    /// data does; beside a column of the pass, the pass narrows to that one. Before item 295, `round.px - lo`
    /// panicked on it (overflow checks are on in release builds); item 295's saturating subtraction asked a fitting
    /// pass that started after its end.
    #[test]
    fn a_column_past_the_fitting_pass_is_not_its_data() {
        let round = FIT_ROUND;
        let whole = on_grid(t(0), t(8192));
        assert_eq!(narrowed(&fit_answer(round, &[8192 + 5]), round), whole);
        assert_eq!(narrowed(&fit_answer(round, &[u16::MAX]), round), whole);
        assert_eq!(
            narrowed(&fit_answer(round, &[100, 8192 + 5]), round),
            on_grid(t(100), t(8192))
        );
    }

    /// Item 238 (BC-1801): the navigator's columns are a whole step of the store's tiers, counted from the epoch,
    /// at most [`NAV_PX`] + 1 of them over the span; a later refresh of the same start keeps every column's bounds
    /// while the step stays (8 092 s in 270 columns of 30 s; refreshed at 8 250 s, the same columns and two more).
    #[test]
    fn the_navigator_columns_stay_on_one_grid() {
        let first = on_grid(t(100), t(8192));
        assert_eq!(
            (first.from, first.to, first.px, first.fitting),
            (t(100), t(8200), 270, false)
        );
        let later = on_grid(first.from, t(8250));
        assert_eq!((later.from, later.to, later.px), (t(100), t(8260), 272));
        perfy_testkit::check("navigator-grid", 2000, |rng, _| {
            let from = rng.below(1 << 45) as i64;
            let to = from + 1 + rng.below(366 * 86_400 * 1_000_000) as i64;
            let r = on_grid(Timestamp::from_micros(from), Timestamp::from_micros(to));
            let w = r.to.micros_since(r.from) / i64::from(r.px);
            let whole = r.to.micros_since(r.from) % i64::from(r.px) == 0;
            let step = COLUMN_STEPS_S.iter().any(|s| s * 1_000_000 == w);
            let covers = r.from.micros() <= from && r.to.micros() >= to;
            let on_epoch = r.from.micros() % w == 0;
            if !(whole && step && covers && on_epoch && r.px <= NAV_PX + 1) {
                return Err(format!("{from}..{to}: {r:?}"));
            }
            Ok(())
        });
    }

    /// BC-3573, BC-1801: a query at the top of the time scale keeps columns of one of the navigator's widths on the
    /// epoch's grid, and covers its range up to the last whole column that fits in an `i64`. Rounded up through a
    /// saturating sum, its end was the last multiple below `to` (775 807 us short at 1 s columns); ended at `i64::MAX`
    /// in a last column cut short, every column was narrower than the width and off the grid after the first.
    #[test]
    fn the_navigator_query_of_a_range_at_the_top_of_the_time_scale_stays_on_its_grid() {
        let top_1s = i64::MAX - i64::MAX % 1_000_000;
        for (from, to) in [
            (i64::MAX - 10_000_000, i64::MAX - 1),
            (i64::MAX - 10_000_000, i64::MAX),
            (i64::MAX - 3_000_000_000, i64::MAX - 500_000),
            (top_1s - 10_000_000, top_1s),
            (top_1s, top_1s),
        ] {
            let r = on_grid(Timestamp::from_micros(from), Timestamp::from_micros(to));
            let span = i128::from(r.to.micros()) - i128::from(r.from.micros());
            let w = span / i128::from(r.px.max(1));
            let on_grid = (1..=NAV_PX + 1).contains(&r.px)
                && span % i128::from(r.px) == 0
                && COLUMN_STEPS_S
                    .iter()
                    .any(|s| i128::from(*s) * 1_000_000 == w)
                && i128::from(r.from.micros()) % w == 0;
            let w = i64::try_from(w).unwrap_or(1);
            let top = i64::MAX - i64::MAX % w;
            assert!(
                on_grid && r.from.micros() <= from && r.to.micros() >= to.min(top),
                "{from}..{to}: {r:?}"
            );
        }
    }

    /// One series' envelope of `(column, mean, max)` and its column means.
    fn series_of(
        id: u32,
        columns: &[(u16, f32, f32)],
    ) -> (perfy_wire::ui::SeriesEnvelope, Vec<f32>) {
        use perfy_wire::ui::{Column, SeriesEnvelope};
        (
            SeriesEnvelope {
                id: SeriesId(id),
                columns: columns
                    .iter()
                    .map(|&(index, _, max)| Column {
                        index,
                        first: max,
                        min: 0.0,
                        max,
                        last: max,
                    })
                    .collect(),
                gaps: Vec::new(),
            },
            columns.iter().map(|&(_, mean, _)| mean).collect(),
        )
    }

    /// An answer of `series` with their column means.
    fn answer_of(
        series: Vec<(perfy_wire::ui::SeriesEnvelope, Vec<f32>)>,
    ) -> (SeriesData, ColumnMeans) {
        let (series, means): (Vec<_>, Vec<_>) = series.into_iter().unzip();
        (
            SeriesData {
                tier: perfy_wire::ui::Tier::Raw,
                series,
            },
            ColumnMeans::means_only(means),
        )
    }

    /// #186 (BC-2927, DEC-190): the overview draws the whole machine's Load: each column the processors' Load
    /// weighted by their logical processors (8 at 100 % and 24 at 0 % read 25 %), a processor without the column left
    /// out, and one processor's Load as it is; item 295: the mean as the bar and the maximum as the band, combined the
    /// same way. Failed before #186: the first processor's 100 %.
    #[test]
    fn the_overview_draws_the_machines_mean_and_highest_load_by_logical_processors() {
        let (data, means) = answer_of(vec![
            series_of(1, &[(0, 0.5, 1.0), (1, 0.5, 1.0), (2, 0.25, 0.5)]),
            series_of(2, &[(0, 0.0, 0.0), (1, 0.25, 0.25)]),
        ]);
        let weights = [(SeriesId(1), 8), (SeriesId(2), 24)];
        let load = |index, mean, max| ColumnLoad {
            index,
            mean: Some(mean),
            max,
        };
        assert_eq!(
            column_loads(&data, &means, &weights),
            [
                load(0, 0.125, 0.25),
                load(1, 0.3125, 0.4375),
                load(2, 0.25, 0.5)
            ]
        );
        let (one, one_means) = answer_of(vec![series_of(1, &[(0, 0.25, 0.75)])]);
        assert_eq!(
            column_loads(&one, &one_means, &[(SeriesId(1), 8)]),
            [load(0, 0.25, 0.75)]
        );
    }

    /// AGENTS.md §15: a reply without the means of some columns draws their band without a bar; a value that is not
    /// finite counts as none, and a column without a finite maximum is left out.
    #[test]
    fn missing_or_absurd_means_leave_the_band_or_the_column_out() {
        let (data, mut means) = answer_of(vec![series_of(
            1,
            &[(0, 0.5, 1.0), (1, f32::NAN, 0.5), (2, 0.5, f32::INFINITY)],
        )]);
        let loads = column_loads(&data, &means, &[(SeriesId(1), 8)]);
        assert_eq!(
            loads,
            [
                ColumnLoad {
                    index: 0,
                    mean: Some(0.5),
                    max: 1.0
                },
                ColumnLoad {
                    index: 1,
                    mean: None,
                    max: 0.5
                }
            ]
        );
        means.means[0].truncate(1);
        let short = column_loads(&data, &means, &[(SeriesId(1), 8)]);
        assert_eq!(short.get(1).map(|l| l.mean), Some(None));
        means.means.clear();
        assert!(
            column_loads(&data, &means, &[])
                .iter()
                .all(|l| l.mean.is_none())
        );
    }

    /// The connection of the retry tests, and another one.
    const ON: Option<Timestamp> = Some(Timestamp::from_micros(1_789_000_000 * 1_000_000));
    const AGAIN: Option<Timestamp> = Some(Timestamp::from_micros(1_789_500_000 * 1_000_000));

    /// A refusal of the service.
    fn refused() -> Result<(SeriesData, ColumnMeans), SourceError> {
        Err(SourceError::new(
            crate::ui::source::ErrorKind::Server,
            "BadRequest: refused",
        ))
    }

    /// An answer with data in the first column, which ends the fitting at once.
    fn answered() -> Result<(SeriesData, ColumnMeans), SourceError> {
        Ok(answer_of(vec![series_of(1, &[(0, 0.5, 1.0)])]))
    }

    /// The query `nav` sends on `connection` at `at`, the range end and the wall clock both, if one is due.
    fn due_at(
        nav: &mut Navigator,
        at: Timestamp,
        connection: Option<Timestamp>,
    ) -> Option<NavRound> {
        nav.due_round(at, at, connection)
    }

    /// `nav` asks at `at` on `connection` and is answered `result`: the query it sent, if it sent one.
    fn ask(
        nav: &mut Navigator,
        at: Timestamp,
        connection: Option<Timestamp>,
        result: &Result<(SeriesData, ColumnMeans), SourceError>,
    ) -> Option<NavRound> {
        let round = due_at(nav, at, connection)?;
        nav.sent(7, round, at, connection);
        assert!(nav.accept(7, result));
        Some(round)
    }

    /// `nav` with its first look back at `t(0)` refused.
    fn refused_first_look_back() -> Navigator {
        let mut nav = Navigator::default();
        let first = ask(&mut nav, t(0), ON, &refused());
        assert_eq!(first, Some(first_look_back(t(0))));
        assert!(matches!(nav.answer, Some(Err(_))), "the overview says why");
        nav
    }

    /// Item 310: a refused first look back is not asked again at every frame, and is asked again once the refresh is
    /// due ([`REFRESH_S`] after it was sent), from the start, the overview loading meanwhile. Before, only a query that
    /// was not a fitting pass set the refresh time, and the refusal was shown for the rest of the session.
    #[test]
    fn a_refused_first_look_back_is_asked_again_once_the_refresh_is_due() {
        let mut nav = refused_first_look_back();
        for s in [0, 1, 60, REFRESH_S - 1] {
            assert_eq!(due_at(&mut nav, t(s), ON), None, "{s} s after the refusal");
        }
        assert_eq!(
            due_at(&mut nav, t(REFRESH_S), ON),
            Some(first_look_back(t(REFRESH_S)))
        );
        assert!(nav.answer.is_none(), "loading the whole history");
    }

    /// An answer with data in the last column of the year: the pass after a first look back fits again.
    fn late() -> Result<(SeriesData, ColumnMeans), SourceError> {
        Ok(answer_of(vec![series_of(1, &[(FIT_PX - 1, 0.5, 1.0)])]))
    }

    /// Item 310: a refusal of a fitting pass after the first look back is asked again at the refresh time too.
    #[test]
    fn a_refused_fitting_pass_is_asked_again_once_the_refresh_is_due() {
        let mut nav = Navigator::default();
        ask(&mut nav, t(0), ON, &late());
        let fitting = ask(&mut nav, t(1), ON, &refused()).expect("a fitting pass");
        assert!(fitting.fitting, "{fitting:?}");
        assert_eq!(due_at(&mut nav, t(REFRESH_S), ON), None);
        assert_eq!(
            due_at(&mut nav, t(1 + REFRESH_S), ON),
            Some(first_look_back(t(1 + REFRESH_S)))
        );
    }

    /// Review 585-correctness-3 (BC-3546): the strip of the overview takes the not-read spans of its answer, and draws
    /// a witness's gap of unknown cause inside one in the not-read grey, as the charts above it, not as no data. Before,
    /// the overview's answer dropped them, and the strip drew that time as no data.
    #[test]
    fn the_strip_draws_the_witnesses_time_not_read_as_not_read() {
        use perfy_wire::timeline::{NotReadCause, NotReadSpan};
        use perfy_wire::ui::{Gap, GapReason, SeriesNotRead};
        let mut nav = Navigator::default();
        ask(&mut nav, t(0), ON, &answered()).expect("the first look back");
        let round = due_at(&mut nav, t(0), ON).expect("the span found");
        let mid =
            Timestamp::from_micros(round.from.micros() + round.to.micros_since(round.from) / 2);
        let (mut env, means) = series_of(1, &[(0, 0.5, 1.0)]);
        env.gaps = vec![Gap {
            from: mid,
            to: round.to,
            reason: GapReason::Unknown,
        }];
        let (data, mut column_means) = answer_of(vec![(env, means)]);
        column_means.not_read = vec![SeriesNotRead {
            spans: vec![NotReadSpan {
                from: mid,
                to: round.to,
                cause: NotReadCause::Undecodable,
            }],
            left_out: 0,
        }];
        nav.sent(7, round, t(0), ON);
        assert!(nav.accept(7, &Ok((data, column_means))));
        let Some(Ok(answer)) = &nav.answer else {
            panic!("drawn: {:?}", nav.answer.is_some());
        };
        let (missing, unread) = lacking(&answer.data);
        assert_eq!(
            (missing, unread),
            (Vec::new(), vec![(mid.micros(), round.to.micros())])
        );
    }

    /// `nav` with its first look back at `t(0)` answered with data from its first column, and the span it found
    /// answered: the overview is drawn; returns that span's query.
    fn answered_overview(nav: &mut Navigator) -> NavRound {
        let first = ask(nav, t(0), ON, &answered()).expect("the first look back");
        assert!(first.fitting && nav.answer.is_none(), "{first:?}");
        let span = ask(nav, t(0), ON, &answered()).expect("the span found");
        assert!(matches!(nav.answer, Some(Ok(_))), "drawn");
        span
    }

    /// Item 310: "Refresh" or F5 asks the overview again at the next query: after a refusal from the start, after an
    /// answer its span again up to the clock; a query in flight is not doubled, and the one after its answer is the
    /// refresh.
    #[test]
    fn refresh_asks_the_overview_again_at_the_next_query() {
        let mut nav = refused_first_look_back();
        nav.refresh();
        assert_eq!(due_at(&mut nav, t(1), ON), Some(first_look_back(t(1))));
        let mut nav = Navigator::default();
        let span = answered_overview(&mut nav);
        assert_eq!(due_at(&mut nav, t(10), ON), None, "answered");
        nav.refresh();
        let again = due_at(&mut nav, t(10), ON).expect("refreshed");
        assert_eq!(again, on_grid(span.from, t(10)));
        nav.sent(8, again, t(10), ON);
        nav.refresh();
        assert_eq!(due_at(&mut nav, t(11), ON), None, "in flight");
        assert!(nav.accept(8, &answered()));
        assert_eq!(
            due_at(&mut nav, t(11), ON),
            Some(on_grid(again.from, t(11)))
        );
        nav.sent(9, on_grid(again.from, t(11)), t(11), ON);
        assert!(nav.accept(9, &answered()));
        assert_eq!(due_at(&mut nav, t(12), ON), None, "refreshed once");
    }

    /// Item 310: a new connection asks the overview again at the next query, an error of the previous connection from
    /// the start.
    #[test]
    fn a_new_connection_asks_the_overview_again() {
        let mut nav = refused_first_look_back();
        assert_eq!(due_at(&mut nav, t(1), AGAIN), Some(first_look_back(t(1))));
        let mut nav = Navigator::default();
        let span = answered_overview(&mut nav);
        assert_eq!(due_at(&mut nav, t(1), ON), None);
        assert_eq!(
            due_at(&mut nav, t(1), AGAIN),
            Some(on_grid(span.from, t(1)))
        );
    }

    /// Item 310 (BC-155): the refresh time is read on the wall clock. A clock gone back before the latest query makes
    /// the refresh due at once while the range end stays where the latest tick holds it (`App::range_end`), and the
    /// query ends there; a step back that stays after the latest query delays the refresh by the step; the clock
    /// standing still does not make it due. Before, the time was read on the range end, so that a clock set back an
    /// hour while the service recorded held a refusal an hour longer.
    #[test]
    fn a_clock_gone_back_makes_the_refresh_due() {
        let mut nav = refused_first_look_back();
        assert_eq!(nav.due_round(t(1), t(0), ON), None, "standing still");
        assert_eq!(
            nav.due_round(t(1), t(-3_600), ON),
            Some(first_look_back(t(1)))
        );
        // 200 s after the query the clock goes back 60 s: the refresh comes 60 s later, at the clock's 300 s.
        let mut nav = refused_first_look_back();
        assert_eq!(nav.due_round(t(200), t(140), ON), None, "60 s back");
        assert_eq!(nav.due_round(t(300), t(REFRESH_S - 1), ON), None);
        assert_eq!(
            nav.due_round(t(301), t(REFRESH_S), ON),
            Some(first_look_back(t(301)))
        );
        let mut nav = Navigator::default();
        let span = answered_overview(&mut nav);
        assert_eq!(
            nav.due_round(t(1), t(-86_400), ON),
            Some(on_grid(span.from, t(1)))
        );
    }

    /// `nav` with its first look back at `t(0)` answered with data in the last column of the year: the fitting pass
    /// after it is kept for the next query (an answer taken while Measurements is not shown); returns that pass.
    fn kept_fitting_pass(nav: &mut Navigator) -> NavRound {
        ask(nav, t(0), ON, &late()).expect("the first look back");
        let kept = nav.next.expect("a pass kept");
        assert!(kept.fitting && kept.to == t(0), "{kept:?}");
        kept
    }

    /// Item 310 (BC-3394): a pass kept from before "Refresh", F5, a new connection or the refresh time is asked up to
    /// the clock: a fitting pass from its start, a final pass on the grid from its start; without them it is sent as
    /// it is. Before, it was sent as it was: the answer of a fitting pass taken while another page was shown kept the
    /// next pass, and F5 a day later asked the span up to the day before, so that the overview drew the day since
    /// without data.
    #[test]
    fn a_pass_kept_from_before_a_refresh_is_asked_up_to_the_clock() {
        let day = t(86_400);
        let mut nav = Navigator::default();
        let kept = kept_fitting_pass(&mut nav);
        assert_eq!(due_at(&mut nav, t(1), ON), Some(kept), "as it is");
        let mut nav = Navigator::default();
        kept_fitting_pass(&mut nav);
        nav.refresh();
        let refreshed = NavRound { to: day, ..kept };
        assert_eq!(due_at(&mut nav, day, ON), Some(refreshed), "Refresh or F5");
        let mut nav = Navigator::default();
        kept_fitting_pass(&mut nav);
        assert_eq!(due_at(&mut nav, day, AGAIN), Some(refreshed), "connection");
        let mut nav = Navigator::default();
        kept_fitting_pass(&mut nav);
        assert_eq!(
            due_at(&mut nav, t(REFRESH_S), ON),
            Some(NavRound {
                to: t(REFRESH_S),
                ..kept
            }),
            "the refresh time"
        );
        // A final pass kept: data from the first column of the year.
        let mut nav = Navigator::default();
        ask(&mut nav, t(0), ON, &answered()).expect("the first look back");
        let last = nav.next.expect("the final pass kept");
        assert!(!last.fitting && last.to >= t(0), "{last:?}");
        nav.refresh();
        assert_eq!(due_at(&mut nav, day, ON), Some(on_grid(last.from, day)));
    }

    /// Item 310: a fitting pass kept from before a refresh that starts after the clock (gone back) is not asked: the
    /// search starts again from the first look back.
    #[test]
    fn a_kept_pass_after_a_clock_gone_back_starts_the_search_again() {
        let mut nav = Navigator::default();
        let kept = kept_fitting_pass(&mut nav);
        nav.refresh();
        let before = Timestamp::from_micros(kept.from.micros() - 1_000_000);
        assert_eq!(due_at(&mut nav, before, ON), Some(first_look_back(before)));
        assert_eq!(nav.fits, 0, "counted from the start");
    }

    /// A UTC instant: `h` o'clock on a UTC date.
    fn utc(y: i64, mo: i64, d: i64, h: i64) -> Timestamp {
        let days = days_from_civil(y, mo, d);
        Timestamp::from_micros((days * 86_400 + h * 3_600) * 1_000_000)
    }

    /// The x of `us` on a track `width` points wide over `(lo, hi)`, as `paint_marks` places it.
    fn x_on(us: i64, (lo, hi): (Timestamp, Timestamp), width: f32) -> f64 {
        f64::from(width) * (us - lo.micros()) as f64 / hi.micros_since(lo) as f64
    }

    /// Checks that the labelled marks of `marks` over `span` on a track `width` points wide are at least
    /// [`TIME_LABEL_GAP`] points apart and that each label names its month, and that the unlabelled marks are at
    /// least [`MIN_DAY_GAP`] points apart.
    fn assert_spaced_with_months(marks: &Marks, span: (Timestamp, Timestamp), width: f32) {
        assert!(marks.labelled.len() >= 2, "{width}: {marks:?}");
        for pair in marks.labelled.windows(2) {
            let gap = x_on(pair[1].0, span, width) - x_on(pair[0].0, span, width);
            assert!(gap >= TIME_LABEL_GAP, "{gap} points on {width}: {pair:?}");
        }
        for (_, label) in &marks.labelled {
            assert!(MONTHS.iter().any(|m| label.contains(m)), "{label}");
        }
        for pair in marks.unlabelled.windows(2) {
            let gap = x_on(pair[1], span, width) - x_on(pair[0], span, width);
            assert!(gap >= f64::from(MIN_DAY_GAP), "unlabelled {gap} on {width}");
        }
    }

    /// Item 295 (BC-2967): a year of history (the navigator's first look back) on the tracks of pages 1 090, 1 350
    /// and 2 213 points wide is labelled at the starts of months, at least 90 points apart, each label naming its
    /// month and year, with unlabelled marks on Mondays or local midnights; in the day-first and the en-US profiles.
    /// Before, every Monday was labelled "Mon 05": 20.6, 25.6 and 42 points apart.
    #[test]
    fn a_year_of_history_is_labelled_by_months_at_least_90_points_apart() {
        let span = (utc(2025, 11, 15, 12), utc(2026, 11, 16, 12));
        for profile in [FormatProfile::day_first(), FormatProfile::en_us()] {
            for width in [1_078.0, 1_338.0, 2_201.0] {
                assert_spaced_with_months(&overview_marks(&profile, span, width), span, width);
            }
            let narrow = overview_marks(&profile, span, 1_078.0);
            let labels: Vec<&str> = narrow.labelled.iter().map(|(_, l)| l.as_str()).collect();
            assert_eq!(
                labels,
                [
                    "Jan 2026", "Mar 2026", "May 2026", "Jul 2026", "Sep 2026", "Nov 2026"
                ]
            );
            assert_eq!(overview_marks(&profile, span, 1_338.0).labelled.len(), 12);
        }
    }

    /// Item 295 (BC-2967): the 42 days of history of the development PC are labelled every second local midnight on
    /// a 2 201-point track and on Mondays on a 1 078-point track, at least 90 points apart, each label with its month
    /// ("Tue 06 Oct"). Before, they read "Tue 06", and nothing on the overview named a month.
    #[test]
    fn weeks_of_history_are_labelled_by_days_with_their_month() {
        let span = (utc(2026, 10, 5, 12), utc(2026, 11, 16, 12));
        for profile in [FormatProfile::day_first(), FormatProfile::en_us()] {
            for width in [1_078.0, 2_201.0] {
                assert_spaced_with_months(&overview_marks(&profile, span, width), span, width);
            }
            let first = |width| {
                overview_marks(&profile, span, width)
                    .labelled
                    .first()
                    .map(|(_, l)| l.clone())
            };
            assert_eq!(first(2_201.0).as_deref(), Some("Tue 06 Oct"));
            assert_eq!(first(1_078.0).as_deref(), Some("Mon 12 Oct"));
        }
    }

    /// AGENTS.md section 15, BC-763: spans and widths that cannot be drawn give no marks or a bounded few, at once.
    #[test]
    fn absurd_spans_and_widths_give_bounded_marks() {
        let profile = FormatProfile::day_first();
        let times = [i64::MIN, -1, 0, 1_790_000_000_000_000, i64::MAX].map(Timestamp::from_micros);
        for lo in times {
            for hi in times {
                for width in [f32::NAN, f32::INFINITY, -1.0, 0.0, 1e-3, 640.0, 1e9] {
                    let marks = overview_marks(&profile, (lo, hi), width);
                    assert!(
                        marks.labelled.len() <= 10_001 && marks.unlabelled.len() <= 10_001,
                        "{lo:?}..{hi:?} on {width}"
                    );
                }
            }
        }
    }
}
