//! Gaps drawn by cause (UIR-28, UIF-34). A chart shades, at full height, only the intervals where all its series
//! lack data; where only some do, their lines are broken already and nothing is shaded. Each cause has one pattern,
//! the same in both themes: no data a light fill, sleep a light hatch, the service stopped a flat grey, a crash or a
//! full disk grey with a red marker at the top, and a clock change a dashed vertical line. No text is drawn inside a
//! span: the cause and the duration are in the cursor read-out and the chart's gap line.
//!
//! Item 585 (BC-3546): where the service did not read the stored data of the series (a block that does not decode, or
//! one moved to quarantine; protocol 11), the parts of no data are drawn as not read, a solid grey, the one the
//! Timeline draws such time in (item 531), and named "not read" in the cursor read-out and the gap line.

use super::HistoryData;
use crate::ui::model::SeriesInfo;
use eframe::egui;
use perfy_model::identity::SeriesId;
use perfy_model::time::Timestamp;
use perfy_wire::ui::{Gap, GapReason, MAX_SERIES_NOT_READ, SeriesEnvelope, SeriesNotRead};
use std::collections::BTreeMap;

/// How a gap cause is drawn.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GapPattern {
    /// A light fill: no data, cause unknown (also the span before a series' first sample).
    NoData,
    /// A light hatch: the machine slept.
    Hatch,
    /// A flat grey: the service was stopped.
    Flat,
    /// A flat grey with a red marker at the top: a crash or a full disk.
    Marked,
    /// A dashed vertical line at its start: the clock changed.
    DashedLine,
}

/// The pattern of a gap cause.
pub fn gap_pattern(reason: GapReason) -> GapPattern {
    match reason {
        GapReason::Unknown => GapPattern::NoData,
        GapReason::Suspend => GapPattern::Hatch,
        GapReason::ServiceStopped | GapReason::RecordingStopped => GapPattern::Flat,
        GapReason::Crash | GapReason::DiskFull => GapPattern::Marked,
        GapReason::TimeStep => GapPattern::DashedLine,
    }
}

/// The causes by [`rank`], lowest first.
const BY_RANK: [GapReason; 7] = [
    GapReason::Unknown,
    GapReason::TimeStep,
    GapReason::Suspend,
    GapReason::ServiceStopped,
    GapReason::RecordingStopped,
    GapReason::DiskFull,
    GapReason::Crash,
];

/// Which cause names an interval where gaps of several causes overlap: the most specific one.
fn rank(reason: GapReason) -> u8 {
    match reason {
        GapReason::Unknown => 0,
        GapReason::TimeStep => 1,
        GapReason::Suspend => 2,
        GapReason::ServiceStopped => 3,
        // The user's own stop names a span the service was also stopped in.
        GapReason::RecordingStopped => 4,
        GapReason::DiskFull => 5,
        GapReason::Crash => 6,
    }
}

/// A gap interval in microseconds since 1970: from, to and cause.
pub type Interval = (i64, i64, GapReason);

/// The gap of `gaps` that holds `t` (`from <= t < to`): where several do, the one of the most specific cause, as the
/// shading names their common time ([`merge`]), then the shortest (item 311: the store sends a series' gaps in parts
/// that do not overlap, but a gap of several series, or of an older service, may hold another).
pub fn at<'a>(gaps: impl IntoIterator<Item = &'a Gap>, t: Timestamp) -> Option<&'a Gap> {
    gaps.into_iter()
        .filter(|g| g.from <= t && t < g.to)
        .max_by_key(|g| (rank(g.reason), std::cmp::Reverse(g.to.micros_since(g.from))))
}

/// The intervals of `env` without data in an answer from `from` to `to`, sorted and merged: its gaps, and the span
/// before its first column when no gap covers it (a reply need not report the span before a series' first sample).
pub fn lacking(env: &SeriesEnvelope, data: &HistoryData) -> Vec<Interval> {
    let mut v: Vec<Interval> = env
        .gaps
        .iter()
        .map(|g| (g.from.micros(), g.to.micros(), g.reason))
        .collect();
    if let Some(start) = first_sample(env, data)
        && start > data.from.micros()
    {
        v.push((data.from.micros(), start, GapReason::Unknown));
    }
    merge(v)
}

/// The start of the first column of `env` with a sample in `data`, in microseconds since 1970.
fn first_sample(env: &SeriesEnvelope, data: &HistoryData) -> Option<i64> {
    let first = env.columns.first()?;
    let span = i128::from(data.to.micros_since(data.from));
    let start = i128::from(data.from.micros())
        + i128::from(first.index) * span / i128::from(data.px.max(1));
    Some(i64::try_from(start).unwrap_or(data.from.micros()))
}

/// Appends `piece` to `out`, joined to the last interval when it continues it with the same cause.
fn push_joined(out: &mut Vec<Interval>, piece: Interval) {
    match out.last_mut() {
        Some(last) if last.1 == piece.0 && last.2 == piece.2 && piece.0 < piece.1 => {
            last.1 = piece.1;
        }
        _ => out.push(piece),
    }
}

/// Sorts intervals and makes them disjoint: where several overlap, the piece takes the highest-ranked cause; pieces
/// of one cause that touch are joined, and pieces of different causes stay apart, so that a gap the collector sends in
/// parts (no data, a sleep inside it, no data: item 311) keeps each part's cause. An instant (a clock change) stays
/// only outside every interval; an interval that ends before it starts is dropped.
fn merge(v: Vec<Interval>) -> Vec<Interval> {
    // The ends of the intervals: position, whether one starts there, the rank of its cause.
    let mut ends: Vec<(i64, bool, u8)> = Vec::with_capacity(v.len().saturating_mul(2));
    let mut instants: Vec<Interval> = Vec::new();
    for (a, b, r) in v {
        match a.cmp(&b) {
            std::cmp::Ordering::Less => {
                ends.push((a, true, rank(r)));
                ends.push((b, false, rank(r)));
            }
            std::cmp::Ordering::Equal => instants.push((a, b, r)),
            std::cmp::Ordering::Greater => {}
        }
    }
    ends.sort_unstable_by_key(|e| e.0);
    // The intervals over the current piece, per rank.
    let mut over = [0usize; BY_RANK.len()];
    let mut out: Vec<Interval> = Vec::with_capacity(ends.len() / 2);
    let mut at: Option<i64> = None;
    for (x, starts, r) in ends {
        let top = over
            .iter()
            .rposition(|n| *n > 0)
            .and_then(|i| BY_RANK.get(i));
        if let (Some(a), Some(top)) = (at, top)
            && a < x
        {
            push_joined(&mut out, (a, x, *top));
        }
        if let Some(n) = over.get_mut(usize::from(r)) {
            *n = if starts {
                n.saturating_add(1)
            } else {
                n.saturating_sub(1)
            };
        }
        at = Some(x);
    }
    let inside = |t: i64| out.iter().any(|&(a, b, _)| a <= t && t <= b);
    let alone: Vec<Interval> = instants.into_iter().filter(|i| !inside(i.0)).collect();
    if !alone.is_empty() {
        out.extend(alone);
        out.sort_by_key(|i| (i.0, i.1));
        out.dedup();
    }
    out
}

