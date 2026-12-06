//! The display rate, the power source and the per-game figures of the GAME items (item 408): RD-08 (BC-3146: the
//! refresh rate Windows ran the display at, not the monitor's preferred EDID mode), G-08 (BC-3157: the power source of
//! a laptop's gaming seconds) and BC-3155 (a figure for each game from that game's own sessions). A child of
//! `workload_rules`, as `workload_cpu` is.
//!
//! The readings come from the collector's scan of the GAME seconds (`perfy-collector` `workload_cmd::game_seconds`),
//! passed in [`WorkloadTelemetry::game_seconds`]; none of them is stored by the classifier or in a summary, so the scan
//! reads the raw series of the window (30 days, the raw retention): `session.display.refresh` (item 406), `power.ac`
//! (LAP-04, written only while a system battery is present) and the label series. Item 466: also
//! `session.display.index`, which display of the inventory showed the game, so that the GAME items read that display's
//! facts (`display.<n>.*`, [`GameRate::display`]) rather than the primary display's. Item 483 (R466-F1): the index is a
//! position in the display list of the session's time, so the collector gives each session the monitor at that
//! position then ([`ShownOn`], from the inventory snapshot in effect at each second), and the GAME items find that
//! monitor among today's displays: after a dock, a change of primary display or a display added ahead of it, the same
//! index names another monitor.

use super::*;

/// What the collector read of the GAME seconds of the window, besides the stored labels and summaries (item 408).
/// Default: not read (an older collector, a read error, no GAME second in the raw data of the window).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct GameSeconds {
    /// Per GAME session that had GAME seconds in the raw data, by its start: the running refresh rate and the power
    /// source of its seconds.
    pub sessions: Vec<SessionReadings>,
    /// G-08 (BC-3157): the CAPPED GAME seconds by power source; `None` when none of them had a power reading (a desktop,
    /// whose `power.ac` is never written, or seconds stored before LAP-04).
    pub capped_power: Option<PowerSplit>,
    /// G-08: the GAME seconds tagged `ecore_misplaced` by power source (`None` as above).
    pub ecore_power: Option<PowerSplit>,
    /// G-08: the GAME seconds with the GPU `power` tag (board power at its limit, #79) by power source (`None` as
    /// above).
    pub gpu_limit_power: Option<PowerSplit>,
    /// BC-3155: per game, the median headroom H (`label.headroom`) of its CAPPED seconds; empty when not read.
    pub game_headroom: Vec<GameHeadroom>,
}

/// What one GAME session's seconds read (item 408).
#[derive(Debug, Clone, PartialEq)]
pub struct SessionReadings {
    /// The session's start ([`SessionSummary::start`]).
    pub start: Timestamp,
    /// RD-08: the median refresh rate Windows ran the display of the foreground window at over the session's GAME
    /// seconds with a reading (`session.display.refresh`), Hz; `None` without a reading (seconds stored before item
    /// 406, no agent, failed reads).
    pub refresh_hz: Option<f64>,
    /// G-08: the session's GAME seconds by power source; `None` without a power reading.
    pub power: Option<PowerSplit>,
    /// Items 466 and 483: the monitor that showed the game in most of the session's GAME seconds with a reading of the
    /// display (`session.display.index`); `None` without a reading (seconds stored before item 466, no agent, failed
    /// reads).
    pub display: Option<ShownOn>,
}

/// Item 483 (R466-F1): the monitor a GAME session showed its game on, from the display index of its seconds
/// (`session.display.index`, a position in the display list of that second) and the inventory snapshot in effect then.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub enum ShownOn {
    /// The monitor's identity, the `display.<n>.monitor` fact of that snapshot at the second's index: the EDID's
    /// manufacturer and product code (`ABC 1234`). Two monitors of one model share it, and their EDID facts.
    Monitor(String),
    /// The snapshot in effect names no monitor at that index: a display without an EDID that parses, an index beyond
    /// its `display.count` (a display connected after the snapshot was taken), no snapshot or one that cannot be read.
    /// No display's EDID facts are read for it.
    Unidentified,
}

/// Seconds on mains power and on battery (`power.ac` 1 and 0).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PowerSplit {
    pub mains: u64,
    pub battery: u64,
}

impl PowerSplit {
    pub fn total(self) -> u64 {
        self.mains.saturating_add(self.battery)
    }

