//! The History page range (UIR-15, UIR-27): the presets, a span chosen on a chart, the stack of previous ranges for
//! "Back", following live data, and the range bar above the charts: the presets, "Earlier" and "Later" (by half the
//! range, keys `[` and `]`), "Zoom out" (twice the range, key `-`), "Back", "Now" (key End) and "Follow live".
//! "Custom" opens two fields, "From" and "To", in local time as `yyyy-MM-dd HH:mm` with ASCII digits.
//!
//! Follow live (UIR-D20): a range that follows ends at the clock and moves with it. The charts draw the latest
//! answer and, after its end, the live samples of the 15-minute ring (`chart::live_tail`); the page queries again
//! every [`live_interval_us`]. Presets of 24 h or less follow when chosen; any other change of the range (a
//! selection, the wheel, "Back" to a span) stops following, and the "Follow live" box turns it on or off.
//!
//! One time context (item 297 SHARED-TIME, DEC-214): the range (preset or span), "Follow live", the ranges kept for
//! "Back", the custom fields and the selected second are Measurements' and Bottlenecks' both. Bottlenecks draws the
//! same bar ([`shared_bar`], without the overview), so that switching pages keeps them; ui.toml's `[history] range`
//! stores the preset. Both pages ask the classifier's runs for one concrete range, [`HistoryState::timeline_range`],
//! so that they ask the same keys of the window's Timeline cache (`timeline::cache`). A range that does not follow
//! live data has one concrete range for both pages: a span is its own; a preset ends where the page that needed it
//! first after the change took it (`HistoryState::fixed`), and "All" then where it was narrowed to (BC-2969).

use super::HistoryState;
use super::axis::utc_of_local;
use crate::ui::app::App;
use crate::ui::format::FormatProfile;
use crate::ui::tz::{TimeZone, civil, days_from_civil};
use crate::ui::widgets::{self, range_bar};
use eframe::egui;
use perfy_model::time::Timestamp;
use perfy_wire::ui::Tier;

/// One second, µs.
const SECOND_US: i64 = 1_000_000;

/// The concrete range of the shared range (item 297), and the clock reading it was taken at: for a preset that does not
/// follow live data, the range both pages show ([`HistoryState::fixed`]); while following, the range both pages ask
/// the Timeline for, taken again at the live interval ([`HistoryState::timeline_range`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Pinned {
    range: (Timestamp, Timestamp),
    at: Timestamp,
}

/// `t` floored to its second.
fn whole(t: Timestamp) -> Timestamp {
    Timestamp::from_micros(t.micros().div_euclid(SECOND_US).saturating_mul(SECOND_US))
}

/// `t` rounded up to a whole second: `t` itself on a whole second, else the start of the next one. Never panics.
fn whole_up(t: Timestamp) -> Timestamp {
    let us = t.micros();
    let up = us
        .div_euclid(SECOND_US)
        .saturating_add(i64::from(us.rem_euclid(SECOND_US) != 0));
    Timestamp::from_micros(up.saturating_mul(SECOND_US))
}

