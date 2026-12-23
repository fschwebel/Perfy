//! Integration point between the console host and the collector runtime (`perfy_collect::runtime`).
//!
//! The host calls, in this order: [`providers`] (the provider list of the chosen source), [`register`]
//! (before the writer thread starts, while it still owns the `Writer`: the sample groups of the
//! `perfy_collect::groups` table and every described series), then [`start`] (lanes, watchdog and
//! assembler; frames go to the store thread) and finally `RuntimeHandle::stop`.

use crate::analytics::{ANALYSED_GROUP, Online, Prepared};
use crate::cli::Source;
use crate::ipc::ring::LiveRing;
use crate::replay::record::Recorder;
use perfy_collect::groups::GroupSpec;
use perfy_collect::inventory::{InventoryTask, InventoryTrigger};
use perfy_collect::provider::{Factory, Provider, RuntimeEvent, Unstarted};
use perfy_collect::providers::{
    battery, cpu, disk, disk_fill, disk_health, gpu, memory, net, power, power_mode, process,
    self_cost, thermal_zone,
};
use perfy_collect::register::{self, Registration, SeriesRegistrar, SinkError};
use perfy_collect::runtime::{
    self as rt, FrameSink, LifecycleRecord, RuntimeConfig, RuntimeHandle,
};
use perfy_collect::schedule::{QpcClock, SystemTicker, Ticker};
use perfy_model::frame::{GroupFrame, GroupId};
use perfy_model::identity::{SeriesDesc, SeriesId};
use perfy_model::log::{Level, Logger};
use perfy_model::process::ProcessSection;
use perfy_model::time::{Clock, Timestamp};
use perfy_store::event::Event;
use perfy_store::writer::Writer;
use perfy_store::writer_thread::FrameSender as StoreSink;
use perfy_win::devnotify::{DeviceClass, DeviceInterfaceNotification};
use perfy_win::suspend::{PowerEvent, SuspendResumeNotification};
use std::sync::Arc;
use std::time::Duration;

/// How long the suspend notification waits for the runtime's flush (Windows allows about 2 s).
const SUSPEND_ACK: Duration = Duration::from_millis(1_500);

/// The native providers, by name for the messages of providers that cannot run here.
const NATIVE: [(&str, Factory); 16] = [
    ("cpu", cpu::factory),
    ("memory", memory::factory),
    ("cpu power", power::factory),
    ("processes", process::factory),
    ("gpu", gpu::factory),
    ("gpu temperature", gpu::temperature_factory),
    ("disk", disk::factory),
    ("disk health nvme", disk_health::nvme_factory),
    ("disk health ata", disk_health::ata_factory),
    ("disk fill", disk_fill::factory),
    ("network", net::factory),
    ("wi-fi", net::wlan_factory),
    ("power mode", power_mode::factory),
    ("battery", battery::factory),
    ("thermal zones", thermal_zone::factory),
    ("self-cost", self_cost::factory),
];

/// The source name each provider of [`NATIVE`] reports, in the same order: the source of its status when its
/// factory fails (SIDE-01; `every_native_factory_reports_the_source_of_its_row` keeps the two in step).
const NATIVE_SOURCES: [&str; 16] = [
    cpu::SOURCE,
    memory::SOURCE,
    power::SOURCE,
    process::SOURCE,
    gpu::SOURCE_PDH,
    gpu::SOURCE_D3DKMT,
    disk::SOURCE,
    disk_health::NVME_SOURCE,
    disk_health::ATA_SOURCE,
    disk_fill::SOURCE,
    net::SOURCE,
    net::SOURCE_WLAN,
    power_mode::SOURCE,
    battery::SOURCE,
    thermal_zone::SOURCE,
    self_cost::SOURCE,
];

/// The native provider factories with their names (the `doctor` runs each once).
pub fn native_factories() -> &'static [(&'static str, Factory)] {
    &NATIVE
}

/// Builds the providers of `source`. A native provider that cannot run on this machine keeps a status:
/// [`from_factories`]. A replay's providers come from its trace ([`crate::replay`], opened by the host).
pub fn providers(source: &Source, skipped: &mut Vec<String>) -> Vec<Box<dyn Provider>> {
    match source {
        Source::None | Source::Replay(_) => Vec::new(),
        Source::Synthetic => vec![Box::new(crate::synthetic::Synthetic)],
        Source::Native => from_factories(
            NATIVE
                .iter()
                .zip(NATIVE_SOURCES)
                .map(|((name, factory), source)| (*name, source, *factory)),
            skipped,
        ),
    }
}