    /// The share of the seconds on battery; `None` without seconds.
    pub fn battery_share(self) -> Option<f64> {
        let t = self.total();
        (t > 0).then(|| self.battery as f64 / t as f64)
    }
}

/// BC-3155: the median headroom of one game's CAPPED seconds.
#[derive(Debug, Clone, PartialEq)]
pub struct GameHeadroom {
    /// The game ([`SessionSummary::game_image`] of the session holding the seconds); `None` for the seconds of a
    /// session without one, and of no stored session (shorter than a session).
    pub game: Option<String>,
    pub median: f64,
    pub seconds: u64,
}

/// RD-08: two readings of the running rate within this share are the same mode (59.94 and 60 Hz, 143.98 and 144 Hz);
/// the modes a monitor offers lie further apart (60, 75, 100, 120, 144, 165 Hz) [P].
pub const SAME_RATE: f64 = 0.01;

/// Where a display rate comes from (RD-08, BC-3146).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum RateSource {
    /// The rate Windows ran the display at (`session.display.refresh`, item 406).
    Running,
    /// The monitor's preferred EDID timing (`display.<n>.mode` of the display that showed the game, item 466): only
    /// where the running rate was not read. It is not the rate Windows runs, and no text says it is.
    Preferred,
    /// The highest rate the monitor advertises (`display.<n>.refresh_rates`, the top of `display.<n>.vrr`): an upper
    /// bound of any rate Windows can run it at.
    Highest,
}

/// The display rate a GAME item compares frame rates with.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct Rate {
    pub hz: f64,
    pub source: RateSource,
}

impl Rate {
    pub fn running(self) -> bool {
        self.source == RateSource::Running
    }

    /// The refresh a frame rate is held at or below: "the display's refresh" (the next sentence gives the running
    /// rate), "the refresh of the display's preferred mode", "the display's highest refresh".
    pub fn refresh_word(self) -> &'static str {
        match self.source {
            RateSource::Running => "the display's refresh",
            RateSource::Preferred => "the refresh of the display's preferred mode",
            RateSource::Highest => "the display's highest refresh",
        }
    }

    /// Where a frame rate was measured: "with Windows running the display at 144 Hz", "on a display whose preferred
    /// mode is 60 Hz", "on a display of up to 144 Hz".
    pub fn on(self) -> String {
        let hz = self.hz;
        match self.source {
            RateSource::Running => format!("with Windows running the display at {hz:.0} Hz"),
            RateSource::Preferred => format!("on a display whose preferred mode is {hz:.0} Hz"),
            RateSource::Highest => format!("on a display of up to {hz:.0} Hz"),
        }
    }

    /// The display as the subject of "shows at most N frames per second": "the display, at the 144 Hz Windows ran it
    /// at,", "the display, at most 144 Hz,", "the display, in its preferred mode of 60 Hz,".
    pub fn display_shows(self) -> String {
        let hz = self.hz;
        match self.source {
            RateSource::Running => format!("the display, at the {hz:.0} Hz Windows ran it at,"),
            RateSource::Preferred => format!("the display, in its preferred mode of {hz:.0} Hz,"),
            RateSource::Highest => format!("the display, at its highest {hz:.0} Hz,"),
        }
    }

    /// Its evidence line (key, text).
    pub fn evidence(self, sessions: usize) -> Option<Evidence> {
        self.running().then(|| {
            ev(
                "session.display.refresh",
                format!(
                    "Windows ran the display at {:.0} Hz in {}",
                    self.hz,
                    words::count(sessions, "gaming session", "gaming sessions")
                ),
            )
        })
    }
}

/// The rate the GAME items compare frame rates with, and the sessions those frame rates come from (RD-08, G-08).
pub(super) struct GameRate<'a> {
    /// The rate Windows ran the display at in the latest GAME session with a reading; without any, the monitor's
    /// preferred mode; `None` without either.
    pub rate: Option<Rate>,
    /// With a running rate, the GAME sessions Windows ran at that rate (within [`SAME_RATE`]); without one, every
    /// GAME session. On a laptop with power readings, only the sessions mostly on mains power: a cap or a lower power
    /// on battery is the battery's (G-08).
    pub sessions: Vec<&'a SessionSummary>,
    /// GAME sessions left out of `sessions`: run at another rate, without a reading while others have one, or mostly
    /// on battery.
    pub left_out: usize,
    /// Item 466: the inventory display (`display.<n>.*` of the current snapshot) whose facts the GAME items read: the
    /// display of the monitor that showed the game in the session the running rate comes from ([`game_display`]).
    /// Item 483: `None` when that monitor is not listed now or was not identified: the items then read no EDID fact
    /// (preferred mode, advertised rates, VRR range) rather than another display's.
    pub display: Option<usize>,
}

