//! The axes of a History chart (UIR-16): plot x from timestamps, calendar-aware time marks aligned to local time,
//! 1-2-5 value marks with the unit on every mark (UIR-D13), temperature bounds on multiples of 5 °C, and which
//! units start at zero. Everything here is a pure function of its inputs; `chart` installs the spacers and
//! formatters on its plot.
//!
//! egui_plot passes a spacer the visible bounds and `base_step_size`, the value span of `grid_spacing.min` points
//! (8 points unless the plot changes it); the spacers below derive the scale from it.

use crate::ui::format::{FormatProfile, with_unit};
use crate::ui::tz::{TimeZone, civil, days_from_civil};
use egui_plot::{GridInput, GridMark};
use perfy_model::time::Timestamp;
use std::ops::RangeInclusive;

/// Points between two grid lines in egui_plot's default `grid_spacing` (the minimum of its range).
const GRID_SPACING_MIN: f64 = 8.0;

/// The least distance between two labelled time marks, in points.
pub const TIME_LABEL_GAP: f64 = 90.0;

/// The least distance between two labelled value marks, in points, and the least for a finer step that gives a third
/// mark ([`value_grid`]).
const VALUE_LABEL_GAP: f64 = 40.0;
const VALUE_LABEL_MIN: f64 = 24.0;

/// egui_plot's label threshold on a value axis, in points (`AxisHints::label_spacing` of a y axis, 20 to 30; the
/// chart's `LABEL_SPACING` starts at it): marks this close or closer carry no label, and labels fade in up to 30
/// points. [`value_grid`] takes a finer step down to it when its step gives fewer than two marks (item 314, BC-3381).
pub(super) const VALUE_LABEL_SHOWN: f64 = 20.0;

/// Unlabelled grid lines are drawn at least this far apart and stay closer than egui_plot's label threshold
/// (60 points on x, 20 on y), so that they never carry a label.
const MINOR_MIN: f64 = 8.0;
const MINOR_MAX_X: f64 = 55.0;
const MINOR_MAX_Y: f64 = 18.0;

/// A labelled time mark closer than this to either end of the plot loses its label (keeping an unlabelled grid
/// line): egui_plot centres a label on its mark, so half of it would fall outside the plot and be cut (BC-260).
/// Half the widest time label ("Sun 04", `HH:mm:ss`) at about 8 points per character.
const EDGE_LABEL_ROOM: f64 = 32.0;

const MINUTE: i64 = 60;
const HOUR: i64 = 3600;
const DAY: i64 = 86_400;

/// The time steps, in seconds: 1, 2, 5, 10, 15 and 30 s; 1, 2, 5, 10, 15 and 30 min; 1, 2, 3, 6 and 12 h;
/// 1, 2 and 7 days.
pub const TIME_STEPS: [i64; 20] = [
    1,
    2,
    5,
    10,
    15,
    30,
    MINUTE,
    2 * MINUTE,
    5 * MINUTE,
    10 * MINUTE,
    15 * MINUTE,
    30 * MINUTE,
    HOUR,
    2 * HOUR,
    3 * HOUR,
    6 * HOUR,
    12 * HOUR,
    DAY,
    2 * DAY,
    7 * DAY,
];

/// Seconds since 1970 as the plot's x.
pub(super) fn x_of(t: Timestamp) -> f64 {
    t.micros() as f64 / 1e6
}

/// The steps of the time axes past a week (item 295, BC-2967): the months from one mark to the next, counted from
/// January of year 0 (12 is every January, 24 every January of an even year), with the fewest days between two of
/// its marks (February of a common year for 1 month, January and February for 2, January to March for 3, January to
/// June for 6, common years beyond). A month step is given in seconds as its fewest days ([`time_step`]); its marks
/// are the local starts of its months ([`month_marks`]), read "Oct 2026" ([`month_label`]).
pub(super) const MONTH_STEPS: [(i64, i64); 8] = [
    (1, 28),
    (2, 59),
    (3, 90),
    (6, 181),
    (12, 365),
    (24, 730),
    (60, 1_825),
    (120, 3_652),
];

/// The longest time step, in seconds: every tenth January.
const LONGEST_STEP: i64 = 3_652 * DAY;

/// The most month marks of one axis: a bound against a degenerate span (BC-763).
const MAX_MONTH_MARKS: i64 = 2_000;

/// The names of the months in the labels of month marks, from January.
pub(super) const MONTHS: [&str; 12] = [
    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
];

/// The months of the month step `step` (seconds, its fewest days, [`MONTH_STEPS`]); `None` for another step.
pub(super) fn months_of(step: i64) -> Option<i64> {
    MONTH_STEPS
        .iter()
        .find(|(_, days)| days * DAY == step)
        .map(|(months, _)| *months)
}

/// The labelled time step for `points_per_second`, in seconds: the smallest of [`TIME_STEPS`] whose marks are at
/// least [`TIME_LABEL_GAP`] points apart, else the smallest month step ([`MONTH_STEPS`]) whose marks are, an hour
/// less across a change to daylight time, else the longest. Before, a week was the longest step (item 295): on "All"
/// past about four months the weekly marks stood closer than egui_plot labels them (60 points), and the charts' time
/// axes had no label.
pub fn time_step(points_per_second: f64) -> i64 {
    TIME_STEPS
        .iter()
        .copied()
        .find(|&s| s as f64 * points_per_second >= TIME_LABEL_GAP)
        .or_else(|| {
            MONTH_STEPS
                .iter()
                .map(|(_, days)| days * DAY)
                .find(|&s| (s - HOUR) as f64 * points_per_second >= TIME_LABEL_GAP)
        })
        .unwrap_or(LONGEST_STEP)
}

/// The unlabelled step under `step`: the largest step that divides it and lies between 8 and 55 points; under a month
/// step, the months, the Mondays or the local midnights, which no month step divides.
fn minor_time_step(step: i64, points_per_second: f64) -> Option<i64> {
    let fits = |m: i64| (MINOR_MIN..=MINOR_MAX_X).contains(&(m as f64 * points_per_second));
    if months_of(step).is_some() {
        return [28 * DAY, 7 * DAY, DAY]
            .into_iter()
            .find(|&m| m < step && fits(m));
    }
    TIME_STEPS
        .iter()
        .copied()
        .rev()
        .find(|&m| m < step && step % m == 0 && fits(m))
}

/// The UTC offset at `utc_s`, in seconds.
fn offset_s(zone: &TimeZone, utc_s: i64) -> i64 {
    i64::from(zone.offset_at(utc_s.saturating_mul(1_000_000)).0) * MINUTE
}

/// The UTC instant of a local wall-clock time (seconds since 1970 in local time). In the hour that repeats at the
/// end of daylight time this is the second one, in standard time (02:30 on 2026-10-25 in Berlin is 01:30 UTC);
/// in the hour skipped at its start, the instant one offset later.
pub(super) fn utc_of_local(zone: &TimeZone, local_s: i64) -> i64 {
    let guess = local_s - offset_s(zone, local_s);
    local_s - offset_s(zone, guess)
}

/// The largest magnitude of a plot bound that is treated as a time, in seconds (about 125 000 years).
const MAX_TIME_S: f64 = 4e12;

/// The instants between `from` and `to` (seconds since 1970) where the local time is a multiple of `step`: whole
/// minutes, hours, local midnights; steps of 7 days fall on Mondays, month steps on the local starts of their months
/// ([`month_marks`]). Steps of an hour or less are taken in UTC when the zone's offsets are multiples of them, so both
/// copies of the hour that repeats at the end of daylight time are marked.
pub fn time_marks_at(zone: &TimeZone, from: f64, to: f64, step: i64) -> Vec<i64> {
    // BC-763: bounds beyond about 125 000 years are not times; the marks of them could overflow.
    if !(from.is_finite() && to.is_finite())
        || to < from
        || step <= 0
        || from.abs().max(to.abs()) > MAX_TIME_S
    {
        return Vec::new();
    }
    if let Some(months) = months_of(step) {
        return month_marks(zone, (from, to), months);
    }
    let (from_s, to_s) = (from.floor() as i64, to.ceil() as i64);
    // At most a few thousand marks: a bound against a degenerate scale.
    if (to_s - from_s) / step > 10_000 {
        return Vec::new();
    }
    let (off_a, off_b) = (offset_s(zone, from_s), offset_s(zone, to_s));
    if step <= HOUR && off_a % step == 0 && off_b % step == 0 {
        let first = from_s.div_euclid(step) * step;
        return (0..)
            .map(|k| first + k * step)
            .take_while(|&t| t <= to_s)
            .filter(|&t| (t as f64) >= from && (t as f64) <= to)
            .collect();
    }
    // Local wall-clock marks; weeks start on Monday (1970-01-05 was a Monday).
    let anchor = if step % (7 * DAY) == 0 { 4 * DAY } else { 0 };
    let local_from = from_s + off_a.min(off_b) - step;
    let first = (local_from - anchor).div_euclid(step) * step + anchor;
    let local_to = to_s + off_a.max(off_b) + step;
    let mut marks: Vec<i64> = (0..)
        .map(|k| first + k * step)
        .take_while(|&l| l <= local_to)
        .map(|l| utc_of_local(zone, l))
        .filter(|&t| (t as f64) >= from && (t as f64) <= to)
        .collect();
    marks.sort_unstable();
    marks.dedup();
    marks
}

