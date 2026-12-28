//! Sessions & events (docs/design/ui.md §3.4), over the wire v4 `Sessions` request and, for the episodes of one
//! session, a v3 `Timeline` per minute over its span.
//!
//! - Range: "24 h", "7 days" or "30 days" ending now, or the telemetry window an Advice item was built from ("Show
//!   sessions" on an item, ui.md §3.7); a workload filter as the Bottlenecks'; "Refresh" (F5).
//! - Sessions, newest first, each a collapsible row "Gaming · 18:02–19:40 · 1 h 38 min · Limited by: GPU 62 %".
//!   Opened, a session shows its summary (time, states, limiters, peak scores, top processes, frame rates for
//!   games), the events of its span and its limiter episodes, asked when it is opened (one session open at a time,
//!   so one request in flight). Over the reply's cap the shorter sessions are left out, and a line says how many.
//! - Events of the range, newest first: changes, annotations, runs and marks, sleep and wake, clock steps, a full
//!   disk and data set aside; over the cap a line says how many less important ones are left out.
//!
//! A service older than protocol 4 cannot answer: the page says so with the "older service" sentence and sends
//! nothing. Every string of the collector is escaped before it is shown, and every number is drawn whatever its
//! value (AGENTS.md section 15).

use crate::ui::app::App;
use crate::ui::device_names::DeviceNames;
use crate::ui::format::{FormatProfile, with_unit};
use crate::ui::glossary;
use crate::ui::model::Connection;
use crate::ui::pages::advice;
use crate::ui::pages::timeline::{
    self, SESSION_TOP, WORKLOAD_FILTER, episode_text, resource_text, workload_text,
};
use crate::ui::power::{self, Grid};
use crate::ui::source::{Command, ErrorKind, SourceError, older_service};
use crate::ui::widgets;
use eframe::egui::{self, RichText};
use perfy_model::sanitize;
use perfy_model::time::Timestamp;
use perfy_wire::advice::{EventLine, Share};
use perfy_wire::sessions::{SessionSummary, SessionsReply, SessionsRequest};
use perfy_wire::timeline::{LabelState, TimelinePer, TimelineReply, TimelineRequest};

const SECOND_US: i64 = 1_000_000;
/// The longest range the page asks (the collector answers 31 days at most).
pub const MAX_RANGE_S: i64 = 31 * 86_400;
/// What the "older service" sentence names.
pub const WHAT: &str = "The Sessions & events page";
/// The protocol that brought the `Sessions` request.
pub const SINCE: u32 = 4;
/// Longest shown string of the collector, bytes.
const MAX_SHOWN: usize = 600;
/// Most share entries written per line.
const MAX_SHARES: usize = 3;
const FIELD_SEP: &str = " \u{b7} ";

fn safe(text: &str) -> String {
    sanitize::text(text, MAX_SHOWN)
}

/// The pressure score of a resource's peak in words (H2-10): "at its limit" from 0.9, "high" from 0.6; nothing
/// below that, nor for a score that is not a number.
pub fn peak_word(score: f32) -> Option<&'static str> {
    if !score.is_finite() {
        None
    } else if score >= 0.9 {
        Some("at its limit")
    } else if score >= 0.6 {
        Some("high")
    } else {
        None
    }
}

/// A whole percentage of a share (0-1) in the profile's number style; a share that is not finite reads as 0 %.
fn percent(p: &FormatProfile, share: f64) -> String {
    let v = if share.is_finite() {
        (share * 100.0).clamp(-1e9, 1e9)
    } else {
        0.0
    };
    with_unit(&p.number(v, 0), "%")
}

/// The range presets.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Span {
    Day1,
    Day7,
    Day30,
}

impl Span {
    pub const ALL: [Span; 3] = [Span::Day1, Span::Day7, Span::Day30];

    pub fn label(self) -> &'static str {
        match self {
            Span::Day1 => "24 h",
            Span::Day7 => "7 days",
            Span::Day30 => "30 days",
        }
    }

    pub fn seconds(self) -> i64 {
        match self {
            Span::Day1 => 86_400,
            Span::Day7 => 7 * 86_400,
            Span::Day30 => 30 * 86_400,
        }
    }
}

/// The settings of the latest request: the page asks again when one changes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Asked {
    span: Span,
    view: Option<(Timestamp, Timestamp)>,
    workload: Option<u8>,
    refresh: u64,
    connection: Option<Timestamp>,
}

/// The session whose details are shown: its start, end and workload.
pub type SessionKey = (Timestamp, Timestamp, u8);

/// The Sessions & events page's state.
#[derive(Debug, Clone)]
pub struct SessionsState {
    pub span: Span,
    /// A range opened from Advice; `None`: the preset ending now.
    pub view: Option<(Timestamp, Timestamp)>,
    /// `view` was opened from the Timeline (a run, an episode or a session), not from an Advice item.
    pub view_from_timeline: bool,
    pub workload: Option<u8>,
    refresh: u64,
    asked: Option<Asked>,
    pending: Option<u64>,
    /// The range of the latest request.
    pub range: Option<(Timestamp, Timestamp)>,
    pub data: Option<Result<SessionsReply, SourceError>>,
    /// The open session.
    pub open: Option<SessionKey>,
    detail_pending: Option<(u64, SessionKey)>,
    /// The episodes of the open session (a Timeline per minute over its span).
    pub detail: Option<(SessionKey, Result<TimelineReply, SourceError>)>,
    /// `detail` answers the latest asking: after "Refresh" it stays drawn, not fresh, until the new answer or error
    /// replaces it (BC-3433).
    detail_fresh: bool,
    /// The devices of the latest inventory, which name the GPU and disk resources.
    pub devices: std::sync::Arc<DeviceNames>,
    /// The estimated energy of the open session (DEC-144): the request in flight, and the answer with its columns.
    energy_pending: Option<(u64, SessionKey, Grid)>,
    energy: Option<(SessionKey, Grid, EnergyAnswer)>,
    /// `energy` answers the latest asking (see `detail_fresh`).
    energy_fresh: bool,
    /// The session whose energy answer came from a tier coarser than its columns, and the least column width to ask
    /// it again in (N6 F3).
    energy_floor: Option<(SessionKey, i64)>,
}

/// The column means of the estimate's inputs over a session, as answered.
type EnergyAnswer = power::Answer;