/// The intersection of two sorted, merged lists, in one pass; a piece keeps the higher-ranked cause of the two, and
/// touching pieces of one cause are joined.
fn intersect(x: &[Interval], y: &[Interval]) -> Vec<Interval> {
    let (mut i, mut j) = (0, 0);
    let mut out = Vec::new();
    while let (Some(&xi), Some(&yj)) = (x.get(i), y.get(j)) {
        let (a, b) = (xi.0.max(yj.0), xi.1.min(yj.1));
        if a < b || (a == b && xi.0 == xi.1 && yj.0 == yj.1) {
            let r = if rank(yj.2) > rank(xi.2) { yj.2 } else { xi.2 };
            push_joined(&mut out, (a, b, r));
        }
        if xi.1 < yj.1 {
            i += 1;
        } else {
            j += 1;
        }
    }
    out
}

/// The intervals where every value series of a chart that has data in the answer lacks it ([`value_series`]: a limit
/// drawn with them is context, BC-2966), hidden series included (a gap belongs to the time range). Series without
/// any column in the answer do not count. A gap that every series shares (the service stopped, sleep) is one
/// interval, shaded once.
pub fn chart_gaps(infos: &[&SeriesInfo], data: &HistoryData) -> Vec<Interval> {
    let mut lists = value_series(infos)
        .into_iter()
        .filter_map(|i| data.envelopes.get(&i.id))
        .filter(|e| !e.columns.is_empty())
        .map(|e| lacking(e, data));
    let Some(first) = lists.next() else {
        return Vec::new();
    };
    lists.fold(first, |acc, l| intersect(&acc, &l))
}

/// The gaps the collector reports for `env`, as intervals, merged.
fn reported(env: &SeriesEnvelope) -> Vec<Interval> {
    merge(
        env.gaps
            .iter()
            .map(|g| (g.from.micros(), g.to.micros(), g.reason))
            .collect(),
    )
}

/// The page's gaps (PA-10): from the start of the page range `from` to the first sample of any series in the
/// charts' `answers` (no data: the collector did not run yet, or the store does not reach back), and the gaps the
/// collector reports for every series with data in them (sleep, the service stopped: its own). Over the answer of
/// the navigator's series this is the collector's own gaps ([`collector_lacking`], the status line's since item
/// 296); over the charts' answers, the page's gaps until that answer is there. Each chart's line counts the page's
/// set with its own series' gaps ([`chart_lacking`]), so that the lines count the same gap alike.
pub fn page_lacking<'a>(
    answers: impl IntoIterator<Item = &'a HistoryData>,
    from: Timestamp,
) -> Vec<Interval> {
    let series: Vec<(&SeriesEnvelope, &HistoryData)> = answers
        .into_iter()
        .flat_map(|data| {
            data.envelopes
                .values()
                .filter(|e| !e.columns.is_empty())
                .map(move |e| (e, data))
        })
        .collect();
    let mut out = series
        .iter()
        .map(|(e, _)| reported(e))
        .reduce(|acc, l| intersect(&acc, &l))
        .unwrap_or_default();
    let first = series.iter().filter_map(|(e, d)| first_sample(e, d)).min();
    if let Some(first) = first
        && first > from.micros()
    {
        out.push((from.micros(), first, GapReason::Unknown));
    }
    merge(out)
}

/// The collector's own gaps in `data`, an answer of its witness series over the page range (item 296,
/// `navigator::page_series`: the processors' Load, the memory in use and the collector's own working set, read by
/// different providers whenever the collector records): where every one of them with a sample in the answer lacks
/// data, each piece named by the most specific cause they report for it, with the time from the answer's start to
/// their first sample ([`page_lacking`]). A sleep, a stop of recording, a full disk or a clock change leaves every
/// witness without data, so it is in what they share. A hole of one of them alone, a provider that failed for a while,
/// is not the collector's, whatever its cause (BC-2974): a service before item 311 named a series' gap after any event
/// inside it, so that a witness without a sample over a week with one sleep, or a hole of the Load of three hours
/// around a sleep of 10 s, read as a sleep over its whole length; since item 311 the store sends such a gap in parts,
/// the sleep apart. When none of them has a sample, the gaps they all report, else the whole answer without data.
pub fn collector_lacking(data: &HistoryData) -> Vec<Interval> {
    if data.envelopes.values().any(|e| !e.columns.is_empty()) {
        return page_lacking([data], data.from);
    }
    let reported = data
        .envelopes
        .values()
        .map(reported)
        .reduce(|acc, l| intersect(&acc, &l))
        .unwrap_or_default();
    if reported.is_empty() {
        vec![(data.from.micros(), data.to.micros(), GapReason::Unknown)]
    } else {
        reported
    }
}

/// The series of a chart whose gaps it counts and shades (item 296, CH14 of the 2026-11-16 review note, BC-2966): its
/// value series, without the limits drawn with them (`defaults::LIMITS`: the HTC limit with Tctl, the PPT, TDC and EDC
/// limits), which are context; all of them when the chart holds nothing but limits.
fn value_series<'a>(infos: &[&'a SeriesInfo]) -> Vec<&'a SeriesInfo> {
    let values: Vec<&SeriesInfo> = infos
        .iter()
        .copied()
        .filter(|i| !super::defaults::is_limit(i.metric()))
        .collect();
    if values.is_empty() {
        infos.to_vec()
    } else {
        values
    }
}

/// The gaps of a chart (UIR-02, PA-10): the page's gaps `page` in which its value series have no sample
/// ([`holds_data`], item 296, BC-2974), and the gaps reported for each of its value series with data in the answer
/// ([`value_series`]: not the limits drawn with them), merged, so that a gap several series share is one interval;
/// and the span before the first sample of its value series when it is longer than the page's at the answer's start
/// by more than a column and 5 s ([`leading`], item 296, BC-2974), as no data. A chart none of whose value series has
/// a sample in the answer is one gap over the answer's whole range (LA-02: it read as data with the page's gap of a
/// few seconds).
pub fn chart_lacking(
    infos: &[&SeriesInfo],
    data: &HistoryData,
    page: &[Interval],
) -> Vec<Interval> {
    let infos = value_series(infos);
    let with_data: Vec<&SeriesEnvelope> = infos
        .iter()
        .filter_map(|i| data.envelopes.get(&i.id))
        .filter(|e| !e.columns.is_empty())
        .collect();
    if with_data.is_empty() && !infos.is_empty() {
        let whole = (data.from.micros(), data.to.micros(), GapReason::Unknown);
        return merge(page.iter().copied().chain([whole]).collect());
    }
    // AGENTS.md section 15: a gap of the page in which the chart's own series sample is not the chart's.
    let page: Vec<Interval> = page
        .iter()
        .copied()
        .filter(|&(a, b, _)| !holds_data(&with_data, data, (a, b)))
        .collect();
    let own = with_data.iter().copied().flat_map(reported);
    let counted = merge(page.iter().copied().chain(own).collect());
    match leading(&with_data, data, &page) {
        Some(span) => with_uncovered(counted, span),
        None => counted,
    }
}

/// The least time, in µs, between a sample of a chart's series and an end of a gap of the page for the gap to hold
/// that sample ([`holds_data`]): after a sleep or a stop of the collector, its providers start again within a second
/// or two of each other.
const INSIDE_US: i64 = 5_000_000;

