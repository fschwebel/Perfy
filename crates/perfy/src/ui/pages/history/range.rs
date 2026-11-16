//! The History page range (UIR-15, UIR-27): the presets, a span chosen on a chart, the stack of previous ranges for
//! "Back", following live data, and the range bar above the charts: the presets, "Earlier" and "Later" (by half the
//! range, keys `[` and `]`), "Zoom out" (twice the range, key `-`), "Back", "Now" (key End) and "Follow live".
//! "Custom" opens two fields, "From" and "To", in local time as `yyyy-MM-dd HH:mm` with ASCII digits.
//!
//! Follow live (UIR-D20): a range that follows ends at the clock and moves with it. The charts draw the latest
//! answer and, after its end, the live samples of the 15-minute ring (`chart::live_tail`); the page queries again
//! every [`live_interval_us`]. Presets of 24 h or less follow when chosen; any other change of the range (a
//! selection, the wheel, "Back" to a span) stops following, and the "Follow live" box turns it on or off.

use super::HistoryState;
use super::axis::utc_of_local;
use crate::ui::app::App;
use crate::ui::format::FormatProfile;
use crate::ui::tz::{TimeZone, civil, days_from_civil};
use crate::ui::widgets::{self, range_bar};
use eframe::egui;
use perfy_model::time::Timestamp;
use perfy_wire::ui::Tier;

/// The range presets.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RangePreset {
    Min15,
    Hour1,
    Hour6,
    Day1,
    Day7,
    Day30,
    All,
}

impl RangePreset {
    pub const ALL: [RangePreset; 7] = [
        RangePreset::Min15,
        RangePreset::Hour1,
        RangePreset::Hour6,
        RangePreset::Day1,
        RangePreset::Day7,
        RangePreset::Day30,
        RangePreset::All,
    ];

    pub fn label(self) -> &'static str {
        match self {
            RangePreset::Min15 => "15 min",
            RangePreset::Hour1 => "1 h",
            RangePreset::Hour6 => "6 h",
            RangePreset::Day1 => "24 h",
            RangePreset::Day7 => "7 days",
            RangePreset::Day30 => "30 days",
            RangePreset::All => "All",
        }
    }

    /// Length in seconds; "All" first looks one year back, then narrows to the data found.
    pub fn seconds(self) -> i64 {
        match self {
            RangePreset::Min15 => 15 * 60,
            RangePreset::Hour1 => 3600,
            RangePreset::Hour6 => 6 * 3600,
            RangePreset::Day1 => 86_400,
            RangePreset::Day7 => 7 * 86_400,
            RangePreset::Day30 => 30 * 86_400,
            RangePreset::All => 366 * 86_400,
        }
    }

    /// Whether the preset follows live data when chosen (UIR-D20): presets ending now of 24 h or less.
    pub fn follows(self) -> bool {
        self != RangePreset::All && self.seconds() <= 86_400
    }
}

/// The shortest interval between two queries while following live data, in seconds.
pub const LIVE_MIN_S: i64 = 10;

/// The longest interval between two queries while following live data, in seconds: the live ring holds 15 minutes
/// (`model::LIVE_SPAN_US`), and the samples after the latest answer are drawn from it, so a longer interval would
/// leave a hole before the ring's oldest sample.
pub const LIVE_MAX_S: i64 = 600;

/// The interval between two queries while following a range `span_us` long (UIR-27): a sixtieth of the span, at
/// least [`LIVE_MIN_S`] and at most [`LIVE_MAX_S`].
pub fn live_interval_us(span_us: i64) -> i64 {
    (span_us / 60).clamp(LIVE_MIN_S * 1_000_000, LIVE_MAX_S * 1_000_000)
}

/// A change of the time range made on a chart (UIR-15). `chart` produces it from pointer input; this module applies
/// it to the page range and its stack of previous ranges, and queries again.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ViewChange {
    /// A drag selection was released: the selected span becomes the range at once.
    Select { from: Timestamp, to: Timestamp },
    /// A wheel zoom or pan step: the range follows, and the query waits until 250 ms after the last step.
    Wheel { from: Timestamp, to: Timestamp },
    /// A double-click: back to the previous range.
    Back,
}

