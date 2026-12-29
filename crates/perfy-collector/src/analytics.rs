//! The online classifier (docs/design/analytics.md §8, §11; M6b).
//!
//! - [`prepare`] (before the writer thread starts, while the host still owns the `Writer`): binds the registered
//!   series to the classifier's inputs ([`Layout`]), reads the machine facts of the last stored inventory
//!   snapshot, registers the `labels` sample group and the label series of the resources.
//! - Series registered later (the agent's GPU series once an agent declares them, the board series of the
//!   broker's first samples, a device that appears): the frame sink hands each to [`Online::register`], and the
//!   next frame of the analysed group binds the ones the classifier reads ([`extended_layout`], LE-02): the new
//!   layout keeps every instance index of the old one (a new GPU, disk or interface that ranks after all of its
//!   kind takes the next index; any other new entity is left out until the service restarts, and logged), the
//!   mapper is rebuilt with the recent frames of the slower groups, and the analytics thread restarts its engine
//!   with the new layout as after a change of facts (its state is lost, as in a gap; the open session goes on).
//! - [`Online`] runs on the runtime's supervisor thread inside the frame sink, for every frame of the 1 s group
//!   (and its process section): it quantizes the live values at their series resolution (what the store
//!   keeps), maps them ([`Mapper::map`]), runs the idle gate ([`is_active`]) to set the keep hint of the process
//!   section (storage.md §5: IDLE rows are kept on the 10 s grid only), and queues the second, with the process
//!   rows the store keeps, for the analytics thread. The queue is bounded and never waited on while sampling
//!   live: a full queue drops the second (counted and logged; the classifier then sees a gap). During a replay
//!   (`--source replay:`) the sink waits instead, so a replay at maximum speed classifies every second. Frames
//!   of slower groups go to the mapper's slow window.
//! - The analytics thread ([`Worker`]) classifies each second ([`LabelEngine::push`]) and sends each settled record
//!   as a frame of the `labels` group to the writer thread; it may wait on the writer's queue, never the reverse.
//!   A second's label is settled when the second 2 s later arrives (the centred median, DEC-224), and with the
//!   samples that exist at the end of the input: the stop, or the last second of a replay whose host serves its
//!   pipe on ([`EndTap`], item 332; the writer then commits the end's records at once). With a pipe server, the
//!   same frame then enters the live ring (after the writer's queue, as the runtime's frames: ipc.md §6.3), so a
//!   subscriber sees each label (UIR-08) within the second it is settled in (BC-310).
//!   Inventory snapshots reach it through [`FactsTap`] and apply by the rule of [`LabelEngine`].
//!
//! - Foreground (M8.14, M8.18): the active session's agent reports the foreground process's PID, CreateTime and
//!   image name (DEC-80: no path); [`Online::annotate`] takes the row of that (PID, CreateTime) in each process
//!   section of the analysed group ([`check_foreground`]) before the section is recorded or stored, so the store
//!   keeps the foreground row (M8.13, DEC-100 item 4) and the classifier reads it from the stored form (offline =
//!   online). A report whose image name differs from the row's is refused, and so is a row outside the agent's
//!   own session (the session of its pipe client), of session 0 (services) or of a system process of the session
//!   ([`SESSION_SYSTEM_IMAGES`], M8.19; the capture checks the same list before each PresentMon start, SG4-F02):
//!   counted ([`Counters::foreground_refused`]) and logged (image names only).
//!   Without an agent, or when the foreground has no row, the second has no foreground.
//! - Frame timing (M8): when the host runs a PresentMon capture ([`Prepared::set_frame_timing`]), the sink
//!   evaluates the PresentMon target rule (`perfy_analyze::workload::presentmon_target`, analytics.md §4: the
//!   foreground when it is mapped to GAME, or when it uses the 3D engine at least 30 % and is not a browser or
//!   media player; never for Game Mode alone, SG4-F04) on every second, before the IDLE thinning, debounces it
//!   ([`perfy_collect::frametiming::targeting`]) and hands the (PID, CreateTime) key and the agent's session to
//!   the capture. A target whose PID shows another CreateTime in the second's rows, or that the capture found
//!   gone, is dropped at once (SG4-F02). No foreground, no target, no PresentMon child. The sink checks the session rule again on the candidate's row
//!   ([`target_allowed`], M8.19): a process outside the reporting agent's session, or of session 0, is never
//!   handed to the capture. The rule starts a capture; a running one is held while the same (PID, CreateTime)
//!   stays the agent's foreground and passes the session check, whatever its 3D use (a loading screen, a menu),
//!   or while Perfy's own window is the foreground and it keeps presenting (GAME-FOCUS), unless the app map maps
//!   it away; it stops 5 s after it is no longer held, at once when gone or reused, or
//!   when it fails the session check (the reporting agent is of another session, or its row is outside the
//!   agent's session; R17-F02).
//!   Every change of the target is handed over with its reason ([`FrameTiming::set_target_because`], BC-295),
//!   which the stop note of the child it stops names: for a target no longer held, the reasons of the missed
//!   seconds ([`Misses`]: no foreground, another foreground, the session check, a map, another candidate), each
//!   with its count of seconds.
//!
//! - App map (M8.15): the `[analytics]` section of `config.toml` ([`classifier_config`]) is the classifier's
//!   configuration; a reload hands the new one to [`ConfigTap::set`], and the sink and the analytics thread
//!   apply it from the next second.
//!
//! The offline recompute (Explain, `query explain`) maps the stored data with the same [`Mapper`] and the same
//! rules, so it gives the stored label (offline = online).

use crate::ipc::ring::LiveRing;
use perfy_analyze::engine::LabelEngine;
use perfy_analyze::mapper::{Layout, MachineFacts, Mapper, READS, stored_second};
use perfy_analyze::pipeline::Episode;
use perfy_analyze::pipeline::{Settled, TickLabel, is_active};
use perfy_analyze::record;
use perfy_analyze::score::ResourceId;
use perfy_analyze::session::{Session, SessionTracker};
use perfy_analyze::signals::{ProcessKey, SecondInput};
use perfy_analyze::workload::Workload;
use perfy_analyze::{ClassifierConfig, Inventory};
use perfy_collect::frametiming::check::SESSION_SYSTEM_IMAGES;
use perfy_collect::frametiming::supervisor::{FrameTiming, Target};
use perfy_collect::frametiming::targeting::{START_AFTER, STOP_AFTER, Targeting};
use perfy_collect::groups::LABEL_GROUP;
use perfy_collect::register::Registration;
use perfy_model::config::{AnalyticsSettings, AppWorkload};
use perfy_model::frame::{GroupFrame, GroupId, Sample, SampleFlags};
use perfy_model::identity::{EntityKey, SeriesDesc, SeriesId, SeriesKey};
use perfy_model::inventory::Snapshot;
use perfy_model::log::Logger;
use perfy_model::metrics::EntityForm;
use perfy_model::process::{Activity, ProcessRow, ProcessSection, ProcessTick};
use perfy_model::time::Timestamp;
use perfy_model::units::{Quantized, Resolution};
use perfy_store::labels::{EpisodeRow, SessionRow};
use perfy_store::procs;
use perfy_store::writer::Writer;
use perfy_store::writer_thread::FrameSender as StoreSink;
use std::collections::{BTreeSet, HashMap, HashSet, VecDeque};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, SyncSender, TrySendError};
use std::thread::JoinHandle;
use std::time::Duration;

/// The analysed group: the 1 s group of the fast lane.
pub const ANALYSED_GROUP: GroupId = GroupId(1);
/// Seconds queued for the analytics thread at most.
pub const QUEUE: usize = 64;
/// How long the analytics thread waits for the registration of a new label series.
const REGISTER_TIMEOUT: Duration = Duration::from_secs(30);
/// A dropped second is logged once, then every this many.
const DROP_LOG_EVERY: u64 = 1000;
/// Frames of each slower group kept for a rebuilt mapper (LE-02), as many as the mapper keeps per slow series.
const RECENT_SLOW_FRAMES: usize = 4;

/// A frame of a slower group as the mapper takes it: its tick and its stored values with their flags.
type SlowFrame = (Timestamp, Vec<Flagged>);

/// A sample as the mapper takes it (`Mapper::map_flagged`): the series, the value as stored (none for an IMPLAUSIBLE
/// sample) and the sample's flags, from which Explain names a source that gave no usable value (item 116).
pub(crate) type Flagged = (SeriesId, Option<f64>, SampleFlags);

/// What [`prepare`] found and registered.
pub struct Prepared {
    layout: Layout,
    /// The series the layout was built from (id and key), which a rebind extends (LE-02).
    keys: Vec<(SeriesId, SeriesKey)>,
    resolutions: HashMap<SeriesId, Resolution>,
    periods: HashMap<GroupId, i64>,
    facts: MachineFacts,
    label_ids: HashMap<SeriesKey, SeriesId>,
    /// The PresentMon capture the sink names targets for (M8).
    frame_timing: Option<Arc<FrameTiming>>,
    /// Where the foreground image comes from (the agent hub, M8.11).
    foreground: Option<ForegroundSource>,
    /// The classifier's configuration, and how a reload changes it (M8.15).
    config: ConfigTap,
    /// The online classifier's counters, shared with the host's status line (SG4-F07).
    counters: Arc<Counters>,
    /// Whether the sink names frame targets (`[vendors] presentmon`, applied on reload, SG4-F13).
    frames_on: Arc<AtomicBool>,
    /// The live load the relabel pauses on (RELABEL): the analytics thread notes every label.
    live: Option<Arc<crate::relabel_worker::LiveLoad>>,
    /// Told each session and each episode the analytics thread stored ([`Prepared::set_ended_listener`]).
    ended: Option<EndedListener>,
}