impl Default for SessionsState {
    fn default() -> Self {
        SessionsState {
            span: Span::Day7,
            view: None,
            view_from_timeline: false,
            workload: None,
            refresh: 0,
            asked: None,
            pending: None,
            range: None,
            data: None,
            open: None,
            detail_pending: None,
            detail: None,
            detail_fresh: false,
            devices: std::sync::Arc::default(),
            energy_pending: None,
            energy: None,
            energy_fresh: false,
            energy_floor: None,
        }
    }
}

impl SessionsState {
    /// Takes the answer to the latest Sessions request; others are ignored.
    pub fn accept(&mut self, request: u64, result: Result<SessionsReply, SourceError>) -> bool {
        if self.pending != Some(request) {
            return false;
        }
        self.pending = None;
        self.data = Some(result);
        true
    }

    /// Takes the answer to the latest episodes request; others are ignored.
    pub fn accept_detail(
        &mut self,
        request: u64,
        result: Result<TimelineReply, SourceError>,
    ) -> bool {
        match self.detail_pending {
            Some((id, key)) if id == request => {
                self.detail_pending = None;
                self.detail = Some((key, result));
                self.detail_fresh = true;
                true
            }
            _ => false,
        }
    }

    /// Takes the answer to the latest energy request of the open session; others are ignored. An answer from a tier
    /// coarser than its columns is not kept: the session is asked again in columns at least one bucket wide.
    pub fn accept_energy(&mut self, request: u64, result: &EnergyAnswer) -> bool {
        match self.energy_pending {
            Some((id, key, grid)) if id == request => {
                self.energy_pending = None;
                match power::coarser(&grid, result) {
                    Some(bucket) => {
                        let least = bucket.max(self.energy_floor_us(key));
                        self.energy_floor = Some((key, least));
                    }
                    None => {
                        self.energy = Some((key, grid, result.clone()));
                        self.energy_fresh = true;
                    }
                }
                true
            }
            _ => false,
        }
    }

    /// The least column width, µs, to ask the energy of session `key` in (0 until a coarser answer).
    fn energy_floor_us(&self, key: SessionKey) -> i64 {
        self.energy_floor
            .filter(|(k, _)| *k == key)
            .map_or(0, |(_, least)| least)
    }

    pub fn is_pending(&self) -> bool {
        self.pending.is_some()
    }

    /// Forgets the Sessions or episodes request `request`, which the session did not send because a newer one of its
    /// kind replaced it (BC-2963): it is asked again as the page draws. `false` if the request is not ours.
    pub fn superseded(&mut self, request: u64) -> bool {
        if self.pending == Some(request) {
            self.pending = None;
            self.asked = None;
            return true;
        }
        if self.detail_pending.is_some_and(|(id, _)| id == request) {
            self.detail_pending = None;
            return true;
        }
        false
    }

    /// Whether the episodes of the open session are being asked.
    pub fn detail_is_pending(&self) -> bool {
        self.detail_pending.is_some()
    }

    fn settings(&self, connection: Option<Timestamp>) -> Asked {
        Asked {
            span: self.span,
            view: self.view,
            workload: self.workload,
            refresh: self.refresh,
            connection,
        }
    }

    /// The range at `now`: the window opened from Advice, else the preset ending now (whole seconds); at most
    /// [`MAX_RANGE_S`] long, its end kept.
    pub fn range_at(&self, now: Timestamp) -> (Timestamp, Timestamp) {
        let floor = |t: Timestamp| {
            Timestamp::from_micros(t.micros().div_euclid(SECOND_US).saturating_mul(SECOND_US))
        };
        let (from, to) = match self.view {
            Some((from, to)) => (floor(from), floor(to)),
            None => {
                let to = floor(now);
                (
                    Timestamp::from_micros(
                        to.micros()
                            .saturating_sub(self.span.seconds().saturating_mul(SECOND_US)),
                    ),
                    to,
                )
            }
        };
        let longest = to
            .micros()
            .saturating_sub(MAX_RANGE_S.saturating_mul(SECOND_US));
        (Timestamp::from_micros(from.micros().max(longest)), to)
    }

    /// Chooses a preset ending now.
    pub fn choose(&mut self, span: Span) {
        self.span = span;
        self.view = None;
        self.view_from_timeline = false;
    }

    /// Shows the sessions of `[from, to)`, of one workload or all (the evidence links of Advice, ui.md §12).
    pub fn open_range(&mut self, from: Timestamp, to: Timestamp, workload: Option<u8>) {
        self.view = Some((from.min(to), from.max(to)));
        self.view_from_timeline = false;
        self.workload = workload;
        self.open = None;
    }

    /// Shows the sessions of the span `[from, to)` a Timeline run or episode covers, every workload.
    pub fn open_span(&mut self, from: Timestamp, to: Timestamp) {
        self.open_range(from, to, None);
        self.view_from_timeline = true;
    }

    /// Shows the span of one session of the Timeline and opens it (its details are asked as the page draws).
    pub fn open_session(&mut self, key: SessionKey) {
        let (start, end, _) = key;
        self.open_span(start, end);
        self.open = Some(key);
    }

    /// Asks again with the same settings (Refresh, F5); the open session's episodes and energy are asked again too.
    /// They stay drawn meanwhile and the new answer or error replaces them (BC-3433). A request in flight is
    /// forgotten, so that its answer, asked before the refresh, does not stand for the new asking.
    pub fn refresh(&mut self) {
        self.refresh = self.refresh.wrapping_add(1);
        self.detail_fresh = false;
        self.detail_pending = None;
        self.energy_fresh = false;
        self.energy_pending = None;
    }
}

/// Sends the Sessions request of the current settings.
fn request(app: &mut App) {
    let now = app.range_end();
    let (from, to) = app.sessions.range_at(now);
    let to = if to > from {
        to
    } else {
        Timestamp::from_micros(from.micros().saturating_add(SECOND_US))
    };
    let query = SessionsRequest {
        from,
        to,
        workload: app.sessions.workload,
    };
    let id = app.request_id();
    let state = &mut app.sessions;
    state.asked = Some(state.settings(app.model.connected_at));
    state.pending = Some(id);
    state.range = Some((from, to));
    app.send(Command::Sessions { request: id, query });
}