/// A page range: a preset ending now, or a span chosen on a chart.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PageRange {
    Preset(RangePreset),
    Span { from: Timestamp, to: Timestamp },
}

pub use crate::ui::widgets::range_bar::{OLDEST, Step, stepped};

/// The pattern of the custom range fields.
pub const CUSTOM_PATTERN: &str = "yyyy-MM-dd HH:mm";

/// `t` as a custom range field shows it: the local time as `yyyy-MM-dd HH:mm`.
pub fn custom_text(zone: &TimeZone, t: Timestamp) -> String {
    let c = civil(zone.to_local_us(t.micros()));
    format!(
        "{:04}-{:02}-{:02} {:02}:{:02}",
        c.year, c.month, c.day, c.hour, c.minute
    )
}

/// The instant of a custom range field: a local time written `yyyy-MM-dd HH:mm` with ASCII digits (surrounding
/// spaces allowed), an existing date and time, converted as the time axis converts local times
/// (`axis::utc_of_local`).
pub fn parse_custom(zone: &TimeZone, text: &str) -> Option<Timestamp> {
    let b = text.trim().as_bytes();
    let shape = b.len() == 16
        && b.iter().enumerate().all(|(i, c)| match i {
            4 | 7 => *c == b'-',
            10 => *c == b' ',
            13 => *c == b':',
            _ => c.is_ascii_digit(),
        });
    if !shape {
        return None;
    }
    let n = |r: std::ops::Range<usize>| {
        b.get(r)
            .unwrap_or(&[])
            .iter()
            .fold(0i64, |v, c| v * 10 + i64::from(c - b'0'))
    };
    let (y, m, d, h, mi) = (n(0..4), n(5..7), n(8..10), n(11..13), n(14..16));
    let days_in_month =
        days_from_civil(y + i64::from(m == 12), m % 12 + 1, 1) - days_from_civil(y, m, 1);
    if !(1..=12).contains(&m) || !(1..=days_in_month).contains(&d) || h > 23 || mi > 59 {
        return None;
    }
    let local_s = days_from_civil(y, m, d) * 86_400 + h * 3600 + mi * 60;
    Some(Timestamp::from_secs(utc_of_local(zone, local_s)))
}

/// The range of the custom fields at `now`, or why it is refused.
pub fn custom_range(
    zone: &TimeZone,
    (from, to): (&str, &str),
    now: Timestamp,
) -> Result<(Timestamp, Timestamp), String> {
    let field = |name: &str, text: &str| {
        parse_custom(zone, text)
            .ok_or_else(|| format!("{name}: write the local time as {CUSTOM_PATTERN}"))
    };
    let (from, to) = (field("From", from)?, field("To", to)?);
    if from >= to {
        return Err("From must be before To".to_owned());
    }
    if from < OLDEST {
        return Err("From must be after 2000-01-01".to_owned());
    }
    if to > now {
        return Err(format!(
            "To must not be after now ({})",
            custom_text(zone, now)
        ));
    }
    Ok((from, to))
}

/// Previous page ranges kept for "Back" (double-click).
pub const BACK_DEPTH: usize = 20;

/// Seconds after the last wheel step before the page queries again.
pub const WHEEL_SETTLE: f64 = 0.25;

impl HistoryState {
    /// The page range.
    pub fn page_range(&self) -> PageRange {
        match self.view {
            Some((from, to)) => PageRange::Span { from, to },
            None => PageRange::Preset(self.range),
        }
    }

    /// Makes `range` the page range, keeping the former one for "Back" when `remember`. A preset follows live data
    /// when [`RangePreset::follows`]; a span does not (UIR-D20).
    pub(super) fn set_range(&mut self, range: PageRange, remember: bool) {
        if remember && range != self.page_range() {
            self.back.push(self.page_range());
            if self.back.len() > BACK_DEPTH {
                self.back.remove(0);
            }
        }
        match range {
            PageRange::Preset(p) => {
                self.range = p;
                self.view = None;
                self.follow = p.follows();
            }
            PageRange::Span { from, to } => {
                self.view = Some((from, to));
                self.follow = false;
            }
        }
        self.narrow = None;
    }

