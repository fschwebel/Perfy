//! Behaviour tests of the Timeline page (ui-review-2026-10-06.md UIR-40) and of the Perfy health section of Sensors
//! & coverage (UIR-34) through AccessKit, in dark and light themes. The committed trace answers the v1 and v2
//! requests; the collector's Timeline, Explain and Health answers come from fixtures that mirror the console host's
//! goldens (`crates/perfy-collector/tests/golden/timeline-*.txt`, `explain-compile.txt`): a build from 00:01:00 to
//! 00:03:00 UTC on 2026-10-04, limited by all CPU cores.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use common::*;
use eframe::egui;
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};
use perfy::ui::app::App;
use perfy::ui::source::trace::TraceSource;
use perfy::ui::source::{DataSource, ErrorKind, SourceError, TopProcesses};
use perfy_model::identity::{EntityKey, SeriesDesc, SeriesId};
use perfy_model::time::Timestamp;
use perfy_wire::advice::{Line, Share};
use perfy_wire::health::{AnalyticsCounters, HealthReply, PageCounts};
use perfy_wire::timeline::{
    EpisodeLine, ExplainReply, LabelState, Name, NameSeconds, SessionLine, TimelinePer,
    TimelineReply, TimelineRequest, TimelineRun,
};
use perfy_wire::ui::{
    CatalogReply, DiagnosticsReply, HelloAck, InventorySnapshot, Push, SeriesData, SeriesQuery,
    SeriesSelection, StatusReply,
};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// 2026-10-04T00:00:00Z.
const T0: i64 = 1_791_072_000;

fn t(s: i64) -> Timestamp {
    Timestamp::from_secs(T0 + s)
}

fn name(text: &str) -> Name {
    Name::cut(text).expect("a name")
}

#[allow(clippy::too_many_arguments)]
fn run(
    from: i64,
    to: i64,
    state: LabelState,
    limiter: Option<&str>,
    workload: Option<u8>,
    confidence: f32,
    reason: Option<&str>,
) -> TimelineRun {
    TimelineRun {
        from: t(from),
        to: t(to),
        seconds: u32::try_from(to - from).expect("short"),
        state,
        limiter: limiter.map(name),
        also_on: Vec::new(),
        workload,
        confidence: Some(confidence),
        reason: reason.map(name),
        tags: Vec::new(),
    }
}

fn cl() -> Vec<Share> {
    vec![Share {
        name: Line::cut("cl.exe"),
        share: 0.27,
    }]
}

/// The episodes and the session of the console host's goldens.
fn with_episodes(runs: Vec<TimelineRun>, per: TimelinePer) -> TimelineReply {
    TimelineReply {
        from: t(0),
        to: t(240),
        per,
        workload: None,
        runs,
        runs_left_out: 0,
        episodes: vec![EpisodeLine {
            start: t(60),
            end: t(180),
            resource: name("CPU_ALL"),
            sustained: true,
            confidence: 0.79,
            workload: Some(3),
            tags: Vec::new(),
            top: cl(),
        }],
        episodes_left_out: 0,
        sessions: vec![SessionLine {
            start: t(60),
            end: t(180),
            workload: 3,
            seconds: 120,
            limiters: vec![NameSeconds {
                name: name("CPU_ALL"),
                seconds: 116,
            }],
            top: cl(),
            fps_p50: None,
            fps_p1: None,
        }],
        sessions_left_out: 0,
        events: Vec::new(),
        notes: Vec::new(),
    }
}

/// `timeline-seconds.txt`: idle, 4 s unconstrained, 116 s CPU limited, idle.
fn seconds() -> TimelineReply {
    with_episodes(
        vec![
            run(0, 60, LabelState::Idle, None, None, 0.75, None),
            run(60, 64, LabelState::Unconstrained, None, Some(3), 0.70, None),
            run(
                64,
                180,
                LabelState::Limited,
                Some("CPU_ALL"),
                Some(3),
                0.80,
                Some("DOMINANT_MAX"),
            ),
            run(180, 240, LabelState::Idle, None, None, 0.75, None),
        ],
        TimelinePer::Second,
    )
}

/// `timeline-minutes.txt`: the main label of each minute, consecutive equal minutes in one run.
fn minutes() -> TimelineReply {
    let mut limited = run(
        60,
        180,
        LabelState::Limited,
        Some("CPU_ALL"),
        Some(3),
        0.795,
        None,
    );
    limited.seconds = 120;
    with_episodes(
        vec![
            run(0, 60, LabelState::Idle, None, None, 0.75, None),
            limited,
            run(180, 240, LabelState::Idle, None, None, 0.75, None),
        ],
        TimelinePer::Minute,
    )
}

/// The first lines of `explain-compile.txt`.
fn explain_lines() -> Vec<Line> {
    [
        "explain 2026-10-04T00:02:30Z (recomputed from the stored data since 2026-10-03T23:57:30Z; 150 s of warm-up)",
        "second 1791072150 s UTC",
        "state LIMITED, dominant CPU_ALL, reason DOMINANT_MAX, confidence 0.80 (High), workload BUILD",
        "idle gate: ACTIVE",
    ]
    .iter()
    .map(|l| Line((*l).to_owned()))
    .collect()
}

fn health() -> HealthReply {
    HealthReply {
        pages: Some(PageCounts {
            page_size: 4096,
            page_count: 1000,
            freelist_count: 25,
        }),
        analytics: Some(AnalyticsCounters {
            queued: 86_400,
            dropped: 12,
            written: 86_388,
            errors: 0,
            foreground_refused: 3,
            targets_refused: 0,
        }),
        frame_timing: None,
        disk_full: true,
        store_error: false,
    }
}

/// What the collector was asked, shared with the test.
#[derive(Default)]
struct Asked {
    timelines: Vec<TimelineRequest>,
    explains: Vec<Timestamp>,
    health: usize,
    /// The queries of label series (item 282).
    label_queries: Vec<SeriesQuery>,
}

// ---------------------------------------------------------------------------------------------------------------
// The stored record of seconds (item 282): label series in the catalogue and their values.

/// The first id of the label series added to the trace's catalogue.
const LABEL_ID0: u32 = 1_000_000;

/// The discrete GPU's entity of the label fixtures (the PCI ids of `gpu_inventory`).
fn gpu_entity() -> EntityKey {
    EntityKey::gpu(r"PCI\VEN_1002&DEV_7550&SUBSYS_00000000&REV_C0\4&1").expect("key")
}

/// The entity a resource's label series are stored on.
fn entity_of(kind: &str) -> EntityKey {
    match kind {
        "cpu_all" | "cpu_1t" => EntityKey::cpu_package(0),
        "mem" | "commit" | "mem_bw" => EntityKey::memory(),
        "gpu" | "vram" => gpu_entity(),
        // The trace's own drive (its key in the committed trace), so that the label series are of the drive the
        // inventory lists (BC-3041: a second key of the model is another drive).
        "disk" => EntityKey::disk("WDC WD80EAZZ-00BKLB0", "SERIAL-1").expect("key"),
        _ => EntityKey::net("{00000000-0000-0000-0000-000000000001}").expect("key"),
    }
}

const KINDS: [&str; 9] = [
    "cpu_all", "cpu_1t", "mem", "commit", "mem_bw", "gpu", "vram", "disk", "net",
];

/// The label series of the fixtures: the system series, the score and role of each kind, and those of `disks`
/// more disks and of the drives `drives`.
fn label_series(disks: usize, drives: &[EntityKey]) -> Vec<(SeriesId, SeriesDesc)> {
    let mut out: Vec<(String, EntityKey)> = [
        "label.state",
        "label.workload",
        "label.reason",
        "label.confidence",
        "label.headroom",
        "label.tags",
    ]
    .iter()
    .map(|m| ((*m).to_owned(), EntityKey::system()))
    .collect();
    for kind in KINDS {
        out.push((format!("label.score.{kind}"), entity_of(kind)));
        out.push((format!("label.role.{kind}"), entity_of(kind)));
    }
    for d in 0..disks {
        let e = EntityKey::disk("Extra disk", &format!("{d}")).expect("key");
        out.push(("label.score.disk".to_owned(), e.clone()));
        out.push(("label.role.disk".to_owned(), e));
    }
    for e in drives {
        out.push(("label.score.disk".to_owned(), e.clone()));
        out.push(("label.role.disk".to_owned(), e.clone()));
    }
    out.into_iter()
        .enumerate()
        .map(|(i, (m, e))| {
            (
                SeriesId(LABEL_ID0 + u32::try_from(i).expect("few")),
                perfy_model::metrics::desc(&m, e, "analytics").expect("a label series"),
            )
        })
        .collect()
}

/// One stored second: the codes of state, workload and reason, the confidence, headroom and tags, and per kind its
/// score and role (0 off, 1 on, 2 not counted, 3 limiter); `entities` overrides them on one entity (a drive).
#[derive(Clone, Default)]
struct Stored {
    state: f32,
    workload: Option<f32>,
    reason: Option<f32>,
    confidence: f32,
    headroom: Option<f32>,
    tags: f32,
    resources: Vec<(&'static str, f32, f32)>,
    entities: Vec<(EntityKey, f32, f32)>,
}

impl Stored {
    fn value(&self, metric: &str, entity: &EntityKey) -> Option<f32> {
        if let Some((_, s, r)) = self.entities.iter().find(|(e, _, _)| e == entity) {
            if metric.starts_with("label.score.") {
                return Some(*s);
            }
            if metric.starts_with("label.role.") {
                return Some(*r);
            }
        }
        match metric {
            "label.state" => Some(self.state),
            "label.workload" => self.workload,
            "label.reason" => self.reason,
            "label.confidence" => Some(self.confidence),
            "label.headroom" => self.headroom,
            "label.tags" => Some(self.tags),
            m => {
                let (kind, role) = match (
                    m.strip_prefix("label.score."),
                    m.strip_prefix("label.role."),
                ) {
                    (Some(k), _) => (k, false),
                    (_, Some(k)) => (k, true),
                    _ => return None,
                };
                let (_, s, r) = self.resources.iter().find(|(k, _, _)| *k == kind)?;
                Some(if role { *r } else { *s })
            }
        }
    }
}

/// A GPU-limited gaming second (codes: LIMITED 2, GAME 2, DOMINANT_MAX 1).
fn gpu_second() -> Stored {
    Stored {
        state: 2.0,
        workload: Some(2.0),
        reason: Some(1.0),
        confidence: 0.91,
        headroom: None,
        tags: 0.0,
        resources: vec![
            ("cpu_all", 0.21, 0.0),
            ("cpu_1t", 0.42, 1.0),
            ("mem", 0.05, 0.0),
            ("commit", 0.1, 0.0),
            ("mem_bw", 0.0, 0.0),
            ("gpu", 0.97, 3.0),
            ("vram", 0.88, 1.0),
            ("disk", 0.02, 0.0),
            ("net", 0.01, 0.0),
        ],
        entities: Vec::new(),
    }
}

/// A CPU-limited compiling second.
fn cpu_second() -> Stored {
    Stored {
        state: 2.0,
        workload: Some(3.0),
        reason: Some(1.0),
        confidence: 0.85,
        resources: vec![
            ("cpu_all", 1.0, 3.0),
            ("cpu_1t", 0.3, 0.0),
            ("mem", 0.2, 0.0),
            ("gpu", 0.05, 0.0),
            ("vram", 0.1, 0.0),
        ],
        ..Stored::default()
    }
}

/// The value of a label series in one column.
fn column(v: f32) -> perfy_wire::ui::Column {
    perfy_wire::ui::Column {
        index: 0,
        first: v,
        min: v,
        max: v,
        last: v,
    }
}

/// The committed trace answering Timeline, Explain and Health from fixtures, at protocol `proto`.
struct Labelled {
    inner: TraceSource,
    proto: u32,
    timeline: TimelineReply,
    /// The not-read spans of every Timeline answer over protocol 10 (item 531).
    not_read: Vec<perfy_wire::timeline::NotReadSpan>,
    /// The count of not-read spans left out of every Timeline answer over protocol 10 (review 531-window-2).
    not_read_left_out: u32,
    /// The Explain error, if any (otherwise the fixture lines).
    explain_error: Option<SourceError>,
    /// The Timeline error, if any (otherwise the fixture reply).
    timeline_error: Option<SourceError>,
    /// Trace lines answered after the fixture lines.
    extra_lines: usize,
    /// Trace lines answered after the fixture's header line (item 571: the note's line).
    noted_lines: Vec<String>,
    asked: Arc<Mutex<Asked>>,
    /// Once set, the service is gone: pushes and connections fail with "not running".
    gone: Arc<std::sync::atomic::AtomicBool>,
    /// The stored record of seconds by their start (µs); with any, the catalogue holds the label series.
    records: std::collections::BTreeMap<i64, Stored>,
    /// The means of minutes by their start (µs), answered as the minute tier (past the raw retention).
    minutes: std::collections::BTreeMap<i64, Stored>,
    /// More disks in the catalogue, for a record of more than 64 series.
    disks: usize,
    /// Drives of their own keys in the catalogue (item 302).
    drives: Vec<EntityKey>,
    /// The refusal of every query of the score lanes (a range in columns), if any.
    score_error: Option<SourceError>,
    /// The Timeline reply moved to end a minute before the range asked ends, as the service answers the range it is
    /// asked; otherwise the fixture's own range.
    anchored: bool,
    /// While set, the service refuses Explain and the record of a second ([`store_refusal`], item 527); cleared, it
    /// answers them again.
    refusing: Arc<std::sync::atomic::AtomicBool>,
    /// Once set, the next status refresh times out, once: the service is busy (BUSY-BANNER), and the session keeps
    /// its queue until its backoff is over (item 527).
    busy_once: Arc<std::sync::atomic::AtomicBool>,
}

/// The refusal of a service that cannot read its store, while [`Labelled::refusing`] is set.
fn store_refusal() -> SourceError {
    SourceError::new(ErrorKind::Server, "Internal: the store could not be read")
}

impl Labelled {
    fn label_desc(&self, id: SeriesId) -> Option<SeriesDesc> {
        label_series(self.disks, &self.drives)
            .into_iter()
            .find(|(i, _)| *i == id)
            .map(|(_, d)| d)
    }

    fn labelled(&self) -> bool {
        !self.records.is_empty() || !self.minutes.is_empty()
    }
}

impl Labelled {
    fn new(timeline: TimelineReply) -> (Labelled, Arc<Mutex<Asked>>) {
        let asked = Arc::new(Mutex::new(Asked::default()));
        (
            Labelled {
                inner: trace_source(),
                proto: perfy_wire::ui::PROTO_VERSION,
                timeline,
                not_read: Vec::new(),
                not_read_left_out: 0,
                explain_error: None,
                timeline_error: None,
                extra_lines: 0,
                noted_lines: Vec::new(),
                asked: Arc::clone(&asked),
                gone: Arc::default(),
                records: std::collections::BTreeMap::new(),
                minutes: std::collections::BTreeMap::new(),
                disks: 0,
                drives: Vec::new(),
                score_error: None,
                anchored: false,
                refusing: Arc::default(),
                busy_once: Arc::default(),
            },
            asked,
        )
    }

    fn is_refusing(&self) -> bool {
        self.refusing.load(std::sync::atomic::Ordering::SeqCst)
    }

    fn not_gone(&self) -> Result<(), SourceError> {
        if self.gone.load(std::sync::atomic::Ordering::SeqCst) {
            Err(SourceError::new(
                ErrorKind::NotRunning,
                "the pipe does not exist",
            ))
        } else {
            Ok(())
        }
    }

    /// The Timeline and Health requests came with protocol 3.
    fn older(&self) -> Result<(), SourceError> {
        if self.proto < 3 {
            Err(SourceError::new(ErrorKind::Unsupported, "older service"))
        } else {
            Ok(())
        }
    }
}

impl DataSource for Labelled {
    fn describe(&self) -> String {
        self.inner.describe()
    }
    fn connect(&mut self) -> Result<HelloAck, SourceError> {
        self.not_gone()?;
        let mut ack = self.inner.connect()?;
        ack.proto_version = self.proto;
        Ok(ack)
    }
    fn disconnect(&mut self) {
        self.inner.disconnect();
    }
    fn status(&mut self) -> Result<StatusReply, SourceError> {
        if self
            .busy_once
            .swap(false, std::sync::atomic::Ordering::SeqCst)
        {
            return Err(SourceError::new(
                ErrorKind::Timeout,
                "the service did not answer in time",
            ));
        }
        self.inner.status()
    }
    fn diagnostics(&mut self) -> Result<DiagnosticsReply, SourceError> {
        self.inner.diagnostics()
    }
    fn catalog(&mut self, epoch: u64) -> Result<CatalogReply, SourceError> {
        if !self.labelled() {
            return self.inner.catalog(epoch);
        }
        // The trace's catalogue with the label series added, under an epoch of its own.
        let CatalogReply::Full {
            epoch: base,
            mut series,
        } = self.inner.catalog(u64::MAX)?
        else {
            return self.inner.catalog(epoch);
        };
        let ours = base + u64::from(LABEL_ID0);
        if epoch == ours {
            return Ok(CatalogReply::Unchanged { epoch });
        }
        series.extend(
            label_series(self.disks, &self.drives)
                .into_iter()
                .map(|(id, desc)| perfy_wire::ui::CatalogEntry { id, desc }),
        );
        Ok(CatalogReply::Full {
            epoch: ours,
            series,
        })
    }
    fn inventory(&mut self) -> Result<Option<InventorySnapshot>, SourceError> {
        self.inner.inventory()
    }
    fn query_series(&mut self, q: &SeriesQuery) -> Result<SeriesData, SourceError> {
        if q.ids.is_empty() || q.ids.iter().any(|id| id.0 < LABEL_ID0) {
            return self.inner.query_series(q);
        }
        self.asked
            .lock()
            .expect("lock")
            .label_queries
            .push(q.clone());
        if q.px > 1 {
            if let Some(e) = &self.score_error {
                return Err(e.clone());
            }
            // Item 283: a range in columns (the score lanes), each the record of its middle second.
            let span = q.to.micros() - q.from.micros();
            let px = i64::from(q.px);
            let series = q
                .ids
                .iter()
                .map(|id| {
                    let desc = self.label_desc(*id);
                    let columns = (0..px)
                        .filter_map(|c| {
                            let mid = q.from.micros() + span * (2 * c + 1) / (2 * px);
                            let second = mid.div_euclid(1_000_000) * 1_000_000;
                            let d = desc.as_ref()?;
                            let v = self
                                .records
                                .get(&second)?
                                .value(d.key.metric.as_str(), &d.key.entity)?;
                            let mut col = column(v);
                            col.index = u16::try_from(c).ok()?;
                            Some(col)
                        })
                        .collect();
                    perfy_wire::ui::SeriesEnvelope {
                        id: *id,
                        columns,
                        gaps: Vec::new(),
                    }
                })
                .collect();
            return Ok(SeriesData {
                tier: perfy_wire::ui::Tier::Raw,
                series,
            });
        }
        if self.is_refusing() {
            return Err(store_refusal());
        }
        // A second without a raw record but with a minute's means: the store answers from the minute tier.
        let raw = self.records.get(&q.from.micros());
        let minute = self
            .minutes
            .get(&(q.from.micros().div_euclid(60_000_000) * 60_000_000));
        let (tier, stored) = match (raw, minute) {
            (Some(s), _) => (perfy_wire::ui::Tier::Raw, Some(s)),
            (None, Some(s)) => (perfy_wire::ui::Tier::Minute, Some(s)),
            (None, None) => (perfy_wire::ui::Tier::Raw, None),
        };
        let series = q
            .ids
            .iter()
            .map(|id| {
                let desc = self.label_desc(*id);
                let v = stored
                    .zip(desc)
                    .and_then(|(s, d)| s.value(d.key.metric.as_str(), &d.key.entity));
                perfy_wire::ui::SeriesEnvelope {
                    id: *id,
                    columns: v.map(column).into_iter().collect(),
                    gaps: Vec::new(),
                }
            })
            .collect();
        Ok(SeriesData { tier, series })
    }
    fn query_series_means(
        &mut self,
        q: &SeriesQuery,
    ) -> Result<(SeriesData, perfy::ui::source::ColumnMeans), SourceError> {
        if q.ids.is_empty() || q.ids.iter().any(|id| id.0 < LABEL_ID0) {
            return self.inner.query_series_means(q);
        }
        self.asked
            .lock()
            .expect("lock")
            .label_queries
            .push(q.clone());
        let stored = self.minutes.get(&q.from.micros());
        let values: Vec<Option<f32>> = q
            .ids
            .iter()
            .map(|id| {
                stored
                    .zip(self.label_desc(*id))
                    .and_then(|(s, d)| s.value(d.key.metric.as_str(), &d.key.entity))
            })
            .collect();
        let data = SeriesData {
            tier: perfy_wire::ui::Tier::Minute,
            series: q
                .ids
                .iter()
                .zip(&values)
                .map(|(id, v)| perfy_wire::ui::SeriesEnvelope {
                    id: *id,
                    columns: v.map(column).into_iter().collect(),
                    gaps: Vec::new(),
                })
                .collect(),
        };
        let means = values.iter().map(|v| v.iter().copied().collect()).collect();
        Ok((data, perfy::ui::source::ColumnMeans::means_only(means)))
    }
    fn subscribe(&mut self, s: SeriesSelection) -> Result<u64, SourceError> {
        self.inner.subscribe(s)
    }
    fn next_push(&mut self, wait: Duration) -> Result<Option<(u64, Push)>, SourceError> {
        self.not_gone()?;
        self.inner.next_push(wait)
    }
    fn top_processes(&mut self) -> Result<Option<TopProcesses>, SourceError> {
        self.inner.top_processes()
    }
    fn advice(
        &mut self,
        at: Option<Timestamp>,
    ) -> Result<perfy_wire::advice::AdviceReply, SourceError> {
        self.inner.advice(at)
    }
    fn compare(
        &mut self,
        r: &perfy_wire::advice::CompareRequest,
    ) -> Result<perfy_wire::advice::CompareReply, SourceError> {
        self.inner.compare(r)
    }
    fn timeline(&mut self, r: &TimelineRequest) -> Result<TimelineReply, SourceError> {
        self.older()?;
        self.asked.lock().expect("lock").timelines.push(*r);
        match &self.timeline_error {
            Some(e) => Err(e.clone()),
            None if self.anchored => Ok(shifted(
                self.timeline.clone(),
                r.to.micros() - 60_000_000 - self.timeline.to.micros(),
            )),
            None => Ok(self.timeline.clone()),
        }
    }
    /// Item 531: the spans over protocol 10; over an older one, the Timeline reply alone, as the pipe source asks it.
    fn timeline_not_read(
        &mut self,
        r: &TimelineRequest,
    ) -> Result<perfy_wire::timeline::TimelineNotRead, SourceError> {
        let reply = self.timeline(r)?;
        let not_read = if self.proto >= 10 {
            self.not_read.clone()
        } else {
            Vec::new()
        };
        Ok(perfy_wire::timeline::TimelineNotRead {
            reply,
            not_read,
            not_read_left_out: if self.proto >= 10 {
                self.not_read_left_out
            } else {
                0
            },
        })
    }
    fn explain(&mut self, at: Timestamp) -> Result<ExplainReply, SourceError> {
        self.older()?;
        self.asked.lock().expect("lock").explains.push(at);
        if self.is_refusing() {
            return Err(store_refusal());
        }
        match &self.explain_error {
            Some(e) => Err(e.clone()),
            None => Ok(ExplainReply {
                at,
                from: Timestamp::from_micros(at.micros() - 300_000_000),
                lines: explain_lines()
                    .into_iter()
                    .take(1)
                    .chain(self.noted_lines.iter().map(|l| Line(l.clone())))
                    .chain(explain_lines().into_iter().skip(1))
                    .chain((0..self.extra_lines).map(|i| {
                        Line(format!(
                            "  GPU[0]: raw 0.{i:03}, S~ 0.940, ON (up 89, down 0), coverage 0.92, onsets 1"
                        ))
                    }))
                    .collect(),
            }),
        }
    }
    fn health(&mut self) -> Result<HealthReply, SourceError> {
        self.older()?;
        self.asked.lock().expect("lock").health += 1;
        Ok(health())
    }
    fn settings(&mut self) -> Result<perfy_wire::settings::SettingsReply, SourceError> {
        self.inner.settings()
    }
}

fn timeline_harness(source: Labelled, look: Look) -> Harness<'static, App> {
    let mut h = source_harness(source, look);
    open(&mut h, "Bottlenecks");
    h.run();
    h
}

/// Switches "Details" on (the resource, tag and events lanes).
fn show_details(h: &mut Harness<'static, App>) {
    h.get_by_label("Details: off").click();
    h.run();
}

fn local(look: Look, s: i64) -> String {
    profile(look).time(t(s))
}

/// Clicks the lanes, which selects and explains the second under the pointer (the node's centre: within the CPU
/// limited run, 64 to 180 s).
fn click_lanes(h: &mut Harness<'static, App>) {
    h.get_by_label("Bottlenecks lanes").click();
    h.run();
}

#[test]
fn the_timeline_shows_the_range_the_period_and_no_lists_in_both_themes() {
    for look in [DARK, LIGHT] {
        let (source, _) = Labelled::new(seconds());
        let h = timeline_harness(source, look);
        assert!(
            !h.get_by_role_and_label(egui::accesskit::Role::Button, "Bottlenecks")
                .accesskit_node()
                .is_disabled(),
            "the side-bar entry is enabled"
        );
        // Item 297: the range Measurements and Bottlenecks share, 15 minutes by default.
        let range = value_of(&h, "Bottlenecks range");
        assert!(range.ends_with(", UTC+02:00, per second"), "{range}");
        assert!(range.contains("(15\u{a0}min\u{a0}00\u{a0}s)"), "{range}");
        assert!(!has_value(&h, "Bottlenecks range note"), "within 31 days");
        // DEC-139: no Runs, Episodes or Sessions lists under the lanes.
        for gone in ["Run 1", "Run 3", "Episode 1", "Session 1"] {
            assert!(!has_value(&h, gone), "{gone}");
        }
        assert!(
            h.query_all_by_label_contains("Runs (").next().is_none()
                && h.query_all_by_label_contains("Episodes (").next().is_none()
                && h.query_all_by_label_contains("Sessions (").next().is_none(),
            "no list heading"
        );
        assert_eq!(
            value_of(&h, "Visible period"),
            "Visible period (4\u{a0}min\u{a0}00\u{a0}s)"
        );
        assert_eq!(
            value_of(&h, "Visible period workload 2"),
            "Compiling \u{b7} 2\u{a0}min\u{a0}00\u{a0}s (50\u{a0}%)"
        );
        assert_eq!(
            value_of(&h, "Visible period row 2.1"),
            "Limited by CPU (all cores) \u{b7} 97\u{a0}%"
        );
        assert_eq!(
            value_of(&h, "Visible period summary"),
            "1 episode \u{b7} Not recorded: 0 gaps (0\u{a0}s)"
        );
        assert_eq!(value_of(&h, "Bottlenecks lanes"), "No second selected");
        assert_eq!(
            value_of(&h, "Explain status"),
            perfy::ui::pages::timeline::EXPLAIN_HINT
        );
    }
}

/// Item 623 (A-08): on the page, the workloads of the visible period add up to 100 % and so do the rows of each
/// workload (60 + 32 + 9 = 101 % before), and a limiter of 2 s in 411 has its row, "under 1 %", inside the page at the
/// usual and the narrowest width. In both themes.
#[test]
fn the_shares_of_the_visible_period_add_up_to_100_in_both_themes() {
    let limited = LabelState::Limited;
    let mut reply = with_episodes(
        vec![
            run(0, 357, LabelState::Unconstrained, None, Some(7), 0.9, None),
            run(357, 409, limited, Some("CPU_1T"), Some(7), 0.9, None),
            run(409, 411, limited, Some("DISK"), Some(7), 0.9, None),
            run(411, 629, limited, Some("CPU_ALL"), Some(3), 0.9, None),
            run(629, 690, LabelState::Idle, None, None, 0.9, None),
        ],
        TimelinePer::Second,
    );
    reply.to = t(690);
    reply.episodes.clear();
    reply.sessions.clear();
    for look in [DARK, LIGHT] {
        for width in [1280.0, perfy::ui::MIN_WINDOW_SIZE[0]] {
            let (source, _) = Labelled::new(reply.clone());
            let mut h = timeline_harness(source, look);
            h.set_size(egui::vec2(width, 4000.0));
            h.run_steps(3);
            let texts: Vec<String> = [
                "workload 1",
                "row 1.1",
                "row 1.2",
                "row 1.3",
                "workload 2",
                "workload 3",
            ]
            .iter()
            .map(|n| {
                let name = format!("Visible period {n}");
                assert!(drawn_whole(&h, &name), "{name} at {width}");
                value_of(&h, &name).replace('\u{a0}', " ")
            })
            .collect();
            assert_eq!(
                texts,
                [
                    "General use \u{b7} 6 min 51 s (59 %)",
                    "Not limited \u{b7} 87 %",
                    "Limited by CPU (single thread) \u{b7} 13 %",
                    "Limited by Disk \u{b7} under 1 %",
                    "Compiling \u{b7} 3 min 38 s (32 %)",
                    "No workload \u{b7} 1 min 01 s (9 %)",
                ],
                "{width}"
            );
        }
    }
}

/// DEC-119: once the service is lost, the lanes keep their last answer (a dated range, drawn dimmed) and a note
/// under the range line says that the service is not running.
#[test]
fn the_range_line_says_when_the_service_is_not_running_in_both_themes() {
    for look in [DARK, LIGHT] {
        let (source, _) = Labelled::new(seconds());
        let gone = Arc::clone(&source.gone);
        let mut h = timeline_harness(source, look);
        assert!(!has_value(&h, "Bottlenecks note"));
        let range = value_of(&h, "Bottlenecks range");
        gone.store(true, std::sync::atomic::Ordering::SeqCst);
        h.run();
        assert_eq!(
            value_of(&h, "Bottlenecks note"),
            "From before the disconnection. The Perfy service is not running."
        );
        assert_eq!(value_of(&h, "Bottlenecks range"), range);
        assert!(has_value(&h, "Visible period"), "the last answer stays");
        assert_eq!(h.state().page_opacity(), perfy::ui::app::DIMMED_OPACITY);
    }
}

/// UIR-40: the page asks for the range ending now (the 15 minutes Measurements and Bottlenecks share by default, item
/// 297) per second, and for 24 h per minute.
#[test]
fn the_page_asks_the_range_ending_now_at_the_resolution_of_its_length() {
    let (source, asked) = Labelled::new(seconds());
    let mut h = timeline_harness(source, DARK);
    let end = last_tick(&trace());
    {
        let a = asked.lock().expect("lock");
        let r = a.timelines.last().expect("a Bottlenecks request");
        assert_eq!(r.per, TimelinePer::Second);
        assert_eq!(r.to.micros_since(r.from), 900_000_000);
        assert!(r.to >= Timestamp::from_micros(end.micros() / 1_000_000 * 1_000_000));
        assert_eq!(r.workload, None);
    }
    h.get_by_label("24 h").click();
    h.run();
    // The legend names Build too: the filter is the button.
    h.get_by_role_and_label(egui::accesskit::Role::Button, "Compiling")
        .click();
    h.run();
    let a = asked.lock().expect("lock");
    let r = a.timelines.last().expect("a Bottlenecks request");
    assert_eq!(r.per, TimelinePer::Minute);
    assert_eq!(r.to.micros_since(r.from), 86_400_000_000);
    assert_eq!(r.workload, Some(3));
}

