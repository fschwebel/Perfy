//! The in-memory [`DataSource`] (docs/design/ui.md §2): a `perfy-replay` trace held in memory and answered the way
//! the collector answers over the pipe. The catalogue is the trace's series list; `Subscribe` pushes every frame up
//! to the source's "now" (the last tick by default), or with [`TraceSource::with_live_span`] only the frames that
//! hold the 15 minutes the window keeps of each series; `QuerySeries` picks the tier with the store's rule (raw
//! samples, 1-minute or 1-hour rollups, storage.md §11), computes M4 envelopes (first, min, max, last per pixel
//! column, with the store's column formula; a rollup bucket enters with its min, max and mean as first and last) and
//! gaps where a series misses more than two of its steps.
//!
//! Tests inject what a trace does not hold: source statuses, an inventory, gaps with causes, the advice and a
//! comparison (computed by the collector from its store; a trace has no store), the history and recording settings
//! ([`super::trace_settings`]) and an older protocol.

use super::{DataSource, ErrorKind, SourceError, TopProcesses};
use crate::ui::model::LIVE_SPAN_US;
use perfy_model::frame::{GroupFrame, GroupId};
use perfy_model::identity::SeriesId;
use perfy_model::status::SourceStatus;
use perfy_model::time::Timestamp;
use perfy_replay::trace::{Trace, TraceError};
use perfy_wire::ui::{
    CatalogEntry, CatalogReply, Column, DiagnosticsReply, Gap, GapReason, HelloAck,
    InventorySnapshot, MAX_GAPS, MAX_QUERY_PX, ProviderDiag, Push, QuickCheck, SeriesData,
    SeriesEnvelope, SeriesQuery, SeriesSelection, ServiceState, SourceEntry, StatusReply, Tier,
};
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::time::Duration;

/// A trace served from memory.
pub struct TraceSource {
    trace: Trace,
    bytes: u64,
    /// Frames with a tick at or before this are "past" and pushed at subscription.
    now: Timestamp,
    /// Whether a subscription replays only the last 15 minutes of each group ([`TraceSource::with_live_span`]).
    live_span: bool,
    connected: bool,
    status: Option<StatusReply>,
    inventory: Option<InventorySnapshot>,
    extra_gaps: Vec<(SeriesId, Gap)>,
    /// Item 585: spans whose stored data a store did not read, per series.
    extra_not_read: Vec<(SeriesId, perfy_wire::timeline::NotReadSpan)>,
    /// Item 585: those spans sent as given (hostile tests), with this count left out for each series.
    not_read_as_sent: Option<u32>,
    pushes: VecDeque<(u64, GroupFrame)>,
    next_sub: u64,
    advice: Option<perfy_wire::advice::AdviceReply>,
    comparison: Option<perfy_wire::advice::CompareReply>,
    /// Answers the process top-N as the production pipe does (`Unsupported`, wire v2 has no process message).
    no_process_message: bool,
    /// The answer to every `Timeline` request, if set (without it: `Unsupported`, as over an older service).
    timeline: Option<perfy_wire::timeline::TimelineReply>,
    /// The not-read spans of every `Timeline` answer (item 531; none: as from a service of protocol 9 or older).
    not_read: Vec<perfy_wire::timeline::NotReadSpan>,
    /// The count of not-read spans left out of every `Timeline` answer (review 531-window-2).
    not_read_left_out: u32,
    /// The answer to every `Sessions` request, if set (without it: `Unsupported`, as over an older service).
    sessions: Option<perfy_wire::sessions::SessionsReply>,
    /// The answer to `Health`, if set (without it: `Unsupported`).
    health: Option<perfy_wire::health::HealthReply>,
    /// The protocol of the `HelloAck` (this build's by default; an older one makes the newer requests answer
    /// `Unsupported` as over an older service).
    protocol: u32,
    /// The history and recording settings (v7; without them: `Unsupported`).
    settings: super::trace_settings::ServedSettings,
    /// The oldest data per retention tier (v8, item 219; without it: `Unsupported`).
    history_span: Option<perfy_wire::settings::HistorySpan>,
    /// The record of each component (v9, item 479; without them: `Unsupported`): every group of a `QueryRecords` is
    /// answered with its component's, or with none.
    records: Option<
        Vec<(
            perfy_wire::records::Component,
            perfy_wire::records::GroupRecord,
        )>,
    >,
    /// The `QueryRecords` requests that reached the source, in order (a test reads them).
    records_asked: std::sync::Arc<std::sync::Mutex<Vec<perfy_wire::records::RecordsQuery>>>,
    /// The lines of every `Explain` answer, if set (without them: `Unsupported`, as the trace has no classifier).
    explain: Option<Vec<perfy_wire::advice::Line>>,
}

impl TraceSource {
    /// Reads a trace file's bytes.
    pub fn from_bytes(bytes: &[u8]) -> Result<TraceSource, TraceError> {
        let trace = Trace::read(bytes)?;
        let mut s = TraceSource::new(trace);
        s.bytes = u64::try_from(bytes.len()).unwrap_or(u64::MAX);
        Ok(s)
    }

    /// Serves `trace`; "now" is its last tick.
    pub fn new(trace: Trace) -> TraceSource {
        let now = trace
            .frames
            .last()
            .map_or(Timestamp::from_micros(0), |f| f.tick);
        TraceSource {
            trace,
            bytes: 0,
            now,
            live_span: false,
            connected: false,
            status: None,
            inventory: None,
            extra_gaps: Vec::new(),
            extra_not_read: Vec::new(),
            not_read_as_sent: None,
            pushes: VecDeque::new(),
            next_sub: 1,
            advice: None,
            comparison: None,
            no_process_message: false,
            timeline: None,
            not_read: Vec::new(),
            not_read_left_out: 0,
            sessions: None,
            health: None,
            protocol: perfy_wire::ui::PROTO_VERSION,
            settings: super::trace_settings::ServedSettings::default(),
            history_span: None,
            records: None,
            records_asked: std::sync::Arc::default(),
            explain: None,
        }
    }

    /// Answers the process top-N with `Unsupported`, as the production pipe source does until wire v3 (UIR-D8).
    pub fn without_process_message(mut self) -> TraceSource {
        self.no_process_message = true;
        self
    }

    /// Answers `Advice` with `advice` (without it: `Unavailable`, as a store without data).
    pub fn with_advice(mut self, advice: perfy_wire::advice::AdviceReply) -> TraceSource {
        self.advice = Some(advice);
        self
    }

    /// Answers every `Compare` with `comparison`.
    pub fn with_comparison(mut self, comparison: perfy_wire::advice::CompareReply) -> TraceSource {
        self.comparison = Some(comparison);
        self
    }

    /// Answers every `Timeline` request with `timeline`.
    pub fn with_timeline(mut self, timeline: perfy_wire::timeline::TimelineReply) -> TraceSource {
        self.timeline = Some(timeline);
        self
    }

    /// Adds `spans` to every `Timeline` answer as the spans whose stored labels were not read (item 531), as a
    /// service of protocol 10 sends them; any spans, the window's checks are those of a reply off the pipe.
    pub fn with_not_read(mut self, spans: Vec<perfy_wire::timeline::NotReadSpan>) -> TraceSource {
        self.not_read = spans;
        self
    }