/// The Timeline request for the episodes of `key`: its span per minute (at least one minute, at most 31 days
/// ending at its end), its workload when the code is known.
pub fn detail_request((start, end, workload): SessionKey) -> TimelineRequest {
    let end = end.max(Timestamp::from_micros(
        start.micros().saturating_add(60 * SECOND_US),
    ));
    let start = start.max(Timestamp::from_micros(
        end.micros()
            .saturating_sub(MAX_RANGE_S.saturating_mul(SECOND_US)),
    ));
    // H2-14 (TL-31D): the service rounds the range out to whole minutes before it checks the 31 days.
    let (start, end) = timeline::service_range((start, end), TimelinePer::Minute);
    TimelineRequest {
        from: start,
        to: end,
        per: TimelinePer::Minute,
        workload: (1..=perfy_wire::timeline::MAX_WORKLOAD)
            .contains(&workload)
            .then_some(workload),
    }
}

/// Asks the episodes of the open session, unless they are shown or asked already.
fn ask_detail(app: &mut App) {
    let Some(key) = app.sessions.open else {
        return;
    };
    let state = &app.sessions;
    if state.detail_pending.is_some_and(|(_, k)| k == key)
        || state.detail_fresh && state.detail.as_ref().is_some_and(|(k, _)| *k == key)
    {
        return;
    }
    let id = app.request_id();
    app.sessions.detail_pending = Some((id, key));
    app.send(Command::SessionDetail {
        request: id,
        query: detail_request(key),
    });
}

/// Asks the column means of the estimate's inputs over the open session (DEC-144), while a power supply is set and
/// unless they are shown or asked already.
fn ask_energy(app: &mut App) {
    let Some(key) = app.sessions.open else {
        return;
    };
    let state = &app.sessions;
    if state.energy_pending.is_some_and(|(_, k, _)| k == key)
        || state.energy_fresh && state.energy.as_ref().is_some_and(|(k, _, _)| *k == key)
    {
        return;
    }
    let sources = power::sources(&app.model);
    if sources.cpu.is_empty() {
        return;
    }
    let (start, end, _) = key;
    let floor = app.sessions.energy_floor_us(key);
    let grid = Grid::at_least(start, end.max(start), ENERGY_COLUMNS, floor);
    let id = app.request_id();
    app.sessions.energy_pending = Some((id, key, grid));
    app.send(Command::QueryMeans {
        request: id,
        query: grid.query(&sources.all_ids()),
    });
}

/// Most columns of a session's energy request.
pub const ENERGY_COLUMNS: u16 = 1024;

/// "Energy (estimated): 0.42 kWh, about 0.13 EUR, mean 390 W at the wall (covers 1 h 05 min)", with the time
/// without an estimate and its reason when there is some.
pub fn energy_line(app: &App, key: SessionKey) -> String {
    const HEAD: &str = "Energy (estimated)";
    // Item 220: an assumed power supply while none is chosen; the line says so.
    let supply = power::supply(&app.power_setting().psu, &app.model);
    let psu = supply.psu;
    let sources = power::sources(&app.model);
    if sources.cpu.is_empty() {
        let missing = perfy_model::power::Missing::NoValue(perfy_model::power::Input::Cpu);
        return format!("{HEAD}: {}", power::missing_text(missing, &sources));
    }
    let p = &app.profile;
    match app.sessions.energy.as_ref().filter(|(k, _, _)| *k == key) {
        None if app.model.is_connected() => format!("{HEAD}: loading"),
        None => format!("{HEAD}: waiting for the connection to the service"),
        Some((_, _, Err(e))) => format!("{HEAD}: {}: {}", e.headline(), e.detail),
        Some((_, grid, Ok((data, means)))) => {
            let span = (key.0, key.1.max(key.0));
            let d = power::derive(&psu, &sources, grid, span, data, means, p);
            let missing = d.first_missing.filter(|_| d.missing_us > 0);
            let Some((mean, _)) = d.wall_stats() else {
                return match missing {
                    Some(m) => format!(
                        "{HEAD}: none for this session: {}",
                        power::missing_reason(m, &sources)
                    ),
                    None => format!("{HEAD}: none for this session (no power reading in its span)"),
                };
            };
            let mut text = format!(
                "{HEAD}: {}, mean {} at the wall (covers {})",
                power::energy_and_cost(p, &d.total, app.power_setting()),
                mean.map_or_else(|| "\u{2013}".to_owned(), |m| power::watts(p, m)),
                p.duration(d.total.covered_us as f64 / 1e6)
            );
            if d.approximate {
                text.push_str(&format!(", {}", power::APPROXIMATE));
            }
            if supply.assumed {
                text.push_str(&format!(
                    "; {}",
                    power::assumed_text(p, &psu).to_lowercase()
                ));
            }
            if let Some(m) = missing {
                text.push_str(&format!(
                    "; none for {}: {}",
                    p.duration(d.missing_us as f64 / 1e6),
                    power::missing_reason(m, &sources)
                ));
            }
            // #185: time whose estimate left a processor's CPU power out.
            if let Some(reason) = power::left_out_reason(&d.left_out).filter(|_| d.left_out_us > 0)
            {
                text.push_str(&format!(
                    "; left out for {}: {reason}",
                    p.duration(d.left_out_us as f64 / 1e6)
                ));
            }
            text
        }
    }
}

// ---------------------------------------------------------------------------------------------------------------
// Text

/// The state of a session's seconds in the labelled words of DEC-128.
pub fn state_word(s: LabelState) -> &'static str {
    match s {
        LabelState::Limited => "Limited",
        LabelState::Unconstrained => "Not limited",
        LabelState::Idle => "Not limited (idle)",
        LabelState::Capped => "Capped",
    }
}

/// The share of `part` seconds in `whole`, 0 when `whole` is 0.
fn share(part: u32, whole: u32) -> f64 {
    if whole == 0 {
        0.0
    } else {
        f64::from(part) / f64::from(whole)
    }
}

/// A time of the page, always with its date (a range covers days).
fn when(p: &FormatProfile, t: Timestamp) -> String {
    p.date_time(t)
}

/// "12 Oct 18:02:00–19:40:59": the first and last second of the session.
fn span_of(p: &FormatProfile, s: &SessionSummary) -> String {
    let end = s.end.max(s.start);
    let last = Timestamp::from_micros(end.micros().saturating_sub(SECOND_US).max(s.start.micros()));
    if last <= s.start {
        return when(p, s.start);
    }
    let end_text = if p.date(last) == p.date(s.start) {
        p.time(last)
    } else {
        when(p, last)
    };
    format!("{}\u{2013}{end_text}", when(p, s.start))
}