/// UIR-40, DEC-139: a click explains the second under the pointer; Left and Right step by run, Shift by episode, and
/// the Explain panel follows each step; Enter explains the cursor's second; End returns to now.
#[test]
fn cursor_keys_step_by_run_and_episode_and_the_panel_follows_in_both_themes() {
    for look in [DARK, LIGHT] {
        let (source, asked) = Labelled::new(seconds());
        let mut h = timeline_harness(source, look);
        click_lanes(&mut h);
        let first = *asked
            .lock()
            .expect("lock")
            .explains
            .last()
            .expect("explained");
        assert!(t(64) <= first && first < t(180), "{first:?}");
        assert!(value_of(&h, "Bottlenecks lanes").ends_with(
            ": Compiling \u{b7} Limited by: CPU (all cores), high confidence (80\u{a0}%)"
        ));
        h.key_press(egui::Key::ArrowRight);
        h.run();
        assert_eq!(
            value_of(&h, "Bottlenecks cursor"),
            format!(
                "{}: No workload \u{b7} Not limited (idle), high confidence (75\u{a0}%)",
                local(look, 180)
            )
        );
        assert_eq!(
            asked.lock().expect("lock").explains.last(),
            Some(&t(180)),
            "the step explains the second"
        );
        assert_eq!(asked.lock().expect("lock").explains.len(), 2);
        assert_eq!(
            value_of(&h, "Explain heading"),
            local(look, 180),
            "the panel follows the step"
        );
        assert_eq!(value_of(&h, "Explain workload"), "No workload");
        h.key_press(egui::Key::Enter);
        h.run();
        assert_eq!(asked.lock().expect("lock").explains.len(), 3);
        h.key_press_modifiers(egui::Modifiers::SHIFT, egui::Key::ArrowLeft);
        h.run();
        assert_eq!(
            value_of(&h, "Explain heading"),
            local(look, 60),
            "the panel follows the episode step"
        );
        // The episode's first seconds are not limited yet: the row gives the span of that state.
        assert_eq!(
            value_of(&h, "Explain span"),
            format!("{}\u{2013}{} (4\u{a0}s)", local(look, 60), local(look, 63))
        );
        assert!(
            value_of(&h, "Bottlenecks cursor")
                .starts_with(&format!("{}: Compiling", local(look, 60))),
            "Shift+Left: the episode's start"
        );
        h.key_press(egui::Key::ArrowLeft);
        h.run();
        assert!(value_of(&h, "Bottlenecks cursor").starts_with(&local(look, 0)));
        h.key_press(egui::Key::End);
        h.run();
        assert_eq!(value_of(&h, "Bottlenecks cursor"), "No second selected");
    }
}

/// Opens the Explain panel's classifier trace ("How Perfy decided").
fn open_trace(h: &mut Harness<'static, App>) {
    h.get_by_label(perfy::ui::pages::timeline::TRACE_FOLD)
        .click();
    h.run();
}

/// LUI-41: the Explain panel gives a worded summary first and the classifier's trace collapsed, its times in local
/// time, in both themes. The reason is left out when it is the highest score.
#[test]
fn the_explain_panel_shows_the_summary_the_trace_and_the_top_processes() {
    for look in [DARK, LIGHT] {
        let (source, _) = Labelled::new(seconds());
        let mut h = timeline_harness(source, look);
        click_lanes(&mut h);
        assert_eq!(value_of(&h, "Explain workload"), "Workload: Compiling");
        assert_eq!(
            value_of(&h, "Explain verdict"),
            "Limited by: CPU (all cores), high confidence (80\u{a0}%)"
        );
        assert!(!has_value(&h, "Explain reason"), "the highest score");
        assert!(!has_value(&h, "Explain line 1"), "the trace is collapsed");
        assert!(!has_value(&h, "Explain warm-up"), "inside the fold");
        open_trace(&mut h);
        let first = value_of(&h, "Explain line 1");
        assert!(
            first.starts_with(&format!("explain {}", profile(look).date_time(t(150)))),
            "{first}"
        );
        assert!(!first.contains("Z ("), "{first}");
    }
    let (source, _) = Labelled::new(seconds());
    let mut h = timeline_harness(source, DARK);
    click_lanes(&mut h);
    open_trace(&mut h);
    assert_eq!(
        value_of(&h, "Explain top processes"),
        "Top processes by CPU time: cl.exe 27\u{a0}%"
    );
    assert_eq!(
        value_of(&h, "Explain line 3"),
        "state LIMITED, dominant CPU_ALL, reason DOMINANT_MAX, confidence 0.80 (High), workload BUILD"
    );
    assert_eq!(
        value_of(&h, "Explain warm-up"),
        "Warm-up: up to 5\u{a0}min\u{a0}00\u{a0}s of stored data before this second"
    );
    assert!(
        !has_value(&h, "Explain status"),
        "no status line once answered"
    );
}

/// Item 623 (A-19): the opened trace has the key of its notation above it, wrapped inside the Explain panel beside the
/// lanes, under them and at the narrowest width; the closed fold shows no key. In both themes.
#[test]
fn the_opened_trace_has_the_key_of_its_notation_above_it_in_both_themes() {
    const KEY: &str = "Explain trace key";
    for look in [DARK, LIGHT] {
        for width in [1280.0, 1067.0, perfy::ui::MIN_WINDOW_SIZE[0]] {
            let (source, _) = Labelled::new(seconds());
            let mut h = timeline_harness(source, look);
            h.set_size(egui::vec2(width, 4000.0));
            h.run_steps(3);
            click_lanes(&mut h);
            assert!(!has_value(&h, KEY), "the trace is collapsed");
            open_trace(&mut h);
            assert_eq!(
                value_of(&h, KEY),
                "[PAL] PAL thresholds, [MS] Microsoft documentation, [G] Gregg's USE method, [P] Perfy default; S~ \
                 smoothed score; ramp a..b gives 0 at a and 1 at b"
            );
            let key = h.get_by_label(KEY).rect();
            let first = h.get_by_label("Explain line 1").rect();
            assert!(
                key.bottom() <= first.top() && key.right() <= width - 8.0,
                "{width}: {key:?} above {first:?}"
            );
            assert!(drawn_whole(&h, KEY), "{width}: cut");
        }
    }
}

/// BC-264: beside the lanes, the Explain trace scrolls inside the panel, so however many lines it has the events
/// below start at the same place.
#[test]
fn a_long_explain_trace_does_not_push_the_events_down() {
    let events_top = |extra_lines: usize| {
        let mut reply = seconds();
        reply.events = vec![perfy_wire::advice::EventLine {
            at: t(90),
            kind: perfy_wire::advice::EventKind::Annotation,
            text: Line("Driver updated".to_owned()),
        }];
        let (mut source, _) = Labelled::new(reply);
        source.extra_lines = extra_lines;
        let mut h = timeline_harness(source, DARK);
        click_lanes(&mut h);
        open_trace(&mut h);
        assert!(has_value(
            &h,
            &format!("Explain line {}", 3 + extra_lines.min(1))
        ));
        h.query_all_by_label_contains("Events (")
            .next()
            .expect("the events")
            .rect()
            .top()
    };
    let (few, many) = (events_top(20), events_top(400));
    assert!(
        (few - many).abs() < 0.5,
        "the events start at {few} with 20 trace lines and {many} with 400"
    );
}

/// Bug class BC-305 (LUI-30): a lane name longer than the 96-point name column ("Disk WDC WD80EAZZ-00BKLB0") ran on
/// under the lane's segments, which covered its end. The names stand in their own column, each a label node,
/// elided with "…" and left of the plot, in both themes.
#[test]
fn a_long_lane_name_is_elided_left_of_the_lanes_in_both_themes() {
    for look in [DARK, LIGHT] {
        let mut reply = seconds();
        reply.runs[2].also_on = vec![name("DISK WDC WD80EAZZ-00BKLB0 Western Digital Blue 8 TB")];
        let (source, _) = Labelled::new(reply);
        let mut h = timeline_harness(source, look);
        show_details(&mut h);
        let plot = h.get_by_label("Bottlenecks lanes").rect();
        let labels = || h.query_all_by_role(egui::accesskit::Role::Label);
        let disk = labels()
            .find(|n| n.value().is_some_and(|v| v.starts_with("Disk WDC")))
            .expect("the disk lane's name is a label node");
        let shown = disk.value().unwrap_or_default();
        assert!(shown.ends_with('\u{2026}'), "{shown}");
        assert!(
            disk.rect().right() <= plot.left() + 0.5,
            "the name ends at {}, the plot starts at {}",
            disk.rect().right(),
            plot.left()
        );
        let workload = labels()
            .find(|n| n.value().as_deref() == Some("Workload"))
            .expect("the workload lane's name");
        assert!(workload.rect().right() <= plot.left() + 0.5);
    }
}

/// Bug class BC-326 (LUI-31): nothing on the page said which colour is which workload or limiter state. The legend
/// under the lanes names the colour of each workload in the period and the fills of the limiter and resource lanes,
/// each swatch a node that says its colour in words, in both themes (the resource lanes' with Details on, item 318).
#[test]
fn the_legend_names_the_colours_of_the_lanes_in_both_themes() {
    for look in [DARK, LIGHT] {
        let (source, _) = Labelled::new(seconds());
        let mut h = timeline_harness(source, look);
        show_details(&mut h);
        for entry in [
            "Legend: CPU, blue, a second shade for the second resource",
            "Legend: GPU and VRAM, orange, a second shade for the second resource",
            "Legend: Memory and commit, bluish green, a second shade for the second resource",
            "Legend: Disk, reddish purple, a second shade for the second resource",
            "Legend: Network, vermillion, a second shade for the second resource",
            "Legend: Not limited, light grey",
            "Legend: Not limited (idle), faint grey",
            // Item 594: the two hatched swatches are told apart by the lane each is drawn in.
            "Legend: Capped, hatched, in the Limited by lane",
            "Legend: Not recorded, hatched, in the Not recorded lane",
            "Legend: Dominant, solid, in the family colour",
            "Legend: On, light, in the family colour",
            "Legend: Not saturated, empty",
            // LC-17: the workload of the range (Compiling) by its colour, and the seconds without a workload.
            "Legend: Compiling, olive",
            "Legend: No workload, empty",
        ] {
            assert!(h.query_by_label(entry).is_some(), "{entry}");
        }
        // Only the workloads of the visible range are listed.
        assert!(h.query_by_label_contains("Legend: Gaming").is_none());
    }
}

/// Item 318 (LEGEND-OFF): the resource lanes' lowest state reads as Explain reads it, "Not saturated", in the legend
/// and in a resource lane's hover text; it read "Off" there and "Not saturated" in Explain. The legend lists the
/// resource lanes' roles only while Details draws those lanes; it listed them with Details off too. In both themes.
#[test]
fn the_resource_lanes_legend_says_not_saturated_and_only_with_details_in_both_themes() {
    const ROLES: [&str; 3] = [
        "Legend: Dominant, solid, in the family colour",
        "Legend: On, light, in the family colour",
        "Legend: Not saturated, empty",
    ];
    for look in [DARK, LIGHT] {
        let (source, _) = Labelled::new(seconds());
        let mut h = timeline_harness(source, look);
        for entry in ROLES {
            assert!(h.query_by_label(entry).is_none(), "Details off: {entry}");
        }
        assert!(h.query_by_label("Resource lanes:").is_none());
        // The limiter lane's states stay.
        assert!(
            h.query_by_label("Legend: Not limited, light grey")
                .is_some()
        );
        show_details(&mut h);
        for entry in ROLES {
            assert!(h.query_by_label(entry).is_some(), "Details on: {entry}");
        }
        assert!(h.query_by_label("Legend: Off, empty").is_none());
        // A resource lane's name, hovered: its states in the legend's words.
        let plot = h.get_by_label("Bottlenecks lanes").rect();
        h.query_all_by_role(egui::accesskit::Role::Label)
            .find(|n| {
                n.rect().right() <= plot.left() + 0.5
                    && n.value().as_deref() == Some("CPU (all cores)")
            })
            .expect("the CPU lane's name")
            .hover();
        h.run_steps(60);
        let hover = h
            .query_all_by(|n| {
                n.label()
                    .or_else(|| n.value())
                    .is_some_and(|t| t.starts_with("CPU (all cores) (CPU_ALL): "))
            })
            .find_map(|n| n.accesskit_node().label().or_else(|| n.value()))
            .unwrap_or_else(|| {
                let mut texts = Vec::new();
                all_texts(&h.root().accesskit_node(), &mut texts);
                let cpu: Vec<&String> = texts.iter().filter(|t| t.contains("CPU")).collect();
                panic!("the lane's hover text: {cpu:#?}")
            });
        assert!(hover.contains("empty while it is not saturated"), "{hover}");
        assert!(!hover.contains("while it is off"), "{hover}");
    }
}

/// The rectangle of the lowest node labelled `label` (the legend's "Limited by:" is below the top bar's).
fn lowest(h: &Harness<'static, App>, label: &str) -> egui::Rect {
    h.query_all_by_label(label)
        .map(|n| n.rect())
        .max_by(|a, b| a.top().total_cmp(&b.top()))
        .unwrap_or_else(|| panic!("no node {label:?}"))
}

/// Item 295 (BC-2994): the toolbar and the legend of Bottlenecks wrap between their groups without a separator at the
/// start of a row: every row of the toolbar ("Details", the workload filter, "Shade by confidence") and of the
/// legend's "Limited by", "State" and "Resource lanes" groups starts at the run's left edge, at window widths from 640
/// to 1 600 points every 10 points, in both themes. With a separator before every group (the code before item 295's
/// fix, `widgets::separate`), a row started a separator's width in: of the toolbar from 1 213 to 1 226 points, of the
/// legend in five spans of 11 to 15 points from 696 to 1 539 points.
#[test]
fn no_separator_starts_a_row_of_the_toolbar_or_the_legend_at_any_width_in_both_themes() {
    for look in [DARK, LIGHT] {
        let (source, _) = Labelled::new(seconds());
        let mut h = timeline_harness(source, look);
        let mut wrapped = [0; 2];
        for width in (640..=1600).step_by(10) {
            h.set_size(egui::vec2(width as f32, SIZE[1]));
            h.run_steps(3);
            let details = h.get_by_label("Details: off").rect();
            let shade = h.get_by_label("Shade by confidence").rect();
            let limited = lowest(&h, "Limited by:");
            let legend = h
                .query_all_by_label_contains("Legend: ")
                .map(|n| n.rect())
                .filter(|r| r.center().y >= limited.top())
                .fold(limited.bottom(), |bottom, r| bottom.max(r.bottom()));
            let runs = [
                ("toolbar", details, shade.bottom()),
                ("legend", limited, legend),
            ];
            for (i, (run, first, bottom)) in runs.into_iter().enumerate() {
                let rows = common::layout::row_lefts(&h, first.left(), (first.top(), bottom));
                wrapped[i] += rows.len().saturating_sub(1);
                for (row, start) in rows.iter().enumerate() {
                    assert!(
                        (start - first.left()).abs() < 1.0,
                        "{run} at {width}: row {row} starts at {start}, the run at {}",
                        first.left()
                    );
                }
            }
        }
        assert!(wrapped.iter().all(|w| *w > 0), "rows wrapped: {wrapped:?}");
    }
}

/// Bug class BC-327 (LUI-38): the lanes and the text rows took the full width of the page's scroll area, whose
/// floating scroll bar is drawn over the last 14 points: the end of every lane and of long lines ran under it.
/// They end where the bar starts, in both themes.
#[test]
fn the_lanes_and_lists_end_left_of_the_page_scroll_bar_in_both_themes() {
    for look in [DARK, LIGHT] {
        let mut reply = seconds();
        // Enough events for the page to scroll.
        reply.events = (0..60)
            .map(|i| perfy_wire::advice::EventLine {
                at: t(i * 4),
                kind: perfy_wire::advice::EventKind::Annotation,
                text: Line(format!("Annotation number {i} with a text long enough to wrap at the right edge of the page, and more words after it to be sure")),
            })
            .collect();
        let (source, _) = Labelled::new(reply);
        let mut h = timeline_harness(source, look);
        // A window in which the Explain panel goes under the lanes: the lanes take the page's width.
        h.set_size(egui::vec2(1000.0, 900.0));
        h.run();
        let bar = h
            .query_all_by_role(egui::accesskit::Role::ScrollBar)
            .map(|n| n.rect())
            .filter(|r| r.height() > r.width())
            .max_by(|a, b| a.right().total_cmp(&b.right()))
            .expect("the page scrolls");
        let lanes = h.get_by_label("Bottlenecks lanes").rect();
        assert!(
            lanes.right() <= bar.left() + 0.5,
            "the lanes end at {}, the bar starts at {}",
            lanes.right(),
            bar.left()
        );
        let event = h.get_by_label("Bottlenecks event 1").rect();
        assert!(event.right() <= bar.left() + 0.5, "{event:?} {bar:?}");
    }
}

/// Bug class BC-328 (LUI-34): a session's length was its number of labelled seconds, shown beside a span that is
/// longer ("13:00:00-13:07:54, 7 min 08 s" for 7 min 54 s). The length is the span's, and the labelled time follows
/// when it is shorter, in both themes.
#[test]
fn a_session_gives_the_length_of_its_span_and_its_labelled_time_in_both_themes() {
    for look in [DARK, LIGHT] {
        let mut reply = seconds();
        reply.sessions[0].seconds = 100;
        let (source, _) = Labelled::new(reply);
        let mut h = timeline_harness(source, look);
        click_lanes(&mut h);
        assert_eq!(
            value_of(&h, "Explain session"),
            format!(
                "Compiling, {}\u{2013}{} (2\u{a0}min\u{a0}00\u{a0}s, 1\u{a0}min\u{a0}40\u{a0}s as Compiling)",
                local(look, 60),
                local(look, 179)
            )
        );
    }
}

/// LUI-58: within one day, events give the time only, as every other list of the page, in both themes.
#[test]
fn events_within_one_day_give_the_time_only_in_both_themes() {
    for look in [DARK, LIGHT] {
        let mut reply = seconds();
        reply.events = vec![perfy_wire::advice::EventLine {
            at: t(90),
            kind: perfy_wire::advice::EventKind::Annotation,
            text: Line("Driver updated".to_owned()),
        }];
        let (source, _) = Labelled::new(reply);
        let h = timeline_harness(source, look);
        assert_eq!(
            value_of(&h, "Bottlenecks event 1"),
            format!("{}  Annotation: Driver updated", local(look, 90))
        );
    }
}

/// H3-07 (BC-1055): the events heading does not read as a total when the service's cap left events out; its note
/// gives the number, and a line under the list says how many are not listed. In both themes.
#[test]
fn a_capped_event_list_says_how_many_events_it_leaves_out_in_both_themes() {
    for look in [DARK, LIGHT] {
        let mut reply = seconds();
        reply.events = vec![perfy_wire::advice::EventLine {
            at: t(90),
            kind: perfy_wire::advice::EventKind::Annotation,
            text: Line("Driver updated".to_owned()),
        }];
        reply.notes = vec![Line(perfy_wire::advice::capped_events_note(1234))];
        let n = profile(look).number(1234.0, 0);
        let (source, _) = Labelled::new(reply);
        let h = timeline_harness(source, look);
        assert!(
            h.query_by_label_contains(&format!("Events (1 listed, {n} more not listed)"))
                .is_some()
        );
        assert_eq!(
            value_of(&h, "Bottlenecks events left out"),
            format!(
                "{n} more are not listed: setting and device changes come first, then the newest runs, annotations \
                 and other changes"
            )
        );
        // Without the note: the count alone, and no such line.
        let mut reply = seconds();
        reply.events = vec![perfy_wire::advice::EventLine {
            at: t(90),
            kind: perfy_wire::advice::EventKind::Annotation,
            text: Line("Driver updated".to_owned()),
        }];
        let (source, _) = Labelled::new(reply);
        let h = timeline_harness(source, look);
        assert!(h.query_by_label_contains("Events (1)").is_some());
        assert!(!has_value(&h, "Bottlenecks events left out"));
    }
}

/// H2-15: a setting change after many Game Mode changes is the first event, the minor changes folded below under
/// their count. In both themes.
#[test]
fn minor_changes_are_folded_below_the_other_events_in_both_themes() {
    for look in [DARK, LIGHT] {
        let mut reply = seconds();
        reply.events = (0..30)
            .map(|n| perfy_wire::advice::EventLine {
                at: t(10 + n),
                kind: perfy_wire::advice::EventKind::Change,
                text: Line("game_mode: on -> (absent)".to_owned()),
            })
            .collect();
        reply.events.push(perfy_wire::advice::EventLine {
            at: t(100),
            kind: perfy_wire::advice::EventKind::Change,
            text: Line("memory.0.speed: 4800 MT/s -> 6000 MT/s".to_owned()),
        });
        let (source, _) = Labelled::new(reply);
        let mut h = timeline_harness(source, look);
        assert!(value_of(&h, "Bottlenecks event 1").contains("4800"));
        assert!(!has_value(&h, "Bottlenecks event 2"));
        h.get_by_label_contains("Minor changes (30)").click();
        h.run();
        assert!(value_of(&h, "Bottlenecks minor event 30").contains("Game Mode"));
    }
}

/// LE-20 (decisions U34 A and U24 a): one display unplug is one row per device in the events under the
/// lanes, "Display ... removed: ...", not one line per inventory key with "... -> not recorded". In both themes.
#[test]
fn a_display_unplug_is_one_row_per_device_under_the_lanes() {
    let change = |text: &str| perfy_wire::advice::EventLine {
        at: t(100),
        kind: perfy_wire::advice::EventKind::Change,
        text: Line(text.to_owned()),
    };
    for look in [DARK, LIGHT] {
        let mut reply = seconds();
        reply.events = vec![
            change("display.1.monitor: SAM7254 -> (absent)"),
            change("display.1.name: LS32R75 -> (absent)"),
            change("display.1.mode: 3840x2160 60.00 Hz -> (absent)"),
            change("display.1.vrr: not advertised -> (absent)"),
            change("display.count: 2 -> 1"),
        ];
        let (source, _) = Labelled::new(reply);
        let h = timeline_harness(source, look);
        let rows: Vec<String> = (1..=5)
            .map(|i| format!("Bottlenecks event {i}"))
            .filter(|n| has_value(&h, n))
            .map(|n| value_of(&h, &n))
            .collect();
        assert_eq!(rows.len(), 2, "{rows:?}");
        assert!(rows.iter().all(|r| !r.contains("not recorded")), "{rows:?}");
        assert!(
            rows.iter()
                .any(|r| r.contains(" removed") && r.contains("LS32R75")),
            "{rows:?}"
        );
        assert!(h.query_all_by_label_contains("Events (2)").next().is_some());
    }
}

/// H2-11: the Workload row offers the workloads Perfy has seen in the advice window (DEC-143's rule), not VR, Local AI,
/// Virtual machine or Media for a user who games and compiles. In both themes.
#[test]
fn the_workload_row_offers_only_the_workloads_the_user_runs() {
    for look in [DARK, LIGHT] {
        let (mut source, _) = Labelled::new(seconds());
        source.inner = trace_source().with_advice(docs::advice());
        let h = timeline_harness(source, look);
        for hidden in ["VR", "Local AI", "Virtual machine", "Media"] {
            assert!(h.query_by_label(hidden).is_none(), "{hidden} is offered");
        }
        assert!(h.query_by_label("Gaming").is_some());
        assert!(h.query_by_label("(All)").is_some());
    }
}

/// LUI-59: the gap lane is "Not recorded", a session's frame rate names its median and 1 % low, and a hashed image
/// name is cut, in both themes.
#[test]
fn gaps_frame_rates_and_hashed_names_read_in_words_in_both_themes() {
    for look in [DARK, LIGHT] {
        let mut reply = seconds();
        reply.sessions[0].fps_p50 = Some(93.0);
        reply.sessions[0].fps_p1 = Some(65.0);
        reply.sessions[0].top = vec![Share {
            name: Line::cut("perfy_store-e25bb0d3e6602fa1.exe"),
            share: 0.5,
        }];
        // Without the episode's programs, the session's are listed under its row.
        reply.episodes[0].top.clear();
        let (source, _) = Labelled::new(reply);
        let mut h = timeline_harness(source, look);
        click_lanes(&mut h);
        assert_eq!(
            value_of(&h, "Explain top processes"),
            "Top processes by CPU time: perfy_store-e25bb0d3\u{2026}.exe 50\u{a0}%"
        );
        assert_eq!(
            value_of(&h, "Explain frame rates"),
            "93\u{a0}fps median, 65\u{a0}fps 1\u{a0}% low"
        );
        let session = h.get_by_label("Explain session").rect();
        let programs = h.get_by_label("Explain top processes").rect();
        let rates = h.get_by_label("Explain frame rates").rect();
        assert!(
            session.bottom() <= programs.top() + 0.5 && programs.bottom() <= rates.top() + 0.5,
            "under the session's row: {session:?} {programs:?} {rates:?}"
        );
        assert!(
            h.query_all_by_role(egui::accesskit::Role::Label)
                .any(|n| n.value().as_deref() == Some("Not recorded")),
            "the gap lane"
        );
    }
}

/// LUI-37: a tag has a lane named in words, and the lists name it in words ("hard page faults", not "paging"), in
/// both themes.
#[test]
fn tags_have_lanes_and_words_in_both_themes() {
    for look in [DARK, LIGHT] {
        let mut reply = seconds();
        reply.runs[2].tags = vec![name("paging")];
        let (source, _) = Labelled::new(reply);
        let mut h = timeline_harness(source, look);
        show_details(&mut h);
        assert!(
            h.query_all_by_role(egui::accesskit::Role::Label)
                .any(|n| n.value().as_deref() == Some("Hard page faults")),
            "the tag's lane"
        );
        click_lanes(&mut h);
        assert_eq!(value_of(&h, "Explain tags"), "Tags: hard page faults");
        let verdict = h.get_by_label("Explain verdict").rect();
        let tags = h.get_by_label("Explain tags").rect();
        assert!(verdict.bottom() <= tags.top() + 0.5, "under the verdict");
    }
}

/// Item 623 (A-18, BC-3794): egui gives its scroll bars the role ScrollBar and no name, so a screen reader met
/// unnamed bars; the Explain trace's bar and the page's are named. In both themes.
#[test]
fn the_explain_trace_and_the_page_name_their_scroll_bars_in_both_themes() {
    for look in [DARK, LIGHT] {
        let (mut source, _) = Labelled::new(seconds());
        source.extra_lines = 60;
        let mut h = timeline_harness(source, look);
        // Low enough for the page to scroll too, high enough for the trace to be in view.
        h.set_size(egui::vec2(SIZE[0], 800.0));
        h.run();
        click_lanes(&mut h);
        open_trace(&mut h);
        let names: Vec<String> = h
            .query_all_by_role(egui::accesskit::Role::ScrollBar)
            .map(|n| n.accesskit_node().label().unwrap_or_default())
            .collect();
        assert!(
            names.iter().any(|n| n == "Explain trace") && names.iter().any(|n| n == "Page"),
            "{names:?}"
        );
        assert!(names.iter().all(|n| !n.is_empty()), "{names:?}");
    }
}

/// Bug class BC-329 (LUI-60): the Explain trace's box took the height left beside the lanes, whatever the height
/// of a text row, and its last line showed cut in half. The box holds whole rows, in both themes.
#[test]
fn the_explain_trace_shows_whole_lines_in_both_themes() {
    for look in [DARK, LIGHT] {
        let (mut source, _) = Labelled::new(seconds());
        source.extra_lines = 60;
        let mut h = timeline_harness(source, look);
        click_lanes(&mut h);
        open_trace(&mut h);
        let first = h.get_by_label("Explain line 1").rect();
        let view = h
            .query_all_by_role(egui::accesskit::Role::ScrollBar)
            .map(|n| n.rect())
            .find(|r| r.left() > first.left() && r.top() <= first.top() + 1.0)
            .expect("the trace scrolls");
        let lines: Vec<egui::Rect> = (1..=64)
            .map(|i| h.get_by_label(&format!("Explain line {i}")).rect())
            .collect();
        // The height of one text row: the lowest line (a line wraps into whole rows).
        let row = lines
            .iter()
            .map(|r| r.height())
            .fold(f32::INFINITY, f32::min);
        for (i, line) in lines.iter().enumerate() {
            if line.top() < view.bottom() - 0.5 && line.bottom() > view.bottom() + 0.5 {
                // The box may end between two rows of a wrapped line, not inside a row.
                let into = (view.bottom() - line.top()) % row;
                assert!(
                    into < 0.5 || into > row - 0.5,
                    "line {} {line:?}: the box ends {into} points into a {row}-point row",
                    i + 1
                );
            }
        }
    }
}

/// LE-17 (BC-2856): under the lanes (a window narrower than the side-by-side layout) the opened trace takes the
/// page's height, not what was left of the view where it starts: at the bottom of the page it showed about 4 of
/// its 58 lines. Scrolled into view, its box is at least half the window high. In both themes.
#[test]
fn the_opened_trace_takes_the_pages_height_under_the_lanes() {
    for look in [DARK, LIGHT] {
        let mut reply = seconds();
        reply.events = vec![perfy_wire::advice::EventLine {
            at: t(90),
            kind: perfy_wire::advice::EventKind::Annotation,
            text: Line("Driver updated".to_owned()),
        }];
        let (mut source, _) = Labelled::new(reply);
        source.extra_lines = 60;
        let mut h = timeline_harness(source, look);
        h.set_size(egui::vec2(1067.0, 667.0));
        h.run_steps(3);
        click_lanes(&mut h);
        h.get_by_label(perfy::ui::pages::timeline::TRACE_FOLD)
            .scroll_to_me();
        h.run_steps(3);
        open_trace(&mut h);
        h.run_steps(3);
        // The page scrolled to its end, as a user reads down to the events under the panel.
        for _ in 0..3 {
            h.query_all_by_label_contains("Events (")
                .next()
                .expect("the events")
                .scroll_to_me();
            h.run_steps(3);
        }
        let first = h.get_by_label("Explain line 1").rect();
        let view = h
            .query_all_by_role(egui::accesskit::Role::ScrollBar)
            .map(|n| n.rect())
            .find(|r| r.left() > first.left() && r.top() <= first.top() + 1.0)
            .expect("the trace scrolls");
        assert!(
            view.height() >= 667.0 / 2.0,
            "{look:?}: the trace box is {} points high",
            view.height()
        );
    }
}

/// LUI-40, item 297: Bottlenecks' range bar is Measurements': the same presets ("All" included), "Custom", the steps
/// by half the range, "Zoom out", "Back", "Now", "Follow live" and "Refresh", on the range both pages share (15
/// minutes by default), in both themes.
#[test]
fn the_range_bar_is_historys_in_both_themes() {
    for look in [DARK, LIGHT] {
        let (source, asked) = Labelled::new(seconds());
        let mut h = timeline_harness(source, look);
        for name in [
            "15 min",
            "1 h",
            "6 h",
            "24 h",
            "7 days",
            "30 days",
            "All",
            "Custom",
            "Earlier",
            "Later",
            "Zoom out",
            "Back",
            "Now",
            "Follow live",
            "Refresh",
        ] {
            // "Now" is also the side bar's page.
            assert!(h.query_all_by_label(name).next().is_some(), "{name}");
        }
        let last = |asked: &Arc<Mutex<Asked>>| {
            let a = asked.lock().expect("lock");
            let r = a.timelines.last().expect("a request");
            (r.from, r.to)
        };
        let (from, to) = last(&asked);
        assert_eq!(to.micros_since(from), 900_000_000, "the shared 15 minutes");
        h.get_by_label("Earlier").click();
        h.run();
        let half = 450_000_000;
        assert_eq!(
            last(&asked),
            (
                Timestamp::from_micros(from.micros() - half),
                Timestamp::from_micros(to.micros() - half)
            ),
            "half the range earlier"
        );
        h.get_by_label("Zoom out").click();
        h.run();
        let (a, b) = last(&asked);
        assert_eq!(b.micros_since(a), 1_800_000_000, "twice the range");
        h.get_by_label("Back").click();
        h.run();
        h.get_by_label("Back").click();
        h.run();
        assert!(chosen(&h, "15 min"), "back to the preset");
        assert!(ticked(&h, "Follow live"));
    }
}

/// Whether the range preset `label` is the chosen one (a radio button of the range row).
fn chosen(h: &Harness<'static, App>, label: &str) -> bool {
    h.get_by_role_and_label(egui::accesskit::Role::RadioButton, label)
        .accesskit_node()
        .toggled()
        == Some(egui::accesskit::Toggled::True)
}

/// Whether the check box `label` is ticked.
fn ticked(h: &Harness<'static, App>, label: &str) -> bool {
    h.get_by_label(label).accesskit_node().toggled() == Some(egui::accesskit::Toggled::True)
}

/// Whether the service's 31 days per minute take `(from, to)` once rounded out to whole minutes (TL-31D).
fn within_31_days((from, to): (Timestamp, Timestamp)) -> bool {
    let minute = 60_000_000;
    let rounded = (to.micros() + minute - 1).div_euclid(minute) * minute
        - from.micros().div_euclid(minute) * minute;
    rounded <= 31 * 86_400 * 1_000_000
}

/// Replaces the text of the field `name` with `text`, as a user does: a click, Ctrl+A and the text typed.
fn retype(h: &mut Harness<'static, App>, name: &str, text: &str) {
    let role = egui::accesskit::Role::TextInput;
    h.get_by_role_and_label(role, name).click();
    h.run();
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::A);
    h.run();
    h.get_by_role_and_label(role, name).type_text(text);
    h.run();
}