/// Hears that a session or an episode ended and was handed to the store, with what ended ("session ended",
/// "episode ended"). Item 254: the stored telemetry the Advice reads changed. Called on the analytics thread: it
/// must not block.
pub type EndedListener = Arc<dyn Fn(&'static str) + Send + Sync>;

/// The classifier's configuration from the `[analytics]` section of `config.toml` (M8.15): the image names
/// mapped to a workload, and those mapped to `never`.
pub fn classifier_config(settings: &AnalyticsSettings) -> ClassifierConfig {
    let mut cfg = ClassifierConfig::default();
    for (name, w) in &settings.apps {
        let workload = match w {
            AppWorkload::Game => Workload::Game,
            AppWorkload::Vr => Workload::Vr,
            AppWorkload::Build => Workload::Build,
            AppWorkload::Ai => Workload::Ai,
            AppWorkload::Media => Workload::Media,
            AppWorkload::Vm => Workload::Vm,
            AppWorkload::Other => Workload::Other,
            AppWorkload::Render => Workload::Render,
            AppWorkload::Never => {
                cfg.never.push(name.clone());
                continue;
            }
        };
        cfg.app_map.push((name.clone(), workload));
    }
    cfg
}

/// The classifier's configuration, shared by the host (which sets it on a reload) and the sink (which applies a
/// new one from its next second and forwards it to the analytics thread, in order with the seconds).
#[derive(Clone, Default)]
pub struct ConfigTap {
    current: Arc<std::sync::Mutex<ClassifierConfig>>,
    version: Arc<AtomicU64>,
}

impl ConfigTap {
    pub fn new(cfg: ClassifierConfig) -> ConfigTap {
        ConfigTap {
            current: Arc::new(std::sync::Mutex::new(cfg)),
            version: Arc::new(AtomicU64::new(0)),
        }
    }

    /// A new configuration (a reload).
    pub fn set(&self, cfg: ClassifierConfig) {
        if let Ok(mut current) = self.current.lock() {
            *current = cfg;
            self.version.fetch_add(1, Ordering::Release);
        }
    }

    /// The configuration, with its version.
    pub fn get(&self) -> (u64, ClassifierConfig) {
        let version = self.version.load(Ordering::Acquire);
        let cfg = self.current.lock().map(|c| c.clone()).unwrap_or_default();
        (version, cfg)
    }

    fn version(&self) -> u64 {
        self.version.load(Ordering::Acquire)
    }
}

/// The active session agent's foreground report (M4a, M8.18), read once a second.
pub type ForegroundSource =
    Arc<dyn Fn() -> Option<crate::agent_hub::ForegroundReport> + Send + Sync>;

impl Prepared {
    /// Builds the binding from the registered series (id and description) and the group periods.
    pub fn new(
        series: impl IntoIterator<Item = (SeriesId, SeriesDesc)>,
        periods: HashMap<GroupId, i64>,
        facts: MachineFacts,
    ) -> Prepared {
        let series: Vec<(SeriesId, SeriesDesc)> = series.into_iter().collect();
        let layout = Layout::new(series.iter().map(|(id, d)| (*id, &d.key)));
        let resolutions = series.iter().map(|(id, d)| (*id, d.resolution)).collect();
        Prepared {
            layout,
            keys: series.iter().map(|(id, d)| (*id, d.key.clone())).collect(),
            resolutions,
            periods,
            facts,
            label_ids: HashMap::new(),
            frame_timing: None,
            foreground: None,
            config: ConfigTap::default(),
            counters: Arc::new(Counters::default()),
            frames_on: Arc::new(AtomicBool::new(true)),
            live: None,
            ended: None,
        }
    }

    /// The listener told each session and each episode the analytics thread stored (item 254: the Advice worker
    /// marks its result out of date).
    pub fn set_ended_listener(&mut self, ended: EndedListener) {
        self.ended = Some(ended);
    }

    /// The live load the analytics thread notes every label in, for the relabel's pause (RELABEL).
    pub fn set_live_load(&mut self, live: Arc<crate::relabel_worker::LiveLoad>) {
        self.live = Some(live);
    }

    /// The switch of frame-target naming: the host sets it from `[vendors] presentmon` at start and on every
    /// reload (SG4-F13); off, the sink names no target and the capture stops from the next second.
    pub fn frame_timing_switch(&self) -> Arc<AtomicBool> {
        Arc::clone(&self.frames_on)
    }

    /// The counters the online classifier will update (the host reads its refusals for the status line).
    pub fn counters(&self) -> Arc<Counters> {
        Arc::clone(&self.counters)
    }

    /// The classifier's configuration (`[analytics]` of `config.toml`), and the tap a reload sets it through.
    pub fn set_classifier_config(&mut self, cfg: ClassifierConfig) -> ConfigTap {
        self.config = ConfigTap::new(cfg);
        self.config.clone()
    }

    /// The PresentMon capture whose target the sink sets from the classifier's rule (M8).
    pub fn set_frame_timing(&mut self, timing: Arc<FrameTiming>) {
        self.frame_timing = Some(timing);
    }

    /// The source of the foreground image name (M8.11, M8.14); without one, no second has a foreground.
    pub fn set_foreground(&mut self, foreground: ForegroundSource) {
        self.foreground = Some(foreground);
    }

    /// The label series of the resources of this binding.
    pub fn label_series(&self) -> Vec<SeriesDesc> {
        let inv = self.layout.inventory(&self.facts);
        record::series(&record::bind(&self.layout, &inv))
    }

    /// Records the store id of a label series.
    pub fn set_label_id(&mut self, key: SeriesKey, id: SeriesId) {
        self.label_ids.insert(key, id);
    }
}

/// Binds the registered series, reads the last stored machine facts and registers the label group and series
/// with the writer.
pub fn prepare(
    writer: &mut Writer,
    registration: &Registration,
    now: Timestamp,
) -> Result<Prepared, String> {
    let mut series = Vec::new();
    for p in registration.providers().iter().filter(|p| p.schedulable()) {
        for (id, desc) in p.series.iter().zip(&p.descs) {
            if let Some(id) = id {
                series.push((*id, desc.clone()));
            }
        }
    }
    let periods = registration
        .groups()
        .iter()
        .map(|g| (g.id, g.period_us))
        .collect();
    prepare_series(writer, series, periods, now)
}

/// [`prepare`] from the registered series (id and description) and the group periods.
pub fn prepare_series(
    writer: &mut Writer,
    series: Vec<(SeriesId, SeriesDesc)>,
    periods: HashMap<GroupId, i64>,
    now: Timestamp,
) -> Result<Prepared, String> {
    let facts = perfy_store::inventory::latest(writer.connection())
        .map_err(|e| format!("inventory: {e}"))?
        .map(|s| MachineFacts::from_items(s.items()))
        .unwrap_or_default();
    let mut prepared = Prepared::new(series, periods, facts);
    writer
        .register_group(LABEL_GROUP.id, LABEL_GROUP.name, LABEL_GROUP.period_us)
        .map_err(|e| format!("label group: {e}"))?;
    for desc in prepared.label_series() {
        let id = writer
            .register_series(&desc, LABEL_GROUP.id, now)
            .map_err(|e| format!("label series: {e}"))?;
        prepared.set_label_id(desc.key, id);
    }
    Ok(prepared)
}

/// Counters of the online classifier.
#[derive(Debug, Default)]
pub struct Counters {
    /// Seconds queued for the analytics thread.
    pub queued: AtomicU64,
    /// Seconds dropped because the queue was full.
    pub dropped: AtomicU64,
    /// Label frames sent to the writer thread.
    pub written: AtomicU64,
    /// Of them, the frames of seconds without a label (LV-03: the idle gate could not judge them), which carry no
    /// sample (LV-SR-07: a lasting unjudged condition shows in the stop line, not only as Timeline gaps).
    pub unlabelled: AtomicU64,
    /// Label frames or registrations the writer thread refused.
    pub errors: AtomicU64,
    /// Foreground reports refused (M8.18, M8.19): the row of the reported (PID, CreateTime) has another image
    /// name, is of another session than the agent's or of session 0, or is a system process of the session.
    pub foreground_refused: AtomicU64,
    /// Frame targets withheld because their row is outside the agent's session (M8.19; with the foreground
    /// check in place this stays 0). Logged the first time, then every [`DROP_LOG_EVERY`]th (SG4-F07).
    pub targets_refused: AtomicU64,
    /// Rebinds of the layout to series registered after the start (LE-02).
    pub rebinds: AtomicU64,
}

impl Counters {
    /// The refusal counters, for the host's status line and the stop line (SG4-F07); empty when both are 0.
    pub fn refusals(&self) -> Option<String> {
        let fg = self.foreground_refused.load(Ordering::Relaxed);
        let targets = self.targets_refused.load(Ordering::Relaxed);
        (fg > 0 || targets > 0)
            .then(|| format!("refused: {fg} foreground report(s), {targets} frame target(s)"))
    }
}

enum Msg {
    Second(Box<SecondInput>),
    Facts(Timestamp, MachineFacts),
    Config(Box<ClassifierConfig>),
    /// The layout extended by series registered after the start (LE-02), sent before the first second mapped
    /// with it.
    Layout(Box<Layout>),
    /// The input ends with the second at this tick ([`EndTap`], item 332).
    EndAfter(Timestamp),
    /// Recording is held (#88, item 544): wakes the analytics thread, which labels the seconds waiting for their
    /// look-ahead once it has taken the last second queued before the hold ([`Online::flush_labels`], [`FlushSlot`]).
    FlushLabels,
    Stop,
    /// The fault battery: the worker panics while handling it.
    #[cfg(test)]
    Panic,
    /// Tests: the collector crashes and starts again (item 626): the worker drops its engine, its open session and the
    /// labels it settled but did not write, and goes on with a new engine, writing nothing, as the process that
    /// replaces a crashed one does.
    #[cfg(test)]
    Crash,
    /// The fault battery: the worker takes the second, then panics before it writes what it settled.
    #[cfg(test)]
    PanicAfterPush(Box<SecondInput>),
    /// Tests: the worker says it has taken this message, then waits until `until` is answered or dropped, so that
    /// the test fills its queue.
    #[cfg(test)]
    Wait {
        taken: SyncSender<()>,
        until: Receiver<()>,
    },
    /// Tests: a message that does nothing (fills the queue).
    #[cfg(test)]
    Nothing,
}

/// The tick of the last second queued for the analytics thread before a hold of recording (item 544), shared by the
/// sink side and the thread: once the thread has taken that second, it labels the seconds waiting for their
/// look-ahead ([`Worker::flush_due`]). It is set before the wake-up message is queued, so that a live hold whose
/// queue is full (the message refused) still has those labels written once the thread has caught up, while
/// recording is held, instead of after the release. [`NO_FLUSH`] when none waits; a later hold replaces an earlier
/// one not reached yet (the seconds after the release settle the earlier one's labels).
type FlushSlot = AtomicI64;
/// [`FlushSlot`]: no flush waits.
const NO_FLUSH: i64 = i64::MIN;

/// Hands inventory snapshots to the analytics thread (from the inventory thread).
#[derive(Clone)]
pub struct FactsTap(SyncSender<Msg>);

impl FactsTap {
    pub fn send(&self, snapshot: &Snapshot) {
        let _ = self.0.send(Msg::Facts(
            snapshot.taken_at,
            MachineFacts::from_items(snapshot.items()),
        ));
    }
}

/// Tells the analytics thread, from the host, which second ends its input (item 332): a replay host that serves its
/// pipe after the trace is played gets no later second, and without it the trace's last seconds would wait for
/// their look-ahead, and its open episodes and session for an end, until the host stops. The host names the end
/// once ([`EndTap::name`]) and hands it over at every turn of its loop ([`EndTap::poll`]) until the thread's queue
/// takes it, so that the host never waits for the thread.
pub struct EndTap {
    tx: SyncSender<Msg>,
    /// The second named, until the analytics thread's queue takes it.
    named: Option<Timestamp>,
}

impl EndTap {
    /// The input ends with the second at `last`. Once the analytics thread has taken that second (at once when it
    /// has), it ends its input as at a stop: the seconds waiting for their look-ahead are labelled with the samples
    /// that exist, the open episodes and the open session end, and the classifier starts again (as after a gap);
    /// then the writer commits what it holds, so that the store has these records while the host serves its pipe.
    /// The thread runs on; a second that never reaches it leaves the end to the stop.
    pub fn name(&mut self, last: Timestamp) {
        self.named = Some(last);
    }

    /// Hands the named end to the analytics thread's queue without waiting for room: a full queue keeps it for the
    /// next call, and a thread that has ended takes it as done. Returns whether a named end still waits.
    pub fn poll(&mut self) -> bool {
        if let Some(last) = self.named
            && !matches!(
                self.tx.try_send(Msg::EndAfter(last)),
                Err(TrySendError::Full(_))
            )
        {
            self.named = None;
        }
        self.named.is_some()
    }
}

/// The sink side of the online classifier (supervisor thread).
pub struct Online {
    mapper: Mapper,
    resolutions: HashMap<SeriesId, Resolution>,
    periods: HashMap<GroupId, i64>,
    /// The idle gate's inventory (the gate reads no fact that changes its verdict, so the start facts do).
    gate_inventory: Inventory,
    /// The start facts, for the idle gate's inventory of a rebound layout.
    gate_facts: MachineFacts,
    /// Every series known by id: those of the start and those registered later ([`Online::register`]).
    keys: HashMap<SeriesId, SeriesKey>,
    /// A series was registered since the last binding: the next frame of the analysed group binds it.
    unbound: bool,
    /// The series registered after the start ([`Online::register`]): the only ones a binding names as held out.
    late: HashSet<SeriesId>,
    /// Entities whose series are left out of the binding (they would move an instance index), logged once each.
    held_out: BTreeSet<EntityKey>,
    /// The last [`RECENT_SLOW_FRAMES`] frames of each slower group, for a rebuilt mapper.
    recent_slow: HashMap<GroupId, VecDeque<SlowFrame>>,
    cfg: ClassifierConfig,
    /// A reloaded configuration not yet queued for the worker (its queue was full).
    pending_config: Option<Box<ClassifierConfig>>,
    section: Option<ProcessSection>,
    tx: SyncSender<Msg>,
    worker: Option<JoinHandle<()>>,
    counters: Arc<Counters>,
    log: Arc<Logger>,
    /// Wait for room in the queue instead of dropping the second (replays: deterministic, not real time).
    lossless: bool,
    /// The tick of the last second queued for the analytics thread, for a hold's flush ([`FlushSlot`]).
    last_queued: Option<Timestamp>,
    /// Shared with the analytics thread ([`FlushSlot`]).
    flush_after: Arc<FlushSlot>,
    /// The PresentMon capture and the debounce of its target (M8).
    frames: Option<(Arc<FrameTiming>, Targeting)>,
    /// Why the rule did not name the current target in the seconds since it last did (BC-295).
    misses: Misses,
    /// Whether targets are named ([`Prepared::frame_timing_switch`]).
    frames_on: Arc<AtomicBool>,
    /// The source of the foreground image name (M8.14).
    foreground: Option<ForegroundSource>,
    /// The configuration tap and the version of `cfg` (M8.15).
    config: ConfigTap,
    config_version: u64,
}

/// Why a foreground report names no row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ForegroundRefusal {
    /// No row has the reported (PID, CreateTime): a process outside the top rows, or a stale report. Not counted.
    NoRow,
    /// The row of the reported (PID, CreateTime) has another image name (case-insensitive): refused and counted.
    ImageMismatch { reported: String, actual: String },
    /// The row is of another session than the agent's (`None`: unknown), or of session 0 (services), M8.19.
    OtherSession { image: String, session: Option<u32> },
    /// The row is a system process of the session ([`SESSION_SYSTEM_IMAGES`]), M8.19.
    SessionSystemProcess { image: String },
}