/// Whether one of `with_data` has a column in `data` that starts inside `(a, b)`, more than one column and
/// [`INSIDE_US`] from its ends: the chart has data in that gap of the page, which is then not the chart's (AGENTS.md
/// section 15, BC-2974). The columns are in index order, as the store writes them; out of order, a column may be
/// missed, never a panic.
fn holds_data(with_data: &[&SeriesEnvelope], data: &HistoryData, (a, b): (i64, i64)) -> bool {
    let from = i128::from(data.from.micros());
    let span = i128::from(data.to.micros_since(data.from));
    let px = i128::from(data.px.max(1));
    if span <= 0 {
        return false;
    }
    let margin = (span / px).max(i128::from(INSIDE_US));
    let (lo, hi) = (i128::from(a) + margin, i128::from(b) - margin);
    if lo >= hi {
        return false;
    }
    let start = |index: u16| from + i128::from(index) * span / px;
    with_data.iter().any(|e| {
        let i = e.columns.partition_point(|c| start(c.index) < lo);
        e.columns.get(i).is_some_and(|c| start(c.index) < hi)
    })
}

/// The span before the first sample of a chart's value series `with_data` in `data` that the page's gaps `page` do
/// not cover at the answer's start, as (from, to) in µs, when it is longer than one column and than [`INSIDE_US`]
/// (item 296, BC-2974): the chart shades it ([`chart_gaps`]), so its gap line counts it (the first minutes of the
/// saturation scores, a frame rate captured from later on). Shorter, it is the place of a sample in its column, or a
/// provider that started a second after the one that ends the page's span (the memory's a second before the Load's).
fn leading(
    with_data: &[&SeriesEnvelope],
    data: &HistoryData,
    page: &[Interval],
) -> Option<(i64, i64)> {
    let first = with_data
        .iter()
        .filter_map(|e| first_sample(e, data))
        .min()?;
    let from = data.from.micros();
    // Through the page's gaps that follow each other from the start (the parts of one gap touch, item 311).
    let covered = page.iter().fold(
        from,
        |at, &(a, b, _)| {
            if a <= at && at < b { b } else { at }
        },
    );
    let column = data.to.micros_since(data.from) / i64::from(data.px.max(1));
    (first.saturating_sub(covered) > column.max(INSIDE_US)).then_some((covered, first))
}

/// `counted` (sorted and merged) with the parts of `(a, b)` it does not cover, as no data: a part next to an interval
/// of the same cause joins it, and one beside another cause stays apart, so that a sleep inside the span keeps its
/// cause and its length.
fn with_uncovered(counted: Vec<Interval>, (a, b): (i64, i64)) -> Vec<Interval> {
    let mut parts = Vec::new();
    let mut at = a;
    for &(x, y, _) in &counted {
        if at >= b {
            break;
        }
        if y <= at {
            continue;
        }
        if x > at {
            parts.push((at, x.min(b), GapReason::Unknown));
        }
        at = at.max(y);
    }
    if at < b {
        parts.push((at, b, GapReason::Unknown));
    }
    let mut all: Vec<Interval> = counted.into_iter().chain(parts).collect();
    all.sort_by_key(|i| (i.0, i.1));
    let mut out: Vec<Interval> = Vec::with_capacity(all.len());
    for (x, y, r) in all {
        match out.last_mut() {
            Some(last) if x <= last.1 && r == last.2 => last.1 = last.1.max(y),
            _ => out.push((x, y, r)),
        }
    }
    out
}

/// Item 585 (BC-3546, BC-977): the spans of an answer's range whose stored data the service did not read (a stored
/// block that does not decode, or a raw block moved to quarantine where the query read raw data; protocol 11), per
/// series, in µs: cut to the answer's range, sorted, merged where they overlap or touch, at most
/// [`MAX_SERIES_NOT_READ`] per series (the newest), whatever the pipe sent; with the count of the spans left out (by
/// the service, or past that bound here), saturated. The envelopes have gaps there, of the cause the store gives them;
/// a chart draws the parts of no data (cause unknown) inside them as not read ([`split_not_read`]), not as time without
/// data.
///
/// Review 585-window-3: the counts left out are kept per series ([`NotRead::left_out_among`]), so that a chart counts
/// only those of the series whose spans it draws.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct NotRead {
    spans: BTreeMap<SeriesId, Vec<(i64, i64)>>,
    /// Per series, the spans the service left out past its bound, and those left out here, saturated.
    left_out: BTreeMap<SeriesId, u32>,
}

impl NotRead {
    /// The not-read part of an answer over `range`: one entry of `not_read` per id of `ids`, in the same order; extra
    /// entries or ids are left out.
    pub fn of(
        range: (Timestamp, Timestamp),
        ids: impl IntoIterator<Item = SeriesId>,
        not_read: &[SeriesNotRead],
    ) -> NotRead {
        let mut out = NotRead::default();
        let mut raw: BTreeMap<SeriesId, Vec<(i64, i64)>> = BTreeMap::new();
        for (id, n) in ids.into_iter().zip(not_read) {
            out.count_left_out(id, n.left_out);
            raw.entry(id)
                .or_default()
                .extend(n.spans.iter().map(|s| (s.from.micros(), s.to.micros())));
        }
        for (id, list) in raw {
            out.add(id, list, range);
        }
        out
    }

    /// The not-read part of a derived series `id` of an answer over `range` (the power chart's estimate): `spans` in
    /// µs, in any order, and `left_out`, the count left out of the series it is derived from (review 585-tests-5).
    pub fn one(
        id: SeriesId,
        (spans, left_out): (Vec<(i64, i64)>, u32),
        range: (Timestamp, Timestamp),
    ) -> NotRead {
        let mut out = NotRead::default();
        out.count_left_out(id, left_out);
        out.add(id, spans, range);
        out
    }

    /// Adds `n` to the count left out of `id`, saturated.
    fn count_left_out(&mut self, id: SeriesId, n: u32) {
        if n > 0 {
            let count = self.left_out.entry(id).or_default();
            *count = count.saturating_add(n);
        }
    }

    /// Review 585-window-3: the count of older spans left out among the series `ids`: the largest of their counts. The
    /// series of one chart or of the page's witnesses are sampled together, so the spans one leaves out lie mostly at
    /// the times another leaves out; a sum would count the same time once per series (32 logical processors with 10
    /// spans left out each at the same times are 10 spans, not 320).
    pub fn left_out_among(&self, ids: impl IntoIterator<Item = SeriesId>) -> u32 {
        ids.into_iter()
            .filter_map(|id| self.left_out.get(&id).copied())
            .max()
            .unwrap_or(0)
    }

    /// The largest count left out among every series ([`NotRead::left_out_among`]).
    pub fn left_out_max(&self) -> u32 {
        self.left_out.values().copied().max().unwrap_or(0)
    }

    /// Adds `spans` of `id`, cut to `range`, sorted, merged and bounded.
    fn add(&mut self, id: SeriesId, spans: Vec<(i64, i64)>, (from, to): (Timestamp, Timestamp)) {
        let (from, to) = (from.micros(), to.micros());
        let mut list: Vec<(i64, i64)> = spans
            .into_iter()
            .map(|(a, b)| (a.max(from), b.min(to)))
            .filter(|(a, b)| a < b)
            .collect();
        list.sort_unstable();
        let mut merged: Vec<(i64, i64)> = Vec::with_capacity(list.len());
        for (a, b) in list {
            match merged.last_mut() {
                Some(last) if a <= last.1 => last.1 = last.1.max(b),
                _ => merged.push((a, b)),
            }
        }
        if merged.len() > MAX_SERIES_NOT_READ {
            let over = merged.len() - MAX_SERIES_NOT_READ;
            merged.drain(..over);
            self.count_left_out(id, u32::try_from(over).unwrap_or(u32::MAX));
        }
        if !merged.is_empty() {
            self.spans.insert(id, merged);
        }
    }