/// The most displays the inventory lists (`display.0` to `display.15`, as the agent's report lists at most 16).
const MAX_LISTED_DISPLAYS: u64 = 16;

/// Item 483: the index in the current inventory of the listed display (below `display.count`) whose monitor is
/// `monitor` (`display.<n>.monitor`); the first one for two monitors of one model, which share their EDID facts.
/// `None` when no listed display has that monitor (it was disconnected, or the inventory lists no display).
fn listed_monitor(ctx: &Ctx<'_>, monitor: &str) -> Option<usize> {
    let count = ctx
        .inv()
        .get("display.count")
        .and_then(value::count)?
        .min(MAX_LISTED_DISPLAYS);
    (0..count)
        .find(|n| ctx.inv().get(&format!("display.{n}.monitor")) == Some(monitor))
        .and_then(|n| usize::try_from(n).ok())
}

/// Items 466 and 483: the inventory display the GAME items read: the display of the monitor that showed the game in
/// `latest`, the session the running rate comes from, else in the latest of `candidates` with a reading of the display,
/// found by its identity among the displays the inventory lists now ([`listed_monitor`]), wherever the list puts it
/// today. `Some(0)`, the primary display, as before item 466, when no such session read the display (sessions stored
/// before the item, no agent). `None` when that monitor is not listed now or was not identified ([`ShownOn`]): the
/// display a game ran on is never given another display's facts (BC-2640).
fn game_display(
    ctx: &Ctx<'_>,
    candidates: &[&SessionSummary],
    latest: Option<&SessionReadings>,
) -> Option<usize> {
    let shown = match latest {
        Some(r) => r.display.as_ref(),
        None => candidates
            .iter()
            .filter_map(|s| Some((s.start, readings_of(ctx, s)?.display.as_ref()?)))
            .max_by_key(|(start, _)| *start)
            .map(|(_, d)| d),
    };
    match shown {
        None => Some(0),
        Some(ShownOn::Monitor(monitor)) => listed_monitor(ctx, monitor),
        Some(ShownOn::Unidentified) => None,
    }
}

/// The [`SessionReadings`] of a session.
fn readings_of<'a>(ctx: &Ctx<'a>, s: &SessionSummary) -> Option<&'a SessionReadings> {
    ctx.inputs
        .telemetry
        .game_seconds
        .sessions
        .iter()
        .find(|r| r.start == s.start)
}

/// A running rate inside the plausible range of the series (external input: the store keeps what the collector wrote,
/// the advice checks it again).
fn plausible_rate(hz: Option<f64>) -> Option<f64> {
    hz.filter(|h| perfy_model::metrics::REFRESH_RANGE.contains(*h))
}

/// RD-08 and G-08: see [`GameRate`]. A laptop's session counts as mostly on battery when its seconds with a power
/// reading were more on battery than on mains; a session without a power reading is kept.
pub(super) fn game_rate<'a>(ctx: &Ctx<'a>) -> GameRate<'a> {
    let all: Vec<&'a SessionSummary> = ctx
        .inputs
        .telemetry
        .sessions
        .iter()
        .filter(|s| s.workload == Workload::Game)
        .collect();
    let laptop = super::super::rules::is_laptop(ctx.inv());
    let on_mains = |s: &SessionSummary| {
        !laptop
            || readings_of(ctx, s)
                .and_then(|r| r.power)
                .is_none_or(|p| p.mains >= p.battery)
    };
    let candidates: Vec<&'a SessionSummary> = all.iter().copied().filter(|s| on_mains(s)).collect();
    let latest_readings = candidates
        .iter()
        .filter_map(|s| {
            let r = readings_of(ctx, s)?;
            plausible_rate(r.refresh_hz).map(|_| (s.start, r))
        })
        .max_by_key(|(start, _)| *start)
        .map(|(_, r)| r);
    let latest = latest_readings.and_then(|r| plausible_rate(r.refresh_hz));
    let display = game_display(ctx, &candidates, latest_readings);
    let (rate, sessions) = match latest {
        Some(hz) => (
            Some(Rate {
                hz,
                source: RateSource::Running,
            }),
            candidates
                .iter()
                .copied()
                .filter(|s| {
                    readings_of(ctx, s)
                        .and_then(|r| plausible_rate(r.refresh_hz))
                        .is_some_and(|r| (r - hz).abs() <= SAME_RATE * hz)
                })
                .collect::<Vec<_>>(),
        ),
        None => (
            super::display(ctx.inv(), display).0.map(|hz| Rate {
                hz,
                source: RateSource::Preferred,
            }),
            candidates,
        ),
    };
    GameRate {
        rate,
        left_out: all.len().saturating_sub(sessions.len()),
        sessions,
        display,
    }
}