/// Whether `row` may be the foreground or the frame target of an agent of `session`: a process of that session,
/// never session 0, never a system process of the session.
pub fn session_allows(row: &ProcessRow, session: u32) -> Result<(), ForegroundRefusal> {
    if session == 0 || row.session != Some(session) {
        return Err(ForegroundRefusal::OtherSession {
            image: row.image.to_string(),
            session: row.session,
        });
    }
    if SESSION_SYSTEM_IMAGES
        .iter()
        .any(|s| s.eq_ignore_ascii_case(&row.image))
    {
        return Err(ForegroundRefusal::SessionSystemProcess {
            image: row.image.to_string(),
        });
    }
    Ok(())
}

/// Whether the frame target `key` is a process of the agent's `session` in `tick` ([`session_allows`]).
pub fn target_allowed(tick: &ProcessTick, key: (u64, i64), session: u32) -> bool {
    tick.rows
        .iter()
        .find(|r| r.key() == key)
        .is_some_and(|r| session_allows(r, session).is_ok())
}

/// The row of `tick` that the agent's foreground report names: the instance with the reported PID and
/// CreateTime, whose image name must equal the reported one (case-insensitive), in the agent's own session
/// ([`session_allows`]). The idle process is never one.
pub fn check_foreground(
    tick: &ProcessTick,
    report: &crate::agent_hub::ForegroundReport,
) -> Result<(u64, i64), ForegroundRefusal> {
    let key = (u64::from(report.pid), report.create_time);
    let row = tick
        .rows
        .iter()
        .find(|r| r.pid != 0 && r.key() == key)
        .ok_or(ForegroundRefusal::NoRow)?;
    if !row.image.eq_ignore_ascii_case(&report.image) {
        return Err(ForegroundRefusal::ImageMismatch {
            reported: report.image.clone(),
            actual: row.image.to_string(),
        });
    }
    session_allows(row, report.session)?;
    Ok(row.key())
}

/// The PresentMon target the classifier's rule names for this second (analytics.md §4), as a process key; the
/// sink adds the agent's session once the key passed [`target_allowed`]. Otherwise why it names none (BC-295).
pub fn frame_target_or_why(
    input: &SecondInput,
    inv: &Inventory,
    cfg: &ClassifierConfig,
) -> Result<ProcessKey, perfy_analyze::workload::NoTarget> {
    perfy_analyze::workload::presentmon_target_or_why(input, inv, cfg)
}