/// LUI-40, SD9 (item 297): "Custom" opens the fields of Measurements; a range is asked as typed, and one longer than
/// the 31 days the service answers becomes the shared range, of which Bottlenecks asks and shows the last 31 days
/// with a note (before, Bottlenecks refused it), in both themes.
#[test]
fn a_custom_range_is_asked_whole_or_as_its_last_31_days_in_both_themes() {
    for look in [DARK, LIGHT] {
        let (source, asked) = Labelled::new(seconds());
        let mut h = timeline_harness(source, look);
        h.get_by_label("Custom").click();
        h.run();
        let text = |t: Timestamp| perfy::ui::pages::history::custom_text(&zone(), t);
        retype(&mut h, "From", &text(t(0)));
        retype(&mut h, "To", &text(t(7200)));
        h.get_by_label("Show").click();
        h.run();
        {
            let a = asked.lock().expect("lock");
            let r = a.timelines.last().expect("a request");
            assert_eq!((r.from, r.to), (t(0), t(7200)));
            assert_eq!(r.per, TimelinePer::Second);
        }
        assert!(!has_value(&h, "Bottlenecks range note"));
        retype(&mut h, "From", &text(t(-40 * 86_400)));
        h.get_by_label("Show").click();
        h.run();
        assert!(!has_value(&h, "Bottlenecks custom range"), "not refused");
        let r = asked
            .lock()
            .expect("lock")
            .timelines
            .last()
            .copied()
            .expect("a request");
        assert_eq!(r.per, TimelinePer::Minute);
        assert_eq!(r.to, t(7200), "the range's end");
        assert_eq!(r.to.micros_since(r.from), 31 * 86_400 * 1_000_000);
        assert_eq!(
            value_of(&h, "Bottlenecks range note"),
            perfy::ui::pages::timeline::RANGE_NOTE
        );
        // The shared range keeps its 40 days and 2 hours: Measurements shows them.
        open(&mut h, "Measurements");
        measurements_answered(&mut h);
        let range = value_of(&h, "Measurements range");
        assert!(range.contains("(40\u{a0}d\u{a0}02\u{a0}h)"), "{range}");
    }
}

/// LUI-07: with the iGPU and the discrete GPU on, the two GPU lanes say which GPU they are, in both themes (by the
/// collector's instance until the inventory's device names are shared).
#[test]
fn two_gpu_lanes_say_which_gpu_in_both_themes() {
    for look in [DARK, LIGHT] {
        let mut reply = seconds();
        reply.runs[2].also_on = vec![name("GPU 1002:13C0"), name("GPU 1002:7550")];
        let (source, _) = Labelled::new(reply);
        let mut h = timeline_harness(source, look);
        show_details(&mut h);
        let names: Vec<String> = h
            .query_all_by_role(egui::accesskit::Role::Label)
            .filter_map(|n| n.value())
            .filter(|v| v.starts_with("GPU") && v != "GPU and VRAM")
            .collect();
        assert_eq!(names, ["GPU 1002:13C0", "GPU 1002:7550"]);
    }
}

/// H2-12: with the inventory naming the discrete GPU, its lane is above the integrated GPU's, whatever the PCI ids
/// sort to (1002:13C0 sorts before 1002:7550), in both themes.
#[test]
fn the_discrete_gpu_lane_comes_first_in_both_themes() {
    for look in [DARK, LIGHT] {
        let mut reply = seconds();
        reply.runs[2].also_on = vec![name("GPU 1002:13C0"), name("GPU 1002:7550")];
        let (mut source, _) = Labelled::new(reply);
        source.inner = trace_source().with_inventory(gpu_inventory());
        let mut h = timeline_harness(source, look);
        show_details(&mut h);
        let names: Vec<String> = h
            .query_all_by_role(egui::accesskit::Role::Label)
            .filter_map(|n| n.value())
            .filter(|v| v.starts_with("GPU") && v != "GPU and VRAM")
            .collect();
        // The discrete GPU's lane first, its name cut to the lane label's width (where depends on the font).
        assert_eq!(names.len(), 2, "{names:?}");
        assert!(names[0].starts_with("GPU AMD Radeon"), "{names:?}");
        assert_eq!(names[1], "GPU");
    }
}

/// LD-08: a disk lane the inventory names with its drive letters reads "Disk D: (HDD)", whole and left of the
/// plot, with its full name on hover; before, "Disk D: WDC WD80EAZZ…" was cut in the lane column at the
/// audit's window. In both themes.
#[test]
fn a_disk_lane_is_labelled_by_its_letters_and_medium_in_both_themes() {
    let items = [
        ("disk.count", "1"),
        ("disk.0.model", "WDC WD80EAZZ-00BKLB0"),
        ("disk.0.class", "hdd"),
        ("disk.0.volumes", "D:"),
    ];
    let inventory = InventorySnapshot {
        taken_at: t(0),
        items: items
            .iter()
            .map(|(k, v)| perfy_wire::ui::InventoryItem {
                key: perfy_wire::ui::InventoryKey::new(k).expect("key"),
                value: (*v).to_owned(),
            })
            .collect(),
    };
    for look in [DARK, LIGHT] {
        let mut reply = seconds();
        reply.runs[2].also_on = vec![name("DISK WDC WD80EAZZ-00BKLB0")];
        let (mut source, _) = Labelled::new(reply);
        source.inner = trace_source().with_inventory(inventory.clone());
        let mut h = timeline_harness(source, look);
        show_details(&mut h);
        let plot = h.get_by_label("Bottlenecks lanes").rect();
        let disk = h
            .query_all_by_role(egui::accesskit::Role::Label)
            .find(|n| n.value().is_some_and(|v| v.starts_with("Disk ")))
            .expect("the disk lane's name");
        assert_eq!(disk.value().as_deref(), Some("Disk D: (HDD)"));
        assert!(disk.rect().right() <= plot.left() + 0.5);
        disk.hover();
        h.run_steps(60);
        assert!(
            h.query_all_by_label_contains(
                "Disk D: WDC WD80EAZZ-00BKLB0 (HDD) (DISK WDC WD80EAZZ-00BKLB0)"
            )
            .next()
            .is_some(),
            "the full name on hover"
        );
    }
}

/// An inventory that names the discrete GPU 1002:7550, in the collector's keys.
fn gpu_inventory() -> InventorySnapshot {
    let items = [
        ("gpu.count", "1"),
        ("gpu.0.device", "1002:7550"),
        ("gpu.0.name", "AMD Radeon RX 9070"),
        ("gpu.0.kind", "discrete"),
    ];
    InventorySnapshot {
        taken_at: t(0),
        items: items
            .iter()
            .map(|(k, v)| perfy_wire::ui::InventoryItem {
                key: perfy_wire::ui::InventoryKey::new(k).expect("key"),
                value: (*v).to_owned(),
            })
            .collect(),
    }
}

/// BC-375 (LUI-07): the run, episode and session texts, the visible period, the cursor and the Explain verdict
/// name a GPU the inventory names, as its lane does ("GPU AMD Radeon RX 9070 limited"); before, they read "GPU
/// limited" with the PCI id in the hover text only.
#[test]
fn the_explain_panel_names_the_gpu_as_its_lane_in_both_themes() {
    const GPU: &str = "GPU AMD Radeon RX 9070";
    for look in [DARK, LIGHT] {
        let mut reply = seconds();
        reply.runs[2].limiter = Some(name("GPU 1002:7550"));
        reply.episodes[0].resource = name("GPU 1002:7550");
        reply.sessions[0].limiters[0].name = name("GPU 1002:7550");
        let (mut source, _) = Labelled::new(reply);
        source.inner = trace_source().with_inventory(gpu_inventory());
        let mut h = timeline_harness(source, look);
        click_lanes(&mut h);
        assert!(
            h.query_all_by_role(egui::accesskit::Role::Label)
                .any(|n| n.value().as_deref() == Some("GPU episode")),
            "the episode row names its resource"
        );
        // The session's limiter shares are in its row's hover text.
        let devices = perfy::ui::device_names::DeviceNames::from_snapshot(Some(&gpu_inventory()));
        let row = perfy::ui::pages::timeline::session_row(
            &reply_gpu_session(),
            &profile(look),
            false,
            &devices,
            true,
        );
        assert_eq!(
            row.hover,
            [format!("Limited by: {GPU} 97\u{a0}% of the time")]
        );
        assert!(
            h.query_all_by_label_contains("Visible period row")
                .any(|n| n
                    .value()
                    .is_some_and(|v| v.contains(&format!("Limited by {GPU} ")))),
            "the GPU is named in the period rows"
        );
        for node in ["Bottlenecks cursor", "Explain verdict"] {
            let text = value_of(&h, node);
            assert!(
                text.contains(&format!("Limited by: {GPU}")),
                "{node}: {text}"
            );
        }
    }
}

/// The session of `seconds()` limited by the discrete GPU.
fn reply_gpu_session() -> SessionLine {
    let mut s = seconds().sessions.remove(0);
    s.limiters[0].name = name("GPU 1002:7550");
    s
}

/// UIR-40 "raw expired": the collector holds no raw data for the second; the panel says so and shows the episode.
#[test]
fn a_second_without_raw_data_shows_the_episode_summary_in_both_themes() {
    for look in [DARK, LIGHT] {
        let (mut source, _) = Labelled::new(seconds());
        source.explain_error = Some(SourceError::new(
            ErrorKind::Server,
            "server error BadRequest: no stored data at 2026-10-04T00:02:00Z (raw data is kept 30 days; the \
             second must be one of the 1 s group)",
        ));
        let mut h = timeline_harness(source, look);
        click_lanes(&mut h);
        assert_eq!(
            value_of(&h, "Explain status"),
            perfy::ui::pages::timeline::raw_expired_text(Some(30))
        );
        assert_eq!(
            value_of(&h, "Explain episode"),
            format!(
                "{}\u{2013}{} (2\u{a0}min\u{a0}00\u{a0}s)",
                local(look, 60),
                local(look, 179)
            )
        );
    }
}

/// Item 556 (BC-3522, an instance of BC-3260): the service answers "no stored data" for a second while its settings
/// request failed (it is starting): the panel names no duration, where it named the default 30 days whatever the
/// history size. With the settings known ("1 week"), the same answer names 7 days. In both themes.
#[test]
fn the_expired_sentence_names_the_days_only_from_known_settings_in_both_themes() {
    use perfy::ui::pages::timeline::raw_expired_text;
    use perfy_model::retention::Choice;
    use perfy_wire::ui::ErrorCode;
    let no_data = || {
        SourceError::new(
            ErrorKind::Server,
            "server error BadRequest: no stored data at 2026-10-04T00:02:00Z (raw data is kept 7 days; the \
             second must be one of the 1 s group)",
        )
    };
    for look in [DARK, LIGHT] {
        let (mut source, _) = Labelled::new(seconds());
        source.explain_error = Some(no_data());
        with_choice(&mut source, Choice::OneWeek);
        source.inner = std::mem::replace(&mut source.inner, trace_source()).with_settings_refusal(
            ErrorCode::Unavailable,
            "the service is starting; its settings are not ready yet",
        );
        let mut h = timeline_harness(source, look);
        click_lanes(&mut h);
        assert!(
            h.state()
                .model
                .settings
                .as_ref()
                .is_some_and(|s| s.is_err())
        );
        assert_eq!(
            value_of(&h, "Explain status"),
            raw_expired_text(None),
            "{look:?}: settings failed"
        );

        let (mut source, _) = Labelled::new(seconds());
        source.explain_error = Some(no_data());
        with_choice(&mut source, Choice::OneWeek);
        let mut h = timeline_harness(source, look);
        click_lanes(&mut h);
        assert_eq!(
            value_of(&h, "Explain status"),
            raw_expired_text(Some(7)),
            "{look:?}: settings known"
        );
    }
}

/// Item 513 (513-tests-4): the service could not read the process list of the second (its stored block does not
/// decode); the panel says so in its own words, without the service's UTC times and storage terms, and shows the
/// episode, as for a second without raw data.
#[test]
fn a_second_whose_processes_were_not_read_shows_the_episode_summary_in_both_themes() {
    for look in [DARK, LIGHT] {
        let (mut source, _) = Labelled::new(seconds());
        source.explain_error = Some(SourceError::new(
            ErrorKind::Server,
            "the service did not accept this request: process rows not read at 2026-10-04T00:02:00Z: the process \
             block of 2026-10-04T00:00:00Z does not decode (120 ticks and 480 rows for a row of 121 ticks and 480 \
             rows)",
        ));
        let mut h = timeline_harness(source, look);
        click_lanes(&mut h);
        assert_eq!(
            (
                value_of(&h, "Explain status"),
                value_of(&h, "Explain episode")
            ),
            (
                perfy::ui::pages::timeline::NOT_READ_TEXT.to_owned(),
                format!(
                    "{}\u{2013}{} (2\u{a0}min\u{a0}00\u{a0}s)",
                    local(look, 60),
                    local(look, 179)
                )
            )
        );
    }
}

/// Item 528 (528-correctness-3, BC-132): the service could not read the stored label that tells whether the second's
/// process list was thinned away (its stored block does not decode), and the store holds no process list for it; the
/// panel says so in its own words, for the label and not the process list, and shows the episode. The sentence is
/// written out, as the panel shows it.
#[test]
fn a_second_whose_thinning_label_was_not_read_shows_the_episode_summary_in_both_themes() {
    for look in [DARK, LIGHT] {
        let (mut source, _) = Labelled::new(seconds());
        source.explain_error = Some(SourceError::new(
            ErrorKind::Server,
            "the service did not accept this request: labels not read at 2026-10-04T00:02:00Z: the stored labels of \
             the block of 2026-10-04T00:00:00Z, which tell whether the store thinned the process rows of its seconds, \
             do not decode (label.state: checksum mismatch)",
        ));
        let mut h = timeline_harness(source, look);
        click_lanes(&mut h);
        assert_eq!(
            (
                value_of(&h, "Explain status"),
                value_of(&h, "Explain episode")
            ),
            (
                "The label stored for this second cannot be read (the stored data is damaged), so Perfy cannot tell \
                 whether its processes were recorded: this second is explained from its episode and session."
                    .to_owned(),
                format!(
                    "{}\u{2013}{} (2\u{a0}min\u{a0}00\u{a0}s)",
                    local(look, 60),
                    local(look, 179)
                )
            )
        );
    }
}

/// Item 528: the service could not read the samples of a series that can change the second's label (their stored block
/// does not decode); the panel says so in its own words, for some of the measurements and not the process list, and
/// shows the episode. 528-tests-4: the second's other measurements decode and Measurements shows them, so the sentence,
/// written out as the panel shows it, says "some of" them; it said that the second's measurements could not be read.
#[test]
fn a_second_whose_measurements_were_not_read_shows_the_episode_summary_in_both_themes() {
    for look in [DARK, LIGHT] {
        let (mut source, _) = Labelled::new(seconds());
        source.explain_error = Some(SourceError::new(
            ErrorKind::Server,
            "the service did not accept this request: measurements not read at 2026-10-04T00:02:00Z: the samples of \
             frame.time.p50 in the block of 2026-10-04T00:00:00Z do not decode (checksum mismatch)",
        ));
        let mut h = timeline_harness(source, look);
        click_lanes(&mut h);
        assert_eq!(
            (
                value_of(&h, "Explain status"),
                value_of(&h, "Explain episode")
            ),
            (
                "Some of the measurements stored for this second cannot be read (the stored data is damaged): this \
                 second is explained from its label, episode and session."
                    .to_owned(),
                format!(
                    "{}\u{2013}{} (2\u{a0}min\u{a0}00\u{a0}s)",
                    local(look, 60),
                    local(look, 179)
                )
            )
        );
    }
}

/// The line of the service's answer for 00:02:30 recomputed without its undecodable `frame.time.p50` samples and two
/// more series (item 571, `perfy-collector`'s `timeline::EXPLAINED_WITHOUT`).
const EXPLAINED_WITHOUT_LINE: &str = "explained without frame.time.p50 and 2 more series: the samples of \
                                      frame.time.p50 and of 2 more series in the block of 2026-10-04T00:00:00Z do \
                                      not decode (frame.time.p50: checksum mismatch); this second is recomputed from \
                                      the series that decode, so the explanation can differ from the label stored for \
                                      it, which Perfy computed with them";

/// Item 571 (BC-3454): the service explained the second without the samples of some series, whose stored block does
/// not decode. The panel shows the trace, as for any second, and a note that names the series in the window's words
/// and says that the trace can differ from the label above it; item 528's sentence ("this second is explained from its
/// label, episode and session") is not shown.
#[test]
fn a_second_explained_without_some_measurements_shows_the_trace_and_a_note_in_both_themes() {
    for look in [DARK, LIGHT] {
        let (mut source, _) = Labelled::new(seconds());
        source.noted_lines = vec![EXPLAINED_WITHOUT_LINE.to_owned()];
        let mut h = timeline_harness(source, look);
        click_lanes(&mut h);
        assert_eq!(
            (
                value_of(&h, "Explain note"),
                has_value(&h, "Explain status"),
                h.query_by_label(perfy::ui::pages::timeline::TRACE_FOLD).is_some()
            ),
            (
                "Some of the measurements stored for this second cannot be read (the stored data is damaged): Frame \
                 time p50 and 2 more series. \"How Perfy decided\" is recomputed without them, so it can differ from \
                 the label above, which Perfy computed with them."
                    .to_owned(),
                false,
                true
            )
        );
    }
}

/// Item 571: a second the service explained from all its stored measurements has no note.
#[test]
fn a_second_explained_from_all_its_measurements_has_no_note() {
    let (source, _) = Labelled::new(seconds());
    let mut h = timeline_harness(source, DARK);
    click_lanes(&mut h);
    assert!(!has_value(&h, "Explain note"));
}

/// `seconds()` moved so that it starts `days` days and one hour before the trace's last tick (the window's clock).
fn aged(days: i64) -> TimelineReply {
    let mut old = seconds();
    let shift = last_tick(&trace()).micros() - t(0).micros() - (days * 86_400 + 3600) * 1_000_000;
    let at = |ts: Timestamp| Timestamp::from_micros(ts.micros() + shift);
    old.from = at(old.from);
    old.to = at(old.to);
    for r in &mut old.runs {
        r.from = at(r.from);
        r.to = at(r.to);
    }
    for e in &mut old.episodes {
        e.start = at(e.start);
        e.end = at(e.end);
    }
    for s in &mut old.sessions {
        s.start = at(s.start);
        s.end = at(s.end);
    }
    old
}

/// A second older than the raw retention is not sent to the collector; without the service's settings the
/// retention is the default choice's 30 days.
#[test]
fn a_second_beyond_the_raw_retention_is_not_asked() {
    let (source, asked) = Labelled::new(aged(40));
    let mut h = timeline_harness(source, DARK);
    click_lanes(&mut h);
    assert!(asked.lock().expect("lock").explains.is_empty());
    assert_eq!(
        value_of(&h, "Explain status"),
        perfy::ui::pages::timeline::raw_expired_text(Some(30))
    );
}

/// The settings of a service whose history size is `choice`.
fn with_choice(source: &mut Labelled, choice: perfy_model::retention::Choice) {
    use perfy_wire::settings::{MeasuredProfile, Recording, SettingsReply};
    source.inner = trace_source().with_settings(SettingsReply {
        choice,
        pending: None,
        recording: Recording::On,
        error: None,
        profile: MeasuredProfile::default(),
    });
}

/// Bug class BC-2959: the window took the raw retention as 30 days whatever the history size. With "1 day" a
/// second two days old is not asked and the sentence says 1 day; with "1 week" a second three days old is asked
/// and one ten days old is not, the sentence saying 7 days. In both themes.
#[test]
fn the_raw_retention_is_the_one_of_the_history_size_in_both_themes() {
    use perfy::ui::pages::timeline::raw_expired_text;
    use perfy_model::retention::Choice;
    for look in [DARK, LIGHT] {
        for (choice, days, asked_expected, kept) in [
            (Choice::OneDay, 2, false, 1),
            (Choice::OneWeek, 3, true, 7),
            (Choice::OneWeek, 10, false, 7),
        ] {
            let (mut source, asked) = Labelled::new(aged(days));
            with_choice(&mut source, choice);
            let mut h = timeline_harness(source, look);
            // The settings arrive with the connection; the page is open before the click.
            h.run_steps(3);
            click_lanes(&mut h);
            let was_asked = !asked.lock().expect("lock").explains.is_empty();
            assert_eq!(was_asked, asked_expected, "{choice:?}, {days} days old");
            if !asked_expected {
                assert_eq!(
                    value_of(&h, "Explain status"),
                    raw_expired_text(Some(kept)),
                    "{choice:?}"
                );
            }
        }
    }
}

/// ipc.md §2.3: a service of protocol 2 gets no Timeline or Health request; both places say why.
#[test]
fn an_older_service_is_named_on_the_timeline_and_in_the_health_section() {
    let (mut source, asked) = Labelled::new(seconds());
    source.proto = 2;
    let mut h = timeline_harness(source, DARK);
    let status = value_of(&h, "Bottlenecks status");
    assert!(
        status.starts_with(&format!(
            "The Perfy service is older than this window (service protocol 2, window protocol {})",
            perfy_wire::ui::PROTO_VERSION
        )),
        "{status}"
    );
    assert!(
        status.contains("The Bottlenecks page needs the upgraded service"),
        "{status}"
    );
    open(&mut h, "About");
    assert!(
        value_of(&h, "Health counters").contains("The health section needs the upgraded service")
    );
    let a = asked.lock().expect("lock");
    assert!(a.timelines.is_empty() && a.health == 0);
}

/// BC-870 regression: after the bump to protocol 4 a protocol 3 service still gets the Timeline and Health
/// requests (the check is against the protocol that brought them, not this build's).
#[test]
fn a_protocol_3_service_still_serves_the_timeline_and_the_health_section() {
    let (mut source, asked) = Labelled::new(seconds());
    source.proto = 3;
    let mut h = timeline_harness(source, DARK);
    h.run();
    assert!(
        !has_value(&h, "Bottlenecks status")
            || !value_of(&h, "Bottlenecks status").contains("older than this window"),
        "the Bottlenecks is not refused"
    );
    open(&mut h, "About");
    h.run();
    let a = asked.lock().expect("lock");
    assert!(!a.timelines.is_empty() && a.health > 0);
}

/// UIR-34: the counters arrive with their names: dropped analytics seconds and a full disk.
#[test]
fn the_health_section_names_dropped_seconds_and_a_full_disk_in_both_themes() {
    for look in [DARK, LIGHT] {
        let (source, asked) = Labelled::new(seconds());
        let mut h = source_harness(source, look);
        open(&mut h, "About");
        h.run();
        assert_eq!(
            value_of(&h, "Health writes"),
            "Writes failed: the disk is full, samples are kept in memory"
        );
        assert!(value_of(&h, "Health analytics").starts_with(
            "Workload analysis: seconds left out because the analysis fell behind 12, "
        ));
        assert!(value_of(&h, "Health service").contains(&format!(
            ", protocol {}, up ",
            perfy_wire::ui::PROTO_VERSION
        )));
        // A trace carries no cost or database figures: dashes, not zeros.
        assert_eq!(
            value_of(&h, "Health collector"),
            "Collector CPU \u{2013}, working set \u{2013}"
        );
        assert_eq!(value_of(&h, "Service settings file"), "Configuration Ok");
        assert_eq!(
            value_of(&h, "Live updates skipped"),
            "None on this connection"
        );
        assert_eq!(
            asked.lock().expect("lock").health,
            1,
            "one request while the clock stands still"
        );
    }
}

/// The unit symbols that follow a number on the Timeline and in the health section, durations included ("116 s
/// labelled", "1 min 56 s").
const UNIT_SYMBOLS: [&str; 8] = ["%", "fps", "GB", "MB", "MiB", "s", "min", "h"];

/// The byte offsets in `text` of the ordinary spaces between a digit and a unit symbol (as `ui_now`).
fn breaking_unit_spaces(text: &str) -> Vec<usize> {
    let mut found = Vec::new();
    for (i, _) in text.match_indices(' ') {
        let before = text[..i].chars().next_back();
        let after = &text[i + 1..];
        let unit = UNIT_SYMBOLS.iter().find(|u| {
            after.starts_with(*u)
                && after[u.len()..]
                    .chars()
                    .next()
                    .is_none_or(|c| !c.is_alphanumeric())
        });
        if before.is_some_and(|c| c.is_ascii_digit()) && unit.is_some() {
            found.push(i);
        }
    }
    found
}

/// Bug class BC-225: every value of the Timeline page (with a second explained) and of the health section joins
/// its number and unit with a no-break space, in both themes and number styles; a run with fewer labelled seconds
/// than its span says so ("100 s labelled", an ordinary space before).
#[test]
fn timeline_and_health_join_every_number_and_unit_with_a_no_break_space() {
    assert_eq!(breaking_unit_spaces("High 80 % and 27 %"), [7, 16]);
    for look in [DARK, LIGHT] {
        let mut reply = seconds();
        reply.runs[2].seconds = 100;
        let (source, _) = Labelled::new(reply);
        let mut h = timeline_harness(source, look);
        click_lanes(&mut h);
        let mut checked = 0;
        let mut check = |h: &Harness<'static, App>| {
            for node in h.query_all_by_role(egui::accesskit::Role::Unknown) {
                let label = node.accesskit_node().label().unwrap_or_default();
                // The Explain lines are the collector's text, shown as they are.
                if label.starts_with("Explain line ") {
                    continue;
                }
                let Some(value) = node.value() else { continue };
                checked += 1;
                let found = breaking_unit_spaces(&value);
                assert!(found.is_empty(), "{label}: {value:?} {found:?}");
            }
        };
        check(&h);
        open(&mut h, "About");
        check(&h);
        assert!(checked > 20, "{checked} values");
    }
}

/// Golden text of the runs (as the lanes' hover blocks), the period and the episodes and sessions (as the Explain
/// panel) of both resolutions, from the fixtures that mirror the console host's goldens.
#[test]
fn the_run_texts_match_their_goldens() {
    use perfy::ui::pages::timeline;
    let p = profile(LIGHT);
    for (fixture, file) in [
        (seconds(), "timeline-runs-seconds.txt"),
        (minutes(), "timeline-runs-minutes.txt"),
    ] {
        let devices = perfy::ui::device_names::DeviceNames::default();
        let dated = false;
        let mut lines: Vec<String> = fixture
            .runs
            .iter()
            .map(|r| timeline::run_lines(r, &p, dated, &devices).join(" | "))
            .collect();
        lines.extend(timeline::period_lines(&timeline::period_block(
            &fixture.clone().into(),
            &p,
            &devices,
        )));
        lines.extend(
            fixture
                .episodes
                .iter()
                .map(|e| timeline::episode_text(e, &p, false, &devices)),
        );
        lines.extend(
            fixture
                .sessions
                .iter()
                .map(|s| timeline::session_text(s, &p, false, &devices)),
        );
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/golden")
            .join(file);
        perfy_testkit::golden::assert_text(&path, &(lines.join("\n") + "\n"));
    }
}

/// Reported 2026-10-10: after 10 minutes the 15-minute Timeline was two-thirds empty, because the page asked for
/// its range only when a setting changed. While it follows live data it asks again as the clock moves (every
/// 15 s for 15 min), each request ending at the clock; a range the user stepped back from stays where it is.
#[test]
fn a_followed_timeline_asks_again_as_the_clock_moves() {
    let end = last_tick(&trace());
    let clock = Arc::new(perfy_model::time::ManualClock::new(end));
    let (source, asked) = Labelled::new(seconds());
    let app = App::new(perfy::ui::app::AppConfig {
        feed: Box::new(perfy::ui::source::session::InlineFeed::new(source)),
        clock: Arc::clone(&clock) as Arc<dyn perfy_model::time::Clock>,
        zone: zone(),
        prefs_store: None,
        prefs: perfy::ui::prefs::Prefs {
            theme: DARK.theme,
            number_style: DARK.numbers,
        },
        local: Box::new(perfy::ui::local::FixedLocal::default()),
        endpoint: None,
        reconnector: None,
    });
    let mut h = harness(app);
    h.run();
    open(&mut h, "Bottlenecks");
    h.get_by_label("15 min").click();
    h.run();
    let last_to = || {
        asked
            .lock()
            .expect("lock")
            .timelines
            .last()
            .expect("a Bottlenecks request")
            .to
    };
    let before = asked.lock().expect("lock").timelines.len();
    // Ten minutes in 5 s steps, as a window left open on the page.
    for _ in 0..120 {
        use perfy_model::time::Clock;
        clock.advance_micros(5_000_000);
        h.run();
        let lag = clock.now_utc().micros_since(last_to());
        // Asked again every 15 s (a sixtieth of the range); the test's clock moves in 5 s steps.
        assert!(
            lag <= 20_000_000,
            "the range ends {lag} us before the clock"
        );
    }
    let during = asked.lock().expect("lock").timelines.len() - before;
    assert!((38..=41).contains(&during), "{during} requests in 10 min");
    // Stepped back: no longer following, so no new request however late the clock.
    h.get_by_label("Earlier").click();
    h.run();
    let count = asked.lock().expect("lock").timelines.len();
    clock.advance_micros(120_000_000);
    h.run();
    assert_eq!(asked.lock().expect("lock").timelines.len(), count);
}

/// TL-AGG: the "Strip" selector exists in both themes, "Per second" is the default for the 15 minutes, and each
/// choice changes the resolution of the request: 1 min, 5 min and 30 min ask per minute. Item 297: a resolution
/// answered already is not asked again (one request per key of the window's Timeline cache).
#[test]
fn the_strip_selector_changes_the_resolution_of_the_request_in_both_themes() {
    for look in [DARK, LIGHT] {
        let (source, asked) = Labelled::new(minutes());
        let mut h = timeline_harness(source, look);
        let pers = |asked: &Arc<Mutex<Asked>>| -> Vec<TimelinePer> {
            asked
                .lock()
                .expect("lock")
                .timelines
                .iter()
                .map(|r| r.per)
                .collect()
        };
        assert_eq!(pers(&asked), [TimelinePer::Second]);
        for size in ["1 min", "5 min", "30 min"] {
            h.get_by_role_and_label(egui::accesskit::Role::Button, size)
                .click();
            h.run();
            assert_eq!(
                pers(&asked),
                [TimelinePer::Second, TimelinePer::Minute],
                "{size}: per minute, asked once"
            );
            let range = value_of(&h, "Bottlenecks range");
            assert!(range.ends_with(", per minute"), "{range}");
        }
        h.get_by_role_and_label(egui::accesskit::Role::Button, "Per second")
            .click();
        h.run();
        assert_eq!(pers(&asked).len(), 2, "per second is answered already");
        let range = value_of(&h, "Bottlenecks range");
        assert!(range.ends_with(", per second"), "{range}");
    }
}

/// TL-AGG: beyond 6 h the service answers per minute only, so "Per second" is disabled and the request is per minute.
#[test]
fn per_second_is_disabled_beyond_six_hours() {
    let (source, asked) = Labelled::new(minutes());
    let mut h = timeline_harness(source, DARK);
    h.get_by_label("24 h").click();
    h.run();
    let button = h.get_by_role_and_label(egui::accesskit::Role::Button, "Per second");
    assert!(button.accesskit_node().is_disabled());
    assert_eq!(
        asked
            .lock()
            .expect("lock")
            .timelines
            .last()
            .expect("a request")
            .per,
        TimelinePer::Minute
    );
}

/// Fifteen minutes of minute runs with mixed workloads (2 and 3 are named by `workload_text`): 0-300 s is 80 %
/// workload 2 and 20 % workload 3; 300-600 s holds 120 s without a workload, 60 s of workload 3 and 120 s not
/// recorded; 600-900 s holds 60 s of workload 2 and 240 s not recorded.
fn mixed_workloads() -> TimelineReply {
    let mut r = with_episodes(
        vec![
            run(0, 240, LabelState::Limited, Some("GPU"), Some(2), 0.8, None),
            run(
                240,
                300,
                LabelState::Limited,
                Some("CPU_ALL"),
                Some(3),
                0.8,
                None,
            ),
            run(300, 420, LabelState::Idle, None, None, 0.8, None),
            run(
                420,
                480,
                LabelState::Limited,
                Some("CPU_ALL"),
                Some(3),
                0.8,
                None,
            ),
            run(
                600,
                660,
                LabelState::Limited,
                Some("GPU"),
                Some(2),
                0.8,
                None,
            ),
        ],
        TimelinePer::Minute,
    );
    r.to = t(900);
    r.episodes.clear();
    r.sessions.clear();
    r
}