/// The instants, in seconds since 1970, between `a` and `b` where a local month starts whose number since January of
/// year 0 is a multiple of `months`: at most [`MAX_MONTH_MARKS`] of them, and none over bounds that are not times
/// (BC-763; within [`MAX_TIME_S`] the arithmetic below stays far from the ends of `i64`).
pub(super) fn month_marks(zone: &TimeZone, (a, b): (f64, f64), months: i64) -> Vec<i64> {
    if !(a.is_finite() && b.is_finite())
        || b < a
        || months <= 0
        || a.abs().max(b.abs()) > MAX_TIME_S
    {
        return Vec::new();
    }
    let start = civil(zone.to_local_us((a.floor() as i64).saturating_mul(1_000_000)));
    let first = (start.year * 12 + start.month - 1).div_euclid(months) * months;
    (0..MAX_MONTH_MARKS)
        .map(|k| first + k * months)
        .map(|m| {
            let local_s = days_from_civil(m.div_euclid(12), m.rem_euclid(12) + 1, 1) * DAY;
            utc_of_local(zone, local_s)
        })
        .take_while(|&t| t as f64 <= b)
        .filter(|&t| t as f64 >= a)
        .collect()
}

/// The name of month `month` (1 is January); empty outside 1 to 12.
pub(super) fn month_name(month: i64) -> &'static str {
    usize::try_from(month.saturating_sub(1))
        .ok()
        .and_then(|i| MONTHS.get(i))
        .copied()
        .unwrap_or("")
}

/// The label of a month mark at `us` (µs since 1970): "Oct 2026".
pub(super) fn month_label(profile: &FormatProfile, us: i64) -> String {
    let local = civil(profile.zone.to_local_us(us));
    format!("{} {}", month_name(local.month), local.year)
}

/// The time grid of a plot spanning `from` to `to` seconds at `points_per_second`: labelled marks at least 90
/// points apart (their `step_size` is the step) and unlabelled lines between them; a mark too close to an end of
/// the plot for its label to fit is unlabelled ([`EDGE_LABEL_ROOM`]).
pub fn time_grid(zone: &TimeZone, from: f64, to: f64, points_per_second: f64) -> Vec<GridMark> {
    if !(points_per_second.is_finite() && points_per_second > 0.0) {
        return Vec::new();
    }
    let step = time_step(points_per_second);
    let major = time_marks_at(zone, from, to, step);
    let mut marks: Vec<GridMark> = major
        .iter()
        .map(|&t| {
            let room = (t as f64 - from).min(to - t as f64) * points_per_second;
            GridMark {
                value: t as f64,
                // Under egui_plot's 60-point label threshold: an unlabelled line.
                step_size: if room < EDGE_LABEL_ROOM {
                    MINOR_MAX_X / points_per_second
                } else {
                    step as f64
                },
            }
        })
        .collect();
    if let Some(minor) = minor_time_step(step, points_per_second) {
        marks.extend(
            time_marks_at(zone, from, to, minor)
                .into_iter()
                .filter(|t| major.binary_search(t).is_err())
                .map(|t| GridMark {
                    value: t as f64,
                    step_size: minor as f64,
                }),
        );
    }
    marks
}

/// The time spacer of a chart, for `Plot::x_grid_spacer`.
pub fn time_spacer(zone: TimeZone) -> impl Fn(GridInput) -> Vec<GridMark> {
    move |input| {
        let pps = GRID_SPACING_MIN / input.base_step_size;
        time_grid(&zone, input.bounds.0, input.bounds.1, pps)
    }
}

/// The text of a time mark: "Oct 2026" for a mark of a month step ([`MONTH_STEPS`]), "Sun 04" at a local midnight,
/// `HH:mm` on whole minutes of steps of a minute or more, `HH:mm:ss` otherwise (in the profile's time pattern). A mark
/// of another spacer than [`time_spacer`] (its step is not one of [`TIME_STEPS`]) on a range longer than a day
/// (`long`) keeps its date.
pub fn time_label(
    profile: &FormatProfile,
    minutes: &FormatProfile,
    long: bool,
    mark: GridMark,
) -> String {
    let t = Timestamp::from_micros((mark.value * 1e6).round() as i64);
    let step = mark.step_size.round() as i64;
    let whole = (mark.step_size - step as f64).abs() < 1e-6;
    if whole && months_of(step).is_some() {
        return month_label(profile, t.micros());
    }
    let own = TIME_STEPS.contains(&step) && whole;
    let local = civil(profile.zone.to_local_us(t.micros()));
    if local.hour == 0 && local.minute == 0 && local.second == 0 {
        let days = profile
            .zone
            .to_local_us(t.micros())
            .div_euclid(DAY * 1_000_000);
        const WEEKDAYS: [&str; 7] = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];
        let weekday = usize::try_from((days + 4).rem_euclid(7))
            .ok()
            .and_then(|d| WEEKDAYS.get(d))
            .copied()
            .unwrap_or("");
        return format!("{weekday} {:02}", local.day);
    }
    if long && !own {
        return profile.date_time(t);
    }
    if step >= MINUTE && step % MINUTE == 0 && local.second == 0 {
        minutes.time(t)
    } else {
        profile.time(t)
    }
}

/// `pattern` without its seconds: `HH:mm:ss` becomes `HH:mm`, `h:mm:ss tt` becomes `h:mm tt`.
fn without_seconds(pattern: &str) -> String {
    match pattern.find("ss") {
        Some(i) => {
            let before = pattern[..i]
                .char_indices()
                .last()
                .filter(|(_, c)| !c.is_ascii_alphabetic())
                .map_or(i, |(j, _)| j);
            format!("{}{}", &pattern[..before], &pattern[i + 2..])
        }
        None => pattern.to_owned(),
    }
}

/// Labelled time marks for a time line `width` points wide over `[from, to)` (the Timeline's lanes, LUI-57): the
/// steps and local-time alignment of the History charts ([`time_step`], [`time_marks_at`]) and their labels
/// ([`time_label`]), as (µs since 1970, label).
pub fn time_ticks(
    profile: &FormatProfile,
    (from, to): (Timestamp, Timestamp),
    width: f32,
) -> Vec<(i64, String)> {
    let (a, b) = (x_of(from), x_of(to));
    if b <= a || width <= 0.0 {
        return Vec::new();
    }
    let step = time_step(f64::from(width) / (b - a));
    let label = x_formatter(profile.clone(), b - a > DAY as f64);
    time_marks_at(&profile.zone, a, b, step)
        .into_iter()
        .map(|t| {
            let mark = GridMark {
                value: t as f64,
                step_size: step as f64,
            };
            (t * 1_000_000, label(mark, &(a..=b)))
        })
        .collect()
}

/// The time marks of a plot `width` points wide over `[from, to)` as a chart labels them: those of [`time_ticks`], a mark
/// closer than [`EDGE_LABEL_ROOM`] to either end of the plot without a label (an empty text, its line kept), the rule
/// of [`time_grid`] (BC-260). Measurements' lanes item draws them centred on their marks, as egui_plot draws the charts'
/// labels, so that one time stands at one x on the lanes and on the charts of the page's time column (item 298).
pub(super) fn chart_ticks(
    profile: &FormatProfile,
    (from, to): (Timestamp, Timestamp),
    width: f32,
) -> Vec<(i64, String)> {
    let (a, b) = (x_of(from), x_of(to));
    if b <= a || width.is_nan() || width <= 0.0 {
        return Vec::new();
    }
    let points_per_second = f64::from(width) / (b - a);
    time_ticks(profile, (from, to), width)
        .into_iter()
        .map(|(t, label)| {
            let s = t as f64 / 1e6;
            let room = (s - a).min(b - s) * points_per_second;
            (
                t,
                if room < EDGE_LABEL_ROOM {
                    String::new()
                } else {
                    label
                },
            )
        })
        .collect()
}

/// The time marks' formatter (UIR-16): see [`time_label`]; `long` is a range of more than a day.
pub(super) fn x_formatter(
    profile: FormatProfile,
    long: bool,
) -> impl Fn(GridMark, &RangeInclusive<f64>) -> String {
    let mut minutes = profile.clone();
    minutes.time_pattern = without_seconds(&profile.time_pattern);
    move |mark, _| time_label(&profile, &minutes, long, mark)
}

/// The value steps: 1, 2, 2.5 and 5 times a power of ten; the exponent saturates, so that no `around` (0, not finite)
/// overflows it (BC-2962).
fn value_steps(around: f64) -> impl Iterator<Item = f64> {
    let base = 10f64.powi((around.log10().floor() as i32).saturating_sub(1));
    (0..4).flat_map(move |k| {
        let p = base * 10f64.powi(k);
        [p, 2.0 * p, 2.5 * p, 5.0 * p]
    })
}

/// The marks of `step` between `lo` and `hi`.
fn value_marks_of(lo: f64, hi: f64, step: f64) -> Vec<f64> {
    let (first, last) = mark_indexes(lo, hi, step);
    // BC-763: a range of absurd values against a small step has no marks worth drawing (and billions of them).
    if mark_count(lo, hi, step) > MAX_VALUE_MARKS {
        return Vec::new();
    }
    (first..=last).map(|k| k as f64 * step).collect()
}

/// The indexes of the first and last mark of `step` between `lo` and `hi` (saturated).
fn mark_indexes(lo: f64, hi: f64, step: f64) -> (i64, i64) {
    ((lo / step).ceil() as i64, (hi / step).floor() as i64)
}

/// How many marks of `step` lie between `lo` and `hi`, without making them.
fn mark_count(lo: f64, hi: f64, step: f64) -> usize {
    let (first, last) = mark_indexes(lo, hi, step);
    usize::try_from(last.saturating_sub(first).saturating_add(1)).unwrap_or(0)
}

/// The most marks of one step the value grid computes.
const MAX_VALUE_MARKS: usize = 400;