/// [`frame_target_or_why`] without the reason.
#[cfg(test)]
pub fn frame_target(
    input: &SecondInput,
    inv: &Inventory,
    cfg: &ClassifierConfig,
) -> Option<ProcessKey> {
    frame_target_or_why(input, inv, cfg).ok()
}

/// Why the current frame target was not named, per second since the rule last named it (BC-295): per reason
/// (a stable key), its last text and its count of seconds. At most one entry per key, so a few entries.
#[derive(Debug, Default)]
pub struct Misses(Vec<(&'static str, String, u32)>);

impl Misses {
    /// One second missed for `key`, described by `text`.
    pub fn add(&mut self, key: &'static str, text: String) {
        match self.0.iter_mut().find(|m| m.0 == key) {
            Some(m) => {
                m.1 = text;
                m.2 = m.2.saturating_add(1);
            }
            None => self.0.push((key, text, 1)),
        }
    }

    pub fn clear(&mut self) {
        self.0.clear();
    }

    /// The reasons with their seconds, in the order they first appeared.
    pub fn summary(&self) -> String {
        if self.0.is_empty() {
            return "no reason was recorded".to_owned();
        }
        self.0
            .iter()
            .map(|(_, text, n)| format!("{text} ({n} s)"))
            .collect::<Vec<_>>()
            .join("; ")
    }
}

/// What [`extended_layout`] gives.
#[derive(Debug)]
pub struct Extension {
    /// The extended layout; `None` when it would read no series that the current one does not (or, defensively,
    /// when it would move an instance index).
    pub layout: Option<Layout>,
    /// Entities of series registered after the start that are left out: a new CPU entity, or a GPU, disk or
    /// interface that would rank before one of its kind already bound. The series of the start are never named:
    /// the start's layout chose what it reads (a second CPU package, N4-COL-06).
    pub held_out: BTreeSet<EntityKey>,
}

/// The binding of `keys` that extends `current` without moving any of its instance indexes (LE-02, BC-2681),
/// so that the analytics thread's open session and the stored episodes keep their resources. Admitted: every
/// series of an entity `current` reads, of `sys`, `mem` and chips (one instance each), and of a new GPU, disk or
/// network interface that ranks after every entity of its kind in `current` (it takes the next index; the
/// layout ranks entities in key order). Left out: the series of any other new entity, in particular a new CPU
/// entity (the topology is read at start) or a device that would rank before a bound one; only those of `late`,
/// the series registered after the start, are named in [`Extension::held_out`].
pub fn extended_layout(
    current: &Layout,
    keys: &HashMap<SeriesId, SeriesKey>,
    late: &HashSet<SeriesId>,
) -> Extension {
    let read: HashSet<&EntityKey> = keys
        .iter()
        .filter(|(id, _)| current.reads(**id))
        .map(|(_, k)| &k.entity)
        .collect();
    let after = |list: &[EntityKey], e: &EntityKey| list.last().is_none_or(|last| e > last);
    let mut held_out = BTreeSet::new();
    let mut admitted: Vec<(SeriesId, &SeriesKey)> = Vec::new();
    for (id, key) in keys {
        let e = &key.entity;
        let form = EntityForm::of(e);
        let admit = read.contains(e)
            || match form {
                Some(EntityForm::Gpu) => after(&current.gpus, e),
                Some(EntityForm::Disk) => after(&current.disks, e),
                Some(EntityForm::Net) => after(&current.nets, e),
                Some(
                    EntityForm::CpuPackage
                    | EntityForm::CpuCcd
                    | EntityForm::CpuCore
                    | EntityForm::CpuLogical,
                ) => false,
                Some(EntityForm::Sys | EntityForm::Mem | EntityForm::Chip) | None => true,
            };
        if admit {
            admitted.push((*id, key));
        } else if late.contains(id)
            && form.is_some_and(|f| READS.contains(&(key.metric.as_str(), f)))
        {
            // Only a late series the classifier would read makes the entity worth naming.
            held_out.insert(e.clone());
        }
    }
    admitted.sort_by_key(|(id, _)| *id);
    let layout = Layout::new(admitted.iter().map(|(id, k)| (*id, *k)));
    let keeps = layout.gpus.starts_with(&current.gpus)
        && layout.disks.starts_with(&current.disks)
        && layout.nets.starts_with(&current.nets)
        && layout.ccds == current.ccds
        && layout.packages == current.packages
        && layout.logical_processors() == current.logical_processors();
    let reads_more = admitted
        .iter()
        .any(|(id, _)| layout.reads(*id) && !current.reads(*id));
    Extension {
        layout: (keeps && reads_more).then_some(layout),
        held_out,
    }
}

impl Online {
    /// Starts the analytics thread; label frames go to `store`, then to `ring` (the pipe server's live ring)
    /// when there is one. With `lossless` (a replay), a full queue makes the sink wait instead of dropping the
    /// second.
    pub fn start(
        p: Prepared,
        store: StoreSink,
        ring: Option<LiveRing>,
        log: Arc<Logger>,
        lossless: bool,
    ) -> std::io::Result<Online> {
        let (config_version, cfg) = p.config.get();
        let (tx, rx) = mpsc::sync_channel(QUEUE);
        let counters = Arc::clone(&p.counters);
        let flush_after = Arc::new(FlushSlot::new(NO_FLUSH));
        let worker = Worker::new(
            &p,
            cfg.clone(),
            store,
            ring,
            Arc::clone(&counters),
            Arc::clone(&log),
            Arc::clone(&flush_after),
        );
        let thread = std::thread::Builder::new()
            .name("perfy-analytics".to_owned())
            .spawn(move || worker.run(&rx))?;
        let frames = p.frame_timing.clone().map(|t| (t, Targeting::new()));
        Ok(Online {
            frames,
            misses: Misses::default(),
            frames_on: Arc::clone(&p.frames_on),
            foreground: p.foreground.clone(),
            config: p.config.clone(),
            config_version,
            gate_inventory: p.layout.inventory(&p.facts),
            gate_facts: p.facts.clone(),
            keys: p.keys.into_iter().collect(),
            unbound: false,
            late: HashSet::new(),
            held_out: BTreeSet::new(),
            recent_slow: HashMap::new(),
            mapper: Mapper::new(p.layout),
            resolutions: p.resolutions,
            periods: p.periods,
            cfg,
            pending_config: None,
            section: None,
            tx,
            worker: Some(thread),
            counters,
            log,
            lossless,
            last_queued: None,
            flush_after,
        })
    }

    pub fn facts_tap(&self) -> FactsTap {
        FactsTap(self.tx.clone())
    }

    /// Ends the classifier's input from the host ([`EndTap`], item 332).
    pub fn end_tap(&self) -> EndTap {
        EndTap {
            tx: self.tx.clone(),
            named: None,
        }
    }

    /// A series registered after the start (LE-02): the runtime calls the sink's `register_series` for each
    /// series a provider describes after its first description (an agent's declaration, a device change). Its
    /// samples are quantized at its resolution from now on, and the next frame of the analysed group binds it
    /// when the classifier reads it. A known id changes nothing.
    pub fn register(&mut self, id: SeriesId, desc: &SeriesDesc) {
        self.resolutions.insert(id, desc.resolution);
        if let std::collections::hash_map::Entry::Vacant(v) = self.keys.entry(id) {
            v.insert(desc.key.clone());
            self.late.insert(id);
            self.unbound = true;
        }
    }

    /// Binds the series registered since the last binding ([`extended_layout`]): the analytics thread gets the
    /// new layout first (it restarts its engine with it), then the mapper is rebuilt with it and the recent
    /// frames of the slower groups. Live sampling never waits for the worker: while its queue is full the binding
    /// is tried again at the next frame, with the old layout meanwhile. Entities left out are logged once each.
    fn bind_registered(&mut self) {
        if !self.unbound {
            return;
        }
        let ext = extended_layout(self.mapper.layout(), &self.keys, &self.late);
        for e in ext.held_out {
            if self.held_out.insert(e.clone()) {
                let what = held_out_text(&e);
                self.log.warn(
                    "analytics",
                    &format!(
                        "the series of {what} registered after the start are not read by the online classifier \
                         until the service restarts: binding them would move the instance index of another \
                         device or of the processor"
                    ),
                );
            }
        }
        let Some(layout) = ext.layout else {
            self.unbound = false;
            return;
        };
        let msg = Msg::Layout(Box::new(layout.clone()));
        let sent = if self.lossless {
            self.tx
                .send(msg)
                .map_err(|e| TrySendError::Disconnected(e.0))
        } else {
            self.tx.try_send(msg)
        };
        if let Err(TrySendError::Full(_)) = sent {
            return;
        }
        self.unbound = false;
        let before = self
            .keys
            .keys()
            .filter(|id| self.mapper.layout().reads(**id))
            .count();
        let mut mapper = Mapper::new(layout);
        for (group, frames) in &self.recent_slow {
            let Some(&period) = self.periods.get(group) else {
                continue;
            };
            for (tick, samples) in frames {
                mapper.slow_flagged(*tick, period, samples);
            }
        }
        self.gate_inventory = mapper.layout().inventory(&self.gate_facts);
        let after = self
            .keys
            .keys()
            .filter(|id| mapper.layout().reads(**id))
            .count();
        self.mapper = mapper;
        let n = self.counters.rebinds.fetch_add(1, Ordering::Relaxed);
        self.log.info(
            "analytics",
            &format!(
                "the online classifier reads {} more series, registered after its start ({after} in all; binding \
                 {}); it starts again as after a gap",
                after.saturating_sub(before),
                n.saturating_add(1)
            ),
        );
    }

    /// Marks the foreground row of a process section of the analysed group, from the foreground process the
    /// agent reports now ([`check_foreground`], M8.14, M8.18). Without a foreground source (a replay, a host
    /// without agents) the section keeps the foreground it carries (a replayed trace's).
    pub fn annotate(&self, section: &mut ProcessSection) {
        if section.group != ANALYSED_GROUP {
            return;
        }
        let Some(source) = &self.foreground else {
            return;
        };
        section.data.foreground = match source() {
            None => None,
            Some(report) => match check_foreground(&section.data, &report) {
                Ok(key) => Some(key),
                Err(ForegroundRefusal::NoRow) => None,
                Err(refusal) => {
                    let n = self
                        .counters
                        .foreground_refused
                        .fetch_add(1, Ordering::Relaxed);
                    if n.is_multiple_of(DROP_LOG_EVERY) {
                        let why = match refusal {
                            ForegroundRefusal::ImageMismatch { reported, actual } => format!(
                                "it is {actual} in the process snapshot, the agent reported {reported}"
                            ),
                            ForegroundRefusal::OtherSession { image, session } => format!(
                                "{image} is in session {}, not the agent's",
                                session.map_or_else(|| "unknown".to_owned(), |s| s.to_string())
                            ),
                            ForegroundRefusal::SessionSystemProcess { image } => {
                                format!("{image} is a system process of the session")
                            }
                            ForegroundRefusal::NoRow => String::new(),
                        };
                        self.log.warn(
                            "analytics",
                            &format!(
                                "foreground report refused: PID {} from the agent of session {}: {why} ({} \
                                 refusal(s) so far)",
                                report.pid,
                                report.session,
                                n + 1
                            ),
                        );
                    }
                    None
                }
            },
        };
    }

    /// Holds the process section of the analysed group until its frame; returns the section it held before
    /// (never met its frame), which the sink forwards to the store as before (the store counts it dropped).
    pub fn hold(&mut self, section: ProcessSection) -> Option<ProcessSection> {
        self.section.replace(section)
    }

    /// The classifier's inputs from a live frame: each sample's stored value, none for an IMPLAUSIBLE one
    /// (DEC-125: the classifier never uses a reading outside its metric's physical range), with its flags (item 116:
    /// the mapper names a source whose samples carry no usable value).
    pub(crate) fn live_values(&self, frame: &GroupFrame) -> Vec<Flagged> {
        frame
            .samples
            .iter()
            .map(|(id, s)| (*id, self.stored(*id, s.usable()), s.flags))
            .collect()
    }

    /// [`Online::live_values`] of a frame of the analysed group, without the samples that have neither a value
    /// nor a flag: the seconds without a sample of a series, as the store keeps them, which the mapper reads as
    /// such (item 309, DEC-223: it holds a written-once series' last value through them; `recompute` leaves them
    /// out the same way, so the relabel gives the live labels).
    pub(crate) fn analysed_values(&self, frame: &GroupFrame) -> Vec<Flagged> {
        frame
            .samples
            .iter()
            .filter(|(_, s)| s.value.is_some() || !s.flags.is_empty())
            .map(|(id, s)| (*id, self.stored(*id, s.usable()), s.flags))
            .collect()
    }

    /// The stored value of a live sample: quantized at the series resolution.
    fn stored(&self, id: SeriesId, value: Option<f64>) -> Option<f64> {
        let v = value?;
        match self.resolutions.get(&id) {
            Some(r) => match r.quantize(v) {
                Quantized::Value(q) | Quantized::Clamped(q) => Some(r.dequantize(q)),
                Quantized::Invalid => None,
            },
            None => Some(v),
        }
    }

    /// A frame of the analysed group: maps it with its process section, sets the section's keep hint and
    /// queues the second. Returns the sections to send to the store before the frame (the held section with
    /// its keep hint, or a stale one).
    pub fn frame(&mut self, frame: &GroupFrame) -> Vec<ProcessSection> {
        if self.config.version() != self.config_version {
            let (version, cfg) = self.config.get();
            self.config_version = version;
            if cfg != self.cfg {
                self.cfg = cfg.clone();
                self.pending_config = Some(Box::new(cfg));
            }
        }
        // Once per reload, the worker must see the change even when its queue is full: a replay waits for
        // room; live sampling never blocks on the worker (a hung classifier would stop the supervisor thread,
        // AGENTS.md §15) and tries again with the next frame.
        if let Some(cfg) = self.pending_config.take() {
            if self.lossless {
                let _ = self.tx.send(Msg::Config(cfg));
            } else if let Err(TrySendError::Full(Msg::Config(cfg))) =
                self.tx.try_send(Msg::Config(cfg))
            {
                self.pending_config = Some(cfg);
            }
        }
        self.bind_registered();
        let mut out = Vec::new();
        let section = match self.section.take() {
            Some(s) if s.group == frame.group && s.tick == frame.tick => Some(s),
            Some(stale) => {
                out.push(stale);
                None
            }
            None => None,
        };
        let samples = self.analysed_values(frame);
        let mapped = self.mapper.map_flagged(frame.tick, &samples);
        let rows = section.as_ref().map(|s| stored_second(&s.data));
        let input = mapped.with(rows.as_ref());
        if let Some((timing, targeting)) = &mut self.frames
            && !self.frames_on.load(Ordering::Acquire)
        {
            // SG4-F13: `[vendors] presentmon = "off"` (at start or after a reload): no target, and a new start
            // needs its full debounce once it is on again.
            *targeting = Targeting::new();
            self.misses.clear();
            timing.set_target_because(
                None,
                "frame timing is turned off by config.toml ([vendors] presentmon = \"off\")",
            );
        } else if let Some((timing, targeting)) = &mut self.frames {
            let session = self
                .foreground
                .as_ref()
                .and_then(|f| f())
                .map(|r| r.session);
            // SG4-F02: a target whose (PID, CreateTime) left the snapshot is dropped at once, without the
            // five-second tail of the debounce: the capture's check found it gone, or this second's rows show
            // its PID with another CreateTime (a reused PID). R17-F02 (TM-81): so is a target that fails the
            // session check, also while held: the reporting agent is of another session (a user switch), or
            // the target's row is outside the agent's session. A second without an agent, or without the
            // target's row, proves nothing and keeps the tail.
            let before = targeting.current();
            let mut forgot = None;
            if let Some(current) = before {
                let key = (u64::from(current.pid), current.create_time);
                let reused = section.as_ref().is_some_and(|s| {
                    s.data
                        .rows
                        .iter()
                        .any(|r| r.pid == key.0 && r.create_time != key.1)
                });
                let outside = session.is_some_and(|s| s != current.session)
                    || section.as_ref().is_some_and(|s| {
                        s.data
                            .rows
                            .iter()
                            .find(|r| r.key() == key)
                            .is_some_and(|r| session_allows(r, current.session).is_err())
                    });
                if timing.gone() == Some(current) {
                    forgot = Some(
                        "the target check found it gone (its process exited, or its PID or session changed)",
                    );
                } else if reused {
                    forgot = Some("its PID belongs to another process in this second's rows");
                } else if outside {
                    forgot = Some(
                        "the session check failed (the agent's session changed, or the process is outside it)",
                    );
                }
                if forgot.is_some() {
                    targeting.forget(current);
                }
            }
            let rule = frame_target_or_why(&input, &self.gate_inventory, &self.cfg);
            let mapped = match &rule {
                Err(no @ perfy_analyze::workload::NoTarget::Mapped { .. }) => Some(no.to_string()),
                _ => None,
            };
            let candidate = rule.ok().and_then(|k| {
                let allowed = match (&section, session) {
                    (Some(s), Some(session)) => {
                        target_allowed(&s.data, (u64::from(k.pid), k.create_time), session)
                    }
                    _ => false,
                };
                if !allowed {
                    let n = self
                        .counters
                        .targets_refused
                        .fetch_add(1, Ordering::Relaxed);
                    if n.is_multiple_of(DROP_LOG_EVERY) {
                        let row = section.as_ref().and_then(|s| {
                            s.data.rows.iter().find(|r| {
                                r.key() == (u64::from(k.pid), k.create_time)
                            })
                        });
                        let why = match (row, session) {
                            (Some(r), Some(_)) => format!(
                                "{} is in session {}",
                                r.image,
                                r.session.map_or_else(
                                    || "unknown".to_owned(),
                                    |s| s.to_string()
                                )
                            ),
                            (None, Some(_)) => "it has no row in the second".to_owned(),
                            (_, None) => "no agent reports a foreground".to_owned(),
                        };
                        self.log.warn(
                            "analytics",
                            &format!(
                                "frame target refused: PID {} for the agent of session {}: {why} ({} \
                                 refusal(s) so far)",
                                k.pid,
                                session.map_or_else(|| "none".to_owned(), |s| s.to_string()),
                                n + 1
                            ),
                        );
                    }
                    return None;
                }
                session.map(|session| Target {
                    pid: k.pid,
                    create_time: k.create_time,
                    session,
                })
            });
            // The hold (DD of 2026-10-09): a running target stays while the same process is the agent's
            // foreground and passes the session check, whatever its 3D use (a loading screen, a menu, a pause);
            // the start rule above is unchanged. It is dropped 5 s after it stops being held (the debounce's
            // tail), at once when gone, reused or outside the agent's session (above), or when the app map maps
            // it away (a reload). GAME-FOCUS (next step 29): it is also held while Perfy's own window is the
            // foreground and the target keeps presenting (the game on one screen, Perfy on another).
            let mut not_held = None;
            let held = targeting.current().filter(|c| {
                let key = ProcessKey {
                    pid: c.pid,
                    create_time: c.create_time,
                };
                let fg = input.session.foreground;
                let image = |k: ProcessKey| {
                    input
                        .processes
                        .as_deref()
                        .and_then(|ps| ps.iter().find(|p| p.key == k))
                        .map_or_else(|| "a process".to_owned(), |p| p.image.to_string())
                };
                let behind_own_window = fg.is_some_and(|k| {
                    input
                        .processes
                        .as_deref()
                        .and_then(|ps| ps.iter().find(|p| p.key == k))
                        .is_some_and(|p| perfy_analyze::workload::is_own_window(&p.image))
                }) && perfy_analyze::workload::presents(input.frames, key);
                let why = if fg != Some(key) && !behind_own_window {
                    match fg {
                        None => ("no-foreground", "no foreground process".to_owned()),
                        Some(k) => (
                            "other-foreground",
                            format!("the foreground is {} (PID {})", image(k), k.pid),
                        ),
                    }
                } else if session != Some(c.session)
                    || !section.as_ref().is_some_and(|s| {
                        target_allowed(&s.data, (u64::from(c.pid), c.create_time), c.session)
                    })
                {
                    ("withheld", "the session check withheld it".to_owned())
                } else if let Some(text) = &mapped {
                    ("mapped", text.clone())
                } else {
                    return true;
                };
                not_held = Some(why);
                false
            });
            let candidate = held.or(candidate);
            if let Some(current) = before
                && forgot.is_none()
            {
                match candidate {
                    Some(c) if c == current => self.misses.clear(),
                    Some(other) => self
                        .misses
                        .add("other", format!("the rule named PID {}", other.pid)),
                    None => {
                        if let Some((key, text)) = not_held {
                            self.misses.add(key, text);
                        }
                    }
                }
            }
            let after = targeting.observe(candidate);
            let why = match (before, forgot) {
                (Some(_), Some(forgot)) => forgot.to_owned(),
                (Some(b), None) if after != Some(b) => match after {
                    None => format!(
                        "it left the foreground for {STOP_AFTER} s: {}",
                        self.misses.summary()
                    ),
                    Some(t) => format!(
                        "the classifier rule named PID {} for {START_AFTER} s",
                        t.pid
                    ),
                },
                _ => String::new(),
            };
            if after != before {
                self.misses.clear();
            }
            timing.set_target_because(after, &why);
        }
        let activity = if is_active(&input, &self.gate_inventory, &self.cfg) {
            Activity::Active
        } else {
            Activity::Idle
        };
        // The classifier gets what the store keeps: no rows for an IDLE second off the 10 s grid, marked as thinned so
        // that the gate still judges it (`SecondInput::processes_thinned`, LV-SR-01, RND-SR-01); a replay marks the
        // same seconds from their stored IDLE label (`recompute`).
        let kept = section.is_some() && procs::keeps(activity, frame.tick);
        let input = if kept || section.is_none() {
            input
        } else {
            let mut thinned = mapped.with(None);
            thinned.processes_thinned = true;
            thinned
        };
        let msg = Msg::Second(Box::new(input));
        let sent = if self.lossless {
            self.tx
                .send(msg)
                .map_err(|e| TrySendError::Disconnected(e.0))
        } else {
            self.tx.try_send(msg)
        };
        match sent {
            Ok(()) => {
                self.counters.queued.fetch_add(1, Ordering::Relaxed);
                self.last_queued = Some(frame.tick);
            }
            Err(TrySendError::Full(_)) => {
                let n = self.counters.dropped.fetch_add(1, Ordering::Relaxed);
                if n.is_multiple_of(DROP_LOG_EVERY) {
                    self.log.warn(
                        "analytics",
                        &format!(
                            "the analytics queue is full: {} second(s) not classified so far",
                            n + 1
                        ),
                    );
                }
            }
            Err(TrySendError::Disconnected(_)) => {
                self.counters.dropped.fetch_add(1, Ordering::Relaxed);
            }
        }
        if let Some(mut s) = section {
            s.activity = activity;
            out.push(s);
        }
        out
    }

    /// A frame of another group: kept for the mapper's slow window when its period is longer than 1 s, and among
    /// the group's recent frames for a rebuilt mapper (LE-02).
    pub fn other(&mut self, frame: &GroupFrame) {
        let Some(&period) = self.periods.get(&frame.group) else {
            return;
        };
        if period <= 1_000_000 {
            return;
        }
        let samples = self.live_values(frame);
        self.mapper.slow_flagged(frame.tick, period, &samples);
        let recent = self.recent_slow.entry(frame.group).or_default();
        recent.push_back((frame.tick, samples));
        while recent.len() > RECENT_SLOW_FRAMES {
            recent.pop_front();
        }
    }

    /// Recording is held (#88, item 544): no second follows until the release, so the analytics thread labels the
    /// seconds waiting for their look-ahead (the last 2 s) once it has taken the last second queued before the hold,
    /// writes those labels and has the writer commit them; without it they would wait for the first second after the
    /// release or for the stop. The open episodes and session go on. Live sampling never waits for the worker: the
    /// tick is left in the [`FlushSlot`] first, so that a queue full at the hold (the classifier more than [`QUEUE`]
    /// seconds behind), which refuses the wake-up message, still has those labels written once the thread has
    /// caught up; a replay waits for room. With nothing queued since the start, nothing waits. A suspend does not
    /// call it: the first second after the resume settles them, and nothing reads the store during the sleep
    /// (BC-3416, checked and left).
    pub fn flush_labels(&mut self) {
        let Some(last) = self.last_queued else {
            return;
        };
        self.flush_after.store(last.micros(), Ordering::Release);
        let sent = if self.lossless {
            self.tx
                .send(Msg::FlushLabels)
                .map_err(|e| TrySendError::Disconnected(e.0))
        } else {
            self.tx.try_send(Msg::FlushLabels)
        };
        if let Err(TrySendError::Full(_)) = sent {
            self.log.info(
                "analytics",
                "the analytics queue is full at the hold of recording: the classifier writes the labels of the last \
                 seconds before the hold once it has caught up",
            );
        }
    }

    /// Stops the analytics thread after it has classified the queued seconds and sent their records; the
    /// PresentMon capture loses its target.
    pub fn stop(&mut self) {
        if let Some((timing, _)) = self.frames.take() {
            timing.set_target_because(None, "the online classifier stops");
        }
        if let Some(thread) = self.worker.take() {
            let _ = self.tx.send(Msg::Stop);
            if thread.join().is_err() {
                self.log.error("analytics", "the analytics thread panicked");
            }
            self.log.info(
                "analytics",
                &format!(
                    "stopped: {} second(s) classified, {} dropped, {} label frame(s) written ({} without a label), \
                     {} error(s); refused: {} foreground report(s), {} frame target(s)",
                    self.counters.queued.load(Ordering::Relaxed),
                    self.counters.dropped.load(Ordering::Relaxed),
                    self.counters.written.load(Ordering::Relaxed),
                    self.counters.unlabelled.load(Ordering::Relaxed),
                    self.counters.errors.load(Ordering::Relaxed),
                    self.counters.foreground_refused.load(Ordering::Relaxed),
                    self.counters.targets_refused.load(Ordering::Relaxed),
                ),
            );
        }
    }
}

impl Drop for Online {
    fn drop(&mut self) {
        self.stop();
    }
}

/// The stored form of an episode; `None` for a resource without an entity.
pub fn episode_row(e: &Episode, layout: &Layout) -> Option<EpisodeRow> {
    Some(EpisodeRow {
        resource: e.resource.kind as u8,
        entity: record::entity_of(layout, e.resource)?.as_str().to_owned(),
        start: e.start,
        end: e.end,
        sustained: e.sustained,
        tags: e.tags.bits(),
        confidence: if e.confidence.is_finite() {
            e.confidence.clamp(0.0, 1.0)
        } else {
            0.0
        },
        workload: e.workload.map(|w| w.code()),
        version: record::CLASSIFIER_VERSION,
        top: e
            .top
            .iter()
            .take(perfy_store::labels::MAX_LIST)
            .map(|s| (s.image.clone(), s.share.clamp(0.0, 1.0)))
            .collect(),
    })
}

/// The stored form of a session.
pub fn session_row(s: &Session, layout: &Layout) -> SessionRow {
    let keyed =
        |r: ResourceId| record::entity_of(layout, r).map(|e| (r.kind as u8, e.as_str().to_owned()));
    SessionRow {
        workload: s.workload.code(),
        start: s.start,
        end: s.end,
        seconds: s.seconds,
        version: record::CLASSIFIER_VERSION,
        states: s.states.iter().map(|(st, n)| (st.code(), *n)).collect(),
        limiters: s
            .limiters
            .iter()
            .filter_map(|(r, n)| keyed(*r).map(|(k, e)| (k, e, *n)))
            .take(perfy_store::labels::MAX_LIST)
            .collect(),
        peaks: s
            .peaks
            .iter()
            .filter_map(|(r, p)| keyed(*r).map(|(k, e)| (k, e, p.clamp(0.0, 1.0))))
            .take(perfy_store::labels::MAX_LIST)
            .collect(),
        means: s
            .means
            .iter()
            .filter_map(|(r, m, n)| keyed(*r).map(|(k, e)| (k, e, m.clamp(0.0, 1.0), *n)))
            .take(perfy_store::labels::MAX_LIST)
            .collect(),
        top: s.top.clone(),
        fps_p50: s.fps_p50,
        fps_p1: s.fps_p1,
        // GAME-TARGET (274): an image name only, made display-safe and bounded (MAX_NAME is within the store's
        // MAX_TEXT), so the row stays valid whatever the process list held.
        game: s
            .game
            .as_deref()
            .map(|g| perfy_model::sanitize::text(g, perfy_model::sanitize::MAX_NAME))
            .filter(|g| !g.is_empty()),
        // D-15: the frame rate of the GAME session's CAPPED seconds.
        fps_capped: s.fps_capped.map(|c| perfy_store::labels::CappedFps {
            seconds: c.seconds,
            p50: c.p50,
        }),
    }
}

/// The analytics thread: the label engine, record encoding, label frames, episodes and sessions.
struct Worker {
    engine: LabelEngine,
    sessions: SessionTracker,
    label_ids: HashMap<SeriesKey, SeriesId>,
    store: StoreSink,
    /// The pipe server's live ring: each label frame stored is pushed after it (BC-310).
    ring: Option<LiveRing>,
    counters: Arc<Counters>,
    log: Arc<Logger>,
    /// Where each label is noted for the relabel's pause (RELABEL).
    live: Option<Arc<crate::relabel_worker::LiveLoad>>,
    /// The facts in force and the snapshots not applied yet, by the engine's rule (a snapshot applies from the
    /// first second after it was taken), so that an engine restarted with a new layout (LE-02) has the same.
    facts: MachineFacts,
    pending_facts: VecDeque<(Timestamp, MachineFacts)>,
    /// Told each session and each episode handed to the store (item 254).
    ended: Option<EndedListener>,
    /// The seconds the engine settled in the current message (322: a label is settled 2 s after its second),
    /// reused from one second to the next.
    settled: Vec<Settled>,
    /// The tick of the latest second taken (item 332).
    last_second: Option<Timestamp>,
    /// The second that ends the input, as the host told it ([`EndTap`]), until the input has ended there.
    end_after: Option<Timestamp>,
    /// The last second queued before a hold of recording ([`FlushSlot`]).
    flush_after: Arc<FlushSlot>,
}

/// Snapshots kept for an engine restart, at most (they wait for the next second; a few in practice).
const PENDING_FACTS_MAX: usize = 16;

impl Worker {
    fn new(
        p: &Prepared,
        cfg: ClassifierConfig,
        store: StoreSink,
        ring: Option<LiveRing>,
        counters: Arc<Counters>,
        log: Arc<Logger>,
        flush_after: Arc<FlushSlot>,
    ) -> Worker {
        Worker {
            engine: LabelEngine::new(p.layout.clone(), p.facts.clone(), cfg),
            sessions: SessionTracker::new(),
            label_ids: p.label_ids.clone(),
            store,
            ring,
            counters,
            log,
            live: p.live.clone(),
            facts: p.facts.clone(),
            pending_facts: VecDeque::new(),
            ended: p.ended.clone(),
            settled: Vec::with_capacity(perfy_analyze::pipeline::LOOKAHEAD.saturating_add(1)),
            last_second: None,
            end_after: None,
            flush_after,
        }
    }

    /// Tells the listener that a session or an episode was handed to the store. A listener that panics is
    /// contained by the caller's `catch_unwind` ([`Worker::run`]), as the rest of a second is.
    fn note_ended(&self, what: &'static str) {
        if let Some(ended) = &self.ended {
            ended(what);
        }
    }

    /// An inventory snapshot's facts for the engine, kept until they apply.
    fn snapshot(&mut self, at: Timestamp, facts: MachineFacts) {
        if self.pending_facts.len() >= PENDING_FACTS_MAX
            && let Some((_, oldest)) = self.pending_facts.pop_front()
        {
            self.facts = oldest;
        }
        self.pending_facts.push_back((at, facts.clone()));
        self.engine.snapshot(at, facts);
    }

    /// The snapshots that apply at `t` (strictly after they were taken, as in the engine) are in force.
    fn facts_at(&mut self, t: Timestamp) {
        while self.pending_facts.front().is_some_and(|(at, _)| t > *at) {
            if let Some((_, facts)) = self.pending_facts.pop_front() {
                self.facts = facts;
            }
        }
    }

    /// A layout extended by series registered after the start (LE-02): the engine starts again with it, with the
    /// facts in force and the pending snapshots, as after a change of facts (its state is lost, as in a gap);
    /// the old engine's open episodes end here with their resources of the old layout. The open session goes on:
    /// the new layout keeps every instance index ([`extended_layout`]).
    fn rebind(&mut self, layout: Layout) {
        // The old engine's waiting seconds settle and are written with its binding before it is replaced.
        let episodes = self.engine.finish(&mut self.settled);
        let mut settled = std::mem::take(&mut self.settled);
        self.emit(&mut settled);
        let mut engine = LabelEngine::new(layout, self.facts.clone(), self.engine.config().clone());
        for (at, facts) in &self.pending_facts {
            engine.snapshot(*at, facts.clone());
        }
        let old = std::mem::replace(&mut self.engine, engine);
        let old_layout = old.layout().clone();
        for e in episodes {
            self.send_episode(&e, &old_layout);
        }
    }

    /// Handles the messages until `Stop`. A panic while handling one (a classifier bug on unexpected input) is
    /// counted as an error and logged, and the next message is handled (AGENTS.md §15): the classifier keeps
    /// labelling the following seconds.
    fn run(mut self, rx: &Receiver<Msg>) {
        let mut panics = 0u64;
        while let Ok(msg) = rx.recv() {
            if matches!(msg, Msg::Stop) {
                break;
            }
            let handled = catch_unwind(AssertUnwindSafe(|| match msg {
                Msg::Second(input) => {
                    self.facts_at(input.t);
                    self.second(*input);
                }
                Msg::Facts(at, facts) => self.snapshot(at, facts),
                Msg::Config(cfg) => {
                    self.engine.set_config(*cfg, &mut self.settled);
                    let mut settled = std::mem::take(&mut self.settled);
                    self.emit(&mut settled);
                }
                Msg::Layout(layout) => self.rebind(*layout),
                Msg::EndAfter(last) => self.end_after = Some(last),
                // A wake-up: the flush itself follows the message (`Worker::flush_due`).
                Msg::FlushLabels => {}
                Msg::Stop => {}
                #[cfg(test)]
                Msg::Panic => std::panic::panic_any("injected fault: analytics"),
                #[cfg(test)]
                Msg::Crash => self.crash(),
                #[cfg(test)]
                Msg::PanicAfterPush(input) => {
                    self.push_second(*input);
                    std::panic::panic_any("injected fault: analytics after a push");
                }
                #[cfg(test)]
                Msg::Wait { taken, until } => {
                    let _ = taken.send(());
                    let _ = until.recv();
                }
                #[cfg(test)]
                Msg::Nothing => {}
            }));
            if let Err(payload) = handled {
                self.panicked("a second", &*payload, &mut panics);
                // The classifier's state may hold half a second: its waiting seconds settle with the samples
                // that exist and it starts again, as after a gap (322, BC-3029).
                let restarted = catch_unwind(AssertUnwindSafe(|| self.restart()));
                if let Err(payload) = restarted {
                    self.panicked("a restart", &*payload, &mut panics);
                }
            }
            // Item 544: once the last second queued before a hold of recording is taken, its waiting labels are
            // written and committed, before any later message (the seconds after the release).
            if self.flush_due() {
                let flushed = catch_unwind(AssertUnwindSafe(|| self.flush_labels()));
                if let Err(payload) = flushed {
                    self.panicked("the labels of a hold", &*payload, &mut panics);
                    let restarted = catch_unwind(AssertUnwindSafe(|| self.restart()));
                    if let Err(payload) = restarted {
                        self.panicked("a restart", &*payload, &mut panics);
                    }
                }
                self.commit_end();
            }
            // Item 332: once the second the host named as the last one is taken (also by a call that panicked),
            // the input ends there, before any later message, and the writer commits what the end wrote.
            if self.end_due() {
                let ended = catch_unwind(AssertUnwindSafe(|| self.end_input()));
                if let Err(payload) = ended {
                    self.panicked("the end of the input", &*payload, &mut panics);
                }
                self.commit_end();
            }
            self.note_open();
        }
        // The collector stops: the end of the input.
        let finished = catch_unwind(AssertUnwindSafe(|| self.end_input()));
        if let Err(payload) = finished {
            self.panicked("the stop", &*payload, &mut panics);
        }
        self.note_open();
    }

    /// Notes the rows the engine and the session tracker hold open for the relabel (item 626's second review,
    /// BC-3850; [`crate::relabel_worker::LiveLoad::note_open`]): after a message is handled, so after every row it
    /// ended was handed to the writer's queue (`send_episode`, `send_session`). Every open episode start is given, so
    /// that the floor applies before the earliest is taken ([`crate::relabel_worker::LiveLoad::note_open_starts`]).
    fn note_open(&self) {
        if let Some(live) = &self.live {
            live.note_open_starts(self.engine.open_starts(), self.sessions.open_since());
        }
    }

    /// Whether the second that ends the input ([`EndTap`]) has been taken; the end is then no longer awaited.
    fn end_due(&mut self) -> bool {
        let due = self
            .end_after
            .is_some_and(|end| self.last_second.is_some_and(|last| last >= end));
        if due {
            self.end_after = None;
        }
        due
    }

    /// Whether the last second queued before a hold of recording ([`FlushSlot`]) has been taken; the flush is then
    /// no longer awaited. A later hold that replaced the tick meanwhile keeps its own.
    fn flush_due(&mut self) -> bool {
        let at = self.flush_after.load(Ordering::Acquire);
        at != NO_FLUSH
            && self.last_second.is_some_and(|last| last.micros() >= at)
            && self
                .flush_after
                .compare_exchange(at, NO_FLUSH, Ordering::AcqRel, Ordering::Acquire)
                .is_ok()
    }

    /// After the end that the host named (item 332) and after the labels of a hold (item 544): the writer commits what
    /// it holds, so that the store has the end's labels, episodes and session while the host serves its pipe (or
    /// while recording is held, when no tick follows either). The writer commits a stage row once 5 s
    /// of ticks are pending (`StagePolicy::interval_us`) and no tick follows the end of a replay, so at maximum
    /// speed, which runs no maintenance after its start (BC-2890), they would otherwise wait for the stop. Waits for
    /// room in the writer's queue, as a label frame does, not for the commit. (At the stop, the host's shutdown of
    /// the writer commits everything.)
    fn commit_end(&self) {
        // `Duration::ZERO`: the flush is queued after the end's records and its answer is not awaited; a writer that
        // has stopped also refused those records, which counted the error.
        let _ = self.store.flush(Duration::ZERO);
    }

    /// The end of the input (the collector's stop, or the last second of a replay served on, item 332): the seconds
    /// waiting for their look-ahead are labelled with the samples that exist, open episodes and the open session end
    /// here, and the engine starts again (as after a gap), so that a later end writes nothing twice.
    fn end_input(&mut self) {
        let episodes = self.engine.finish(&mut self.settled);
        let mut settled = std::mem::take(&mut self.settled);
        self.emit(&mut settled);
        if let Some(s) = self.sessions.finish() {
            self.send_session(&s);
        }
        let layout = self.engine.layout().clone();
        for e in episodes {
            self.send_episode(&e, &layout);
        }
    }

    /// A hold of recording (item 544): the seconds waiting for their look-ahead are labelled with the samples that
    /// exist and written, with the sessions and episodes those labels end; the open episodes and the open session go
    /// on (a short hold continues them, as a gap of that length does; the first second after a long one ends them).
    fn flush_labels(&mut self) {
        self.engine.flush(&mut self.settled);
        let mut settled = std::mem::take(&mut self.settled);
        self.emit(&mut settled);
    }

    /// Settles the engine's waiting seconds, writes them and ends its open episodes, and starts it again: the
    /// recovery after a panic caught while handling a message.
    fn restart(&mut self) {
        // Labels a panicked call settled but did not write are still in `self.settled`: written first.
        let episodes = self.engine.finish(&mut self.settled);
        let mut settled = std::mem::take(&mut self.settled);
        self.emit(&mut settled);
        let layout = self.engine.layout().clone();
        for e in episodes {
            self.send_episode(&e, &layout);
        }
    }

    /// Tests ([`Msg::Crash`]): a new engine with the facts in force and the pending snapshots, and a new session
    /// tracker; the waiting seconds, the open episodes and the open session are dropped unwritten.
    #[cfg(test)]
    fn crash(&mut self) {
        let mut engine = LabelEngine::new(
            self.engine.layout().clone(),
            self.facts.clone(),
            self.engine.config().clone(),
        );
        for (at, facts) in &self.pending_facts {
            engine.snapshot(*at, facts.clone());
        }
        self.engine = engine;
        self.sessions = SessionTracker::new();
        self.settled.clear();
    }

    /// Counts and logs a panic of the classifier (the first one, then every [`DROP_LOG_EVERY`]th).
    fn panicked(&self, what: &str, payload: &(dyn std::any::Any + Send), panics: &mut u64) {
        self.counters.errors.fetch_add(1, Ordering::Relaxed);
        if panics.is_multiple_of(DROP_LOG_EVERY) {
            let message = payload
                .downcast_ref::<&str>()
                .map(|s| (*s).to_owned())
                .or_else(|| payload.downcast_ref::<String>().cloned())
                .unwrap_or_else(|| "non-text panic".to_owned());
            self.log.error(
                "analytics",
                &format!(
                    "the classifier panicked on {what} ({} so far): {message}; it goes on with the next",
                    *panics + 1
                ),
            );
        }
        *panics = panics.saturating_add(1);
    }

    fn second(&mut self, input: SecondInput) {
        self.push_second(input);
        let mut settled = std::mem::take(&mut self.settled);
        self.emit(&mut settled);
    }

    /// Takes one second into the engine; the labels it settles wait in `self.settled` until they are written,
    /// so that a panic before (in a flush, then the second's arrival) leaves them to [`Worker::restart`].
    fn push_second(&mut self, input: SecondInput) {
        self.last_second = self.last_second.max(Some(input.t));
        self.engine.push(input, &mut self.settled);
    }

    /// Writes the labels the engine settled (each about 2 s after its second, 322), with the binding they were
    /// classified with, and hands on the sessions and episodes they end; `settled` is kept, empty, for the next.
    fn emit(&mut self, settled: &mut Vec<Settled>) {
        for s in settled.drain(..) {
            if let Some(live) = &self.live {
                live.note(&s.label, self.engine.labels_bound());
            }
            self.write(&s.label);
            if let Some(session) = self.sessions.observe(&s.input, &s.label) {
                self.send_session(&session);
            }
        }
        self.settled = std::mem::take(settled);
        let layout = self.engine.layout().clone();
        for e in self.engine.take_episodes() {
            self.send_episode(&e, &layout);
        }
    }

    fn send_episode(&self, e: &Episode, layout: &Layout) {
        let sent = episode_row(e, layout).map(|row| self.store.episode(row));
        if matches!(sent, Some(Ok(()))) {
            self.note_ended("episode ended");
        } else {
            self.counters.errors.fetch_add(1, Ordering::Relaxed);
        }
    }

    fn send_session(&self, s: &Session) {
        if self
            .store
            .session(session_row(s, self.engine.layout()))
            .is_err()
        {
            self.counters.errors.fetch_add(1, Ordering::Relaxed);
        } else {
            self.note_ended("session ended");
        }
    }

    /// The store id of a label series, registered on first use (a resource of a new inventory).
    fn id_of(&mut self, key: &SeriesKey) -> Option<SeriesId> {
        if let Some(id) = self.label_ids.get(key) {
            return Some(*id);
        }
        let desc = record::series(self.engine.labels_bound())
            .into_iter()
            .find(|d| &d.key == key)?;
        match self
            .store
            .register_series(&desc, LABEL_GROUP.id, REGISTER_TIMEOUT)
        {
            Ok(id) => {
                self.label_ids.insert(key.clone(), id);
                Some(id)
            }
            Err(e) => {
                self.counters.errors.fetch_add(1, Ordering::Relaxed);
                self.log
                    .warn("analytics", &format!("label series not registered: {e}"));
                None
            }
        }
    }

    fn write(&mut self, label: &TickLabel) {
        let mut samples: Vec<(SeriesId, Sample)> = Vec::new();
        for (key, value) in record::values(label, self.engine.labels_bound()) {
            if let Some(id) = self.id_of(&key) {
                samples.push((
                    id,
                    Sample {
                        value,
                        flags: SampleFlags::NONE,
                    },
                ));
            }
        }
        samples.sort_by_key(|(id, _)| *id);
        samples.dedup_by_key(|(id, _)| *id);
        let frame = GroupFrame {
            group: LABEL_GROUP.id,
            tick: label.t,
            samples,
        };
        let pushed = self.ring.as_ref().map(|_| frame.clone());
        match self.store.send(frame) {
            Ok(()) => {
                self.counters.written.fetch_add(1, Ordering::Relaxed);
                if !label.is_labelled() {
                    self.counters.unlabelled.fetch_add(1, Ordering::Relaxed);
                }
                // After the writer's queue, as the runtime's frames (the ring/store seam of ipc.md §6.3).
                if let (Some(ring), Some(frame)) = (&self.ring, pushed) {
                    ring.push(frame);
                }
            }
            Err(_) => {
                self.counters.errors.fetch_add(1, Ordering::Relaxed);
            }
        }
    }
}

/// The name of a held-out entity in the log, identifier-free: a disk by model (its key holds its serial number), a
/// GPU by vendor and device id, an interface by its kind alone (no part of its GUID, which is a stable per-machine
/// token; EXPORT-PRIVACY), another entity by its kind.
fn held_out_text(e: &EntityKey) -> String {
    match crate::timeline::entity_label(e) {
        label if label.is_empty() || e.kind() == "net" => e.kind().to_owned(),
        label => format!("{} {label}", e.kind()),
    }
}

#[cfg(test)]
#[path = "analytics_tests.rs"]
pub(crate) mod tests;

#[cfg(test)]
#[path = "analytics_hw_tests.rs"]
mod hw_tests;