/// The rate GAME.gpu and GAME.gpupower bound a frame rate with (RD-08, BC-3146): the running rate; without it the
/// highest rate the monitor advertises, which bounds any rate Windows can run it at (the preferred mode can be lower:
/// a bound from it would not be one); without that the preferred mode.
pub(super) fn bound_rate(ctx: &Ctx<'_>, gr: &GameRate<'_>) -> Option<Rate> {
    match gr.rate {
        Some(r) if r.running() => Some(r),
        preferred => display_max_hz(ctx.inv(), gr.display)
            .map(|hz| Rate {
                hz,
                source: RateSource::Highest,
            })
            .or(preferred),
    }
}

/// The sentence of GAME.display's summary that states the rate Windows ran the display at and the highest rate the
/// monitor advertises (RD-08); with the preferred mode, that Perfy did not read the running rate.
pub(super) fn rates_sentence(rate: Option<Rate>, highest: Option<f64>) -> String {
    let Some(r) = rate else {
        return String::new();
    };
    let hz = r.hz;
    match (r.source, highest) {
        (RateSource::Running, Some(m)) if m >= REFRESH_ABOVE_MODE * hz => {
            format!(
                " Windows ran the display at {hz:.0} Hz, and the monitor advertises up to {m:.0} Hz."
            )
        }
        (RateSource::Running, Some(m)) if m * REFRESH_ABOVE_MODE >= hz => {
            format!(
                " Windows ran the display at {hz:.0} Hz, the highest rate the monitor advertises."
            )
        }
        (RateSource::Running, _) => format!(" Windows ran the display at {hz:.0} Hz."),
        (_, Some(m)) if m >= REFRESH_ABOVE_MODE * hz => format!(
            " The monitor's preferred mode is {hz:.0} Hz and it advertises up to {m:.0} Hz; Perfy did not read the \
             rate Windows ran it at."
        ),
        _ => format!(
            " The monitor's preferred mode is {hz:.0} Hz; Perfy did not read the rate Windows ran it at."
        ),
    }
}

/// BC-3155: the figures of one game over its sessions.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct GameFigures {
    /// [`game_name`]; `None` for the sessions without one (one group).
    pub game: Option<String>,
    /// The median of its sessions' median frame rates (`fps_p50`), the upper median as [`median_fps`] takes it.
    pub fps: Option<f64>,
    /// The share of its sessions' seconds in which the GPU was the dominant limiter.
    pub gpu_share: f64,
}

/// BC-3155: per game of `sessions` that `keep` selects, its [`GameFigures`], by name (the group without a name last).
pub(super) fn per_game(
    sessions: &[&SessionSummary],
    keep: impl Fn(&SessionSummary) -> bool,
) -> Vec<GameFigures> {
    let mut groups: Vec<(Option<String>, Vec<&SessionSummary>)> = Vec::new();
    for s in sessions.iter().copied().filter(|s| keep(s)) {
        let g = game_name(s);
        match groups.iter_mut().find(|(n, _)| *n == g) {
            Some((_, v)) => v.push(s),
            None => groups.push((g, vec![s])),
        }
    }
    groups.sort_by(|a, b| match (&a.0, &b.0) {
        (Some(x), Some(y)) => x.cmp(y),
        (Some(_), None) => std::cmp::Ordering::Less,
        (None, Some(_)) => std::cmp::Ordering::Greater,
        (None, None) => std::cmp::Ordering::Equal,
    });
    groups
        .into_iter()
        .map(|(game, v)| {
            let (gpu, seconds) = v.iter().fold((0u64, 0u64), |(g, n), s| {
                let gpu: u64 = s
                    .limiters
                    .iter()
                    .filter(|(r, _)| r.kind == ResourceKind::Gpu)
                    .map(|(_, n)| u64::from(*n))
                    .sum();
                (
                    g.saturating_add(gpu),
                    n.saturating_add(u64::from(s.seconds)),
                )
            });
            GameFigures {
                game,
                fps: median_fps(&v).map(|(f, _)| f),
                gpu_share: if seconds == 0 {
                    0.0
                } else {
                    (gpu as f64 / seconds as f64).clamp(0.0, 1.0)
                },
            }
        })
        .collect()
}