/// The range `len` µs long that ends at `now` floored to its second.
fn ending(now: Timestamp, len: i64) -> (Timestamp, Timestamp) {
    let to = whole(now);
    (Timestamp::from_micros(to.micros().saturating_sub(len)), to)
}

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
        self.pinned = None;
    }

    /// Whether the page range follows live data.
    pub fn follows(&self) -> bool {
        self.follow
    }

    /// Turns following live data on or off at `now`. Turned on, the range keeps its length and ends at the clock from
    /// the next query; "All" becomes the span it stands for on both pages (the one it was narrowed to, else the year
    /// it looks over), so that it is not fitted again at every query. Turned off, the range stops at the clock on
    /// both pages (E1 of the review of item 297, BC-2969): a span keeps its length and ends at `now`, a preset is taken
    /// at the clock by the page that needs it first, and the charts are asked for it. Before, the charts kept the
    /// range of their last query and Bottlenecks took its own end when it was next shown.
    pub fn set_follow(&mut self, on: bool, now: Timestamp) {
        if on == self.follow {
            return;
        }
        if on {
            if self.view.is_none() && self.range == RangePreset::All {
                self.view = Some(self.fixed(now));
            }
            self.narrow = None;
            self.wheel_until = None;
        } else {
            self.live_due = None;
            if let Some((from, to)) = self.view {
                self.view = Some(ending(now, to.micros_since(from)));
            }
        }
        self.follow = on;
        self.pinned = None;
        self.dirty = true;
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

    /// The range shown at `now` on both pages: a chosen span; a preset that does not follow live data, the range taken
    /// for both pages ([`HistoryState::fixed`]), else, before a page took it, the preset ending `now` as it will be
    /// taken; while following, the range's length ending `now`. It does not depend on the charts' queries (E5 of the
    /// review of item 297): before, a query of the same range (a fitting pass of "All", a change of the charts) made
    /// it the preset ending now until the query was sent, which on Bottlenecks waited for Measurements to be shown.
    pub(crate) fn current(&self, now: Timestamp) -> (Timestamp, Timestamp) {
        let range = match (self.view, self.pinned) {
            (Some(span), _) => span,
            (None, Some(p)) if !self.follow => p.range,
            (None, _) => ending(now, self.range.seconds().saturating_mul(SECOND_US)),
        };
        self.shown(now, range)
    }

    /// The range of a preset that does not follow live data (E1 of the review of item 297, BC-2969): the range taken
    /// for both pages since the range last changed, else the preset ending at `now` in whole seconds, taken now.
    /// Measurements' charts ask it and Bottlenecks shows it, whichever page needs it first, so that both end at one
    /// second however far apart their first frames after the change are. Before, each page ended it at its own first
    /// query.
    pub(super) fn fixed(&mut self, now: Timestamp) -> (Timestamp, Timestamp) {
        if let Some(p) = self.pinned {
            return p.range;
        }
        let range = ending(now, self.range.seconds().saturating_mul(SECOND_US));
        self.pinned = Some(Pinned { range, at: now });
        range
    }

    /// Keeps `range`, the charts' range at `now` of a preset that does not follow live data, as the range both pages
    /// show: the range "All" was narrowed to, or the same range at another width.
    pub(super) fn keep(&mut self, range: (Timestamp, Timestamp), now: Timestamp) {
        self.pinned = Some(Pinned { range, at: now });
    }

    /// The length of the page range, µs: the span's, else the preset's ("All": the year it first looks back over).
    fn length_us(&self) -> i64 {
        self.view.map_or_else(
            || self.range.seconds().saturating_mul(SECOND_US),
            |(from, to)| to.micros_since(from),
        )
    }

    /// The page range as both pages ask the Timeline for it at `now` (item 297), in whole seconds. A range that does
    /// not follow live data is the one both pages show: a span as it is, a preset as taken for both pages
    /// ([`HistoryState::fixed`]: by the charts' query, or here, whichever comes first after the change, "Refresh"
    /// included; "All" then as narrowed), so that Measurements' charts and lanes item and Bottlenecks show and
    /// ask one range; it is asked whole, its start rounded down and its end rounded up to whole seconds (BC-2925:
    /// with its end rounded down, the last part of a span ending inside a second, such as a session zoom with a margin
    /// of 10.5 s, was never asked, and the lanes item said "not recorded" there). While following live data, the
    /// range's length ending at the clock, taken when first asked for and again once [`live_interval_us`] has passed
    /// (as the charts are queried again). Never panics, whatever the clock or the range.
    pub(crate) fn timeline_range(&mut self, now: Timestamp) -> (Timestamp, Timestamp) {
        if !self.follow {
            let (from, to) = match self.view {
                Some(span) => span,
                None => self.fixed(now),
            };
            return (whole(from), whole_up(to));
        }
        let len = self.length_us().max(SECOND_US);
        if let Some(p) = self.pinned
            && now >= p.at
            && now.micros_since(p.at) < live_interval_us(len)
        {
            return p.range;
        }
        let range = ending(now, len);
        self.pinned = Some(Pinned { range, at: now });
        range
    }

    /// How many times "Refresh" or F5 asked either page again (`refresh_range`): what makes a request of an unchanged
    /// range differ from the one answered (BC-221), such as Bottlenecks' score lanes (item 310).
    pub(crate) fn refreshes(&self) -> u64 {
        self.refresh
    }

    /// The selected second, shared by Measurements and Bottlenecks (item 297, SD6, SD10): the second last selected (a
    /// click or a key on Bottlenecks' lanes, "What limited this?", "Show in Measurements"), which Bottlenecks explains.
    /// The pointer on Measurements' charts does not change it (E2 of the item's review, BC-2969): before, it was the
    /// latest second Measurements' cursor was on, so that a pointer passed over a chart changed the second Bottlenecks
    /// explained when it was shown again, with an Explain request nobody asked for.
    pub(crate) fn selected_second(&self) -> Option<Timestamp> {
        self.selected
    }

    /// Selects `at` on both pages (a click or a key on Bottlenecks' lanes, a link; item 297): Measurements places its
    /// cursor there and holds it (N25, LD-11), also under a pointer at rest on a plot until the pointer moves, or a
    /// pointer button is pressed, on a chart (SD10, BC-2968).
    pub(crate) fn select_second(&mut self, at: Timestamp) {
        self.selected = Some(at);
        self.cursor_x = Some(at);
        self.cursor_pinned = true;
        self.cursor_held = Some(at);
        self.cursor_placed = true;
    }

    /// Selects `at` on both pages from a click on Measurements' lanes item (item 298, SD6): the second Bottlenecks
    /// explains and the readout holds for "What limited this?", as [`HistoryState::select_second`] does, without
    /// placing the cursor: the pointer is on the lanes, where the second was clicked, so that the cursor follows it
    /// there and comes back to `at` when it leaves them. Before, the click held the second for the readout only, and
    /// Bottlenecks kept the second selected before (E2 of the review of item 297, BC-2969).
    pub(super) fn select_clicked_second(&mut self, at: Timestamp) {
        self.selected = Some(at);
        self.cursor_held = Some(at);
    }

    /// Holds `at` for Measurements' readout only, from a click on a part of the lanes item it does not show, hatched
    /// or pending, which Bottlenecks' lanes do not hold either (item 298, SD9): "What limited this?" opens Bottlenecks
    /// on it where it can (disabled before the last 31 days of the range), and the second selected on both pages
    /// stays (INT-5 of the review of the integration of items 297 to 302, BC-2969: selected there, it was neither
    /// explained nor marked by Bottlenecks, which explained the old click, unasked, once a range change brought the
    /// second into its answer).
    pub(super) fn hold_second(&mut self, at: Timestamp) {
        self.cursor_held = Some(at);
    }

    /// Drops the selected second on both pages ("Now", item 297; Bottlenecks' cursor went with "Now" before).
    fn clear_second(&mut self) {
        self.selected = None;
        self.cursor_x = None;
        self.cursor_pinned = false;
        self.cursor_held = None;
        self.cursor_placed = false;
    }

    /// Opens "Custom" with the range shown at `now`, or closes it.
    pub(super) fn toggle_custom(&mut self, zone: &TimeZone, now: Timestamp) {
        if self.custom.take().is_some() {
            self.custom_error = None;
            return;
        }
        let (from, to) = self.current(now);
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
        self.current(now).1 < now
    }

    /// Applies a step of the range bar at `now` (UIR-27). "Earlier", "Later" and "Zoom out" make the stepped range a
    /// span that no longer follows live data, kept for "Back"; "Now" makes the range end at the clock and follow, and
    /// drops the selected second (item 297: the second of both pages, as Bottlenecks' "Now" did).
    pub fn step(&mut self, step: Step, now: Timestamp) {
        if step == Step::Now {
            self.clear_second();
            if self.view.is_none() {
                // A preset ends at the clock when it is queried ("All": the span it stands for, following).
                self.set_follow(true, now);
                self.pinned = None;
                self.dirty = true;
                return;
            }
            // The range both pages ask the Timeline for ends at the clock again.
            self.pinned = None;
        }
        let current = self.current(now);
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

/// What the range bar shows of the shared range at `now` (item 297: Measurements and Bottlenecks draw the same), with
/// the overview's toggle where `overview` gives its state.
fn bar_state<'a>(
    h: &HistoryState,
    now: Timestamp,
    labels: &'a [&'a str],
    overview: Option<bool>,
) -> range_bar::Bar<'a> {
    range_bar::Bar {
        presets: labels,
        current: RangePreset::ALL
            .iter()
            .position(|p| h.page_range() == PageRange::Preset(*p)),
        custom_open: h.custom.is_some(),
        known: true,
        can_later: h.can_step_later(now),
        can_back: !h.back.is_empty(),
        follow: h.follow,
        custom_hint: CUSTOM_HINT,
        overview,
    }
}