/// The providers of `factories` (name, source name, factory). A factory that fails gives its source an
/// [`Unstarted`] provider, which reports the factory's error as the source's `Unavailable` status with its reason
/// (SIDE-01: a source without a status read as "not known" in the window), and one line in `skipped`. N4-COL-04
/// (BC-405): not when a provider that started reports the same source name (the GPU and the disk counters are
/// both `pdh`): that source has its status, and the window keeps the worse one of a shared name.
pub fn from_factories<'a>(
    factories: impl IntoIterator<Item = (&'a str, &'a str, Factory)>,
    skipped: &mut Vec<String>,
) -> Vec<Box<dyn Provider>> {
    let built: Vec<_> = factories
        .into_iter()
        .map(|(name, source, factory)| (name, source, factory()))
        .collect();
    let started: std::collections::HashSet<String> = built
        .iter()
        .filter_map(|(_, _, r)| r.as_ref().ok().map(|p| p.source().to_owned()))
        .collect();
    built
        .into_iter()
        .filter_map(|(name, source, built)| match built {
            Ok(p) => Some(p),
            Err(e) => {
                skipped.push(format!("provider {name} not started: {e}"));
                (!started.contains(source))
                    .then(|| Box::new(Unstarted::new(source, &e)) as Box<dyn Provider>)
            }
        })
        .collect()
}

/// Registers groups and series with the writer before its thread starts.
struct WriterRegistrar<'a> {
    writer: &'a mut Writer,
    now: Timestamp,
}

impl SeriesRegistrar for WriterRegistrar<'_> {
    fn register_group(&mut self, group: &GroupSpec) -> Result<(), SinkError> {
        self.writer
            .register_group(group.id, group.name, group.period_us)
            .map_err(|e| SinkError(e.to_string()))
    }

    fn register_series(
        &mut self,
        desc: &SeriesDesc,
        group: GroupId,
    ) -> Result<SeriesId, SinkError> {
        self.writer
            .register_series(desc, group, self.now)
            .map_err(|e| SinkError(e.to_string()))
    }
}

/// Describes the providers and registers their groups and series.
pub fn register(
    writer: &mut Writer,
    providers: Vec<Box<dyn Provider>>,
    now: Timestamp,
) -> Result<Registration, String> {
    register::register(providers, &mut WriterRegistrar { writer, now }).map_err(|e| e.to_string())
}

/// Hands assembled frames (with their process rows and the lifecycle records) to the store thread, then
/// frames to the live ring of the pipe server when there is one
/// (after the writer's queue, so every frame older than the ring's oldest is in the writer's hands: the
/// ring/store seam of ipc.md §6.3); runtime log lines and lifecycle records go to the logger.
pub struct Sink {
    store: StoreSink,
    ring: Option<LiveRing>,
    log: Arc<Logger>,
    /// `--record <trace>`: frames and process rows are also written to a trace file.
    recorder: Option<Recorder>,
    /// The online classifier (analytics.md §8): it sets the keep hint of the 1 s group's process sections and
    /// classifies each second on its own thread.
    online: Option<Online>,
}

impl Sink {
    pub fn new(store: StoreSink, ring: Option<LiveRing>, log: Arc<Logger>) -> Sink {
        Sink {
            store,
            ring,
            log,
            recorder: None,
            online: None,
        }
    }

    /// Stops the online classifier once it has written the records of the seconds it received (before the
    /// writer thread shuts down).
    pub fn stop_online(&mut self) {
        if let Some(online) = &mut self.online {
            online.stop();
        }
    }

    /// A sink with the online classifier `online` and no ring, logger or recorder: the analytics tests' harness
    /// holds its classifier in one, so that a series registered after the start goes through
    /// [`FrameSink::register_series`] as on the service (N4-COL-03).
    #[cfg(test)]
    pub(crate) fn with_online(store: StoreSink, online: Online) -> Sink {
        Sink {
            online: Some(online),
            ..Sink::new(store, None, crate::logging::null())
        }
    }

    /// The online classifier, if any (tests).
    #[cfg(test)]
    pub(crate) fn online(&self) -> Option<&Online> {
        self.online.as_ref()
    }

    /// The online classifier, if any (tests).
    #[cfg(test)]
    pub(crate) fn online_mut(&mut self) -> Option<&mut Online> {
        self.online.as_mut()
    }

    /// Ends the recording, if any: its summary line, or an error when the file is incomplete.
    pub fn finish_recording(&mut self) -> Option<Result<String, String>> {
        let mut recorder = self.recorder.take()?;
        Some(recorder.finish(&self.log))
    }
}

/// The store event of a lifecycle record (storage.md §5: the gap labels).
pub fn lifecycle_event(record: &LifecycleRecord) -> Event {
    match *record {
        LifecycleRecord::Suspended { at } => Event::Suspend { ts: at },
        LifecycleRecord::Resumed {
            at,
            suspended_at,
            assumed,
        } => Event::Resume {
            ts: at,
            suspended_at,
            assumed,
        },
        LifecycleRecord::TimeStep { at, delta_us } => Event::TimeStep {
            ts: at,
            group: None,
            delta_us,
        },
    }
}

impl FrameSink for Sink {
    fn frame(&mut self, frame: GroupFrame) -> Result<(), SinkError> {
        if let Some(r) = &mut self.recorder {
            r.frame(&frame, &self.log);
        }
        if let Some(online) = &mut self.online {
            if frame.group == ANALYSED_GROUP {
                for section in online.frame(&frame) {
                    self.store.send_processes(section).map_err(SinkError)?;
                }
            } else {
                online.other(&frame);
            }
        }
        match &self.ring {
            None => self.store.send(frame).map_err(SinkError),
            Some(ring) => {
                self.store.send(frame.clone()).map_err(SinkError)?;
                ring.push(frame);
                Ok(())
            }
        }
    }