/// The value grid of a plot spanning `lo` to `hi` at `points_per_value`, on an axis whose unit is written with
/// `decimals` (its display scale's): labelled marks on 1-2-2.5-5 steps and unlabelled lines between them. The labelled
/// step is the finest whose marks stand at least 40 points apart; a coarser one while it gives more than five marks;
/// a finer one while it gives fewer than three, if that one's marks stand at least 24 points apart and number five at
/// most; and, while it gives fewer than two, any finer one that egui_plot labels (more than 20 points apart,
/// [`VALUE_LABEL_SHOWN`]), as one mark gives no scale. A labelled step is a whole number of the unit's last decimal
/// ([`exact_decimals`], at most [`most_decimals`]; item 314, BC-2957), so that its marks are written exactly and no
/// two read alike. Neighbouring steps then stand at most 2.5 times apart (2 and 5 units of the last decimal, without
/// the 2.5 between them), so on a plot of 100 points or more a range that holds two multiples of [`least_step`] gets
/// two labelled marks or more; values that move by less have their automatic bounds reach two
/// (`chart::value_bounds`). Before, the step followed the height alone: a voltage over 1 mV was marked by 0.5 mV and
/// read "1,100 V", "1,101 V", "1,101 V"; by 2.5 mV a mark of 1.1025 V read "1,103 V". Then the step went down only to
/// marks 24 points apart, and a Small chart's plot (103 points) of 1.1012 to 1.1095 V took the 5 mV step, of which
/// the range holds one mark: it read "1,105 V" alone, its 2 mV marks 22.6 points apart (BC-3381).
pub fn value_grid(lo: f64, hi: f64, points_per_value: f64, decimals: usize) -> Vec<GridMark> {
    let span = hi - lo;
    if !(span.is_finite() && span > 0.0 && points_per_value.is_finite() && points_per_value > 0.0) {
        return Vec::new();
    }
    let most = most_decimals(decimals);
    let around = (VALUE_LABEL_GAP / points_per_value).max(least_step(decimals));
    let steps: Vec<f64> = value_steps(around)
        .filter(|&s| exact_decimals(s, most).is_some())
        .collect();
    let Some(last) = steps.len().checked_sub(1) else {
        return Vec::new();
    };
    // The step at `i`; the position is always inside the list.
    let at = |i: usize| steps.get(i).or(steps.last()).copied().unwrap_or(1.0);
    let count = |s: f64| mark_count(lo, hi, s);
    let mut i = steps
        .iter()
        .position(|&s| s * points_per_value >= VALUE_LABEL_GAP)
        .unwrap_or(last);
    while i + 1 < steps.len() && count(at(i)) > 5 {
        i += 1;
    }
    while i > 0 {
        let (marks, gap) = (count(at(i)), at(i - 1) * points_per_value);
        let finer = if marks < 2 {
            gap > VALUE_LABEL_SHOWN
        } else {
            marks < 3 && gap >= VALUE_LABEL_MIN
        };
        if !finer || count(at(i - 1)) > 5 {
            break;
        }
        i -= 1;
    }
    let step = at(i);
    let major = value_marks_of(lo, hi, step);
    let mut marks: Vec<GridMark> = major
        .iter()
        .map(|&v| GridMark {
            value: v,
            step_size: step,
        })
        .collect();
    let minor = [step / 5.0, step / 2.0]
        .into_iter()
        .find(|m| (MINOR_MIN..=MINOR_MAX_Y).contains(&(m * points_per_value)));
    if let Some(m) = minor {
        marks.extend(
            value_marks_of(lo, hi, m)
                .into_iter()
                .filter(|v| major.iter().all(|x| (x - v).abs() > m / 2.0))
                .map(|v| GridMark {
                    value: v,
                    step_size: m,
                }),
        );
    }
    marks
}

/// The value spacer of a chart whose unit is written with `decimals` ([`value_grid`]), for `Plot::y_grid_spacer`.
pub fn value_spacer(decimals: usize) -> impl Fn(GridInput) -> Vec<GridMark> {
    move |input| {
        let ppv = GRID_SPACING_MIN / input.base_step_size;
        value_grid(input.bounds.0, input.bounds.1, ppv, decimals)
    }
}

/// The least step of the marks of an axis whose unit is written with `decimals` (its display scale's): one unit of the
/// last decimal its marks take ([`most_decimals`]), 0.001 V for volts, 0.01 GHz for clocks, 0.01 % for loads (item
/// 314).
pub(super) fn least_step(decimals: usize) -> f64 {
    let most = most_decimals(decimals).min(STEP_SCALES.len() - 1);
    STEP_SCALES.get(most).map_or(1.0, |scale| 1.0 / scale)
}

/// How many marks of the least step of a unit written with `decimals` ([`least_step`]) lie between `lo` and `hi`; none
/// for bounds that are not finite or not in order.
pub(super) fn least_marks(lo: f64, hi: f64, decimals: usize) -> usize {
    if !(lo.is_finite() && hi.is_finite() && lo <= hi) {
        return 0;
    }
    mark_count(lo, hi, least_step(decimals))
}

/// The values the automatic bounds of an axis whose unit is written with `decimals` reach for drawn values from `lo`
/// to `hi` (item 314): the multiple of its least step ([`least_step`]) at or below `lo` and the one at or above `hi`,
/// so that two marks frame the values. Values that are one multiple (a flat 1.2 V) get the multiple one step either
/// side, so that a flat line is drawn between 1.199 and 1.201 V, not over egui_plot's widening by the time span
/// (item 525). A value is on a multiple within the precision of the `f32` it is stored in: a stored 1.2 V
/// (1.200 000 047 7) or 1.3 V (1.299 999 952 3) is on it, and its flat line is drawn in the middle of the plot, not on
/// its bottom or top edge between the multiple and its neighbour. A flat value off the multiples (1.1004 V) gets the
/// two around it. `None` for values that are not finite or not in order, and for a magnitude so large that a step
/// either side is lost in its rounding (an absurd 1e30, which `chart::value_bounds` bounds as BC-2962 does).
pub(super) fn least_reach(lo: f64, hi: f64, decimals: usize) -> Option<(f64, f64)> {
    if !(lo.is_finite() && hi.is_finite() && lo <= hi) {
        return None;
    }
    let least = least_step(decimals);
    // A value within an `f32` epsilon of its own magnitude of a multiple is on it: the chart's values are stored as
    // `f32` (half an epsilon of rounding at most), so a stored 1.2 V is 1 200.000 047 7 thousandths, and an `f64`
    // 1.1 V is 1 100.000 000 000 000 2. The tolerance has no absolute floor, so that a value near zero (1e-38 W) is
    // not taken for zero.
    let on_grid = |k: f64, out: f64| {
        if (k - k.round()).abs() <= k.abs() * f64::from(f32::EPSILON) {
            k.round()
        } else {
            out
        }
    };
    let (a, b) = (lo / least, hi / least);
    let (mut below, mut above) = (on_grid(a, a.floor()) * least, on_grid(b, b.ceil()) * least);
    if below == above {
        (below, above) = (below - least, above + least);
    }
    (below.is_finite() && above.is_finite() && below < above).then_some((below, above))
}

/// The bounds of a temperature chart: its data range widened out to multiples of 5 °C, the top strictly above the
/// greatest value, so that a line at a multiple of 5 °C (a limit such as the HTC limit of 95 °C) is not drawn on
/// the plot's frame, where it cannot be seen (BC-261).
pub fn temperature_bounds(min: f64, max: f64) -> (f64, f64) {
    ((min / 5.0).floor() * 5.0, (max / 5.0).floor() * 5.0 + 5.0)
}

/// The decimals of the marks of a value axis whose labelled marks stand `step` apart (item 291, BC-2957): the
/// fewest that write the step ([`exact_decimals`]), at most `most` (and six), so that every mark of the axis has as
/// many and neighbours read apart ("0.00", "0.25" to "1.00"; "70.0 °C", "72.5 °C"; "1.100 V", "1.105 V"); none for a
/// whole step, or one that is not finite or not positive. Before, a whole mark had none and the others the unit's: a
/// score axis read "1", "0.50" and "0"; then the marks had two at most, and a volt axis by 0.005 V read "1.10 V"
/// twice. The spacers choose no step that `most` decimals do not write ([`value_grid`], [`shared_axis`]), so the cap
/// holds only for another spacer's marks.
pub(super) fn step_decimals(step: f64, most: usize) -> usize {
    if !(step.is_finite() && step > 0.0) {
        return 0;
    }
    exact_decimals(step, most).unwrap_or(most.min(STEP_SCALES.len() - 1))
}

/// The fewest decimals, at most `most` (and six), that write `step` exactly, the step being one or more units of their
/// last decimal (item 314): `None` for a step finer than that or one that needs more decimals (0.0005 or 0.0025 with
/// three), and for one that is not finite or not positive. Before, the test of a whole number allowed an absolute
/// millionth, and a step of 1e-9, which rounds to 0, passed as written with none.
fn exact_decimals(step: f64, most: usize) -> Option<usize> {
    if !(step.is_finite() && step > 0.0) {
        return None;
    }
    STEP_SCALES
        .iter()
        .take(most.min(STEP_SCALES.len() - 1) + 1)
        .position(|scale| {
            let scaled = step * scale;
            scaled.round() >= 1.0 && (scaled - scaled.round()).abs() <= scaled * 1e-6
        })
}

/// The powers of ten that write a step with 0 to 6 decimals ([`step_decimals`]).
const STEP_SCALES: [f64; 7] = [1.0, 10.0, 100.0, 1e3, 1e4, 1e5, 1e6];

/// The most decimals of the marks of an axis whose unit is written with `decimals` (its display scale's,
/// `format::display_scale`): the unit's, and at least two, so that a step of 0.25 reads whole on any axis (BC-2957:
/// three for volts, whose marks by 0.005 V read alike with two).
pub(super) fn most_decimals(decimals: usize) -> usize {
    decimals.max(2)
}