    /// Gives every `Timeline` answer `count` not-read spans left out (review 531-window-2), as a service of protocol
    /// 10 counts those past its cap.
    pub fn with_not_read_left_out(mut self, count: u32) -> TraceSource {
        self.not_read_left_out = count;
        self
    }

    /// Answers every `Explain` request with `lines`, the classifier's trace of the second (the second asked, recomputed
    /// from 5 minutes before it).
    pub fn with_explain(mut self, lines: Vec<perfy_wire::advice::Line>) -> TraceSource {
        self.explain = Some(lines);
        self
    }

    /// Answers every `Sessions` request with `sessions`.
    pub fn with_sessions(mut self, sessions: perfy_wire::sessions::SessionsReply) -> TraceSource {
        self.sessions = Some(sessions);
        self
    }

    /// Answers `Health` with `health`.
    pub fn with_health(mut self, health: perfy_wire::health::HealthReply) -> TraceSource {
        self.health = Some(health);
        self
    }

    /// Answers the settings requests with `settings` and the changes as the collector makes them (#87, #88).
    pub fn with_settings(mut self, settings: perfy_wire::settings::SettingsReply) -> TraceSource {
        self.settings = super::trace_settings::ServedSettings::served(settings);
        self
    }

    /// Refuses every settings request with `code` and `detail` (a protocol 7 service before the settings step
    /// answers `Unavailable`); the requests are still counted in [`TraceSource::settings_sent`].
    pub fn with_settings_refusal(
        mut self,
        code: perfy_wire::ui::ErrorCode,
        detail: &str,
    ) -> TraceSource {
        self.settings.set_refusal(code, detail);
        self
    }

    /// Alters every encoded settings answer before it is decoded (a hostile or newer service).
    pub fn with_settings_tamper(mut self, tamper: super::trace_settings::Tamper) -> TraceSource {
        self.settings.set_tamper(tamper);
        self
    }

    /// Answers `HistorySpan` with `span` (v8, item 219).
    pub fn with_history_span(mut self, span: perfy_wire::settings::HistorySpan) -> TraceSource {
        self.history_span = Some(span);
        self
    }

    /// Answers `QueryRecords` with the record of each group's component in `records` (v9, item 479).
    pub fn with_records(
        mut self,
        records: Vec<(
            perfy_wire::records::Component,
            perfy_wire::records::GroupRecord,
        )>,
    ) -> TraceSource {
        self.records = Some(records);
        self
    }

    /// The `QueryRecords` requests that reached the source, in order, shared with the test.
    pub fn records_asked(
        &self,
    ) -> std::sync::Arc<std::sync::Mutex<Vec<perfy_wire::records::RecordsQuery>>> {
        std::sync::Arc::clone(&self.records_asked)
    }

    /// Acknowledges `Hello` with protocol `protocol` (an older service).
    pub fn with_protocol(mut self, protocol: u32) -> TraceSource {
        self.protocol = protocol;
        self
    }

    /// The settings requests that reached the service, in order, shared with the test.
    pub fn settings_sent(&self) -> std::sync::Arc<std::sync::Mutex<Vec<perfy_wire::ui::Request>>> {
        self.settings.sent()
    }

    fn settings_answer(
        &mut self,
        request: perfy_wire::ui::Request,
    ) -> Result<perfy_wire::settings::SettingsReply, SourceError> {
        self.require()?;
        let ack = HelloAck {
            proto_version: self.protocol,
            build_id: perfy_ipc::client::build_id(),
        };
        self.settings.answer(&ack, request, self.now)
    }

    /// Moves "now" (frames after it are not served).
    pub fn with_now(mut self, now: Timestamp) -> TraceSource {
        self.now = now;
        self
    }

    /// Replays at subscription only the 15 minutes the window keeps of each series ([`LIVE_SPAN_US`], counted from
    /// the series' own newest sample, `Model::apply`): the frames of each group from 15 minutes before the oldest of
    /// its series' newest samples served, that boundary included, so that a series missing from its group's newest
    /// frames (a source that stopped, or one written once per reading, DEC-223) keeps its 15 minutes too. The window
    /// then holds the latest tick and, of each series, the latest value and the ring that the whole replay leaves it,
    /// and the period too where the series has 10 samples or more in its 15 minutes (a sample every 100 s or more
    /// often; the period is the median of the last 9 intervals), from fewer frames: a quarter of an hour's (item 510).
    /// What the window takes from the first frames it receives comes from the replayed ones: its oldest tick
    /// ([`crate::ui::model::Model::first_tick`], which `first_sample_late` and `ring_start` read) is the replay's
    /// first, not the trace's. The collector's live ring (ipc.md §6.5) counts its 15 minutes from the newest frame of
    /// any group, so it can hold one frame less of a slower group. Without it, every frame up to "now" is pushed: what
    /// a test of the window's own 15-minute bound needs, or one whose data must arrive over several passes (a session
    /// forwards 4096 frames a pass, `session::MAX_PUSHES_PER_PUMP`).
    pub fn with_live_span(mut self) -> TraceSource {
        self.live_span = true;
        self
    }

    /// The oldest tick a subscription replays of each group with [`TraceSource::with_live_span`]: [`LIVE_SPAN_US`]
    /// before the oldest of the newest ticks of its series that `selected` accepts, among the frames served (BC-3398:
    /// the group's newest frame left a series missing from it fewer samples than the window keeps). Empty without it;
    /// a group whose bound would be before the earliest timestamp is left out: every frame of a group left out is
    /// replayed.
    fn replay_from(&self, selected: impl Fn(SeriesId) -> bool) -> BTreeMap<GroupId, Timestamp> {
        if !self.live_span {
            return BTreeMap::new();
        }
        // The newest tick of each series of each group. Frames of a group that follow one another with the same series
        // (most of them) count once, at their newest tick: one comparison of their ids instead of a map entry per
        // sample (over the gallery's hour, 602,640 samples, a subscription takes 1.9 ms so and took 9.4 ms with an
        // entry per sample, test profile).
        let mut newest: BTreeMap<(GroupId, SeriesId), Timestamp> = BTreeMap::new();
        let mut note = |frame: &GroupFrame, tick: Timestamp| {
            for &(id, _) in frame.samples.iter().filter(|(id, _)| selected(*id)) {
                let t = newest.entry((frame.group, id)).or_insert(tick);
                *t = (*t).max(tick);
            }
        };
        let same_series = |a: &GroupFrame, b: &GroupFrame| {
            a.samples.len() == b.samples.len()
                && a.samples.iter().zip(&b.samples).all(|(x, y)| x.0 == y.0)
        };
        let mut runs: BTreeMap<GroupId, (&GroupFrame, Timestamp)> = BTreeMap::new();
        for f in self.past() {
            match runs.get_mut(&f.group) {
                Some((run, tick)) if same_series(run, f) => *tick = (*tick).max(f.tick),
                _ => {
                    if let Some((run, tick)) = runs.insert(f.group, (f, f.tick)) {
                        note(run, tick);
                    }
                }
            }
        }
        for (run, tick) in runs.into_values() {
            note(run, tick);
        }
        let mut oldest: BTreeMap<GroupId, Timestamp> = BTreeMap::new();
        for ((group, _), t) in newest {
            let o = oldest.entry(group).or_insert(t);
            *o = (*o).min(t);
        }
        oldest
            .into_iter()
            .filter_map(|(group, t)| Some((group, t.checked_add_micros(-LIVE_SPAN_US)?)))
            .collect()
    }