/// The length of the session's span; when fewer of its seconds carry the workload, their time follows (BC-328).
fn length_of(p: &FormatProfile, s: &SessionSummary) -> String {
    let span = s.end.micros().saturating_sub(s.start.micros()).max(0) / SECOND_US;
    let mut text = p.duration(span as f64);
    if i64::from(s.seconds) < span {
        text.push_str(&format!(
            " ({} as {})",
            p.duration(f64::from(s.seconds)),
            workload_text(Some(s.workload))
        ));
    }
    text
}

/// "GPU 62 %, CPU (one thread) 20 %": the limiters by their share of the session's seconds.
fn limiters_text(
    s: &SessionSummary,
    p: &FormatProfile,
    devices: &DeviceNames,
    max: usize,
) -> String {
    s.limiters
        .iter()
        .take(max)
        .map(|l| {
            format!(
                "{} {}",
                resource_text(l.name.as_str(), devices).0,
                percent(p, share(l.seconds, s.seconds))
            )
        })
        .collect::<Vec<_>>()
        .join(", ")
}

/// The one-line heading of a session: "Gaming · 12 Oct 18:02:00–19:40:59 · 1 h 38 min · Limited by: GPU 62 % of the
/// time" (item 458 (e): the share is of the session's time).
pub fn session_heading(s: &SessionSummary, p: &FormatProfile, devices: &DeviceNames) -> String {
    let mut parts = vec![
        workload_text(Some(s.workload)),
        span_of(p, s),
        length_of(p, s),
    ];
    let limiters = limiters_text(s, p, devices, 1);
    if !limiters.is_empty() {
        parts.push(format!("Limited by: {limiters} of the time"));
    }
    parts.join(FIELD_SEP)
}

/// "game.exe 54 %, launcher.exe 3 %".
fn shares_text(shares: &[Share], p: &FormatProfile) -> String {
    shares
        .iter()
        .take(MAX_SHARES)
        .map(|s| {
            format!(
                "{} {}",
                timeline::image_name(&safe(&s.name.0)),
                percent(p, f64::from(s.share))
            )
        })
        .collect::<Vec<_>>()
        .join(", ")
}

/// A frame rate: "144 fps"; a value that is not finite reads "not measured".
fn fps(p: &FormatProfile, v: f32) -> String {
    if v.is_finite() {
        with_unit(&p.number(f64::from(v).clamp(-1e9, 1e9), 0), "fps")
    } else {
        "not measured".to_owned()
    }
}

/// The summary lines of a session, one labelled field each (DEC-128), with their accessible part names.
pub fn summary_lines(
    s: &SessionSummary,
    p: &FormatProfile,
    devices: &DeviceNames,
) -> Vec<(&'static str, String)> {
    let mut lines = vec![(
        "time",
        format!("Time: {} ({})", span_of(p, s), length_of(p, s)),
    )];
    if !s.states.is_empty() {
        let states: Vec<String> = s
            .states
            .iter()
            .map(|st| {
                format!(
                    "{} {}",
                    state_word(st.state),
                    percent(p, share(st.seconds, s.seconds))
                )
            })
            .collect();
        lines.push(("states", format!("States: {}", states.join(", "))));
    }
    let limiters = limiters_text(s, p, devices, s.limiters.len());
    if !limiters.is_empty() {
        lines.push(("limiters", format!("Limited by: {limiters} of the time")));
    }
    // H2-10: the classifier's pressure score is not a load or a share of time ("CPU 100 %" next to "Limited by: GPU
    // 62 %" read as a contradiction); the line names the resources that came close to their limit, in words.
    let peaks: Vec<String> = s
        .peaks
        .iter()
        .filter_map(|k| {
            peak_word(k.score).map(|w| format!("{} {w}", resource_text(k.name.as_str(), devices).0))
        })
        .collect();
    if !peaks.is_empty() {
        lines.push((
            "peaks",
            format!("Came close to the limit: {}", peaks.join(", ")),
        ));
    }
    if !s.top.is_empty() {
        lines.push((
            "top",
            format!("Top {SESSION_TOP}: {}", shares_text(&s.top, p)),
        ));
    }
    match (s.fps_p50, s.fps_p1) {
        (Some(a), Some(b)) => lines.push((
            "frame rate",
            format!(
                "Frame rate: median {}, 1\u{a0}% low {}",
                fps(p, a),
                fps(p, b)
            ),
        )),
        (Some(a), None) => lines.push(("frame rate", format!("Frame rate: median {}", fps(p, a)))),
        _ => {}
    }
    lines
}

/// What a Rendering session ran on (DEC-172), from the Timeline runs of its span: "Rendered on: graphics card 92 %,
/// processor 8 %"; the video encoder when an export used it. A run counts its seconds for every kind of render its
/// tags name (`render_gpu`, `render_cpu`, `render_hwenc`, analytics.md §6), so the shares of a hybrid render add up to
/// more than 100 %; per-minute runs hold the tags of their minutes. `None` for another workload or without such runs.
pub fn render_split(
    s: &SessionSummary,
    reply: &TimelineReply,
    p: &FormatProfile,
) -> Option<String> {
    const RENDER: u8 = 8;
    if s.workload != RENDER {
        return None;
    }
    let runs: Vec<_> = reply
        .runs
        .iter()
        .filter(|r| r.workload == Some(RENDER))
        .collect();
    let total: u64 = runs.iter().map(|r| u64::from(r.seconds)).sum();
    if total == 0 {
        return None;
    }
    let parts: Vec<String> = [
        ("render_gpu", "graphics card"),
        ("render_cpu", "processor"),
        ("render_hwenc", "video encoder"),
    ]
    .into_iter()
    .filter_map(|(tag, word)| {
        let seconds: u64 = runs
            .iter()
            .filter(|r| r.tags.iter().any(|t| t.as_str() == tag))
            .map(|r| u64::from(r.seconds))
            .sum();
        (seconds > 0).then(|| format!("{word} {}", percent(p, seconds as f64 / total as f64)))
    })
    .collect();
    (!parts.is_empty()).then(|| format!("Rendered on: {}", parts.join(", ")))
}

/// The rows of `events`, newest second first (LE-20, decision U34 A; U24 a): the changes of one second
/// grouped per device as Advice and Compare list them ("Display LS32R75 removed: 3840 x 2160, 60 Hz" in place of
/// one line per inventory key, seven of them "... -> not recorded"); annotations and runs keep a row each. The texts
/// are escaped.
pub fn event_rows<'a>(events: impl IntoIterator<Item = &'a EventLine>) -> Vec<glossary::EventRow> {
    let texts: Vec<(Timestamp, perfy_wire::advice::EventKind, String)> = events
        .into_iter()
        .map(|e| (e.at, e.kind, safe(&e.text.0)))
        .collect();
    glossary::event_rows(texts.iter().map(|(at, k, t)| (*at, *k, t.as_str())))
}