    /// Whether the page range follows live data.
    pub fn follows(&self) -> bool {
        self.follow
    }

    /// Turns following live data on or off. Turned on, the range keeps its length and ends at the clock from the
    /// next query; "All" becomes the span it was narrowed to, so that it is not fitted again at every query.
    pub fn set_follow(&mut self, on: bool) {
        if on == self.follow {
            return;
        }
        self.follow = on;
        if on {
            if self.view.is_none()
                && self.range == RangePreset::All
                && let Some(r) = self.round
            {
                self.view = Some((r.from, r.to));
            }
            self.narrow = None;
            self.wheel_until = None;
            self.dirty = true;
        } else {
            self.live_due = None;
        }
    }

    /// The range the charts show at `now`, the latest answer covering `answered`: a chosen span, else the answered
    /// range; while following, the same length ending at `now`.
    pub(super) fn shown(
        &self,
        now: Timestamp,
        answered: (Timestamp, Timestamp),
    ) -> (Timestamp, Timestamp) {
        let (from, to) = self.view.unwrap_or(answered);
        if !self.follow || self.wheel_until.is_some() {
            return (from, to);
        }
        let len = to.micros_since(from);
        (now.checked_add_micros(-len).unwrap_or(from), now)
    }

    /// Applies a view change made on a chart at egui time `time` (UIR-15): a selection becomes the page range and
    /// is queried at once; wheel steps move the page range and are queried [`WHEEL_SETTLE`] after the last one;
    /// "Back" returns to the previous page range.
    pub fn apply_view(&mut self, change: ViewChange, time: f64) {
        match change {
            ViewChange::Select { from, to } if from < to => {
                self.set_range(PageRange::Span { from, to }, true);
                self.wheel_until = None;
                self.dirty = true;
            }
            ViewChange::Wheel { from, to } if from < to => {
                // A burst of wheel steps is one step back.
                let first = self.wheel_until.is_none();
                self.set_range(PageRange::Span { from, to }, first);
                self.wheel_until = Some(time + WHEEL_SETTLE);
            }
            ViewChange::Back => {
                if let Some(previous) = self.back.pop() {
                    self.set_range(previous, false);
                    self.wheel_until = None;
                    self.dirty = true;
                }
            }
            ViewChange::Select { .. } | ViewChange::Wheel { .. } => {}
        }
    }

    /// At egui time `time`: queries the range of a finished burst of wheel steps; while one goes on, the seconds
    /// until it settles.
    pub fn settle(&mut self, time: f64) -> Option<f64> {
        let until = self.wheel_until?;
        if time >= until {
            self.wheel_until = None;
            self.dirty = true;
            None
        } else {
            Some(until - time)
        }
    }

    /// The range shown at `now`, if any range was queried or chosen yet.
    pub(super) fn current(&self, now: Timestamp) -> Option<(Timestamp, Timestamp)> {
        let answered = self.view.or(self.round.map(|r| (r.from, r.to)))?;
        Some(self.shown(now, answered))
    }

    /// Opens "Custom" with the range shown at `now`, or closes it.
    pub(super) fn toggle_custom(&mut self, zone: &TimeZone, now: Timestamp) {
        if self.custom.take().is_some() {
            self.custom_error = None;
            return;
        }
        let (from, to) = self.current(now).unwrap_or((
            now.checked_add_micros(-RangePreset::Min15.seconds() * 1_000_000)
                .unwrap_or(now),
            now,
        ));
        self.custom = Some((custom_text(zone, from), custom_text(zone, to)));
    }

    /// Shows the range of the custom fields at `now`: a span kept for "Back" that does not follow live data; or
    /// keeps the page range and says why it is refused.
    pub(super) fn apply_custom(&mut self, zone: &TimeZone, now: Timestamp) {
        let Some((from, to)) = &self.custom else {
            return;
        };
        match custom_range(zone, (from, to), now) {
            Ok((from, to)) => {
                self.custom_error = None;
                self.set_range(PageRange::Span { from, to }, true);
                self.wheel_until = None;
                self.dirty = true;
            }
            Err(e) => self.custom_error = Some(e),
        }
    }