    /// The process rows of the next frame (sensors.md §4.2), queued just before it. The online classifier
    /// first marks the foreground row (M8.14), so the trace and the store keep it.
    fn processes(&mut self, mut section: ProcessSection) -> Result<(), SinkError> {
        if let Some(online) = &self.online {
            online.annotate(&mut section);
        }
        if let Some(r) = &mut self.recorder {
            r.processes(section.clone());
        }
        // The pipe's `Processes` request reads the latest rows (UIR-39).
        if let Some(ring) = &self.ring {
            ring.set_processes(section.clone());
        }
        match &mut self.online {
            // The online classifier holds the 1 s group's section until its frame, to set its keep hint.
            Some(online) if section.group == ANALYSED_GROUP => match online.hold(section) {
                Some(earlier) => self.store.send_processes(earlier).map_err(SinkError),
                None => Ok(()),
            },
            _ => self.store.send_processes(section).map_err(SinkError),
        }
    }

    /// Status changes, budget overruns, hangs and refused frames (the runtime rate-limits them too).
    fn log(&mut self, line: &str) {
        self.log.warn("runtime", line);
    }

    /// Before a suspend: commit what is pending within the runtime's 1.5 s acknowledgement window.
    fn flush(&mut self) -> Result<(), SinkError> {
        self.store
            .flush(SUSPEND_FLUSH_TIMEOUT)
            .map(|_| ())
            .map_err(SinkError)
    }

    /// Series described after a device or configuration change, or by an agent that declared them; the online
    /// classifier binds those it reads from its next second (LE-02).
    fn register_series(
        &mut self,
        desc: &SeriesDesc,
        group: GroupId,
    ) -> Result<SeriesId, SinkError> {
        let id = self
            .store
            .register_series(desc, group, REGISTER_TIMEOUT)
            .map_err(SinkError)?;
        if let Some(online) = &mut self.online {
            online.register(id, desc);
        }
        Ok(id)
    }

    /// A hold of recording (#88) is logged; its store event, with the caller's SID, comes from the settings
    /// ([`crate::settings_control`]). At `Held` the held frames are in the sink and no frame follows until the
    /// release, so the online classifier is asked to label the seconds waiting for their look-ahead once it has
    /// classified those before them (item 544, [`Online::flush_labels`], which never waits for it): the store has a
    /// label for every second recorded before the hold while recording is held, and the open episodes and session go
    /// on.
    fn hold(&mut self, record: &rt::HoldRecord) {
        self.log
            .log(Level::Info, "lifecycle", &format!("{record:?}"), &[]);
        if let (rt::HoldRecord::Held { .. }, Some(online)) = (record, &mut self.online) {
            online.flush_labels();
        }
    }

    /// Suspend, resume and clock-step records become store events (committed with the next stage row or
    /// flush; the runtime flushes right after a Suspend) and a log line.
    fn lifecycle(&mut self, record: &LifecycleRecord) {
        self.log
            .log(Level::Info, "lifecycle", &format!("{record:?}"), &[]);
        if let Err(e) = self.store.event(lifecycle_event(record)) {
            self.log
                .error("lifecycle", &format!("lifecycle event not stored: {e}"));
        }
    }
}

/// How long a suspend waits for the writer's commit (below the runtime's 1.5 s acknowledgement wait).
const SUSPEND_FLUSH_TIMEOUT: Duration = Duration::from_millis(1_200);
/// How long a re-describe waits for a series registration (the writer may be in its daily job).
const REGISTER_TIMEOUT: Duration = Duration::from_secs(30);

/// What a host run adds to the runtime beyond its registration, sink and logger (see [`start`]).
pub struct StartOptions {
    /// The pipe server's live ring, when the host serves a pipe.
    pub ring: Option<LiveRing>,
    /// Run the inventory thread (native sources) with this read of the machine ([`crate::layout::Layout::inventory_read`]).
    pub inventory: Option<InventoryRead>,
    /// Register this process's own suspend and resume notifications (the console host; the service gets them
    /// from the SCM).
    pub os_power: bool,
    pub timebase: Timebase,
    /// Write frames and process rows to a trace (`--record`).
    pub recorder: Option<Recorder>,
    /// Run the online classifier ([`crate::analytics::prepare`]); its thread starts first and the inventory
    /// snapshots reach it too.
    pub analytics: Option<Prepared>,
    /// The agents' registry: the inventory snapshots get the console session agent's facts
    /// ([`crate::agent_hub::merge_facts`]), and a change of those facts triggers a snapshot (at most one per
    /// 10 minutes, SG3AR-F02).
    pub agents: Option<Arc<crate::agent_hub::AgentHub>>,
    /// The last stored inventory snapshot: the agent's facts it holds are kept while the agent is absent
    /// ([`crate::agent_hub::FactsCarry`], LUI-08).
    pub inventory_seed: Option<perfy_model::inventory::Snapshot>,
    /// Sees every inventory snapshot before it is stored (ADVICE-BG: a change of facts asks for a new Advice
    /// evaluation).
    pub on_inventory: Option<InventoryListener>,
    /// Called at each resume notification of `os_power` (the console host), after the lanes were woken (item 502:
    /// the Advice worker's timed wait does not count the sleep). The service gets its resume from the SCM, and the
    /// host calls the same at its `Resume` command.
    pub on_resume: Option<ResumeListener>,
    /// Start held (#88: the settings say recording is stopped): no provider is polled before a Release.
    pub held: bool,
    /// Whether recording is stopped from Settings (#88): the inventory snapshots taken meanwhile are not stored.
    pub recording: crate::settings_control::RecordingSwitch,
}