/// A row of an event list: "12 Oct 18:02:00  Sleep: the PC went to sleep", "12 Oct 18:02:00  Change: Display
/// LS32R75 removed: ..." (a change names its keys in words). T5-28 (item 387): an annotation reads "Note: ..." or
/// "Change note: ..." and a run "took ..., CPU time ...", as on the Advice page ([`glossary::event_line`]).
pub fn row_text(r: &glossary::EventRow, p: &FormatProfile) -> String {
    let (label, text) = glossary::event_line(r.kind, &r.text);
    format!("{}  {label}: {text}", when(p, r.at))
}

/// The events of `reply` within the session's span, newest first.
fn session_events<'a>(reply: &'a SessionsReply, s: &SessionSummary) -> Vec<&'a EventLine> {
    let end = s.end.max(s.start);
    reply
        .events
        .iter()
        .rev()
        .filter(|e| e.at >= s.start && e.at <= end)
        .collect()
}

/// The sessions of `reply`, newest first.
pub fn newest_first(reply: &SessionsReply) -> Vec<&SessionSummary> {
    let mut list: Vec<&SessionSummary> = reply.sessions.iter().collect();
    list.sort_by(|a, b| b.start.cmp(&a.start).then(b.end.cmp(&a.end)));
    list
}

/// "Range: 6 Oct 14:00:00 to 13 Oct 14:00:00".
pub fn range_text(p: &FormatProfile, (from, to): (Timestamp, Timestamp)) -> String {
    format!("Range: {} to {}", when(p, from), when(p, to))
}

// ---------------------------------------------------------------------------------------------------------------
// Drawing

fn status(ui: &mut egui::Ui, text: &str) {
    widgets::named_value(ui, "Sessions status", text, false);
}

fn range_row(ui: &mut egui::Ui, app: &mut App) {
    // Item 623 (R-B-17, UIR-36): the Range and Workload rows are option rows, as Settings' and Compare's are.
    ui.horizontal_wrapped(|ui| {
        let state = &mut app.sessions;
        let labels: Vec<&str> = Span::ALL.iter().map(|s| s.label()).collect();
        let current = if state.view.is_none() {
            Span::ALL.iter().position(|s| *s == state.span)
        } else {
            None
        };
        let row = crate::ui::widgets::option_row::option_row(ui, "Range:", &labels, current);
        if let Some(span) = row.picked.and_then(|i| Span::ALL.get(i)) {
            state.choose(*span);
        }
        if state.view.is_some() {
            let (label, hover) = if state.view_from_timeline {
                (
                    "Bottlenecks selection",
                    "The span selected on the Bottlenecks page",
                )
            } else {
                (
                    "Advice window",
                    "The telemetry window of the Advice item that opened this page",
                )
            };
            let _ = ui.label(RichText::new(label).strong()).on_hover_text(hover);
        }
        if ui.button("Refresh").on_hover_text("F5").clicked() {
            state.refresh();
        }
    });
    // H2-11: only the workloads Perfy has seen (DEC-143's rule), and the current choice.
    advice::ensure_loaded(app);
    let seen = advice::seen_workloads(app);
    ui.horizontal_wrapped(|ui| {
        let state = &mut app.sessions;
        let choices: Vec<Option<u8>> = std::iter::once(None)
            .chain(
                WORKLOAD_FILTER
                    .into_iter()
                    .filter(|code| advice::offers(seen.as_deref(), *code, state.workload))
                    .map(Some),
            )
            .collect();
        let labels: Vec<String> = choices
            .iter()
            .map(|c| match c {
                None => "(All)".to_owned(),
                Some(code) => workload_text(Some(*code)),
            })
            .collect();
        let current = choices.iter().position(|c| *c == state.workload);
        let row = crate::ui::widgets::option_row::option_row(ui, "Workload:", &labels, current);
        if let Some(choice) = row.picked.and_then(|i| choices.get(i)) {
            state.workload = *choice;
        }
    });
}

pub fn show(ui: &mut egui::Ui, app: &mut App) {
    app.sessions.devices = app.model.device_names();
    ui.heading("Sessions & events");
    if app.take_page_refresh() {
        app.sessions.refresh();
    }
    range_row(ui, app);
    if let Connection::Connected { ack, .. } = &app.model.connection
        && let Some(text) = older_service(ack, SINCE, WHAT)
    {
        status(ui, &text);
        return;
    }
    if app.model.is_connected() {
        let settings = app.sessions.settings(app.model.connected_at);
        if app.sessions.asked != Some(settings) {
            request(app);
        }
        ask_detail(app);
        ask_energy(app);
    }
    if let Some(range) = app.sessions.range {
        let shown = widgets::named_value(
            ui,
            "Sessions range",
            &range_text(&app.profile, range),
            false,
        );
        if app.sessions.is_pending() {
            shown.on_hover_text("Loading");
        }
        if let Some(note) = crate::ui::app::disconnected_note(&app.model.connection) {
            widgets::named_value(ui, "Sessions note", &note, false);
        }
    }
    let reply = match app.sessions.data.clone() {
        None if app.model.is_connected() => {
            status(ui, "Loading the sessions from the service");
            return;
        }
        None => {
            // LE-28: the wording of every page.
            let text =
                crate::ui::app::not_connected_text(&app.model.connection, "Sessions & events")
                    .unwrap_or_else(|| crate::ui::app::CONNECTING.to_owned());
            status(ui, &text);
            return;
        }
        Some(Err(e)) if e.kind == ErrorKind::Unsupported => {
            status(ui, &e.detail);
            return;
        }
        Some(Err(e)) => {
            status(ui, &e.page_text("The sessions could not be loaded"));
            return;
        }
        Some(Ok(r)) => r,
    };
    if app.sessions.is_pending() {
        status(ui, "Updating");
    }
    for (i, n) in reply.notes.iter().enumerate() {
        widgets::named_value(ui, &format!("Sessions note {}", i + 1), &safe(&n.0), false);
    }
    // Item 623 (BC-3528): an empty list starts its sentence where the store does, which needs the store's span.
    if reply.sessions.is_empty() || reply.events.is_empty() {
        super::advice::ask_span(app);
    }
    ui.add_space(6.0);
    sessions_part(ui, app, &reply);
    ui.add_space(8.0);
    events_part(ui, app, &reply);
}