/// The point of the lanes' plot at lane `lane` (0 is Workload) and `secs` seconds into the 900 s of the fixture.
fn lane_point(h: &Harness<'static, App>, lane: usize, secs: f32) -> egui::Pos2 {
    let rect = h.get_by_label("Bottlenecks lanes").rect();
    egui::pos2(
        rect.left() + rect.width() * secs / 900.0,
        rect.top() + 16.0 + 18.0 * lane as f32 + 9.0,
    )
}

/// Moves the pointer to `p` and lets the tooltip appear.
fn hover_at(h: &mut Harness<'static, App>, p: egui::Pos2) {
    h.event(egui::Event::PointerMoved(p));
    h.run_steps(60);
}

fn click_at(h: &mut Harness<'static, App>, p: egui::Pos2) {
    h.event(egui::Event::PointerMoved(p));
    for pressed in [true, false] {
        h.event(egui::Event::PointerButton {
            pos: p,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        });
    }
    h.run_steps(4);
}

fn shows(h: &Harness<'static, App>, text: &str) -> bool {
    h.query_all_by_label_contains(text).next().is_some()
}

/// TL-AGG: at 5 min the Workload, Limited by and Not recorded lanes all draw bins: hovering one gives the shares of
/// its seconds (workloads, limiters, the part not recorded), in both themes.
#[test]
fn every_lane_hovers_its_bin_with_shares_in_both_themes() {
    use perfy::ui::pages::timeline::workload_text;
    for look in [DARK, LIGHT] {
        let (source, _) = Labelled::new(mixed_workloads());
        let mut h = timeline_harness(source, look);
        h.get_by_role_and_label(egui::accesskit::Role::Button, "5 min")
            .click();
        h.run();
        let (w2, w3) = (workload_text(Some(2)), workload_text(Some(3)));
        let cases = [
            (
                0,
                150.0,
                format!("Workload: {w2} 80\u{a0}%, {w3} 20\u{a0}%"),
            ),
            (
                0,
                450.0,
                format!("Workload: No workload 67\u{a0}%, {w3} 33\u{a0}%"),
            ),
            (
                1,
                150.0,
                "Limited by: GPU 80\u{a0}%, CPU (all cores) 20\u{a0}%".to_owned(),
            ),
            (2, 450.0, "Not recorded: 40\u{a0}%".to_owned()),
            (2, 750.0, "Not recorded: 80\u{a0}%".to_owned()),
            (2, 150.0, "Not recorded: 0\u{a0}%".to_owned()),
        ];
        for (lane, secs, text) in cases {
            let p = lane_point(&h, lane, secs);
            hover_at(&mut h, p);
            assert!(shows(&h, &text), "lane {lane} at {secs} s: {text:?}");
            // Moved away, so that the next tooltip is the only one.
            hover_at(&mut h, egui::pos2(1.0, 1.0));
        }
    }
}

/// Item 313: six touching 100 s runs of Compiling, the limiter changing at each and the confidence alternating between
/// 0.9 and 0.5, per second over 900 s; `gap` leaves 100 s without a run after the third.
fn six_compiling_runs(gap: bool) -> TimelineReply {
    let limiters = ["CPU_ALL", "GPU", "CPU_1T", "GPU", "CPU_ALL", "GPU"];
    let runs = limiters
        .iter()
        .enumerate()
        .map(|(i, l)| {
            let from = 100 * i as i64 + if gap && i >= 3 { 100 } else { 0 };
            let confidence = if i % 2 == 0 { 0.9 } else { 0.5 };
            run(
                from,
                from + 100,
                LabelState::Limited,
                Some(l),
                Some(3),
                confidence,
                None,
            )
        })
        .collect();
    let mut r = with_episodes(runs, TimelinePer::Second);
    r.to = t(900);
    r.episodes.clear();
    r.sessions.clear();
    r
}

/// The hover text of the Workload lane at `secs` seconds: whether it gives the stretch `[from, to)` of Compiling in
/// its workload line (item 313).
fn hovers_stretch(
    h: &mut Harness<'static, App>,
    look: Look,
    secs: f32,
    (from, to): (i64, i64),
) -> bool {
    use perfy::ui::pages::timeline::{span_text, workload_text};
    let p = profile(look);
    let line = format!(
        "Workload: {}, {} (",
        workload_text(Some(3)),
        span_text(&p, t(from), t(to), false)
    );
    let at = lane_point(h, 0, secs);
    hover_at(h, at);
    let shown = shows(h, &line);
    // Moved away, so that the next tooltip is the only one.
    hover_at(h, egui::pos2(1.0, 1.0));
    shown
}

/// Item 313: the six touching runs of Compiling are one Workload segment: hovering it over the first or the last run
/// gives the stretch from the first run's start to the last run's end, in both themes.
#[test]
fn touching_runs_of_one_workload_hover_as_one_stretch_in_both_themes() {
    for look in [DARK, LIGHT] {
        let (source, _) = Labelled::new(six_compiling_runs(false));
        let mut h = timeline_harness(source, look);
        assert_eq!(
            (
                hovers_stretch(&mut h, look, 50.0, (0, 600)),
                hovers_stretch(&mut h, look, 550.0, (0, 600)),
            ),
            (true, true)
        );
    }
}

/// Item 313: with "Shade by confidence" on, runs of another confidence keep their own Workload segments: the hover
/// gives no stretch, only the run's own block, in both themes.
#[test]
fn shaded_runs_of_another_confidence_hover_alone_in_both_themes() {
    use perfy::ui::pages::timeline::workload_text;
    for look in [DARK, LIGHT] {
        let (source, _) = Labelled::new(six_compiling_runs(false));
        let mut h = timeline_harness(source, look);
        h.get_by_label("Shade by confidence").click();
        h.run();
        let at = lane_point(&h, 0, 250.0);
        hover_at(&mut h, at);
        let plain = format!("Workload: {}", workload_text(Some(3)));
        assert_eq!(
            (shows(&h, &plain), shows(&h, &format!("{plain}, "))),
            (true, false)
        );
    }
}

/// Item 313: a gap between the third and the fourth run keeps a Workload segment either side of it, each hovering its
/// own stretch, in both themes.
#[test]
fn a_gap_keeps_two_workload_stretches_in_both_themes() {
    for look in [DARK, LIGHT] {
        let (source, _) = Labelled::new(six_compiling_runs(true));
        let mut h = timeline_harness(source, look);
        assert_eq!(
            (
                hovers_stretch(&mut h, look, 150.0, (0, 300)),
                hovers_stretch(&mut h, look, 550.0, (400, 700)),
            ),
            (true, true)
        );
    }
}

/// Item 313: in 5 min strips, the two touching bins of Compiling are one Workload segment: hovering either bin gives
/// its own span and shares, then the segment's span from 0 to 600 s, in both themes.
#[test]
fn touching_bins_of_one_workload_hover_their_stretch_in_both_themes() {
    use perfy::ui::pages::timeline::{span_text, workload_text};
    for look in [DARK, LIGHT] {
        let mut r = six_compiling_runs(false);
        r.per = TimelinePer::Minute;
        let (source, _) = Labelled::new(r);
        let mut h = timeline_harness(source, look);
        h.get_by_role_and_label(egui::accesskit::Role::Button, "5 min")
            .click();
        h.run();
        let p = profile(look);
        let line = format!(
            "Mostly {}, {} (",
            workload_text(Some(3)),
            span_text(&p, t(0), t(600), false)
        );
        let mut seen = Vec::new();
        for secs in [50.0, 550.0] {
            let at = lane_point(&h, 0, secs);
            hover_at(&mut h, at);
            seen.push(shows(&h, &line));
            // Moved away, so that the next tooltip is the only one.
            hover_at(&mut h, egui::pos2(1.0, 1.0));
        }
        assert_eq!(seen, [true, true]);
    }
}

/// TL-AGG: a click on a bin of any lane explains the bin's first second; "Per second" keeps the exact runs, so that
/// a click selects the second under the pointer.
#[test]
fn a_click_on_a_bin_of_any_lane_selects_its_first_second_in_both_themes() {
    for look in [DARK, LIGHT] {
        let (source, asked) = Labelled::new(mixed_workloads());
        let mut h = timeline_harness(source, look);
        h.get_by_role_and_label(egui::accesskit::Role::Button, "5 min")
            .click();
        h.run();
        let last = |asked: &Arc<Mutex<Asked>>| {
            *asked
                .lock()
                .expect("lock")
                .explains
                .last()
                .expect("an explain")
        };
        for (lane, secs, first) in [
            (0, 200.0, 0),
            (1, 450.0, 300),
            (2, 750.0, 600),
            (0, 750.0, 600),
        ] {
            let p = lane_point(&h, lane, secs);
            click_at(&mut h, p);
            assert_eq!(last(&asked), t(first), "lane {lane} at {secs} s");
        }
        h.get_by_role_and_label(egui::accesskit::Role::Button, "Per second")
            .click();
        h.run();
        let p = lane_point(&h, 0, 270.0);
        click_at(&mut h, p);
        let at = last(&asked).micros() - t(0).micros();
        assert!(
            (265_000_000..=275_000_000).contains(&at),
            "per second selects the pointer's second, not {at}"
        );
    }
}

/// Every label and value of an AccessKit subtree.
fn all_texts(node: &egui_kittest::kittest::AccessKitNode<'_>, out: &mut Vec<String>) {
    out.extend(node.label());
    out.extend(node.value());
    for c in node.children() {
        all_texts(&c, out);
    }
}

/// Bug class BC-580 (DEC-128): a label line that ran the limit and the confidence together ("CPU (single thread)
/// limited  confidence high (76 %)"). No label of the Timeline or Now reads so, in both themes.
#[test]
fn no_label_runs_the_limit_and_the_confidence_together_in_both_themes() {
    const BAD: [&str; 5] = [
        "limited  confidence",
        "limited confidence",
        "confidence high",
        "confidence medium",
        "confidence low",
    ];
    for look in [DARK, LIGHT] {
        let (source, _) = Labelled::new(seconds());
        let mut timeline = timeline_harness(source, look);
        click_lanes(&mut timeline);
        let now = trace_harness(look); // opens on Now
        for (page, h) in [("Bottlenecks", &timeline), ("Now", &now)] {
            let mut texts = Vec::new();
            all_texts(&h.root().accesskit_node(), &mut texts);
            assert!(texts.len() > 20, "{page}: the tree is read");
            for text in &texts {
                for bad in BAD {
                    assert!(!text.contains(bad), "{page}: {text}");
                }
            }
        }
    }
}

/// DEC-128: a second inside a gap shows one line (the cause is not on the wire, so it names the service), with the
/// gap's span and length, and neither the Timeline nor Explain lists per-field absences.
#[test]
fn a_second_in_a_gap_shows_one_not_recorded_line_in_both_themes() {
    for look in [DARK, LIGHT] {
        let mut reply = seconds();
        reply.runs.remove(2); // 64 s to 180 s, around the lanes' centre, which the click selects
        let (source, _) = Labelled::new(reply);
        let mut h = timeline_harness(source, look);
        click_lanes(&mut h);
        let line = value_of(&h, "Explain verdict");
        assert_eq!(
            line,
            format!(
                "Not recorded: no data from the Perfy service (not running, asleep, recording stopped or without sensors) \u{b7} {}\u{2013}{} (1\u{a0}min\u{a0}56\u{a0}s)",
                local(look, 64),
                local(look, 179)
            )
        );
        for absent in [
            "Explain top processes",
            "Explain status",
            "Explain episode",
            "Explain workload",
            "Explain span",
        ] {
            assert!(!has_value(&h, absent), "{absent} is not listed in a gap");
        }
        assert!(value_of(&h, "Bottlenecks cursor").contains("Not recorded: no data"));
        let mut texts = Vec::new();
        all_texts(&h.root().accesskit_node(), &mut texts);
        assert!(
            texts.iter().all(|t| !t.contains(" for this second")),
            "{texts:#?}"
        );
    }
}

/// #88: a gap that reaches into the current stop of recording (the service's settings say since when) is named so
/// in Explain and at the cursor; the Timeline reply itself carries no cause.
#[test]
fn a_gap_of_a_stop_of_recording_is_named_in_both_themes() {
    use perfy_model::retention::Choice;
    use perfy_wire::settings::{MeasuredProfile, Recording, SettingsReply};
    for look in [DARK, LIGHT] {
        let mut reply = seconds();
        reply.runs.remove(2); // 64 s to 180 s
        let (mut source, _) = Labelled::new(reply);
        source.inner = trace_source().with_settings(SettingsReply {
            choice: Choice::KeepSummaries,
            pending: None,
            recording: Recording::Stopped { since: t(64) },
            error: None,
            profile: MeasuredProfile::default(),
        });
        let mut h = timeline_harness(source, look);
        click_lanes(&mut h);
        let line = value_of(&h, "Explain verdict");
        let since = profile(look).date_time(t(64));
        assert!(
            line.starts_with(&format!(
                "Not recorded: recording stopped in Settings since {since}"
            )),
            "{line}"
        );
        assert!(
            value_of(&h, "Bottlenecks cursor").contains("recording stopped in Settings"),
            "{}",
            value_of(&h, "Bottlenecks cursor")
        );
    }
}

/// H3-01 (BC-1056, H3-02): with a workload filter the service sends only that workload's runs, so the time no run
/// covers is recorded time of other workloads: it is drawn on a "Filtered out" lane (not "Not recorded"), worded as
/// filtered at the cursor and in the visible period, and has its own legend entry, in both themes.
#[test]
fn a_workload_filter_draws_its_other_time_as_filtered_out_in_both_themes() {
    for look in [DARK, LIGHT] {
        let mut reply = seconds();
        reply.runs = vec![
            run(0, 60, LabelState::Unconstrained, None, Some(3), 0.7, None),
            run(
                180,
                240,
                LabelState::Unconstrained,
                None,
                Some(3),
                0.7,
                None,
            ),
        ];
        reply.workload = Some(3);
        reply.notes = vec![Line::cut(
            "Only Compiling is shown: 2 min 00 s of other workloads or idle time in the range are left out by the filter",
        )];
        let (source, _) = Labelled::new(reply);
        let mut h = timeline_harness(source, look);
        let nb = "\u{a0}";
        // The lane and, in the legend, its entry.
        assert_eq!(lane_names(&h), ["Workload", "Limited by", "Filtered out"]);
        assert!(
            h.query_by_label("Legend: Filtered out, very faint grey")
                .is_some()
        );
        // Item 594: the hatched Not recorded entry is for the unfiltered lane only.
        assert!(h.query_by_label_contains("Legend: Not recorded").is_none());
        assert_eq!(
            value_of(&h, "Visible period summary"),
            format!("1 episode \u{b7} Filtered out: 2{nb}min{nb}00{nb}s")
        );
        // Review 623 (A-07): the heading's base is the filtered workload's time, not the labelled time (the other
        // 2 min are labelled, as other workloads, and filtered out).
        assert_eq!(
            value_of(&h, "Visible period"),
            format!("Visible period (4{nb}min{nb}00{nb}s, 2{nb}min{nb}00{nb}s of Compiling)")
        );
        click_lanes(&mut h);
        for node in ["Bottlenecks cursor", "Explain verdict"] {
            let text = value_of(&h, node);
            assert!(
                text.contains("Filtered out (Compiling only)"),
                "{node}: {text}"
            );
            assert!(!text.contains("Not recorded"), "{node}: {text}");
        }
        let mut texts = Vec::new();
        all_texts(&h.root().accesskit_node(), &mut texts);
        assert!(
            texts.iter().all(|t| !t.contains("Not recorded")),
            "{texts:#?}"
        );
    }
}

/// H3-04 (BC-1057): the service's refusal of the Timeline request reads as what the page could not do and the
/// service's sentence, never as "The service reported an error" or with the protocol's code name, in both themes.
#[test]
fn a_refused_timeline_request_reads_as_a_sentence_in_both_themes() {
    use perfy_ipc::client::ClientError;
    use perfy_wire::ui::{ErrorCode, ErrorReply};
    for look in [DARK, LIGHT] {
        let (mut source, _) = Labelled::new(seconds());
        source.timeline_error = Some(SourceError::from(ClientError::Server(ErrorReply {
            req_id: Some(1),
            code: ErrorCode::BadRequest,
            detail: "a timeline per minute covers at most 31 days".to_owned(),
        })));
        let h = timeline_harness(source, look);
        let mut texts = Vec::new();
        all_texts(&h.root().accesskit_node(), &mut texts);
        let sentence = "The Bottlenecks page could not be loaded: the service did not accept this request: a timeline \
                        per minute covers at most 31 days";
        assert!(texts.iter().any(|t| t == sentence), "{texts:#?}");
        assert!(
            texts
                .iter()
                .all(|t| !t.contains("reported an error") && !t.contains("BadRequest")),
            "{texts:#?}"
        );
    }
}

/// Without a filter, the legend has no filtered-out entry and the lane is still "Not recorded".
#[test]
fn without_a_filter_the_uncovered_time_is_still_not_recorded_in_both_themes() {
    for look in [DARK, LIGHT] {
        let (source, _) = Labelled::new(seconds());
        let h = timeline_harness(source, look);
        assert!(h.query_by_label_contains("Legend: Filtered out").is_none());
        assert!(
            h.query_by_label("Legend: Not recorded, hatched, in the Not recorded lane")
                .is_some()
        );
        assert_eq!(lane_names(&h), ["Workload", "Limited by", "Not recorded"]);
    }
}

/// DEC-128: the visible period is a block of its own nodes: a heading with the length, a sub-heading per workload
/// by time, a row per limiter by share, and the closing line with the gaps' total length, in both themes.
#[test]
fn the_visible_period_is_a_block_of_headings_rows_and_a_gap_line_in_both_themes() {
    for look in [DARK, LIGHT] {
        let mut reply = seconds();
        // 64-180 s Compiling (CPU), a gap of 60 s, then 240-300 s Compiling limited by the GPU.
        reply.runs.truncate(3);
        reply.runs.push(run(
            240,
            300,
            LabelState::Limited,
            Some("GPU 1002:7550"),
            Some(3),
            0.8,
            None,
        ));
        reply.runs.remove(0);
        reply.runs.remove(0);
        reply.from = t(64);
        reply.to = t(300);
        let (source, _) = Labelled::new(reply);
        let h = timeline_harness(source, look);
        let nb = "\u{a0}";
        assert_eq!(
            value_of(&h, "Visible period"),
            format!("Visible period (3{nb}min{nb}56{nb}s, 2{nb}min{nb}56{nb}s labelled)")
        );
        assert_eq!(
            value_of(&h, "Visible period workload 1"),
            format!("Compiling \u{b7} 2{nb}min{nb}56{nb}s (100{nb}%)")
        );
        assert_eq!(
            value_of(&h, "Visible period row 1.1"),
            format!("Limited by CPU (all cores) \u{b7} 66{nb}%")
        );
        assert_eq!(
            value_of(&h, "Visible period row 1.2"),
            format!("Limited by GPU \u{b7} 34{nb}%")
        );
        assert_eq!(
            value_of(&h, "Visible period summary"),
            format!("1 episode \u{b7} Not recorded: 1 gap (1{nb}min{nb}00{nb}s)")
        );
    }
}

/// The names of the lane labels shown, in the gutter left of the plot (the legend's entries of the same words, such as
/// "Not recorded" and "Filtered out", stand under it).
fn lane_names(h: &Harness<'static, App>) -> Vec<String> {
    let plot = h.get_by_label("Bottlenecks lanes").rect();
    h.query_all_by_role(egui::accesskit::Role::Label)
        .filter(|n| n.rect().right() <= plot.left() + 0.5)
        .filter_map(|n| n.value())
        .filter(|v| {
            [
                "Workload",
                "Limited by",
                "AI phase",
                "Not recorded",
                "Filtered out",
                "Events",
                "Hard page faults",
            ]
            .iter()
            .any(|l| v == l || v.starts_with("CPU ("))
        })
        .collect()
}

/// DEC-131: "Show details" is off by default, and then only the Workload, Limited by and Not recorded lanes are
/// drawn; switching it on adds the resource, tag and events lanes, and the choice is kept in ui.toml for the next
/// session, in both themes.
#[test]
fn show_details_adds_the_resource_and_tag_lanes_and_is_kept_in_both_themes() {
    use perfy::ui::prefs::PrefsStore;
    use perfy::ui::source::session::InlineFeed;
    for look in [DARK, LIGHT] {
        let dir = TempDir::new("timeline-details");
        let path = dir.0.join("Perfy").join("ui.toml");
        let new = |first: bool| {
            let mut reply = seconds();
            reply.runs[2].tags = vec![name("paging")];
            let (source, _) = Labelled::new(reply);
            let mut h = harness(app(
                Box::new(InlineFeed::new(source)),
                look,
                Some(PrefsStore::at(&path)),
                None,
            ));
            h.run();
            if first {
                open(&mut h, "Bottlenecks");
            }
            h.run();
            h
        };
        let mut h = new(true);
        assert_eq!(lane_names(&h), ["Workload", "Limited by", "Not recorded"]);
        show_details(&mut h);
        let shown = lane_names(&h);
        for lane in [
            "Workload",
            "Limited by",
            "Events",
            "Not recorded",
            "Hard page faults",
        ] {
            assert!(shown.iter().any(|n| n == lane), "{lane}: {shown:?}");
        }
        assert!(shown.iter().any(|n| n.starts_with("CPU (")), "{shown:?}");
        h.state_mut().save_view();
        let again = new(false); // the page shown is kept too
        assert!(
            lane_names(&again).iter().any(|n| n == "Hard page faults"),
            "the choice is kept"
        );
    }
}

/// BC-602 (TL-31D): a Custom range of 31 local calendar days is 31 days less an hour across the spring change and 31
/// days and an hour across the autumn change. Both are asked within the service's limit (31 days per minute once the
/// service rounds it to whole minutes): the first whole, the second as its last 31 days with a note (SD9, item 297;
/// before, the window refused it).
#[test]
fn a_custom_range_across_a_clock_change_is_asked_within_the_limit_in_both_themes() {
    let retype = |h: &mut Harness<'static, App>, name: &str, text: &str| {
        let role = egui::accesskit::Role::TextInput;
        h.get_by_role_and_label(role, name).click();
        h.run();
        h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::A);
        h.run();
        h.get_by_role_and_label(role, name).type_text(text);
        h.run();
    };
    for look in [DARK, LIGHT] {
        let (source, asked) = Labelled::new(seconds());
        let mut h = timeline_harness(source, look);
        h.get_by_label("Custom").click();
        h.run();
        let last =
            |asked: &Arc<Mutex<Asked>>| asked.lock().expect("lock").timelines.last().copied();
        // 2026-03-29 02:00 -> 03:00 (Europe): 31 local days from the 20th to the 20th of the next month.
        retype(&mut h, "From", "2026-03-20 00:00");
        retype(&mut h, "To", "2026-04-20 00:00");
        h.get_by_label("Show").click();
        h.run();
        let r = last(&asked).expect("a request");
        assert_eq!(r.per, TimelinePer::Minute);
        assert!(within_31_days((r.from, r.to)), "{:?} asked", (r.from, r.to));
        assert!(!has_value(&h, "Bottlenecks range note"), "the whole range");
        // 2025-10-26 03:00 -> 02:00: 31 local days are 31 days and an hour.
        let before = asked.lock().expect("lock").timelines.len();
        retype(&mut h, "From", "2025-10-15 00:00");
        retype(&mut h, "To", "2025-11-15 00:00");
        h.get_by_label("Show").click();
        h.run();
        assert!(!has_value(&h, "Bottlenecks custom range"), "not refused");
        assert_eq!(asked.lock().expect("lock").timelines.len(), before + 1);
        let r = last(&asked).expect("a request");
        assert_eq!(r.per, TimelinePer::Minute);
        assert!(within_31_days((r.from, r.to)), "{:?} asked", (r.from, r.to));
        assert_eq!(
            value_of(&h, "Bottlenecks range note"),
            perfy::ui::pages::timeline::RANGE_NOTE
        );
    }
}

/// TL-RUNS-SCROLL: `count` consecutive labelled runs of one minute each.
fn many_runs(count: i64) -> TimelineReply {
    let runs = (0..count)
        .map(|i| {
            let state = if i % 2 == 0 {
                LabelState::Idle
            } else {
                LabelState::Unconstrained
            };
            run(i * 60, (i + 1) * 60, state, None, Some(3), 0.7, None)
        })
        .collect();
    let mut reply = with_episodes(runs, TimelinePer::Second);
    reply.to = t(count * 60);
    reply
}

/// DEC-139 (replaces TL-RUNS-SCROLL): however many runs the reply has, the page lists none of them; the lanes and the
/// Explain panel are the only places that name a run, in both themes.
#[test]
fn many_runs_add_no_rows_to_the_page() {
    const RUNS: i64 = 120;
    for look in [DARK, LIGHT] {
        let (source, _) = Labelled::new(many_runs(RUNS));
        let mut h = timeline_harness(source, look);
        tall(&mut h);
        assert!(
            !has_value(&h, "Run 1") && !has_value(&h, &format!("Run {RUNS}")),
            "no run rows"
        );
        let bottom = h.get_by_label("Visible period summary").rect().bottom();
        let page = h.get_by_label("Bottlenecks lanes").rect().top();
        assert!(
            bottom - page < 700.0,
            "the page ends {} points under the lanes",
            bottom - page
        );
    }
}

/// AI.4: a period with local AI seconds has an "AI phase" lane after "Limited by", without "Show details"; a period
/// without has none, in both themes.
#[test]
fn the_ai_phase_lane_appears_with_ai_seconds_only() {
    for look in [DARK, LIGHT] {
        let mut reply = seconds();
        reply.runs[1].workload = Some(4);
        reply.runs[1].tags = vec![name("generate")];
        let (source, _) = Labelled::new(reply);
        let h = timeline_harness(source, look);
        assert_eq!(
            lane_names(&h),
            ["Workload", "Limited by", "AI phase", "Not recorded"]
        );
        let (source, _) = Labelled::new(seconds());
        let h = timeline_harness(source, look);
        assert_eq!(lane_names(&h), ["Workload", "Limited by", "Not recorded"]);
    }
}

/// DEC-139: a click on the lanes opens the details of the run, the episode and the session under it in the Explain
/// panel (span, workload, limiter with confidence, top processes), the panel being the lanes' text equivalent, in
/// both themes.
#[test]
fn a_click_on_a_segment_explains_its_run_episode_and_session_in_both_themes() {
    for look in [DARK, LIGHT] {
        let (source, _) = Labelled::new(seconds());
        let mut h = timeline_harness(source, look);
        assert!(!has_value(&h, "Explain span"), "nothing before the click");
        assert!(
            h.query_all_by_label("Open in Sessions & events")
                .next()
                .is_none(),
            "no link before the click"
        );
        click_lanes(&mut h);
        assert_eq!(value_of(&h, "Explain workload"), "Workload: Compiling");
        assert_eq!(
            value_of(&h, "Explain verdict"),
            "Limited by: CPU (all cores), high confidence (80\u{a0}%)"
        );
        // One "how long" row: the limiter's episode (the run's own span is in its hover text).
        assert_eq!(
            value_of(&h, "Explain episode"),
            format!(
                "{}\u{2013}{} (2\u{a0}min\u{a0}00\u{a0}s)",
                local(look, 60),
                local(look, 179)
            )
        );
        assert!(!has_value(&h, "Explain span"), "no second span row");
        // LUI-33: the shares say what they measure; they are listed once, under the episode.
        assert_eq!(
            value_of(&h, "Explain top processes"),
            "Top processes by CPU time: cl.exe 27\u{a0}%"
        );
        let episode = h.get_by_label("Explain episode").rect();
        let programs = h.get_by_label("Explain top processes").rect();
        let session = h.get_by_label("Explain session").rect();
        assert!(
            episode.bottom() <= programs.top() + 0.5 && programs.bottom() <= session.top() + 0.5,
            "the programs under the episode: {episode:?} {programs:?} {session:?}"
        );
        assert_eq!(
            value_of(&h, "Explain session"),
            format!(
                "Compiling, {}\u{2013}{} (2\u{a0}min\u{a0}00\u{a0}s)",
                local(look, 60),
                local(look, 179)
            )
        );
        h.get_by_label("Open in Sessions & events");
    }
}

/// D1 of the Explain remodel: the hover texts keep what the rows leave out (the episode's confidence and the
/// run's span; the session's limiter shares and its programs when the episode's are listed).
#[test]
fn the_rows_keep_the_hidden_fields_in_their_hover_texts() {
    use perfy::ui::pages::timeline::{how_long_row, session_row};
    let p = profile(LIGHT);
    let devices = perfy::ui::device_names::DeviceNames::default();
    let reply = seconds();
    let row = how_long_row(&reply.runs[2], reply.episodes.first(), &p, false, &devices);
    assert_eq!(row.label, "CPU (all cores) episode");
    assert_eq!(
        row.hover,
        [
            "Limited by: CPU (all cores), high confidence (79\u{a0}%)".to_owned(),
            "Sustained: on for 60\u{a0}s or more".to_owned(),
            "Workload: Compiling".to_owned(),
            format!(
                "Same label: {}\u{2013}{} (1\u{a0}min\u{a0}56\u{a0}s)",
                p.time(t(64)),
                p.time(t(179))
            ),
        ]
    );
    let row = how_long_row(&reply.runs[0], None, &p, false, &devices);
    assert_eq!((row.label.as_str(), row.hover.len()), ("Idle", 0));
    let row = session_row(&reply.sessions[0], &p, false, &devices, false);
    assert_eq!(
        row.hover,
        [
            "Limited by: CPU (all cores) 97\u{a0}% of the time",
            "Top CPU time: cl.exe 27\u{a0}%"
        ]
    );
}

/// D1: an idle second reads "No workload" and "Not limited (idle)", with the span of the idle time and no
/// session row; a capped second names vsync and the span of the capped time. In both themes.
#[test]
fn idle_and_capped_seconds_give_their_state_and_its_span_in_both_themes() {
    for look in [DARK, LIGHT] {
        let (source, _) = Labelled::new(seconds());
        let mut h = timeline_harness(source, look);
        click_lanes(&mut h);
        h.key_press(egui::Key::ArrowRight);
        h.run();
        assert_eq!(value_of(&h, "Explain workload"), "No workload");
        assert_eq!(
            value_of(&h, "Explain verdict"),
            "Not limited (idle), high confidence (75\u{a0}%)"
        );
        assert_eq!(
            value_of(&h, "Explain span"),
            format!(
                "{}\u{2013}{} (1\u{a0}min\u{a0}00\u{a0}s)",
                local(look, 180),
                local(look, 239)
            )
        );
        for absent in [
            "Explain session",
            "Explain episode",
            "Explain frame rates",
            "Explain tags",
        ] {
            assert!(!has_value(&h, absent), "{absent}");
        }
        let mut reply = seconds();
        reply.runs[2].state = LabelState::Capped;
        reply.runs[2].limiter = None;
        reply.runs[2].reason = Some(name("CAPPED_VSYNC"));
        let (source, _) = Labelled::new(reply);
        let mut h = timeline_harness(source, look);
        click_lanes(&mut h);
        assert_eq!(
            value_of(&h, "Explain verdict"),
            "Capped by vsync, high confidence (80\u{a0}%)"
        );
        assert!(!has_value(&h, "Explain reason"), "vsync is in the verdict");
        assert!(!has_value(&h, "Explain episode"), "not the limiter's");
        assert_eq!(
            value_of(&h, "Explain span"),
            format!(
                "{}\u{2013}{} (1\u{a0}min\u{a0}56\u{a0}s)",
                local(look, 64),
                local(look, 179)
            )
        );
    }
}

/// D1: a reason other than the highest score stays in words under the verdict, in both themes.
#[test]
fn a_tie_break_is_given_as_the_reason_in_both_themes() {
    for look in [DARK, LIGHT] {
        let mut reply = seconds();
        reply.runs[2].reason = Some(name("TIE_BREAK"));
        let (source, _) = Labelled::new(reply);
        let mut h = timeline_harness(source, look);
        click_lanes(&mut h);
        assert_eq!(
            value_of(&h, "Explain reason"),
            "Reason: tie broken by priority"
        );
    }
}