    /// The spans of `id`, in time order without overlap.
    pub fn of_series(&self, id: SeriesId) -> &[(i64, i64)] {
        self.spans.get(&id).map_or(&[], Vec::as_slice)
    }

    /// The span of `id` that holds `t` (µs), found by bisection.
    pub fn at(&self, id: SeriesId, t: i64) -> Option<(i64, i64)> {
        let spans = self.of_series(id);
        let i = spans.partition_point(|s| s.1 <= t);
        spans.get(i).copied().filter(|s| s.0 <= t)
    }

    /// Whether no series has a span.
    pub fn is_empty(&self) -> bool {
        self.spans.is_empty()
    }
}

/// Review 585-window-3: not-read spans of a chart or of the page (µs, in time order, merged) with the count of older
/// spans left out among their series ([`NotRead::left_out_among`]).
pub type Unread<'a> = (&'a [(i64, i64)], u32);

/// Item 585: the union of the not-read spans of a chart's value series ([`value_series`]: not the limits drawn with
/// them), hidden ones included, as a gap belongs to the time range: in time order, merged where they overlap or touch.
pub fn chart_not_read(infos: &[&SeriesInfo], data: &HistoryData) -> Vec<(i64, i64)> {
    if data.not_read.is_empty() {
        return Vec::new();
    }
    let mut all: Vec<(i64, i64)> = value_series(infos)
        .iter()
        .flat_map(|i| data.not_read.of_series(i.id).iter().copied())
        .collect();
    all.sort_unstable();
    let mut out: Vec<(i64, i64)> = Vec::with_capacity(all.len());
    for (a, b) in all {
        match out.last_mut() {
            Some(last) if a <= last.1 => last.1 = last.1.max(b),
            _ => out.push((a, b)),
        }
    }
    out
}

/// Review 585-window-3: the count of older spans left out among a chart's value series ([`value_series`], those whose
/// spans [`chart_not_read`] draws; not the limits drawn with them): [`NotRead::left_out_among`].
pub fn chart_left_out(infos: &[&SeriesInfo], data: &HistoryData) -> u32 {
    data.not_read
        .left_out_among(value_series(infos).iter().map(|i| i.id))
}

/// Item 585: the union of the not-read spans of every series of `answers`, in time order, merged where they overlap or
/// touch: what the page's gaps of no data, where every witness lacks data, count as not read; review 585-window-3: with
/// the largest count of older spans left out among those series ([`NotRead::left_out_max`]).
pub fn all_not_read<'a>(
    answers: impl IntoIterator<Item = &'a HistoryData>,
) -> (Vec<(i64, i64)>, u32) {
    let mut left_out = 0u32;
    let mut all: Vec<(i64, i64)> = answers
        .into_iter()
        .flat_map(|d| {
            left_out = left_out.max(d.not_read.left_out_max());
            d.not_read.spans.values().flatten().copied()
        })
        .collect();
    all.sort_unstable();
    let mut out: Vec<(i64, i64)> = Vec::with_capacity(all.len());
    for (a, b) in all {
        match out.last_mut() {
            Some(last) if a <= last.1 => last.1 = last.1.max(b),
            _ => out.push((a, b)),
        }
    }
    (out, left_out)
}

/// Item 585 (BC-3546): `gaps` (sorted and merged) with the parts of no data (cause unknown) inside `unread` (in time
/// order without overlap) taken out, and those parts, merged: a chart draws them as not read. A gap of a known cause
/// (sleep, recording stopped, a full disk, a clock change) keeps its part inside a not-read span, as that cause, not the
/// stored data, says why the time has no data. The service sends a stop of the service and a crash as gaps of unknown
/// cause (`ipc::handlers::gap_reason` in perfy-collector), so such time inside a span is drawn as not read. Each gap
/// finds the spans that meet it by bisection.
pub fn split_not_read(
    gaps: &[Interval],
    unread: &[(i64, i64)],
) -> (Vec<Interval>, Vec<(i64, i64)>) {
    if unread.is_empty() {
        return (gaps.to_vec(), Vec::new());
    }
    let mut kept: Vec<Interval> = Vec::with_capacity(gaps.len());
    let mut read: Vec<(i64, i64)> = Vec::new();
    for &(a, b, reason) in gaps {
        if reason != GapReason::Unknown || a >= b {
            kept.push((a, b, reason));
            continue;
        }
        let first = unread.partition_point(|s| s.1 <= a);
        let mut at = a;
        for &(x, y) in unread.get(first..).unwrap_or_default() {
            if x >= b {
                break;
            }
            let (x, y) = (x.max(at), y.min(b));
            if x > at {
                kept.push((at, x, reason));
            }
            if x < y {
                match read.last_mut() {
                    Some(last) if last.1 >= x => last.1 = last.1.max(y),
                    _ => read.push((x, y)),
                }
            }
            at = at.max(y);
        }
        if at < b {
            kept.push((at, b, reason));
        }
    }
    (kept, read)
}

/// Item 585: what a chart shades: its gaps ([`chart_gaps`]) without the parts of no data inside the not-read spans of
/// its value series, and those parts ([`split_not_read`]). A chart none of whose value series has a sample in the
/// answer shades no gap (LA-02) but its not-read spans, whole.
pub fn chart_shading(
    infos: &[&SeriesInfo],
    data: &HistoryData,
) -> (Vec<Interval>, Vec<(i64, i64)>) {
    let gaps = chart_gaps(infos, data);
    let unread = chart_not_read(infos, data);
    let sampled = value_series(infos)
        .iter()
        .filter_map(|i| data.envelopes.get(&i.id))
        .any(|e| !e.columns.is_empty());
    if sampled {
        split_not_read(&gaps, &unread)
    } else {
        (gaps, unread)
    }
}

/// Item 585: the grey of a not-read span on a chart: the Timeline's (item 531), a solid fill of the weak text colour
/// at 45 % (`timeline::Colours::not_read`), so that the two pages draw such time alike.
pub fn not_read_fill(visuals: &egui::Visuals) -> egui::Color32 {
    visuals.weak_text_color().gamma_multiply(0.45)
}

/// Item 585: paints the not-read spans `unread` (µs) on `rect` in [`not_read_fill`], where `x_of` gives the screen x of
/// an instant.
pub fn paint_not_read(
    ui: &egui::Ui,
    rect: egui::Rect,
    unread: &[(i64, i64)],
    x_of: impl Fn(Timestamp) -> f32,
) {
    let painter = ui.painter().with_clip_rect(rect);
    let fill = not_read_fill(ui.visuals());
    for &(a, b) in unread {
        let (a, b) = (
            x_of(Timestamp::from_micros(a)),
            x_of(Timestamp::from_micros(b)),
        );
        let b = b.max(a + 1.0);
        let span = egui::Rect::from_x_y_ranges(a..=b, rect.y_range()).intersect(rect);
        if span.is_positive() {
            painter.rect_filled(span, 0.0, fill);
        }
    }
}

/// The grey of the gap patterns, at `alpha`.
fn grey(alpha: u8) -> egui::Color32 {
    egui::Color32::from_rgba_unmultiplied(128, 128, 128, alpha)
}