    /// Answers `Status` with `status` instead of "every source Ok".
    pub fn with_status(mut self, status: StatusReply) -> TraceSource {
        self.status = Some(status);
        self
    }

    pub fn with_inventory(mut self, inventory: InventorySnapshot) -> TraceSource {
        self.inventory = Some(inventory);
        self
    }

    /// Adds a gap with a cause to a series (the store records causes; a trace does not). A hole of the trace that the
    /// series' added gaps cover together gives no gap of its own: they stand for the store's answer there.
    pub fn with_gap(mut self, id: SeriesId, gap: Gap) -> TraceSource {
        self.extra_gaps.push((id, gap));
        self
    }

    /// Item 585: adds a span whose stored data the store did not read to a series, as a store of protocol 11 answers it
    /// with `QuerySeriesNotRead` and `QuerySeriesCoverageNotRead`; with [`TraceSource::with_gap`] of no data over the
    /// same span, the answer of a block that does not decode.
    pub fn with_series_not_read(
        mut self,
        id: SeriesId,
        span: perfy_wire::timeline::NotReadSpan,
    ) -> TraceSource {
        self.extra_not_read.push((id, span));
        self
    }

    /// Item 585 (AGENTS.md section 15): sends the spans of [`TraceSource::with_series_not_read`] as given, whatever
    /// their order, length or times, with `left_out` spans left out for each series, as no service sends them.
    pub fn with_series_not_read_as_sent(mut self, left_out: u32) -> TraceSource {
        self.not_read_as_sent = Some(left_out);
        self
    }

    /// Item 585: the spans added with [`TraceSource::with_series_not_read`] of each id of `query`, in its order, cut to
    /// its range and in time order (as given with [`TraceSource::with_series_not_read_as_sent`]).
    fn not_read_of(&self, query: &SeriesQuery) -> Vec<perfy_wire::ui::SeriesNotRead> {
        query
            .ids
            .iter()
            .map(|id| {
                let given = self
                    .extra_not_read
                    .iter()
                    .filter(|(sid, _)| sid == id)
                    .map(|(_, s)| *s);
                if let Some(left_out) = self.not_read_as_sent {
                    return perfy_wire::ui::SeriesNotRead {
                        spans: given.collect(),
                        left_out,
                    };
                }
                let mut spans: Vec<perfy_wire::timeline::NotReadSpan> = given
                    .map(|s| perfy_wire::timeline::NotReadSpan {
                        from: s.from.max(query.from),
                        to: s.to.min(query.to),
                        cause: s.cause,
                    })
                    .filter(|s| s.from < s.to)
                    .collect();
                spans.sort_by_key(|s| s.from);
                perfy_wire::ui::SeriesNotRead { spans, left_out: 0 }
            })
            .collect()
    }

    pub fn trace(&self) -> &Trace {
        &self.trace
    }

    /// The first and last tick served.
    pub fn span(&self) -> Option<(Timestamp, Timestamp)> {
        let first = self.trace.frames.first()?.tick;
        let last = self.past().last()?.tick;
        Some((first, last))
    }

    fn past(&self) -> impl Iterator<Item = &GroupFrame> {
        self.trace.frames.iter().filter(|f| f.tick <= self.now)
    }

    fn period_of(&self, group: GroupId) -> i64 {
        self.trace
            .header
            .group(group)
            .map_or(1_000_000, |g| g.grid.period_micros())
    }

    fn require(&self) -> Result<(), SourceError> {
        if self.connected {
            Ok(())
        } else {
            Err(SourceError::new(ErrorKind::Closed, "not connected"))
        }
    }

    fn sources(&self) -> BTreeSet<String> {
        self.trace
            .header
            .series
            .iter()
            .map(|s| s.desc.key.source.as_str().to_owned())
            .collect()
    }

    fn samples(&self) -> u64 {
        self.past()
            .map(|f| u64::try_from(f.samples.len()).unwrap_or(0))
            .sum()
    }

    /// The tier of `id` over `[from, to)` in `px` columns (the store's rule, [`tier_for_span`]).
    fn tier_of(&self, id: SeriesId, from: Timestamp, to: Timestamp, px: u16) -> Tier {
        let period = self
            .trace
            .header
            .series(id)
            .map_or(1_000_000, |s| self.period_of(s.group));
        tier_for_span(period, to.micros_since(from), u32::from(px))
    }

    /// The valid samples of `id` in `[from, to)`, in time order.
    fn samples_of(&self, id: SeriesId, from: Timestamp, to: Timestamp) -> Vec<(Timestamp, f64)> {
        let group = self.trace.header.series(id).map(|s| s.group);
        self.past()
            .filter(|f| Some(f.group) == group && f.tick >= from && f.tick < to)
            .filter_map(|f| {
                f.samples
                    .iter()
                    .find(|(sid, _)| *sid == id)
                    .and_then(|(_, s)| s.value)
                    .map(|v| (f.tick, v))
            })
            .collect()
    }

    /// The items of `tier` (storage.md §11): a raw sample is an item with four equal values at its tick; a rollup
    /// bucket is an item with its min, max and mean (as first and last) at its start, or at `from` for a partial
    /// first bucket. Also returns the step between two items without a gap.
    fn items(
        &self,
        id: SeriesId,
        from: Timestamp,
        to: Timestamp,
        tier: Tier,
    ) -> (Vec<(Timestamp, Column)>, i64) {
        let samples = self.samples_of(id, from, to);
        let column = |first: f64, min: f64, max: f64, last: f64| Column {
            index: 0,
            first: first as f32,
            min: min as f32,
            max: max as f32,
            last: last as f32,
        };
        let Some(bucket) = bucket_us(tier) else {
            let period = self
                .trace
                .header
                .series(id)
                .map_or(1_000_000, |s| self.period_of(s.group));
            let items = samples
                .into_iter()
                .map(|(t, v)| (t, column(v, v, v, v)))
                .collect();
            return (items, period);
        };
        let mut buckets: BTreeMap<i64, (f64, f64, f64, u32)> = BTreeMap::new();
        for (t, v) in samples {
            let start = t.micros().div_euclid(bucket) * bucket;
            let b = buckets
                .entry(start)
                .or_insert((f64::INFINITY, f64::NEG_INFINITY, 0.0, 0));
            *b = (b.0.min(v), b.1.max(v), b.2 + v, b.3 + 1);
        }
        let items = buckets
            .into_iter()
            .map(|(start, (min, max, sum, n))| {
                let mean = sum / f64::from(n);
                let at = Timestamp::from_micros(start).max(from);
                (at, column(mean, min, max, mean))
            })
            .collect();
        (items, bucket)
    }