/// D1: the header is one row: the second, then "Measurements" and "Sessions & events", whose accessible names are
/// the full actions; it wraps under the second when the panel is narrow. The panel lays out without overlap or
/// overflow beside the lanes at 1280 points and under them at the narrowest window, in both themes.
#[test]
fn the_explain_header_and_rows_fit_beside_and_under_the_lanes_in_both_themes() {
    use perfy::ui::pages::timeline::{OPEN_IN_SESSIONS, SHOW_IN_MEASUREMENTS};
    for look in [DARK, LIGHT] {
        let mut reply = seconds();
        reply.sessions[0].fps_p50 = Some(142.0);
        reply.sessions[0].fps_p1 = Some(97.0);
        reply.runs[2].tags = vec![name("paging"), name("stutter")];
        let (mut source, _) = Labelled::new(reply);
        // Item 282: the score rows, with long names (three disks the inventory does not name, each on).
        for s in 0..240 {
            let mut busy = gpu_second();
            busy.resources.retain(|r| r.0 != "disk");
            busy.resources.push(("disk", 0.5, 1.0));
            source.records.insert(t(s).micros(), busy);
        }
        source.disks = 2;
        let mut h = timeline_harness(source, look);
        for (width, height) in [(1280.0, 900.0), (640.0, 900.0)] {
            h.set_size(egui::vec2(width, height));
            h.run_steps(3);
            click_lanes(&mut h);
            h.run_steps(3);
            assert!(score_rows(&h).len() >= 8, "{width}: the rows are drawn");
            let heading = h.get_by_label("Explain heading").rect();
            let measurements = h.get_by_label(SHOW_IN_MEASUREMENTS).rect();
            let sessions = h.get_by_label(OPEN_IN_SESSIONS).rect();
            assert!(
                (measurements.center().y - heading.center().y).abs() < 6.0,
                "{width}: the first button is on the heading's row"
            );
            assert!(sessions.top() >= heading.top() - 0.5, "{width}");
            for (node, text) in [
                (SHOW_IN_MEASUREMENTS, "Measurements"),
                (OPEN_IN_SESSIONS, "Sessions & events"),
            ] {
                let shapes = h.output().shapes.clone();
                let drawn = flat(&shapes).iter().any(|s| {
                    matches!(s, egui::Shape::Text(t) if t.galley.text() == text
                        && h.get_by_label(node).rect().contains(t.pos + t.galley.rect.center().to_vec2()))
                });
                assert!(drawn, "{width}: {node} shows {text:?}");
            }
            let faults = common::layout::faults(&h);
            assert!(faults.is_empty(), "{look:?} {width}: {faults:#?}");
        }
    }
}

/// DEC-139: "Open in Sessions & events" opens that page on the session under the click, which it opens; a second
/// outside any session opens the run's span, both themes.
#[test]
fn open_in_sessions_opens_the_session_or_the_span_in_both_themes() {
    for look in [DARK, LIGHT] {
        let (source, _) = Labelled::new(seconds());
        let mut h = timeline_harness(source, look);
        click_lanes(&mut h);
        h.get_by_label("Open in Sessions & events").click();
        h.run();
        assert_eq!(h.state().page, perfy::ui::app::Page::Sessions);
        assert_eq!(
            value_of(&h, "Sessions range"),
            format!(
                "Range: {} to {}",
                profile(look).date_time(t(60)),
                profile(look).date_time(t(180))
            )
        );
        h.get_by_label("Bottlenecks selection");
        // A run outside any session: the idle run after the build.
        let (source, _) = Labelled::new(seconds());
        let mut h = timeline_harness(source, look);
        click_lanes(&mut h);
        h.key_press(egui::Key::ArrowRight);
        h.run();
        assert!(!has_value(&h, "Explain session"), "no session covers it");
        h.get_by_label("Open in Sessions & events").click();
        h.run();
        assert_eq!(h.state().page, perfy::ui::app::Page::Sessions);
        assert_eq!(
            value_of(&h, "Sessions range"),
            format!(
                "Range: {} to {}",
                profile(look).date_time(t(180)),
                profile(look).date_time(t(240))
            )
        );
    }
}

/// DEC-139: a second in a gap has no link to the Sessions page, which would show nothing.
#[test]
fn a_second_in_a_gap_has_no_link_to_sessions() {
    let mut reply = seconds();
    reply.runs.truncate(2);
    reply.sessions.clear();
    reply.episodes.clear();
    let (source, _) = Labelled::new(reply);
    let mut h = timeline_harness(source, DARK);
    click_lanes(&mut h);
    assert!(
        h.query_all_by_label("Open in Sessions & events")
            .next()
            .is_none()
    );
}

/// Runs frames until Measurements holds an answer to its query.
fn measurements_answered(h: &mut Harness<'static, App>) {
    for _ in 0..40 {
        if h.state().history_answered() {
            break;
        }
        h.run_steps(2);
    }
    h.run_steps(2);
    assert!(h.state().history_answered(), "Measurements has its answer");
}

/// `reply` moved by `by` µs: its range, runs, episodes, sessions and events.
fn shifted(mut reply: TimelineReply, by: i64) -> TimelineReply {
    let s = |t: Timestamp| Timestamp::from_micros(t.micros() + by);
    (reply.from, reply.to) = (s(reply.from), s(reply.to));
    for r in &mut reply.runs {
        (r.from, r.to) = (s(r.from), s(r.to));
    }
    for e in &mut reply.episodes {
        (e.start, e.end) = (s(e.start), s(e.end));
    }
    for x in &mut reply.sessions {
        (x.start, x.end) = (s(x.start), s(x.end));
    }
    for e in &mut reply.events {
        e.at = s(e.at);
    }
    reply
}

/// The `seconds` reply moved into the 15 minutes Measurements and Bottlenecks share by default (item 297): its 4
/// minutes end a minute before the trace's last whole second, so that a second selected on one page lies in the
/// range of the other.
fn recent() -> TimelineReply {
    let end = last_tick(&trace()).micros().div_euclid(1_000_000) * 1_000_000;
    shifted(seconds(), end - 300_000_000 - t(0).micros())
}

/// N25, SD10 (item 297): "Show in Measurements" on the Explain panel switches to Measurements on the range both pages
/// share (before, it chose the 10 minutes around the second), with the cursor placed and held on the selected
/// second, in both themes.
#[test]
fn show_in_measurements_keeps_the_shared_range_with_the_cursor_on_the_second_in_both_themes() {
    for look in [DARK, LIGHT] {
        let (source, asked) = Labelled::new(recent());
        let mut h = timeline_harness(source, look);
        // Nothing is selected yet: no link.
        assert!(
            h.query_by_label(perfy::ui::pages::timeline::SHOW_IN_MEASUREMENTS)
                .is_none()
        );
        click_lanes(&mut h);
        let at = asked
            .lock()
            .expect("lock")
            .explains
            .last()
            .copied()
            .expect("a second");
        // Through AccessKit, so that no pointer rests on a plot of Measurements once the page switches.
        h.get_by_label(perfy::ui::pages::timeline::SHOW_IN_MEASUREMENTS)
            .click_accesskit();
        h.run();
        assert_eq!(h.state().page, perfy::ui::app::Page::History);
        measurements_answered(&mut h);
        assert_eq!(
            value_of(&h, "Measurements cursor"),
            format!("Cursor: {}", profile(look).time(at))
        );
        // The shared preset, following live data, not a span around the second.
        assert_eq!(h.state().history_span(), None);
        assert!(chosen(&h, "15 min"));
        assert!(ticked(&h, "Follow live"));
        // The cursor is drawn and named on the charts while the pointer is away.
        let chart = h
            .query_all_by_label_contains("Measurements ")
            .filter_map(|n| n.value())
            .find(|v| v.starts_with("cursor "));
        assert_eq!(chart, Some(format!("cursor {}", profile(look).time(at))));
        // The button of the readout is there to go back.
        assert!(
            !h.get_by_role_and_label(egui::accesskit::Role::Button, "What limited this?")
                .accesskit_node()
                .is_disabled()
        );
    }
}

/// N25, SD10 (item 297): "What limited this?" on the cursor's readout switches to Bottlenecks on the range both pages
/// share (before, the hour around the second), with the second selected and Explain open (and asked); the runs of
/// the range are answered already, so that no Timeline request is sent, in both themes.
#[test]
fn what_limited_this_keeps_the_shared_range_with_explain_open_in_both_themes() {
    for look in [DARK, LIGHT] {
        let (source, asked) = Labelled::new(recent());
        let mut h = timeline_harness(source, look);
        click_lanes(&mut h);
        let at = asked
            .lock()
            .expect("lock")
            .explains
            .last()
            .copied()
            .expect("a second");
        // Through AccessKit, so that no pointer rests on a plot of Measurements once the page switches.
        h.get_by_label(perfy::ui::pages::timeline::SHOW_IN_MEASUREMENTS)
            .click_accesskit();
        h.run();
        measurements_answered(&mut h);
        let timelines = asked.lock().expect("lock").timelines.clone();
        asked.lock().expect("lock").explains.clear();
        h.get_by_label("What limited this?").click();
        h.run();
        assert_eq!(h.state().page, perfy::ui::app::Page::Timeline);
        assert_eq!(value_of(&h, "Explain heading"), profile(look).time(at));
        assert_eq!(
            asked.lock().expect("lock").explains.last().copied(),
            Some(at)
        );
        assert!(
            value_of(&h, "Bottlenecks lanes").starts_with(&profile(look).time(at)),
            "the second is selected on the lanes"
        );
        assert_eq!(
            asked.lock().expect("lock").timelines,
            timelines,
            "the shared range, answered already"
        );
        let range = value_of(&h, "Bottlenecks range");
        assert!(range.contains("(15\u{a0}min\u{a0}00\u{a0}s)"), "{range}");
        assert!(chosen(&h, "15 min"));
    }
}

/// The cursor values the charts of Measurements name ("cursor 10:24:23"), one per chart that draws a cursor.
fn chart_cursors(h: &Harness<'static, App>) -> Vec<String> {
    h.query_all_by_label_contains("Measurements ")
        .filter_map(|n| n.value())
        .filter(|v| v.starts_with("cursor "))
        .collect()
}

/// SD10 (item 297): after "Show in Measurements", a pointer at rest on a plot of Measurements (where the button of
/// Bottlenecks was) neither moves the cursor placed on the second nor draws one of its own: every chart names the
/// placed second; the cursor goes to the pointer once the pointer moves, or its button is pressed, on a chart, and
/// stays placed after a press elsewhere (on the status line), in both themes. Before, the plot under the resting
/// pointer replaced the placed cursor at once.
#[test]
fn a_placed_cursor_holds_until_the_pointer_moves_or_presses_on_a_chart_in_both_themes() {
    for look in [DARK, LIGHT] {
        let (source, asked) = Labelled::new(recent());
        let mut h = source_harness(source, look);
        open(&mut h, "Measurements");
        measurements_answered(&mut h);
        let rest = history_plot_frames(&h)[0].center();
        let elsewhere = h
            .get_by_role_and_label(egui::accesskit::Role::Unknown, "Measurements range")
            .rect()
            .center();
        open(&mut h, "Bottlenecks");
        for case in ["move", "press", "press elsewhere"] {
            click_lanes(&mut h);
            let at = asked
                .lock()
                .expect("lock")
                .explains
                .last()
                .copied()
                .expect("a second");
            let placed = format!("Cursor: {}", profile(look).time(at));
            // The pointer stands where a plot of Measurements will be; the link is clicked without moving it.
            h.event(egui::Event::PointerMoved(rest));
            h.run();
            h.get_by_label(perfy::ui::pages::timeline::SHOW_IN_MEASUREMENTS)
                .click_accesskit();
            h.run_steps(4);
            assert_eq!(h.state().page, perfy::ui::app::Page::History);
            assert_eq!(
                value_of(&h, "Measurements cursor"),
                placed,
                "held while the pointer rests"
            );
            let drawn = chart_cursors(&h);
            assert!(
                !drawn.is_empty()
                    && drawn
                        .iter()
                        .all(|c| *c == format!("cursor {}", profile(look).time(at))),
                "{drawn:?}"
            );
            let press = |h: &mut Harness<'static, App>, pos: egui::Pos2| {
                for pressed in [true, false] {
                    h.event(egui::Event::PointerButton {
                        pos,
                        button: egui::PointerButton::Primary,
                        pressed,
                        modifiers: egui::Modifiers::default(),
                    });
                }
            };
            match case {
                "move" => h.event(egui::Event::PointerMoved(rest + egui::vec2(6.0, 0.0))),
                "press" => press(&mut h, rest),
                _ => {
                    // A press on the status line, then the wheel scrolls the page until the plot stands under the
                    // pointer, which never moved over it.
                    h.event(egui::Event::PointerMoved(elsewhere));
                    h.run();
                    press(&mut h, elsewhere);
                    h.run();
                    h.event(egui::Event::MouseWheel {
                        unit: egui::MouseWheelUnit::Point,
                        delta: egui::vec2(0.0, elsewhere.y - rest.y),
                        phase: egui::TouchPhase::Move,
                        source: egui::MouseWheelSource::Unknown,
                        modifiers: egui::Modifiers::NONE,
                    });
                    h.run_steps(60);
                    let plot = history_plot_frames(&h)[0];
                    assert!(plot.contains(elsewhere), "{plot:?} under {elsewhere:?}");
                }
            }
            h.run_steps(4);
            let pointed = value_of(&h, "Measurements cursor");
            if case == "press elsewhere" {
                assert_eq!(
                    pointed, placed,
                    "{look:?}: held after a press off the charts"
                );
                assert!(
                    chart_cursors(&h)
                        .iter()
                        .all(|c| *c == format!("cursor {}", profile(look).time(at))),
                    "{look:?}"
                );
            } else {
                assert!(
                    pointed.starts_with("Cursor: ") && pointed != placed,
                    "{case}: the pointer's second, {pointed}"
                );
            }
            open(&mut h, "Bottlenecks");
        }
    }
}

/// SD10, BC-2968 (E3 of the review of item 297): after "Show in Measurements", a pointer resting on any plot of the
/// page, not only the first, leaves the cursor placed on the second: every item reports the pointer through one rule
/// of the page (`history::Pointer`), in both themes, the window tall enough for every chart to be in view. The lanes
/// item of item 298, first in the Overview, is one of the rests: its hover moved the cursor under a resting pointer
/// before it went through that rule.
#[test]
fn a_placed_cursor_holds_under_a_pointer_resting_on_any_chart_in_both_themes() {
    for look in [DARK, LIGHT] {
        let (source, asked) = Labelled::new(recent());
        let mut h = source_harness(source, look);
        tall(&mut h);
        open(&mut h, "Measurements");
        measurements_answered(&mut h);
        let mut rests: Vec<egui::Pos2> =
            history_plot_frames(&h).iter().map(|f| f.center()).collect();
        assert!(rests.len() >= 3, "{} plots", rests.len());
        // The middle of the lanes item's Limited by lane.
        let lanes = h.get_by_label(perfy::ui::pages::history::LANES_NODE).rect();
        let on_lanes = egui::pos2(
            lanes.center().x,
            lanes.top() + perfy::ui::lanes::AXIS + perfy::ui::lanes::ROW * 1.5,
        );
        rests.push(on_lanes);
        open(&mut h, "Bottlenecks");
        for rest in rests {
            click_lanes(&mut h);
            let at = asked
                .lock()
                .expect("lock")
                .explains
                .last()
                .copied()
                .expect("a second");
            h.event(egui::Event::PointerMoved(rest));
            h.run();
            h.get_by_label(perfy::ui::pages::timeline::SHOW_IN_MEASUREMENTS)
                .click_accesskit();
            h.run_steps(4);
            assert_eq!(
                value_of(&h, "Measurements cursor"),
                format!("Cursor: {}", profile(look).time(at)),
                "{look:?}: the pointer rests at {rest:?}"
            );
            if rest == on_lanes {
                // No hover text of the lanes under the resting pointer either, as on a chart.
                h.run_steps(60);
                assert!(
                    h.query_all_by_label_contains("Click to hold this second")
                        .next()
                        .is_none(),
                    "{look:?}: no hover text on the lanes"
                );
            }
            open(&mut h, "Bottlenecks");
        }
    }
}

/// SD10, BC-2968 (items 297 and 298): a pointer that moves on the lanes item ends a cursor placed from Bottlenecks, as
/// on a chart: the cursor follows the pointer there and stays with it once it rests, in both themes. Without the end
/// of the placed cursor, the next frame at rest took the placed second again, so that the cursor went back and forth
/// between the pointer and that second.
#[test]
fn a_pointer_moved_on_the_lanes_ends_a_placed_cursor_in_both_themes() {
    for look in [DARK, LIGHT] {
        let (source, asked) = Labelled::new(recent());
        let mut h = source_harness(source, look);
        tall(&mut h);
        open(&mut h, "Measurements");
        measurements_answered(&mut h);
        let lanes = h.get_by_label(perfy::ui::pages::history::LANES_NODE).rect();
        // A tenth of the way along the lanes item's Limited by lane.
        let on_lanes = egui::pos2(
            lanes.left() + lanes.width() * 0.1,
            lanes.top() + perfy::ui::lanes::AXIS + perfy::ui::lanes::ROW * 1.5,
        );
        open(&mut h, "Bottlenecks");
        click_lanes(&mut h);
        let at = asked
            .lock()
            .expect("lock")
            .explains
            .last()
            .copied()
            .expect("a second");
        h.get_by_label(perfy::ui::pages::timeline::SHOW_IN_MEASUREMENTS)
            .click_accesskit();
        h.run_steps(4);
        let placed = format!("Cursor: {}", profile(look).time(at));
        assert_eq!(value_of(&h, "Measurements cursor"), placed, "{look:?}");
        h.event(egui::Event::PointerMoved(on_lanes));
        h.run_steps(2);
        let pointed = value_of(&h, "Measurements cursor");
        assert_ne!(pointed, placed, "{look:?}: the cursor follows the pointer");
        h.run_steps(4);
        assert_eq!(
            value_of(&h, "Measurements cursor"),
            pointed,
            "{look:?}: and stays with it at rest"
        );
    }
}

/// SD6, SD10 (items 297 and 298; E2 of the review of item 297): a click on a lane of Measurements' lanes item selects
/// its second on both pages, as a click on Bottlenecks' lanes does: the readout holds it for "What limited this?" and
/// Bottlenecks, shown next, explains it, in both themes. Before, the click held the second for Measurements' readout
/// only, and Bottlenecks explained nothing new.
#[test]
fn a_click_on_the_lanes_of_measurements_selects_the_second_for_bottlenecks_in_both_themes() {
    for look in [DARK, LIGHT] {
        let (source, asked) = Labelled::new(recent());
        let mut h = source_harness(source, look);
        tall(&mut h);
        open(&mut h, "Measurements");
        measurements_answered(&mut h);
        let lanes = h.get_by_label(perfy::ui::pages::history::LANES_NODE).rect();
        // The Limited by lane (no session zoom there), four fifths of the way along: within the runs of the reply,
        // which Bottlenecks explains (a second its lanes do not hold is not explained).
        click_at(
            &mut h,
            egui::pos2(
                lanes.left() + lanes.width() * 0.8,
                lanes.top() + perfy::ui::lanes::AXIS + perfy::ui::lanes::ROW * 1.5,
            ),
        );
        h.event(egui::Event::PointerMoved(egui::pos2(2.0, 2.0)));
        h.run_steps(3);
        let held = value_of(&h, "Measurements cursor");
        let before = asked.lock().expect("lock").explains.len();
        open(&mut h, "Bottlenecks");
        h.run();
        let explains = asked.lock().expect("lock").explains.clone();
        assert_eq!(
            explains.len(),
            before + 1,
            "{look:?}: Bottlenecks explains the second clicked on Measurements"
        );
        let at = explains.last().copied().expect("an Explain request");
        assert_eq!(
            held,
            format!("Cursor: {}", profile(look).time(at)),
            "{look:?}"
        );
        assert_eq!(
            value_of(&h, "Explain heading"),
            profile(look).time(at),
            "{look:?}"
        );
    }
}

/// Item 297 (DEC-214): Measurements and Bottlenecks share one range, "Follow live", "Back" and selected second:
/// switching pages keeps them, whichever page changed them, in both themes.
#[test]
fn switching_pages_keeps_the_range_follow_live_and_the_second_in_both_themes() {
    for look in [DARK, LIGHT] {
        let (source, asked) = Labelled::new(recent());
        let mut h = timeline_harness(source, look);
        h.get_by_role_and_label(egui::accesskit::Role::RadioButton, "1 h")
            .click();
        h.run();
        click_lanes(&mut h);
        let at = asked
            .lock()
            .expect("lock")
            .explains
            .last()
            .copied()
            .expect("a second");
        let explains = asked.lock().expect("lock").explains.len();
        open(&mut h, "Measurements");
        measurements_answered(&mut h);
        assert!(chosen(&h, "1 h"));
        assert!(ticked(&h, "Follow live"));
        let range = value_of(&h, "Measurements range");
        assert!(range.contains("(1\u{a0}h\u{a0}00\u{a0}min)"), "{range}");
        assert_eq!(
            value_of(&h, "Measurements cursor"),
            format!("Cursor: {}", profile(look).time(at))
        );
        // Back on Bottlenecks: the same range, and the second still selected and explained, not asked again.
        open(&mut h, "Bottlenecks");
        assert!(chosen(&h, "1 h"));
        assert!(ticked(&h, "Follow live"));
        assert!(value_of(&h, "Bottlenecks lanes").starts_with(&profile(look).time(at)));
        assert_eq!(value_of(&h, "Explain heading"), profile(look).time(at));
        assert_eq!(asked.lock().expect("lock").explains.len(), explains);
        // "Earlier" on Bottlenecks: a span of the hour 30 minutes back, which does not follow, on both pages.
        let before = asked
            .lock()
            .expect("lock")
            .timelines
            .last()
            .copied()
            .expect("a request");
        h.get_by_label("Earlier").click();
        h.run();
        let stepped = asked
            .lock()
            .expect("lock")
            .timelines
            .last()
            .copied()
            .expect("a request");
        assert_eq!(before.to.micros_since(stepped.to), 1_800_000_000);
        open(&mut h, "Measurements");
        measurements_answered(&mut h);
        assert!(!ticked(&h, "Follow live"));
        assert!(!chosen(&h, "1 h"), "a span replaces the preset");
        assert_eq!(h.state().history_span(), Some((stepped.from, stepped.to)));
        // "Back" on Measurements returns both pages to the hour that follows live data.
        h.get_by_label("Back").click();
        h.run();
        open(&mut h, "Bottlenecks");
        assert!(chosen(&h, "1 h"));
        assert!(ticked(&h, "Follow live"));
    }
}

/// E2 of the review of item 297 (BC-2969): the second selected on Bottlenecks stays selected and explained after the
/// pointer has moved over a chart of Measurements, on a second the lanes hold: the pointer moves Measurements' cursor
/// only, and no Explain is asked that nobody asked for, in both themes. Before, the shared second was Measurements'
/// cursor, so that Bottlenecks explained the second last pointed at.
#[test]
fn pointing_at_a_chart_keeps_the_second_selected_on_bottlenecks_in_both_themes() {
    for look in [DARK, LIGHT] {
        let (source, asked) = Labelled::new(recent());
        let mut h = timeline_harness(source, look);
        click_lanes(&mut h);
        let explains = || asked.lock().expect("lock").explains.clone();
        let at = explains().last().copied().expect("a second");
        let asked_before = explains().len();
        open(&mut h, "Measurements");
        measurements_answered(&mut h);
        // About four minutes before the end of the 15 minutes: within the runs the lanes hold, a minute before the
        // selected second.
        let plot = history_plot_frames(&h)[0];
        h.event(egui::Event::PointerMoved(egui::pos2(
            plot.left() + plot.width() * 0.73,
            plot.center().y,
        )));
        h.run_steps(3);
        let pointed = value_of(&h, "Measurements cursor");
        assert_ne!(pointed, format!("Cursor: {}", profile(look).time(at)));
        open(&mut h, "Bottlenecks");
        h.run_steps(2);
        assert_eq!(
            value_of(&h, "Explain heading"),
            profile(look).time(at),
            "{look:?}: the selected second, not {pointed}"
        );
        assert!(value_of(&h, "Bottlenecks lanes").starts_with(&profile(look).time(at)));
        assert_eq!(explains().len(), asked_before, "{look:?}: no Explain asked");
    }
}

/// SD9 (item 297): Measurements reaches a year ("All") while the service answers at most 31 days: on such a range
/// Bottlenecks asks its last 31 days, per minute and within the service's limit, with a note, and the shared range
/// stays as chosen, in both themes.
#[test]
fn a_shared_range_over_31_days_shows_its_last_31_days_on_bottlenecks_in_both_themes() {
    for look in [DARK, LIGHT] {
        let (source, asked) = Labelled::new(seconds());
        let mut h = timeline_harness(source, look);
        assert!(!has_value(&h, "Bottlenecks range note"));
        h.get_by_role_and_label(egui::accesskit::Role::RadioButton, "All")
            .click();
        h.run();
        let r = asked
            .lock()
            .expect("lock")
            .timelines
            .last()
            .copied()
            .expect("a request");
        assert_eq!(r.per, TimelinePer::Minute);
        assert!(within_31_days((r.from, r.to)), "{:?}", (r.from, r.to));
        assert!(
            r.to.micros_since(r.from) > 30 * 86_400 * 1_000_000,
            "the last 31 days"
        );
        assert!(
            r.to >= Timestamp::from_micros(last_tick(&trace()).micros() / 1_000_000 * 1_000_000),
            "ending now"
        );
        assert_eq!(
            value_of(&h, "Bottlenecks range note"),
            perfy::ui::pages::timeline::RANGE_NOTE
        );
        // 31 days less the seconds to the next whole minute, which the service would add.
        let range = value_of(&h, "Bottlenecks range");
        assert!(range.ends_with(", per minute"), "{range}");
        assert!(chosen(&h, "All"), "the shared range is not changed");
        assert!(has_value(&h, "Visible period"), "the lanes are drawn");
        // The narrowest window: the presets with "All" and the note fit.
        h.set_size(egui::vec2(640.0, 900.0));
        h.run_steps(3);
        assert!(has_value(&h, "Bottlenecks range note"));
        let faults = common::layout::faults(&h);
        assert!(faults.is_empty(), "{look:?} 640: {faults:#?}");
        h.set_size(egui::Vec2::from(SIZE));
        h.run_steps(3);
        open(&mut h, "Measurements");
        measurements_answered(&mut h);
        assert!(chosen(&h, "All"));
    }
}

/// Item 297: one Timeline cache serves Measurements' lanes item (whose legend gives the limiter shares, item 299) and
/// Bottlenecks: a key (range, resolution and workload filter) is asked once whichever page needs it, another filter is
/// another key, and "Refresh" asks the page's key once more, in both themes.
#[test]
fn one_timeline_request_per_key_serves_both_pages_in_both_themes() {
    for look in [DARK, LIGHT] {
        let (mut source, asked) = Labelled::new(recent());
        source.records.insert(t(100).micros(), cpu_second());
        let mut h = source_harness(source, look);
        let count = |asked: &Arc<Mutex<Asked>>| asked.lock().expect("lock").timelines.len();
        open(&mut h, "Measurements");
        tall(&mut h);
        h.get_by_role_and_label(
            egui::accesskit::Role::RadioButton,
            "What limited my machine?",
        )
        .click();
        h.run();
        h.run();
        // Item 299: the view's limiter shares are the legend of its lanes item.
        let shares = value_of(&h, &perfy::ui::pages::history::lanes_node("shares"));
        assert!(
            shares.starts_with("Limited by") && shares.contains("the range shown"),
            "{shares}"
        );
        assert_eq!(count(&asked), 1, "the lanes item's key");
        open(&mut h, "Bottlenecks");
        assert!(
            has_value(&h, "Visible period"),
            "the lanes, from the same answer"
        );
        assert_eq!(count(&asked), 1, "Bottlenecks reads the same key");
        h.get_by_role_and_label(egui::accesskit::Role::Button, "Compiling")
            .click();
        h.run();
        assert_eq!(count(&asked), 2, "a workload filter is another key");
        h.get_by_label("(All)").click();
        h.run();
        open(&mut h, "Measurements");
        h.run();
        assert_eq!(count(&asked), 2, "both keys are answered");
        h.get_by_label("Refresh").click();
        h.run();
        h.run();
        assert_eq!(count(&asked), 3, "Refresh asks the page's key again, once");
        open(&mut h, "Bottlenecks");
        assert_eq!(count(&asked), 3, "answered again for both pages");
    }
}

/// A harness over `source` in `look` whose clock the test moves, from the trace's last tick.
fn clocked(
    source: Labelled,
    look: Look,
) -> (Harness<'static, App>, Arc<perfy_model::time::ManualClock>) {
    clocked_feed(
        Box::new(perfy::ui::source::session::InlineFeed::new(source)),
        look,
    )
}

/// A harness over `feed` in `look` whose clock the test moves, from the trace's last tick.
fn clocked_feed(
    feed: Box<dyn perfy::ui::source::session::Feed>,
    look: Look,
) -> (Harness<'static, App>, Arc<perfy_model::time::ManualClock>) {
    let clock = Arc::new(perfy_model::time::ManualClock::new(last_tick(&trace())));
    clocked_feed_on(feed, clock, look)
}

/// [`clocked`] with a session whose time follows the window's clock: it connects again on its backoff and waits out
/// a busy service's backoff as the test moves the clock.
fn clocked_session(
    source: Labelled,
    look: Look,
) -> (Harness<'static, App>, Arc<perfy_model::time::ManualClock>) {
    let clock = Arc::new(perfy_model::time::ManualClock::new(last_tick(&trace())));
    let feed = perfy::ui::source::session::InlineFeed::with_clock(
        source,
        Arc::clone(&clock) as Arc<dyn perfy_model::time::Clock>,
    );
    clocked_feed_on(Box::new(feed), clock, look)
}

/// A harness over `feed` in `look` on `clock`, which the test moves.
fn clocked_feed_on(
    feed: Box<dyn perfy::ui::source::session::Feed>,
    clock: Arc<perfy_model::time::ManualClock>,
    look: Look,
) -> (Harness<'static, App>, Arc<perfy_model::time::ManualClock>) {
    let app = App::new(perfy::ui::app::AppConfig {
        feed,
        clock: Arc::clone(&clock) as Arc<dyn perfy_model::time::Clock>,
        zone: zone(),
        prefs_store: None,
        prefs: perfy::ui::prefs::Prefs {
            theme: look.theme,
            number_style: look.numbers,
        },
        local: Box::new(perfy::ui::local::FixedLocal::default()),
        endpoint: None,
        reconnector: None,
    });
    let mut h = harness(app);
    h.run();
    (h, clock)
}

/// The end of a range line, "<from> to <end> (<length>), <offset>, <resolution>", as shown.
fn line_end(line: &str) -> String {
    line.split_once(" to ")
        .and_then(|(_, rest)| rest.split_once(" ("))
        .map(|(end, _)| end.to_owned())
        .unwrap_or_else(|| panic!("not a range line: {line}"))
}

/// The end of the range lines of Measurements and Bottlenecks, each read on its page, Measurements last.
fn both_ends(h: &mut Harness<'static, App>) -> (String, String) {
    open(h, "Bottlenecks");
    h.run_steps(2);
    let bottlenecks = line_end(&value_of(h, "Bottlenecks range"));
    open(h, "Measurements");
    measurements_answered(h);
    (line_end(&value_of(h, "Measurements range")), bottlenecks)
}

/// E1 of the review of item 297 (BC-2969): a range that does not follow live data has one end on both pages, taken
/// by the page that needs it first after the change and kept by the other, however late it is shown: "7 days" chosen
/// on Measurements or on Bottlenecks, and "1 h" once "Follow live" is turned off, each followed by an hour of the
/// clock. A run of the last hour of that range, explained on Bottlenecks, is then the cursor of Measurements ("Show
/// in Measurements"). Before, each page took the end at its own first query, an hour apart, so that the second lay
/// after the end of Measurements' range and got no cursor. In both themes.
#[test]
fn a_range_that_does_not_follow_ends_at_one_second_on_both_pages_in_both_themes() {
    use perfy_model::time::Clock;
    const HOUR_US: i64 = 3_600_000_000;
    for look in [DARK, LIGHT] {
        for case in [
            "7 days on Measurements",
            "7 days on Bottlenecks",
            "Follow live off",
        ] {
            let (mut source, asked) = Labelled::new(seconds());
            source.anchored = true;
            let (mut h, clock) = clocked(source, look);
            match case {
                "7 days on Bottlenecks" => {
                    open(&mut h, "Bottlenecks");
                    h.get_by_role_and_label(egui::accesskit::Role::RadioButton, "7 days")
                        .click();
                    h.run();
                }
                _ => {
                    open(&mut h, "Measurements");
                    measurements_answered(&mut h);
                    let preset = if case == "Follow live off" {
                        "1 h"
                    } else {
                        "7 days"
                    };
                    h.get_by_role_and_label(egui::accesskit::Role::RadioButton, preset)
                        .click();
                    h.run();
                    if case == "Follow live off" {
                        measurements_answered(&mut h);
                        h.get_by_label("Follow live").click();
                        h.run();
                        assert!(!ticked(&h, "Follow live"));
                    }
                    measurements_answered(&mut h);
                }
            }
            clock.advance_micros(HOUR_US);
            h.run();
            let (measurements, bottlenecks) = both_ends(&mut h);
            assert_eq!(measurements, bottlenecks, "{look:?} {case}");
            if case != "7 days on Measurements" {
                continue;
            }
            // A run of the last hour of the range, explained on Bottlenecks, is Measurements' cursor.
            open(&mut h, "Bottlenecks");
            click_lanes(&mut h);
            let at = asked
                .lock()
                .expect("lock")
                .explains
                .last()
                .copied()
                .expect("a second");
            // The range ends an hour before the clock: the second lies in its last hour.
            let ago = clock.now_utc().micros_since(at);
            assert!(
                (HOUR_US..2 * HOUR_US).contains(&ago),
                "a second of the range's last hour, {ago} us ago"
            );
            h.get_by_label(perfy::ui::pages::timeline::SHOW_IN_MEASUREMENTS)
                .click_accesskit();
            h.run();
            measurements_answered(&mut h);
            assert_eq!(
                value_of(&h, "Measurements cursor"),
                format!("Cursor: {}", profile(look).date_time(at)),
                "{look:?}"
            );
        }
    }
}