/// When Perfy started recording, from the store's span, when the window holds it.
fn recording_start(app: &App) -> Option<Timestamp> {
    app.model
        .history_span
        .as_ref()
        .and_then(|r| r.as_ref().ok())
        .and_then(super::advice::recording_start)
}

/// Item 623 (R-B-10, BC-3528): the sentence of an empty list, `none` ("No event", "No workload session"): "... in
/// this period", or "... since Perfy started recording, <date and time>" when the store's first data (`start`) lie
/// inside the range (`from`..`to`), so that 7 days of a store minutes old do not read as 7 days without any.
pub fn none_text(
    p: &FormatProfile,
    none: &str,
    (from, to): (Timestamp, Timestamp),
    start: Option<Timestamp>,
) -> String {
    let since = super::advice::events_period_start(from, to, start);
    if since == from {
        format!("{none} in this period")
    } else {
        format!("{none} since Perfy started recording, {}", when(p, since))
    }
}

fn sessions_part(ui: &mut egui::Ui, app: &mut App, reply: &SessionsReply) {
    ui.label(
        RichText::new(format!("Sessions ({})", reply.sessions.len()))
            .heading()
            .size(17.0),
    );
    if reply.sessions.is_empty() {
        let text = none_text(
            &app.profile,
            "No workload session",
            (reply.from, reply.to),
            recording_start(app),
        );
        widgets::named_value(ui, "Sessions", &text, false);
    }
    let mut toggled: Option<SessionKey> = None;
    for (i, s) in newest_first(reply).into_iter().enumerate() {
        let n = i + 1;
        let key: SessionKey = (s.start, s.end, s.workload);
        let open = app.sessions.open == Some(key);
        let heading = session_heading(s, &app.profile, &app.sessions.devices);
        // LV-05 (BC-2851): a heading wider than the page ends with an ellipsis (egui draws a header on one line
        // whatever its width); the accessible name and the hover text keep it whole.
        let shown_text = widgets::header_text(ui, &heading);
        let shown = egui::CollapsingHeader::new(shown_text.clone())
            .id_salt(("session", s.start.micros(), s.end.micros(), s.workload, i))
            .open(Some(open))
            .show(ui, |ui| session_body(ui, app, reply, s, n, key));
        if shown_text != heading {
            widgets::whole_header_name(&shown.header_response, &heading);
        }
        if shown.header_response.clicked() {
            toggled = Some(key);
        }
    }
    if let Some(key) = toggled {
        let state = &mut app.sessions;
        state.open = if state.open == Some(key) {
            None
        } else {
            Some(key)
        };
    }
    if reply.sessions_left_out > 0 {
        widgets::named_value(
            ui,
            "Sessions left out",
            &format!(
                "{} not listed; choose a shorter range or one workload",
                glossary::counted(
                    reply.sessions_left_out,
                    "shorter session is",
                    "shorter sessions are"
                )
            ),
            false,
        );
    }
}

fn session_body(
    ui: &mut egui::Ui,
    app: &App,
    reply: &SessionsReply,
    s: &SessionSummary,
    n: usize,
    key: SessionKey,
) {
    let p = &app.profile;
    for (part, line) in summary_lines(s, p, &app.sessions.devices) {
        widgets::named_value(ui, &format!("Session {n} {part}"), &line, false);
    }
    // DEC-172: what a render ran on, from the Timeline of its span (asked with the episodes below).
    if let Some(line) = app
        .sessions
        .detail
        .as_ref()
        .filter(|(k, _)| *k == key)
        .and_then(|(_, r)| r.as_ref().ok())
        .and_then(|r| render_split(s, r, p))
    {
        widgets::named_value(ui, &format!("Session {n} render"), &line, false);
    }
    // DEC-144: the estimated energy of the session.
    widgets::named_value(
        ui,
        &format!("Session {n} energy"),
        &energy_line(app, key),
        false,
    );
    let rows = event_rows(session_events(reply, s));
    if !rows.is_empty() {
        ui.label(RichText::new(format!("Events ({})", rows.len())).strong());
        // H2-15: the minor changes are folded after the others.
        let (main, minor): (Vec<&glossary::EventRow>, Vec<&glossary::EventRow>) =
            rows.iter().partition(|r| !r.is_minor());
        for (k, r) in main.iter().enumerate() {
            widgets::named_value(
                ui,
                &format!("Session {n} event {}", k + 1),
                &row_text(r, p),
                false,
            );
        }
        let minor: Vec<String> = minor.iter().map(|r| row_text(r, p)).collect();
        widgets::minor_changes(
            ui,
            &format!("session-minor-{n}"),
            &format!("Session {n} minor event"),
            &minor,
        );
    }
    ui.label(RichText::new("Episodes").strong());
    let detail = app
        .sessions
        .detail
        .as_ref()
        .filter(|(k, _)| *k == key)
        .map(|(_, r)| r);
    match detail {
        None => {
            let text =
                crate::ui::app::not_connected_text(&app.model.connection, "Sessions & events")
                    .unwrap_or_else(|| "Loading the episodes from the service".to_owned());
            widgets::named_value(ui, &format!("Session {n} episodes"), &text, false);
        }
        Some(Err(e)) => {
            let text = if e.kind == ErrorKind::Unsupported {
                e.detail.clone()
            } else {
                e.page_text("The episodes of this session could not be loaded")
            };
            widgets::named_value(ui, &format!("Session {n} episodes"), &text, false);
        }
        Some(Ok(t)) if t.episodes.is_empty() => {
            widgets::named_value(
                ui,
                &format!("Session {n} episodes"),
                "No limiter episode in this session",
                false,
            );
        }
        Some(Ok(t)) => {
            for (k, e) in t.episodes.iter().enumerate() {
                widgets::named_value(
                    ui,
                    &format!("Session {n} episode {}", k + 1),
                    &episode_text(e, p, true, &app.sessions.devices),
                    false,
                );
            }
            if t.episodes_left_out > 0 {
                widgets::named_value(
                    ui,
                    &format!("Session {n} episodes left out"),
                    &format!(
                        "{} not listed",
                        glossary::counted(
                            t.episodes_left_out,
                            "more episode is",
                            "more episodes are"
                        )
                    ),
                    false,
                );
            }
        }
    }
}