/// The inventory read of a host (#88, S6-INFO I5): `read` (the machine's snapshot) runs only while recording is on.
/// While it is stopped nothing is read: an empty snapshot stands in, marked in `skipped` for the sink, which drops
/// it (an empty snapshot stored would read as every fact removed).
pub(crate) fn gated_read(
    recording: crate::settings_control::RecordingSwitch,
    skipped: Arc<std::sync::atomic::AtomicBool>,
    read: impl Fn(Timestamp) -> perfy_model::inventory::Snapshot,
) -> impl Fn(Timestamp) -> perfy_model::inventory::Snapshot {
    move |at| {
        let stopped = recording.stopped();
        skipped.store(stopped, std::sync::atomic::Ordering::Release);
        if stopped {
            perfy_collect::inventory::Facts::default().into_snapshot(at)
        } else {
            read(at)
        }
    }
}

/// Sees each inventory snapshot ([`StartOptions::on_inventory`]).
pub type InventoryListener = Box<dyn Fn(&perfy_model::inventory::Snapshot) + Send>;

/// Learns of each resume of the PC ([`StartOptions::on_resume`]); it runs on the power notification's thread, so it
/// returns at once (no I/O, no wait longer than a short lock).
pub type ResumeListener = Box<dyn Fn() + Send + Sync>;

/// The inventory thread's read of the machine at a time ([`perfy_collect::inventory::snapshot`] in production).
pub type InventoryRead = fn(Timestamp) -> perfy_model::inventory::Snapshot;

/// The clock and ticker of the lanes.
pub enum Timebase {
    /// The QPC clock and the system ticker, with this machine's suspend, resume and device notifications.
    Live,
    /// A replay's clock and ticker ([`crate::replay`]): no notification of this machine reaches the runtime.
    Replay {
        clock: Arc<dyn Clock>,
        ticker: Arc<dyn Ticker>,
    },
}

/// What [`start`] started.
pub struct Started {
    pub runtime: RuntimeHandle<Sink>,
    /// Requests an inventory snapshot; `None` without the inventory thread. The host requests one at its `Resume`
    /// command, the way the service learns of a resume (item 462: the service took no snapshot at a resume).
    pub inventory: Option<InventoryTrigger>,
    /// Ends the online classifier's input; `None` without the classifier. A replay host that serves its pipe after
    /// the trace is played names the trace's last second (item 332).
    pub classifier_end: Option<crate::analytics::EndTap>,
}