    /// Whether "Later" can move the range: it ends before `now`.
    pub(super) fn can_step_later(&self, now: Timestamp) -> bool {
        self.current(now).is_some_and(|(_, to)| to < now)
    }

    /// Applies a step of the range bar at `now` (UIR-27). "Earlier", "Later" and "Zoom out" make the stepped range a
    /// span that no longer follows live data, kept for "Back"; "Now" makes the range end at the clock and follow.
    pub fn step(&mut self, step: Step, now: Timestamp) {
        if step == Step::Now && self.view.is_none() {
            // A preset ends at the clock when it is queried.
            self.set_follow(true);
            self.dirty = true;
            return;
        }
        let Some(current) = self.current(now) else {
            return;
        };
        let (from, to) = stepped(current, step, now);
        if (from, to) == current && step != Step::Now {
            return;
        }
        self.set_range(PageRange::Span { from, to }, true);
        self.follow = step == Step::Now;
        self.wheel_until = None;
        self.dirty = true;
    }

    /// Whether the charts show another range than the page range: a query or a wheel burst is under way. The
    /// periodic query of a range that follows live data is not an update of the range.
    pub fn is_updating(&self) -> bool {
        self.wheel_until.is_some() || (self.is_pending() && !self.live_refresh)
    }
}

/// The key of the overview's open state in ui.toml's `[sections]` (item 295).
const OVERVIEW_SECTION: &str = "history_overview";

/// The range control (`widgets::range_bar`, shared with the Timeline, LUI-40): the presets, "Custom", "Whole
/// history", the steps, "Back", "Follow live" and "Refresh", the keys of the steps (read only while the page has a
/// chart, `charted`), and under the row, while "Whole history" is open, the overview of the whole stored history
/// (`navigator`, item 295), whose drag or click chooses the range. The overview is closed by default and its state is
/// kept in `[sections]`.
pub(super) fn bar(ui: &mut egui::Ui, app: &mut App, charted: bool) {
    if let Some(open) = app.section_initial(OVERVIEW_SECTION) {
        app.history.nav.set_open(open);
    }
    let now = app.range_end();
    let labels = RangePreset::ALL.map(RangePreset::label);
    let h = &app.history;
    let shown = range_bar::Bar {
        presets: &labels,
        current: RangePreset::ALL
            .iter()
            .position(|p| h.page_range() == PageRange::Preset(*p)),
        custom_open: h.custom.is_some(),
        known: h.current(now).is_some(),
        can_later: h.can_step_later(now),
        can_back: !h.back.is_empty(),
        follow: h.follow,
        custom_hint: CUSTOM_HINT,
        overview: Some(h.nav.is_open()),
    };
    // F5 is the page's "Refresh" (UIR-09); History did not read it before (BC-220).
    let mut refresh = app.take_page_refresh();
    let zone = app.profile.zone.clone();
    for action in range_bar::show(ui, &shown, charted) {
        let h = &mut app.history;
        match action {
            range_bar::Action::Preset(i) => {
                if let Some(preset) = RangePreset::ALL.get(i) {
                    h.set_range(PageRange::Preset(*preset), true);
                    h.wheel_until = None;
                    h.dirty = true;
                }
            }
            range_bar::Action::ToggleCustom => h.toggle_custom(&zone, now),
            range_bar::Action::ToggleOverview => {
                let open = !h.nav.is_open();
                h.nav.set_open(open);
            }
            range_bar::Action::Step(step) => h.step(step, now),
            range_bar::Action::Back => h.apply_view(ViewChange::Back, ui.input(|i| i.time)),
            range_bar::Action::Follow(on) => h.set_follow(on),
            range_bar::Action::Refresh => refresh = true,
        }
    }
    if refresh {
        app.history.narrow = None;
        app.history.refresh += 1;
        app.history.dirty = true;
    }
    app.section_record(OVERVIEW_SECTION, app.history.nav.is_open());
    if app.history.nav.is_open()
        && let Some(change) = super::navigator::show(ui, app)
    {
        app.history.apply_view(change, ui.input(|i| i.time));
        ui.ctx().request_repaint();
    }
}