/// Applies what was asked on a range bar to the shared range at `now` (egui time `time`); `refresh` when F5 asked it
/// already.
fn apply(
    app: &mut App,
    actions: Vec<range_bar::Action>,
    (now, time): (Timestamp, f64),
    mut refresh: bool,
) {
    let zone = app.profile.zone.clone();
    for action in actions {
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
            range_bar::Action::Back => h.apply_view(ViewChange::Back, time),
            range_bar::Action::Follow(on) => h.set_follow(on, now),
            range_bar::Action::Refresh => refresh = true,
        }
    }
    if refresh {
        refresh_range(app);
    }
}

/// "Refresh" or F5 on either page (item 297): the charts are queried again (BC-221), the Timeline range is taken
/// again at the next frame (a preset that does not follow ends at the clock again), the window's Timeline answers
/// are asked again as the pages need them, and so is the overview of the whole history (item 310).
fn refresh_range(app: &mut App) {
    let h = &mut app.history;
    h.narrow = None;
    h.refresh += 1;
    h.dirty = true;
    h.pinned = None;
    h.nav.refresh();
    app.timelines.refresh();
}

/// The range control (`widgets::range_bar`, shared with Bottlenecks, LUI-40, item 297): the presets, "Custom", "Whole
/// history", the steps, "Back", "Follow live" and "Refresh", the keys of the steps (read only while the page has a
/// chart, `charted`), and under the row, while "Whole history overview" is open, the overview of the whole stored history
/// (`navigator`, item 295), whose drag or click chooses the range. The overview is closed by default and its state is
/// kept in `[sections]`.
pub(super) fn bar(ui: &mut egui::Ui, app: &mut App, charted: bool) {
    if let Some(open) = app.section_initial(OVERVIEW_SECTION) {
        app.history.nav.set_open(open);
    }
    let now = app.range_end();
    let labels = RangePreset::ALL.map(RangePreset::label);
    let shown = bar_state(&app.history, now, &labels, Some(app.history.nav.is_open()));
    // F5 is the page's "Refresh" (UIR-09); History did not read it before (BC-220).
    let refresh = app.take_page_refresh();
    let actions = range_bar::show(ui, &shown, charted);
    apply(app, actions, (now, ui.input(|i| i.time)), refresh);
    app.section_record(OVERVIEW_SECTION, app.history.nav.is_open());
    if app.history.nav.is_open()
        && let Some(change) = super::navigator::show(ui, app)
    {
        app.history.apply_view(change, ui.input(|i| i.time));
        ui.ctx().request_repaint();
    }
}