    fn envelope(&self, id: SeriesId, from: Timestamp, to: Timestamp, px: u16) -> SeriesEnvelope {
        let tier = self.tier_of(id, from, to, px);
        let span = i128::from(to.micros()) - i128::from(from.micros());
        let mut columns: BTreeMap<u16, Column> = BTreeMap::new();
        let mut gaps = Vec::new();
        let (items, step) = self.items(id, from, to, tier);
        let mut previous: Option<Timestamp> = None;
        for (t, item) in items {
            let offset = i128::from(t.micros()) - i128::from(from.micros());
            if offset < 0 || offset >= span {
                continue;
            }
            if let Some(p) = previous
                && t.micros_since(p) > 2 * step
                && gaps.len() < MAX_GAPS
            {
                gaps.push(Gap {
                    from: p.checked_add_micros(step).unwrap_or(p),
                    to: t,
                    reason: GapReason::Unknown,
                });
            }
            previous = Some(t);
            let index = u16::try_from(offset * i128::from(px) / span).unwrap_or(px - 1);
            columns
                .entry(index)
                .and_modify(|c| {
                    c.min = c.min.min(item.min);
                    c.max = c.max.max(item.max);
                    c.last = item.last;
                })
                .or_insert(Column { index, ..item });
        }
        // The gaps added to the series stand for the store's answer over their time, which sends a gap in parts that
        // touch and never one gap over another (item 311): a hole of the trace that they cover together gives no gap
        // of its own.
        let mut added: Vec<Gap> = self
            .extra_gaps
            .iter()
            .filter(|(gid, _)| *gid == id)
            .map(|(_, gap)| *gap)
            .collect();
        added.sort_by_key(|g| g.from);
        gaps.retain(|g| !covered(&added, g.from, g.to));
        for gap in added {
            if gap.to > from && gap.from < to && gaps.len() < MAX_GAPS {
                gaps.push(gap);
            }
        }
        gaps.sort_by_key(|g| g.from);
        SeriesEnvelope {
            id,
            columns: columns.into_values().collect(),
            gaps,
        }
    }
}

/// Whether `gaps` (sorted by start) cover `[from, to]` together.
fn covered(gaps: &[Gap], from: Timestamp, to: Timestamp) -> bool {
    let mut reached = from;
    for g in gaps {
        if g.from > reached {
            break;
        }
        reached = reached.max(g.to);
    }
    reached >= to
}

/// Input points per pixel column above which the store reads a coarser tier (`perfy_store::query::MAX_POINTS_PER_PX`).
pub const MAX_POINTS_PER_PX: i64 = 50;

/// The bucket of a rollup tier, in µs; `None` for raw samples.
pub fn bucket_us(tier: Tier) -> Option<i64> {
    match tier {
        Tier::Raw => None,
        Tier::Minute => Some(60_000_000),
        Tier::Hour => Some(3_600_000_000),
    }
}

/// The store's tier rule (storage.md §11, `perfy_store::query::tier_for_span`): the finest tier whose input points
/// over the range (span / sampling period for raw, span / 60 s for 1-minute rollups, span / 3600 s for 1-hour
/// rollups) are at most [`MAX_POINTS_PER_PX`] per pixel column. The trace has no retention, so no tier is replaced
/// by a coarser one.
pub fn tier_for_span(period_us: i64, span_us: i64, px: u32) -> Tier {
    let budget = MAX_POINTS_PER_PX.saturating_mul(i64::from(px));
    let points = |step: i64| span_us / step.max(1);
    if points(period_us) <= budget {
        Tier::Raw
    } else if points(60_000_000) <= budget {
        Tier::Minute
    } else {
        Tier::Hour
    }
}

impl DataSource for TraceSource {
    fn describe(&self) -> String {
        // The trace header note is internal (track and commit names): it is not shown.
        "recorded trace".to_owned()
    }

    fn connect(&mut self) -> Result<HelloAck, SourceError> {
        self.connected = true;
        self.pushes.clear();
        Ok(HelloAck {
            proto_version: self.protocol,
            build_id: perfy_ipc::client::build_id(),
        })
    }

    fn disconnect(&mut self) {
        self.connected = false;
        self.pushes.clear();
    }

    fn status(&mut self) -> Result<StatusReply, SourceError> {
        self.require()?;
        Ok(self.status.clone().unwrap_or_else(|| StatusReply {
            state: ServiceState::Running,
            config_error: false,
            no_agent_in_session: false,
            sources: self
                .sources()
                .into_iter()
                .filter_map(|s| {
                    Some(SourceEntry {
                        source: perfy_model::identity::SourceName::new(&s).ok()?,
                        status: SourceStatus::Ok,
                    })
                })
                .collect(),
        }))
    }

    fn diagnostics(&mut self) -> Result<DiagnosticsReply, SourceError> {
        self.require()?;
        let status = self.status()?;
        let span_us = self
            .span()
            .map_or(0, |(a, b)| b.micros_since(a).max(0).unsigned_abs());
        let samples = self.samples();
        let providers = status
            .sources
            .iter()
            .map(|e| ProviderDiag {
                source: e.source.clone(),
                status: e.status.clone(),
                samples: self
                    .past()
                    .flat_map(|f| f.samples.iter())
                    .filter(|(id, _)| {
                        self.trace
                            .header
                            .series(*id)
                            .is_some_and(|s| s.desc.key.source == e.source)
                    })
                    .count() as u64,
                cpu_time_us: 0,
            })
            .collect();
        Ok(DiagnosticsReply {
            proto_version: perfy_wire::ui::PROTO_VERSION,
            build_id: perfy_ipc::client::build_id(),
            uptime_us: span_us,
            last_stage_commit: None,
            // A trace is not a database: no storage figures (shown as a dash).
            db_bytes: 0,
            wal_bytes: 0,
            quick_check: QuickCheck::NotRun,
            providers,
            process_cpu_time_us: 0,
            working_set_bytes: 0,
            private_bytes: 0,
            stored_samples: samples,
            stored_sample_bytes: 0,
        })
    }

    fn catalog(&mut self, epoch: u64) -> Result<CatalogReply, SourceError> {
        self.require()?;
        let current = u64::try_from(self.trace.header.series.len()).unwrap_or(u64::MAX);
        if epoch == current {
            return Ok(CatalogReply::Unchanged { epoch });
        }
        Ok(CatalogReply::Full {
            epoch: current,
            series: self
                .trace
                .header
                .series
                .iter()
                .map(|s| CatalogEntry {
                    id: s.id,
                    desc: s.desc.clone(),
                })
                .collect(),
        })
    }

    fn inventory(&mut self) -> Result<Option<InventorySnapshot>, SourceError> {
        self.require()?;
        Ok(self.inventory.clone())
    }

    fn query_series(&mut self, query: &SeriesQuery) -> Result<SeriesData, SourceError> {
        self.require()?;
        if query.from >= query.to || query.px == 0 || query.px > MAX_QUERY_PX {
            return Err(SourceError::new(
                ErrorKind::Server,
                "bad request: empty range or width",
            ));
        }
        let mut series = Vec::with_capacity(query.ids.len());
        // The reply's tier is the coarsest of its series' tiers, as the collector reports it.
        let mut tier = Tier::Raw;
        for id in &query.ids {
            if self.trace.header.series(*id).is_none() {
                return Err(SourceError::new(
                    ErrorKind::Server,
                    &format!("unknown series {}", id.0),
                ));
            }
            let t = self.tier_of(*id, query.from, query.to, query.px);
            if (t as u8) > (tier as u8) {
                tier = t;
            }
            series.push(self.envelope(*id, query.from, query.to, query.px));
        }
        Ok(SeriesData { tier, series })
    }