/// The hover text of "Custom".
pub const CUSTOM_HINT: &str = "Choose the start and end (yyyy-MM-dd HH:mm, local time)";

/// The row of "Custom", while it is open: the "From" and "To" fields, "Show" (or Enter in a field), and why the range
/// was refused, as the named value "Measurements custom range".
pub(super) fn custom_row(ui: &mut egui::Ui, app: &mut App) {
    let now = app.range_end();
    let zone = app.profile.zone.clone();
    let h = &mut app.history;
    let Some((from, to)) = h.custom.as_mut() else {
        return;
    };
    if range_bar::custom_row(ui, (from, to), CUSTOM_PATTERN) {
        h.apply_custom(&zone, now);
    }
    if let Some(e) = &h.custom_error {
        widgets::named_value(ui, "Measurements custom range", e, false);
    }
}

/// The text of the range line (UIR-27, UIR-D17): "<date> <time> to <time> (<length>), UTC+02:00, raw samples". The
/// end has its date when it falls on another local day than the start; the UTC offset is the one at the start, or
/// "UTC+02:00 to UTC+01:00" when it changes within the range. The range line is the place that carries the offset,
/// because History views are captured and shared.
pub(super) fn line_text(
    profile: &FormatProfile,
    (from, to): (Timestamp, Timestamp),
    tier: Tier,
) -> String {
    let end = if profile.date(from) == profile.date(to) {
        profile.time(to)
    } else {
        profile.date_time(to)
    };
    let (a, b) = (profile.offset_label(from), profile.offset_label(to));
    let offset = if a == b { a } else { format!("{a} to {b}") };
    format!(
        "{} to {end} ({}), {offset}, {}",
        profile.date_time(from),
        profile.duration(to.micros_since(from) as f64 / 1e6),
        tier_label(tier)
    )
}

/// What the line and the band of a chart show on `tier`, given on hover of the range line (UIR-D16 (iii): the line
/// keeps the last value of each column until the envelope carries a mean).
pub(super) fn line_hint(tier: Tier) -> &'static str {
    match tier {
        Tier::Raw => {
            "Line: the last sample in each column. Band: the lowest to the highest sample in the column."
        }
        Tier::Minute => {
            "Line: the mean of the last 1-minute bucket in each column. Band: the lowest to the highest value in the \
             column."
        }
        Tier::Hour => {
            "Line: the mean of the last 1-hour bucket in each column. Band: the lowest to the highest value in the \
             column."
        }
    }
}

/// The range line: the named value "Measurements range" ([`line_text`], ", updating" while the charts show another
/// range), which explains the line and the band on hover ([`line_hint`]).
pub(super) fn line(
    ui: &mut egui::Ui,
    profile: &FormatProfile,
    range: (Timestamp, Timestamp),
    tier: Tier,
    updating: bool,
) {
    let updating = if updating { ", updating" } else { "" };
    let text = format!("{}{updating}", line_text(profile, range, tier));
    widgets::named_value(ui, "Measurements range", &text, false).on_hover_text(line_hint(tier));
}