/// Bottlenecks' range control (item 297, DEC-214): the bar of the range it shares with Measurements, without the
/// overview of the whole history (item 295), its keys read, F5 as its "Refresh", and the row of "Custom" while it is
/// open, a refused range named `custom_name`.
pub(crate) fn shared_bar(ui: &mut egui::Ui, app: &mut App, custom_name: &str) {
    let now = app.range_end();
    let labels = RangePreset::ALL.map(RangePreset::label);
    let shown = bar_state(&app.history, now, &labels, None);
    let refresh = app.take_page_refresh();
    let actions = range_bar::show(ui, &shown, true);
    apply(app, actions, (now, ui.input(|i| i.time)), refresh);
    custom_fields(ui, app, custom_name);
}

/// The hover text of "Custom".
pub const CUSTOM_HINT: &str = "Choose the start and end (yyyy-MM-dd HH:mm, local time)";

/// The row of "Custom", while it is open: the "From" and "To" fields, "Show" (or Enter in a field), and why the range
/// was refused, as the named value "Measurements custom range".
pub(super) fn custom_row(ui: &mut egui::Ui, app: &mut App) {
    custom_fields(ui, app, "Measurements custom range");
}

/// The row of "Custom" with a refused range named `name`.
fn custom_fields(ui: &mut egui::Ui, app: &mut App, name: &str) {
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
        widgets::named_value(ui, name, e, false);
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
        state.set_follow(true, at(5_000));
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

    /// Item 297: the range both pages ask the Timeline for is taken once after a change of the range and kept: a span
    /// as it is (its ends rounded out to whole seconds), a preset that does not follow at the end it was given; while
    /// following, it is taken again at the clock once the live interval (a sixtieth of the range) has passed;
    /// "Refresh" takes it again.
    #[test]
    fn the_timeline_range_is_kept_until_the_range_changes_or_the_live_interval_passes() {
        let mut s = HistoryState::default();
        let first = s.timeline_range(t(10_000));
        assert_eq!(first, (t(10_000 - 900), t(10_000)), "15 min, following");
        assert_eq!(s.timeline_range(t(10_014)), first, "within 15 s");
        assert_eq!(s.timeline_range(t(10_015)), (t(10_015 - 900), t(10_015)));
        s.set_range(PageRange::Preset(RangePreset::Day7), true);
        let week = s.timeline_range(t(20_000));
        assert_eq!(week, (t(20_000 - 7 * 86_400), t(20_000)));
        assert_eq!(s.timeline_range(t(90_000)), week, "7 days does not follow");
        s.pinned = None;
        assert_eq!(s.timeline_range(t(90_000)).1, t(90_000), "taken again");
        let half = Timestamp::from_micros(t(100).micros() + 500_000);
        s.apply_view(
            ViewChange::Select {
                from: half,
                to: t(700),
            },
            0.0,
        );
        assert_eq!(s.timeline_range(t(90_000)), (t(100), t(700)));
        s.set_follow(true, t(90_000));
        let (from, to) = s.timeline_range(t(90_000));
        assert_eq!(
            to,
            t(90_000),
            "following: the span's length ends at the clock"
        );
        assert_eq!(to.micros_since(from), t(700).micros_since(half));
        // A clock gone back, or at the ends of time: taken again, without a panic.
        assert_eq!(s.timeline_range(t(80_000)).1, t(80_000));
        for at in [i64::MIN, i64::MAX, 0] {
            let _ = s.timeline_range(Timestamp::from_micros(at));
        }
    }

    /// Item 297: "Now" returns the shared range to the clock, following it, takes the range both pages ask the
    /// Timeline for again, and drops the selected second of both pages.
    #[test]
    fn now_takes_the_timeline_range_again_and_drops_the_selected_second() {
        let mut s = HistoryState::with_range(RangePreset::Day7);
        assert_eq!(s.timeline_range(t(10_000)).1, t(10_000));
        s.select_second(t(9_000));
        assert_eq!(s.selected_second(), Some(t(9_000)));
        s.step(Step::Now, t(20_000));
        assert!(s.follows());
        assert_eq!(s.selected_second(), None);
        assert_eq!(s.readout_second((t(0), t(20_000))), None);
        assert_eq!(
            s.timeline_range(t(20_000)),
            (t(20_000 - 7 * 86_400), t(20_000))
        );
    }

    /// E1 of the review of item 297 (BC-2969): a preset that does not follow live data is taken once for both pages,
    /// by the first that needs it after the change, and "All" is then the range it was narrowed to; turning "Follow
    /// live" off stops the range at the clock; turned on, "All" follows the range both pages show, not a query of an
    /// earlier range.
    #[test]
    fn a_range_that_does_not_follow_is_taken_once_for_both_pages() {
        let mut s = HistoryState::with_range(RangePreset::Day7);
        // Bottlenecks first: the charts' query an hour later asks the same range.
        let week = s.timeline_range(t(10_000));
        assert_eq!(week, (t(10_000 - 7 * 86_400), t(10_000)));
        assert_eq!(s.fixed(t(13_600)), week);
        assert_eq!(s.current(t(13_600)), week);
        // "All", narrowed by the charts to the data: the range both pages show, in whole seconds for the Timeline.
        s.set_range(PageRange::Preset(RangePreset::All), true);
        assert_eq!(s.fixed(t(20_000)), (t(20_000 - 366 * 86_400), t(20_000)));
        let data = (
            t(15_000),
            Timestamp::from_micros(t(19_000).micros() + 250_000),
        );
        s.keep(data, t(20_000));
        assert_eq!(s.current(t(30_000)), data);
        // Asked to the end of its last second (BC-2925).
        assert_eq!(s.timeline_range(t(30_000)), (t(15_000), t(19_001)));
        // Turned on, "All" follows the length it was narrowed to, whatever round the charts last sent.
        s.round = Some(super::super::query::Round {
            from: t(0),
            to: t(900),
            px: 64,
            fitting: false,
            refresh: 0,
        });
        s.set_follow(true, t(30_000));
        assert_eq!(s.span(), Some(data));
        // Turned off, the range stops at the clock: a span keeps its length.
        s.set_follow(false, Timestamp::from_micros(t(40_000).micros() + 700_000));
        let len = data.1.micros_since(data.0);
        assert_eq!(
            s.span(),
            Some((Timestamp::from_micros(t(40_000).micros() - len), t(40_000)))
        );
        // A preset after "Follow live" is turned off: taken at the clock by the first page that needs it, then kept.
        s.set_range(PageRange::Preset(RangePreset::Hour1), true);
        assert!(s.follows());
        s.set_follow(false, t(50_000));
        assert_eq!(s.timeline_range(t(50_000)), (t(50_000 - 3600), t(50_000)));
        assert_eq!(s.current(t(60_000)), (t(50_000 - 3600), t(50_000)));
        assert_eq!(s.fixed(t(60_000)), (t(50_000 - 3600), t(50_000)));
    }

    /// INT-3 of the review of the integration of items 297 to 302 (BC-2925): a range that does not follow live data is
    /// asked whole, its start rounded down and its end rounded up to whole seconds: a span ending at .7 s is asked to
    /// the next second, one ending on a whole second to that second, and absurd times never panic. Before, its end
    /// was rounded down, so that its last part was never asked.
    #[test]
    fn a_range_that_does_not_follow_is_asked_to_the_end_of_its_last_second() {
        let us = |s: i64, frac: i64| Timestamp::from_micros(t(s).micros() + frac);
        let mut s = HistoryState::default();
        s.apply_view(
            ViewChange::Select {
                from: us(100, 300_000),
                to: us(700, 700_000),
            },
            0.0,
        );
        assert!(!s.follows());
        assert_eq!(s.timeline_range(t(90_000)), (t(100), t(701)));
        s.apply_view(
            ViewChange::Select {
                from: t(100),
                to: t(700),
            },
            0.0,
        );
        assert_eq!(s.timeline_range(t(90_000)), (t(100), t(700)));
        // Before 1970 the second below and the second above still hold the span.
        s.apply_view(
            ViewChange::Select {
                from: Timestamp::from_micros(-2_500_000),
                to: Timestamp::from_micros(-1_200_000),
            },
            0.0,
        );
        assert_eq!(
            s.timeline_range(t(90_000)),
            (
                Timestamp::from_micros(-3_000_000),
                Timestamp::from_micros(-1_000_000)
            )
        );
        for (a, b) in [(i64::MIN, i64::MAX), (i64::MAX - 1, i64::MAX), (-1, 1)] {
            s.apply_view(
                ViewChange::Select {
                    from: Timestamp::from_micros(a),
                    to: Timestamp::from_micros(b),
                },
                0.0,
            );
            let (from, to) = s.timeline_range(t(90_000));
            assert!(from <= Timestamp::from_micros(a) && from <= to, "{a} {b}");
        }
    }

    /// Item 297: Bottlenecks steps the shared range before Measurements has queried it; a round sent for an earlier
    /// range is not the range shown.
    #[test]
    fn a_step_before_any_query_moves_the_preset_ending_now() {
        let mut s = HistoryState::with_range(RangePreset::Hour1);
        s.step(Step::Earlier, t(10_000));
        assert_eq!(
            s.page_range(),
            PageRange::Span {
                from: t(10_000 - 5_400),
                to: t(10_000 - 1_800)
            }
        );
        s.round = Some(super::super::query::Round {
            from: t(0),
            to: t(900),
            px: 64,
            fitting: false,
            refresh: 0,
        });
        s.set_range(PageRange::Preset(RangePreset::Day7), true);
        s.dirty = true;
        assert_eq!(
            s.current(t(10_000_000)),
            (t(10_000_000 - 7 * 86_400), t(10_000_000))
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