/// Whether a session had seconds in which the GPU limited the game.
pub(super) fn gpu_bound(s: &SessionSummary) -> bool {
    s.limiters
        .iter()
        .any(|(r, n)| r.kind == ResourceKind::Gpu && *n > 0)
}

/// Whether a session had seconds in which one CPU thread limited the game.
pub(super) fn main_thread_bound(s: &SessionSummary) -> bool {
    s.limiters
        .iter()
        .any(|(r, n)| r.kind == ResourceKind::Cpu1T && *n > 0)
}

/// BC-3155: whether every game of `figures` with a frame rate runs at `share` of `hz` or more (and at least one has a
/// frame rate): a claim of "close to the refresh" then holds for each game, not only for the median of all of them.
pub(super) fn every_game_at(figures: &[GameFigures], share: f64, hz: f64) -> Option<f64> {
    let rates: Vec<f64> = figures
        .iter()
        .filter_map(|g| g.fps)
        .filter(|f| f.is_finite() && *f > 0.0)
        .collect();
    let lowest = rates.iter().copied().reduce(f64::min)?;
    (lowest >= share * hz).then_some(lowest)
}

/// BC-3155: the headroom that decides GAME.display's SPIN-CAP state (the PC close to its own limit): the highest of the
/// games' own medians of their capped time, so that "less than 10 % more frames" holds for each game, with whether it
/// is per game; the median `window` over every game's capped time only when the sessions name at most one game.
/// `None`: the per-game medians were not read and the sessions name several games, so the state is not claimed.
pub(super) fn deciding_headroom(ctx: &Ctx<'_>, window: f64) -> Option<(f64, bool)> {
    let per: Vec<f64> = ctx
        .inputs
        .telemetry
        .game_seconds
        .game_headroom
        .iter()
        .map(|g| g.median)
        .filter(|h| h.is_finite())
        .map(|h| h.clamp(0.0, 1.0))
        .collect();
    if let Some(h) = per.iter().copied().reduce(f64::max) {
        return Some((h, per.len() > 1));
    }
    let names: BTreeSet<Option<String>> = ctx
        .sessions(Workload::Game)
        .iter()
        .map(|s| game_name(s))
        .collect();
    (names.len() <= 1).then_some((window, false))
}

/// G-08 (BC-3157): on a laptop, the power source of the seconds a step is about: `Some(split)` when they had power
/// readings. `None` on a desktop or without readings.
pub(super) fn laptop_power(ctx: &Ctx<'_>, split: Option<PowerSplit>) -> Option<PowerSplit> {
    super::super::rules::is_laptop(ctx.inv())
        .then_some(split)
        .flatten()
        .filter(|p| p.total() > 0)
}

/// The evidence line of a power split.
pub(super) fn power_evidence(what: &str, p: PowerSplit) -> Evidence {
    ev(
        "power.ac",
        format!(
            "{what}: {} on mains power, {} on battery",
            words::duration(p.mains),
            words::duration(p.battery)
        ),
    )
}

/// G-08 (BC-3157): why a laptop's battery limits are left alone. Sources (read 2026-11-22): ASUS ROG, "How to improve
/// your gaming laptop's performance on battery power" (2023-02-17): "NVIDIA BatteryBoost will be enabled by default
/// when unplug from the wall", and in ASUS's test it capped the frame rate at 30 fps to make the battery last;
/// Microsoft Learn, "Customize the Windows performance power slider": Windows keeps a power mode for mains power and
/// one for battery (`DefaultOverlayAcPowerScheme`, `DefaultOverlayDcPowerScheme`).
pub(super) const BATTERY_BY_DESIGN: &str = "on battery, laptops lower their power and can cap the frame rate by design, to make the battery last";

#[cfg(test)]
#[path = "workload_refresh_tests.rs"]
mod tests;