/// The tier of an answer as named on the range line.
pub(super) fn tier_label(t: Tier) -> &'static str {
    match t {
        Tier::Raw => "raw samples",
        Tier::Minute => "1-minute rollups",
        Tier::Hour => "1-hour rollups",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The instant `secs` seconds after 1970-01-01 UTC.
    fn at(secs: i64) -> Timestamp {
        Timestamp::from_micros(secs * 1_000_000)
    }

    /// The instant `secs` seconds after 2026-09-21 (a range the collector accepts).
    fn t(secs: i64) -> Timestamp {
        at(1_790_000_000 + secs)
    }

    /// UIR-27, UIR-D17: the range line carries the UTC offset; the end has its date only on another day.
    #[test]
    fn the_range_line_has_the_utc_offset_and_the_end_date_on_another_day() {
        let p = FormatProfile::day_first();
        // 2026-10-04 11:00:00 UTC is 13:00 in Berlin (UTC+02:00).
        let from = at(1_791_111_600);
        let hour = from.checked_add_micros(3_600_000_000).expect("in range");
        assert_eq!(
            line_text(&p, (from, hour), Tier::Raw),
            format!(
                "{} to {} (1\u{a0}h\u{a0}00\u{a0}min), UTC+02:00, raw samples",
                p.date_time(from),
                p.time(hour)
            )
        );
        let days = from
            .checked_add_micros(2 * 86_400_000_000)
            .expect("in range");
        assert_eq!(
            line_text(&p, (from, days), Tier::Minute),
            format!(
                "{} to {} (2\u{a0}d\u{a0}00\u{a0}h), UTC+02:00, 1-minute rollups",
                p.date_time(from),
                p.date_time(days)
            )
        );
    }

    /// UIR-D17: a range across the end of daylight time (2026-10-25 in Berlin) names both offsets.
    #[test]
    fn a_range_across_a_clock_change_names_both_offsets() {
        let p = FormatProfile::day_first();
        // 2026-10-24 22:00 UTC to 2026-10-25 22:00 UTC.
        let from = at(1_792_879_200);
        let to = from.checked_add_micros(86_400_000_000).expect("in range");
        let text = line_text(&p, (from, to), Tier::Raw);
        assert!(
            text.contains(", UTC+02:00 to UTC+01:00, raw samples"),
            "{text}"
        );
    }

    /// UIR-27: a sixtieth of the span, from 10 s to 10 min.
    #[test]
    fn the_live_interval_is_a_sixtieth_of_the_span_within_bounds() {
        let s = |s: i64| s * 1_000_000;
        assert_eq!(live_interval_us(s(15 * 60)), s(15));
        assert_eq!(live_interval_us(s(3600)), s(60));
        assert_eq!(live_interval_us(s(60)), s(10));
        assert_eq!(live_interval_us(s(86_400)), s(600));
    }

    /// UIR-D20: presets of 24 h or less follow live data; a span does not, and turning it on keeps the length.
    #[test]
    fn presets_of_a_day_or_less_follow_and_spans_do_not() {
        let followed: Vec<bool> = RangePreset::ALL.iter().map(|p| p.follows()).collect();
        assert_eq!(followed, [true, true, true, true, false, false, false]);
        let mut state = HistoryState::default();
        assert!(state.follows());
        let (from, to) = (at(1_000), at(1_600));
        state.apply_view(ViewChange::Select { from, to }, 0.0);
        assert!(!state.follows());
        assert_eq!(state.shown(at(5_000), (from, to)), (from, to));
        state.set_follow(true);
        assert_eq!(state.shown(at(5_000), (from, to)), (at(4_400), at(5_000)));
        state.apply_view(ViewChange::Back, 0.0);
        assert!(state.follows(), "back to the 15-minute preset");
    }

    /// UIR-27: steps by half the range, zoom out around the middle, "Now", and the bounds at now and 2000.
    #[test]
    fn steps_move_by_half_the_range_and_stay_before_now() {
        let now = t(10_000);
        let range = (t(8_000), t(9_000));
        assert_eq!(stepped(range, Step::Earlier, now), (t(7_500), t(8_500)));
        assert_eq!(stepped(range, Step::Later, now), (t(8_500), t(9_500)));
        assert_eq!(stepped(range, Step::ZoomOut, now), (t(7_500), t(9_500)));
        assert_eq!(stepped(range, Step::Now, now), (t(9_000), t(10_000)));
        // Later and Zoom out stop at now, keeping the length.
        assert_eq!(
            stepped((t(8_800), t(9_800)), Step::Later, now),
            (t(9_000), t(10_000))
        );
        assert_eq!(
            stepped((t(9_000), t(10_000)), Step::ZoomOut, now),
            (t(8_000), t(10_000))
        );
        // Earlier stops at 2000-01-01.
        let old = (
            OLDEST,
            OLDEST.checked_add_micros(1_000_000_000).expect("in range"),
        );
        assert_eq!(stepped(old, Step::Earlier, now), old);
    }

    /// UIR-27: a step makes a span that no longer follows and can be undone with "Back"; "Now" follows again.
    #[test]
    fn a_step_is_a_span_kept_for_back_and_now_follows_again() {
        let mut state = HistoryState::default();
        let (from, to) = (t(1_000), t(1_600));
        state.apply_view(ViewChange::Select { from, to }, 0.0);
        state.step(Step::Earlier, t(5_000));
        assert_eq!(
            state.page_range(),
            PageRange::Span {
                from: t(700),
                to: t(1_300)
            }
        );
        assert!(!state.follows());
        state.step(Step::Now, t(5_000));
        assert_eq!(
            state.page_range(),
            PageRange::Span {
                from: t(4_400),
                to: t(5_000)
            }
        );
        assert!(state.follows());
        state.apply_view(ViewChange::Back, 0.0);
        assert_eq!(
            state.page_range(),
            PageRange::Span {
                from: t(700),
                to: t(1_300)
            }
        );
    }

    /// UIR-27: a custom field is a local `yyyy-MM-dd HH:mm` with ASCII digits and an existing date and time.
    #[test]
    fn a_custom_time_is_parsed_in_local_time_and_validated() {
        let zone = TimeZone::by_windows_name("W. Europe Standard Time");
        // 2026-10-04 13:00 in Berlin is 11:00 UTC.
        assert_eq!(
            parse_custom(&zone, "2026-10-04 13:00"),
            Some(at(1_791_111_600))
        );
        assert_eq!(
            parse_custom(&zone, " 2026-10-04 13:00 "),
            Some(at(1_791_111_600))
        );
        assert_eq!(custom_text(&zone, at(1_791_111_600)), "2026-10-04 13:00");
        for bad in [
            "2026-10-04",
            "2026-10-04 13:00:00",
            "2026/10/04 13:00",
            "2026-13-04 13:00",
            "2026-02-29 13:00",
            "2026-04-31 13:00",
            "2026-10-04 24:00",
            "2026-10-04 13:60",
            "\u{0662}026-10-04 13:00",
            "",
        ] {
            assert_eq!(parse_custom(&zone, bad), None, "{bad}");
        }
        assert!(
            parse_custom(&zone, "2028-02-29 13:00").is_some(),
            "leap day"
        );
        // The repeated hour of 2026-10-25: one of its two instants, which reads back as written.
        let repeated = parse_custom(&zone, "2026-10-25 02:30").expect("parses");
        assert_eq!(custom_text(&zone, repeated), "2026-10-25 02:30");
    }

    /// UIR-27: a custom range must be ordered, after 2000 and not after now.
    #[test]
    fn a_custom_range_is_ordered_and_not_after_now() {
        let zone = TimeZone::by_windows_name("W. Europe Standard Time");
        let now = at(1_791_111_600 + 7200);
        let ok = custom_range(&zone, ("2026-10-04 13:00", "2026-10-04 14:00"), now);
        assert_eq!(ok, Ok((at(1_791_111_600), at(1_791_111_600 + 3600))));
        let err = |f, t| custom_range(&zone, (f, t), now).expect_err("refused");
        assert_eq!(
            err("2026-10-04 14:00", "2026-10-04 13:00"),
            "From must be before To"
        );
        assert_eq!(
            err("13:00", "2026-10-04 14:00"),
            "From: write the local time as yyyy-MM-dd HH:mm"
        );
        assert_eq!(
            err("1999-12-31 13:00", "2026-10-04 14:00"),
            "From must be after 2000-01-01"
        );
        assert_eq!(
            err("2026-10-04 13:00", "2026-10-04 16:00"),
            "To must not be after now (2026-10-04 15:00)"
        );
    }

    /// UIR-D16 (iii): the hover text explains the line per tier.
    #[test]
    fn the_hint_explains_the_line_per_tier() {
        assert!(line_hint(Tier::Raw).starts_with("Line: the last sample in each column."));
        assert!(line_hint(Tier::Minute).contains("1-minute bucket"));
        assert!(line_hint(Tier::Hour).contains("1-hour bucket"));
    }
}