/// SD10, BC-2968 (item 297, E1 of its review): a second placed from Bottlenecks outside the range Measurements shows
/// (the shared range moved after the second was explained) is not drawn, and a pointer at rest on a plot does not
/// take its place either: the readout asks to point at a chart until the pointer moves on a chart, in both themes.
/// Before, the hold ended as soon as the placed cursor was not drawn, and the resting pointer's second replaced it.
#[test]
fn a_placed_second_outside_the_range_holds_under_a_resting_pointer_in_both_themes() {
    for look in [DARK, LIGHT] {
        let (source, _) = Labelled::new(recent());
        let mut h = source_harness(source, look);
        open(&mut h, "Measurements");
        measurements_answered(&mut h);
        let rest = history_plot_frames(&h)[0].center();
        open(&mut h, "Bottlenecks");
        click_lanes(&mut h);
        // Half the 15 minutes earlier: the explained second, in the last 5 minutes, is no longer in the range.
        h.get_by_label("Earlier").click();
        h.run();
        h.event(egui::Event::PointerMoved(rest));
        h.run();
        h.get_by_label(perfy::ui::pages::timeline::SHOW_IN_MEASUREMENTS)
            .click_accesskit();
        h.run();
        measurements_answered(&mut h);
        assert_eq!(
            value_of(&h, "Measurements cursor"),
            perfy::ui::pages::history::NO_CURSOR,
            "{look:?}: held while the pointer rests"
        );
        assert!(chart_cursors(&h).is_empty(), "{:?}", chart_cursors(&h));
        h.event(egui::Event::PointerMoved(rest + egui::vec2(6.0, 0.0)));
        h.run_steps(4);
        let pointed = value_of(&h, "Measurements cursor");
        assert_ne!(pointed, perfy::ui::pages::history::NO_CURSOR, "{look:?}");
    }
}

/// N25: the readout keeps the second the pointer was on, so that the pointer can reach the button; before any
/// second the button is disabled.
#[test]
fn the_readout_keeps_the_second_the_pointer_left_and_its_button_opens_bottlenecks() {
    let (source, asked) = Labelled::new(seconds());
    let mut h = source_harness(source, DARK);
    open(&mut h, "Measurements");
    measurements_answered(&mut h);
    assert_eq!(
        value_of(&h, "Measurements cursor"),
        perfy::ui::pages::history::NO_CURSOR
    );
    assert!(
        h.get_by_role_and_label(egui::accesskit::Role::Button, "What limited this?")
            .accesskit_node()
            .is_disabled()
    );
    let frame = history_plot_frames(&h)[0];
    h.event(egui::Event::PointerMoved(frame.center()));
    h.run_steps(3);
    let on_chart = value_of(&h, "Measurements cursor");
    assert!(on_chart.starts_with("Cursor: "), "{on_chart}");
    assert_ne!(on_chart, perfy::ui::pages::history::NO_CURSOR);
    // Away from every chart: the second stays.
    h.event(egui::Event::PointerMoved(egui::pos2(2.0, 2.0)));
    h.run_steps(3);
    assert_eq!(value_of(&h, "Measurements cursor"), on_chart);
    h.get_by_label("What limited this?").click();
    h.run();
    assert_eq!(h.state().page, perfy::ui::app::Page::Timeline);
    let asked_at = asked
        .lock()
        .expect("lock")
        .explains
        .last()
        .copied()
        .expect("an Explain request");
    assert_eq!(asked_at.micros() % 1_000_000, 0, "a whole second");
    assert_eq!(
        value_of(&h, "Explain heading"),
        profile(DARK).time(asked_at)
    );
}

/// SD9 (item 297, E4 of its review): on a range longer than the 31 days Bottlenecks shows (a custom range of 40 days),
/// "What limited this?" is disabled for a second before its last 31 days and says why on hover, and opens Bottlenecks
/// with a second within them explained; the limiter shares of "What limited my machine?" say that they count the last
/// 31 days, in both themes.
#[test]
fn what_limited_this_and_the_shares_keep_to_the_last_31_days_of_a_longer_range_in_both_themes() {
    use egui::accesskit::Role;
    use perfy::ui::pages::history::{OUTSIDE_BOTTLENECKS, WHAT_LIMITED, lanes_node};
    const DAY_US: i64 = 86_400_000_000;
    for look in [DARK, LIGHT] {
        let (mut source, asked) = Labelled::new(seconds());
        // A stored record puts the label series in the catalogue: the view of the shares has its charts.
        source.records.insert(t(100).micros(), cpu_second());
        let mut h = source_harness(source, look);
        open(&mut h, "Measurements");
        measurements_answered(&mut h);
        h.get_by_label("Custom").click();
        h.run();
        let end = last_tick(&trace());
        let text = |t: Timestamp| perfy::ui::pages::history::custom_text(&zone(), t);
        retype(
            &mut h,
            "From",
            &text(Timestamp::from_micros(end.micros() - 40 * DAY_US)),
        );
        retype(&mut h, "To", &text(end));
        h.get_by_label("Show").click();
        h.run();
        measurements_answered(&mut h);
        let range = value_of(&h, "Measurements range");
        assert!(range.contains("(40\u{a0}d\u{a0}00\u{a0}h)"), "{range}");
        // The pointer on the first plot at `share` of its width, then away from the charts: the readout keeps the
        // second (LD-11).
        let plot = history_plot_frames(&h)[0];
        let point = |h: &mut Harness<'static, App>, share: f32| {
            h.event(egui::Event::PointerMoved(egui::pos2(
                plot.left() + plot.width() * share,
                plot.center().y,
            )));
            h.run_steps(3);
            let named = value_of(h, "Measurements cursor");
            h.event(egui::Event::PointerMoved(egui::pos2(2.0, 2.0)));
            h.run_steps(3);
            assert_eq!(value_of(h, "Measurements cursor"), named, "kept");
            named
        };
        let disabled = |h: &Harness<'static, App>| {
            h.get_by_role_and_label(Role::Button, WHAT_LIMITED)
                .accesskit_node()
                .is_disabled()
        };
        // Two days into the 40: before the last 31 days, which Bottlenecks shows.
        point(&mut h, 0.05);
        assert!(disabled(&h), "{look:?}");
        h.get_by_role_and_label(Role::Button, WHAT_LIMITED).hover();
        h.run_steps(60);
        assert!(
            h.query_all_by_label_contains(OUTSIDE_BOTTLENECKS)
                .next()
                .is_some(),
            "{look:?}: the reason on hover"
        );
        // Two days before the end: within them.
        let named = point(&mut h, 0.95);
        assert!(!disabled(&h), "{look:?}");
        h.get_by_role_and_label(Role::Button, WHAT_LIMITED).click();
        h.run();
        assert_eq!(h.state().page, perfy::ui::app::Page::Timeline);
        let at = asked
            .lock()
            .expect("lock")
            .explains
            .last()
            .copied()
            .expect("an Explain request");
        assert_eq!(named, format!("Cursor: {}", profile(look).date_time(at)));
        assert!(end.micros_since(at) < 31 * DAY_US, "{at:?}");
        assert_eq!(value_of(&h, "Explain heading"), profile(look).time(at));
        // The limiter shares count the last 31 days of the range shown.
        open(&mut h, "Measurements");
        h.get_by_role_and_label(Role::RadioButton, "What limited my machine?")
            .click();
        h.run();
        h.run();
        // Item 299: the view's limiter shares are the legend of its lanes item.
        let shares = value_of(&h, &lanes_node("shares"));
        assert!(
            shares.contains("in the last 31 days of the range"),
            "{look:?}: {shares}"
        );
    }
}

/// A Bottlenecks harness over the `seconds` reply whose preferences are stored at `path`.
fn timeline_with_prefs(path: &std::path::Path, look: Look) -> Harness<'static, App> {
    use perfy::ui::prefs::PrefsStore;
    use perfy::ui::source::session::InlineFeed;
    let (source, _) = Labelled::new(seconds());
    let mut h = harness(app(
        Box::new(InlineFeed::new(source)),
        look,
        Some(PrefsStore::at(path)),
        None,
    ));
    h.run();
    h.get_by_role_and_label(egui::accesskit::Role::Button, "Bottlenecks")
        .click();
    h.run();
    h
}

/// Whether the control named `name` reports itself on (AccessKit's toggled state).
fn toggled(h: &Harness<'static, App>, name: &str) -> Option<bool> {
    h.get_by_label(name)
        .accesskit_node()
        .toggled()
        .map(|t| t == egui::accesskit::Toggled::True)
}

/// TIMELINE-TOGGLES: on a fresh profile "Details" and "Shade by confidence" are off, the first is a button whose
/// label and toggled state say so, and a click turns it on, in both themes.
#[test]
fn details_and_shading_are_off_on_a_fresh_profile_and_the_toggle_exposes_its_state() {
    for look in [DARK, LIGHT] {
        let dir = TempDir::new("timeline-toggles-fresh");
        let path = dir.0.join("Perfy").join("ui.toml");
        let mut h = timeline_with_prefs(&path, look);
        assert_eq!(toggled(&h, "Details: off"), Some(false));
        assert_eq!(toggled(&h, "Shade by confidence"), Some(false));
        assert!(
            h.get_by_role_and_label(egui::accesskit::Role::Button, "Details: off")
                .accesskit_node()
                .toggled()
                .is_some()
        );
        assert_eq!(lane_names(&h), ["Workload", "Limited by", "Not recorded"]);
        h.get_by_label("Details: off").click();
        h.run();
        assert!(h.query_by_label("Details: off").is_none());
        assert_eq!(toggled(&h, "Details: on"), Some(true));
        assert!(lane_names(&h).len() > 3, "{:?}", lane_names(&h));
    }
}

/// TIMELINE-TOGGLES: both choices are stored with the window's view state and come back at the next start, in both
/// themes; the file keeps the old `[timeline]` table.
#[test]
fn details_and_shading_survive_a_save_and_a_reload() {
    for look in [DARK, LIGHT] {
        let dir = TempDir::new("timeline-toggles-kept");
        let path = dir.0.join("Perfy").join("ui.toml");
        let mut h = timeline_with_prefs(&path, look);
        h.get_by_label("Details: off").click();
        h.run();
        h.get_by_label("Shade by confidence").click();
        h.run();
        h.state_mut().save_view();
        let text = std::fs::read_to_string(&path).expect("preferences written");
        assert!(
            text.contains("[timeline]\ndetails = true\nshade = true\n"),
            "{text}"
        );
        let again = timeline_with_prefs(&path, look);
        assert_eq!(toggled(&again, "Details: on"), Some(true));
        assert_eq!(toggled(&again, "Shade by confidence"), Some(true));
    }
}

/// TIMELINE-TOGGLES: a ui.toml written before the toggles (no `shade` key, or no `[timeline]` table at all) opens
/// with shading off, and with details as stored; an older file with neither key opens with both off.
#[test]
fn an_older_ui_toml_without_the_keys_opens_with_both_off() {
    for (text, details) in [
        ("[view]\ntext_size = 100\n", false),
        ("[view]\npage = \"timeline\"\n", false),
        ("[timeline]\ndetails = false\n", false),
        ("[timeline]\ndetails = true\n", true),
    ] {
        let dir = TempDir::new("timeline-toggles-old");
        let path = dir.0.join("Perfy").join("ui.toml");
        std::fs::create_dir_all(path.parent().expect("a parent")).expect("a folder");
        std::fs::write(&path, text).expect("written");
        let h = timeline_with_prefs(&path, DARK);
        let label = if details {
            "Details: on"
        } else {
            "Details: off"
        };
        assert_eq!(toggled(&h, label), Some(details), "{text}");
        assert_eq!(toggled(&h, "Shade by confidence"), Some(false), "{text}");
    }
}

/// The innermost shapes of a frame, the groups opened.
fn flat(shapes: &[egui::epaint::ClippedShape]) -> Vec<&egui::Shape> {
    fn walk<'a>(s: &'a egui::Shape, out: &mut Vec<&'a egui::Shape>) {
        match s {
            egui::Shape::Vec(v) => v.iter().for_each(|x| walk(x, out)),
            other => out.push(other),
        }
    }
    let mut out = Vec::new();
    shapes.iter().for_each(|c| walk(&c.shape, &mut out));
    out
}

/// The fill painted behind the button `label` and the colour of its text, as drawn this frame.
fn painted_button(h: &Harness<'static, App>, label: &str) -> (egui::Color32, egui::Color32) {
    let rect = h.get_by_label(label).rect();
    let shapes = flat(&h.output().shapes);
    let fill = shapes
        .iter()
        .filter_map(|s| match s {
            egui::Shape::Rect(r)
                if r.fill != egui::Color32::TRANSPARENT
                    && r.rect.contains_rect(rect.shrink(1.0))
                    && r.rect.width() < rect.width() + 24.0 =>
            {
                Some((r.rect.area(), r.fill))
            }
            _ => None,
        })
        .min_by(|a, b| a.0.total_cmp(&b.0))
        .unwrap_or_else(|| panic!("no fill behind {label}"))
        .1;
    let text = shapes
        .iter()
        .find_map(|s| match s {
            egui::Shape::Text(t) if t.galley.text() == label => {
                Some(t.galley.job.sections.first().map_or(t.fallback_color, |s| {
                    if s.format.color == egui::Color32::PLACEHOLDER {
                        t.fallback_color
                    } else {
                        s.format.color
                    }
                }))
            }
            _ => None,
        })
        .unwrap_or_else(|| panic!("no text {label}"));
    (fill, text)
}

/// DETAILS-TOGGLE: "Details" is unmistakable in both themes: on, it is filled with the selection colour; off, it is a
/// framed button with another fill; both have strong text at the contrast floor against what is painted behind it,
/// and the toggled state follows the click.
#[test]
fn the_details_toggle_is_filled_when_on_and_framed_when_off_in_both_themes() {
    use perfy::ui::{MIN_CONTRAST, contrast};
    for look in [DARK, LIGHT] {
        let dir = TempDir::new("timeline-toggle-look");
        let path = dir.0.join("Perfy").join("ui.toml");
        let mut h = timeline_with_prefs(&path, look);
        let visuals = h.ctx.global_style().visuals.clone();
        let (off_fill, off_text) = painted_button(&h, "Details: off");
        assert_eq!(off_fill, visuals.widgets.inactive.weak_bg_fill);
        assert_eq!(off_text, visuals.strong_text_color());
        assert!(contrast(off_text, off_fill) >= MIN_CONTRAST);
        assert_eq!(toggled(&h, "Details: off"), Some(false));
        h.get_by_label("Details: off").click();
        h.run();
        // Away from the pointer, so that no hover shading changes the fill.
        h.event(egui::Event::PointerMoved(egui::pos2(1.0, 1.0)));
        h.run_steps(10);
        let (on_fill, on_text) = painted_button(&h, "Details: on");
        assert_eq!(on_fill, visuals.selection.bg_fill);
        assert_eq!(on_text, visuals.strong_text_color());
        assert_ne!(on_fill, off_fill, "on and off differ");
        assert!(
            contrast(on_text, on_fill) >= MIN_CONTRAST,
            "{:.2}:1 on the selection fill",
            contrast(on_text, on_fill)
        );
        assert_eq!(toggled(&h, "Details: on"), Some(true));
    }
}

/// DETAILS-TOGGLE: the toggle is the first control of its row, with a gap before the next one.
#[test]
fn the_details_toggle_starts_its_row_with_a_gap_after_it() {
    let (source, _) = Labelled::new(seconds());
    let h = timeline_harness(source, DARK);
    let toggle = h.get_by_label("Details: off").rect();
    let next = h
        .get_all_by_label("(All)")
        .map(|n| n.rect())
        .find(|r| r.top() < toggle.bottom())
        .expect("the workload choice on the same row");
    assert!(next.left() - toggle.right() >= 8.0, "{toggle:?} {next:?}");
    assert!(
        (toggle.center().y - next.center().y).abs() < 6.0,
        "the same row"
    );
    let range_bar = h.get_by_label("Bottlenecks range").rect();
    assert!(
        toggle.left() <= range_bar.left() + 8.0,
        "at the row's start"
    );
}

/// An inventory of the CPU facts `vendor` and the kind of group 0.
fn cpu_inventory(vendor: &str, kind: &str) -> InventorySnapshot {
    let items = [("cpu.vendor", vendor), ("cpu.pkg0.ccd0.kind", kind)]
        .into_iter()
        .map(|(key, value)| perfy_wire::ui::InventoryItem {
            key: perfy_wire::ui::InventoryKey::new(key).expect("key"),
            value: value.to_owned(),
        })
        .collect();
    InventorySnapshot {
        taken_at: last_tick(&trace()),
        items,
    }
}

/// CP2-11 G1: a parked core group reads "Cores parked" on Intel, which has no CCDs, and "CCD parked" on a CPU with
/// CCDs, in the tag's lane and in the run's tags, in both themes. It read "CCD parked" on every CPU.
#[test]
fn a_parked_group_is_worded_by_the_cpu_in_both_themes() {
    for look in [DARK, LIGHT] {
        for (vendor, kind, lane, tags) in [
            ("GenuineIntel", "p_cores", "Cores parked", "cores parked"),
            ("AuthenticAMD", "ccd", "CCD parked", "CCD parked"),
        ] {
            let mut reply = seconds();
            reply.runs[2].tags = vec![name("parked_ccd")];
            let (mut source, _) = Labelled::new(reply);
            source.inner = trace_source().with_inventory(cpu_inventory(vendor, kind));
            let mut h = timeline_harness(source, look);
            show_details(&mut h);
            assert!(
                h.query_all_by_role(egui::accesskit::Role::Label)
                    .any(|n| n.value().as_deref() == Some(lane)),
                "{vendor}: the tag's lane"
            );
            click_lanes(&mut h);
            assert_eq!(
                value_of(&h, "Explain tags"),
                format!("Tags: {tags}"),
                "{vendor}"
            );
        }
    }
}

// ---------------------------------------------------------------------------------------------------------------
// Item 282: the second's record and its Saturation rows.

/// `seconds()` with its limited run on the discrete GPU, gaming, and every second of it stored as `gpu_second`.
fn gpu_source(look: Look) -> Harness<'static, App> {
    gpu_source_asked(look).0
}

/// [`gpu_source`] with what the collector was asked.
fn gpu_source_asked(look: Look) -> (Harness<'static, App>, Arc<Mutex<Asked>>) {
    let (source, asked) = gpu_labelled();
    (timeline_harness(source, look), asked)
}

/// The source of [`gpu_source`]: the `seconds` runs with the limited one on the GPU, and the record of each of its
/// seconds.
fn gpu_labelled() -> (Labelled, Arc<Mutex<Asked>>) {
    let mut reply = seconds();
    reply.runs[2].limiter = Some(name("GPU 1002:7550"));
    reply.runs[2].workload = Some(2);
    let (mut source, asked) = Labelled::new(reply);
    source.inner = trace_source().with_inventory(gpu_inventory());
    for s in 64..180 {
        source.records.insert(t(s).micros(), gpu_second());
    }
    (source, asked)
}

/// Explains the second `s` of the fixtures, as "What limited this?" does.
fn explain_at(h: &mut Harness<'static, App>, s: i64) {
    perfy::ui::pages::timeline::open_second(h.state_mut(), t(s));
    h.run_steps(4);
}

/// The names of the score rows, top to bottom.
fn score_rows(h: &Harness<'static, App>) -> Vec<String> {
    let mut rows: Vec<(f32, String)> = h
        .query_all_by_label_contains("Explain score ")
        .filter_map(|n| {
            let label = n.accesskit_node().label()?;
            Some((
                n.rect().top(),
                label.trim_start_matches("Explain score ").to_owned(),
            ))
        })
        .collect();
    rows.sort_by(|a, b| a.0.total_cmp(&b.0));
    rows.into_iter().map(|(_, n)| n).collect()
}

/// The header of the Explain panel's fold of `n` resources not saturated (item 302).
fn not_saturated(n: usize) -> String {
    format!(
        "{} ({n})",
        perfy::ui::pages::timeline::scores::NOT_SATURATED
    )
}

/// Whether the fold of `n` resources not saturated is open (`None`: no such fold).
fn fold_open(h: &Harness<'static, App>, n: usize) -> Option<bool> {
    h.query_by_label(&not_saturated(n))
        .and_then(|f| f.accesskit_node().data().is_expanded())
}

/// Item 282: the verdict and confidence are the explained second's own; one row per resource sorted by score with
/// its value and role in its node (no number drawn), the resources left out listed under the rows. In both themes.
#[test]
fn the_seconds_record_gives_the_verdict_and_the_score_rows_in_both_themes() {
    for look in [DARK, LIGHT] {
        let mut h = gpu_source(look);
        explain_at(&mut h, 100);
        assert_eq!(value_of(&h, "Explain workload"), "Workload: Gaming");
        assert_eq!(
            value_of(&h, "Explain verdict"),
            "Limited by: GPU AMD Radeon RX 9070, high confidence (91\u{a0}%)"
        );
        assert_eq!(value_of(&h, "Explain saturation"), "Saturation");
        assert_eq!(
            score_rows(&h),
            [
                "GPU",
                "VRAM",
                "CPU (single thread)",
                "CPU (all cores)",
                "Memory"
            ]
        );
        assert_eq!(
            value_of(&h, "Explain score GPU"),
            format!("{}, limiter", profile(look).number(0.97, 2))
        );
        assert_eq!(
            value_of(&h, "Explain score VRAM"),
            format!("{}, on", profile(look).number(0.88, 2))
        );
        assert_eq!(
            value_of(&h, "Explain score Memory"),
            // Item 318 (review m3): an off row by the one word of that state.
            format!("{}, not saturated", profile(look).number(0.05, 2))
        );
        // Item 334: on screen, a row not saturated draws no word; the words drawn are those of the rows that count.
        assert!(h.query_by_label("limiter").is_some(), "{look:?}");
        assert!(h.query_all_by_label("on").count() >= 1, "{look:?}");
        assert!(
            h.query_by_label(perfy::ui::pages::timeline::scores::NOT_SATURATED_WORD)
                .is_none(),
            "an off row draws no word ({look:?})"
        );
        // Item 302: the resources with a score and no row are in a fold, collapsed by default.
        assert_eq!(fold_open(&h, 4), Some(false));
        assert!(!has_value(&h, "Explain not saturated"), "inside the fold");
        h.get_by_label(&not_saturated(4)).click();
        h.run();
        assert_eq!(
            value_of(&h, "Explain not saturated"),
            "Commit charge, Memory bandwidth, Disk, Network"
        );
        assert!(
            !has_value(&h, "Explain why"),
            "the bars explain the verdict"
        );
        // No number is drawn in the rows.
        let shapes = h.output().shapes.clone();
        assert!(
            !flat(&shapes)
                .iter()
                .any(|s| matches!(s, egui::Shape::Text(t) if t.galley.text() == profile(look).number(0.97, 2))),
            "no score drawn"
        );
    }
}

/// Item 282: two seconds with different leaders order their rows differently; each row follows its resource.
#[test]
fn two_seconds_with_different_leaders_order_their_rows_differently() {
    let (mut source, _) = Labelled::new(seconds());
    source.records.insert(t(100).micros(), gpu_second());
    source.records.insert(t(150).micros(), cpu_second());
    let mut h = timeline_harness(source, DARK);
    explain_at(&mut h, 100);
    assert_eq!(score_rows(&h)[..2], ["GPU", "VRAM"]);
    explain_at(&mut h, 150);
    assert_eq!(
        score_rows(&h)[..2],
        ["CPU (all cores)", "CPU (single thread)"]
    );
    assert_eq!(
        value_of(&h, "Explain score GPU"),
        format!("{}, not saturated", profile(DARK).number(0.05, 2))
    );
}

/// Item 302: a resource without a score this second is not listed (the "No data: ..." line under the rows is gone),
/// and the "Not saturated" fold keeps its state from one second to the next whatever its count. In both themes.
#[test]
fn resources_without_a_score_are_not_listed_in_both_themes() {
    for look in [DARK, LIGHT] {
        let (mut source, _) = Labelled::new(seconds());
        source.records.insert(t(100).micros(), gpu_second());
        // Memory bandwidth, the disk and the adapter have no score this second.
        let mut cpu = cpu_second();
        cpu.resources.push(("commit", 0.1, 0.0));
        source.records.insert(t(150).micros(), cpu);
        let mut h = timeline_harness(source, look);
        explain_at(&mut h, 150);
        let mut texts = Vec::new();
        all_texts(&h.root().accesskit_node(), &mut texts);
        assert!(texts.len() > 20, "the tree is read");
        for text in &texts {
            assert!(!text.contains("No data"), "{text}");
        }
        // Commit charge alone: the resources without a score are in no list.
        assert_eq!(fold_open(&h, 1), Some(false));
        h.get_by_label(&not_saturated(1)).click();
        h.run();
        assert_eq!(value_of(&h, "Explain not saturated"), "Commit charge");
        explain_at(&mut h, 100);
        assert_eq!(fold_open(&h, 4), Some(true), "still open");
        assert_eq!(
            value_of(&h, "Explain not saturated"),
            "Commit charge, Memory bandwidth, Disk, Network"
        );
    }
}

/// Item 302 (BC-2999): a drive the inventory lists on E:, its key with its escaped model and a serial number
/// (synthetic).
fn listed_drive() -> EntityKey {
    EntityKey::disk("ST8000DM004-2CX188", "S3R1AL-T35T-0001").expect("key")
}

/// Item 302 (BC-2999): a USB drive unplugged since, its key with its escaped model and a serial number (synthetic).
fn unplugged_drive() -> EntityKey {
    EntityKey::disk("CBM Flash Disk", "S3R1AL-T35T-0002").expect("key")
}

/// The inventory of the drive fixtures: the discrete GPU of `gpu_inventory`, the fixtures' own disk on D: and the
/// listed drive on E:; not the unplugged drive.
fn drives_inventory() -> InventorySnapshot {
    let mut inventory = gpu_inventory();
    for (k, v) in [
        ("disk.count", "2"),
        ("disk.0.model", "WDC WD80EAZZ-00BKLB0"),
        ("disk.0.class", "hdd"),
        ("disk.0.volumes", "D:"),
        ("disk.1.model", "ST8000DM004-2CX188"),
        ("disk.1.class", "hdd"),
        ("disk.1.volumes", "E:"),
    ] {
        inventory.items.push(perfy_wire::ui::InventoryItem {
            key: perfy_wire::ui::InventoryKey::new(k).expect("key"),
            value: v.to_owned(),
        });
    }
    inventory
}

/// `gpu_source` with the two drives in the catalogue: every second the listed drive at 0.55 and the unplugged one at
/// 0.2, both off; at 150 s the unplugged drive limits (it was connected then) and the GPU is on.
fn drives_source(look: Look) -> Harness<'static, App> {
    let mut reply = seconds();
    reply.runs[2].limiter = Some(name("GPU 1002:7550"));
    reply.runs[2].workload = Some(2);
    let (mut source, _) = Labelled::new(reply);
    source.inner = trace_source().with_inventory(drives_inventory());
    source.drives = vec![listed_drive(), unplugged_drive()];
    for s in 64..180 {
        let mut second = gpu_second();
        second.entities = vec![(listed_drive(), 0.55, 0.0), (unplugged_drive(), 0.2, 0.0)];
        if s == 150 {
            second.entities[1] = (unplugged_drive(), 0.99, 3.0);
            if let Some(gpu) = second.resources.iter_mut().find(|r| r.0 == "gpu") {
                gpu.2 = 1.0;
            }
        }
        source.records.insert(t(s).micros(), second);
    }
    timeline_harness(source, look)
}

/// Every label and value of the window as AccessKit reads it.
fn window_texts(h: &Harness<'static, App>) -> Vec<String> {
    let mut texts = Vec::new();
    all_texts(&h.root().accesskit_node(), &mut texts);
    texts
}

/// No text holds a drive's entity key or a part of one: its escaped model, its serial number, the key's prefix.
fn assert_no_drive_key(texts: &[String]) {
    assert!(texts.len() > 20, "the tree is read");
    for text in texts {
        for part in ["%20", "S3R1AL", "disk/"] {
            assert!(!text.contains(part), "{part} in {text}");
        }
    }
}

/// Item 302 (BC-2999, BC-2952): the Explain panel names a drive as the Limited-by lane does, by its letters and
/// medium in its row ("Disk E: (HDD)") and by its letters, model and medium on hover, never by its entity key, which
/// holds the escaped model and the serial number (the list read "Disk CBM%20Flash%20Disk/<serial>" on the
/// development PC); a drive the inventory no longer lists is in no row and no list, unless it limited the second
/// explained, where the verdict and its row name it by its model. In both themes.
#[test]
fn explain_names_drives_by_their_device_and_leaves_out_unplugged_ones_in_both_themes() {
    for look in [DARK, LIGHT] {
        let mut h = drives_source(look);
        explain_at(&mut h, 100);
        // The fold opened whatever its count, so that its list is read too.
        h.get_by_label_contains(perfy::ui::pages::timeline::scores::NOT_SATURATED)
            .click();
        h.run();
        let texts = window_texts(&h);
        assert_no_drive_key(&texts);
        assert!(
            texts.iter().all(|t| !t.contains("CBM")),
            "the unplugged drive is not listed"
        );
        assert_eq!(
            score_rows(&h),
            [
                "GPU",
                "VRAM",
                "Disk E: (HDD)",
                "CPU (single thread)",
                "CPU (all cores)",
                "Memory"
            ]
        );
        assert_eq!(fold_open(&h, 4), Some(true));
        assert_eq!(
            value_of(&h, "Explain not saturated"),
            "Commit charge, Memory bandwidth, Disk D: (HDD), Network"
        );
        h.get_by_label("Explain score Disk E: (HDD)").hover();
        h.run_steps(60);
        assert!(
            h.query_all_by_label_contains("Disk E: ST8000DM004-2CX188 (HDD): ")
                .next()
                .is_some(),
            "the full name on hover"
        );
        assert_no_drive_key(&window_texts(&h));
        explain_at(&mut h, 150);
        assert_eq!(
            value_of(&h, "Explain verdict"),
            "Limited by: Disk CBM Flash Disk, high confidence (91\u{a0}%)"
        );
        assert_eq!(score_rows(&h)[0], "Disk CBM Flash Disk");
        assert_eq!(
            value_of(&h, "Explain score Disk CBM Flash Disk"),
            format!("{}, limiter", profile(look).number(0.99, 2))
        );
        assert_no_drive_key(&window_texts(&h));
    }
}