/// Paints one gap of `pattern` over the screen x range `a` to `b` of `rect`, clipped to `rect`.
pub fn paint(
    painter: &egui::Painter,
    rect: egui::Rect,
    (a, b): (f32, f32),
    pattern: GapPattern,
    error: egui::Color32,
) {
    let b = b.max(a + 1.0);
    let span = egui::Rect::from_x_y_ranges(a..=b, rect.y_range()).intersect(rect);
    if !span.is_positive() && pattern != GapPattern::DashedLine {
        return;
    }
    match pattern {
        GapPattern::NoData => {
            painter.rect_filled(span, 0.0, grey(28));
        }
        GapPattern::Flat => {
            painter.rect_filled(span, 0.0, grey(72));
        }
        GapPattern::Marked => {
            painter.rect_filled(span, 0.0, grey(72));
            let marker = egui::Rect::from_x_y_ranges(span.x_range(), span.top()..=span.top() + 3.0);
            painter.rect_filled(marker, 0.0, error);
        }
        GapPattern::Hatch => {
            painter.rect_filled(span, 0.0, grey(16));
            let clip = painter.with_clip_rect(span);
            let stroke = egui::Stroke::new(1.0, grey(110));
            let h = span.height();
            let mut x = span.left() - h;
            while x < span.right() {
                clip.line_segment(
                    [egui::pos2(x, span.bottom()), egui::pos2(x + h, span.top())],
                    stroke,
                );
                x += 6.0;
            }
        }
        GapPattern::DashedLine => {
            if rect.x_range().contains(a) {
                painter.extend(egui::Shape::dashed_line(
                    &[egui::pos2(a, rect.top()), egui::pos2(a, rect.bottom())],
                    egui::Stroke::new(1.5, grey(200)),
                    4.0,
                    3.0,
                ));
            }
        }
    }
}