fn events_part(ui: &mut egui::Ui, app: &App, reply: &SessionsReply) {
    let rows = event_rows(reply.events.iter().rev());
    // Item 554 (BC-3329, BC-3525): the rows the service's read refused (its note is among the reply's notes) are in
    // no list, so the title counts them and an empty list does not say that no event happened.
    let not_read = glossary::events_not_read(reply.notes.iter().map(|n| n.0.as_str()));
    let title = if not_read > 0 {
        format!(
            "Events ({} listed, {} not read)",
            app.profile.number(rows.len() as f64, 0),
            app.profile.number(not_read as f64, 0)
        )
    } else {
        format!("Events ({})", rows.len())
    };
    egui::CollapsingHeader::new(title)
        .id_salt("sessions-events")
        .default_open(true)
        .show(ui, |ui| {
            if rows.is_empty() {
                let none = if not_read > 0 {
                    "No event listed"
                } else {
                    "No event"
                };
                let text = none_text(
                    &app.profile,
                    none,
                    (reply.from, reply.to),
                    recording_start(app),
                );
                widgets::named_value(ui, "Events", &text, false);
            }
            // H2-15: the minor changes (Game Mode, BitLocker, list positions) are folded after the others.
            let (main, minor): (Vec<&glossary::EventRow>, Vec<&glossary::EventRow>) =
                rows.iter().partition(|r| !r.is_minor());
            for (i, r) in main.iter().enumerate() {
                widgets::named_value(
                    ui,
                    &format!("Event {}", i + 1),
                    &row_text(r, &app.profile),
                    false,
                );
            }
            let minor: Vec<String> = minor.iter().map(|r| row_text(r, &app.profile)).collect();
            widgets::minor_changes(ui, "sessions-minor-events", "Minor event", &minor);
            if reply.events_left_out > 0 {
                widgets::named_value(
                    ui,
                    "Events left out",
                    &format!(
                        "{} not listed (minor changes and sleep first); choose a shorter range",
                        glossary::counted(
                            reply.events_left_out,
                            "less important event is",
                            "less important events are"
                        )
                    ),
                    false,
                );
            }
            if let Some(text) = glossary::events_not_read_text(
                &app.profile,
                not_read,
                glossary::NotReadReason::NotesAbove,
            ) {
                widgets::named_value(ui, "Events not read", &text, false);
            }
        });
}

#[cfg(test)]
mod tests {
    use super::*;

    /// BC-2963: a Sessions or episodes request that a newer one replaced unsent is forgotten, so that the page asks
    /// again as it draws (`asked` cleared, the episodes not pending); a request of another owner is not ours.
    #[test]
    fn a_request_replaced_unsent_is_asked_again() {
        let t = |s: i64| Timestamp::from_secs(1_790_000_040 + s);
        let key: SessionKey = (t(0), t(900), 2);
        let mut state = SessionsState {
            pending: Some(3),
            asked: Some(Asked {
                span: Span::Day7,
                view: None,
                workload: None,
                refresh: 0,
                connection: None,
            }),
            detail_pending: Some((4, key)),
            ..SessionsState::default()
        };
        assert!(!state.superseded(9));
        assert!(state.superseded(3));
        assert!(!state.is_pending() && state.asked.is_none());
        assert!(state.detail_is_pending());
        assert!(state.superseded(4));
        assert!(!state.detail_is_pending());
        assert!(!state.superseded(4), "answered once");
    }

    /// BC-3433: "Refresh" keeps the answers shown but forgets the requests in flight, so that an answer asked before
    /// it is not taken for the new asking's.
    #[test]
    fn an_answer_asked_before_a_refresh_is_not_taken() {
        let t = |s: i64| Timestamp::from_secs(1_790_000_040 + s);
        let key: SessionKey = (t(0), t(900), 2);
        let mut state = SessionsState {
            open: Some(key),
            detail_pending: Some((4, key)),
            ..SessionsState::default()
        };
        state.refresh();
        assert!(!state.accept_detail(4, Err(SourceError::new(ErrorKind::Server, "late"))));
        assert!(state.detail.is_none());
        state.detail_pending = Some((5, key));
        assert!(state.accept_detail(5, Err(SourceError::new(ErrorKind::Server, "new"))));
        assert!(state.detail_fresh && state.detail.is_some());
        state.refresh();
        assert!(state.detail.is_some() && !state.detail_fresh, "kept, stale");
    }

    /// N6 F3: the energy answer of a session past the raw retention, from minute buckets on 10 s columns, is not
    /// kept, and the session is asked again in columns of at least 60 s; an answer that fits its columns is kept.
    #[test]
    fn a_coarser_energy_answer_asks_the_session_again_in_wider_columns() {
        use perfy_wire::ui::{SeriesData, Tier};
        let t = |s: i64| Timestamp::from_secs(1_790_000_040 + s);
        let key: SessionKey = (t(0), t(900), 2);
        let grid = Grid::of(t(0), t(900), ENERGY_COLUMNS);
        assert_eq!(grid.width_us, 10 * SECOND_US);
        let answer = |tier| -> EnergyAnswer {
            Ok((
                SeriesData {
                    tier,
                    series: Vec::new(),
                },
                crate::ui::source::ColumnMeans::default(),
            ))
        };
        let mut state = SessionsState {
            energy_pending: Some((7, key, grid)),
            ..SessionsState::default()
        };
        assert!(state.accept_energy(7, &answer(Tier::Minute)));
        assert!(state.energy.is_none() && state.energy_pending.is_none());
        assert_eq!(state.energy_floor_us(key), 60 * SECOND_US);
        assert_eq!(state.energy_floor_us((t(0), t(901), 2)), 0);
        let wider = Grid::at_least(t(0), t(900), ENERGY_COLUMNS, state.energy_floor_us(key));
        assert_eq!(wider.width_us, 60 * SECOND_US);
        state.energy_pending = Some((8, key, wider));
        assert!(state.accept_energy(8, &answer(Tier::Minute)));
        assert!(
            state
                .energy
                .as_ref()
                .is_some_and(|(k, g, _)| *k == key && *g == wider)
        );
    }