/// The text of a value mark of an axis whose marks stand `step` apart: the axis's decimals ([`step_decimals`], at most
/// `most`) and the unit `symbol` after a no-break space (UIR-D13, BC-225).
fn mark_text(
    profile: &FormatProfile,
    (step, most): (f64, usize),
    symbol: &str,
    value: f64,
) -> String {
    let number = profile.number(value, step_decimals(step, most));
    if symbol.is_empty() {
        number
    } else {
        with_unit(&number, symbol)
    }
}

/// The value marks with the chart's unit `symbol` (UIR-D13), each with the decimals of its axis's step, at most the
/// unit's `decimals` (its display scale's) and at least two ([`most_decimals`]).
pub(super) fn y_formatter(
    profile: FormatProfile,
    symbol: &'static str,
    decimals: usize,
) -> impl Fn(GridMark, &RangeInclusive<f64>) -> String {
    let most = most_decimals(decimals);
    move |mark, _| mark_text(&profile, (mark.step_size, most), symbol, mark.value)
}

/// The intervals of each axis of a chart with two units (UIR-30, UIR-D14).
pub const DUAL_INTERVALS: u32 = 4;

/// One axis of a chart with two units: [`DUAL_INTERVALS`] steps of `step` from `start`, in display units.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SharedAxis {
    pub start: f64,
    pub step: f64,
}

impl SharedAxis {
    /// The axis's top.
    pub fn end(self) -> f64 {
        self.start + f64::from(DUAL_INTERVALS) * self.step
    }
}

/// The largest magnitude of a bound [`shared_axis`] covers, either way: far beyond any reading (an `f32` reading times
/// a display factor stays below 1e42), and low enough that the axis's arithmetic stays finite.
const AXIS_LIMIT: f64 = 1e300;

/// The axis of `unit`, written with `decimals` (its display scale's), for drawn values from `lo` to `hi` on a chart with
/// two units: the smallest 1-2-2.5-5 step whose [`DUAL_INTERVALS`] intervals from a multiple of it cover the values,
/// and that is a whole number of the unit's last decimal ([`exact_decimals`], at most [`most_decimals`]; item 314,
/// BC-2957: a voltage over 0.4 mV was marked by 0.1 mV and its five marks read "1,100 V"). Ratios span 0 to `full`,
/// the display value of a stored 1 (100 %, or 1 for a saturation score, D3), unless a value exceeds it; units that
/// start at zero include it; temperatures take steps of 5 °C or more, so that both ends fall on multiples of 5 °C
/// (UIR-16), and end above the greatest value, so that a limit is not drawn on the frame (BC-261). The two axes share
/// their grid lines, so each of the other axis's marks reads a whole step of this one. A flat range reaches one unit
/// above its value, or a millionth of its magnitude where one unit is lost in the rounding of a float that large
/// (BC-2962: a stuck reading of 1e30 left the range without height and the exponent of its step overflowed); bounds
/// beyond [`AXIS_LIMIT`] are taken at it. The start, the step and the top are therefore finite, the step positive, for
/// any bounds.
pub fn shared_axis(
    unit: perfy_model::units::Unit,
    full: f64,
    decimals: usize,
    lo: f64,
    hi: f64,
) -> SharedAxis {
    use perfy_model::units::Unit;
    let (mut lo, mut hi) = if lo.is_finite() && hi.is_finite() && lo <= hi {
        (lo, hi)
    } else {
        (0.0, 0.0)
    };
    if unit == Unit::Ratio {
        lo = 0.0;
        hi = hi.max(if full.is_finite() && full > 0.0 {
            full
        } else {
            100.0
        });
    } else if from_zero(unit) {
        lo = lo.min(0.0);
        hi = hi.max(0.0);
    }
    let (lo, mut hi) = (
        lo.clamp(-AXIS_LIMIT, AXIS_LIMIT),
        hi.clamp(-AXIS_LIMIT, AXIS_LIMIT),
    );
    if hi - lo < 1e-9 {
        hi = lo + (lo.abs() * 1e-6).max(1.0);
    }
    let n = f64::from(DUAL_INTERVALS);
    let most = most_decimals(decimals);
    let around = ((hi - lo) / n).max(least_step(decimals));
    let base = 10f64.powi((around.log10().floor() as i32).saturating_sub(1));
    let steps = (0..6)
        .flat_map(|k| {
            let p = base * 10f64.powi(k);
            [p, 2.0 * p, 2.5 * p, 5.0 * p]
        })
        .filter(|&s| exact_decimals(s, most).is_some());
    for step in steps {
        if unit == Unit::Celsius && ((step / 5.0) - (step / 5.0).round()).abs() > 1e-9 {
            continue;
        }
        let start = (lo / step).floor() * step;
        let covers = if unit == Unit::Celsius {
            start + n * step > hi + step * 1e-9
        } else {
            start + n * step >= hi - step * 1e-9
        };
        if covers {
            return SharedAxis { start, step };
        }
    }
    SharedAxis {
        start: lo,
        step: (hi - lo) / n,
    }
}

/// The grid of the left axis of a chart with two units: a labelled line at each of its [`DUAL_INTERVALS`] + 1
/// marks, where the right axis has its marks too.
pub(super) fn dual_spacer(axis: SharedAxis) -> impl Fn(GridInput) -> Vec<GridMark> {
    move |_| {
        (0..=DUAL_INTERVALS)
            .map(|k| GridMark {
                value: axis.start + f64::from(k) * axis.step,
                step_size: axis.step,
            })
            .collect()
    }
}

/// The marks of the right axis of a chart with two units: the left axis's marks read in the right axis's units
/// (`right` mapped onto `left`), with the decimals of the right axis's step, at most its unit's `decimals` and at
/// least two ([`most_decimals`]).
pub(super) fn right_formatter(
    profile: FormatProfile,
    symbol: &'static str,
    decimals: usize,
    left: SharedAxis,
    right: SharedAxis,
) -> impl Fn(GridMark, &RangeInclusive<f64>) -> String {
    let most = most_decimals(decimals);
    move |mark, _| {
        let value = right.start + (mark.value - left.start) / left.step * right.step;
        mark_text(&profile, (right.step, most), symbol, value)
    }
}

/// Whether a chart of `unit` starts at zero (loads, power, sizes, rates); temperatures, voltages and clocks
/// scale to their data.
pub(super) fn from_zero(unit: perfy_model::units::Unit) -> bool {
    use perfy_model::units::Unit;
    !matches!(
        unit,
        Unit::Celsius | Unit::Volt | Unit::Hertz | Unit::DecibelMilliwatt
    )
}

/// The number a mark's text writes, in either number style: "−1 234,5 V" and "−1 234.5 V" are -1234.5 (tests).
#[cfg(test)]
pub(super) fn read_mark(text: &str) -> Option<f64> {
    text.split('\u{a0}')
        .next()?
        .replace([' ', '\u{202F}'], "")
        .replace('\u{2212}', "-")
        .replace(',', ".")
        .parse()
        .ok()
}

