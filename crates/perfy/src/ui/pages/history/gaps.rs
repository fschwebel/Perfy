//! Gaps drawn by cause (UIR-28, UIF-34). A chart shades, at full height, only the intervals where all its series
//! lack data; where only some do, their lines are broken already and nothing is shaded. Each cause has one pattern,
//! the same in both themes: no data a light fill, sleep a light hatch, the service stopped a flat grey, a crash or a
//! full disk grey with a red marker at the top, and a clock change a dashed vertical line. No text is drawn inside a
//! span: the cause and the duration are in the cursor read-out and the chart's gap line.

use super::HistoryData;
use crate::ui::model::SeriesInfo;
use eframe::egui;
use perfy_model::time::Timestamp;
use perfy_wire::ui::{GapReason, SeriesEnvelope};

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

/// Sorts intervals and merges the overlapping and adjacent ones; a merged interval keeps the highest-ranked cause.
fn merge(mut v: Vec<Interval>) -> Vec<Interval> {
    v.sort_by_key(|i| (i.0, i.1));
    let mut out: Vec<Interval> = Vec::with_capacity(v.len());
    for (a, b, r) in v {
        match out.last_mut() {
            Some(last) if a <= last.1 => {
                last.1 = last.1.max(b);
                if rank(r) > rank(last.2) {
                    last.2 = r;
                }
            }
            _ => out.push((a, b, r)),
        }
    }
    out
}

/// The intersection of two sorted, merged lists, in one pass; a piece keeps the higher-ranked cause of the two.
fn intersect(x: &[Interval], y: &[Interval]) -> Vec<Interval> {
    let (mut i, mut j) = (0, 0);
    let mut out = Vec::new();
    while let (Some(&xi), Some(&yj)) = (x.get(i), y.get(j)) {
        let (a, b) = (xi.0.max(yj.0), xi.1.min(yj.1));
        if a < b || (a == b && xi.0 == xi.1 && yj.0 == yj.1) {
            let r = if rank(yj.2) > rank(xi.2) { yj.2 } else { xi.2 };
            out.push((a, b, r));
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

/// The collector's own gaps in `data`, an answer of the navigator's series (the processors' Load, which the collector
/// samples whenever it runs) over the page range (item 296): the gaps it reports for every one of them and the time
/// from the answer's start to their first sample ([`page_lacking`]); when none of them has a sample, the gaps they
/// all report, else the whole answer without data.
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

/// The gaps of a chart (UIR-02, PA-10): the page's gaps `page` and the gaps reported for each of its value series
/// with data in the answer ([`value_series`]: not the limits drawn with them), merged, so that a gap several series
/// share is one interval; and the span before the first sample of its value series when it is more than one column
/// longer than the page's at the answer's start ([`leading`], item 296, BC-2974), as no data. A chart none of whose
/// value series has a sample in the answer is one gap over the answer's whole range (LA-02: it read as data with the
/// page's gap of a few seconds).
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
    let own = with_data.iter().copied().flat_map(reported);
    let counted = merge(page.iter().copied().chain(own).collect());
    match leading(&with_data, data, page) {
        Some(span) => with_uncovered(counted, span),
        None => counted,
    }
}

/// The span before the first sample of a chart's value series `with_data` in `data` that the page's gaps `page` do
/// not cover at the answer's start, as (from, to) in µs, when it is longer than one column (item 296, BC-2974): the
/// chart shades it ([`chart_gaps`]), so its gap line counts it (the first minutes of the saturation scores, a frame
/// rate captured from later on). Within one column it is the place of a sample in its column, not a gap: the page's
/// series and the chart's fall in neighbouring columns.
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
    let covered = page
        .iter()
        .filter(|(a, b, _)| *a <= from && from < *b)
        .map(|(_, b, _)| *b)
        .max()
        .unwrap_or(from);
    let column = data.to.micros_since(data.from) / i64::from(data.px.max(1));
    (first.saturating_sub(covered) > column).then_some((covered, first))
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

    /// Item 296 (BC-2974): a chart counts the span before its first sample, which it shades, when it is more than one
    /// column longer than the page's at the answer's start; a sleep of the page inside it keeps its cause and length,
    /// and the no data before and after it are counted apart. Within one column it is no gap of the chart's.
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
        // One column after the start: the place of a sample in its column, no gap.
        assert_eq!(chart_lacking(&refs, &starting(1), &[]), []);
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
}