    /// Item 585: [`DataSource::query_series`] with the spans added with [`TraceSource::with_series_not_read`].
    fn query_series_not_read(
        &mut self,
        query: &SeriesQuery,
    ) -> Result<perfy_wire::ui::SeriesDataNotRead, SourceError> {
        let data = self.query_series(query)?;
        Ok(perfy_wire::ui::SeriesDataNotRead {
            data,
            not_read: perfy_wire::ui::ChartNotRead {
                from: query.from,
                to: query.to,
                series: self.not_read_of(query),
            },
        })
    }

    /// The envelopes of [`DataSource::query_series`] with the mean of each column: the mean of the items in it (raw
    /// samples, or rollup means), kept within the column's extremes; and, as protocol 6 does, each column's count of
    /// samples with the series' period.
    fn query_series_means(
        &mut self,
        query: &SeriesQuery,
    ) -> Result<(SeriesData, super::ColumnMeans), SourceError> {
        use perfy_wire::ui::{MeanColumn, MeanEnvelope, SampleCounts, SeriesMeans};
        let data = self.query_series(query)?;
        let span = i128::from(query.to.micros()) - i128::from(query.from.micros());
        let column_of = |t: Timestamp| {
            let offset = i128::from(t.micros()) - i128::from(query.from.micros());
            (offset >= 0 && offset < span).then(|| {
                u16::try_from(offset * i128::from(query.px) / span).unwrap_or(query.px - 1)
            })
        };
        let mut counts = Vec::with_capacity(data.series.len());
        let series = data
            .series
            .into_iter()
            .map(|env| {
                let tier = self.tier_of(env.id, query.from, query.to, query.px);
                let (items, _) = self.items(env.id, query.from, query.to, tier);
                let mut sums: BTreeMap<u16, (f64, u32)> = BTreeMap::new();
                for (t, item) in items {
                    let Some(index) = column_of(t) else {
                        continue;
                    };
                    let s = sums.entry(index).or_insert((0.0, 0));
                    *s = (s.0 + f64::from(item.last), s.1 + 1);
                }
                let mut samples: BTreeMap<u16, u32> = BTreeMap::new();
                for (t, _) in self.samples_of(env.id, query.from, query.to) {
                    if let Some(index) = column_of(t) {
                        let n = samples.entry(index).or_insert(0);
                        *n = n.saturating_add(1);
                    }
                }
                let period = self
                    .trace
                    .header
                    .series(env.id)
                    .map_or(1_000_000, |s| self.period_of(s.group));
                counts.push(SampleCounts {
                    period_us: u64::try_from(period).unwrap_or(1).max(1),
                    samples: env
                        .columns
                        .iter()
                        .map(|c| samples.get(&c.index).copied().unwrap_or(1).max(1))
                        .collect(),
                });
                let columns = env
                    .columns
                    .iter()
                    .map(|c| {
                        let mean = sums
                            .get(&c.index)
                            .filter(|(_, n)| *n > 0)
                            .map_or(c.last, |(sum, n)| (sum / f64::from(*n)) as f32);
                        // A column of absurd samples can have min above max (or NaN): `f32::clamp` panics on
                        // that, so the mean is kept as it is (AGENTS.md section 15).
                        let mean = if c.min <= c.max {
                            mean.clamp(c.min, c.max)
                        } else {
                            mean
                        };
                        MeanColumn { column: *c, mean }
                    })
                    .collect();
                MeanEnvelope {
                    id: env.id,
                    columns,
                    gaps: env.gaps,
                }
            })
            .collect();
        let (data, means) = SeriesMeans {
            tier: data.tier,
            series,
        }
        .split();
        Ok((
            data,
            super::ColumnMeans {
                means,
                counts: Some(counts),
                not_read: self.not_read_of(query),
            },
        ))
    }

    fn subscribe(&mut self, selection: SeriesSelection) -> Result<u64, SourceError> {
        self.require()?;
        let sub = self.next_sub;
        self.next_sub += 1;
        let from = self.replay_from(|id| match &selection {
            SeriesSelection::All => true,
            SeriesSelection::Ids(ids) => ids.contains(&id),
        });
        let frames: Vec<GroupFrame> = self
            .past()
            .filter(|f| from.get(&f.group).is_none_or(|from| f.tick >= *from))
            .map(|f| match &selection {
                SeriesSelection::All => f.clone(),
                SeriesSelection::Ids(ids) => GroupFrame {
                    group: f.group,
                    tick: f.tick,
                    samples: f
                        .samples
                        .iter()
                        .filter(|(id, _)| ids.contains(id))
                        .copied()
                        .collect(),
                },
            })
            .filter(|f| !f.samples.is_empty())
            .collect();
        self.pushes.extend(frames.into_iter().map(|f| (sub, f)));
        Ok(sub)
    }

    fn next_push(&mut self, _timeout: Duration) -> Result<Option<(u64, Push)>, SourceError> {
        self.require()?;
        Ok(self
            .pushes
            .pop_front()
            .map(|(sub, f)| (sub, Push::Frame(f))))
    }

    fn advice(
        &mut self,
        _at: Option<Timestamp>,
    ) -> Result<perfy_wire::advice::AdviceReply, SourceError> {
        self.require()?;
        self.advice
            .clone()
            .ok_or_else(|| SourceError::new(ErrorKind::Server, "a recorded trace has no advice"))
    }

    fn compare(
        &mut self,
        _request: &perfy_wire::advice::CompareRequest,
    ) -> Result<perfy_wire::advice::CompareReply, SourceError> {
        self.require()?;
        self.comparison.clone().ok_or_else(|| {
            SourceError::new(ErrorKind::Server, "a recorded trace has no comparison")
        })
    }

    fn timeline(
        &mut self,
        _request: &perfy_wire::timeline::TimelineRequest,
    ) -> Result<perfy_wire::timeline::TimelineReply, SourceError> {
        self.require()?;
        self.timeline.clone().ok_or_else(|| {
            SourceError::new(
                ErrorKind::Unsupported,
                "a recorded trace has no bottleneck data",
            )
        })
    }

    fn timeline_not_read(
        &mut self,
        request: &perfy_wire::timeline::TimelineRequest,
    ) -> Result<perfy_wire::timeline::TimelineNotRead, SourceError> {
        let reply = self.timeline(request)?;
        Ok(perfy_wire::timeline::TimelineNotRead {
            reply,
            not_read: self.not_read.clone(),
            not_read_left_out: self.not_read_left_out,
        })
    }

    fn sessions(
        &mut self,
        _request: &perfy_wire::sessions::SessionsRequest,
    ) -> Result<perfy_wire::sessions::SessionsReply, SourceError> {
        self.require()?;
        self.sessions.clone().ok_or_else(|| {
            SourceError::new(ErrorKind::Unsupported, "a recorded trace has no sessions")
        })
    }