/// Whether the labelled `marks` (value, text) of an axis whose marks take at most `most` decimals are honest (item 314,
/// tests): no two texts alike, every text the value of its mark (within a billionth of it, or a millionth of the last
/// decimal near zero), and every text with the same number of decimals, at most `most`.
#[cfg(test)]
pub(super) fn honest(marks: &[(f64, String)], most: usize) -> Result<(), String> {
    let decimals = |t: &str| {
        t.split('\u{a0}')
            .next()
            .and_then(|n| n.split([',', '.']).nth(1))
            .map_or(0, str::len)
    };
    let first = marks.first().map_or(0, |(_, t)| decimals(t));
    let unit = 10f64.powi(-i32::try_from(most).unwrap_or(6));
    for (i, (value, text)) in marks.iter().enumerate() {
        if marks.iter().take(i).any(|(_, t)| t == text) {
            return Err(format!("{text} twice in {marks:?}"));
        }
        let read = read_mark(text).ok_or_else(|| format!("{text} is no number"))?;
        if (read - value).abs() > value.abs() * 1e-9 + unit * 1e-6 {
            return Err(format!("{text} for {value} in {marks:?}"));
        }
        if decimals(text) != first || first > most {
            return Err(format!("{text}: decimals in {marks:?}"));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::tz::days_from_civil;

    fn berlin() -> TimeZone {
        TimeZone::by_windows_name("W. Europe Standard Time")
    }

    fn profile() -> FormatProfile {
        FormatProfile::with_style(crate::ui::format::NumberStyle::Comma, berlin())
    }

    /// UTC seconds of a UTC date and time.
    fn utc(y: i64, mo: i64, d: i64, h: i64, mi: i64) -> f64 {
        (days_from_civil(y, mo, d) * DAY + h * HOUR + mi * MINUTE) as f64
    }

    /// The labels of the labelled marks of a plot `width` points wide.
    fn labels(from: f64, to: f64, width: f64) -> (i64, Vec<String>) {
        let p = profile();
        let format = x_formatter(p, to - from > 86_400.0);
        let pps = width / (to - from);
        let step = time_step(pps);
        let labels = time_grid(&berlin(), from, to, pps)
            .into_iter()
            .filter(|m| m.step_size as i64 == step)
            .map(|m| format(m, &(from..=to)))
            .collect();
        (step, labels)
    }

    #[test]
    fn steps_keep_labelled_marks_90_points_apart_from_5_minutes_to_30_days() {
        let from = utc(2026, 10, 1, 8, 0);
        for span in [
            300.0,
            3600.0,
            6.0 * 3600.0,
            86_400.0,
            7.0 * 86_400.0,
            30.0 * 86_400.0,
        ] {
            for width in [600.0, 1000.0, 2000.0] {
                let pps = width / span;
                let step = time_step(pps);
                assert!(step as f64 * pps >= TIME_LABEL_GAP, "{span} s in {width}");
                // The next smaller step would be closer than 90 points.
                if let Some(i) = TIME_STEPS
                    .iter()
                    .position(|&s| s == step)
                    .filter(|&i| i > 0)
                {
                    assert!((TIME_STEPS[i - 1] as f64) * pps < TIME_LABEL_GAP);
                }
                let marks = time_grid(&berlin(), from, from + span, pps);
                let major: Vec<f64> = marks
                    .iter()
                    .filter(|m| m.step_size as i64 == step)
                    .map(|m| m.value)
                    .collect();
                assert!(!major.is_empty(), "{span} s in {width}");
                for m in marks.iter().filter(|m| m.step_size as i64 != step) {
                    let gap = m.step_size * pps;
                    assert!((MINOR_MIN..=MINOR_MAX_X).contains(&gap), "minor {gap}");
                }
            }
        }
    }

    /// Item 295 (BC-2967): past a week the time axes go on to months and years, so that "All" (366 days) and the spans
    /// whose weeks stand closer than 90 points keep labelled marks at least 90 points apart (an hour less across a
    /// change to daylight time), on the local starts of months and read "Oct 2026"; at 640, 1 000 and 2 000 points.
    /// Before, a week was the longest step: past about four months its marks stood closer than egui_plot labels them
    /// (60 points), and the axis had no time label.
    #[test]
    fn long_spans_are_labelled_by_months_and_years() {
        let from = utc(2025, 11, 16, 9, 0);
        for days in [200.0, 366.0, 731.0, 3_653.0, 14_610.0] {
            let span = days * 86_400.0;
            for width in [640.0, 1000.0, 2000.0] {
                let pps = width / span;
                let step = time_step(pps);
                assert!(months_of(step).is_some(), "{days} d in {width}: {step}");
                let format = x_formatter(profile(), true);
                let marks: Vec<GridMark> = time_grid(&berlin(), from, from + span, pps)
                    .into_iter()
                    .filter(|m| m.step_size as i64 == step)
                    .collect();
                assert!(marks.len() >= 2, "{days} d in {width}: {marks:?}");
                for pair in marks.windows(2) {
                    let gap = (pair[1].value - pair[0].value + 3600.0) * pps;
                    assert!(gap >= TIME_LABEL_GAP, "{days} d in {width}: {gap}");
                }
                for m in marks {
                    let label = format(m, &(from..=from + span));
                    let local = civil(berlin().to_local_us(m.value as i64 * 1_000_000));
                    assert_eq!((local.day, local.hour, local.minute), (1, 0, 0), "{label}");
                    assert_eq!(label, format!("{} {}", month_name(local.month), local.year));
                }
            }
        }
    }

    /// BC-260: 11:45 to 12:00 in 1340 points has a 12:00 mark on the right edge; its label would be cut in half.
    #[test]
    fn a_mark_at_an_end_of_the_plot_carries_no_label() {
        let (from, to) = (utc(2026, 10, 4, 9, 45), utc(2026, 10, 4, 10, 0));
        let pps = 1340.0 / (to - from);
        let marks = time_grid(&berlin(), from, to, pps);
        let at = |v: f64| marks.iter().find(|m| m.value == v).expect("a mark");
        // The right edge: a grid line under the 60-point label threshold.
        assert!(at(to).step_size * pps < 60.0, "{:?}", at(to));
        // 11:58, 2 minutes in: labelled.
        assert_eq!(at(to - 120.0).step_size as i64, time_step(pps));
    }

    /// Item 298: Measurements' lanes item labels the marks a chart of the same width labels, and those alone: a mark
    /// near an end (BC-260: 12:00 at the right edge of 11:45 to 12:00 in 1340 points) keeps its line without text.
    #[test]
    fn the_lanes_item_labels_the_marks_a_chart_labels() {
        let from = utc(2026, 10, 4, 9, 45);
        let at = |s: f64| Timestamp::from_micros((s * 1e6) as i64);
        for (span, width) in [
            (900.0, 1340.0),
            (3_600.0, 900.0),
            (86_400.0, 1_200.0),
            (7.0 * 86_400.0, 1_000.0),
        ] {
            let to = from + span;
            let ticks = chart_ticks(&profile(), (at(from), at(to)), width as f32);
            let labelled: Vec<String> = ticks
                .iter()
                .map(|(_, l)| l.clone())
                .filter(|l| !l.is_empty())
                .collect();
            assert_eq!(
                labelled,
                labels(from, to, width).1,
                "{span} s in {width} points"
            );
            assert_eq!(
                ticks.len(),
                time_ticks(&profile(), (at(from), at(to)), width as f32).len(),
                "every mark kept"
            );
        }
        let edge = chart_ticks(&profile(), (at(from), at(from + 900.0)), 1340.0);
        assert_eq!(
            edge.last().map(|(t, l)| (*t, l.as_str())),
            Some((at(from + 900.0).micros(), ""))
        );
    }

    #[test]
    fn no_time_label_is_wider_than_its_spacing() {
        // About 8 points per character of the body font, a generous bound.
        let from = utc(2026, 10, 1, 8, 0);
        for span in [300.0, 3600.0, 86_400.0, 7.0 * 86_400.0, 30.0 * 86_400.0] {
            let (step, labels) = labels(from, from + span, 1000.0);
            let spacing = step as f64 * 1000.0 / span;
            for l in labels {
                assert!(
                    l.chars().count() as f64 * 8.0 <= spacing,
                    "{l} in {spacing}"
                );
            }
        }
    }

    #[test]
    fn marks_fall_on_whole_local_steps_with_minutes_or_seconds_by_step() {
        // 15 minutes in 1000 points: 2-minute steps, labelled HH:mm.
        let from = utc(2026, 10, 1, 11, 3);
        let (step, l) = labels(from, from + 900.0, 1000.0);
        assert_eq!(step, 2 * MINUTE);
        assert_eq!(l.first().map(String::as_str), Some("13:04"));
        // 5 minutes in 1000 points: 30-second steps, labelled HH:mm:ss; the mark at the start carries no label
        // (BC-260).
        let (step, l) = labels(from, from + 300.0, 1000.0);
        assert_eq!(step, 30);
        assert_eq!(l.first().map(String::as_str), Some("13:03:30"));
        assert_eq!(l.get(1).map(String::as_str), Some("13:04:00"));
    }

    #[test]
    fn day_boundaries_read_as_weekday_and_day() {
        // 7 days from Wednesday 2026-09-30 08:00 local: daily marks at local midnight.
        let from = utc(2026, 9, 30, 6, 0);
        let (step, l) = labels(from, from + 7.0 * 86_400.0, 1000.0);
        assert_eq!(step, DAY);
        assert_eq!(l.first().map(String::as_str), Some("Thu 01"));
        assert!(l.contains(&"Sun 04".to_owned()), "{l:?}");
        // 30 days: weeks from Monday.
        let (step, l) = labels(from, from + 30.0 * 86_400.0, 1000.0);
        assert_eq!(step, 7 * DAY);
        assert_eq!(l.first().map(String::as_str), Some("Mon 05"));
    }

    /// 2026-10-25, end of daylight time in Europe/Berlin: 03:00 CEST becomes 02:00 CET at 01:00 UTC.
    #[test]
    fn the_end_of_daylight_time_keeps_marks_on_local_hours() {
        // 4 h in 1000 points: 30-minute steps in UTC; local 02:00 and 02:30 appear twice. The marks at both ends
        // carry no label (BC-260).
        let from = utc(2026, 10, 24, 23, 0);
        let (step, l) = labels(from, from + 4.0 * 3600.0, 1000.0);
        assert_eq!(step, 30 * MINUTE);
        assert_eq!(
            l,
            [
                "01:30", "02:00", "02:30", "02:00", "02:30", "03:00", "03:30"
            ]
        );
        // The local day of 2026-10-25 lasts 25 h; 3-hour steps follow the local clock.
        let from = utc(2026, 10, 24, 22, 0);
        let (step, l) = labels(from, from + 25.0 * 3600.0, 1000.0);
        assert_eq!(step, 3 * HOUR);
        assert_eq!(
            l,
            [
                "03:00", "06:00", "09:00", "12:00", "15:00", "18:00", "21:00"
            ]
        );
    }

    #[test]
    fn the_start_of_daylight_time_skips_the_missing_hour() {
        // 2026-03-29: 02:00 CET becomes 03:00 CEST at 01:00 UTC; 6 h in 600 points: hourly marks, those at both
        // ends without a label (BC-260).
        let from = utc(2026, 3, 28, 23, 0);
        let (step, l) = labels(from, from + 6.0 * 3600.0, 600.0);
        assert_eq!(step, HOUR);
        assert_eq!(l, ["01:00", "03:00", "04:00", "05:00", "06:00"]);
    }

    #[test]
    fn a_ratio_axis_of_0_to_95_percent_in_170_points_has_marks_every_25() {
        let marks = value_grid(0.0, 95.0, 170.0 / 95.0, 1);
        let step = marks.iter().map(|m| m.step_size).fold(0.0, f64::max);
        let major: Vec<f64> = marks
            .iter()
            .filter(|m| m.step_size == step)
            .map(|m| m.value)
            .collect();
        assert_eq!(major, [0.0, 25.0, 50.0, 75.0]);
        assert!(
            marks
                .iter()
                .all(|m| m.step_size == step || m.step_size * 170.0 / 95.0 < 20.0)
        );
    }

    /// BC-763: the bounds of a plot come from the data, and the data may be absurd (a reading of 1e300): the grid
    /// stays small and is computed at once. A grid over a range that no step can cover well gives no marks.
    #[test]
    fn value_grids_over_absurd_ranges_are_small_and_immediate() {
        let huge = [-1e300, -1e15, -1.0, 0.0, 1e-300, 1.0, 1e15, 1e300, f64::MAX];
        for lo in huge {
            for hi in huge {
                for ppv in [1e-300, 1e-9, 1.0, 1e9, 1e300, 5e-324] {
                    for decimals in [0, 3, usize::MAX] {
                        let marks = value_grid(lo, hi, ppv, decimals);
                        assert!(marks.len() <= 400, "{lo}..{hi} at {ppv}: {}", marks.len());
                    }
                }
            }
        }
    }

    /// BC-763: the same for the time marks of a plot whose bounds are not times at all.
    #[test]
    fn time_marks_over_absurd_ranges_do_not_overflow() {
        let zone = TimeZone::by_windows_name("W. Europe Standard Time");
        let bounds = [-1e300, -9.3e18, -1.0, 0.0, 1.8e9, 9.3e18, 1e300, f64::MAX];
        for from in bounds {
            for to in bounds {
                for step in [1, 60, HOUR, DAY, 7 * DAY, 30 * DAY, 28 * DAY, LONGEST_STEP] {
                    let marks = time_marks_at(&zone, from, to, step);
                    assert!(marks.len() <= 10_001, "{from}..{to} by {step}");
                }
            }
        }
    }

    #[test]
    fn value_axes_have_3_to_5_labelled_marks_on_1_2_5_steps() {
        for (lo, hi, height) in [
            (0.0, 100.0, 170.0),
            (35.0, 80.0, 170.0),
            (0.0, 4096.0, 170.0),
            (0.0, 0.73, 170.0),
            (0.0, 100.0, 400.0),
            (-12.0, 12.0, 170.0),
        ] {
            let ppv = height / (hi - lo);
            let marks = value_grid(lo, hi, ppv, 1);
            let step = marks.iter().map(|m| m.step_size).fold(0.0, f64::max);
            let major = marks.iter().filter(|m| m.step_size == step).count();
            assert!(
                (3..=5).contains(&major),
                "{lo}..{hi}: {major} marks of {step}"
            );
            assert!(step * ppv >= VALUE_LABEL_MIN, "{lo}..{hi}");
            let mantissa = step / 10f64.powi(step.log10().floor() as i32);
            assert!(
                [1.0, 2.0, 2.5, 5.0]
                    .iter()
                    .any(|m| (m - mantissa).abs() < 1e-9),
                "{step}"
            );
        }
    }

    #[test]
    fn temperatures_are_bounded_on_multiples_of_5() {
        assert_eq!(temperature_bounds(41.3, 78.2), (40.0, 80.0));
        assert_eq!(temperature_bounds(45.0, 70.0), (45.0, 75.0));
        assert_eq!(temperature_bounds(-3.0, 4.0), (-5.0, 5.0));
    }

    /// Until a chart installs [`time_spacer`], egui_plot's own marks (powers of ten of seconds) keep the date on
    /// ranges longer than a day.
    #[test]
    fn marks_of_the_default_spacer_keep_their_date_on_long_ranges() {
        let p = profile();
        let format = x_formatter(p.clone(), true);
        let t = utc(2026, 10, 2, 7, 46) + 40.0;
        let mark = GridMark {
            value: t,
            step_size: 100_000.0,
        };
        let label = format(mark, &(t..=t));
        assert_eq!(
            label,
            p.date_time(Timestamp::from_micros(t as i64 * 1_000_000))
        );
    }

    /// UIR-D13, BC-225: every value mark carries its unit after a no-break space, so that a mark never breaks
    /// between number and unit; a count has no unit and no trailing space.
    #[test]
    fn value_marks_join_number_and_unit_with_a_no_break_space() {
        let mark = |value: f64, step_size: f64| GridMark { value, step_size };
        let celsius = y_formatter(profile(), "°C", 1);
        assert_eq!(celsius(mark(70.0, 5.0), &(55.0..=75.0)), "70\u{a0}°C");
        assert_eq!(celsius(mark(72.5, 2.5), &(55.0..=75.0)), "72,5\u{a0}°C");
        let count = y_formatter(profile(), "", 0);
        assert_eq!(count(mark(4.0, 1.0), &(0.0..=5.0)), "4");
    }

    /// Item 291 (BC-2957): the labelled marks of an axis share one number of decimals, the fewest that write its step:
    /// a score axis by 0.25 reads "0,00" to "1,00", by 0.5 "0,0" to "1,0"; a temperature axis by 2.5 °C "70,0 °C" and
    /// "72,5 °C", by 5 °C "70 °C"; the right axis of a chart with two units takes its own step's. Before, a whole mark
    /// had no decimals and the others the unit's: "1", "0,50", "0".
    #[test]
    fn the_marks_of_an_axis_share_the_decimals_of_its_step() {
        // The unit's decimals: two for a saturation score, one for degrees Celsius (`format::display_scale`).
        let texts = |lo: f64, hi: f64, height: f64, symbol: &'static str| -> Vec<String> {
            let ppv = height / (hi - lo);
            let decimals = if symbol.is_empty() { 2 } else { 1 };
            let marks = value_grid(lo, hi, ppv, decimals);
            let step = marks.iter().map(|m| m.step_size).fold(0.0, f64::max);
            let format = y_formatter(profile(), symbol, decimals);
            marks
                .into_iter()
                .filter(|m| m.step_size == step)
                .map(|m| format(m, &(lo..=hi)))
                .collect()
        };
        assert_eq!(
            texts(0.0, 1.05, 250.0, ""),
            ["0,00", "0,25", "0,50", "0,75", "1,00"]
        );
        assert_eq!(texts(0.0, 1.05, 110.0, ""), ["0,0", "0,5", "1,0"]);
        assert_eq!(
            texts(65.0, 75.0, 170.0, "°C"),
            [
                "65,0\u{a0}°C",
                "67,5\u{a0}°C",
                "70,0\u{a0}°C",
                "72,5\u{a0}°C",
                "75,0\u{a0}°C"
            ]
        );
        assert_eq!(
            texts(55.0, 75.0, 170.0, "°C"),
            [
                "55\u{a0}°C",
                "60\u{a0}°C",
                "65\u{a0}°C",
                "70\u{a0}°C",
                "75\u{a0}°C"
            ]
        );
        let left = SharedAxis {
            start: 0.0,
            step: 25.0,
        };
        let score = SharedAxis {
            start: 0.0,
            step: 0.25,
        };
        let right = right_formatter(profile(), "", 2, left, score);
        let marks: Vec<String> = (0..=4)
            .map(|k| {
                let mark = GridMark {
                    value: f64::from(k) * 25.0,
                    step_size: 25.0,
                };
                right(mark, &(0.0..=100.0))
            })
            .collect();
        assert_eq!(marks, ["0,00", "0,25", "0,50", "0,75", "1,00"]);
        for step in [f64::NAN, f64::INFINITY, -1.0, 0.0, 1e-9, 1e30] {
            for most in [0, 2, 3, usize::MAX] {
                assert!(step_decimals(step, most) <= most.min(6), "{step} {most}");
            }
        }
    }

    /// Item 314: a step is written exactly with the fewest decimals whose last one it is a whole number of, one or more;
    /// a step finer than the last decimal allowed, or one that needs a further decimal, is not. Before, a step of 1e-9
    /// rounded to 0 within the test's absolute millionth and passed as written with none.
    #[test]
    fn a_step_is_written_exactly_with_a_whole_number_of_its_last_decimal() {
        for (step, most, decimals) in [
            (1.0, 3, Some(0)),
            (1e30, 0, Some(0)),
            (0.5, 3, Some(1)),
            (0.25, 2, Some(2)),
            (0.001, 3, Some(3)),
            (0.025, 3, Some(3)),
            (0.0025, 3, None),
            (0.0005, 3, None),
            (0.005, 2, None),
            (1e-9, 3, None),
            (1e-9, usize::MAX, None),
            (f64::NAN, 3, None),
            (f64::INFINITY, 3, None),
            (0.0, 3, None),
            (-0.5, 3, None),
        ] {
            assert_eq!(exact_decimals(step, most), decimals, "{step} with {most}");
        }
        assert_eq!(step_decimals(1e-9, 3), 3, "a step that no decimal writes");
        assert_eq!(least_step(3), 0.001);
        assert_eq!(least_step(1), 0.01, "at least two decimals");
        assert_eq!(least_step(usize::MAX), 1e-6, "at most six");
    }

    /// Item 314: the reach of automatic bounds is the multiple of the least step at or below the values and the one at
    /// or above them, also for a flat value off the multiples (a stored 1.1 V is 1.100 000 023 8 as an `f32`). Item
    /// 525: one value on a multiple, within the precision of its stored `f32` (1.2, 1.3 or 0.9 V), gets the multiple one
    /// step either side, and bounds on multiples are not widened by a step. None for values that are not finite or not
    /// in order, and for a magnitude where a step is lost in rounding (1e30).
    #[test]
    fn the_reach_is_the_multiples_around_the_values_and_a_step_either_side_of_one_multiple() {
        let close = |got: Option<(f64, f64)>, want: (f64, f64)| matches!(got, Some((a, b)) if (a - want.0).abs() < 1e-12 && (b - want.1).abs() < 1e-12);
        let stored = f64::from(1.1f32);
        for (lo, hi, want) in [
            (1.1004, 1.1006, (1.100, 1.101)),
            (1.1001, 1.1019, (1.100, 1.102)),
            (1.1004, 1.1004, (1.100, 1.101)),
            (stored, stored, (1.099, 1.101)),
            (f64::from(1.2f32), f64::from(1.2f32), (1.199, 1.201)),
            (f64::from(1.3f32), f64::from(1.3f32), (1.299, 1.301)),
            (f64::from(0.9f32), f64::from(0.9f32), (0.899, 0.901)),
            (f64::from(1.1004f32), f64::from(1.1004f32), (1.100, 1.101)),
            (f64::from(1.3f32), f64::from(1.4f32), (1.300, 1.400)),
            (1.1, 1.1013, (1.100, 1.102)),
            (1.2, 1.2, (1.199, 1.201)),
            (0.0, 0.0, (-0.001, 0.001)),
            (-1.2, -1.2, (-1.201, -1.199)),
        ] {
            let got = least_reach(lo, hi, 3);
            assert!(close(got, want), "{lo}..{hi}: {got:?}");
        }
        for (lo, hi) in [
            (1e30, 1e30),
            (1.2, 1.1),
            (f64::NAN, 1.1),
            (1.1, f64::INFINITY),
        ] {
            assert_eq!(least_reach(lo, hi, 3), None, "{lo}..{hi}");
        }
    }

    /// Item 291 (BC-2957): the marks of a volt axis by 0.005 V take three decimals, the unit's, so that neighbours read
    /// apart: "1,100 V", "1,105 V", "1,110 V" for a SoC voltage over 13 mV on a 160-point chart. Before, the marks
    /// had two decimals at most and neighbours read the same.
    #[test]
    fn the_marks_of_a_volt_axis_by_five_millivolts_read_apart() {
        let volts = crate::ui::format::display_scale(
            perfy_model::units::Unit::Volt,
            "cpu.voltage.soc",
            1.1,
        );
        let (lo, hi) = (1.0985, 1.1115);
        let marks = value_grid(lo, hi, 160.0 / (hi - lo), volts.decimals);
        let step = marks.iter().map(|m| m.step_size).fold(0.0, f64::max);
        assert!((step - 0.005).abs() < 1e-12, "{step}");
        let format = y_formatter(profile(), volts.symbol, volts.decimals);
        let texts: Vec<String> = marks
            .into_iter()
            .filter(|m| m.step_size == step)
            .map(|m| format(m, &(lo..=hi)))
            .collect();
        assert_eq!(texts, ["1,100\u{a0}V", "1,105\u{a0}V", "1,110\u{a0}V"]);
    }

    /// The labelled marks (value, text) of a plot `height` points high from `lo` to `hi` whose unit is written with
    /// `decimals`, as egui_plot labels them (more than 20 points apart).
    fn labelled(lo: f64, hi: f64, height: f64, decimals: usize) -> Vec<(f64, String)> {
        let ppv = height / (hi - lo);
        let format = y_formatter(profile(), "V", decimals);
        value_grid(lo, hi, ppv, decimals)
            .into_iter()
            .filter(|m| m.step_size * ppv > 20.0)
            .map(|m| (m.value, format(m, &(lo..=hi))))
            .collect()
    }

    /// Item 314 (BC-2957): the marks of a voltage over 1 mV (1.100 to 1.101 V with egui_plot's 5 % margin) stand one
    /// millivolt apart, the unit's last decimal, and read "1,100 V" and "1,101 V"; over 10 mV on a tall plot they stand
    /// 5 mV apart, not 2.5 mV. Before, the first were marked by 0.5 mV and read "1,100 V", "1,101 V", "1,101 V", the
    /// second read "1,100 V", "1,103 V" for 1.1025 V, "1,105 V".
    #[test]
    fn the_marks_of_a_volt_axis_over_one_millivolt_read_apart() {
        let texts = |lo: f64, hi: f64, height: f64| -> Vec<String> {
            labelled(lo, hi, height, 3)
                .into_iter()
                .map(|(_, t)| t)
                .collect()
        };
        assert_eq!(
            texts(1.09995, 1.10105, 156.0),
            ["1,100\u{a0}V", "1,101\u{a0}V"]
        );
        assert_eq!(
            texts(1.0995, 1.1105, 246.0),
            ["1,100\u{a0}V", "1,105\u{a0}V", "1,110\u{a0}V"]
        );
    }

    /// Item 314 (BC-2957): on any range, the labelled marks of an axis read apart and exactly, with one number of
    /// decimals at most its unit's ([`most_decimals`]): values that move by less than the unit's last decimal (a
    /// billionth, a third of it), tiny ranges of one to three last decimals, a voltage of three decimals, a load in
    /// percent, a clock in GHz, a count, a signal in dBm, a flat series widened by egui_plot's time span, and huge
    /// ranges; on plots of 100 to 500 points. Before, a step finer than the last decimal wrote neighbours alike
    /// ("4,60 GHz" four times over 3 MHz) or a mark that was not its value ("1,103 V" for 1.1025 V).
    #[test]
    fn no_axis_marks_a_step_finer_than_its_units_last_decimal() {
        // (unit decimals, a value of its range): volts, percent, GHz, counts, dBm, and a million watts, at whose
        // magnitude a billionth of the last decimal is lost in the float's rounding.
        let units = [
            (3, 1.1),
            (1, 45.0),
            (2, 4.6),
            (0, 0.0),
            (0, -60.0),
            (1, 1e6),
        ];
        let spans = [1e-9, 0.3, 0.5, 1.0, 1.2, 1.5, 2.0, 3.0, 7.0, 25.0, 1e3];
        for (decimals, at) in units {
            let least = least_step(decimals);
            let most = most_decimals(decimals);
            for span in spans {
                for offset in [0.0, 0.37] {
                    let lo = at + offset * least;
                    let hi = lo + span * least;
                    // egui_plot's margin of 5 % on each side, as the chart's automatic bounds show them.
                    let pad = (hi - lo) * 0.05;
                    for height in [100.0, 156.0, 246.0, 500.0] {
                        let marks = labelled(lo - pad, hi + pad, height, decimals);
                        if let Err(e) = honest(&marks, most) {
                            panic!("{decimals} decimals, {lo}..{hi} in {height}: {e}");
                        }
                    }
                }
            }
        }
        // A flat series that egui_plot widens by the time span (900 s), and huge ranges.
        for (lo, hi) in [
            (1.2 - 450.0, 1.2 + 450.0),
            (0.0, 1e15),
            (-1e30, 1e30),
            (-1e300, 1e300),
        ] {
            for decimals in [0, 3] {
                let marks = labelled(lo, hi, 156.0, decimals);
                assert!(!marks.is_empty(), "{lo}..{hi}");
                if let Err(e) = honest(&marks, most_decimals(decimals)) {
                    panic!("{lo}..{hi}: {e}");
                }
            }
        }
    }

    /// Item 314 (BC-3381): an axis whose range holds two multiples of its least step or more labels two marks or more
    /// (more than 20 points apart, where egui_plot labels them) on plots of 100 points or more: every range of 2 to 30
    /// least steps by 0.05 of one, at six offsets, on plots of 100 to 119 points (a Small chart's are 103 to 106) and
    /// on those of the other sizes, for units of 0 to 3 decimals; and a seeded sweep of 2 to 200 000 least steps on
    /// plots of 100 to 600 points. Before, a range of about 8.3 to 10 least steps on a plot of 100 to 119 points took
    /// the step of 5 least steps, which it holds once, as the 2.5 step is not written exactly and the 2 step stood
    /// under the 24 points asked for a third mark: 1 890 of the 185 130 ranges here had one mark or none, and
    /// 1.10078 to 1.10992 V on 103 points read "1,105 V" alone.
    #[test]
    fn a_range_over_two_least_steps_labels_two_marks() {
        let labelled = |lo: f64, hi: f64, height: f64, decimals: usize| -> usize {
            let ppv = height / (hi - lo);
            value_grid(lo, hi, ppv, decimals)
                .iter()
                .filter(|m| m.step_size * ppv > 20.0)
                .count()
        };
        let mut short = Vec::new();
        // (unit decimals, a value of its range): volts, GHz, dBm (written whole, marked to 0.01), a load in percent
        // and a power of 10 kW.
        for (decimals, at) in [(3, 1.1), (2, 4.6), (0, -60.0), (1, 45.0), (1, 1e4)] {
            let least = least_step(decimals);
            for height in [
                100.0, 103.0, 105.0, 106.0, 110.0, 115.0, 119.0, 153.0, 156.0, 243.0, 246.0,
            ] {
                for steps in (40..=600).map(|k| f64::from(k) * 0.05) {
                    for offset in [0.0, 0.13, 0.37, 0.5, 0.71, 0.9] {
                        let lo = at + offset * least;
                        let hi = lo + steps * least;
                        if labelled(lo, hi, height, decimals) < 2 {
                            short.push((decimals, lo, hi, height));
                        }
                    }
                }
            }
        }
        assert!(
            short.is_empty(),
            "{} axes with one mark or none, the first {:?}",
            short.len(),
            short.iter().take(5).collect::<Vec<_>>()
        );
        perfy_testkit::check("history-axis-two-marks", 20_000, |rng, _| {
            let decimals = usize::try_from(rng.below(4)).unwrap_or(0);
            let least = least_step(decimals);
            let magnitude = 10f64.powf(rng.unit_f64() * 6.0 - 2.0);
            let lo = if rng.chance(0.5) {
                magnitude
            } else {
                -magnitude
            };
            let hi = lo + least * 2.0 * 10f64.powf(rng.unit_f64() * 5.0);
            let height = 100.0 + rng.unit_f64() * 500.0;
            let n = labelled(lo, hi, height, decimals);
            if n < 2 {
                return Err(format!(
                    "{n} marks for {lo}..{hi} ({decimals} decimals) in {height}"
                ));
            }
            Ok(())
        });
    }

    /// Item 314 (BC-2957): the axes of a chart with two units take no step finer than their unit's last decimal: a
    /// voltage over 0.4 mV gets an axis by 1 mV, "1,100 V" to "1,104 V", whose marks read apart and exactly; a flat
    /// clock and a range of a few least steps too. Before, the voltage was marked by 0.1 mV and its five marks read
    /// "1,100 V".
    #[test]
    fn a_two_unit_axis_marks_no_step_finer_than_its_units_last_decimal() {
        use perfy_model::units::Unit;
        let left = SharedAxis {
            start: 0.0,
            step: 25.0,
        };
        let marks = |unit: Unit, decimals: usize, lo: f64, hi: f64| -> Vec<(f64, String)> {
            let right = shared_axis(unit, 1.0, decimals, lo, hi);
            let format = right_formatter(profile(), "V", decimals, left, right);
            (0..=DUAL_INTERVALS)
                .map(|k| {
                    let mark = GridMark {
                        value: f64::from(k) * 25.0,
                        step_size: 25.0,
                    };
                    (
                        right.start + f64::from(k) * right.step,
                        format(mark, &(0.0..=100.0)),
                    )
                })
                .collect()
        };
        let volts: Vec<String> = marks(Unit::Volt, 3, 1.1, 1.1004)
            .into_iter()
            .map(|(_, t)| t)
            .collect();
        assert_eq!(
            volts,
            [
                "1,100\u{a0}V",
                "1,101\u{a0}V",
                "1,102\u{a0}V",
                "1,103\u{a0}V",
                "1,104\u{a0}V"
            ]
        );
        for (unit, decimals, lo, hi) in [
            (Unit::Volt, 3, 1.1, 1.1004),
            (Unit::Volt, 3, 1.1, 1.1 + 1e-9),
            (Unit::Volt, 3, 1.1, 1.1),
            (Unit::Volt, 3, 1.0995, 1.1105),
            (Unit::Hertz, 2, 4.601, 4.604),
            (Unit::Hertz, 2, 4.6, 4.6),
            (Unit::DecibelMilliwatt, 0, -60.3, -60.1),
            (Unit::Watt, 1, 0.001, 0.004),
            (Unit::Ratio, 1, 12.0, 80.0),
        ] {
            let m = marks(unit, decimals, lo, hi);
            if let Err(e) = honest(&m, most_decimals(decimals)) {
                panic!("{unit:?} {lo}..{hi}: {e}");
            }
        }
    }

    /// UIR-30: each axis of a two-unit chart has 4 intervals on a 1-2-2.5-5 step covering its values; ratios span
    /// 0-100 % and saturation scores 0-1 (D3), power starts at zero, temperatures end on multiples of 5 °C.
    #[test]
    fn shared_axes_cover_their_values_on_round_steps() {
        use perfy_model::units::Unit;
        let a = |u, decimals, lo, hi| {
            let s = shared_axis(u, 100.0, decimals, lo, hi);
            (s.start, s.step)
        };
        assert_eq!(a(Unit::Ratio, 1, 12.0, 80.0), (0.0, 25.0));
        let score = shared_axis(Unit::Ratio, 1.0, 2, 0.12, 0.8);
        assert_eq!((score.start, score.step), (0.0, 0.25));
        assert_eq!(a(Unit::Watt, 1, 3.0, 90.0), (0.0, 25.0));
        assert_eq!(a(Unit::Celsius, 1, 58.2, 73.9), (55.0, 5.0));
        assert_eq!(a(Unit::Celsius, 1, 41.0, 95.0), (40.0, 20.0));
        assert_eq!(a(Unit::Hertz, 2, 4.61, 5.52), (4.5, 0.5));
        perfy_testkit::check("history-shared-axis", 500, |rng, _| {
            let lo = rng.unit_f64() * 200.0 - 50.0;
            let hi = lo + rng.unit_f64() * 300.0;
            for (unit, decimals) in [(Unit::Celsius, 1), (Unit::Watt, 1), (Unit::Volt, 3)] {
                let s = shared_axis(unit, 1.0, decimals, lo, hi);
                if !(s.start <= lo + 1e-9 && s.end() >= hi - 1e-9) {
                    return Err(format!("{unit:?} {lo}..{hi}: {s:?}"));
                }
                let mantissa = s.step / 10f64.powi(s.step.log10().floor() as i32);
                if ![1.0, 2.0, 2.5, 5.0]
                    .iter()
                    .any(|m| (m - mantissa).abs() < 1e-9)
                {
                    return Err(format!("{unit:?} step {}", s.step));
                }
            }
            Ok(())
        });
    }

    /// BC-2962: a flat range of an absurd value on a unit that does not start at zero (a stuck sensor at 1e30 or
    /// `f32::MAX`, a single sample of 1e16 or more) gets an axis of some height that covers it, with a finite positive
    /// step. Before, the unit added above a flat range was lost in the float's rounding at that magnitude, the step's
    /// exponent was taken of 0 and overflowed: a panic, in release builds too, and Measurements "could not be drawn".
    #[test]
    fn a_flat_absurd_range_gets_an_axis_of_some_height() {
        use perfy_model::units::Unit;
        for (unit, decimals, v) in [
            (Unit::Celsius, 1, 1e30),
            (Unit::Volt, 3, -1e30),
            (Unit::Celsius, 1, f64::from(f32::MAX)),
            (Unit::Hertz, 2, 1e16),
            (Unit::DecibelMilliwatt, 0, -f64::from(f32::MAX)),
        ] {
            let s = shared_axis(unit, 1.0, decimals, v, v);
            assert!(
                s.start.is_finite() && s.step.is_finite() && s.step > 0.0,
                "{unit:?} {v}: {s:?}"
            );
            assert!(
                s.end() > s.start && s.start <= v && s.end() >= v,
                "{unit:?} {v}: {s:?}"
            );
        }
    }

    /// BC-2962, AGENTS.md section 15: any two bounds, absurd or not, give an axis with a finite start, a finite
    /// positive step and a top above its start, that covers the bounds when they are finite, in order and within
    /// [`AXIS_LIMIT`] (a ratio from 0; within a relative rounding of their magnitude).
    #[test]
    fn shared_axes_of_any_bounds_are_finite_with_a_positive_step() {
        use perfy_model::units::Unit;
        let values = [
            f64::NAN,
            f64::NEG_INFINITY,
            -f64::MAX,
            -1e300,
            -f64::from(f32::MAX),
            -1e30,
            -1e16,
            -1.0,
            -f64::MIN_POSITIVE,
            0.0,
            5e-324,
            1e-300,
            0.5,
            9_007_199_254_740_993.0,
            1e16,
            1e30,
            f64::from(f32::MAX),
            1e300,
            f64::MAX,
            f64::INFINITY,
        ];
        let units = [
            Unit::Celsius,
            Unit::Volt,
            Unit::Hertz,
            Unit::DecibelMilliwatt,
            Unit::Watt,
            Unit::Ratio,
        ];
        for (unit, decimals) in units.into_iter().flat_map(|u| [(u, 0), (u, 3)]) {
            for full in [1.0, 100.0, 0.0, -1.0, f64::NAN, f64::MAX] {
                for lo in values {
                    for hi in values {
                        let s = shared_axis(unit, full, decimals, lo, hi);
                        let what = format!("{unit:?} {decimals} {full} {lo}..{hi}: {s:?}");
                        assert!(
                            s.start.is_finite() && s.step.is_finite() && s.step > 0.0,
                            "{what}"
                        );
                        assert!(s.end().is_finite() && s.end() > s.start, "{what}");
                        let inside = |v: f64| v.is_finite() && v.abs() <= AXIS_LIMIT;
                        if inside(lo) && inside(hi) && lo <= hi {
                            let tol = 1e-9 * lo.abs().max(hi.abs()).max(1.0);
                            let from = if unit == Unit::Ratio { 0.0 } else { lo };
                            assert!(s.start <= from + tol && s.end() >= hi - tol, "{what}");
                        }
                    }
                }
            }
        }
    }

    /// BC-2962: the value steps of any span are made without overflowing the exponent of their base, 0 and spans that
    /// are not finite included (`value_grid` asks for none of them, a later caller might).
    #[test]
    fn value_steps_of_any_span_do_not_overflow() {
        for around in [0.0, -1.0, f64::NAN, f64::INFINITY, 5e-324, 1.0, f64::MAX] {
            assert_eq!(value_steps(around).count(), 16, "{around}");
        }
    }

    /// UIR-30: the right axis reads the left axis's marks in its own unit.
    #[test]
    fn the_right_axis_reads_the_left_marks_in_its_unit() {
        let left = SharedAxis {
            start: 0.0,
            step: 25.0,
        };
        let right = SharedAxis {
            start: 55.0,
            step: 5.0,
        };
        let f = right_formatter(profile(), "°C", 1, left, right);
        let mark = |value: f64| GridMark {
            value,
            step_size: 25.0,
        };
        assert_eq!(f(mark(0.0), &(0.0..=100.0)), "55\u{a0}°C");
        assert_eq!(f(mark(75.0), &(0.0..=100.0)), "70\u{a0}°C");
        assert_eq!(f(mark(100.0), &(0.0..=100.0)), "75\u{a0}°C");
    }

    #[test]
    fn seconds_leave_the_time_pattern() {
        assert_eq!(without_seconds("HH:mm:ss"), "HH:mm");
        assert_eq!(without_seconds("h:mm:ss tt"), "h:mm tt");
        assert_eq!(without_seconds("HH:mm"), "HH:mm");
    }
}