/// Item 302 (BC-2999, BC-2952): with Details on, a drive's score lane reads as its row ("Disk E: (HDD) score"), its
/// letters, model and medium in the lane's hover text, never its entity key; the drive unplugged since has no lane
/// although it has scores in the range. In both themes.
#[test]
fn score_lanes_name_drives_by_their_device_and_leave_out_unplugged_ones_in_both_themes() {
    for look in [DARK, LIGHT] {
        let mut h = drives_source(look);
        show_details(&mut h);
        h.run_steps(3);
        let names = all_lane_names(&h);
        // The score lanes follow the resource lanes, the last of which is the network's.
        let drives: Vec<&String> = names
            .iter()
            .skip_while(|n| *n != "Network")
            .skip(1)
            .take_while(|n| *n != "Events")
            .filter(|n| n.starts_with("Disk"))
            .collect();
        assert_eq!(drives.len(), 1, "one drive lane: {names:?}");
        // Its name, cut with an ellipsis where the name column ends.
        assert!(
            drives[0].starts_with("Disk E:")
                && "Disk E: (HDD) score".starts_with(drives[0].trim_end_matches('\u{2026}')),
            "{names:?}"
        );
        assert_no_drive_key(&window_texts(&h));
        let plot = h.get_by_label("Bottlenecks lanes").rect();
        h.query_all_by_role(egui::accesskit::Role::Label)
            .find(|n| {
                n.rect().right() <= plot.left() + 0.5
                    && n.value().is_some_and(|v| v.starts_with("Disk E:"))
            })
            .expect("the drive's lane name")
            .hover();
        h.run_steps(60);
        assert!(
            h.query_all_by_label_contains("Disk E: ST8000DM004-2CX188 (HDD): saturation score")
                .next()
                .is_some(),
            "the full name on hover"
        );
        assert_no_drive_key(&window_texts(&h));
    }
}

/// Item 282: a capped second gives its frame headroom and no limiter word; an idle second has no score rows. In
/// both themes.
#[test]
fn a_capped_second_gives_its_headroom_and_an_idle_one_no_rows_in_both_themes() {
    for look in [DARK, LIGHT] {
        let (mut source, _) = Labelled::new(seconds());
        let mut capped = gpu_second();
        capped.state = 4.0;
        capped.reason = Some(4.0);
        capped.confidence = 0.9;
        capped.headroom = Some(0.45);
        for r in &mut capped.resources {
            r.2 = r.2.min(1.0);
        }
        source.records.insert(t(100).micros(), capped);
        source.records.insert(
            t(200).micros(),
            Stored {
                state: 1.0,
                confidence: 0.75,
                ..Stored::default()
            },
        );
        let mut h = timeline_harness(source, look);
        explain_at(&mut h, 100);
        assert_eq!(
            value_of(&h, "Explain verdict"),
            "Capped by vsync, high confidence (90\u{a0}%)"
        );
        assert_eq!(
            value_of(&h, "Explain headroom"),
            "Frame headroom: 45\u{a0}%"
        );
        for row in score_rows(&h) {
            let value = value_of(&h, &format!("Explain score {row}"));
            assert!(!value.contains("limiter"), "{row}: {value}");
        }
        explain_at(&mut h, 200);
        assert_eq!(
            value_of(&h, "Explain verdict"),
            "Not limited (idle), high confidence (75\u{a0}%)"
        );
        assert!(!has_value(&h, "Explain saturation"), "idle stores no score");
        assert!(score_rows(&h).is_empty());
    }
}

/// Item 282: a second whose raw data is gone is shown with its minute's means, without role words; the verdict
/// stays the run's (a mean of a code is not a code). Item 302: the "Not saturated" fold says on hover that it holds
/// the minute means below 0.4; it said "scored this second that are off", which a minute's means do not tell.
#[test]
fn past_the_raw_retention_the_rows_are_the_minutes_means() {
    use perfy::ui::pages::timeline::scores::{NOT_SATURATED_HOVER, NOT_SATURATED_MINUTE_HOVER};
    let (mut source, asked) = Labelled::new(seconds());
    source.minutes.insert(t(60).micros(), gpu_second());
    let mut h = timeline_harness(source, DARK);
    explain_at(&mut h, 100);
    assert_eq!(
        value_of(&h, "Explain saturation"),
        "Saturation (minute means)"
    );
    assert_eq!(
        value_of(&h, "Explain score GPU"),
        format!("{}, minute mean", profile(DARK).number(0.97, 2))
    );
    assert_eq!(
        value_of(&h, "Explain verdict"),
        "Limited by: CPU (all cores), high confidence (80\u{a0}%)"
    );
    let queries = asked.lock().expect("lock").label_queries.clone();
    assert_eq!(queries.len(), 2, "the second, then its minute");
    assert_eq!(queries[1].from, t(60));
    h.get_by_label(&not_saturated(4)).hover();
    h.run_steps(60);
    let shown = |text: &str| h.query_all_by_label_contains(text).next().is_some();
    assert!(shown(NOT_SATURATED_MINUTE_HOVER), "the minute's hover text");
    assert!(!shown(NOT_SATURATED_HOVER));
}

/// Item 282: a record of more than 64 series is asked in parts of at most 64 (the wire's limit) and read whole.
#[test]
fn a_record_of_more_than_64_series_is_asked_in_parts() {
    let (mut source, asked) = Labelled::new(seconds());
    source.disks = 30;
    let mut busy = gpu_second();
    busy.resources.retain(|r| r.0 != "disk");
    busy.resources.push(("disk", 0.5, 1.0));
    source.records.insert(t(100).micros(), busy);
    let mut h = timeline_harness(source, DARK);
    explain_at(&mut h, 100);
    let queries = asked.lock().expect("lock").label_queries.clone();
    assert_eq!(queries.len(), 2, "84 series");
    assert!(queries.iter().all(|q| q.ids.len() <= 64));
    // Every disk is on: 31 disk rows after the first resources.
    assert_eq!(score_rows(&h).len(), 5 + 31);
    assert_eq!(
        value_of(&h, "Explain score GPU"),
        format!("{}, limiter", profile(DARK).number(0.97, 2))
    );
}

/// Item 282: a higher bar that is not counted is said in one line and its row reads "not counted"; the tags and a
/// low confidence come from the record ("few signals", the lead). In both themes.
#[test]
fn the_why_line_and_the_tags_come_from_the_record_in_both_themes() {
    for look in [DARK, LIGHT] {
        let (mut source, _) = Labelled::new(seconds());
        let caused = Stored {
            state: 2.0,
            workload: Some(4.0),
            reason: Some(1.0),
            confidence: 0.8,
            // Tag 16: the GPU at its power limit.
            tags: 65_536.0,
            resources: vec![("cpu_all", 0.1, 0.0), ("mem", 0.7, 3.0), ("gpu", 0.95, 2.0)],
            ..Stored::default()
        };
        source.records.insert(t(100).micros(), caused);
        let low = Stored {
            state: 2.0,
            workload: Some(3.0),
            reason: Some(8.0),
            confidence: 0.42,
            resources: vec![("cpu_all", 0.62, 1.0), ("gpu", 0.70, 3.0)],
            ..Stored::default()
        };
        source.records.insert(t(150).micros(), low);
        let mut h = timeline_harness(source, look);
        explain_at(&mut h, 100);
        assert_eq!(
            value_of(&h, "Explain verdict"),
            "Limited by: Memory, high confidence (80\u{a0}%)"
        );
        assert_eq!(value_of(&h, "Explain tags"), "Tags: GPU at its power limit");
        assert_eq!(
            value_of(&h, "Explain why"),
            "GPU scores higher but is caused by another resource."
        );
        assert!(value_of(&h, "Explain score GPU").ends_with(", not counted"));
        explain_at(&mut h, 150);
        assert_eq!(
            value_of(&h, "Explain verdict"),
            "Limited by: GPU, low confidence (42\u{a0}%): few signals"
        );
        assert_eq!(
            value_of(&h, "Explain why"),
            format!(
                "Leads CPU (all cores) by {}.",
                profile(look).number(0.08, 2)
            )
        );
        assert!(!has_value(&h, "Explain reason"), "the why line replaces it");
    }
}

// ---------------------------------------------------------------------------------------------------------------
// Item 283: the score lanes.

/// The lane names of the plot, top to bottom, as their label nodes give them.
fn all_lane_names(h: &Harness<'static, App>) -> Vec<String> {
    let plot = h.get_by_label("Bottlenecks lanes").rect();
    let mut names: Vec<(f32, String)> = h
        .query_all_by_role(egui::accesskit::Role::Label)
        .filter(|n| n.rect().right() <= plot.left() + 0.5 && n.rect().top() >= plot.top() - 1.0)
        .filter(|n| n.rect().bottom() <= plot.bottom() + 1.0)
        .filter_map(|n| Some((n.rect().top(), n.value()?)))
        .collect();
    names.sort_by(|a, b| a.0.total_cmp(&b.0));
    names.into_iter().map(|(_, n)| n).collect()
}

/// Item 283: with Details on, one score lane per resource with a score in the range, in the catalogue order, after
/// the resource lanes and before the events and the last lane; none with Details off, which asks nothing. The
/// request takes at most 64 series, one column per point of the plot. In both themes.
#[test]
fn score_lanes_appear_with_details_on_only_in_both_themes() {
    for look in [DARK, LIGHT] {
        let (mut h, queries) = gpu_source_asked(look);
        let lane_queries = |q: &Arc<Mutex<Asked>>| {
            q.lock()
                .expect("lock")
                .label_queries
                .iter()
                .filter(|q| q.px > 1)
                .cloned()
                .collect::<Vec<_>>()
        };
        assert!(
            lane_queries(&queries).is_empty(),
            "nothing asked with Details off"
        );
        assert!(all_lane_names(&h).iter().all(|n| !n.ends_with(" score")));
        show_details(&mut h);
        h.run_steps(3);
        let asked = lane_queries(&queries);
        assert!(!asked.is_empty(), "the scores of the range are asked");
        assert!(
            asked
                .iter()
                .all(|q| q.ids.len() <= 64 && q.from == t(0) && q.to == t(240))
        );
        let names = all_lane_names(&h);
        // The lane after the resource lanes, in the catalogue order; a long name is cut with an ellipsis.
        let scores: Vec<&String> = names
            .iter()
            .skip_while(|n| *n != "Network")
            .skip(1)
            .take_while(|n| *n != "Events")
            .collect();
        let expected = [
            "CPU (all cores) score",
            "CPU (single thread) score",
            "Memory score",
            "GPU score",
            "VRAM score",
            "Commit charge score",
        ];
        assert_eq!(scores.len(), expected.len(), "{names:?}");
        for (shown, full) in scores.iter().zip(expected) {
            assert!(
                full.starts_with(shown.trim_end_matches('\u{2026}')),
                "{shown} for {full}"
            );
        }
        let events = names.iter().position(|n| n == "Events").expect("events");
        let last_score = names
            .iter()
            .rposition(|n| n.contains(" sc"))
            .expect("a score lane");
        assert!(last_score < events, "{names:?}");
    }
}

/// Item 283: hovering a score lane names the score under the pointer.
#[test]
fn a_score_lane_names_its_value_on_hover() {
    let mut h = gpu_source(DARK);
    show_details(&mut h);
    h.run_steps(3);
    let names = all_lane_names(&h);
    let lane = names
        .iter()
        .position(|n| n == "GPU score")
        .expect("the GPU's lane");
    let plot = h.get_by_label("Bottlenecks lanes").rect();
    // The reply covers 240 s; the second 120 is GPU-limited.
    let p = egui::pos2(
        plot.left() + plot.width() * 120.0 / 240.0,
        plot.top() + 16.0 + 18.0 * lane as f32 + 9.0,
    );
    hover_at(&mut h, p);
    let value = profile(DARK).number(0.97, 2);
    assert!(
        shows(&h, &format!("GPU score: {value}"))
            || shows(&h, &format!("GPU score: highest {value}")),
        "the hover names the score"
    );
}

/// Item 283, section 15: scores that are not finite, negative or huge draw nothing or a clamped column, and the
/// page keeps rendering; a range without scores has no score lane.
#[test]
fn absurd_or_absent_scores_keep_the_page_rendering() {
    let (mut source, _) = Labelled::new(seconds());
    for s in 64..180 {
        let mut odd = gpu_second();
        odd.resources = vec![
            ("cpu_all", f32::NAN, 0.0),
            ("cpu_1t", f32::INFINITY, 1.0),
            ("mem", -5.0, 0.0),
            ("gpu", 1.0e30, 3.0),
        ];
        source.records.insert(t(s).micros(), odd);
    }
    let mut h = timeline_harness(source, DARK);
    show_details(&mut h);
    h.run_steps(3);
    let names = all_lane_names(&h);
    let scores: Vec<&String> = names.iter().filter(|n| n.contains(" sc")).collect();
    assert_eq!(scores.len(), 1, "{names:?}");
    assert_eq!(scores[0], "GPU score");
    // No score in the range at all: no score lane, and the page renders.
    let mut empty = seconds();
    empty.from = t(1000);
    empty.to = t(1240);
    let (mut source, _) = Labelled::new(empty);
    source.records.insert(t(100).micros(), gpu_second());
    let mut h = timeline_harness(source, DARK);
    show_details(&mut h);
    h.run_steps(3);
    assert!(all_lane_names(&h).iter().all(|n| !n.contains(" sc")));
    assert!(has_value(&h, "Visible period"));
}

/// BC-91 (item 297): a refused query of the score lanes is not sent again at every frame: the page says the scores
/// could not be loaded, the other lanes stay, and the range is asked again only after a wait (on the test's clock,
/// which stands still, not at all). Before, a range refused without an earlier answer kept was asked again at each
/// answer, as fast as the service refused it, in both themes.
#[test]
fn a_refused_score_query_is_not_asked_again_at_every_frame_in_both_themes() {
    for look in [DARK, LIGHT] {
        let (mut source, asked) = Labelled::new(seconds());
        source.records.insert(t(100).micros(), gpu_second());
        source.score_error = Some(SourceError::new(
            ErrorKind::Server,
            "BadRequest: too many columns",
        ));
        let mut h = timeline_harness(source, look);
        show_details(&mut h);
        for _ in 0..10 {
            h.run();
        }
        let scored = asked
            .lock()
            .expect("lock")
            .label_queries
            .iter()
            .filter(|q| q.px > 1)
            .count();
        assert_eq!(scored, 1, "asked once, not at every frame");
        let status = value_of(&h, "Bottlenecks scores status");
        assert!(
            status.starts_with("The saturation scores of the range could not be loaded"),
            "{status}"
        );
        assert!(has_value(&h, "Visible period"), "the other lanes stay");
    }
}

/// Item 310 (BC-221): "Refresh" asks the score lanes again on an unchanged range, once, with the Timeline it asks again;
/// the lanes stay drawn. Before, a range asked or answered last was not asked again, and the lanes kept the scores of
/// before. In both themes.
#[test]
fn refresh_asks_the_score_lanes_again_on_an_unchanged_range_in_both_themes() {
    for look in [DARK, LIGHT] {
        let (mut h, asked) = gpu_source_asked(look);
        show_details(&mut h);
        h.run_steps(3);
        let scored = score_queries;
        let timelines = |asked: &Arc<Mutex<Asked>>| asked.lock().expect("lock").timelines.len();
        let (before, asked_timelines) = (scored(&asked), timelines(&asked));
        assert!(before > 0, "the scores of the range are asked");
        let range = value_of(&h, "Bottlenecks range");
        h.get_by_label("Refresh").click();
        h.run_steps(4);
        assert_eq!(
            value_of(&h, "Bottlenecks range"),
            range,
            "an unchanged range"
        );
        assert_eq!(
            timelines(&asked),
            asked_timelines + 1,
            "the Timeline asked again"
        );
        assert_eq!(scored(&asked), 2 * before, "the scores asked again");
        h.run_steps(6);
        assert_eq!(scored(&asked), 2 * before, "once");
        assert!(
            all_lane_names(&h).iter().any(|n| n == "GPU score"),
            "{:?}",
            all_lane_names(&h)
        );
    }
}

/// The score queries (a range in columns) `asked` holds.
fn score_queries(asked: &Arc<Mutex<Asked>>) -> usize {
    asked
        .lock()
        .expect("lock")
        .label_queries
        .iter()
        .filter(|q| q.px > 1)
        .count()
}

/// Clicks the workload filter "Compiling" and then "(All)", `times` times: the first "Compiling" asks the filtered
/// Timeline, the others read the answers the window's cache keeps.
fn toggle_workload(h: &mut Harness<'static, App>, times: usize) {
    for _ in 0..times {
        h.get_by_role_and_label(egui::accesskit::Role::Button, "Compiling")
            .click();
        h.run();
        h.get_by_label("(All)").click();
        h.run();
    }
}

/// Item 310 (BC-221): another workload filter over an unchanged range asks nothing of the score lanes, which do not
/// depend on it: neither the filter's first answer nor the answers read again from the window's Timeline cache; the
/// lanes stay drawn. Before, the lanes were keyed by the revision of the Timeline answer read, which each click
/// renewed: 6 clicks asked the same scores 6 more times. In both themes.
#[test]
fn the_workload_filter_asks_the_score_lanes_nothing_in_both_themes() {
    for look in [DARK, LIGHT] {
        let (mut h, asked) = gpu_source_asked(look);
        show_details(&mut h);
        h.run_steps(3);
        let before = score_queries(&asked);
        assert!(before > 0, "the scores of the range are asked");
        let timelines = asked.lock().expect("lock").timelines.len();
        toggle_workload(&mut h, 3);
        h.run_steps(4);
        assert_eq!(
            asked.lock().expect("lock").timelines.len(),
            timelines + 1,
            "the filtered Timeline asked once"
        );
        assert_eq!(score_queries(&asked), before, "the scores not asked again");
        assert!(
            all_lane_names(&h).iter().any(|n| n == "GPU score"),
            "{:?}",
            all_lane_names(&h)
        );
    }
}

/// Item 310 (BC-91): another workload filter keeps the wait of a refused score range: on the test's clock, which
/// stands still, the range is not asked again. Before, each click lifted the wait and asked the refused range again
/// at once (7 refusals for 6 clicks). In both themes.
#[test]
fn the_workload_filter_keeps_the_wait_of_a_refused_score_range_in_both_themes() {
    for look in [DARK, LIGHT] {
        let (mut source, asked) = Labelled::new(seconds());
        source.records.insert(t(100).micros(), gpu_second());
        source.score_error = Some(SourceError::new(
            ErrorKind::Server,
            "BadRequest: too many columns",
        ));
        let mut h = timeline_harness(source, look);
        show_details(&mut h);
        h.run_steps(3);
        assert_eq!(score_queries(&asked), 1, "refused once");
        toggle_workload(&mut h, 3);
        h.run_steps(4);
        assert_eq!(score_queries(&asked), 1, "the refused range waits");
        let status = value_of(&h, "Bottlenecks scores status");
        assert!(
            status.starts_with("The saturation scores of the range could not be loaded"),
            "{status}"
        );
    }
}

// ---------------------------------------------------------------------------------------------------------------
// Item 527 (BC-221, BC-3392): "Refresh", F5 and a new connection ask the second explained again.

/// A window on Bottlenecks over the source of [`gpu_source`] whose service refused the Explain and the record of the
/// second clicked on the lanes.
struct Refused {
    h: Harness<'static, App>,
    asked: Arc<Mutex<Asked>>,
    /// Cleared, the service answers Explain and the record again.
    refusing: Arc<std::sync::atomic::AtomicBool>,
    /// The window's clock, which the test moves.
    clock: Arc<perfy_model::time::ManualClock>,
    /// The second explained.
    at: Timestamp,
    /// The requests of one record of a second (one per 64 series).
    per_record: usize,
}

impl Refused {
    /// The service answers Explain and the record of a second again.
    fn answer(&self) {
        self.refusing
            .store(false, std::sync::atomic::Ordering::SeqCst);
    }

    /// The seconds the service was asked to explain.
    fn explains(&self) -> Vec<Timestamp> {
        self.asked.lock().expect("lock").explains.clone()
    }

    /// The records of the second explained the service was asked, in whole records.
    fn records(&self) -> usize {
        let parts = self
            .asked
            .lock()
            .expect("lock")
            .label_queries
            .iter()
            .filter(|q| q.px == 1 && q.from == self.at)
            .count();
        parts / self.per_record.max(1)
    }
}

/// [`Refused`] in `look`, the second explained refused once of each.
fn refused(look: Look) -> Refused {
    let (source, asked) = gpu_labelled();
    let refusing = Arc::clone(&source.refusing);
    refusing.store(true, std::sync::atomic::Ordering::SeqCst);
    let (mut h, clock) = clocked(source, look);
    open(&mut h, "Bottlenecks");
    click_lanes(&mut h);
    let at = asked
        .lock()
        .expect("lock")
        .explains
        .last()
        .copied()
        .expect("the second clicked");
    let per_record = asked
        .lock()
        .expect("lock")
        .label_queries
        .iter()
        .filter(|q| q.px == 1 && q.from == at)
        .count();
    assert!(per_record > 0, "its record is asked");
    assert_eq!(
        value_of(&h, "Explain status"),
        "The explanation could not be made: Internal: the store could not be read"
    );
    assert_eq!(
        value_of(&h, "Explain scores status"),
        "The saturation scores of this second could not be read: Internal: the store could not be read"
    );
    Refused {
        h,
        asked,
        refusing,
        clock,
        at,
        per_record,
    }
}

/// Asserts that the Explain panel of `h` shows its second's answers, the classifier's trace and the score rows, and no
/// failure.
fn assert_explained(h: &Harness<'static, App>) {
    assert!(
        !has_value(h, "Explain status"),
        "{}",
        value_of(h, "Explain status")
    );
    assert!(
        !has_value(h, "Explain scores status"),
        "{}",
        value_of(h, "Explain scores status")
    );
    assert!(
        h.query_by_label(perfy::ui::pages::timeline::TRACE_FOLD)
            .is_some(),
        "the classifier's trace"
    );
    assert!(!score_rows(h).is_empty(), "the score rows");
}

/// "Reconnect" on About: the window connects to the service again.
fn reconnect(h: &mut Harness<'static, App>) {
    open(h, "About");
    h.get_by_role_and_label(egui::accesskit::Role::Button, "Reconnect")
        .scroll_to_me();
    h.run();
    h.get_by_role_and_label(egui::accesskit::Role::Button, "Reconnect")
        .click();
    h.run_steps(4);
}

/// Item 527 (BC-221, BC-3392): "Refresh" and F5, on Bottlenecks or on Measurements, ask the second explained again,
/// its Explain and its record, once, and the panel shows their answers; the refusals are not asked again at every
/// frame meanwhile. Pressed on Measurements, they are asked when Bottlenecks is opened again (527-tests-3: the count
/// of "Refresh" is the range's, which both pages share). Before, the refusals stayed ("The explanation could not be
/// made") until another second was selected. In both themes.
#[test]
fn refresh_and_f5_ask_a_refused_explain_and_record_again_in_both_themes() {
    for look in [DARK, LIGHT] {
        for page in ["Bottlenecks", "Measurements"] {
            for f5 in [false, true] {
                let mut r = refused(look);
                r.h.run_steps(6);
                assert_eq!(
                    (r.explains().len(), r.records()),
                    (1, 1),
                    "not at every frame"
                );
                r.answer();
                open(&mut r.h, page);
                if f5 {
                    r.h.key_press(egui::Key::F5);
                } else {
                    r.h.get_by_label("Refresh").click();
                }
                r.h.run();
                open(&mut r.h, "Bottlenecks");
                r.h.run_steps(4);
                let case = format!("{page}, f5 {f5}");
                assert_eq!(r.explains(), vec![r.at, r.at], "{case}: asked again");
                assert_eq!(r.records(), 2, "{case}: the record asked again");
                assert_explained(&r.h);
                assert_eq!(value_of(&r.h, "Explain heading"), profile(look).time(r.at));
                r.h.run_steps(6);
                assert_eq!((r.explains().len(), r.records()), (2, 2), "{case}: once");
            }
        }
    }
}

/// Item 527 (BC-221, BC-3392): a new connection asks the second explained again, its Explain and its record, the next
/// time Bottlenecks is drawn: not while About is shown, at once when Bottlenecks is opened again, and once. In both
/// themes.
#[test]
fn a_new_connection_asks_a_refused_explain_and_record_again_in_both_themes() {
    for look in [DARK, LIGHT] {
        let mut r = refused(look);
        r.answer();
        // Another connection, a second later on the window's clock.
        r.clock.advance_micros(1_000_000);
        reconnect(&mut r.h);
        assert_eq!(
            (r.explains().len(), r.records()),
            (1, 1),
            "asked on Bottlenecks only"
        );
        open(&mut r.h, "Bottlenecks");
        r.h.run_steps(4);
        assert_eq!(r.explains(), vec![r.at, r.at], "asked again");
        assert_eq!(r.records(), 2, "the record asked again");
        assert_explained(&r.h);
        r.h.run_steps(6);
        assert_eq!((r.explains().len(), r.records()), (2, 2), "once");
    }
}

/// Item 527: asking the second explained again moves neither it nor Measurements' cursor. The pointer moved the cursor
/// on a chart of Measurements; "Refresh" on Bottlenecks then asks the second explained, which stays selected on the
/// lanes and in the panel, and Measurements' readout keeps the second the pointer left. Asked through a selection,
/// the second would have placed Measurements' cursor on it again. In both themes.
#[test]
fn asking_the_second_explained_again_moves_neither_it_nor_measurements_cursor_in_both_themes() {
    for look in [DARK, LIGHT] {
        let (source, asked) = Labelled::new(recent());
        let refusing = Arc::clone(&source.refusing);
        refusing.store(true, std::sync::atomic::Ordering::SeqCst);
        let mut h = timeline_harness(source, look);
        click_lanes(&mut h);
        let explains = || asked.lock().expect("lock").explains.clone();
        let at = explains().last().copied().expect("a second");
        let second = profile(look).time(at);
        assert!(value_of(&h, "Explain status").starts_with("The explanation could not be made"));
        open(&mut h, "Measurements");
        measurements_answered(&mut h);
        // About four minutes before the end of the 15 minutes, a minute before the second explained.
        let plot = history_plot_frames(&h)[0];
        h.event(egui::Event::PointerMoved(egui::pos2(
            plot.left() + plot.width() * 0.73,
            plot.center().y,
        )));
        h.run_steps(3);
        let pointed = value_of(&h, "Measurements cursor");
        assert_ne!(pointed, format!("Cursor: {second}"));
        open(&mut h, "Bottlenecks");
        refusing.store(false, std::sync::atomic::Ordering::SeqCst);
        h.get_by_label("Refresh").click();
        h.run_steps(4);
        assert_eq!(
            explains(),
            vec![at, at],
            "the second explained, asked again"
        );
        assert!(!has_value(&h, "Explain status"), "answered");
        assert_eq!(value_of(&h, "Explain heading"), second);
        assert!(
            value_of(&h, "Bottlenecks lanes").starts_with(&second),
            "still selected on the lanes"
        );
        open(&mut h, "Measurements");
        measurements_answered(&mut h);
        assert_eq!(
            value_of(&h, "Measurements cursor"),
            pointed,
            "{look:?}: the second the pointer left"
        );
    }
}

/// A feed over the real session that logs the seconds of the Explain commands the window sends, and whose rounds run
/// only while `open` is set: meanwhile the commands wait in the session's queue and nothing is answered, as while it
/// serves a long request.
struct Logged {
    feed: perfy::ui::source::session::InlineFeed<Labelled>,
    open: Arc<std::sync::atomic::AtomicBool>,
    explains: Arc<Mutex<Vec<Timestamp>>>,
}

impl perfy::ui::source::session::Feed for Logged {
    fn send(&mut self, command: perfy::ui::source::Command) {
        if let perfy::ui::source::Command::Explain { at, .. } = &command {
            self.explains.lock().expect("lock").push(*at);
        }
        self.feed.send(command);
    }

    fn poll(&mut self) -> Vec<perfy::ui::source::Event> {
        if self.open.load(std::sync::atomic::Ordering::SeqCst) {
            self.feed.poll()
        } else {
            Vec::new()
        }
    }
}

/// A window over [`Logged`] and the `recent` runs, on a clock the test moves, on Measurements with its cursor placed
/// on the second explained on Bottlenecks ("Show in Measurements").
struct Logging {
    h: Harness<'static, App>,
    clock: Arc<perfy_model::time::ManualClock>,
    /// The switch of the session's rounds.
    rounds: Arc<std::sync::atomic::AtomicBool>,
    /// The seconds of the Explain commands sent.
    sent: Arc<Mutex<Vec<Timestamp>>>,
    /// The second explained.
    at: Timestamp,
}

/// [`Logging`] in `look`.
fn logging(look: Look) -> Logging {
    let (source, _) = Labelled::new(recent());
    let rounds = Arc::new(std::sync::atomic::AtomicBool::new(true));
    let sent: Arc<Mutex<Vec<Timestamp>>> = Arc::default();
    let feed = Logged {
        feed: perfy::ui::source::session::InlineFeed::new(source),
        open: Arc::clone(&rounds),
        explains: Arc::clone(&sent),
    };
    let (mut h, clock) = clocked_feed(Box::new(feed), look);
    open(&mut h, "Bottlenecks");
    click_lanes(&mut h);
    let at = sent
        .lock()
        .expect("lock")
        .last()
        .copied()
        .expect("the second clicked");
    // Through AccessKit, so that no pointer rests on a plot of Measurements once the page switches.
    h.get_by_label(perfy::ui::pages::timeline::SHOW_IN_MEASUREMENTS)
        .click_accesskit();
    h.run();
    measurements_answered(&mut h);
    Logging {
        h,
        clock,
        rounds,
        sent,
        at,
    }
}

/// Item 527: a second selected after "Refresh" or a new connection, before the Timeline answer they ask again has come,
/// is asked once, by its selection. The session is held from the trigger until after the selection, so that the
/// Timeline answer comes after it: "What limited this?" selects and explains the second, Bottlenecks shows the
/// Timeline answer when it comes, and the window sends no other Explain. In both themes.
#[test]
fn a_second_selected_before_the_timeline_answer_is_asked_once_in_both_themes() {
    use std::sync::atomic::Ordering::SeqCst;
    for look in [DARK, LIGHT] {
        for reconnecting in [false, true] {
            let mut w = logging(look);
            if reconnecting {
                w.clock.advance_micros(1_000_000);
                reconnect(&mut w.h);
                w.rounds.store(false, SeqCst);
                // As "What limited this?" does, on Measurements, which the window has not drawn on the new
                // connection.
                perfy::ui::pages::timeline::open_second(w.h.state_mut(), w.at);
            } else {
                w.rounds.store(false, SeqCst);
                w.h.get_by_label("Refresh").click();
                w.h.run();
                w.h.get_by_label("What limited this?").click();
            }
            w.h.run_steps(3);
            assert_eq!(w.h.state().page, perfy::ui::app::Page::Timeline);
            assert_eq!(value_of(&w.h, "Explain status"), "Explaining");
            w.rounds.store(true, SeqCst);
            w.h.run_steps(6);
            assert!(
                !has_value(&w.h, "Explain status"),
                "reconnecting {reconnecting}: answered"
            );
            assert_eq!(
                *w.sent.lock().expect("lock"),
                vec![w.at, w.at],
                "reconnecting {reconnecting}: the click on the lanes and the selection"
            );
        }
    }
}

/// Item 527: a second clicked while the service is away is asked once the window is connected again: the session sends
/// the request it kept on the new connection, and the answer, which came over that connection, is not asked again.
/// Recorded on the connection it was made on, the second would have been asked twice. In both themes.
#[test]
fn a_second_explained_while_the_service_is_away_is_asked_once_in_both_themes() {
    for look in [DARK, LIGHT] {
        let (source, asked) = Labelled::new(seconds());
        let gone = Arc::clone(&source.gone);
        let mut h = timeline_harness(source, look);
        gone.store(true, std::sync::atomic::Ordering::SeqCst);
        h.run();
        assert!(has_value(&h, "Bottlenecks note"), "the service is away");
        click_lanes(&mut h);
        let explains = || asked.lock().expect("lock").explains.clone();
        assert!(explains().is_empty(), "kept by the session");
        assert_eq!(value_of(&h, "Explain status"), "Explaining");
        gone.store(false, std::sync::atomic::Ordering::SeqCst);
        h.get_by_label("Reconnect now").click();
        h.run_steps(6);
        assert!(!has_value(&h, "Bottlenecks note"), "connected again");
        assert_eq!(explains().len(), 1, "{:?}", explains());
        assert!(!has_value(&h, "Explain status"), "answered");
    }
}

/// The Explain requests the service answered.
fn explains_served(asked: &Arc<Mutex<Asked>>) -> usize {
    asked.lock().expect("lock").explains.len()
}

/// The queries of the record of a second the service answered, its own or its minute's means (one column).
fn record_queries(asked: &Arc<Mutex<Asked>>) -> usize {
    asked
        .lock()
        .expect("lock")
        .label_queries
        .iter()
        .filter(|q| q.px == 1)
        .count()
}

/// Whether the Explain panel shows the fold "How Perfy decided" (an answer of the service).
fn trace_shown(h: &Harness<'static, App>) -> bool {
    h.query_by_label(perfy::ui::pages::timeline::TRACE_FOLD)
        .is_some()
}