/// Starts the runtime with the default limits. With [`Timebase::Live`], on the QPC clock, fed with the
/// arrivals and removals of GPU, disk and network interfaces (`CM_Register_Notification`, as `DeviceChange`)
/// and, with `os_power` (the console host), the suspend and resume notifications
/// (`PowerRegisterSuspendResumeNotification`); the service receives those as SCM power events and forwards
/// them through the host's commands instead. A source that cannot be registered is reported and the host runs
/// without it. With [`Timebase::Replay`], no notification of this machine reaches the runtime. With `ring`,
/// frames also feed the pipe server's live ring. With `inventory` (native sources), the inventory thread
/// snapshots the machine at start, hourly, after a resume and after device changes, and sends the snapshots
/// to the store (sensors.md section 12): the device notifications and, with `os_power`, the resume notification
/// request a snapshot here; the host requests the one after a resume command through [`Started::inventory`].
/// The resume notification also calls `on_resume` (item 502). With `recorder`, frames and process rows are also
/// written to a trace file (`--record`). With `analytics`,
/// the online classifier runs in the sink; during a replay it never drops a second (the replay waits for it).
pub fn start(
    registration: Registration,
    sink: StoreSink,
    log: &Arc<Logger>,
    options: StartOptions,
) -> std::io::Result<Started> {
    let StartOptions {
        ring,
        inventory,
        os_power,
        timebase,
        recorder,
        analytics,
        agents,
        inventory_seed,
        on_inventory,
        on_resume,
        held,
        recording,
    } = options;
    // A replay waits for the classifier (no second dropped: replays are deterministic); live sampling never does.
    let lossless = !matches!(timebase, Timebase::Live);
    let online = analytics
        .map(|p| Online::start(p, sink.clone(), ring.clone(), Arc::clone(log), lossless))
        .transpose()?;
    let facts_tap = online.as_ref().map(Online::facts_tap);
    let classifier_end = online.as_ref().map(Online::end_tap);
    let (clock, ticker, live): (Arc<dyn Clock>, Arc<dyn Ticker>, bool) = match timebase {
        Timebase::Live => {
            let clock: Arc<dyn Clock> = Arc::new(QpcClock::new());
            let ticker = Arc::new(SystemTicker::new(Arc::clone(&clock)));
            (clock, ticker, true)
        }
        Timebase::Replay { clock, ticker } => (clock, ticker, false),
    };
    let inventory_task = if let Some(machine) = inventory {
        let store = sink.clone();
        let inventory_log = Arc::clone(log);
        let facts = agents.clone();
        let mut carry = inventory_seed
            .as_ref()
            .map(crate::agent_hub::FactsCarry::from_snapshot)
            .unwrap_or_default();
        // #88 (S6-INFO I5): nothing is read or stored while recording is stopped from Settings.
        let skipped = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let read = gated_read(recording.clone(), Arc::clone(&skipped), machine);
        let gate = recording.clone();
        match perfy_collect::inventory::spawn_with(
            Arc::clone(&clock),
            perfy_collect::inventory::PACING,
            read,
            move |snapshot| {
                if skipped.swap(false, std::sync::atomic::Ordering::AcqRel) || gate.stopped() {
                    return;
                }
                let snapshot = match &facts {
                    Some(hub) => carry.merge(snapshot, hub.facts()),
                    None => snapshot,
                };
                if let Some(tap) = &facts_tap {
                    tap.send(&snapshot);
                }
                if let Some(seen) = &on_inventory {
                    seen(&snapshot);
                }
                if let Err(e) = store.inventory(snapshot) {
                    inventory_log.warn("inventory", &format!("inventory snapshot not stored: {e}"));
                }
            },
        ) {
            Ok(task) => Some(task),
            Err(e) => {
                log.warn("inventory", &format!("inventory thread not started: {e}"));
                None
            }
        }
    } else {
        None
    };
    let trigger = inventory_task.as_ref().map(InventoryTask::trigger);
    // S6-INFO I5: a restart of recording takes an inventory snapshot at once.
    if let Some(trigger) = &trigger {
        let trigger = trigger.clone();
        recording.on_restart(Box::new(move || trigger.request()));
    }
    if let (Some(hub), Some(trigger)) = (&agents, &trigger) {
        let trigger = trigger.clone();
        hub.set_facts_listener(Box::new(move || trigger.facts_changed()));
    }
    let mut handle = rt::start_with(
        registration,
        clock,
        ticker,
        Sink {
            recorder,
            online,
            ..Sink::new(sink, ring, Arc::clone(log))
        },
        RuntimeConfig::default(),
        rt::RuntimeOptions { held },
    )?;
    if !live {
        if let Some(task) = inventory_task {
            handle.keep_alive(Box::new(task));
        }
        return Ok(Started {
            runtime: handle,
            inventory: trigger,
            classifier_end,
        });
    }
    let events = handle.events();
    let power_log = Arc::clone(log);
    let resume_snapshot = trigger.clone();
    let power = os_power.then(|| {
        SuspendResumeNotification::register(move |event| match event {
            PowerEvent::Suspend => {
                if !events.send_and_wait(RuntimeEvent::Suspend, SUSPEND_ACK) {
                    power_log.warn("lifecycle", "the suspend flush did not finish in time");
                }
            }
            PowerEvent::Resume => {
                events.send(RuntimeEvent::Resume);
                if let Some(t) = &resume_snapshot {
                    t.request();
                }
                if let Some(resumed) = &on_resume {
                    resumed();
                }
            }
        })
    });
    match power {
        None => {}
        Some(Ok(registration)) => handle.keep_alive(Box::new(registration)),
        Some(Err(e)) => log.warn(
            "lifecycle",
            &format!("suspend and resume notifications unavailable: {e}"),
        ),
    }
    let events = handle.events();
    let on_device = trigger.clone();
    let devices = DeviceInterfaceNotification::register(&DeviceClass::ALL, move |_, _| {
        events.send(RuntimeEvent::DeviceChange);
        if let Some(t) = &on_device {
            t.request();
        }
    });
    match devices {
        Ok(registration) => handle.keep_alive(Box::new(registration)),
        Err(e) => log.warn(
            "lifecycle",
            &format!("device change notifications unavailable: {e}"),
        ),
    }
    if let Some(task) = inventory_task {
        handle.keep_alive(Box::new(task));
    }
    Ok(Started {
        runtime: handle,
        inventory: trigger,
        classifier_end,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use perfy_model::frame::{Sample, SampleFlags};
    use perfy_model::identity::{EntityKey, MetricName, SeriesKey, SeriesKind, SourceName};
    use perfy_model::metrics;
    use perfy_model::process::{Activity, OtherBucket, ProcessRow, ProcessTick};
    use perfy_model::time::ManualClock;
    use perfy_model::units::{Resolution, Unit};
    use perfy_store::db::{Access, open};
    use perfy_store::writer::StagePolicy;
    use perfy_store::writer_thread::{self, ThreadConfig};
    use perfy_testkit::TestDir;

    /// 2026-10-04T12:00:00Z.
    const T0: i64 = 1_791_115_200;

    fn section(s: i64) -> ProcessSection {
        ProcessSection {
            group: GroupId(1),
            tick: Timestamp::from_secs(s),
            activity: Activity::Unknown,
            data: ProcessTick {
                rows: vec![ProcessRow {
                    pid: 1234,
                    create_time: 5,
                    parent_pid: 4,
                    image: Arc::from("cargo.exe"),
                    cpu_time: Some(10_000_000),
                    working_set: 64 << 20,
                    private_bytes: 32 << 20,
                    io_read_bytes: Some(0),
                    io_write_bytes: Some(0),
                    threads: 8,
                    max_thread_busy: Some(1.0),
                    busiest_thread_id: Some(77),
                    saturated_threads: 1,
                    gpu: None,
                    session: None,
                    in_run: false,
                    run_render: false,
                }],
                other: OtherBucket::default(),
                foreground: None,
            },
        }
    }

    /// The sink stores the process rows with their frame and the suspend and resume records as events.
    #[test]
    fn the_sink_stores_process_rows_and_lifecycle_events() {
        let dir = TestDir::new("collector-sink");
        let path = dir.join("perfy.db");
        let mut w = Writer::new(
            open(&path, Access::ReadWrite).expect("open"),
            StagePolicy::default(),
        );
        crate::analytics::tests::no_flush(&w);
        w.register_group(GroupId(1), "fast", 1_000_000)
            .expect("group");
        let desc = SeriesDesc {
            key: SeriesKey {
                metric: MetricName::new("proc.count").expect("metric"),
                entity: EntityKey::system(),
                source: SourceName::new("nt-proc").expect("source"),
            },
            unit: Unit::Count,
            kind: SeriesKind::Gauge,
            resolution: Resolution::new(1.0).expect("lsb"),
            counter_bits: None,
        };
        let id = w
            .register_series(&desc, GroupId(1), Timestamp::from_secs(T0))
            .expect("series");
        let config = ThreadConfig {
            maintenance_every: None,
            ..ThreadConfig::new(Arc::new(ManualClock::new(Timestamp::from_secs(T0))))
        };
        let store = writer_thread::spawn(w, config).expect("spawn");
        let mut sink = Sink::new(store.sender(), None, crate::logging::null());
        for s in [T0, T0 + 1] {
            sink.processes(section(s)).expect("processes");
            sink.frame(GroupFrame {
                group: GroupId(1),
                tick: Timestamp::from_secs(s),
                samples: vec![(
                    id,
                    Sample {
                        value: Some(380.0),
                        flags: SampleFlags::NONE,
                    },
                )],
            })
            .expect("frame");
        }
        let suspended = LifecycleRecord::Suspended {
            at: Timestamp::from_micros(T0 * 1_000_000 + 1_500_000),
        };
        sink.lifecycle(&suspended);
        // The flush that follows a suspend; the sink bounds it by `SUSPEND_FLUSH_TIMEOUT` (1.2 s) and this test
        // checks what is stored, not that bound, so it waits out a late real writer thread (BC-3653).
        crate::analytics::tests::flush_until_answered(
            crate::analytics::tests::FLUSH_DEADLINE,
            || sink.flush(),
        )
        .expect("flush");
        let resumed = LifecycleRecord::Resumed {
            at: Timestamp::from_secs(T0 + 600),
            suspended_at: Some(Timestamp::from_micros(T0 * 1_000_000 + 1_500_000)),
            assumed: false,
        };
        sink.lifecycle(&resumed);
        let step = LifecycleRecord::TimeStep {
            at: Timestamp::from_secs(T0 + 700),
            delta_us: 3_600_000_000,
        };
        sink.lifecycle(&step);
        drop(sink);
        store.shutdown().expect("shutdown");
        let view = perfy_store::view::StoreView::open(&path).expect("view");
        let (from, to) = (Timestamp::from_secs(T0), Timestamp::from_secs(T0 + 3600));
        assert_eq!(
            view.events(from, to).expect("events"),
            [
                lifecycle_event(&suspended),
                lifecycle_event(&resumed),
                lifecycle_event(&step)
            ]
        );
        let procs = view.read_procs(from, to).expect("procs");
        assert_eq!(procs.ticks.len(), 2);
        assert_eq!(procs.ticks[0].1.rows[0].private_bytes, 32, "MiB");
    }

    /// Provider series that still differ from their catalogue row, as (metric, source): the provider change is
    /// listed in docs/design/metrics.md §4. Remove an entry when its provider follows the catalogue.
    const PENDING: &[(&str, &str)] = &[];

    fn absent() -> Result<Box<dyn Provider>, perfy_collect::provider::ProviderError> {
        Err(perfy_collect::provider::ProviderError::Unavailable {
            reason: perfy_model::status::ReasonCode::NotPresent,
            detail: "no such device (injected)".to_owned(),
        })
    }

    fn present() -> Result<Box<dyn Provider>, perfy_collect::provider::ProviderError> {
        Ok(Box::new(crate::synthetic::Synthetic))
    }

    /// SIDE-01: a factory that fails gives its source an entry that reports the failure with its reason at every
    /// call (the window named a source without a status "not known"), and a line in `skipped`; a factory that
    /// works gives its provider.
    #[test]
    fn a_failing_factory_leaves_its_source_with_its_reason() {
        let mut skipped = Vec::new();
        let mut got = from_factories(
            [
                ("wi-fi", "wlan", absent as Factory),
                ("synthetic", "synthetic", present as Factory),
            ],
            &mut skipped,
        );
        assert_eq!(skipped.len(), 1, "{skipped:?}");
        assert!(
            skipped[0].starts_with("provider wi-fi not started:"),
            "{skipped:?}"
        );
        let sources: Vec<String> = got.iter().map(|p| p.source().to_owned()).collect();
        assert_eq!(sources, ["wlan", "synthetic"]);
        let ctx = perfy_collect::provider::TickCtx {
            tick: Timestamp::from_secs(T0),
            qpc: perfy_model::time::QpcInstant(0),
            qpc_frequency: 10_000_000,
        };
        let mut out = perfy_collect::provider::FrameWriter::new();
        let wlan = got.first_mut().expect("wlan");
        assert!(wlan.describe().is_empty());
        assert!(matches!(
            wlan.sample(&ctx, &mut out),
            Err(perfy_collect::provider::ProviderError::Unavailable {
                reason: perfy_model::status::ReasonCode::NotPresent,
                ..
            })
        ));
    }

    /// N4-COL-04 (BC-405): a factory that fails under a source name that a started provider reports (the GPU
    /// counters' `pdh` next to the disk counters') adds no entry: the started provider's status stands for the
    /// name, in either order, and the failure is still a line in `skipped`.
    #[test]
    fn a_failing_factory_under_a_started_providers_source_name_adds_no_status() {
        for order in [
            [
                ("gpu", "synthetic", absent as Factory),
                ("synthetic", "synthetic", present as Factory),
            ],
            [
                ("synthetic", "synthetic", present as Factory),
                ("gpu", "synthetic", absent as Factory),
            ],
        ] {
            let mut skipped = Vec::new();
            let got = from_factories(order, &mut skipped);
            assert_eq!(skipped.len(), 1, "{skipped:?}");
            assert_eq!(got.len(), 1, "only the started provider");
            assert!(
                !got.iter().any(|p| p.describe().is_empty()),
                "no Unstarted entry (it describes no series)"
            );
        }
    }

    /// SIDE-01: each native factory that runs here reports the source name of its row, so a failing one is
    /// reported under the name the window knows.
    #[test]
    fn os_every_native_factory_reports_the_source_of_its_row() {
        for ((name, factory), source) in NATIVE.iter().zip(NATIVE_SOURCES) {
            if let Ok(p) = factory() {
                assert_eq!(p.source(), source, "{name}");
            }
        }
    }

    /// Every series the native providers describe on this machine is in the metric catalogue with the
    /// catalogue's unit, kind, resolution, source and entity form.
    #[test]
    fn os_native_series_match_the_catalogue() {
        let mut skipped = Vec::new();
        let providers = providers(&Source::Native, &mut skipped);
        assert!(
            !providers.is_empty(),
            "no native provider runs here: {skipped:?}"
        );
        let mut errors = Vec::new();
        for p in &providers {
            for d in p.describe() {
                let key = (d.key.metric.as_str(), d.key.source.as_str());
                match (metrics::check(&d), PENDING.contains(&key)) {
                    (Ok(_), false) | (Err(_), true) => {}
                    (Err(e), false) => errors.push(e.to_string()),
                    (Ok(_), true) => errors.push(format!(
                        "{} / {}: matches the catalogue now; remove it from PENDING",
                        key.0, key.1
                    )),
                }
            }
        }
        errors.sort();
        errors.dedup();
        assert!(
            errors.is_empty(),
            "{}",
            errors.join(
                "
"
            )
        );
    }

    /// V5 breakdown: the CPU time of one `sample()` of each native provider on this machine (process cycle
    /// time around the call, over the TSC frequency calibrated against QPC), median of 5 samples taken 1 s
    /// apart after a first one. Prints a table; slow tier (about 75 s). Run it with `--cargo-profile release`
    /// for the figures of docs/dev/overhead.md.
    #[test]
    fn slow_native_providers_cpu_per_sample() {
        use perfy_win::selfproc;
        let me = selfproc::current();
        let qpc_hz = perfy_win::clock::qpc_frequency();
        let (tsc0, qpc0) = (selfproc::tsc(), perfy_win::clock::qpc_now());
        let mut rows = Vec::new();
        for (name, factory) in NATIVE {
            let Ok(mut p) = factory() else {
                rows.push((name, None));
                continue;
            };
            let mut out = perfy_collect::provider::FrameWriter::new();
            let ctx = perfy_collect::provider::TickCtx {
                tick: Timestamp::from_secs(T0),
                qpc: perfy_model::time::QpcInstant(0),
                qpc_frequency: qpc_hz,
            };
            let _ = p.sample(&ctx, &mut out);
            let mut cycles = Vec::new();
            for _ in 0..5 {
                std::thread::sleep(Duration::from_secs(1));
                out.clear();
                let c0 = selfproc::cycle_time(me).unwrap_or(0);
                let _ = p.sample(&ctx, &mut out);
                cycles.push(selfproc::cycle_time(me).unwrap_or(0).saturating_sub(c0));
            }
            cycles.sort_unstable();
            rows.push((name, cycles.get(2).copied()));
        }
        let (tsc1, qpc1) = (selfproc::tsc(), perfy_win::clock::qpc_now());
        let tsc_hz = (tsc1 - tsc0) as f64 * qpc_hz as f64 / (qpc1 - qpc0) as f64;
        let mut total = 0.0;
        for (name, c) in &rows {
            match c {
                Some(c) => {
                    let ms = *c as f64 / tsc_hz * 1e3;
                    total += ms;
                    println!("{name:<18} {ms:>8.3} ms per sample");
                }
                None => println!("{name:<18} not started"),
            }
        }
        println!("total (one sample of each) {total:.3} ms");
        assert!(rows.iter().any(|(_, c)| c.is_some()));
    }

    /// Measures the stored size of this machine's process rows: the process provider sampled at 1 Hz for
    /// `PERFY_PROC_SECONDS` seconds (default 600), written, sealed as one block; prints bytes per row and the
    /// projected MB per day at the measured rows per second. Slow tier (wall-clock seconds).
    #[test]
    fn slow_process_rows_of_this_machine_cost_bytes_per_row() {
        let seconds: i64 = std::env::var("PERFY_PROC_SECONDS")
            .ok()
            .and_then(|s| s.parse().ok())
            .unwrap_or(600);
        let Ok(mut provider) = process::ProcessProvider::new() else {
            return; // OS build not allowed: nothing to measure.
        };
        let dir = TestDir::new("collector-proc-bytes");
        let mut w = Writer::new(
            open(&dir.join("perfy.db"), Access::ReadWrite).expect("open"),
            StagePolicy::default(),
        );
        crate::analytics::tests::no_flush(&w);
        w.register_group(GroupId(1), "fast", 1_000_000)
            .expect("group");
        let descs = provider.describe();
        let ids: Vec<SeriesId> = descs
            .iter()
            .map(|d| {
                w.register_series(d, GroupId(1), Timestamp::from_secs(T0))
                    .expect("series")
            })
            .collect();
        let start = std::time::Instant::now();
        let mut out = perfy_collect::provider::FrameWriter::new();
        for i in 0..seconds {
            let due = Duration::from_secs(u64::try_from(i).unwrap_or(0));
            std::thread::sleep(due.saturating_sub(start.elapsed()));
            out.clear();
            let tick = Timestamp::from_secs(T0 + i);
            let ctx = perfy_collect::provider::TickCtx {
                tick,
                qpc: perfy_model::time::QpcInstant(0),
                qpc_frequency: 10_000_000,
            };
            if provider.sample(&ctx, &mut out).is_err() {
                continue;
            }
            let mut samples: Vec<(SeriesId, Sample)> = out
                .entries()
                .iter()
                .filter_map(|(index, value, flags)| {
                    Some((
                        *ids.get(*index)?,
                        Sample {
                            value: *value,
                            flags: *flags,
                        },
                    ))
                })
                .collect();
            samples.sort_by_key(|(id, _)| *id);
            let section = out.take_processes().map(|data| ProcessSection {
                group: GroupId(1),
                tick,
                activity: Activity::Unknown,
                data,
            });
            let frame = GroupFrame {
                group: GroupId(1),
                tick,
                samples,
            };
            w.accept_with_processes(&frame, section.as_ref())
                .expect("accept");
        }
        w.seal_due(Timestamp::from_secs(T0 + 2 * 86_400))
            .expect("seal");
        let e = perfy_store::stats::efficiency(w.connection()).expect("stats");
        let rows = e.proc_blocks.samples as f64;
        let per_row = e.bytes_per_process_row().unwrap_or(0.0);
        let per_second = rows / seconds as f64;
        println!(
            "process rows over {seconds} s: {rows} rows ({per_second:.1} per second), {} instances, {} images, \
             {} B in {} block(s): {per_row:.2} B per row, {:.2} MB per day at this rate",
            e.proc_instances,
            e.proc_images,
            e.proc_blocks.bytes,
            e.proc_blocks.rows,
            per_row * per_second * 86_400.0 / 1e6
        );
        assert!(rows > 0.0, "the provider wrote process rows");
    }

    /// S6-INFO I5 (#88): while recording is stopped the inventory reads nothing (its stand-in is marked skipped
    /// for the sink); once recording restarts it reads the machine again.
    #[test]
    fn the_inventory_reads_nothing_while_recording_is_stopped() {
        use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
        let recording = crate::settings_control::RecordingSwitch::until_known();
        let skipped = Arc::new(AtomicBool::new(false));
        let reads = Arc::new(AtomicU32::new(0));
        let counted = Arc::clone(&reads);
        let read = gated_read(recording.clone(), Arc::clone(&skipped), move |at| {
            counted.fetch_add(1, Ordering::SeqCst);
            perfy_collect::inventory::Facts::default().into_snapshot(at)
        });
        let _ = read(Timestamp::from_secs(T0));
        let stopped = (reads.load(Ordering::SeqCst), skipped.load(Ordering::SeqCst));
        recording.set_stopped(false);
        let _ = read(Timestamp::from_secs(T0 + 1));
        assert_eq!(
            (
                stopped,
                (reads.load(Ordering::SeqCst), skipped.load(Ordering::SeqCst))
            ),
            ((0, true), (1, false))
        );
    }
}