/// Paints `gaps` (microsecond intervals) on `rect`, where `x_of` gives the screen x of an instant.
pub fn paint_all(
    ui: &egui::Ui,
    rect: egui::Rect,
    gaps: &[Interval],
    x_of: impl Fn(Timestamp) -> f32,
) {
    let painter = ui.painter().with_clip_rect(rect);
    let error = ui.visuals().error_fg_color;
    for &(a, b, reason) in gaps {
        let (a, b) = (
            x_of(Timestamp::from_micros(a)),
            x_of(Timestamp::from_micros(b)),
        );
        paint(&painter, rect, (a, b), gap_pattern(reason), error);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::model::Domain;
    use perfy_model::identity::{EntityKey, SeriesId};
    use perfy_wire::ui::{Column, Gap, Tier};

    fn info(id: u32) -> SeriesInfo {
        let desc = perfy_model::metrics::desc("cpu.busy", EntityKey::cpu_package(0), "pdh-cpu")
            .expect("catalogued");
        SeriesInfo {
            id: SeriesId(id),
            desc,
            domain: Domain::Cpu,
            metric_label: "Load".to_owned(),
            entity_label: format!("Series {id}"),
        }
    }

    fn s(x: i64) -> i64 {
        x * 1_000_000
    }

    fn gap(a: i64, b: i64, reason: GapReason) -> Gap {
        Gap {
            from: Timestamp::from_micros(s(a)),
            to: Timestamp::from_micros(s(b)),
            reason,
        }
    }

    /// An answer over 100 s in 100 columns where each series has data in column 0 and `gaps`.
    fn answer(series: &[(u32, Vec<Gap>)]) -> HistoryData {
        HistoryData {
            request: 1,
            from: Timestamp::from_micros(0),
            to: Timestamp::from_micros(s(100)),
            px: 100,
            tier: Tier::Raw,
            envelopes: series
                .iter()
                .map(|(id, gaps)| {
                    (
                        SeriesId(*id),
                        SeriesEnvelope {
                            id: SeriesId(*id),
                            columns: vec![Column {
                                index: 0,
                                first: 0.5,
                                min: 0.5,
                                max: 0.5,
                                last: 0.5,
                            }],
                            gaps: gaps.clone(),
                        },
                    )
                })
                .collect(),
            not_read: Default::default(),
        }
    }

    /// UIR-28: two series with one shared gap and one gap of their own give exactly one shaded span.
    #[test]
    fn a_shared_gap_is_one_span_and_own_gaps_are_not_shaded() {
        let infos = [info(1), info(2)];
        let refs: Vec<&SeriesInfo> = infos.iter().collect();
        let data = answer(&[
            (
                1,
                vec![
                    gap(10, 20, GapReason::Suspend),
                    gap(40, 50, GapReason::Unknown),
                ],
            ),
            (
                2,
                vec![
                    gap(10, 20, GapReason::Suspend),
                    gap(70, 80, GapReason::Unknown),
                ],
            ),
        ]);
        assert_eq!(
            chart_gaps(&refs, &data),
            [(s(10), s(20), GapReason::Suspend)]
        );
    }

    /// PA-10: the page counts the gaps every series shares and the range before the first sample of any series;
    /// a chart counts those and its own series' gaps, a gap several series share once.
    #[test]
    fn the_page_and_its_charts_count_the_shared_gaps_alike() {
        let infos = [info(1), info(2)];
        let refs: Vec<&SeriesInfo> = infos.iter().collect();
        let data = answer(&[
            (
                1,
                vec![
                    gap(10, 20, GapReason::Suspend),
                    gap(40, 50, GapReason::Unknown),
                ],
            ),
            (2, vec![gap(10, 20, GapReason::Suspend)]),
        ]);
        let page = page_lacking([&data], Timestamp::from_micros(s(-5)));
        assert_eq!(
            page,
            [
                (s(-5), 0, GapReason::Unknown),
                (s(10), s(20), GapReason::Suspend)
            ]
        );
        assert_eq!(
            chart_lacking(&refs, &data, &page),
            [
                (s(-5), 0, GapReason::Unknown),
                (s(10), s(20), GapReason::Suspend),
                (s(40), s(50), GapReason::Unknown)
            ]
        );
        assert_eq!(chart_lacking(&refs[1..], &data, &page), page);
    }

    /// A series of `metric` from the Ryzen Master SDK on package 0.
    fn rmsdk(id: u32, metric: &str) -> SeriesInfo {
        let desc = perfy_model::metrics::desc(metric, EntityKey::cpu_package(0), "rmsdk")
            .expect("catalogued");
        SeriesInfo {
            id: SeriesId(id),
            desc,
            domain: Domain::Cpu,
            metric_label: metric.to_owned(),
            entity_label: format!("Series {id}"),
        }
    }

    /// Item 296 (CH14, BC-2966): a chart counts and shades the gaps of its value series, not those of the limit drawn
    /// with them (Tctl's HTC limit); a chart of limits alone counts theirs. Before, a gap of the HTC limit was the
    /// chart's, and the limit's samples kept a gap of Tctl from being shaded.
    #[test]
    fn a_chart_counts_the_gaps_of_its_values_not_of_its_limits() {
        let (tctl, htc) = (rmsdk(1, "cpu.tctl"), rmsdk(2, "cpu.htc.limit"));
        let data = answer(&[(1, Vec::new()), (2, vec![gap(10, 20, GapReason::Unknown)])]);
        assert_eq!(chart_lacking(&[&tctl, &htc], &data, &[]), []);
        assert_eq!(
            chart_lacking(&[&htc], &data, &[]),
            [(s(10), s(20), GapReason::Unknown)]
        );
        // A value series without a sample is the whole range without data, whatever its limit has.
        let mut empty = data.clone();
        empty
            .envelopes
            .get_mut(&SeriesId(1))
            .expect("series 1")
            .columns
            .clear();
        assert_eq!(
            chart_lacking(&[&tctl, &htc], &empty, &[]),
            [(0, s(100), GapReason::Unknown)]
        );
        // The shading too: a gap of Tctl is shaded although its limit has data there.
        let value_gap = answer(&[(1, vec![gap(40, 50, GapReason::Unknown)]), (2, Vec::new())]);
        assert_eq!(
            chart_gaps(&[&tctl, &htc], &value_gap),
            [(s(40), s(50), GapReason::Unknown)]
        );
    }

    /// Item 296 (BC-2974): a chart counts the span before its first sample, which it shades, when it is longer than
    /// the page's at the answer's start by more than one column and 5 s; a sleep of the page inside it keeps its cause
    /// and length, and the no data before and after it are counted apart. Within one column, or within the 5 s by
    /// which the collector's providers start apart, it is no gap of the chart's.
    #[test]
    fn a_chart_counts_the_span_before_its_first_sample() {
        let infos = [info(1)];
        let refs: Vec<&SeriesInfo> = infos.iter().collect();
        let starting = |column: u16| {
            let mut data = answer(&[(1, Vec::new())]);
            data.envelopes
                .get_mut(&SeriesId(1))
                .expect("series 1")
                .columns[0]
                .index = column;
            data
        };
        // The page has no gap: the 30 s before the first sample are the chart's own, as its shading has them.
        let late = starting(30);
        assert_eq!(
            chart_lacking(&refs, &late, &[]),
            [(0, s(30), GapReason::Unknown)]
        );
        assert_eq!(chart_lacking(&refs, &late, &[]), chart_gaps(&refs, &late));
        // One column after the start: the place of a sample in its column, no gap; 4 s after it, a provider that
        // started a little later.
        assert_eq!(chart_lacking(&refs, &starting(1), &[]), []);
        assert_eq!(chart_lacking(&refs, &starting(4), &[]), []);
        // The page's own start without data is extended to the chart's first sample, as one span.
        let page = [(0, s(20), GapReason::Unknown)];
        assert_eq!(
            chart_lacking(&refs, &late, &page),
            [(0, s(30), GapReason::Unknown)]
        );
        // Within one column of the page's, the chart's line is the page's.
        assert_eq!(chart_lacking(&refs, &starting(21), &page), page);
        // A sleep of the page inside the span keeps its cause; the no data around it are two spans.
        let sleep = [(s(10), s(15), GapReason::Suspend)];
        assert_eq!(
            chart_lacking(&refs, &late, &sleep),
            [
                (0, s(10), GapReason::Unknown),
                (s(10), s(15), GapReason::Suspend),
                (s(15), s(30), GapReason::Unknown)
            ]
        );
    }

    /// Item 296: the collector's own gaps over an answer of the navigator's series: those every series reports and
    /// the time before their first sample; without any sample, the gaps they report, else the whole answer.
    #[test]
    fn the_collectors_gaps_are_those_of_its_load_series() {
        let mut data = answer(&[
            (1, vec![gap(10, 20, GapReason::Suspend)]),
            (2, vec![gap(10, 20, GapReason::Suspend)]),
        ]);
        for env in data.envelopes.values_mut() {
            env.columns[0].index = 5;
        }
        assert_eq!(
            collector_lacking(&data),
            [
                (0, s(5), GapReason::Unknown),
                (s(10), s(20), GapReason::Suspend)
            ]
        );
        for env in data.envelopes.values_mut() {
            env.columns.clear();
        }
        assert_eq!(
            collector_lacking(&data),
            [(s(10), s(20), GapReason::Suspend)]
        );
        for env in data.envelopes.values_mut() {
            env.gaps.clear();
        }
        assert_eq!(collector_lacking(&data), [(0, s(100), GapReason::Unknown)]);
    }

    /// Item 296 (BC-2974): over the collector's witnesses (the Load, the memory, the collector's own series), a hole of
    /// one of them alone is no gap of the collector's, whatever cause the store gives it (a sleep), and a hole they all
    /// share is, named by the most specific cause they report for it: a sleep inside a longer hole of one of them is
    /// a sleep of its own length.
    #[test]
    fn one_witness_hole_is_no_gap_of_the_collector() {
        let shared = gap(40, 50, GapReason::Unknown);
        let sleep = gap(70, 75, GapReason::Suspend);
        let data = answer(&[
            (1, vec![gap(10, 20, GapReason::Unknown), shared, sleep]),
            (2, vec![shared, sleep]),
            (
                3,
                vec![
                    shared,
                    gap(60, 80, GapReason::Suspend),
                    gap(85, 95, GapReason::Suspend),
                ],
            ),
        ]);
        assert_eq!(
            collector_lacking(&data),
            [
                (s(40), s(50), GapReason::Unknown),
                (s(70), s(75), GapReason::Suspend)
            ]
        );
    }

    /// Item 296 (BC-2974): a witness without a sample in the answer is left out, whatever the gap the store answers for
    /// it (a service before item 311: one gap over the whole range, named after any event in it). The memory without a
    /// sample while the Load and the collector's working set sample is no gap of the collector's. Before, a gap of the
    /// collector's causes reported by any witness was the page's, and a week with a sleep of 10 s read
    /// "1 sleep (7 d 00 h)".
    #[test]
    fn a_witness_without_samples_is_no_gap_of_the_collector() {
        let mut data = answer(&[
            (1, Vec::new()),
            (2, vec![gap(0, 100, GapReason::Suspend)]),
            (3, Vec::new()),
        ]);
        data.envelopes
            .get_mut(&SeriesId(2))
            .expect("series 2")
            .columns
            .clear();
        assert_eq!(collector_lacking(&data), []);
    }

    /// Item 296 (BC-2974): a hole of the Load of an hour, which a service before item 311 names after the sleep of 10 s
    /// inside it, gives the collector that sleep alone, which every witness reports. Before, the hour was the page's
    /// sleep.
    #[test]
    fn a_long_hole_of_one_witness_leaves_the_collector_the_sleep_they_share() {
        let sleep = gap(1_000, 1_010, GapReason::Suspend);
        let mut data = answer(&[
            (1, vec![gap(600, 4_200, GapReason::Suspend)]),
            (2, vec![sleep]),
            (3, vec![sleep]),
        ]);
        data.to = Timestamp::from_micros(s(7_200));
        assert_eq!(
            collector_lacking(&data),
            [(s(1_000), s(1_010), GapReason::Suspend)]
        );
    }

    /// An answer over 100 s in 100 columns where series 1 has a sample in each of `columns`.
    fn sampled(columns: impl IntoIterator<Item = u16>) -> HistoryData {
        let mut data = answer(&[(1, Vec::new())]);
        let env = data.envelopes.get_mut(&SeriesId(1)).expect("series 1");
        env.columns = columns
            .into_iter()
            .map(|index| Column {
                index,
                first: 0.5,
                min: 0.5,
                max: 0.5,
                last: 0.5,
            })
            .collect();
        data
    }

    /// Item 296 (AGENTS.md section 15, BC-2974): a chart counts a gap of the page only where its value series have no
    /// sample: one its series sample in, more than a column and 5 s from its ends, is not the chart's; samples within 5
    /// s of its ends (a provider that starts a second later) and none at all leave it the chart's.
    #[test]
    fn a_chart_counts_no_page_gap_its_series_sample_in() {
        let infos = [info(1)];
        let refs: Vec<&SeriesInfo> = infos.iter().collect();
        let page = [(s(30), s(60), GapReason::Unknown)];
        assert_eq!(chart_lacking(&refs, &sampled(0..100), &page), []);
        let around = (0..100).filter(|c| !(33..57).contains(c));
        assert_eq!(chart_lacking(&refs, &sampled(around), &page), page);
        let short = [(s(30), s(38), GapReason::Suspend)];
        assert_eq!(chart_lacking(&refs, &sampled(0..100), &short), short);
    }

    /// Overlapping gaps shade their common part, named by the more specific cause; a series without data in the
    /// answer does not count.
    #[test]
    fn overlapping_gaps_shade_their_common_part() {
        let infos = [info(1), info(2), info(3)];
        let refs: Vec<&SeriesInfo> = infos.iter().collect();
        let mut data = answer(&[
            (1, vec![gap(10, 30, GapReason::Unknown)]),
            (2, vec![gap(20, 40, GapReason::ServiceStopped)]),
            (3, Vec::new()),
        ]);
        data.envelopes
            .get_mut(&SeriesId(3))
            .expect("series 3")
            .columns
            .clear();
        assert_eq!(
            chart_gaps(&refs, &data),
            [(s(20), s(30), GapReason::ServiceStopped)]
        );
    }

    /// Item 311: a gap the collector sends in parts that touch (no data, a sleep inside it, no data) keeps each part's
    /// cause in a series' intervals, in a chart's shading and in its count; before, the parts were joined into one
    /// sleep over the whole hole.
    #[test]
    fn a_gap_sent_in_parts_keeps_each_part_and_its_cause() {
        let infos = [info(1), info(2)];
        let refs: Vec<&SeriesInfo> = infos.iter().collect();
        let parts = vec![
            gap(10, 20, GapReason::Unknown),
            gap(20, 30, GapReason::Suspend),
            gap(30, 40, GapReason::Unknown),
        ];
        let data = answer(&[
            (1, parts.clone()),
            (2, vec![gap(20, 30, GapReason::Suspend)]),
        ]);
        let want = [
            (s(10), s(20), GapReason::Unknown),
            (s(20), s(30), GapReason::Suspend),
            (s(30), s(40), GapReason::Unknown),
        ];
        let env = &data.envelopes[&SeriesId(1)];
        assert_eq!(lacking(env, &data), want);
        assert_eq!(chart_lacking(&refs, &data, &[]), want);
        assert_eq!(
            chart_gaps(&refs, &data),
            [(s(20), s(30), GapReason::Suspend)]
        );
    }

    /// Item 311: where gaps of different causes overlap, the more specific cause names only the overlap: a sleep that
    /// one series reports a little wider than another's parts (their ticks around it differ) leaves that series' no
    /// data before and after it; before, every touching or overlapping gap became one sleep.
    #[test]
    fn overlapping_gaps_take_the_specific_cause_only_where_they_overlap() {
        let merged = merge(vec![
            (s(0), s(100), GapReason::Unknown),
            (s(100), s(110), GapReason::Suspend),
            (s(110), s(420), GapReason::Unknown),
            (s(98), s(112), GapReason::Suspend),
        ]);
        assert_eq!(
            merged,
            [
                (s(0), s(98), GapReason::Unknown),
                (s(98), s(112), GapReason::Suspend),
                (s(112), s(420), GapReason::Unknown)
            ]
        );
        // Touching intervals of one cause are one; an instant stays only outside the intervals.
        assert_eq!(
            merge(vec![
                (s(5), s(5), GapReason::TimeStep),
                (s(0), s(10), GapReason::Unknown),
                (s(10), s(20), GapReason::Unknown),
                (s(30), s(30), GapReason::TimeStep),
                (s(50), s(40), GapReason::Unknown),
            ]),
            [
                (s(0), s(20), GapReason::Unknown),
                (s(30), s(30), GapReason::TimeStep)
            ]
        );
    }

    /// Item 311: the intersection of a series in parts with one that reports the sleep alone is the sleep, once.
    #[test]
    fn an_intersection_joins_its_touching_pieces_of_one_cause() {
        let x = [
            (s(0), s(10), GapReason::Unknown),
            (s(10), s(20), GapReason::Suspend),
        ];
        assert_eq!(
            intersect(&x, &[(s(0), s(20), GapReason::Suspend)]),
            [(s(0), s(20), GapReason::Suspend)]
        );
    }

    /// Item 311 (BC-2974): the page's gaps that cover the answer's start in parts (no data, then a sleep) cover it
    /// together: a chart whose first sample follows them within 5 s has no span of its own before it. Read from the
    /// first part alone, the covered start ended at the sleep, and the chart counted 2 s of no data after it.
    #[test]
    fn the_page_parts_at_the_start_cover_it_together() {
        let infos = [info(1)];
        let refs: Vec<&SeriesInfo> = infos.iter().collect();
        let mut data = answer(&[(1, Vec::new())]);
        data.envelopes
            .get_mut(&SeriesId(1))
            .expect("series 1")
            .columns[0]
            .index = 22;
        let page = [
            (0, s(10), GapReason::Unknown),
            (s(10), s(20), GapReason::Suspend),
        ];
        assert_eq!(chart_lacking(&refs, &data, &page), page);
    }

    /// Item 311: the gap at a time is the one that holds it, the most specific cause first and then the shortest, as
    /// the shading names overlapping gaps; a gap does not hold its end. Before, the first gap that held it in the list.
    #[test]
    fn the_gap_at_a_time_is_the_most_specific_that_holds_it() {
        let hole = gap(0, 60, GapReason::Unknown);
        let parts = [
            gap(0, 25, GapReason::Unknown),
            gap(25, 30, GapReason::Suspend),
            gap(30, 60, GapReason::Unknown),
        ];
        let all: Vec<Gap> = std::iter::once(hole).chain(parts).collect();
        let at_s = |x: i64| at(&all, Timestamp::from_micros(s(x))).copied();
        assert_eq!(
            [at_s(10), at_s(27), at_s(30), at_s(59), at_s(60)],
            [
                Some(parts[0]),
                Some(parts[1]),
                Some(parts[2]),
                Some(parts[2]),
                None
            ]
        );
    }

    /// UIR-28: the span before a series' first sample is "no data" unless a gap covers it.
    #[test]
    fn the_span_before_the_first_sample_is_no_data() {
        let mut data = answer(&[(1, Vec::new())]);
        let env = data.envelopes.get_mut(&SeriesId(1)).expect("series 1");
        env.columns[0].index = 30;
        let env = env.clone();
        assert_eq!(lacking(&env, &data), [(0, s(30), GapReason::Unknown)]);
        let mut covered = env.clone();
        covered.gaps.push(gap(0, 30, GapReason::Suspend));
        assert_eq!(lacking(&covered, &data), [(0, s(30), GapReason::Suspend)]);
        data.envelopes.clear();
        let mut at_start = env;
        at_start.columns[0].index = 0;
        assert!(lacking(&at_start, &data).is_empty());
    }

    /// UIR-28: one pattern per cause.
    #[test]
    fn each_cause_has_its_pattern() {
        let patterns: Vec<GapPattern> = [
            GapReason::Unknown,
            GapReason::Suspend,
            GapReason::ServiceStopped,
            GapReason::Crash,
            GapReason::DiskFull,
            GapReason::TimeStep,
            GapReason::RecordingStopped,
        ]
        .into_iter()
        .map(gap_pattern)
        .collect();
        assert_eq!(
            patterns,
            [
                GapPattern::NoData,
                GapPattern::Hatch,
                GapPattern::Flat,
                GapPattern::Marked,
                GapPattern::Marked,
                GapPattern::DashedLine,
                GapPattern::Flat
            ]
        );
    }

    fn span(a: i64, b: i64) -> perfy_wire::timeline::NotReadSpan {
        perfy_wire::timeline::NotReadSpan {
            from: Timestamp::from_micros(a),
            to: Timestamp::from_micros(b),
            cause: perfy_wire::timeline::NotReadCause::Undecodable,
        }
    }

    fn not_read(spans: Vec<perfy_wire::timeline::NotReadSpan>, left_out: u32) -> SeriesNotRead {
        SeriesNotRead { spans, left_out }
    }

    /// Item 585 (AGENTS.md section 15): whatever the pipe sent, a series' not-read spans are cut to the answer's range,
    /// sorted, merged where they overlap or touch, at most 256 (the newest) with the others counted; reversed, empty,
    /// outside and absurd spans are left out, entries past the ids and ids past the entries are ignored.
    #[test]
    fn not_read_spans_are_cut_sorted_merged_and_bounded() {
        let range = (Timestamp::from_micros(0), Timestamp::from_micros(s(100)));
        let n = NotRead::of(
            range,
            [SeriesId(1), SeriesId(2)],
            &[
                not_read(
                    vec![
                        span(s(50), s(60)),
                        span(s(-10), s(5)),
                        span(s(55), s(70)),
                        span(s(70), s(80)),
                        span(s(30), s(20)),
                        span(s(40), s(40)),
                        span(s(200), s(300)),
                        span(i64::MIN, i64::MIN + 1),
                    ],
                    2,
                ),
                not_read(vec![span(i64::MIN, i64::MAX)], u32::MAX),
                not_read(vec![span(s(1), s(2))], 0),
            ],
        );
        assert_eq!(
            (
                n.of_series(SeriesId(1)),
                n.of_series(SeriesId(2)),
                n.of_series(SeriesId(3)),
                (n.left_out_among([SeriesId(1)]), n.left_out_max())
            ),
            (
                &[(0, s(5)), (s(50), s(80))][..],
                &[(0, s(100))][..],
                &[][..],
                (2, u32::MAX)
            )
        );
        let many: Vec<_> = (0..300).map(|i| span(s(i) / 4, s(i) / 4 + 100)).collect();
        let n = NotRead::of(range, [SeriesId(1)], &[not_read(many, 0)]);
        assert_eq!(
            (
                n.of_series(SeriesId(1)).len(),
                n.left_out_among([SeriesId(1)]),
                n.of_series(SeriesId(1)).first().copied()
            ),
            (256, 44, Some((s(44) / 4, s(44) / 4 + 100)))
        );
        assert_eq!(
            n.at(SeriesId(1), s(44) / 4 + 50),
            Some((s(44) / 4, s(44) / 4 + 100))
        );
        assert_eq!(n.at(SeriesId(1), s(44) / 4 + 100), None);
        assert_eq!(n.at(SeriesId(9), 0), None);
    }

    /// Item 585 (BC-3546): a not-read span takes the parts of no data of the gaps it meets; a gap of a known cause (a
    /// sleep inside the block) keeps its part, and an instant (a clock change) stays.
    #[test]
    fn a_not_read_span_takes_the_no_data_part_of_a_gap_and_leaves_known_causes() {
        let gaps = [
            (s(0), s(10), GapReason::Unknown),
            (s(20), s(30), GapReason::Unknown),
            (s(30), s(35), GapReason::Suspend),
            (s(35), s(50), GapReason::Unknown),
            (s(60), s(60), GapReason::TimeStep),
            (s(70), s(90), GapReason::Unknown),
        ];
        let (kept, read) = split_not_read(&gaps, &[(s(25), s(45)), (s(60), s(80))]);
        assert_eq!(
            (kept, read),
            (
                vec![
                    (s(0), s(10), GapReason::Unknown),
                    (s(20), s(25), GapReason::Unknown),
                    (s(30), s(35), GapReason::Suspend),
                    (s(45), s(50), GapReason::Unknown),
                    (s(60), s(60), GapReason::TimeStep),
                    (s(80), s(90), GapReason::Unknown),
                ],
                vec![(s(25), s(30)), (s(35), s(45)), (s(70), s(80))]
            )
        );
        assert_eq!(split_not_read(&gaps, &[]), (gaps.to_vec(), Vec::new()));
    }

    /// Item 585: a chart draws the no data of a block that does not decode as not read: the span of one series is the
    /// chart's where every value series lacks data, and a limit's span is not; a chart without a sample shades the
    /// spans whole.
    #[test]
    fn a_chart_shades_the_no_data_of_a_not_read_span_as_not_read() {
        let (tctl, htc) = (rmsdk(1, "cpu.tctl"), rmsdk(2, "cpu.htc.limit"));
        let mut data = answer(&[
            (1, vec![gap(40, 60, GapReason::Unknown)]),
            (2, vec![gap(40, 60, GapReason::Unknown)]),
        ]);
        data.not_read = NotRead::one(SeriesId(1), (vec![(s(40), s(60))], 0), (data.from, data.to));
        assert_eq!(
            chart_shading(&[&tctl, &htc], &data),
            (Vec::new(), vec![(s(40), s(60))])
        );
        data.not_read = NotRead::one(SeriesId(2), (vec![(s(40), s(60))], 0), (data.from, data.to));
        assert_eq!(
            chart_shading(&[&tctl, &htc], &data),
            (vec![(s(40), s(60), GapReason::Unknown)], Vec::new())
        );
        data.not_read = NotRead::one(SeriesId(1), (vec![(s(40), s(60))], 0), (data.from, data.to));
        for env in data.envelopes.values_mut() {
            env.columns.clear();
        }
        assert_eq!(
            chart_shading(&[&tctl, &htc], &data),
            (Vec::new(), vec![(s(40), s(60))])
        );
    }

    /// Review 585-window-3 and 585-tests-5: a chart's count of older spans left out is that of its value series, the
    /// largest of them: a limit's count, whose spans the chart draws only when it holds nothing but limits, is not said
    /// beside a value series, and two value series that left out spans at the same times count them once, not once per
    /// series. Before, every series' count of the answer was added up.
    #[test]
    fn a_charts_count_left_out_is_the_largest_of_its_value_series() {
        let (tctl, other, htc) = (
            rmsdk(1, "cpu.tctl"),
            rmsdk(3, "cpu.tctl"),
            rmsdk(2, "cpu.htc.limit"),
        );
        let mut data = answer(&[(1, Vec::new()), (2, Vec::new()), (3, Vec::new())]);
        data.not_read = NotRead::of(
            (data.from, data.to),
            [SeriesId(1), SeriesId(2), SeriesId(3)],
            &[
                not_read(Vec::new(), 10),
                not_read(Vec::new(), 40),
                not_read(Vec::new(), 10),
            ],
        );
        assert_eq!(
            (
                chart_left_out(&[&tctl, &htc], &data),
                chart_left_out(&[&tctl, &other, &htc], &data),
                chart_left_out(&[&htc], &data),
            ),
            (10, 10, 40),
            "a chart of nothing but limits draws and counts the limits' spans"
        );
    }
}