/// Takes the service away until [`bring_back`]: the window loses the connection and says so.
fn take_away(h: &mut Harness<'static, App>, gone: &Arc<std::sync::atomic::AtomicBool>) {
    gone.store(true, std::sync::atomic::Ordering::SeqCst);
    h.run();
    assert!(has_value(h, "Bottlenecks note"), "the service is away");
}

/// Brings the service back a second later on the window's clock and presses "Reconnect now"; the window has not drawn
/// a frame since.
fn bring_back(
    h: &mut Harness<'static, App>,
    gone: &Arc<std::sync::atomic::AtomicBool>,
    clock: &perfy_model::time::ManualClock,
) {
    clock.advance_micros(1_000_000);
    gone.store(false, std::sync::atomic::Ordering::SeqCst);
    h.get_by_label("Reconnect now").click();
}

/// Item 527 (527-correctness-1, BC-3432): a new connection while Bottlenecks is shown asks the second explained again
/// once the settings of the connection are known. Under "Keep everything" a second 40 days old is asked again and its
/// answer stays shown. Before, the first frame of the connection, which has cleared the settings and not had them
/// again, took the default 30 days: it sent nothing, read "No second-by-second detail is stored for this second", and
/// kept that once the settings came. In both themes.
#[test]
fn a_new_connection_on_bottlenecks_asks_an_old_second_kept_forever_in_both_themes() {
    use perfy_model::retention::Choice;
    for look in [DARK, LIGHT] {
        let (mut source, asked) = Labelled::new(aged(40));
        with_choice(&mut source, Choice::KeepEverything);
        let gone = Arc::clone(&source.gone);
        let (mut h, clock) = clocked(source, look);
        open(&mut h, "Bottlenecks");
        h.run_steps(3);
        click_lanes(&mut h);
        h.run_steps(3);
        assert!(trace_shown(&h), "explained");
        take_away(&mut h, &gone);
        bring_back(&mut h, &gone, &clock);
        h.run_steps(6);
        assert!(!has_value(&h, "Bottlenecks note"), "connected again");
        assert_eq!(explains_served(&asked), 2, "{look:?}: asked again");
        assert!(
            !has_value(&h, "Explain status"),
            "{}",
            value_of(&h, "Explain status")
        );
        assert!(trace_shown(&h), "{look:?}: the answer");
    }
}

/// Item 527 (BC-3432): a new connection while Bottlenecks is shown decides with the connection's settings whether the
/// second explained is asked again. Under "1 week" a second 10 days old stays unasked, its sentence naming 7 days.
/// Before, the first frame of the connection took the default 30 days and sent its Explain. In both themes.
#[test]
fn a_new_connection_on_bottlenecks_leaves_a_second_past_the_retention_unasked_in_both_themes() {
    use perfy::ui::pages::timeline::raw_expired_text;
    use perfy_model::retention::Choice;
    for look in [DARK, LIGHT] {
        let (mut source, asked) = Labelled::new(aged(10));
        with_choice(&mut source, Choice::OneWeek);
        let gone = Arc::clone(&source.gone);
        let (mut h, clock) = clocked(source, look);
        open(&mut h, "Bottlenecks");
        h.run_steps(3);
        click_lanes(&mut h);
        take_away(&mut h, &gone);
        bring_back(&mut h, &gone, &clock);
        h.run_steps(6);
        assert!(!has_value(&h, "Bottlenecks note"), "connected again");
        assert_eq!(explains_served(&asked), 0, "{look:?}");
        assert_eq!(value_of(&h, "Explain status"), raw_expired_text(Some(7)));
    }
}

/// Item 527 (BC-3432): a second clicked on a new connection before its settings are known is asked of the service,
/// which says whether it holds it. The first status refresh of the connection times out, so that the session holds
/// its queue, the settings request with it, while the window is connected and draws the lanes kept from before. Under
/// "Keep everything" a second 40 days old is explained once the hold is over. Before, the click took the default 30
/// days: it sent nothing, and the second read "No second-by-second detail is stored for this second" once the settings
/// came. In both themes.
#[test]
fn a_second_clicked_before_the_settings_of_a_connection_are_known_is_asked_in_both_themes() {
    use perfy_model::retention::Choice;
    use std::sync::atomic::Ordering::SeqCst;
    for look in [DARK, LIGHT] {
        let (mut source, asked) = Labelled::new(aged(40));
        with_choice(&mut source, Choice::KeepEverything);
        let (gone, busy) = (Arc::clone(&source.gone), Arc::clone(&source.busy_once));
        let (mut h, clock) = clocked_session(source, look);
        open(&mut h, "Bottlenecks");
        h.run_steps(3);
        take_away(&mut h, &gone);
        gone.store(false, SeqCst);
        busy.store(true, SeqCst);
        // The session connects again on its first backoff, 1 s, and its status refresh times out.
        clock.advance_micros(1_000_000);
        h.run_steps(3);
        let model = &h.state().model;
        assert!(
            model.is_connected() && model.busy.is_some() && model.settings.is_none(),
            "connected, the settings not known"
        );
        click_lanes(&mut h);
        clock.advance_micros(5_000_000);
        h.run_steps(6);
        assert_eq!(explains_served(&asked), 1, "{look:?}");
        assert!(
            !has_value(&h, "Explain status"),
            "{}",
            value_of(&h, "Explain status")
        );
    }
}

/// Item 527 (527-correctness-2, BC-3431): a second past the raw retention clicked while the service is away is read
/// once on the next connection: its record (its minute's means), which it asks alone, waits in the session's queue,
/// and its answer counts the second as asked on that connection. Before, only an Explain answer did, and the minute's
/// means were read twice. In both themes.
#[test]
fn a_second_past_the_retention_clicked_while_the_service_is_away_is_read_once_in_both_themes() {
    use perfy_model::retention::Choice;
    for look in [DARK, LIGHT] {
        let (mut source, asked) = Labelled::new(aged(40));
        with_choice(&mut source, Choice::KeepSummaries);
        // A minute's means, so that the catalogue holds the label series.
        source.minutes.insert(0, gpu_second());
        let gone = Arc::clone(&source.gone);
        let (mut h, clock) = clocked(source, look);
        open(&mut h, "Bottlenecks");
        h.run_steps(3);
        take_away(&mut h, &gone);
        click_lanes(&mut h);
        assert_eq!(record_queries(&asked), 0, "kept by the session");
        bring_back(&mut h, &gone, &clock);
        h.run_steps(6);
        assert!(!has_value(&h, "Bottlenecks note"), "connected again");
        assert_eq!(
            (explains_served(&asked), record_queries(&asked)),
            (0, 1),
            "{look:?}"
        );
    }
}

/// Item 527 (527-robustness-2, 527-tests-1, BC-3431): a second clicked while the service is away is asked once also
/// when the first status refresh of the next connection times out: the session holds its queue for its backoff, the
/// window is connected meanwhile, and the requests it kept go out when the backoff is over. Before, the window asked
/// the second again as soon as it was connected: the session replaced the kept Explain, not the record, which the
/// service read twice. In both themes.
#[test]
fn a_second_clicked_while_away_is_asked_once_after_a_busy_reconnection_in_both_themes() {
    use std::sync::atomic::Ordering::SeqCst;
    for look in [DARK, LIGHT] {
        let (source, asked) = gpu_labelled();
        let (gone, busy) = (Arc::clone(&source.gone), Arc::clone(&source.busy_once));
        let (mut h, clock) = clocked_session(source, look);
        open(&mut h, "Bottlenecks");
        h.run_steps(3);
        take_away(&mut h, &gone);
        click_lanes(&mut h);
        gone.store(false, SeqCst);
        busy.store(true, SeqCst);
        // The session connects again on its first backoff, 1 s, and its status refresh times out.
        clock.advance_micros(1_000_000);
        h.run_steps(3);
        assert!(
            h.state().model.is_connected() && h.state().model.busy.is_some(),
            "connected, the service busy"
        );
        assert_eq!(record_queries(&asked), 0, "held by the session");
        clock.advance_micros(5_000_000);
        h.run_steps(6);
        assert_eq!(
            (explains_served(&asked), record_queries(&asked)),
            (1, 1),
            "{look:?}"
        );
        assert!(
            !has_value(&h, "Explain status"),
            "{}",
            value_of(&h, "Explain status")
        );
    }
}

/// Item 527 (527-tests-4, BC-3433): "Refresh" keeps the answer of the second explained on the panel while it is asked
/// again, as the lanes keep theirs, and shows the new answer when it comes. Before, the panel read "Explaining" and
/// the fold "How Perfy decided" left it until the answer. In both themes.
#[test]
fn the_answer_stays_shown_while_the_second_is_asked_again_in_both_themes() {
    use std::sync::atomic::Ordering::SeqCst;
    for look in [DARK, LIGHT] {
        let (source, _) = Labelled::new(recent());
        let rounds = Arc::new(std::sync::atomic::AtomicBool::new(true));
        let sent: Arc<Mutex<Vec<Timestamp>>> = Arc::default();
        let feed = Logged {
            feed: perfy::ui::source::session::InlineFeed::new(source),
            open: Arc::clone(&rounds),
            explains: Arc::clone(&sent),
        };
        let (mut h, _clock) = clocked_feed(Box::new(feed), look);
        open(&mut h, "Bottlenecks");
        click_lanes(&mut h);
        h.run_steps(3);
        assert!(trace_shown(&h), "explained");
        // The session's rounds held: the request asked again waits in its queue.
        rounds.store(false, SeqCst);
        h.get_by_label("Refresh").click();
        h.run_steps(3);
        assert_eq!(sent.lock().expect("lock").len(), 2, "asked again");
        assert!(
            !has_value(&h, "Explain status") && trace_shown(&h),
            "{look:?}: kept while asked again: {}",
            value_of(&h, "Explain status")
        );
        rounds.store(true, SeqCst);
        h.run_steps(4);
        assert!(
            !has_value(&h, "Explain status") && trace_shown(&h),
            "answered"
        );
    }
}

/// Item 527 (527-robustness-3, BC-3433): F5 leaves the keyboard focus on the fold "How Perfy decided" while it asks
/// the second explained again. Before, the fold left the panel until the answer, and egui dropped its focus. In both
/// themes.
#[test]
fn f5_leaves_the_keyboard_focus_on_the_trace_fold_in_both_themes() {
    for look in [DARK, LIGHT] {
        let (source, asked) = gpu_labelled();
        let mut h = timeline_harness(source, look);
        click_lanes(&mut h);
        h.run_steps(2);
        h.get_by_label(perfy::ui::pages::timeline::TRACE_FOLD)
            .focus();
        h.run();
        let focused = h.ctx.memory(|m| m.focused());
        assert!(focused.is_some(), "the fold has the focus");
        h.key_press(egui::Key::F5);
        h.run();
        assert_eq!(explains_served(&asked), 2, "asked again");
        assert_eq!(h.ctx.memory(|m| m.focused()), focused, "{look:?}");
    }
}

// ---------------------------------------------------------------------------------------------------------------
// D1 (item 289, BC-2963): a request that a newer one of its kind replaced in the session's queue.

mod superseded {
    use super::*;
    use perfy::ui::source::session::{Feed, InlineFeed};
    use perfy::ui::source::{Command, Event};
    use std::sync::atomic::{AtomicBool, Ordering};

    /// A feed over the real session whose rounds run only while `open` is set: the commands sent meanwhile wait in
    /// the session's queue, as they do while it serves a long request or waits out a busy service. `others` are
    /// another caller's commands, queued after the window's at the next round.
    struct Gated {
        feed: InlineFeed<Labelled>,
        open: Arc<AtomicBool>,
        others: Arc<Mutex<Vec<Command>>>,
    }

    impl Feed for Gated {
        fn send(&mut self, command: Command) {
            self.feed.send(command);
        }
        fn poll(&mut self) -> Vec<Event> {
            if !self.open.load(Ordering::SeqCst) {
                return Vec::new();
            }
            for command in self.others.lock().expect("lock").drain(..) {
                self.feed.send(command);
            }
            self.feed.poll()
        }
    }

    struct Gate {
        open: Arc<AtomicBool>,
        others: Arc<Mutex<Vec<Command>>>,
    }

    impl Gate {
        fn hold(&self) {
            self.open.store(false, Ordering::SeqCst);
        }
        fn release(&self) {
            self.open.store(true, Ordering::SeqCst);
        }
    }

    /// The window over the gated session, connected, with the label series in the catalogue (the scores chart of
    /// "What limited my machine?").
    fn gated(look: Look) -> (Harness<'static, App>, Arc<Mutex<Asked>>, Gate) {
        let (mut source, asked) = Labelled::new(seconds());
        source.records.insert(t(100).micros(), cpu_second());
        let gate = Gate {
            open: Arc::new(AtomicBool::new(true)),
            others: Arc::default(),
        };
        let feed = Gated {
            feed: InlineFeed::new(source),
            open: Arc::clone(&gate.open),
            others: Arc::clone(&gate.others),
        };
        let mut h = harness(app(Box::new(feed), look, None, None));
        h.run();
        (h, asked, gate)
    }

    /// Measurements on "What limited my machine?", its limiter shares answered (item 299: the legend of the lanes
    /// item, which shows it only with an answer).
    fn limiter_view(h: &mut Harness<'static, App>) {
        open(h, "Measurements");
        tall(h);
        h.get_by_role_and_label(
            egui::accesskit::Role::RadioButton,
            "What limited my machine?",
        )
        .click();
        h.run();
        h.run();
        let shares = value_of(h, &perfy::ui::pages::history::lanes_node("shares"));
        assert!(shares.starts_with("Limited by"), "answered: {shares}");
    }

    /// The Timeline requests the service was asked at `per` for the 15 minutes ending `before` µs before the end of
    /// the shared range at the trace's end (within 2 s).
    fn asked_ending_before(asked: &Arc<Mutex<Asked>>, before: i64, per: TimelinePer) -> usize {
        let end = last_tick(&trace()).micros() + 1_000_000;
        asked
            .lock()
            .expect("lock")
            .timelines
            .iter()
            .filter(|r| {
                r.per == per
                    && (end - r.to.micros() - before).abs() <= 2_000_000
                    && r.to.micros_since(r.from) == 15 * 60_000_000
            })
            .count()
    }

    /// Item 297: the limiter shares and Bottlenecks read one Timeline cache. A key of the limiter shares still queued
    /// when Bottlenecks asks another key (its "1 min" strip) is replaced by it (only the newest is sent); the cache
    /// hears of it and the limiter shares ask the key again when Measurements is shown, instead of waiting for an
    /// answer until the window restarts.
    #[test]
    fn the_limiter_shares_ask_again_after_bottlenecks_replaced_their_request_in_both_themes() {
        for look in [DARK, LIGHT] {
            let (mut h, asked, gate) = gated(look);
            limiter_view(&mut h);
            gate.hold();
            // "Earlier" moves the 15-minute range 7.5 minutes back: the limiter asks that range per second.
            h.get_by_label("Earlier").click();
            h.run();
            open(&mut h, "Bottlenecks");
            // The same range per minute: another key, sent after the limiter's.
            h.get_by_role_and_label(egui::accesskit::Role::Button, "1 min")
                .click();
            h.run();
            gate.release();
            h.run();
            assert!(has_value(&h, "Visible period"), "Bottlenecks is answered");
            assert_eq!(
                asked_ending_before(&asked, 450_000_000, TimelinePer::Second),
                0,
                "replaced unsent"
            );
            open(&mut h, "Measurements");
            h.run();
            h.run();
            assert_eq!(
                asked_ending_before(&asked, 450_000_000, TimelinePer::Second),
                1,
                "the stepped range of the limiter shares is asked of the service"
            );
            // Item 299: the lanes' legend, drawn once their runs are answered.
            let shares = value_of(&h, &perfy::ui::pages::history::lanes_node("shares"));
            assert!(shares.starts_with("Limited by"), "{shares}");
        }
    }

    /// The other way round: a key Bottlenecks asked, replaced by the limiter shares' newer key while the session is
    /// busy, is asked again when Bottlenecks shows its range again ("Back"), instead of "Updating" until the window
    /// restarts.
    #[test]
    fn bottlenecks_asks_again_after_the_limiter_shares_replaced_its_request_in_both_themes() {
        for look in [DARK, LIGHT] {
            let (mut h, asked, gate) = gated(look);
            limiter_view(&mut h);
            open(&mut h, "Bottlenecks");
            assert!(has_value(&h, "Visible period"), "Bottlenecks is answered");
            gate.hold();
            // "Earlier" moves the 15 minutes 7.5 minutes back: Bottlenecks asks that range.
            h.get_by_label("Earlier").click();
            h.run();
            open(&mut h, "Measurements");
            // Again on Measurements, whose limiter shares ask the range 15 minutes back.
            h.get_by_label("Earlier").click();
            h.run();
            gate.release();
            h.run();
            h.run();
            assert_eq!(
                asked_ending_before(&asked, 450_000_000, TimelinePer::Second),
                0,
                "replaced unsent"
            );
            assert_eq!(
                asked_ending_before(&asked, 900_000_000, TimelinePer::Second),
                1
            );
            open(&mut h, "Bottlenecks");
            h.get_by_label("Back").click();
            h.run();
            h.run();
            assert_eq!(
                asked_ending_before(&asked, 450_000_000, TimelinePer::Second),
                1,
                "the stepped range of Bottlenecks is asked of the service"
            );
            assert!(
                !has_value(&h, "Bottlenecks status"),
                "{}",
                value_of(&h, "Bottlenecks status")
            );
        }
    }

    /// An Explain of the clicked second replaced by another caller's newer Explain is asked again, instead of
    /// "Explaining" until the next click.
    #[test]
    fn an_explain_replaced_by_another_callers_is_asked_again_in_both_themes() {
        for look in [DARK, LIGHT] {
            let (mut h, asked, gate) = gated(look);
            open(&mut h, "Bottlenecks");
            gate.hold();
            click_lanes(&mut h);
            gate.others.lock().expect("lock").push(Command::Explain {
                request: u64::MAX,
                at: t(10),
            });
            gate.release();
            h.run();
            h.run();
            let explains = asked.lock().expect("lock").explains.clone();
            assert_eq!(explains.len(), 2, "{explains:?}");
            assert_eq!(explains[0], t(10), "the other caller's");
            assert!(
                (t(64)..t(180)).contains(&explains[1]),
                "the clicked second, asked again: {explains:?}"
            );
            assert!(
                !has_value(&h, "Explain status") || value_of(&h, "Explain status") != "Explaining",
                "the panel shows the answer"
            );
        }
    }
}

/// BC-3132 (item 397): an annotation and a run read on Bottlenecks as on the Advice page: "Note: ..." for the
/// service's "note: ...", "took ..., CPU time ..." for its "wall ..., CPU ...", never "Annotation: note: ...". An
/// event list with no event or with control and bidirectional characters still draws. In both themes.
#[test]
fn annotations_and_runs_read_as_on_the_advice_page_in_both_themes() {
    use perfy_wire::advice::{EventKind, EventLine};
    let event = |at, kind, text: &str| EventLine {
        at: t(at),
        kind,
        text: Line(text.to_owned()),
    };
    for look in [DARK, LIGHT] {
        let mut reply = seconds();
        reply.events = vec![
            event(
                30,
                EventKind::Run,
                "cargo build -r: wall 93.5 s, CPU 2400.0 s, exit code 0",
            ),
            event(90, EventKind::Annotation, "note: new cooler"),
            event(120, EventKind::Annotation, "change: BIOS 1.2"),
        ];
        let (source, _) = Labelled::new(reply);
        let h = timeline_harness(source, look);
        // Newest first, as the other lists.
        assert_eq!(
            value_of(&h, "Bottlenecks event 1"),
            format!("{}  Change note: BIOS 1.2", local(look, 120))
        );
        assert_eq!(
            value_of(&h, "Bottlenecks event 2"),
            format!("{}  Note: new cooler", local(look, 90))
        );
        assert_eq!(
            value_of(&h, "Bottlenecks event 3"),
            format!(
                "{}  Run: cargo build -r: took 93.5 s, CPU time 2400.0 s, exit code 0",
                local(look, 30)
            )
        );

        // No event: no list, and the page draws.
        let mut reply = seconds();
        reply.events = Vec::new();
        let (source, _) = Labelled::new(reply);
        let h = timeline_harness(source, look);
        assert!(!has_value(&h, "Bottlenecks event 1"));

        // Garbage texts: empty, only a prefix, and control and bidirectional characters.
        let mut reply = seconds();
        reply.events = vec![
            event(30, EventKind::Run, ": wall "),
            event(60, EventKind::Annotation, "note: "),
            event(90, EventKind::Annotation, "\u{202e}note: \u{0}\u{1b}[31mx"),
            event(120, EventKind::Run, ""),
        ];
        let (source, _) = Labelled::new(reply);
        let h = timeline_harness(source, look);
        assert!(has_value(&h, "Bottlenecks event 4"));
        for n in 1..=4 {
            let line = value_of(&h, &format!("Bottlenecks event {n}"));
            assert!(
                !line.contains('\u{202e}') && !line.contains('\u{1b}'),
                "{line:?}"
            );
        }
    }
}

/// Item 531: the not-read span of the fixture's gap (64 to 180 s), as a service of protocol 10 sends it.
fn not_read_gap() -> Vec<perfy_wire::timeline::NotReadSpan> {
    vec![perfy_wire::timeline::NotReadSpan {
        from: t(64),
        to: t(180),
        cause: perfy_wire::timeline::NotReadCause::Quarantined,
    }]
}

/// Item 531 (BC-132): a second whose stored labels the service could not read is not a gap: Explain, the cursor, the
/// hover of the Not recorded lane and the visible period say "Not read", the legend names it, and no "Not recorded"
/// line is left for it. In both themes.
#[test]
fn a_second_not_read_is_worded_not_read_in_both_themes() {
    for look in [DARK, LIGHT] {
        let mut reply = seconds();
        reply.runs.remove(2); // 64 s to 180 s, around the lanes' centre, which the click selects
        let (mut source, _) = Labelled::new(reply);
        source.not_read = not_read_gap();
        let mut h = timeline_harness(source, look);
        click_lanes(&mut h);
        let line = format!(
            "Not read: the stored labels of this block do not decode \u{b7} {}\u{2013}{} (1\u{a0}min\u{a0}56\u{a0}s)",
            local(look, 64),
            local(look, 179)
        );
        assert_eq!(value_of(&h, "Explain verdict"), line);
        let cursor = value_of(&h, "Bottlenecks cursor");
        assert!(
            cursor.ends_with(&line) && !cursor.contains("Not recorded"),
            "{cursor}"
        );
        assert_eq!(
            value_of(&h, "Visible period summary"),
            "1 episode \u{b7} Not recorded: 0 gaps (0\u{a0}s) \u{b7} Not read: 1\u{a0}min\u{a0}56\u{a0}s"
        );
        // Review 623 (A-07): the seconds not read were labelled; the heading's base is the seconds read.
        let heading = value_of(&h, "Visible period");
        assert!(heading.ends_with(" labelled and read)"), "{heading}");
        assert!(shows(&h, "Not read"), "the legend names it");
        let rect = h.get_by_label("Bottlenecks lanes").rect();
        let p = egui::pos2(
            rect.left() + rect.width() * 120.0 / 240.0,
            rect.top() + 16.0 + 18.0 * 2.0 + 9.0,
        );
        hover_at(&mut h, p);
        assert!(shows(&h, &line), "the hover of the Not recorded lane");
        assert!(
            !shows(&h, "Not recorded: no data"),
            "no gap line is left for the second"
        );
    }
}

/// Item 531 (UIR-06, BC-870): a service of protocol 9 sends no span: the second keeps today's gap line and the page
/// shows no error. In both themes.
#[test]
fn an_older_service_keeps_the_gap_words_without_an_error_in_both_themes() {
    for look in [DARK, LIGHT] {
        let mut reply = seconds();
        reply.runs.remove(2);
        let (mut source, _) = Labelled::new(reply);
        source.proto = 9;
        source.not_read = not_read_gap();
        let mut h = timeline_harness(source, look);
        click_lanes(&mut h);
        let line = value_of(&h, "Explain verdict");
        assert!(line.starts_with("Not recorded: no data"), "{line}");
        assert!(!shows(&h, "Not read"), "no not-read words");
        assert!(!shows(&h, "could not be loaded"), "no error");
    }
}

/// Item 531 (AGENTS.md section 15): spans as no service sends them (overlapping, reversed, empty, outside the range,
/// at absurd times, more than the cap) never stop the page: the lanes, the cursor and Explain draw, the page has no
/// fault, and a second inside one of them reads "Not read". Hostile spans over the fixture's range, seeded.
#[test]
fn hostile_not_read_spans_keep_bottlenecks_drawing() {
    perfy_testkit::check("timeline-hostile-not-read", 6, |rng, case| {
        let look = if rng.chance(0.5) { DARK } else { LIGHT };
        let mut reply = seconds();
        reply.runs.remove(2);
        let (mut source, _) = Labelled::new(reply);
        source.not_read = common::hostile::not_read(rng, Some((t(0), t(240))));
        // One span that holds the selected second, so that its words are checked too.
        source.not_read.push(perfy_wire::timeline::NotReadSpan {
            from: t(100),
            to: t(150),
            cause: perfy_wire::timeline::NotReadCause::Undecodable,
        });
        let mut h = timeline_harness(source, look);
        show_details(&mut h);
        click_lanes(&mut h);
        let faults: Vec<String> = h
            .state()
            .faults_on(perfy::ui::app::Page::Timeline)
            .iter()
            .map(|(_, f)| f.message.clone())
            .collect();
        if !faults.is_empty() {
            return Err(format!("case {case}: {faults:?}"));
        }
        let line = value_of(&h, "Explain verdict");
        if !line.starts_with("Not read: the stored labels of this block do not decode") {
            return Err(format!("case {case}: {line}"));
        }
        Ok(())
    });
}

/// Review 531-tests-1 (BC-132): a gap only partly not read (64 to 180 s, not read 64 to 100 s): the selected second
/// outside the span (the lanes' centre, 120 s) names only the recorded gap's part, 100 to 180 s, whose length the
/// visible period gives too, not the whole gap with the not-read seconds. In both themes.
#[test]
fn a_second_beside_a_not_read_span_names_only_the_gap_part_in_both_themes() {
    for look in [DARK, LIGHT] {
        let mut reply = seconds();
        reply.runs.remove(2);
        let (mut source, _) = Labelled::new(reply);
        source.not_read = vec![perfy_wire::timeline::NotReadSpan {
            from: t(64),
            to: t(100),
            cause: perfy_wire::timeline::NotReadCause::Undecodable,
        }];
        let mut h = timeline_harness(source, look);
        click_lanes(&mut h);
        let line = format!(
            "Not recorded: no data from the Perfy service (not running, asleep, recording stopped or without sensors) \
             \u{b7} {}\u{2013}{} (1\u{a0}min\u{a0}20\u{a0}s)",
            local(look, 100),
            local(look, 179)
        );
        let cursor = value_of(&h, "Bottlenecks cursor");
        assert_eq!(
            (
                value_of(&h, "Explain verdict"),
                cursor.ends_with(&line),
                value_of(&h, "Visible period summary"),
            ),
            (
                line.clone(),
                true,
                "1 episode \u{b7} Not recorded: 1 gap (1\u{a0}min\u{a0}20\u{a0}s) \u{b7} Not read: 36\u{a0}s"
                    .to_owned()
            ),
            "{cursor}"
        );
    }
}

/// Review 531-window-2: an answer whose older not-read spans the service left out says so under the lanes (their
/// seconds read as gaps); an answer without any says nothing. In both themes.
#[test]
fn not_read_spans_left_out_are_named_in_both_themes() {
    for look in [DARK, LIGHT] {
        let mut reply = seconds();
        reply.runs.remove(2);
        let (mut source, _) = Labelled::new(reply.clone());
        source.not_read = not_read_gap();
        source.not_read_left_out = 3;
        let h = timeline_harness(source, look);
        let (mut none, _) = Labelled::new(reply);
        none.not_read = not_read_gap();
        let without = timeline_harness(none, look);
        assert_eq!(
            (
                value_of(&h, "Not-read spans left out"),
                has_value(&without, "Not-read spans left out"),
            ),
            (
                "3 older spans of stored labels that do not decode are not shown: their seconds are drawn as gaps. \
                 Choose a shorter range to see them."
                    .to_owned(),
                false
            )
        );
    }
}

/// Item 593 (BC-1056, BC-3644): a service that counts the most a `u32` holds, over more spans than the window keeps
/// (its own drops are added, saturating), still gets its sentence under the lanes, with the count as sent; and a count
/// with no span at all is worded the same. In both themes.
#[test]
fn an_absurd_count_of_not_read_spans_left_out_is_worded_in_both_themes() {
    let sentence = "4294967295 older spans of stored labels that do not decode are not shown: their seconds are drawn \
                    as gaps. Choose a shorter range to see them.";
    for look in [DARK, LIGHT] {
        let mut reply = seconds();
        reply.runs.remove(2);
        let (mut over, _) = Labelled::new(reply.clone());
        over.not_read = (0..perfy_wire::timeline::MAX_NOT_READ as i64 + 40)
            .map(|i| perfy_wire::timeline::NotReadSpan {
                from: Timestamp::from_micros(t(0).micros() + i * 2_000),
                to: Timestamp::from_micros(t(0).micros() + i * 2_000 + 1_000),
                cause: perfy_wire::timeline::NotReadCause::Undecodable,
            })
            .collect();
        over.not_read_left_out = u32::MAX;
        let (mut empty, _) = Labelled::new(reply);
        empty.not_read_left_out = u32::MAX;
        assert_eq!(
            (
                value_of(&timeline_harness(over, look), "Not-read spans left out"),
                value_of(&timeline_harness(empty, look), "Not-read spans left out"),
            ),
            (sentence.to_owned(), sentence.to_owned())
        );
    }
}

/// Review 531-tests-3 (TL-AGG, item 531): at 5 min, a bin whose seconds without a run are mostly not read (600 to
/// 900 s: 240 s without a run, 200 s of them not read) and one where they are mostly a gap (300 to 600 s: 120 s
/// without a run, 20 s of them not read) hover the Not recorded and Not read shares apart. In both themes.
#[test]
fn a_bin_hovers_its_not_recorded_and_not_read_shares_apart_in_both_themes() {
    for look in [DARK, LIGHT] {
        let (mut source, _) = Labelled::new(mixed_workloads());
        source.not_read = vec![
            perfy_wire::timeline::NotReadSpan {
                from: t(480),
                to: t(500),
                cause: perfy_wire::timeline::NotReadCause::Undecodable,
            },
            perfy_wire::timeline::NotReadSpan {
                from: t(660),
                to: t(860),
                cause: perfy_wire::timeline::NotReadCause::Quarantined,
            },
        ];
        let mut h = timeline_harness(source, look);
        h.get_by_role_and_label(egui::accesskit::Role::Button, "5 min")
            .click();
        h.run();
        for (secs, recorded, read) in [(750.0, "13", "67"), (450.0, "33", "7")] {
            let p = lane_point(&h, 2, secs);
            hover_at(&mut h, p);
            let lines = (
                shows(&h, &format!("Not recorded: {recorded}\u{a0}%")),
                shows(&h, &format!("Not read: {read}\u{a0}%")),
            );
            assert_eq!(lines, (true, true), "the bin at {secs} s");
            hover_at(&mut h, egui::pos2(1.0, 1.0));
        }
    }
}

/// Review 531-wording-6 and 531-tests-6 (H3-01): under a workload filter a second inside a not-read span still reads
/// "Not read", the visible period counts the not-read time apart from the time filtered out, and the legend names the
/// lane it is drawn in, "Filtered out". In both themes.
#[test]
fn a_not_read_span_under_a_workload_filter_is_worded_not_read_in_both_themes() {
    for look in [DARK, LIGHT] {
        let mut reply = seconds();
        reply.runs.remove(2);
        reply.workload = Some(3);
        let (mut source, _) = Labelled::new(reply);
        source.not_read = not_read_gap();
        let mut h = timeline_harness(source, look);
        click_lanes(&mut h);
        let summary = value_of(&h, "Visible period summary");
        assert_eq!(
            (
                value_of(&h, "Explain verdict")
                    .starts_with("Not read: the stored labels of this block do not decode \u{b7} "),
                summary.contains("Filtered out: ")
                    && summary.ends_with("Not read: 1\u{a0}min\u{a0}56\u{a0}s"),
                shows(
                    &h,
                    "Legend: Not read, faint grey, named in the Filtered out lane"
                ),
            ),
            (true, true, true),
            "{summary}"
        );
    }
}