    fn explain(
        &mut self,
        at: Timestamp,
    ) -> Result<perfy_wire::timeline::ExplainReply, SourceError> {
        self.require()?;
        let lines = self.explain.clone().ok_or_else(|| {
            SourceError::new(
                ErrorKind::Unsupported,
                "a recorded trace has no classifier trace",
            )
        })?;
        Ok(perfy_wire::timeline::ExplainReply {
            at,
            from: at.checked_add_micros(-300_000_000).unwrap_or(at),
            lines,
        })
    }

    fn health(&mut self) -> Result<perfy_wire::health::HealthReply, SourceError> {
        self.require()?;
        self.health.ok_or_else(|| {
            SourceError::new(ErrorKind::Unsupported, "a recorded trace has no health")
        })
    }

    fn settings(&mut self) -> Result<perfy_wire::settings::SettingsReply, SourceError> {
        self.settings_answer(perfy_wire::ui::Request::Settings)
    }

    fn history_span(&mut self) -> Result<perfy_wire::settings::HistorySpan, SourceError> {
        self.require()?;
        match self.history_span {
            Some(span) if self.protocol >= 8 => Ok(span),
            _ => Err(SourceError::new(
                ErrorKind::Unsupported,
                "a recorded trace has no history span",
            )),
        }
    }

    fn records(
        &mut self,
        query: &perfy_wire::records::RecordsQuery,
    ) -> Result<perfy_wire::records::Records, SourceError> {
        self.require()?;
        if let Ok(mut asked) = self.records_asked.lock() {
            asked.push(query.clone());
        }
        let none = perfy_wire::records::GroupRecord {
            since: None,
            record: None,
        };
        match &self.records {
            Some(records) if self.protocol >= 9 => Ok(perfy_wire::records::Records {
                groups: query
                    .groups
                    .iter()
                    .map(|g| {
                        records
                            .iter()
                            .find(|(c, _)| *c == g.component)
                            .map_or(none, |(_, r)| *r)
                    })
                    .collect(),
            }),
            _ => Err(SourceError::new(
                ErrorKind::Unsupported,
                "a recorded trace has no records",
            )),
        }
    }

    fn set_retention(
        &mut self,
        choice: perfy_model::retention::Choice,
    ) -> Result<perfy_wire::settings::SettingsReply, SourceError> {
        self.settings_answer(perfy_wire::ui::Request::SetRetention { choice })
    }

    fn set_recording(
        &mut self,
        on: bool,
    ) -> Result<perfy_wire::settings::SettingsReply, SourceError> {
        self.settings_answer(perfy_wire::ui::Request::SetRecording { on })
    }