    /// BC-3433 with N6 F3: after "Refresh", an energy answer from a coarser tier leaves the energy shown before
    /// drawn and not fresh (so the session is asked again, in columns at least one bucket wide); the answer that
    /// fits its columns replaces it.
    #[test]
    fn a_coarser_energy_answer_after_a_refresh_keeps_the_shown_energy_until_the_wider_answer() {
        use perfy_wire::ui::{SeriesData, Tier};
        let t = |s: i64| Timestamp::from_secs(1_790_000_040 + s);
        let key: SessionKey = (t(0), t(900), 2);
        let narrow = Grid::of(t(0), t(900), ENERGY_COLUMNS);
        let answer = |tier| -> EnergyAnswer {
            Ok((
                SeriesData {
                    tier,
                    series: Vec::new(),
                },
                crate::ui::source::ColumnMeans::default(),
            ))
        };
        let mut state = SessionsState {
            open: Some(key),
            energy_pending: Some((7, key, narrow)),
            ..SessionsState::default()
        };
        assert!(state.accept_energy(7, &answer(Tier::Raw)));
        assert!(state.energy_fresh);
        state.refresh();
        state.energy_pending = Some((8, key, narrow));
        assert!(state.accept_energy(8, &answer(Tier::Minute)));
        assert!(
            state
                .energy
                .as_ref()
                .is_some_and(|(k, g, _)| *k == key && *g == narrow),
            "the energy shown before stays drawn"
        );
        assert!(!state.energy_fresh, "not fresh: asked again");
        let wider = Grid::at_least(t(0), t(900), ENERGY_COLUMNS, state.energy_floor_us(key));
        assert_eq!(wider.width_us, 60 * SECOND_US);
        state.energy_pending = Some((9, key, wider));
        assert!(state.accept_energy(9, &answer(Tier::Minute)));
        assert!(
            state.energy_fresh
                && state
                    .energy
                    .as_ref()
                    .is_some_and(|(k, g, _)| *k == key && *g == wider)
        );
    }

    /// DEC-172: a Rendering session says what it ran on, from the tags of its Timeline runs; another workload, or a
    /// span without RENDER runs, gets no line.
    #[test]
    fn a_render_session_says_what_it_ran_on() {
        use perfy_wire::timeline::{Name, TimelineRun};
        let t = |s: i64| Timestamp::from_secs(1_790_000_040 + s);
        let session = |workload| SessionSummary {
            start: t(0),
            end: t(600),
            workload,
            seconds: 600,
            states: Vec::new(),
            limiters: Vec::new(),
            peaks: Vec::new(),
            top: Vec::new(),
            fps_p50: None,
            fps_p1: None,
        };
        let run = |from: i64, seconds: u32, tags: &[&str]| TimelineRun {
            from: t(from),
            to: t(from + i64::from(seconds)),
            seconds,
            state: LabelState::Limited,
            limiter: None,
            also_on: Vec::new(),
            workload: Some(8),
            confidence: None,
            reason: None,
            tags: tags.iter().filter_map(|n| Name::cut(n)).collect(),
        };
        let reply = TimelineReply {
            from: t(0),
            to: t(600),
            per: TimelinePer::Minute,
            workload: Some(8),
            runs: vec![
                run(0, 540, &["render_gpu"]),
                run(540, 60, &["render_cpu", "thermal_limit"]),
            ],
            runs_left_out: 0,
            episodes: Vec::new(),
            episodes_left_out: 0,
            sessions: Vec::new(),
            sessions_left_out: 0,
            events: Vec::new(),
            notes: Vec::new(),
        };
        let p = FormatProfile::user_custom();
        assert_eq!(
            render_split(&session(8), &reply, &p).as_deref(),
            Some("Rendered on: graphics card 90\u{a0}%, processor 10\u{a0}%")
        );
        assert_eq!(render_split(&session(3), &reply, &p), None, "a build");
        let untagged = TimelineReply {
            runs: vec![run(0, 600, &[])],
            ..reply
        };
        assert_eq!(render_split(&session(8), &untagged, &p), None);
    }
    /// The episodes of a session are asked per minute over its span, at least a minute and at most 31 days, with
    /// its workload only when the code is known; any times give a valid request.
    #[test]
    fn a_session_asks_its_episodes_over_its_span() {
        let t = |s: i64| Timestamp::from_secs(1_790_000_000 + s);
        let r = detail_request((t(0), t(600), 2));
        assert_eq!((r.from, r.to, r.workload), (t(0), t(600), Some(2)));
        assert_eq!(r.per, TimelinePer::Minute);
        let r = detail_request((t(10), t(0), 200));
        assert!(r.from < r.to);
        assert_eq!(r.workload, None);
        let r = detail_request((
            Timestamp::from_micros(i64::MIN),
            Timestamp::from_micros(i64::MAX),
            1,
        ));
        assert!(r.to.micros() - r.from.micros() <= MAX_RANGE_S * SECOND_US);
    }

    /// H2-14 (TL-31D class): a session of 40 days whose end is not on a whole minute asks a range the service
    /// accepts once it rounds `from` down and `to` up to minutes: at most 31 days after that rounding.
    #[test]
    fn a_long_session_asks_a_range_the_service_accepts_after_its_rounding() {
        let end = Timestamp::from_micros(1_790_000_000 * SECOND_US + 17 * SECOND_US + 250_000);
        let start = Timestamp::from_micros(end.micros() - 40 * 86_400 * SECOND_US);
        let r = detail_request((start, end, 2));
        let minute = 60 * SECOND_US;
        let from = r.from.micros().div_euclid(minute) * minute;
        let to = (r.to.micros() + minute - 1).div_euclid(minute) * minute;
        assert!(
            to - from <= MAX_RANGE_S * SECOND_US,
            "the service would see {} s",
            (to - from) / SECOND_US
        );
        assert_eq!(r.to, end, "its end is kept");
    }

    /// H2-10: a pressure score reads in words from 0.6, and a score that is not a number says nothing.
    #[test]
    fn a_peak_reads_in_words_only_when_it_came_close_to_the_limit() {
        assert_eq!(peak_word(0.97), Some("at its limit"));
        assert_eq!(peak_word(0.9), Some("at its limit"));
        assert_eq!(peak_word(0.75), Some("high"));
        assert_eq!(peak_word(0.59), None);
        assert_eq!(peak_word(f32::NAN), None);
        assert_eq!(peak_word(f32::INFINITY), None);
    }

    /// A range opened from Advice is kept within 31 days, its end kept.
    #[test]
    fn a_range_is_at_most_31_days() {
        let mut s = SessionsState::default();
        let now = Timestamp::from_secs(1_790_000_000);
        s.open_range(Timestamp::from_micros(i64::MIN), now, Some(3));
        let (from, to) = s.range_at(now);
        assert_eq!(to, now);
        assert_eq!(to.micros() - from.micros(), MAX_RANGE_S * SECOND_US);
        assert_eq!(s.workload, Some(3));
        s.choose(Span::Day1);
        assert_eq!(
            s.range_at(now).0,
            Timestamp::from_secs(1_790_000_000 - 86_400)
        );
    }
}