    fn top_processes(&mut self) -> Result<Option<TopProcesses>, SourceError> {
        self.require()?;
        if self.no_process_message {
            return Err(SourceError::new(
                ErrorKind::Unsupported,
                "TopProcesses is not part of the UI pipe protocol",
            ));
        }
        let now = self.now;
        Ok(self
            .trace
            .processes
            .iter()
            .rev()
            .find(|p| p.tick <= now)
            .map(|p| TopProcesses {
                section: p.clone(),
                interval_us: self.period_of(p.group),
            }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const E2E: &[u8] =
        include_bytes!("../../../../../tests/fixtures/traces/e2e-native-20261004.ptrace");

    fn source() -> TraceSource {
        let mut s = TraceSource::from_bytes(E2E).expect("the committed trace reads");
        s.connect().expect("connects");
        s
    }

    #[test]
    fn the_catalogue_is_the_trace_series_list() {
        let mut s = source();
        let CatalogReply::Full { epoch, series } = s.catalog(0).expect("catalog") else {
            panic!("full catalogue expected")
        };
        assert_eq!(series.len(), 18);
        assert!(matches!(
            s.catalog(epoch),
            Ok(CatalogReply::Unchanged { .. })
        ));
    }

    #[test]
    fn subscribing_pushes_every_frame_in_order() {
        let mut s = source();
        let sub = s.subscribe(SeriesSelection::All).expect("subscribe");
        let mut ticks = Vec::new();
        while let Some((id, Push::Frame(f))) = s.next_push(Duration::ZERO).expect("push") {
            assert_eq!(id, sub);
            ticks.push((f.tick, f.group));
        }
        assert_eq!(ticks.len(), s.trace().frames.len());
        assert!(ticks.windows(2).all(|w| w[0] < w[1]));
    }

    /// The scenario of [`minutes_long`], to build.
    fn minutes_long_scenario(minutes: u32) -> perfy_replay::scenario::ScenarioBuilder {
        use perfy_model::identity::EntityKey;
        use perfy_model::metrics::desc;
        use perfy_replay::scenario::{ScenarioBuilder, Signal};
        let mut b = ScenarioBuilder::new(
            "live_span",
            "a trace longer than the live span",
            Timestamp::from_secs(1_791_111_600),
            minutes * 60,
        )
        .expect("scenario");
        b.group(GroupId(1), 1_000_000).expect("group");
        b.group(GroupId(2), 5_000_000).expect("group");
        let busy = desc("cpu.busy", EntityKey::cpu_package(0), "pdh-cpu").expect("catalogued");
        b.series(GroupId(1), busy, Signal::constant(0.4).jitter(0.1))
            .expect("series");
        let disk = EntityKey::disk("Drive", "S1").expect("key");
        let reads = desc("disk.read.bytes", disk, "pdh").expect("catalogued");
        b.series(GroupId(2), reads, Signal::constant(2e6).jitter(1e6))
            .expect("series");
        b
    }

    /// A trace of `minutes` minutes from a whole hour: a package's load in a 1 s group and a drive's reads in a 5 s
    /// group, both with jitter.
    fn minutes_long(minutes: u32) -> Trace {
        minutes_long_scenario(minutes).build().expect("trace")
    }

    /// The frames a subscription of `selection` to `s` pushes, in order.
    fn replayed_of(mut s: TraceSource, selection: SeriesSelection) -> Vec<GroupFrame> {
        s.connect().expect("connects");
        s.subscribe(selection).expect("subscribe");
        let mut frames = Vec::new();
        while let Some((_, Push::Frame(f))) = s.next_push(Duration::ZERO).expect("push") {
            frames.push(f);
        }
        frames
    }

    /// The frames a subscription to all of `s` pushes, in order.
    fn replayed(s: TraceSource) -> Vec<GroupFrame> {
        replayed_of(s, SeriesSelection::All)
    }

    /// The id of the series `metric` of `trace`.
    fn series_of(trace: &Trace, metric: &str) -> SeriesId {
        trace
            .header
            .series
            .iter()
            .find(|s| s.desc.key.metric.as_str() == metric)
            .expect("the series")
            .id
    }

    /// A series in every frame of its group ([`with_sparse_series`]).
    const EVERY_TICK: (i64, i64) = (1, 0);

    /// A 20-minute [`minutes_long`] with two more series in the 1 s group, the memory in use and the committed memory,
    /// each kept as its `(every_s, last_s)` says: only every `every_s` seconds counted back from `last_s` seconds
    /// before the last tick, and in no frame after that. A source written once per reading (DEC-223) has an `every_s`
    /// above 1, one that stopped a `last_s` above 0. Returns the trace and the memory in use's series.
    fn with_sparse_series(used: (i64, i64), committed: (i64, i64)) -> (Trace, SeriesId) {
        use perfy_model::identity::EntityKey;
        use perfy_model::metrics::desc;
        use perfy_replay::scenario::Signal;
        let mut b = minutes_long_scenario(20);
        for metric in ["mem.used", "mem.commit"] {
            let d = desc(metric, EntityKey::memory(), "pdh-mem").expect("catalogued");
            b.series(GroupId(1), d, Signal::constant(8e9).jitter(1e9))
                .expect("series");
        }
        let mut trace = b.build().expect("trace");
        let last = trace.frames.last().expect("frames").tick;
        for (metric, (every_s, last_s)) in [("mem.used", used), ("mem.commit", committed)] {
            let id = series_of(&trace, metric);
            let end = last
                .checked_add_micros(-last_s * 1_000_000)
                .expect("in range");
            for f in &mut trace.frames {
                let back = end.micros_since(f.tick);
                if back < 0 || back % (every_s * 1_000_000) != 0 {
                    f.samples.retain(|(s, _)| *s != id);
                }
            }
        }
        let used = series_of(&trace, "mem.used");
        (trace, used)
    }

    /// The window's model after the frames of a subscription of `selection` to `source`.
    fn fed(source: TraceSource, selection: SeriesSelection) -> crate::ui::model::Model {
        let mut model = crate::ui::model::Model::default();
        for f in replayed_of(source, selection) {
            model.apply(crate::ui::source::Event::Frame(f));
        }
        model
    }

    /// Asserts that the window holds the same latest tick and live series (rings, latest values, periods) after the
    /// live span's replay of `trace` as after the whole replay; a failure names each series that differs.
    fn assert_the_whole_replays_live(trace: &Trace, selection: SeriesSelection) {
        use crate::ui::model::Live;
        let span = fed(
            TraceSource::new(trace.clone()).with_live_span(),
            selection.clone(),
        );
        let whole = fed(TraceSource::new(trace.clone()), selection);
        let brief = |l: Option<&Live>| {
            l.map_or("none".to_owned(), |l| {
                format!(
                    "{} ring samples from {:?}, last {:?}, period {:?}",
                    l.ring.len(),
                    l.ring.front().map(|(t, _)| *t),
                    l.last.map(|(t, _, _)| t.micros()),
                    l.period_us
                )
            })
        };
        let ids: BTreeSet<&SeriesId> = whole.live.keys().chain(span.live.keys()).collect();
        let mut differ: Vec<String> = ids
            .into_iter()
            .filter(|id| format!("{:?}", span.live.get(id)) != format!("{:?}", whole.live.get(id)))
            .map(|id| {
                format!(
                    "{id:?}: {} (whole replay: {})",
                    brief(span.live.get(id)),
                    brief(whole.live.get(id))
                )
            })
            .collect();
        if span.latest_tick != whole.latest_tick {
            differ.push(format!(
                "latest tick {:?} (whole replay: {:?})",
                span.latest_tick, whole.latest_tick
            ));
        }
        assert_eq!(differ, Vec::<String>::new());
    }

    /// Item 510: with the live span, a subscription replays the frames of each group from 15 minutes before the oldest
    /// of its series' newest samples served, that boundary included: the 5 s group's frame 904 s before the 1 s group's
    /// newest one too, and the 1 s group's frames from 15 minutes before the last sample of the memory in use, which
    /// stops 30 s before the end. "Now" ends what is served.
    #[test]
    fn the_live_span_replays_the_last_15_minutes_of_each_group() {
        let (trace, _) = with_sparse_series((1, 30), EVERY_TICK);
        let last = trace.frames.last().expect("frames").tick;
        for now in [
            last,
            last.checked_add_micros(-150_500_000).expect("in range"),
        ] {
            let served: Vec<&GroupFrame> = trace.frames.iter().filter(|f| f.tick <= now).collect();
            let from = |group: GroupId| {
                let mut newest: BTreeMap<SeriesId, Timestamp> = BTreeMap::new();
                for f in served.iter().filter(|f| f.group == group) {
                    for (id, _) in &f.samples {
                        let t = newest.entry(*id).or_insert(f.tick);
                        *t = (*t).max(f.tick);
                    }
                }
                let oldest = newest.into_values().min();
                oldest.and_then(|t| t.checked_add_micros(-LIVE_SPAN_US))
            };
            let expected: Vec<(Timestamp, GroupId)> = served
                .iter()
                .filter(|f| from(f.group).is_some_and(|from| f.tick >= from))
                .map(|f| (f.tick, f.group))
                .collect();
            let got: Vec<(Timestamp, GroupId)> = replayed(
                TraceSource::new(trace.clone())
                    .with_now(now)
                    .with_live_span(),
            )
            .iter()
            .map(|f| (f.tick, f.group))
            .collect();
            assert_eq!(got, expected, "now {}", now.micros());
        }
    }

    /// Item 510: the window fed the live span's replay of a trace longer than 15 minutes, every series in every frame
    /// of its group, holds the latest tick, rings, latest values and periods of the whole replay.
    #[test]
    fn the_live_span_leaves_the_window_the_series_of_the_whole_replay() {
        assert_the_whole_replays_live(&minutes_long(20), SeriesSelection::All);
    }

    /// BC-3398: a series whose source stopped 60 s before its group's newest frame keeps the 15 minutes before its own
    /// last sample, as after the whole replay (the group's newest frame as the bound left it 14 minutes).
    #[test]
    fn the_live_span_keeps_15_minutes_of_a_series_that_stopped_before_its_group() {
        let (trace, _) = with_sparse_series((1, 60), EVERY_TICK);
        assert_the_whole_replays_live(&trace, SeriesSelection::All);
    }

    /// BC-3398: a series written every 2 s in a 1 s group (DEC-223), its last sample 1 s before its group's newest
    /// frame, keeps the 15 minutes before its own last sample (451 samples; the group's bound left 450).
    #[test]
    fn the_live_span_keeps_15_minutes_of_a_series_written_once_per_reading() {
        let (trace, _) = with_sparse_series((2, 1), EVERY_TICK);
        assert_the_whole_replays_live(&trace, SeriesSelection::All);
    }

    /// BC-3398: two series written in turn every 2 s in a 1 s group, so that each frame holds as many series as the one
    /// before but not the same: each keeps the 15 minutes before its own last sample (`replay_from` compares the
    /// frames' series by their ids, not by their number).
    #[test]
    fn the_live_span_keeps_15_minutes_of_two_series_written_in_turn() {
        let (trace, _) = with_sparse_series((2, 1), (2, 0));
        assert_the_whole_replays_live(&trace, SeriesSelection::All);
    }

    /// BC-3398: a series written once a minute, its last sample 59 s before its group's newest frame, keeps the 16
    /// samples of the 15 minutes before it (the group's bound left 15) and its period from 9 intervals.
    #[test]
    fn the_live_span_keeps_15_minutes_of_a_series_written_once_a_minute() {
        let (trace, _) = with_sparse_series((60, 59), EVERY_TICK);
        assert_the_whole_replays_live(&trace, SeriesSelection::All);
    }

    /// BC-3398: a subscription to some series bounds each group by the series it selects: the series that stopped
    /// 60 s before its group's newest frame keeps its 15 minutes when it is the only one asked for.
    #[test]
    fn the_live_span_keeps_15_minutes_of_each_selected_series() {
        let (trace, stopped) = with_sparse_series((1, 60), EVERY_TICK);
        assert_the_whole_replays_live(&trace, SeriesSelection::Ids(vec![stopped]));
    }

    /// UIF-63 (BC-139): the source answered the raw tier for every range; the store's rule picks rollups.
    #[test]
    fn the_tier_follows_the_store_rule() {
        let day = 86_400_000_000;
        assert_eq!(tier_for_span(1_000_000, 7 * day, 1024), Tier::Minute);
        assert_eq!(tier_for_span(1_000_000, 3_600_000_000, 800), Tier::Raw);
        assert_eq!(tier_for_span(1_000_000, 60 * day, 800), Tier::Hour);
        // The store's documented thresholds for 1 Hz in 1920 columns: raw up to 26.7 h.
        assert_eq!(tier_for_span(1_000_000, 96_000_000_000, 1920), Tier::Raw);
        assert_eq!(tier_for_span(1_000_000, 96_001_000_000, 1920), Tier::Minute);
    }

    /// A query over one minute in one column reads the 1-minute rollup: first = last = the mean of the minute.
    #[test]
    fn rollup_columns_carry_the_bucket_mean_as_first_and_last() {
        let mut s = source();
        let (first, _) = s.span().expect("frames");
        let id = s.trace().header.series[0].id;
        let from = Timestamp::from_micros((first.micros() / 60_000_000 + 1) * 60_000_000);
        let to = from.checked_add_micros(60_000_000).expect("in range");
        let values: Vec<f64> = s.samples_of(id, from, to).iter().map(|(_, v)| *v).collect();
        assert!(values.len() > 50, "{} samples", values.len());
        let data = s
            .query_series(&SeriesQuery {
                ids: vec![id],
                from,
                to,
                px: 1,
            })
            .expect("query");
        assert_eq!(data.tier, Tier::Minute);
        let c = data.series[0].columns[0];
        let mean = values.iter().sum::<f64>() / values.len() as f64;
        assert_eq!((c.first, c.last), (mean as f32, mean as f32));
        let min = values.iter().copied().fold(f64::INFINITY, f64::min);
        let max = values.iter().copied().fold(f64::NEG_INFINITY, f64::max);
        assert_eq!((c.min, c.max), (min as f32, max as f32));
    }

    #[test]
    fn envelopes_bound_every_sample_of_their_column() {
        let mut s = source();
        let (first, last) = s.span().expect("frames");
        let id = s.trace().header.series[0].id;
        let to = last.checked_add_micros(1).expect("in range");
        let data = s
            .query_series(&SeriesQuery {
                ids: vec![id],
                from: first,
                to,
                px: 10,
            })
            .expect("query");
        let env = &data.series[0];
        assert!(!env.columns.is_empty() && env.columns.len() <= 10);
        assert!(
            env.columns
                .iter()
                .all(|c| c.min <= c.first.min(c.last) && c.max >= c.first.max(c.last))
        );
        assert!(env.columns.windows(2).all(|w| w[0].index < w[1].index));
    }

    #[test]
    fn a_missing_stretch_is_a_gap_and_injected_gaps_keep_their_cause() {
        let mut s = source();
        let (first, last) = s.span().expect("frames");
        let id = s.trace().header.series[0].id;
        let cut_from = first.checked_add_micros(20_000_000).expect("in range");
        let cut_to = first.checked_add_micros(40_000_000).expect("in range");
        // Remove 20 s of samples of the first series.
        let mut trace = s.trace().clone();
        for f in &mut trace.frames {
            if f.tick >= cut_from && f.tick < cut_to {
                f.samples.retain(|(sid, _)| *sid != id);
            }
        }
        let gap = Gap {
            from: first,
            to: first.checked_add_micros(5_000_000).expect("in range"),
            reason: GapReason::Suspend,
        };
        s = TraceSource::new(trace).with_gap(id, gap);
        s.connect().expect("connects");
        let data = s
            .query_series(&SeriesQuery {
                ids: vec![id],
                from: first,
                to: last,
                px: 100,
            })
            .expect("query");
        let gaps = &data.series[0].gaps;
        assert_eq!(gaps.len(), 2, "{gaps:?}");
        assert_eq!(gaps[0].reason, GapReason::Suspend);
        assert_eq!(
            (gaps[1].from, gaps[1].to, gaps[1].reason),
            (cut_from, cut_to, GapReason::Unknown)
        );
    }

    /// Item 311: a hole of the trace that the gaps added to its series cover together (the parts the store sends: no
    /// data, a sleep, no data) gives no gap of its own, so the envelope holds the parts alone, as the store answers;
    /// a hole they cover only in part keeps its gap.
    #[test]
    fn a_hole_the_added_gaps_cover_gives_no_gap_of_its_own() {
        let s = source();
        let (first, last) = s.span().expect("frames");
        let id = s.trace().header.series[0].id;
        let at = |secs: i64| {
            first
                .checked_add_micros(secs * 1_000_000)
                .expect("in range")
        };
        // No sample of the first series from 20 s to 40 s and from 60 s to 70 s.
        let mut trace = s.trace().clone();
        for f in &mut trace.frames {
            if (f.tick >= at(20) && f.tick < at(40)) || (f.tick >= at(60) && f.tick < at(70)) {
                f.samples.retain(|(sid, _)| *sid != id);
            }
        }
        let gap = |from: i64, to: i64, reason| Gap {
            from: at(from),
            to: at(to),
            reason,
        };
        let parts = [
            gap(20, 30, GapReason::Unknown),
            gap(30, 32, GapReason::Suspend),
            gap(32, 40, GapReason::Unknown),
            gap(60, 65, GapReason::Suspend),
        ];
        let mut s = parts
            .iter()
            .fold(TraceSource::new(trace), |s, g| s.with_gap(id, *g));
        s.connect().expect("connects");
        let data = s
            .query_series(&SeriesQuery {
                ids: vec![id],
                from: first,
                to: last,
                px: 100,
            })
            .expect("query");
        assert_eq!(
            data.series[0].gaps,
            [
                parts[0],
                parts[1],
                parts[2],
                gap(60, 70, GapReason::Unknown),
                parts[3]
            ]
        );
    }

    #[test]
    fn requests_before_connect_are_refused() {
        let mut s = TraceSource::from_bytes(E2E).expect("reads");
        assert_eq!(s.status().unwrap_err().kind, ErrorKind::Closed);
    }

    #[test]
    fn the_latest_process_rows_come_with_their_interval() {
        let mut s = source();
        let top = s.top_processes().expect("ok").expect("rows");
        assert_eq!(
            top.section.tick,
            s.trace().processes.last().expect("rows").tick
        );
        assert!(top.interval_us > 0);
    }
}
