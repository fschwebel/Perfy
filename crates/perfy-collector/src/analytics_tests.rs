//! The online classifier: frames and process sections through the sink side, records through the writer
//! thread, keep hints, the fact keys of the inventory, and the stored-form quantization.

use super::*;
use perfy_analyze::mapper::{MachineFacts, ProcSecond};
use perfy_analyze::record::StoredLabel;
use perfy_analyze::signals::{ProcessKey, ProcessSample, ThreadSample};
use perfy_analyze::synth::{self, Synth};
use perfy_collect::frametiming::supervisor::{Note, Report};
use perfy_model::inventory::Snapshot;
use perfy_model::metrics;
use perfy_model::process::{ProcessRow, ProcessTick};
use perfy_model::time::ManualClock;
use perfy_store::db::{Access, open};
use perfy_store::view::StoreView;
use perfy_store::writer::StagePolicy;
use perfy_store::writer_thread::{self, ThreadConfig, WriterHandle};
use perfy_testkit::TestDir;
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering as AtomicOrdering};

const G1: GroupId = GroupId(1);
/// 2026-10-04T00:00:00Z: whole UTC day boundaries keep the 4 h blocks simple.
pub(crate) const T0: i64 = 1_791_072_000;

/// M8: the PresentMon target is the foreground process mapped to GAME (or using the 3D engine), keyed by (PID,
/// CreateTime); without a foreground (no agent), or for a process without mapping or 3D use, there is none, also
/// under Game Mode (SG4-F04, DEC-106 D2).
#[test]
fn the_frame_target_follows_the_classifier_rule() {
    let inv = perfy_analyze::Inventory::reference_machine();
    let cfg = ClassifierConfig::default();
    let game = ProcessKey {
        pid: 4242,
        create_time: 77,
    };
    let mut input = SecondInput::empty(Timestamp::from_secs(T0));
    input.processes = Some(vec![ProcessSample {
        key: game,
        image: "game.exe".to_owned(),
        ..ProcessSample::default()
    }]);
    assert_eq!(frame_target(&input, &inv, &cfg), None, "no foreground");
    input.session.foreground = Some(game);
    assert_eq!(
        frame_target(&input, &inv, &cfg),
        None,
        "no mapping, no GPU use"
    );
    input.session.game_mode = Some(true);
    assert_eq!(frame_target(&input, &inv, &cfg), None, "Game Mode alone");
    let mapped = ClassifierConfig {
        app_map: vec![(
            "game.exe".to_owned(),
            perfy_analyze::workload::Workload::Game,
        )],
        ..ClassifierConfig::default()
    };
    assert_eq!(frame_target(&input, &inv, &mapped), Some(game));
}

/// A row of session 1 (the agent's in these tests).
fn live_row(pid: u64, create_time: i64, image: &str, cpu: i64) -> ProcessRow {
    ProcessRow {
        pid,
        create_time,
        parent_pid: 4,
        image: Arc::from(image),
        cpu_time: Some(cpu),
        working_set: 1 << 20,
        private_bytes: 1 << 20,
        io_read_bytes: None,
        io_write_bytes: None,
        threads: 1,
        max_thread_busy: None,
        busiest_thread_id: None,
        saturated_threads: 0,
        gpu: None,
        session: Some(1),
        in_run: false,
        run_render: false,
    }
}

fn row_in(session: u32, pid: u64, create_time: i64, image: &str) -> ProcessRow {
    ProcessRow {
        session: Some(session),
        ..live_row(pid, create_time, image, 1)
    }
}

/// M8.19: only a process of the agent's own session can be the foreground; a tampered agent (session 1) naming
/// a service (session 0), a process of another user's session, the session's compositor or another system
/// process of the session, with their true PID, CreateTime and image name, names nothing.
#[test]
fn a_tampered_agent_cannot_name_a_process_outside_its_session() {
    let tick = ProcessTick {
        rows: vec![
            row_in(1, 4242, 77, "game.exe"),
            row_in(0, 3100, 10, "svchost.exe"),
            row_in(0, 3200, 11, "PerfyService.exe"),
            row_in(2, 5000, 12, "game.exe"),
            row_in(1, 1400, 13, "dwm.exe"),
            row_in(1, 900, 14, "csrss.exe"),
            row_in(1, 910, 16, "winlogon.exe"),
            row_in(1, 920, 17, "fontdrvhost.exe"),
            row_in(1, 930, 18, "LogonUI.exe"),
            row_in(1, 940, 19, "consent.exe"),
            ProcessRow {
                session: None,
                ..live_row(6000, 15, "unknown.exe", 1)
            },
        ],
        ..ProcessTick::default()
    };
    assert_eq!(
        check_foreground(&tick, &report(4242, 77, "game.exe")),
        Ok((4242, 77))
    );
    for (pid, ct, image) in [
        (3100, 10, "svchost.exe"),
        (3200, 11, "PerfyService.exe"),
        (5000, 12, "game.exe"),
        (6000, 15, "unknown.exe"),
    ] {
        assert!(
            matches!(
                check_foreground(&tick, &report(pid, ct, image)),
                Err(ForegroundRefusal::OtherSession { .. })
            ),
            "{image} of PID {pid}"
        );
    }
    // SG4-F03 (DEC-106 D1): every one of the six system images of the session, whatever the case.
    let system = [
        (1400, 13, "DWM.EXE"),
        (900, 14, "csrss.exe"),
        (910, 16, "WinLogon.exe"),
        (920, 17, "fontdrvhost.exe"),
        (930, 18, "logonui.exe"),
        (940, 19, "Consent.exe"),
    ];
    assert_eq!(system.len(), SESSION_SYSTEM_IMAGES.len());
    for (pid, ct, image) in system {
        assert!(
            matches!(
                check_foreground(&tick, &report(pid, ct, image)),
                Err(ForegroundRefusal::SessionSystemProcess { .. })
            ),
            "{image}"
        );
        assert!(
            !target_allowed(&tick, (u64::from(pid), ct), 1),
            "{image} as a frame target"
        );
    }
    // An agent of session 0 (a console host's agent run as a service, or a forged identity) names nothing.
    let mut service_agent = report(3100, 10, "svchost.exe");
    service_agent.session = 0;
    assert!(check_foreground(&tick, &service_agent).is_err());
    // The frame target is checked again on its row.
    assert!(target_allowed(&tick, (4242, 77), 1));
    assert!(!target_allowed(&tick, (5000, 12), 1), "another session");
    assert!(!target_allowed(&tick, (3100, 10), 0), "session 0");
    assert!(!target_allowed(&tick, (1400, 13), 1), "the compositor");
    assert!(!target_allowed(&tick, (7777, 1), 1), "no row");
}

/// M8.19, through the sink: a tampered agent naming dwm.exe or a service is refused and counted, and the
/// second has no foreground, so no target.
#[test]
fn the_sink_refuses_a_foreground_outside_the_agents_session() {
    let mut h = Harness::new("analytics-session", true);
    let section = || ProcessSection {
        group: G1,
        tick: Timestamp::from_secs(T0),
        activity: Activity::Unknown,
        data: ProcessTick {
            rows: vec![
                row_in(1, 4242, 77, "game.exe"),
                row_in(1, 1400, 13, "dwm.exe"),
                row_in(0, 3100, 10, "svchost.exe"),
            ],
            ..ProcessTick::default()
        },
    };
    let current = Arc::new(std::sync::Mutex::new(report(1400, 13, "dwm.exe")));
    let reported = Arc::clone(&current);
    h.online().foreground = Some(Arc::new(move || reported.lock().ok().map(|r| r.clone())));
    let mut s = section();
    h.online().annotate(&mut s);
    assert_eq!(s.data.foreground, None, "dwm.exe");
    *current.lock().expect("lock") = report(3100, 10, "svchost.exe");
    let mut s = section();
    h.online().annotate(&mut s);
    assert_eq!(s.data.foreground, None, "a service");
    assert_eq!(
        h.online()
            .counters
            .foreground_refused
            .load(std::sync::atomic::Ordering::Relaxed),
        2
    );
    *current.lock().expect("lock") = report(4242, 77, "game.exe");
    let mut s = section();
    h.online().annotate(&mut s);
    assert_eq!(s.data.foreground, Some((4242, 77)));
    h.stop();
}

fn report(pid: u32, create_time: i64, image: &str) -> crate::agent_hub::ForegroundReport {
    crate::agent_hub::ForegroundReport {
        session: 1,
        pid,
        create_time,
        image: image.to_owned(),
    }
}

/// M8.18: the agent reports the foreground's PID, CreateTime and image name; the row of that instance is the
/// foreground, even when another instance of the same image uses more CPU (the ambiguity of M8.11-M8.17); the
/// image name must match (case-insensitively); a stale CreateTime or PID names nothing; the idle process never.
#[test]
fn the_agents_foreground_names_the_row_of_its_pid_and_create_time() {
    let tick = ProcessTick {
        rows: vec![
            live_row(100, 1, "explorer.exe", 2_000_000),
            live_row(4242, 77, "Game.exe", 1_000_000),
            live_row(4244, 79, "game.exe", 15_000_000),
            live_row(0, 0, "", 90_000_000),
        ],
        ..ProcessTick::default()
    };
    assert_eq!(
        check_foreground(&tick, &report(4242, 77, "GAME.EXE")),
        Ok((4242, 77)),
        "the instance reported, not the busiest of its image"
    );
    assert_eq!(
        check_foreground(&tick, &report(4242, 78, "game.exe")),
        Err(ForegroundRefusal::NoRow),
        "a reused PID"
    );
    assert_eq!(
        check_foreground(&tick, &report(0, 0, "")),
        Err(ForegroundRefusal::NoRow),
        "never the idle process"
    );
    assert_eq!(
        check_foreground(&tick, &report(100, 1, "game.exe")),
        Err(ForegroundRefusal::ImageMismatch {
            reported: "game.exe".to_owned(),
            actual: "explorer.exe".to_owned(),
        })
    );
}

/// The sink marks the foreground row of the analysed group's sections from the agent's report, before the
/// section is recorded or stored; without a source a section keeps its own (a replayed trace's).
#[test]
fn the_sink_marks_the_foreground_row_of_the_analysed_group() {
    let mut h = Harness::new("analytics-annotate", true);
    let section = |group: GroupId| ProcessSection {
        group,
        tick: Timestamp::from_secs(T0),
        activity: Activity::Unknown,
        data: ProcessTick {
            rows: vec![
                live_row(100, 1, "explorer.exe", 1),
                live_row(4242, 77, "game.exe", 9),
            ],
            foreground: Some((100, 1)),
            ..ProcessTick::default()
        },
    };
    let mut kept = section(G1);
    h.online().annotate(&mut kept);
    assert_eq!(kept.data.foreground, Some((100, 1)), "no source: unchanged");
    let current = Arc::new(std::sync::Mutex::new(Some(report(4242, 77, "GAME.exe"))));
    let reported = Arc::clone(&current);
    h.online().foreground = Some(Arc::new(move || reported.lock().ok()?.clone()));
    let mut marked = section(G1);
    h.online().annotate(&mut marked);
    assert_eq!(marked.data.foreground, Some((4242, 77)));
    let mut other_group = section(GroupId(2));
    h.online().annotate(&mut other_group);
    assert_eq!(other_group.data.foreground, Some((100, 1)), "only group 1");
    // A tampered agent names explorer's PID and CreateTime as game.exe: refused and counted.
    *current.lock().expect("lock") = Some(report(100, 1, "game.exe"));
    let mut tampered = section(G1);
    h.online().annotate(&mut tampered);
    assert_eq!(tampered.data.foreground, None);
    assert_eq!(
        h.online()
            .counters
            .foreground_refused
            .load(std::sync::atomic::Ordering::Relaxed),
        1
    );
    *current.lock().expect("lock") = None;
    let mut none = section(G1);
    h.online().annotate(&mut none);
    assert_eq!(
        none.data.foreground, None,
        "the agent reports no foreground"
    );
    h.stop();
}

/// One second of a scenario: `fg` is the foreground, `procs` the processes with their dGPU use (3D, Video
/// Codec), the adapter's own engine use, the CPU busy fraction, and PresentMon frames of the foreground when the
/// capture runs.
fn scenario_second(
    t: i64,
    procs: &[(u32, &str, f64, f64, f64)],
    fg: u32,
    busy: f64,
    adapter: (f64, f64),
    frames: bool,
) -> SecondInput {
    let mut i = SecondInput::empty(Timestamp::from_secs(T0 + t));
    i.cpu.busy = Some(busy);
    i.cpu.busy_core = Some(busy);
    i.cpu.unparked = Some(32);
    i.cpu.parked_max_busy = Some(0.0);
    i.cpu.ready_threads = Some(0.0);
    i.mem.available = Some(0.5);
    i.mem.commit = Some(0.5);
    i.mem.commit_bytes = Some(50 << 30);
    i.mem.commit_limit_bytes = Some(100 << 30);
    i.mem.pages_input_per_s = Some(0.0);
    i.gpus = vec![perfy_analyze::signals::GpuSignals {
        adapter: 0,
        util_3d: Some(adapter.0),
        util_compute: Some(0.0),
        util_copy: Some(0.0),
        util_video_codec: Some(adapter.1),
        util_other: Some(0.0),
        ..perfy_analyze::signals::GpuSignals::default()
    }];
    let list: Vec<ProcessSample> = procs
        .iter()
        .map(|&(pid, image, cpu, util_3d, util_video_codec)| {
            let mut p = process(pid, image, cpu, None);
            p.gpu = vec![perfy_analyze::signals::ProcessGpu {
                adapter: 0,
                util_3d,
                util_video_codec,
                ..perfy_analyze::signals::ProcessGpu::default()
            }];
            p
        })
        .collect();
    let key = list.iter().find(|p| p.key.pid == fg).map(|p| p.key);
    i.session.foreground = key;
    if frames && let Some(key) = key {
        i.frames = Some(perfy_analyze::signals::FrameSignals {
            process: key,
            fps: Some(60.0),
            frame_ms: Some(16.7),
            frame_p99_ms: Some(18.0),
            cpu_busy_ms: Some(6.0),
            gpu_busy_ms: Some(10.0),
            cpu_wait_ms: Some(0.5),
            sync_interval: Some(0),
            present_mode: None,
            dropped: None,
        });
    }
    i.processes = Some(list);
    i
}

/// M8.14 (DEC-104 B): without any user configuration, the stored per-process 3D use and foreground name the
/// PresentMon target for a game-like foreground process, and for nothing else: not a browser playing a video, a
/// compiler run from a terminal or a desktop app with a little GPU use. Once frames arrive, the game's seconds
/// become GAME after 10 s of presents (analytics.md §4 fallback); the others get their own workload.
#[test]
fn only_a_3d_foreground_names_the_target_without_configuration() {
    let inv = perfy_analyze::Inventory::reference_machine();
    let cfg = ClassifierConfig::default();
    type Proc<'a> = (u32, &'a str, f64, f64, f64);
    let desktop: [Proc; 2] = [
        (100, "explorer.exe", 0.05, 0.0, 0.0),
        (110, "dwm.exe", 0.05, 0.06, 0.0),
    ];
    // (name, processes, foreground, CPU busy, adapter (3D, codec), frames from second 3, expected workload)
    let game: Vec<Proc> = [(4242, "Game.exe", 1.2, 0.62, 0.0)]
        .into_iter()
        .chain(desktop)
        .collect();
    let video: Vec<Proc> = [
        (500, "msedge.exe", 0.15, 0.02, 0.0),
        (501, "msedge.exe", 0.05, 0.01, 0.06),
    ]
    .into_iter()
    .chain(desktop)
    .collect();
    let compiler: Vec<Proc> = [(600, "WindowsTerminal.exe", 0.02, 0.01, 0.0)]
        .into_iter()
        .chain((0..30).map(|n| (700 + n, "rustc.exe", 0.95, 0.0, 0.0)))
        .chain(desktop)
        .collect();
    let app: Vec<Proc> = [(800, "editor.exe", 0.3, 0.08, 0.0)]
        .into_iter()
        .chain(desktop)
        .collect();
    use perfy_analyze::workload::Workload;
    type Case<'a> = (
        &'a str,
        &'a [Proc<'a>],
        u32,
        f64,
        (f64, f64),
        Option<Workload>,
    );
    let cases: [Case; 4] = [
        ("game", &game, 4242, 0.15, (0.70, 0.0), Some(Workload::Game)),
        (
            "browser video",
            &video,
            500,
            0.12,
            (0.05, 0.06),
            Some(Workload::Media),
        ),
        (
            "compiler",
            &compiler,
            600,
            0.95,
            (0.02, 0.0),
            Some(Workload::Build),
        ),
        (
            "desktop app",
            &app,
            800,
            0.12,
            (0.10, 0.0),
            Some(Workload::Other),
        ),
    ];
    for (n, (name, procs, fg, busy, adapter, workload)) in cases.into_iter().enumerate() {
        let is_game = name == "game";
        let inputs: Vec<SecondInput> = (0..30)
            .map(|t| scenario_second(t, procs, fg, busy, adapter, is_game && t >= 3))
            .collect();
        let mut h = Harness::new(&format!("analytics-targets-{n}"), true);
        let mut targeting = perfy_collect::frametiming::targeting::Targeting::new();
        let mut targets = Vec::new();
        for i in &inputs {
            h.feed(i);
            let stored = h.expected.last().expect("the stored-path input");
            assert!(
                stored.session.foreground.is_some(),
                "{name}: the foreground is stored"
            );
            targets.push(
                targeting.observe(frame_target(stored, &inv, &cfg).map(|k| Target {
                    pid: k.pid,
                    create_time: k.create_time,
                    session: 1,
                })),
            );
        }
        let dir = h.dir.path().to_path_buf();
        h.stop();
        if is_game {
            let key = Target {
                pid: 4242,
                create_time: 133_000_000_000_000_000 + 4242,
                session: 1,
            };
            assert_eq!(targets[0], None, "{name}: debounced");
            assert!(
                targets[2..].iter().all(|t| *t == Some(key)),
                "{name}: {targets:?}"
            );
        } else {
            assert!(targets.iter().all(Option::is_none), "{name}: {targets:?}");
        }
        let view = StoreView::open(&dir.join("perfy.db")).expect("view");
        let labels = stored_labels(
            &view,
            Timestamp::from_secs(T0),
            Timestamp::from_secs(T0 + 30),
        );
        assert_eq!(labels.len(), 30, "{name}");
        let late: Vec<Option<Workload>> = labels[20..].iter().map(|l| l.workload).collect();
        assert!(
            late.iter().all(|w| *w == workload),
            "{name}: {late:?} (expected {workload:?})"
        );
        if is_game {
            assert!(
                labels[..12]
                    .iter()
                    .all(|l| l.workload != Some(Workload::Game)),
                "{name}: GAME needs 10 s of presents"
            );
        }
    }
}

/// A console host reduced to the online path: a fixture machine's series in group 1 (the reference machine's
/// unless [`Harness::on`] names another), the label series,
/// a writer thread and the sink side of the online classifier (in its lossless mode), fed with synthetic seconds.
pub(crate) struct Harness {
    pub dir: TestDir,
    ids: HashMap<SeriesKey, SeriesId>,
    handle: Option<WriterHandle>,
    /// The collector's sink holding the online classifier: the late series register through its
    /// `FrameSink::register_series`, as on the service (N4-COL-03).
    sink: crate::runtime::Sink,
    /// The live ring the label frames are pushed to, as with a pipe server.
    pub ring: crate::ipc::ring::LiveRing,
    synth: Synth,
    /// What the online classifier was given, second by second (the sink's mapping, recomputed here).
    pub expected: Vec<SecondInput>,
    mapper: Mapper,
    gate: Inventory,
    /// Series stored but not yet registered with the online classifier ([`Harness::late`]); their values are
    /// not in the frames until [`Harness::register_late`].
    late: Vec<(SeriesId, SeriesDesc)>,
    /// Sources whose values the frames leave out (an agent that disconnected), and the flag their samples carry
    /// instead ([`Harness::mute_as`]).
    muted: Vec<String>,
    muted_as: SampleFlags,
    /// Where the online classifier notes the rows it holds open, as on the service (item 626's second review).
    live: Arc<crate::relabel_worker::LiveLoad>,
}

impl Harness {
    /// `facts`: an inventory snapshot stored before the start (taken at `T0 - 1 s`), as by an earlier run.
    pub fn new(name: &str, facts: bool) -> Harness {
        Harness::on(name, facts, synth::Machine::reference())
    }

    /// [`Harness::new`] with the series and facts of another processor (`synth::Machine`).
    pub fn on(name: &str, facts: bool, machine: synth::Machine) -> Harness {
        Harness::with_late(name, facts, machine, |_| false)
    }

    /// [`Harness::new`] without any series of `sources`: their providers declared none, as the agent declares no
    /// series of AMD's GPU library while ADLX is refused, turned off or fails to open. The frames leave out their
    /// values.
    pub fn without(name: &str, sources: &[&str]) -> Harness {
        let machine = synth::Machine::reference();
        Harness::build_from(
            name,
            Some(machine.facts()),
            machine,
            |d| sources.contains(&d.key.source.as_str()),
            |_| false,
            None,
            true,
        )
    }

    /// [`Harness::new`] with the online classifier in its live mode, as on the service: a full queue drops a
    /// second, and the sink never waits for the analytics thread.
    pub fn live(name: &str) -> Harness {
        let machine = synth::Machine::reference();
        Harness::build_from(
            name,
            Some(machine.facts()),
            machine,
            |_| false,
            |_| false,
            None,
            false,
        )
    }

    /// [`Harness::new`] whose series of `late` sources reach the online classifier only through
    /// [`Harness::register_late`], as the agent's series do when an agent connects after the service started
    /// (LE-02): the store holds them from the start, the frames carry none of their values until then.
    pub fn late(name: &str, late: &[&str]) -> Harness {
        Harness::with_late(name, true, synth::Machine::reference(), |d| {
            late.contains(&d.key.source.as_str())
        })
    }

    /// [`Harness::new`] with the listener told each session and each episode the analytics thread stores (item 254).
    pub fn hearing(name: &str, ended: EndedListener) -> Harness {
        Harness::build(
            name,
            Some(synth::Machine::reference().facts()),
            synth::Machine::reference(),
            |_| false,
            Some(ended),
        )
    }

    /// [`Harness::new`] with `facts` as the inventory snapshot stored before the start (`None`: no snapshot).
    pub fn with_facts(name: &str, facts: Option<Vec<perfy_model::inventory::Item>>) -> Harness {
        Harness::build(name, facts, synth::Machine::reference(), |_| false, None)
    }

    fn with_late(
        name: &str,
        facts: bool,
        machine: synth::Machine,
        is_late: impl Fn(&SeriesDesc) -> bool,
    ) -> Harness {
        let facts = facts.then(|| machine.facts());
        Harness::build(name, facts, machine, is_late, None)
    }

    fn build(
        name: &str,
        facts: Option<Vec<perfy_model::inventory::Item>>,
        machine: synth::Machine,
        is_late: impl Fn(&SeriesDesc) -> bool,
        ended: Option<EndedListener>,
    ) -> Harness {
        Harness::build_from(name, facts, machine, |_| false, is_late, ended, true)
    }

    /// [`Harness::build`] without the machine's series that `left_out` selects ([`Harness::without`]), with the
    /// online classifier `lossless` or live ([`Harness::live`]).
    fn build_from(
        name: &str,
        facts: Option<Vec<perfy_model::inventory::Item>>,
        machine: synth::Machine,
        left_out: impl Fn(&SeriesDesc) -> bool,
        is_late: impl Fn(&SeriesDesc) -> bool,
        ended: Option<EndedListener>,
        lossless: bool,
    ) -> Harness {
        let dir = TestDir::new(name);
        let conn = open(&dir.join("perfy.db"), Access::ReadWrite).expect("open");
        let mut writer = Writer::resume(conn, StagePolicy::default()).expect("writer");
        crate::analytics::tests::no_flush(&writer);
        let now = Timestamp::from_secs(T0);
        writer.register_group(G1, "1s", 1_000_000).expect("group");
        if let Some(facts) = facts {
            let snapshot = Snapshot::new(Timestamp::from_secs(T0 - 1), facts).expect("snapshot");
            writer.record_inventory(&snapshot).expect("inventory");
        }
        let mut ids = HashMap::new();
        let mut series = Vec::new();
        let mut late = Vec::new();
        for desc in machine.series().into_iter().filter(|d| !left_out(d)) {
            let id = writer.register_series(&desc, G1, now).expect("series");
            if is_late(&desc) {
                late.push((id, desc));
                continue;
            }
            ids.insert(desc.key.clone(), id);
            series.push((id, desc));
        }
        let periods = HashMap::from([(G1, 1_000_000)]);
        let mut prepared = prepare_series(&mut writer, series, periods, now).expect("prepare");
        if let Some(ended) = ended {
            prepared.set_ended_listener(ended);
        }
        let live = Arc::new(crate::relabel_worker::LiveLoad::default());
        prepared.set_live_load(Arc::clone(&live));
        let mapper = Mapper::new(prepared.layout.clone());
        let gate = prepared.layout.inventory(&prepared.facts);
        let clock: Arc<dyn perfy_model::time::Clock> = Arc::new(ManualClock::new(now));
        let handle = writer_thread::spawn(
            writer,
            ThreadConfig {
                maintenance_every: None,
                ..ThreadConfig::new(clock)
            },
        )
        .expect("writer thread");
        // Lossless, as a replay, unless a test asks for the live mode: the harness feeds seconds as fast as it
        // can, not one per second, and a live sink drops a second when the classifier is 64 seconds behind, which
        // parallel load makes happen (BC-87; 98 of 120 records stored for F5 in a gate).
        let ring = crate::ipc::ring::LiveRing::default();
        let online = Online::start(
            prepared,
            handle.sender(),
            Some(ring.clone()),
            crate::logging::null(),
            lossless,
        )
        .expect("online");
        let sink = crate::runtime::Sink::with_online(handle.sender(), online);
        Harness {
            dir,
            ids,
            handle: Some(handle),
            sink,
            ring,
            synth: Synth::on(machine),
            expected: Vec::new(),
            mapper,
            gate,
            late,
            muted: Vec::new(),
            muted_as: SampleFlags::SOURCE_ERROR,
            live,
        }
    }

    /// The rows the online classifier notes as open once it has handled every second fed so far (or, after
    /// [`Harness::stop`], at its stop).
    pub fn open_rows(&mut self) -> crate::relabel::OpenRows {
        if let Some(online) = self.sink.online() {
            let (taken_tx, taken) = mpsc::sync_channel(1);
            let (_go, until) = mpsc::sync_channel::<()>(1);
            if online
                .tx
                .send(Msg::Wait {
                    taken: taken_tx,
                    until,
                })
                .is_ok()
            {
                let _ = taken.recv();
            }
        }
        self.live.open_rows()
    }

    /// Registers the late series of `sources` through the collector's sink, as the runtime does when the agent
    /// declares them (the store answers with the id it already has, then the online classifier binds them);
    /// from now on the frames carry their values.
    pub fn register_late(&mut self, sources: &[&str]) {
        let (now, later): (Vec<_>, Vec<_>) = std::mem::take(&mut self.late)
            .into_iter()
            .partition(|(_, d)| sources.contains(&d.key.source.as_str()));
        self.late = later;
        for (id, desc) in now {
            let registered =
                perfy_collect::runtime::FrameSink::register_series(&mut self.sink, &desc, G1)
                    .expect("registered");
            assert_eq!(registered, id, "the id the store already has");
            self.ids.insert(desc.key.clone(), id);
        }
    }

    /// The frames carry the late series' values without the online classifier being told: the store keeps them
    /// and the classifier cannot read them, as before the fix of LE-02.
    pub fn store_late_unbound(&mut self) {
        for (id, desc) in &self.late {
            self.ids.insert(desc.key.clone(), *id);
        }
    }

    /// Writes the series of `sources` without a value and flagged SOURCE_ERROR from now on (`&[]`: none), as the
    /// runtime does when the agent disconnects (its providers report the source absent); their series stay
    /// registered. Item 309 (DEC-223): a series left out of a frame instead would be a second without a sample,
    /// through which the classifier holds a written-once series' last value.
    pub fn mute(&mut self, sources: &[&str]) {
        self.mute_as(sources, SampleFlags::SOURCE_ERROR);
    }

    /// [`Harness::mute`] with the samples flagged `flags`: STALE, as the assembler writes the series of a provider that
    /// sent nothing for two of its periods, or as the broker's providers write a group the helper stopped sending.
    pub fn mute_as(&mut self, sources: &[&str], flags: SampleFlags) {
        self.muted = sources.iter().map(|s| (*s).to_owned()).collect();
        self.muted_as = flags;
    }

    /// Feeds one second through the sink side, as the runtime's supervisor thread would (process section
    /// first, then the frame), and records what the classifier should have been given.
    pub fn feed(&mut self, input: &SecondInput) {
        self.feed_with(input, |_| {});
    }

    /// [`Harness::feed`] with the process rows changed by `edit` before the sink sees them.
    pub fn feed_with(&mut self, input: &SecondInput, edit: impl FnOnce(&mut ProcessTick)) {
        let (muted, muted_as) = (&self.muted, self.muted_as);
        let mut samples: Vec<(SeriesId, Sample)> = self
            .synth
            .values(input)
            .into_iter()
            .filter_map(|(k, v)| {
                let sample = if muted.iter().any(|m| m == k.source.as_str()) {
                    Sample {
                        value: None,
                        flags: muted_as,
                    }
                } else {
                    Sample {
                        value: v,
                        flags: SampleFlags::NONE,
                    }
                };
                Some((*self.ids.get(&k)?, sample))
            })
            .collect();
        samples.sort_by_key(|(id, _)| *id);
        let frame = GroupFrame {
            group: G1,
            tick: input.t,
            samples,
        };
        let mut tick = synth::process_tick(input);
        if let Some(t) = tick.as_mut() {
            edit(t);
        }
        let sender = self.handle.as_ref().expect("running").sender();
        if let Some(data) = tick.clone() {
            let section = ProcessSection {
                group: G1,
                tick: input.t,
                activity: Activity::Unknown,
                data,
            };
            assert!(self.online().hold(section).is_none());
        }
        for s in self.online().frame(&frame) {
            sender.send_processes(s).expect("section");
        }
        sender.send(frame.clone()).expect("frame");
        let expected = self.expect(&frame, tick.as_ref());
        self.expected.push(expected);
    }

    /// Stores one second (its frame and process rows) without the online classifier seeing it: a second its
    /// queue dropped, or one that a crash left without a label.
    pub fn feed_unclassified(&mut self, input: &SecondInput) {
        let mut samples: Vec<(SeriesId, Sample)> = self
            .synth
            .values(input)
            .into_iter()
            .filter_map(|(k, v)| {
                Some((
                    *self.ids.get(&k)?,
                    Sample {
                        value: v,
                        flags: SampleFlags::NONE,
                    },
                ))
            })
            .collect();
        samples.sort_by_key(|(id, _)| *id);
        let sender = self.handle.as_ref().expect("running").sender();
        if let Some(data) = synth::process_tick(input) {
            sender
                .send_processes(ProcessSection {
                    group: G1,
                    tick: input.t,
                    activity: Activity::Active,
                    data,
                })
                .expect("section");
        }
        sender
            .send(GroupFrame {
                group: G1,
                tick: input.t,
                samples,
            })
            .expect("frame");
    }

    /// The input the online path should give the classifier for this frame (the sink's rules, restated).
    fn expect(&mut self, frame: &GroupFrame, tick: Option<&ProcessTick>) -> SecondInput {
        let samples: Vec<Flagged> = frame
            .samples
            .iter()
            .map(|(id, s)| (*id, self.online().stored(*id, s.usable()), s.flags))
            .collect();
        let mapped = self.mapper.map_flagged(frame.tick, &samples);
        let rows: Option<ProcSecond> = tick.map(stored_second);
        let input = mapped.with(rows.as_ref());
        let activity = if is_active(&input, &self.gate, &ClassifierConfig::default()) {
            Activity::Active
        } else {
            Activity::Idle
        };
        if rows.is_some() && !procs::keeps(activity, frame.tick) {
            mapped.with(None)
        } else {
            input
        }
    }

    /// Stops the online classifier and the writer thread (everything committed).
    pub fn stop(&mut self) {
        self.online().stop();
        if let Some(h) = self.handle.take() {
            h.shutdown().expect("shutdown");
        }
    }

    pub fn counters(&self) -> Arc<Counters> {
        Arc::clone(&self.sink.online().expect("online").counters)
    }

    /// The online classifier, held in the collector's sink.
    pub fn online(&mut self) -> &mut Online {
        self.sink.online_mut().expect("online")
    }

    /// The fault battery: the analytics worker takes `input` (mapped as given), then panics before it writes
    /// the labels the second settled.
    pub fn panic_after_push(&self, input: SecondInput) {
        let _ = self
            .sink
            .online()
            .expect("online")
            .tx
            .send(Msg::PanicAfterPush(Box::new(input)));
    }

    /// The fault battery: makes the analytics worker panic on its next message.
    pub fn inject_panic(&self) {
        let _ = self.sink.online().expect("online").tx.send(Msg::Panic);
    }

    /// Makes the analytics worker drop its state unwritten at its next message and start again ([`Msg::Crash`]): the
    /// store then holds what a crash of the collector and its restart leave, the seconds waiting for their look-ahead
    /// without a label and no row of the open episodes and session.
    pub fn crash(&self) {
        let _ = self.sink.online().expect("online").tx.send(Msg::Crash);
    }
}

/// The stored records of `[from, to)`, by second.
pub(crate) fn stored_labels(view: &StoreView, from: Timestamp, to: Timestamp) -> Vec<StoredLabel> {
    crate::timeline::stored(view, from, to)
        .expect("stored labels")
        .labels
}

/// The record the store keeps for `label`: its values quantized at the label series' resolutions.
pub(crate) fn quantized(label: &TickLabel, bound: &[(ResourceId, EntityKey)]) -> StoredLabel {
    let values: Vec<(SeriesKey, Option<f64>)> = record::values(label, bound)
        .into_iter()
        .map(|(k, v)| {
            let res = metrics::spec(k.metric.as_str(), record::SOURCE)
                .and_then(|s| Resolution::new(s.resolution))
                .expect("catalogued");
            let v = v.and_then(|v| match res.quantize(v) {
                Quantized::Value(q) | Quantized::Clamped(q) => Some(res.dequantize(q)),
                Quantized::Invalid => None,
            });
            (k, v)
        })
        .collect();
    StoredLabel::from_values(
        label.t,
        values
            .iter()
            .map(|(k, v)| (k.metric.as_str(), &k.entity, *v)),
    )
}

use perfy_analyze::score::ResourceId;
use perfy_model::identity::EntityKey;

fn process(pid: u32, image: &str, cpu: f64, top: Option<f64>) -> ProcessSample {
    ProcessSample {
        key: ProcessKey {
            pid,
            create_time: 133_000_000_000_000_000 + i64::from(pid),
        },
        image: image.into(),
        cpu,
        private_bytes: 300 << 20,
        top_thread: top.map(|busy| ThreadSample { tid: 1, busy }),
        saturated_threads: u32::from(top.is_some_and(|b| b >= 0.9)),
        ..ProcessSample::default()
    }
}

/// Idle until `busy_from`, then an all-core compile.
/// 40 seconds with a short LV-03 stall (LV-SR-03): idle to 12, a build at full load at 13 and 14, no CPU busy time
/// and no process section at 15 to 17 (unjudged, a stall the classifier carries its state across), then the
/// build with CPU_ALL's score between .4 and .6 (u .8765 and .8935 in turn): CPU_ALL stays on online, and a
/// classifier reset at the stall would leave it off, with the single thread the limiter.
pub(crate) fn short_stall_run() -> Vec<SecondInput> {
    (0..40)
        .map(|t| match t {
            0..13 => second(t, 100),
            13..15 => second(t, 0),
            15..18 => {
                let mut i = second(t, 0);
                i.cpu.busy = None;
                i.cpu.busy_core = None;
                i.cpu.ready_threads = None;
                i.processes = None;
                i
            }
            _ => {
                let mut i = second(t, 0);
                let u = if t % 2 == 0 { 0.8765 } else { 0.8935 };
                i.cpu.busy = Some(u);
                i.cpu.busy_core = Some(u);
                i
            }
        })
        .collect()
}

pub(crate) fn second(t: i64, busy_from: i64) -> SecondInput {
    let mut i = SecondInput::empty(Timestamp::from_secs(T0 + t));
    let busy = t >= busy_from;
    let u = if busy { 0.99 } else { 0.02 };
    i.cpu.busy = Some(u);
    i.cpu.busy_core = Some(u);
    i.cpu.unparked = Some(32);
    i.cpu.parked_max_busy = Some(0.0);
    i.cpu.ready_threads = Some(if busy { 96.0 } else { 0.0 });
    i.mem.available = Some(0.5);
    i.mem.commit = Some(0.6);
    i.mem.commit_bytes = Some(60 << 30);
    i.mem.commit_limit_bytes = Some(100 << 30);
    i.mem.pages_input_per_s = Some(1.0);
    let mut procs = vec![process(100, "explorer.exe", 0.1, Some(0.05))];
    if busy {
        procs.extend((0..30).map(|n| process(300 + n, "cl.exe", 0.99, Some(0.99))));
    }
    i.processes = Some(procs);
    i
}

/// BC-310 (LUI-01): every label frame the analytics thread stores also enters the live ring, with the same
/// samples, so a pipe subscriber (the UI's live label, UIR-08) sees `label.state` every second.
#[test]
fn every_stored_label_frame_enters_the_live_ring() {
    let mut h = Harness::new("analytics-ring", true);
    let n = 20;
    for t in 0..n {
        h.feed(&second(t, 10));
    }
    h.stop();
    let read = h.ring.read_from(0, usize::MAX);
    let labels: Vec<&GroupFrame> = read
        .frames
        .iter()
        .map(|(_, f)| f.as_ref())
        .filter(|f| f.group == LABEL_GROUP.id)
        .collect();
    assert_eq!(labels.len(), n as usize, "one label frame per second");
    let ticks: Vec<i64> = labels.iter().map(|f| f.tick.micros()).collect();
    let expected: Vec<i64> = (0..n).map(|t| (T0 + t) * 1_000_000).collect();
    assert_eq!(ticks, expected);
    let view = StoreView::open(&h.dir.join("perfy.db")).expect("view");
    let state = view
        .series()
        .expect("series")
        .into_iter()
        .find(|s| s.metric == "label.state" && s.entity == "sys")
        .expect("label.state on sys")
        .id;
    assert!(
        labels.iter().all(|f| f
            .samples
            .iter()
            .any(|(id, s)| *id == state && s.value.is_some())),
        "every frame carries label.state"
    );
}

/// The sink side sets the keep hint from the idle gate, the store thins IDLE rows to the 10 s grid, and the
/// records stored through the writer thread are the classifier's labels for what the sink gave it.
#[test]
fn the_online_path_stores_a_record_per_second_and_the_keep_hint_of_the_idle_gate() {
    let mut h = Harness::new("analytics-online", true);
    let n = 120;
    for t in 0..n {
        h.feed(&second(t, 60));
    }
    h.stop();
    let counters = h.counters();
    assert_eq!(counters.queued.load(Ordering::Relaxed), n as u64);
    assert_eq!(counters.dropped.load(Ordering::Relaxed), 0);
    assert_eq!(counters.errors.load(Ordering::Relaxed), 0);

    let view = StoreView::open(&h.dir.join("perfy.db")).expect("view");
    let (from, to) = (Timestamp::from_secs(T0), Timestamp::from_secs(T0 + n));
    let stored = stored_labels(&view, from, to);
    assert_eq!(stored.len(), n as usize);

    let mut engine = LabelEngine::new(
        h.mapper.layout().clone(),
        MachineFacts::from_items(&synth::reference_facts()),
        ClassifierConfig::default(),
    );
    // The collector's stop settled the last seconds with the samples that existed, as the engine's finish does.
    let mut settled = Vec::new();
    for input in &h.expected {
        engine.push(input.clone(), &mut settled);
    }
    engine.finish(&mut settled);
    assert_eq!(settled.len(), stored.len());
    for (label, s) in settled.iter().map(|x| &x.label).zip(&stored) {
        assert_eq!(
            &quantized(label, engine.bound()),
            s,
            "second {}",
            label.t.micros()
        );
    }
    let states: Vec<&str> = stored
        .iter()
        .map(|s| s.state.map_or("?", |x| x.name()))
        .collect();
    assert!(states[..60].iter().all(|s| *s == "IDLE"), "{states:?}");
    let last = stored.last().expect("last");
    assert_eq!(last.state.map(|s| s.name()), Some("LIMITED"));
    assert_eq!(
        last.dominant().map(|d| d.kind),
        Some(perfy_analyze::score::ResourceKind::CpuAll)
    );

    // The CPU_ALL episode and the BUILD session end when the online classifier stops.
    let episodes = view.episodes(from, to).expect("episodes");
    let kinds: Vec<(u8, &str, i64)> = episodes
        .rows
        .iter()
        .map(|e| {
            (
                e.resource,
                e.entity.as_str(),
                e.end.micros() / 1_000_000 - T0,
            )
        })
        .collect();
    assert_eq!(
        kinds,
        [(
            perfy_analyze::score::ResourceKind::CpuAll as u8,
            "cpu/pkg0",
            n
        )]
    );
    let top = &episodes.rows[0].top;
    assert_eq!(top.first().map(|(i, _)| i.as_str()), Some("cl.exe"));
    let sessions = view.sessions(from, to).expect("sessions");
    let s: Vec<(u8, i64, i64, u32)> = sessions
        .rows
        .iter()
        .map(|s| {
            (
                s.workload,
                s.start.micros() / 1_000_000 - T0,
                s.end.micros() / 1_000_000 - T0,
                s.seconds,
            )
        })
        .collect();
    assert_eq!(
        s,
        [(perfy_analyze::workload::Workload::Build.code(), 60, n, 60)]
    );

    // Process rows: every ACTIVE second, IDLE seconds on the 10 s grid only.
    let read = view.read_procs(from, to).expect("procs");
    let kept: Vec<i64> = read
        .ticks
        .iter()
        .map(|(_, t)| t.tick.micros() / 1_000_000 - T0)
        .collect();
    let expected: Vec<i64> = (0..n).filter(|t| *t >= 60 || t % 10 == 0).collect();
    assert_eq!(kept, expected);
}

/// Item 254: each session and each episode the analytics thread hands to the store is told to the listener (the
/// Advice worker marks its result out of date); the seconds before them tell nothing.
#[test]
fn the_ended_listener_hears_each_stored_session_and_episode() {
    let heard: Arc<std::sync::Mutex<Vec<&'static str>>> = Arc::default();
    let seen = Arc::clone(&heard);
    let listener: EndedListener = Arc::new(move |what| {
        seen.lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push(what);
    });
    let mut h = Harness::hearing("analytics-ended", listener);
    for t in 0..120 {
        h.feed(&second(t, 60));
    }
    let so_far = || {
        heard
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    };
    assert_eq!(
        so_far(),
        Vec::<&str>::new(),
        "nothing ended while the build ran"
    );
    // The BUILD session and its CPU_ALL episode end when the online classifier stops.
    h.stop();
    assert_eq!(so_far(), ["session ended", "episode ended"]);
    assert_eq!(h.counters().errors.load(Ordering::Relaxed), 0);
}

/// Names `last` as the second that ends the classifier's input, as the console host does, and hands it over until
/// the classifier's queue takes it (the harness feeds seconds faster than the classifier takes them).
pub(crate) fn end_input_after(h: &mut Harness, last: i64) {
    let mut tap = h.online().end_tap();
    tap.name(Timestamp::from_secs(T0 + last));
    let deadline = std::time::Instant::now() + Duration::from_secs(30);
    while tap.poll() {
        assert!(
            std::time::Instant::now() < deadline,
            "the classifier's queue stayed full"
        );
        std::thread::sleep(Duration::from_millis(1));
    }
}

/// The seconds of the label frames in the live ring, as offsets from `T0`.
fn ring_label_seconds(ring: &crate::ipc::ring::LiveRing) -> Vec<i64> {
    ring.read_from(0, usize::MAX)
        .frames
        .iter()
        .map(|(_, f)| f.as_ref())
        .filter(|f| f.group == LABEL_GROUP.id)
        .map(|f| f.tick.micros() / 1_000_000 - T0)
        .collect()
}

/// Item 332 (BC-3416): a replay host that serves its pipe after the trace is played names the trace's last second
/// as the end of the classifier's input; once the classifier has taken it, the two seconds waiting for their
/// look-ahead get their labels, and the BUILD session and its CPU_ALL episode end, while the classifier runs on
/// (without the end, all of them wait for the stop).
#[test]
fn the_end_of_the_input_labels_the_last_seconds_while_the_classifier_runs() {
    let heard: Arc<std::sync::Mutex<Vec<&'static str>>> = Arc::default();
    let seen = Arc::clone(&heard);
    let listener: EndedListener = Arc::new(move |what| {
        seen.lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push(what);
    });
    let mut h = Harness::hearing("analytics-end", listener);
    let n = 120;
    for t in 0..n {
        h.feed(&second(t, 60));
    }
    end_input_after(&mut h, n - 1);
    let ended = |ring: &crate::ipc::ring::LiveRing| {
        let heard = heard
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        (ring_label_seconds(ring), heard)
    };
    let expected = (
        (0..n).collect::<Vec<i64>>(),
        vec!["session ended", "episode ended"],
    );
    let deadline = std::time::Instant::now() + Duration::from_secs(30);
    let mut seen = ended(&h.ring);
    while seen != expected && std::time::Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(10));
        seen = ended(&h.ring);
    }
    assert_eq!(
        seen, expected,
        "a label per second, the session and episode ended"
    );
    h.stop();
}

/// The labels, episodes and sessions the store has committed for the first `n` seconds.
fn stored_run(
    h: &Harness,
    n: i64,
) -> (
    Vec<StoredLabel>,
    Vec<perfy_store::labels::EpisodeRow>,
    Vec<perfy_store::labels::SessionRow>,
) {
    let view = StoreView::open(&h.dir.join("perfy.db")).expect("view");
    let (from, to) = (Timestamp::from_secs(T0), Timestamp::from_secs(T0 + n));
    (
        stored_labels(&view, from, to),
        view.episodes(from, to).expect("episodes").rows,
        view.sessions(from, to).expect("sessions").rows,
    )
}

/// Item 332 (BC-3416): the end of the input stores what the stop alone stores, whenever the host names it: before the
/// classifier has taken the last second (the replay's last frames still on their way through the sink), after it,
/// or at a second that never comes (the input then ends at the stop). An end applied when it arrives would label
/// seconds 116 and 117 without their look-ahead and end the BUILD session and its CPU_ALL episode at second 118.
#[test]
fn the_end_of_the_input_stores_what_the_stop_alone_stores() {
    let n = 120;
    // `end`: the seconds fed before the end is named, and the second it names.
    let run = |name: &str, end: Option<(i64, i64)>| {
        let mut h = Harness::new(name, true);
        for t in 0..n {
            if let Some((fed, last)) = end
                && fed == t
            {
                end_input_after(&mut h, last);
            }
            h.feed(&second(t, 60));
        }
        if let Some((fed, last)) = end
            && fed == n
        {
            end_input_after(&mut h, last);
        }
        h.stop();
        stored_run(&h, n)
    };
    let alone = run("analytics-end-alone", None);
    assert_eq!(
        (alone.0.len(), alone.1.len(), alone.2.len()),
        (120, 1, 1),
        "the fixture: a label per second, one episode, one session"
    );
    for (name, fed, last) in [
        ("analytics-end-before", n - 2, n - 1),
        ("analytics-end-after", n, n - 1),
        ("analytics-end-never", n, n + 5),
    ] {
        assert_eq!(run(name, Some((fed, last))), alone, "{name}");
    }
}

/// Item 332 (BC-3416): after the end of the input, the writer commits what the end wrote while the classifier runs
/// on: the store has a label for every second, the BUILD session and its CPU_ALL episode before the stop (the pipe's
/// Timeline and Sessions requests read the store). Without the commit, the last seconds' labels, the session and the
/// episode wait for the stop: the writer commits a stage row once 5 s of ticks are pending, and none follow.
#[test]
fn the_end_of_the_input_is_committed_while_the_classifier_runs() {
    let mut h = Harness::new("analytics-end-commit", true);
    let n = 120;
    for t in 0..n {
        h.feed(&second(t, 60));
    }
    end_input_after(&mut h, n - 1);
    let counts = |h: &Harness| {
        let (labels, episodes, sessions) = stored_run(h, n);
        (labels.len(), episodes.len(), sessions.len())
    };
    let deadline = std::time::Instant::now() + Duration::from_secs(30);
    let mut stored = counts(&h);
    while stored != (120, 1, 1) && std::time::Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(10));
        stored = counts(&h);
    }
    assert_eq!(
        stored,
        (120, 1, 1),
        "a label per second, one episode, one session"
    );
    h.stop();
}

/// Item 332 (BC-3416): the host never waits for the classifier: a named end that finds the classifier's queue full is
/// kept, and a later poll hands it over, once, when the queue has room (the host polls at every turn of its loop); a
/// classifier that has ended takes it as done.
#[test]
fn a_named_end_waits_for_room_in_the_classifiers_queue() {
    let (tx, rx) = mpsc::sync_channel(1);
    let mut tap = EndTap {
        tx: tx.clone(),
        named: None,
    };
    tx.send(Msg::Stop).expect("room for one message");
    let at = Timestamp::from_secs(T0);
    tap.name(at);
    // The queue is full; then the classifier takes the message ahead of the end.
    let mut waiting = vec![tap.poll()];
    let _ = rx.recv();
    waiting.push(tap.poll());
    waiting.push(tap.poll());
    let handed: Vec<Timestamp> = rx
        .try_iter()
        .filter_map(|m| match m {
            Msg::EndAfter(t) => Some(t),
            _ => None,
        })
        .collect();
    // A classifier that has ended.
    tap.name(at);
    drop(rx);
    waiting.push(tap.poll());
    assert_eq!(
        (waiting, handed),
        (vec![true, false, false, false], vec![at]),
        "kept while the queue is full, handed over once, taken as done by a classifier that has ended"
    );
}

/// Holds recording at second `at` through the collector's sink, as the runtime's supervisor does at a `Hold` once the
/// frames before it are in the sink: the `Held` record, then the flush, which the service bounds by 1.2 s
/// (`runtime::SUSPEND_FLUSH_TIMEOUT`, for the runtime's acknowledgement window) and which these tests wait out
/// ([`flush_until_answered`]): they test the labels the hold stores, not that bound (BC-3653).
fn hold(h: &mut Harness, at: i64) {
    use perfy_collect::runtime::{FrameSink, HoldRecord};
    h.sink.hold(&HoldRecord::Held {
        at: Timestamp::from_secs(T0 + at),
    });
    flush_until_answered(FLUSH_DEADLINE, || h.sink.flush()).expect("flush");
}

/// How long a test keeps asking a real writer thread to commit before it gives up.
pub(crate) const FLUSH_DEADLINE: Duration = Duration::from_secs(30);

/// Calls `flush` (the sink's, which waits at most the service's own bound for the writer) again each time the writer
/// thread did not answer within that bound, until `within` has passed since the call began; any other error ends it.
/// A loaded PC can delay the real writer past the service's 1.2 s, as it delays any thread (item 588). The tests of
/// perfy-collector that flush a sink on a real writer thread call it with [`FLUSH_DEADLINE`].
pub(crate) fn flush_until_answered(
    within: Duration,
    mut flush: impl FnMut() -> Result<(), perfy_collect::register::SinkError>,
) -> Result<(), perfy_collect::register::SinkError> {
    let deadline = std::time::Instant::now() + within;
    loop {
        match flush() {
            Err(e)
                if e.0.contains("did not answer in time")
                    && std::time::Instant::now() < deadline => {}
            done => return done,
        }
    }
}

/// Item 588 (BC-3653): a flush that the writer thread did not answer in time is asked again; any other error, and a
/// flush that succeeds, end the wait at once.
#[test]
fn a_flush_the_writer_did_not_answer_in_time_is_asked_again_and_another_error_is_not() {
    use perfy_collect::register::SinkError;
    let late = || SinkError("the writer thread did not answer in time".to_owned());
    let mut calls = 0;
    let slow = flush_until_answered(FLUSH_DEADLINE, || {
        calls += 1;
        if calls < 3 { Err(late()) } else { Ok(()) }
    });
    let mut refused_calls = 0;
    let refused = flush_until_answered(FLUSH_DEADLINE, || {
        refused_calls += 1;
        Err(SinkError("the writer thread has stopped".to_owned()))
    });
    assert_eq!(
        (slow, calls, refused.is_err(), refused_calls),
        (Ok(()), 3, true, 1),
        "asked again until answered, and a refusal is returned at the first call"
    );
}

/// Item 588 review (BC-3653): a writer that still has not answered once `within` has passed ends the wait with its
/// error. Each call takes 10 ms and the wait is 50 ms, so a few calls end it; a deadline that is not kept (dropped,
/// or taken again at each call) keeps asking until the writer answers at the 1,000th call.
#[test]
fn a_flush_still_unanswered_at_the_deadline_returns_the_late_error() {
    use perfy_collect::register::SinkError;
    const LATE: &str = "the writer thread did not answer in time";
    let mut calls = 0u32;
    let read = flush_until_answered(Duration::from_millis(50), || {
        calls += 1;
        std::thread::sleep(Duration::from_millis(10));
        if calls < 1000 {
            Err(SinkError(LATE.to_owned()))
        } else {
            Ok(())
        }
    });
    assert_eq!(
        (read.map_err(|e| e.0), calls < 1000),
        (Err(LATE.to_owned()), true),
        "{calls} call(s)"
    );
}

/// Ends the hold of second `held_at` at second `at` through the collector's sink, as the supervisor does at a
/// `Release`.
fn release(h: &mut Harness, held_at: i64, at: i64) {
    use perfy_collect::runtime::{FrameSink, HoldRecord};
    h.sink.hold(&HoldRecord::Released {
        at: Timestamp::from_secs(T0 + at),
        held_at: Timestamp::from_secs(T0 + held_at),
    });
}

/// The seconds of the labels the store has committed in `[0, n)`, as offsets from `T0`, once they reach `expected`
/// or after 30 s.
fn committed_label_seconds(h: &Harness, n: i64, expected: &[i64]) -> Vec<i64> {
    let read = || {
        stored_run(h, n)
            .0
            .iter()
            .map(|l| l.t.micros() / 1_000_000 - T0)
            .collect::<Vec<i64>>()
    };
    let deadline = std::time::Instant::now() + Duration::from_secs(30);
    let mut seen = read();
    while seen != expected && std::time::Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(10));
        seen = read();
    }
    seen
}

/// Item 544 (BC-3416): a hold of recording stores the labels of every second before it while recording is held: the
/// last two seconds waited for their look-ahead, which no second brings until the release, and the writer committed
/// none of the last seconds' labels until then (it commits a stage row once 5 s of ticks are pending). Before the
/// fix, the store had the labels of seconds 0 to 26 of 30.
#[test]
fn the_labels_of_the_seconds_before_a_hold_are_stored_at_the_hold() {
    let mut h = Harness::new("analytics-hold-labels", true);
    let n = 30;
    for t in 0..n {
        h.feed(&second(t, 10));
    }
    hold(&mut h, n);
    let expected: Vec<i64> = (0..n).collect();
    assert_eq!(committed_label_seconds(&h, n, &expected), expected);
    h.stop();
}

/// The labels, episodes and sessions stored by a run of a build from second 10: seconds `0..80`, then `gap` seconds
/// without a frame, held from Settings (`held`) or not (a gap the classifier sees alone, as before item 544), then 90
/// seconds more, and the stop.
fn run_across(
    name: &str,
    gap: i64,
    held: bool,
) -> (
    Vec<StoredLabel>,
    Vec<perfy_store::labels::EpisodeRow>,
    Vec<perfy_store::labels::SessionRow>,
) {
    let mut h = Harness::new(name, true);
    for t in 0..80 {
        h.feed(&second(t, 10));
    }
    if held {
        hold(&mut h, 80);
        release(&mut h, 80, 80 + gap);
    }
    for t in 80..170 {
        h.feed(&second(t + gap, 10));
    }
    h.stop();
    stored_run(&h, 170 + gap)
}

/// Item 544 (BC-3416): a hold shorter than the merge gaps (15 s for episodes, 60 s for sessions) continues the open
/// CPU_ALL episode and the BUILD session, and stores what the same gap stores without a hold (the first second after
/// it settled the waiting seconds then, with the same samples).
#[test]
fn a_short_hold_continues_the_episode_and_the_session() {
    let held = run_across("analytics-hold-short", 5, true);
    let gap = run_across("analytics-hold-short-gap", 5, false);
    assert_eq!(
        (held.1.len(), held.2.len(), held == gap),
        (1, 1, true),
        "one episode, one session, the stored records of the same gap"
    );
}

/// Item 544 (BC-3416): after a hold longer than the merge gaps, the first second after the release ends the episode
/// and the session as the same gap does.
#[test]
fn a_release_after_a_long_hold_stores_what_the_same_gap_stores() {
    let held = run_across("analytics-hold-long", 120, true);
    let gap = run_across("analytics-hold-long-gap", 120, false);
    assert_eq!(
        (held.1.len(), held.2.len(), held == gap),
        (2, 2, true),
        "two episodes, two sessions, the stored records of the same gap"
    );
}

/// Item 544 (BC-3416): on the service, a hold of recording never waits for the analytics thread, and a queue that is
/// full at the hold (the classifier more than 64 seconds behind) refuses the hold's message; the labels of the seconds
/// before the hold are still stored while recording is held, once the classifier has caught up. Before the fix, the
/// refused message was dropped and seconds 28 and 29 waited for the release (or the stop).
#[test]
fn a_live_hold_that_finds_the_queue_full_stores_the_labels_once_the_classifier_catches_up() {
    let mut h = Harness::live("analytics-hold-full-queue");
    let n = 30;
    for t in 0..n {
        h.feed(&second(t, 10));
    }
    // The analytics thread waits on a message, and its queue fills behind it.
    let tx = h.online().tx.clone();
    let (taken_tx, taken) = mpsc::sync_channel(1);
    let (go, until) = mpsc::sync_channel::<()>(1);
    tx.send(Msg::Wait {
        taken: taken_tx,
        until,
    })
    .expect("queued");
    taken.recv().expect("the thread waits");
    let mut filled = 0;
    while tx.try_send(Msg::Nothing).is_ok() {
        filled += 1;
    }
    // Returns while the thread waits: the hold does not wait for it.
    hold(&mut h, n);
    drop(go);
    let expected: Vec<i64> = (0..n).collect();
    let stored = committed_label_seconds(&h, n, &expected);
    h.stop();
    assert_eq!(
        (filled, stored),
        (QUEUE, expected),
        "a full queue at the hold, then every second before it labelled while held"
    );
}

/// Item 544: a hold with nothing waiting for its look-ahead (a runtime started held, a second hold in a row) writes
/// nothing and counts no error; every second keeps one label.
#[test]
fn a_hold_with_nothing_waiting_is_harmless() {
    let mut h = Harness::new("analytics-hold-empty", true);
    hold(&mut h, 0);
    release(&mut h, 0, 0);
    let n = 30;
    for t in 0..n {
        h.feed(&second(t, 10));
    }
    hold(&mut h, n);
    hold(&mut h, n);
    let expected: Vec<i64> = (0..n).collect();
    let stored = committed_label_seconds(&h, n, &expected);
    h.stop();
    let counters = h.counters();
    assert_eq!(
        (
            stored,
            counters.written.load(Ordering::Relaxed),
            counters.errors.load(Ordering::Relaxed)
        ),
        (expected, 30, 0),
        "one label per second, no error"
    );
}

/// The fact keys the inventory writes are the keys the mapper reads.
#[test]
fn the_inventory_writes_the_facts_the_mapper_reads() {
    use perfy_collect::inventory::platform::gpu_kind;
    use perfy_collect::inventory::{Facts, disk_items, gpu_class_items, gpu_items};
    let mut f = Facts::default();
    gpu_items(
        &mut f,
        0,
        Some((0x1002, 0x7550)),
        Some(16 << 30),
        Some(16 << 30),
    );
    // The production kind rule (hybrid bits, else the non-local budget: none means integrated).
    gpu_class_items(
        &mut f,
        0,
        Some(gpu_kind(Some(3), Some(48 << 30))),
        Some(16 << 30),
        Some(true),
    );
    gpu_items(
        &mut f,
        1,
        Some((0x1002, 0x13c0)),
        Some(2 << 30),
        Some(256 << 20),
    );
    gpu_class_items(
        &mut f,
        1,
        Some(gpu_kind(Some(3), Some(0))),
        Some(2 << 30),
        Some(false),
    );
    disk_items(
        &mut f,
        &[
            ("Model One".to_owned(), "nvme", "nvme"),
            ("Model Two".to_owned(), "hdd", "sata"),
        ],
    );
    let snapshot = f.into_snapshot(Timestamp::from_secs(T0));
    let facts = MachineFacts::from_items(snapshot.items());
    type GpuRow<'a> = (
        &'a str,
        Option<perfy_analyze::inventory::GpuKind>,
        Option<u64>,
        Option<bool>,
    );
    let gpus: Vec<GpuRow> = facts
        .gpus
        .iter()
        .map(|g| (g.device.as_str(), g.kind, g.dedicated_bytes, g.hags))
        .collect();
    use perfy_analyze::inventory::GpuKind::{Discrete, Integrated};
    assert_eq!(
        gpus,
        [
            ("1002:7550", Some(Discrete), Some(16 << 30), Some(true)),
            ("1002:13C0", Some(Integrated), Some(2 << 30), Some(false))
        ]
    );
    let disks: Vec<(&str, perfy_analyze::inventory::DiskClass)> = facts
        .disks
        .iter()
        .map(|d| (d.model.as_str(), d.class))
        .collect();
    use perfy_analyze::inventory::DiskClass::{Hdd, Nvme};
    assert_eq!(disks, [("Model One", Nvme), ("Model Two", Hdd)]);
}

/// The disks' volume letters (`disk.N.volumes`, `disk.N.system`) are indexed fields: the first snapshot after the
/// release that adds them writes no change event (store new-field rule), the mapper still reads the same disks,
/// and a letter that appears later is one change event.
#[test]
fn volume_letters_appear_without_change_events() {
    use perfy_collect::inventory::{Facts, disk_items, disk_volume_items};
    use perfy_store::inventory::{Recorded, record};
    let dir = TestDir::new("collector-inventory-volumes");
    let mut conn = open(&dir.join("perfy.db"), Access::ReadWrite).expect("open");
    let snap = |t: i64, volumes: Option<&[(u8, Vec<u32>)]>| {
        let mut f = Facts::default();
        disk_items(
            &mut f,
            &[
                ("Model One".to_owned(), "nvme", "nvme"),
                ("Model Two".to_owned(), "hdd", "sata"),
            ],
        );
        if let Some(volumes) = volumes {
            disk_volume_items(&mut f, &[vec![1], vec![0]], volumes, Some(b'C'));
        }
        f.into_snapshot(Timestamp::from_secs(t))
    };
    record(&mut conn, &snap(T0, None)).expect("record");
    let upgraded = snap(T0 + 10, Some(&[(b'C', vec![1]), (b'D', vec![0])]));
    assert_eq!(
        record(&mut conn, &upgraded).expect("record"),
        Recorded {
            stored: true,
            changes: 0,
            held: false
        }
    );
    assert_eq!(MachineFacts::from_items(upgraded.items()).disks.len(), 2);
    let stick = snap(
        T0 + 20,
        Some(&[(b'C', vec![1]), (b'D', vec![0]), (b'E', vec![0])]),
    );
    assert_eq!(
        record(&mut conn, &stick).expect("record"),
        Recorded {
            stored: true,
            changes: 1,
            held: false
        }
    );
}

/// The mapper's stored form of a process row is the store's quantization.
#[test]
fn the_mapper_quantizes_process_rows_like_the_store() {
    perfy_testkit::check("stored-row-matches-store", 10_000, |rng, _| {
        let opt = |rng: &mut perfy_testkit::rng::Rng, v: u64| rng.chance(0.8).then_some(v);
        let big = |rng: &mut perfy_testkit::rng::Rng| match rng.below(3) {
            0 => rng.below(4096),
            1 => rng.below(1 << 40),
            _ => rng.next_u64(),
        };
        let row = ProcessRow {
            pid: rng.below(1 << 20),
            create_time: rng.edgy_i64(),
            parent_pid: rng.below(1 << 20),
            image: Arc::from("x.exe"),
            cpu_time: rng.chance(0.8).then(|| rng.edgy_i64()),
            working_set: big(rng),
            private_bytes: big(rng),
            io_read_bytes: {
                let v = big(rng);
                opt(rng, v)
            },
            io_write_bytes: {
                let v = big(rng);
                opt(rng, v)
            },
            threads: 1,
            max_thread_busy: None,
            busiest_thread_id: None,
            saturated_threads: 0,
            gpu: rng.chance(0.8).then(|| {
                let mut ratio = || match rng.below(4) {
                    0 => rng.below(1001) as f64 / 1000.0 + 0.0005,
                    1 => rng.unit_f64() * 1.2 - 0.1,
                    2 => 0.0,
                    _ => rng.unit_f64(),
                };
                perfy_model::process::GpuUse {
                    util_3d: ratio(),
                    util_compute: ratio(),
                    util_video_codec: ratio(),
                }
            }),
            session: None,
            in_run: false,
            run_render: false,
        };
        let ours = perfy_analyze::mapper::stored_row(&row);
        let store = procs::quantize_row(&row, 1);
        let same = (
            ours.cpu_time,
            ours.working_set,
            ours.private_bytes,
            ours.io_read,
            ours.io_write,
            ours.gpu,
        ) == (
            store.cpu_time,
            store.working_set,
            store.private_bytes,
            store.io_read,
            store.io_write,
            store.gpu,
        );
        if same {
            Ok(())
        } else {
            Err(format!("{row:?}: {ours:?} vs {store:?}"))
        }
    });
}

/// Writes `inputs` as a trace of the reference machine (group 1, the synthesized series and process rows), as
/// `--record` would; returns its path.
pub(crate) fn write_trace(dir: &TestDir, inputs: &[SecondInput]) -> std::path::PathBuf {
    use perfy_replay::trace::{Origin, TraceGroup, TraceHeader, TraceSeries};
    let series: Vec<TraceSeries> = synth::reference_series()
        .into_iter()
        .enumerate()
        .map(|(i, desc)| TraceSeries {
            id: SeriesId(u32::try_from(i).unwrap_or(0) + 1),
            group: G1,
            desc,
        })
        .collect();
    let ids: HashMap<SeriesKey, SeriesId> =
        series.iter().map(|s| (s.desc.key.clone(), s.id)).collect();
    let header = TraceHeader {
        origin: Origin::Recorded,
        note: "analytics replay test".into(),
        groups: vec![TraceGroup::new(G1, 1_000_000).expect("group")],
        series,
    };
    let path = dir.join("fixture.ptrace");
    let args = crate::replay::record::RecordArgs {
        path: path.clone(),
        max_bytes: u64::MAX,
        rotate: false,
    };
    let mut recorder = crate::replay::record::Recorder::create(&args, &header).expect("trace");
    let log = crate::logging::null();
    let mut s = Synth::new();
    for i in inputs {
        let mut samples: Vec<(SeriesId, Sample)> = s
            .values(i)
            .into_iter()
            .filter_map(|(k, v)| {
                Some((
                    *ids.get(&k)?,
                    Sample {
                        value: v,
                        flags: SampleFlags::NONE,
                    },
                ))
            })
            .collect();
        samples.sort_by_key(|(id, _)| *id);
        if let Some(data) = synth::process_tick(i) {
            recorder.processes(ProcessSection {
                group: G1,
                tick: i.t,
                activity: Activity::Unknown,
                data,
            });
        }
        recorder.frame(
            &GroupFrame {
                group: G1,
                tick: i.t,
                samples,
            },
            &log,
        );
    }
    recorder.finish(&log).expect("finish");
    path
}

/// Replays `trace` at maximum speed with the console host into `dir\data`; returns the database path.
pub(crate) fn replay(dir: &TestDir, trace: &std::path::Path) -> std::path::PathBuf {
    let args = crate::cli::ConsoleArgs {
        data_dir: dir.join("data"),
        pipe: None,
        broker_pipe: None,
        source: crate::cli::Source::Replay(crate::cli::ReplayArgs {
            trace: trace.to_path_buf(),
            speed: crate::cli::ReplaySpeed::Max,
        }),
        interval_s: 3600,
        duration_s: None,
        record: None,
        capture: crate::capture::CaptureArgs::default(),
        frame_target: None,
    };
    let (_keep, commands) = std::sync::mpsc::channel();
    let mut out = Vec::new();
    crate::host::run(
        &args,
        Vec::new(),
        &|| false,
        &commands,
        &mut out,
        &crate::logging::null(),
    )
    .unwrap_or_else(|e| panic!("replay: {e}\n{}", String::from_utf8_lossy(&out)));
    dir.join("data").join(crate::datadir::DB_FILE)
}

/// Commits on `w`'s connection no longer wait for the disk: `synchronous=OFF` in place of the store's `FULL`
/// (BC-3334). For the tests that write a store directly to check what it holds, whose time is otherwise mostly the
/// wait for the flush of each commit. The commits, the rows and what a reader sees stay the same; a crashed test
/// process loses nothing it committed either way (the operating system keeps the written pages), only a power loss
/// or a crash of the operating system would. perfy-store's tests of durability (the daily job's crash matrix, the
/// kill harness) keep `FULL`, and so does the console host's own connection in [`replay`].
pub(crate) fn no_flush(w: &perfy_store::writer::Writer) {
    w.connection()
        .pragma_update(None, "synchronous", "OFF")
        .expect("synchronous");
}

/// A replayed trace goes through the online classifier: every second of the trace gets its record (a replay
/// at maximum speed waits for the classifier instead of dropping seconds).
#[test]
fn a_replay_runs_the_online_classifier_on_every_second() {
    let dir = TestDir::new("analytics-replay");
    let n = 120;
    let inputs: Vec<SecondInput> = (0..n).map(|t| second(t, 60)).collect();
    let trace = write_trace(&dir, &inputs);
    let db = replay(&dir, &trace);
    let view = StoreView::open(&db).expect("view");
    let stored = stored_labels(
        &view,
        Timestamp::from_secs(T0),
        Timestamp::from_secs(T0 + n),
    );
    assert_eq!(stored.len(), n as usize, "one record per replayed second");
    assert!(
        stored[..60]
            .iter()
            .all(|s| s.state == Some(perfy_analyze::label::State::Idle))
    );
    assert_eq!(
        stored.last().and_then(|s| s.dominant()).map(|d| d.kind),
        Some(perfy_analyze::score::ResourceKind::CpuAll)
    );
}

/// M8.15: the `[analytics]` lists become the classifier's app map and exclusions.
#[test]
fn the_analytics_section_becomes_the_classifier_configuration() {
    let config = perfy_model::config::Config::parse(
        b"config_version = 1\n[analytics]\ngame = [\"Sim.exe\"]\nbuild = [\"mytool\"]\nnever = [\"Bank.exe\"]\n",
    )
    .expect("config");
    let cfg = classifier_config(&config.analytics);
    use perfy_analyze::workload::Workload;
    assert_eq!(cfg.mapped("sim"), Some(Workload::Game));
    assert_eq!(cfg.mapped("MYTOOL.EXE"), Some(Workload::Build));
    assert_eq!(
        cfg.mapping("bank.exe"),
        Some(perfy_analyze::inventory::Mapping::Never)
    );
    assert_eq!(
        classifier_config(&perfy_model::config::Config::default().analytics),
        ClassifierConfig::default()
    );
}

/// M8.15: a reload hands the new app map to the running classifier, which applies it from the next second
/// (here a tool mapped BUILD after 20 s).
#[test]
fn a_reload_applies_the_new_app_map_from_the_next_second() {
    let mut h = Harness::new("analytics-reload", true);
    let busy = |t: i64| {
        let mut i = second(t, 0);
        i.processes = Some(
            (0..30)
                .map(|n| process(300 + n, "mytool.exe", 0.99, Some(0.99)))
                .collect(),
        );
        i
    };
    for t in 0..20 {
        h.feed(&busy(t));
    }
    h.online().config.set(ClassifierConfig {
        app_map: vec![(
            "mytool.exe".to_owned(),
            perfy_analyze::workload::Workload::Build,
        )],
        ..ClassifierConfig::default()
    });
    for t in 20..40 {
        h.feed(&busy(t));
    }
    let dir = h.dir.path().to_path_buf();
    h.stop();
    let view = StoreView::open(&dir.join("perfy.db")).expect("view");
    let labels = stored_labels(
        &view,
        Timestamp::from_secs(T0),
        Timestamp::from_secs(T0 + 40),
    );
    use perfy_analyze::workload::Workload;
    let workloads: Vec<Option<Workload>> = labels.iter().map(|l| l.workload).collect();
    assert!(
        workloads[..20].iter().all(|w| *w == Some(Workload::Other)),
        "{workloads:?}"
    );
    assert!(
        workloads[20..].iter().all(|w| *w == Some(Workload::Build)),
        "{workloads:?}"
    );
}

/// M8.15: Explain reads the app map of the `config.toml` next to the database, else one level up (the
/// service's layout); a rejected file gives the defaults and a note.
#[test]
fn explain_reads_the_app_map_next_to_or_above_the_data_directory() {
    let dir = TestDir::new("explain-config");
    let data = dir.join("data");
    std::fs::create_dir_all(&data).expect("data dir");
    let db = data.join("perfy.db");
    assert_eq!(
        crate::query::explain_config(&db),
        (ClassifierConfig::default(), None)
    );
    std::fs::write(
        dir.join("config.toml"),
        "config_version = 1\n[analytics]\ngame = [\"above.exe\"]\n",
    )
    .expect("write");
    assert!(
        crate::query::explain_config(&db)
            .0
            .mapped("above")
            .is_some()
    );
    std::fs::write(
        data.join("config.toml"),
        "config_version = 1\n[analytics]\ngame = [\"next.exe\"]\n",
    )
    .expect("write");
    let (cfg, note) = crate::query::explain_config(&db);
    assert!(cfg.mapped("next").is_some() && cfg.mapped("above").is_none() && note.is_none());
    std::fs::write(
        data.join("config.toml"),
        "config_version = 1\n[analytics]\ngame = [\"a/b\"]\n",
    )
    .expect("write");
    let (cfg, note) = crate::query::explain_config(&db);
    assert_eq!(cfg, ClassifierConfig::default());
    assert!(note.is_some_and(|n| n.contains("compiled defaults")));
}

/// A launcher without PresentMon: the supervisor records its target and starts nothing.
struct NoPresentMon;

impl perfy_collect::frametiming::child::Launcher for NoPresentMon {
    fn session(&self) -> &str {
        "perfy-test-no-presentmon"
    }

    fn launch(
        &mut self,
        _pid: u32,
    ) -> Result<
        perfy_collect::frametiming::child::Child,
        perfy_collect::frametiming::child::LaunchError,
    > {
        Err(perfy_collect::frametiming::child::LaunchError::NotInstalled)
    }
}

/// A check that passes every target (these tests name processes that do not run).
struct AnyTarget;

impl perfy_collect::frametiming::check::TargetCheck for AnyTarget {
    fn check(&mut self, _: &Target) -> Result<(), perfy_collect::frametiming::check::CheckError> {
        Ok(())
    }
}

/// SG4-F02: once the target's PID shows another CreateTime in the process snapshot (the game exited and a
/// service of session 0, or a process of another session, got its PID), the sink drops the target at once,
/// without the five-second tail of the debounce, and never hands the new process to the capture.
#[test]
fn a_reused_pid_of_session_0_or_another_session_drops_the_target_at_once() {
    type Proc<'a> = (u32, &'a str, f64, f64, f64);
    let game: [Proc; 2] = [
        (4242, "Game.exe", 1.2, 0.62, 0.0),
        (100, "explorer.exe", 0.05, 0.0, 0.0),
    ];
    let desktop: [Proc; 1] = [(100, "explorer.exe", 0.05, 0.0, 0.0)];
    let game_ct = 133_000_000_000_000_000 + 4242;
    for (reused_session, image) in [(0u32, "svchost.exe"), (2, "Game.exe")] {
        let mut h = Harness::new(&format!("analytics-reused-{reused_session}"), true);
        let timing = Arc::new(
            FrameTiming::start(
                Box::new(NoPresentMon),
                Box::new(AnyTarget),
                perfy_collect::frametiming::supervisor::Limits::default(),
            )
            .expect("supervisor"),
        );
        h.online().frames = Some((Arc::clone(&timing), Targeting::new()));
        h.online().foreground = Some(Arc::new(move || Some(report(4242, game_ct, "Game.exe"))));
        for t in 0..3 {
            h.feed(&scenario_second(t, &game, 4242, 0.15, (0.7, 0.0), false));
        }
        assert_eq!(
            timing.target().map(|t| (t.pid, t.create_time)),
            Some((4242, game_ct)),
            "the game is the target"
        );
        h.feed_with(
            &scenario_second(3, &desktop, 100, 0.05, (0.0, 0.0), false),
            |tick| {
                tick.rows
                    .push(row_in(reused_session, 4242, game_ct + 1, image))
            },
        );
        assert_eq!(
            timing.target(),
            None,
            "PID reused in session {reused_session}"
        );
        h.stop();
    }
}

/// A launcher whose child is System32's `PING.EXE` (Microsoft-signed, so it runs under the child's policy) for
/// two minutes: a real child for the supervisor to stop and note, without PresentMon.
struct Pinging(String);

impl Pinging {
    fn boxed() -> Box<Pinging> {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("clock")
            .as_nanos();
        Box::new(Pinging(format!(
            "perfy-test-{}-{nanos:x}",
            std::process::id()
        )))
    }
}

impl perfy_collect::frametiming::child::Launcher for Pinging {
    fn session(&self) -> &str {
        &self.0
    }

    fn launch(
        &mut self,
        _pid: u32,
    ) -> Result<
        perfy_collect::frametiming::child::Child,
        perfy_collect::frametiming::child::LaunchError,
    > {
        use perfy_collect::frametiming::child::{self, LaunchError};
        let me = perfy_win::token::process_user_sid().map_err(LaunchError::Spawn)?;
        let root = perfy_win::oscheck::system_root().map_err(LaunchError::Spawn)?;
        child::spawn_unverified_for_tests(
            &format!("{root}\\System32\\PING.EXE"),
            &["-n".to_owned(), "120".to_owned(), "127.0.0.1".to_owned()],
            &format!("{root}\\System32"),
            &child::environment().map_err(LaunchError::Spawn)?,
            child::mitigation_policy(),
            &format!("O:{me}D:P(A;;FA;;;{me})"),
        )
        .map_err(LaunchError::Spawn)
    }
}

/// Waits up to 10 s for `f` on the capture's reports.
fn wait_report(t: &FrameTiming, mut f: impl FnMut(&Report) -> bool) -> Report {
    let end = std::time::Instant::now() + Duration::from_secs(10);
    loop {
        let r = t.take();
        if f(&r) || std::time::Instant::now() > end {
            return r;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// The texts of the capture's notes that contain `what`.
fn note_texts(t: &FrameTiming, what: &str) -> Vec<String> {
    t.take_notes()
        .into_iter()
        .map(|n| match n {
            Note::Info(text) | Note::Problem(text) => text,
        })
        .filter(|text| text.contains(what))
        .collect()
}

/// The hold (2026-10-09; BC-295): the upgrade of that day restarted the capture of a game in front, likely when
/// its 3D use fell below 30 % while it loaded. A running target now stays while the same process is the
/// foreground, whatever its 3D use: 30 s at 0 % keep exactly one child. Once it leaves the foreground the child
/// stops after 5 s, with the reason; the rule starts the next capture as before, and the restart names the stop.
#[test]
fn a_running_target_is_held_while_in_front_and_dropped_5_s_after_it_leaves_the_foreground() {
    type Proc<'a> = (u32, &'a str, f64, f64, f64);
    let playing: [Proc; 2] = [
        (4242, "Game.exe", 1.2, 0.62, 0.0),
        (100, "explorer.exe", 0.05, 0.0, 0.0),
    ];
    let loading: [Proc; 2] = [
        (4242, "Game.exe", 1.2, 0.0, 0.0),
        (100, "explorer.exe", 0.05, 0.0, 0.0),
    ];
    let game_ct = 133_000_000_000_000_000 + 4242;
    let mut h = Harness::new("analytics-target-held", true);
    let timing = Arc::new(
        FrameTiming::start(
            Pinging::boxed(),
            Box::new(AnyTarget),
            perfy_collect::frametiming::supervisor::Limits::default(),
        )
        .expect("supervisor"),
    );
    h.online().frames = Some((Arc::clone(&timing), Targeting::new()));
    // The agent's session for the session check (the stored foreground is the scenario's).
    h.online().foreground = Some(Arc::new(move || Some(report(4242, game_ct, "Game.exe"))));
    let mut t = 0;
    let mut feed = |h: &mut Harness, procs: &[Proc], fg: u32, seconds: i64| {
        for _ in 0..seconds {
            h.feed(&scenario_second(t, procs, fg, 0.15, (0.7, 0.0), false));
            t += 1;
        }
    };
    feed(&mut h, &playing, 4242, 2);
    let r = wait_report(&timing, |r| r.running);
    let first = r.child_pid.expect("a child for the game");
    // 30 s of a loading screen in front: held.
    feed(&mut h, &loading, 4242, 30);
    std::thread::sleep(Duration::from_millis(300));
    let r = timing.take();
    assert_eq!(
        (r.running, r.child_pid, r.totals.starts),
        (true, Some(first), 1),
        "{r:?}"
    );
    // The desktop in front: kept for 4 s (the debounce's tail), dropped at the fifth.
    feed(&mut h, &loading, 100, 4);
    std::thread::sleep(Duration::from_millis(300));
    assert!(timing.take().running, "kept for 4 s");
    feed(&mut h, &loading, 100, 1);
    let r = wait_report(&timing, |r| !r.running);
    assert!(!r.running, "{r:?}");
    let reason = "no target is named: it left the foreground for 5 s: the foreground is explorer.exe (PID 100) (5 s)";
    let notes = note_texts(
        &timing,
        &format!("PresentMon child PID {first} for PID 4242"),
    );
    assert!(
        matches!(notes.as_slice(), [text] if text.ends_with(reason)),
        "{notes:?}"
    );
    // Back in front at 0 % 3D: the start rule is unchanged, nothing starts.
    feed(&mut h, &loading, 4242, 3);
    std::thread::sleep(Duration::from_millis(300));
    assert!(!timing.take().running, "the hold never starts a capture");
    feed(&mut h, &playing, 4242, 2);
    let r = wait_report(&timing, |r| r.child_pid.is_some_and(|p| p != first));
    let second = r.child_pid.expect("a new child");
    let notes = note_texts(&timing, &format!("PresentMon child PID {second} started"));
    assert!(
        matches!(notes.as_slice(), [text]
            if text.ends_with(&format!("; restarted for the same target: child PID {first} stopped: {reason}"))),
        "{notes:?}"
    );
    h.stop();
    let r = wait_report(&timing, |r| !r.running);
    assert!(!r.running, "{r:?}");
    let notes = note_texts(
        &timing,
        &format!("PresentMon child PID {second} for PID 4242"),
    );
    assert!(
        matches!(notes.as_slice(), [text] if text.ends_with(" s: no target is named: the online classifier stops")),
        "{notes:?}"
    );
}

type HoldProc<'a> = (u32, &'a str, f64, f64, f64);
const HELD_CT: i64 = 133_000_000_000_000_000 + 4242;
/// A game that just started its capture, then sits on a loading screen in front.
const PLAYING: [HoldProc; 2] = [
    (4242, "Game.exe", 1.2, 0.62, 0.0),
    (100, "explorer.exe", 0.05, 0.0, 0.0),
];
const LOADING: [HoldProc; 2] = [
    (4242, "Game.exe", 1.2, 0.0, 0.0),
    (100, "explorer.exe", 0.05, 0.0, 0.0),
];

/// A harness whose agent reports PID 4242 as its foreground, from the session in `agent`, with the game's
/// capture started and then held for 10 s of a loading screen in front (0 % 3D). Returns the next second.
fn held_game(name: &str, agent: &Arc<AtomicU32>) -> (Harness, Arc<FrameTiming>, i64) {
    let mut h = Harness::new(name, true);
    let timing = Arc::new(
        FrameTiming::start(
            Box::new(NoPresentMon),
            Box::new(AnyTarget),
            perfy_collect::frametiming::supervisor::Limits::default(),
        )
        .expect("supervisor"),
    );
    h.online().frames = Some((Arc::clone(&timing), Targeting::new()));
    let source = Arc::clone(agent);
    h.online().foreground = Some(Arc::new(move || {
        Some(crate::agent_hub::ForegroundReport {
            session: source.load(AtomicOrdering::Acquire),
            ..report(4242, HELD_CT, "Game.exe")
        })
    }));
    let mut t = 0;
    for _ in 0..3 {
        h.feed(&scenario_second(t, &PLAYING, 4242, 0.15, (0.7, 0.0), false));
        t += 1;
    }
    for _ in 0..10 {
        h.feed(&scenario_second(t, &LOADING, 4242, 0.15, (0.0, 0.0), false));
        t += 1;
    }
    assert_eq!(
        timing.target().map(|t| (t.pid, t.create_time, t.session)),
        Some((4242, HELD_CT, 1)),
        "held through the loading screen"
    );
    (h, timing, t)
}

/// GAME-FOCUS (next step 29): the game on one screen and Perfy's window in front on another. The held capture stays
/// while Perfy's own window is the foreground and the game keeps presenting (2 min here); another app in front, or
/// Perfy in front without the game's frames, ends it after the 5 s tail as before.
#[test]
fn a_held_target_stays_while_perfy_is_in_front_and_the_game_presents() {
    const BEHIND: [HoldProc; 3] = [
        (4242, "Game.exe", 1.2, 0.62, 0.0),
        (300, "perfy.exe", 0.05, 0.02, 0.0),
        (100, "explorer.exe", 0.05, 0.0, 0.0),
    ];
    let behind = |t: i64, fg: u32, frames: bool| {
        let mut i = scenario_second(t, &BEHIND, fg, 0.15, (0.7, 0.0), false);
        if frames {
            let game = i
                .processes
                .as_deref()
                .and_then(|ps| ps.iter().find(|p| p.key.pid == 4242))
                .map(|p| p.key)
                .expect("the game's row");
            i.frames = Some(perfy_analyze::signals::FrameSignals {
                process: game,
                fps: Some(60.0),
                frame_ms: Some(16.7),
                frame_p99_ms: Some(18.0),
                cpu_busy_ms: Some(6.0),
                gpu_busy_ms: Some(10.0),
                cpu_wait_ms: Some(0.5),
                sync_interval: Some(0),
                present_mode: None,
                dropped: None,
            });
        }
        i
    };
    for (case, fg, frames) in [
        ("perfy", 300, true),
        ("explorer", 100, true),
        ("silent", 300, false),
    ] {
        let agent = Arc::new(AtomicU32::new(1));
        let (mut h, timing, mut t) = held_game(&format!("analytics-focus-{case}"), &agent);
        let seconds = if case == "perfy" { 120 } else { 4 };
        for _ in 0..seconds {
            h.feed(&behind(t, fg, frames));
            t += 1;
        }
        assert_eq!(
            timing.target().map(|t| t.pid),
            Some(4242),
            "{case}: held for {seconds} s"
        );
        if case != "perfy" {
            h.feed(&behind(t, fg, frames));
            assert_eq!(timing.target(), None, "{case}: dropped at the fifth second");
        }
        h.stop();
    }
}

/// R17-F02 (DEC-117, TM-81): a held target stays only while it passes the session check. When the agent that
/// reports the foreground is of another session (a user switch), or the target's row is no longer of the
/// agent's session, the capture is dropped in that second, not after the 5 s tail of a target that left the
/// foreground: the collector never captures a process outside the reporting agent's session.
#[test]
fn a_held_target_is_dropped_at_once_when_the_agents_session_changes_or_its_check_fails() {
    for case in ["agent-session", "row-session"] {
        let agent = Arc::new(AtomicU32::new(1));
        let (mut h, timing, t) = held_game(&format!("analytics-held-{case}"), &agent);
        let second = scenario_second(t, &LOADING, 4242, 0.15, (0.0, 0.0), false);
        if case == "agent-session" {
            agent.store(2, AtomicOrdering::Release);
            h.feed(&second);
        } else {
            h.feed_with(&second, |tick| {
                for r in tick.rows.iter_mut().filter(|r| r.pid == 4242) {
                    r.session = Some(2);
                }
            });
        }
        assert_eq!(timing.target(), None, "{case}: dropped in the same second");
        h.stop();
    }
}

/// R17-F02 (DEC-117, SG4-F02): a held target whose PID shows another CreateTime in the second's rows (the game
/// exited and a service got its PID, while the agent still reports the old instance) is dropped in that second,
/// not after the 5 s tail, and the new process is never handed to the capture.
#[test]
fn a_held_target_whose_pid_is_reused_is_dropped_at_once() {
    let agent = Arc::new(AtomicU32::new(1));
    let (mut h, timing, t) = held_game("analytics-held-reused", &agent);
    h.feed_with(
        &scenario_second(t, &LOADING, 4242, 0.15, (0.0, 0.0), false),
        |tick| {
            for r in tick.rows.iter_mut().filter(|r| r.pid == 4242) {
                r.create_time = HELD_CT + 1;
                r.image = Arc::from("svchost.exe");
                r.session = Some(0);
            }
        },
    );
    assert_eq!(timing.target(), None, "dropped in the same second");
    h.stop();
}

/// SG4-F07: a withheld frame target is logged (the first, then every 1000th; image names only) and both
/// refusal counters reach the stop line of the online classifier.
#[test]
fn a_refused_target_is_logged_and_counted_in_the_stop_line() {
    type Proc<'a> = (u32, &'a str, f64, f64, f64);
    let game: [Proc; 2] = [
        (4242, "Game.exe", 1.2, 0.62, 0.0),
        (100, "explorer.exe", 0.05, 0.0, 0.0),
    ];
    let mut h = Harness::new("analytics-refusal-log", true);
    let memory = perfy_model::log::Memory::default();
    let log = crate::logging::null();
    log.set_level(perfy_model::log::Level::Debug);
    log.add_target(
        Box::new(memory.clone()),
        perfy_model::log::Level::Debug,
        false,
    );
    h.online().log = Arc::clone(&log);
    let timing = Arc::new(
        FrameTiming::start(
            Box::new(NoPresentMon),
            Box::new(AnyTarget),
            perfy_collect::frametiming::supervisor::Limits::default(),
        )
        .expect("supervisor"),
    );
    h.online().frames = Some((Arc::clone(&timing), Targeting::new()));
    // The stored foreground of these seconds is the game (session 1, as the synthetic rows are); the agent the
    // sink asks for the target's session is of session 2 (a tampered hub), so every candidate is withheld.
    h.online().foreground = Some(Arc::new(|| {
        Some(crate::agent_hub::ForegroundReport {
            session: 2,
            ..report(4242, 133_000_000_000_000_000 + 4242, "Game.exe")
        })
    }));
    for t in 0..3 {
        h.feed(&scenario_second(t, &game, 4242, 0.15, (0.7, 0.0), false));
    }
    h.stop();
    let lines = memory.lines().join("\n");
    assert_eq!(timing.target(), None);
    assert!(
        lines.contains("frame target refused") && lines.contains("Game.exe is in session 1"),
        "{lines}"
    );
    assert_eq!(
        lines.matches("frame target refused").count(),
        1,
        "logged once, then every 1000th: {lines}"
    );
    assert!(
        lines.contains("refused: 0 foreground report(s), 3 frame target(s)"),
        "{lines}"
    );
}

/// SG4-F13: `[vendors] presentmon = "off"` applied by a reload stops naming targets from the next second (the
/// capture stops), and turning it on again needs the full debounce.
#[test]
fn the_presentmon_switch_applies_from_the_next_second() {
    type Proc<'a> = (u32, &'a str, f64, f64, f64);
    let game: [Proc; 2] = [
        (4242, "Game.exe", 1.2, 0.62, 0.0),
        (100, "explorer.exe", 0.05, 0.0, 0.0),
    ];
    let mut h = Harness::new("analytics-presentmon-switch", true);
    let timing = Arc::new(
        FrameTiming::start(
            Box::new(NoPresentMon),
            Box::new(AnyTarget),
            perfy_collect::frametiming::supervisor::Limits::default(),
        )
        .expect("supervisor"),
    );
    h.online().frames = Some((Arc::clone(&timing), Targeting::new()));
    h.online().foreground = Some(Arc::new(|| {
        Some(report(4242, 133_000_000_000_000_000 + 4242, "Game.exe"))
    }));
    let switch = Arc::clone(&h.online().frames_on);
    let mut targets = Vec::new();
    for t in 0..9 {
        match t {
            3 => switch.store(false, Ordering::Release),
            5 => switch.store(true, Ordering::Release),
            _ => {}
        }
        h.feed(&scenario_second(t, &game, 4242, 0.15, (0.7, 0.0), false));
        targets.push(timing.target().map(|t| t.pid));
    }
    h.stop();
    assert_eq!(
        targets,
        [
            None,
            Some(4242),
            Some(4242),
            None,
            None,
            None,
            Some(4242),
            Some(4242),
            Some(4242)
        ],
        "off at second 3, on again at second 5 with a 2 s debounce"
    );
}

/// M8.19, the capture side: the sink hands the capture a game of the reporting agent's session; when the
/// agent's session is another one, the same game is never handed over (and the refusal is counted).
#[test]
fn the_capture_gets_only_a_target_of_the_agents_session() {
    type Proc<'a> = (u32, &'a str, f64, f64, f64);
    let game: [Proc; 2] = [
        (4242, "Game.exe", 1.2, 0.62, 0.0),
        (100, "explorer.exe", 0.05, 0.0, 0.0),
    ];
    for (agent_session, named) in [(1u32, true), (2, false)] {
        let mut h = Harness::new(&format!("analytics-capture-{agent_session}"), true);
        let timing = Arc::new(
            FrameTiming::start(
                Box::new(NoPresentMon),
                Box::new(AnyTarget),
                perfy_collect::frametiming::supervisor::Limits::default(),
            )
            .expect("supervisor"),
        );
        h.online().frames = Some((Arc::clone(&timing), Targeting::new()));
        h.online().foreground = Some(Arc::new(move || {
            Some(crate::agent_hub::ForegroundReport {
                session: agent_session,
                ..report(4242, 133_000_000_000_000_000 + 4242, "Game.exe")
            })
        }));
        for t in 0..5 {
            h.feed(&scenario_second(t, &game, 4242, 0.15, (0.7, 0.0), false));
        }
        let expected = named.then_some(Target {
            pid: 4242,
            create_time: 133_000_000_000_000_000 + 4242,
            session: agent_session,
        });
        assert_eq!(
            timing.target(),
            expected,
            "agent of session {agent_session}"
        );
        let refused = h
            .online()
            .counters
            .targets_refused
            .load(std::sync::atomic::Ordering::Relaxed);
        assert_eq!(refused > 0, !named, "agent of session {agent_session}");
        h.stop();
    }
}

/// DEC-125 (BC-550): the classifier is never given an IMPLAUSIBLE reading; the value stays in the frame for
/// the store and the live ring.
#[test]
fn the_classifier_inputs_leave_implausible_samples_out() {
    let mut h = Harness::new("analytics-implausible", true);
    let frame = GroupFrame {
        group: G1,
        tick: Timestamp::from_secs(T0),
        samples: h
            .ids
            .values()
            .map(|id| {
                (
                    *id,
                    Sample {
                        value: Some(0.5),
                        flags: SampleFlags::IMPLAUSIBLE,
                    },
                )
            })
            .collect(),
    };
    let values = h.online().live_values(&frame);
    assert_eq!(values.len(), h.ids.len());
    assert!(values.iter().all(|(_, v, _)| v.is_none()));
    h.stop();
}

/// Item 309 (M1, DEC-223): the analysed group's inputs leave out the samples that have neither a value nor a flag
/// (a second without a sample of the series, as the store keeps it and as `recompute` reads it), so the mapper holds
/// a written-once series through them; a sample without a value but with a flag (STALE) stays, and ends the hold.
#[test]
fn the_analysed_inputs_leave_out_the_seconds_without_a_sample() {
    let mut h = Harness::new("analytics-no-sample", true);
    let ids: Vec<SeriesId> = h.ids.values().copied().take(3).collect();
    let sample = |value: Option<f64>, flags| Sample { value, flags };
    let frame = GroupFrame {
        group: G1,
        tick: Timestamp::from_secs(T0),
        samples: vec![
            (ids[0], sample(Some(0.5), SampleFlags::NONE)),
            (ids[1], sample(None, SampleFlags::NONE)),
            (ids[2], sample(None, SampleFlags::STALE)),
        ],
    };
    let kept: Vec<SeriesId> = h
        .online()
        .analysed_values(&frame)
        .iter()
        .map(|(id, _, _)| *id)
        .collect();
    assert_eq!(kept, [ids[0], ids[2]]);
    assert_eq!(
        h.online().live_values(&frame).len(),
        3,
        "the slow path keeps all"
    );
    h.stop();
}

/// AGENTS.md §15: a classifier panic while handling one message is contained (counted as an error and logged);
/// the seconds that follow are still labelled and stored.
#[test]
fn a_classifier_panic_is_contained_and_the_following_seconds_are_labelled() {
    let mut h = Harness::new("analytics-panic", true);
    for t in 0..10 {
        h.feed(&second(t, 60));
    }
    h.inject_panic();
    for t in 10..20 {
        h.feed(&second(t, 60));
    }
    h.stop();
    let view = StoreView::open(&h.dir.join("perfy.db")).expect("view");
    let stored = stored_labels(
        &view,
        Timestamp::from_secs(T0),
        Timestamp::from_secs(T0 + 20),
    );
    assert_eq!(
        (stored.len(), h.counters().errors.load(Ordering::Relaxed)),
        (20, 1),
        "every second labelled; the panic counted once"
    );
}

/// 322 (BC-3029): after a panic caught by the worker, the classifier settles its waiting seconds with the samples
/// that exist and starts again, as after a gap: the stored labels are those of an engine finished at the panic.
/// Second 9 is the first busy one: settled across the panic it would be LIMITED (its window holds 10 and 11).
#[test]
fn after_a_caught_panic_the_classifier_settles_and_starts_again() {
    let mut h = Harness::new("analytics-panic-restart", true);
    for t in 0..10 {
        h.feed(&second(t, 9));
    }
    h.inject_panic();
    for t in 10..20 {
        h.feed(&second(t, 9));
    }
    h.stop();
    let view = StoreView::open(&h.dir.join("perfy.db")).expect("view");
    let stored = stored_labels(
        &view,
        Timestamp::from_secs(T0),
        Timestamp::from_secs(T0 + 20),
    );
    let mut engine = LabelEngine::new(
        h.mapper.layout().clone(),
        MachineFacts::from_items(&synth::reference_facts()),
        ClassifierConfig::default(),
    );
    let mut settled = Vec::new();
    for (k, input) in h.expected.iter().enumerate() {
        if k == 10 {
            engine.finish(&mut settled);
        }
        engine.push(input.clone(), &mut settled);
    }
    engine.finish(&mut settled);
    let expected: Vec<StoredLabel> = settled
        .iter()
        .map(|s| quantized(&s.label, engine.bound()))
        .collect();
    assert_eq!(stored, expected);
}

/// 322 (second review L1, BC-3029): a second that settles labels (here at a gap, second 12 after 9) and whose
/// handling then panics loses none of them: the worker keeps them until they are written, and its restart
/// writes them.
#[test]
fn labels_settled_before_a_panic_are_written_by_the_restart() {
    let mut h = Harness::new("analytics-panic-settled", true);
    for t in 0..10 {
        h.feed(&second(t, 9));
    }
    h.panic_after_push(second(12, 9));
    for t in 13..16 {
        h.feed(&second(t, 9));
    }
    h.stop();
    let view = StoreView::open(&h.dir.join("perfy.db")).expect("view");
    let from = Timestamp::from_secs(T0);
    let ticks: Vec<i64> = stored_labels(&view, from, Timestamp::from_secs(T0 + 16))
        .iter()
        .map(|l| l.t.micros_since(from) / 1_000_000)
        .collect();
    assert_eq!(ticks, [0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 12, 13, 14, 15]);
}

/// A second of a GPU-bound game at the board power limit: the dGPU 98 % busy in 3D, 217.5 W of a 220 W limit and a
/// 70 °C hotspot (the agent's readings), the game in front with frames.
pub(crate) fn at_power_limit(t: i64) -> SecondInput {
    let mut i = scenario_second(
        t,
        &[(4242, "game.exe", 0.3, 0.97, 0.0)],
        4242,
        0.3,
        (0.98, 0.0),
        true,
    );
    if let Some(g) = i.gpus.first_mut() {
        g.board_power_w = Some(217.5);
        g.power_cap_w = Some(220.0);
        g.hotspot_c = Some(70.0);
        g.hotspot_limit_c = Some(110.0);
    }
    i
}

/// The seconds of `[from, to)` whose stored tags hold `power`.
fn power_tagged(h: &Harness, from: i64, to: i64) -> Vec<bool> {
    let view = StoreView::open(&h.dir.join("perfy.db")).expect("view");
    stored_labels(
        &view,
        Timestamp::from_secs(T0 + from),
        Timestamp::from_secs(T0 + to),
    )
    .iter()
    .map(|s| s.tags.contains(perfy_analyze::label::Tag::Power))
    .collect()
}

/// Regression (LE-02, BC-2681): the agent's GPU series register after the online classifier started (on the
/// installed service the agent connects minutes after it): once the runtime registers them through the sink they
/// are bound, so a game at the board power limit stores the `power` tag of #79. Before the fix the binding of the
/// start dropped them, and no stored label had the tag. N4-COL-03: the harness registers them through the host's
/// `runtime::Sink` (`FrameSink::register_series`), so the test also fails when the sink does not tell the online
/// classifier, which was the bug on the service. An agent that disconnects leaves the labels without its
/// readings (no panic, no error); one that comes back with the same declaration needs no new binding, and a
/// declaration with more series (ADL after ADLX) binds again.
#[test]
fn series_registered_after_the_start_reach_the_online_classifier() {
    let mut h = Harness::late("analytics-late", &["adlx", "adl"]);
    for t in 0..60 {
        h.feed(&at_power_limit(t));
    }
    h.register_late(&["adlx"]);
    for t in 60..180 {
        h.feed(&at_power_limit(t));
    }
    h.mute(&["adlx", "adl"]);
    for t in 180..200 {
        h.feed(&at_power_limit(t));
    }
    h.mute(&[]);
    for t in 200..240 {
        h.feed(&at_power_limit(t));
    }
    let rebinds = h.counters().rebinds.load(Ordering::Relaxed);
    h.register_late(&["adl"]);
    for t in 240..260 {
        h.feed(&at_power_limit(t));
    }
    h.stop();
    let counters = h.counters();
    assert_eq!(
        (
            rebinds,
            counters.rebinds.load(Ordering::Relaxed),
            counters.errors.load(Ordering::Relaxed),
            counters.dropped.load(Ordering::Relaxed)
        ),
        (1, 2, 0, 0),
        "one binding for ADLX, one for ADL; no error, no dropped second"
    );
    let power = power_tagged(&h, 0, 260);
    assert_eq!(power.len(), 260, "every second stored");
    let run = |from: usize, to: usize| power.get(from..to).expect("range").to_vec();
    assert!(
        run(0, 60).iter().all(|p| !p),
        "no board power before the agent's series: {power:?}"
    );
    assert!(
        run(60, 180).iter().all(|p| *p),
        "bound from the next second: {power:?}"
    );
    assert!(
        run(180, 200).iter().all(|p| !p),
        "the agent disconnected: {power:?}"
    );
    assert!(
        run(200, 260).iter().all(|p| *p),
        "back with the same series, then ADL bound too: {power:?}"
    );
    // The open session goes on across the bindings: one GAME session.
    let view = StoreView::open(&h.dir.join("perfy.db")).expect("view");
    let sessions = view
        .sessions(Timestamp::from_secs(T0), Timestamp::from_secs(T0 + 260))
        .expect("sessions");
    let workloads: Vec<u8> = sessions.rows.iter().map(|s| s.workload).collect();
    assert_eq!(
        workloads,
        [perfy_analyze::workload::Workload::Game.code()],
        "{workloads:?}"
    );
    // GAME-TARGET (274): the stored session names the process the GAME label was about.
    let games: Vec<Option<&str>> = sessions.rows.iter().map(|s| s.game.as_deref()).collect();
    assert_eq!(games, [Some("game.exe")]);
}

/// GAME-TARGET (274): the stored game is an image name made display-safe and bounded, so a process name with control
/// characters or of any length still gives a row the store accepts; an empty name gives no game.
#[test]
fn the_stored_game_is_display_safe_and_bounded() {
    let session = |game: &str| perfy_analyze::session::Session {
        workload: Workload::Game,
        start: Timestamp::from_secs(T0),
        end: Timestamp::from_secs(T0 + 120),
        seconds: 120,
        states: Vec::new(),
        limiters: Vec::new(),
        peaks: Vec::new(),
        means: Vec::new(),
        top: Vec::new(),
        fps_p50: None,
        fps_p1: None,
        game: Some(game.to_owned()),
        fps_capped: None,
    };
    let layout = Layout::new(std::iter::empty::<(SeriesId, &SeriesKey)>());
    let long = format!("{}.exe", "g".repeat(100_000));
    for raw in ["game.exe", "bad\u{1b}[2Jname.exe", long.as_str()] {
        let row = session_row(&session(raw), &layout);
        assert!(row.valid(), "{raw:.40}");
        let game = row.game.unwrap_or_default();
        assert!(
            !game.is_empty()
                && game.len() <= perfy_model::sanitize::MAX_NAME
                && !game.chars().any(char::is_control),
            "{game:?}"
        );
    }
    assert_eq!(session_row(&session(""), &layout).game, None);
    // D-15: the frame rate of the CAPPED seconds is stored with the session, a count of 0 included.
    for (seconds, p50) in [(40, Some(60.0)), (0, None)] {
        let s = perfy_analyze::session::Session {
            fps_capped: Some(perfy_analyze::session::CappedFps { seconds, p50 }),
            ..session("game.exe")
        };
        let row = session_row(&s, &layout);
        assert!(row.valid());
        assert_eq!(
            row.fps_capped,
            Some(perfy_store::labels::CappedFps { seconds, p50 })
        );
    }
}

/// The key of `metric` on `entity` with the source the reference machine stores it from.
fn reference_key(metric: &str, entity: EntityKey) -> SeriesKey {
    let d = synth::reference_series()
        .into_iter()
        .find(|d| d.key.metric.as_str() == metric)
        .expect("a reference series");
    SeriesKey { entity, ..d.key }
}

/// [`extended_layout`] with the series of `keys` absent from `start` as the late ones.
fn extend(
    current: &Layout,
    start: &HashMap<SeriesId, SeriesKey>,
    keys: &HashMap<SeriesId, SeriesKey>,
) -> Extension {
    let late: HashSet<SeriesId> = keys
        .keys()
        .filter(|id| !start.contains_key(id))
        .copied()
        .collect();
    extended_layout(current, keys, &late)
}

/// N4-COL-06 (BC-2681): a binding after a late GPU series names no entity of the start as held out (the second
/// package was named, with a wrong cause). Since #184 the layout of the start reads every CPU package: a late series
/// of the second package takes that package's index, and only a package not bound at the start is named.
#[test]
fn a_binding_names_no_entity_of_the_start_as_held_out() {
    let gpu = synth::gpu_entities();
    let mut keys: HashMap<SeriesId, SeriesKey> = HashMap::new();
    keys.insert(
        SeriesId(1),
        reference_key("cpu.tctl", EntityKey::cpu_package(0)),
    );
    keys.insert(
        SeriesId(2),
        reference_key("cpu.tctl", EntityKey::cpu_package(1)),
    );
    keys.insert(SeriesId(3), reference_key("gpu.util.3d", gpu[0].clone()));
    let current = Layout::new(keys.iter().map(|(id, k)| (*id, k)));
    assert_eq!(
        current.package,
        Some(EntityKey::cpu_package(0)),
        "the lowest package"
    );
    let mut agent = keys.clone();
    agent.insert(
        SeriesId(4),
        reference_key("gpu.power.board", gpu[0].clone()),
    );
    let ext = extend(&current, &keys, &agent);
    assert!(ext.held_out.is_empty(), "{ext:?}");
    assert!(ext.layout.expect("a layout").reads(SeriesId(4)));
    // A late series of the second package, bound at the start, is read at its index (#184).
    let mut late_cpu = keys.clone();
    late_cpu.insert(
        SeriesId(5),
        reference_key("cpu.ppt", EntityKey::cpu_package(1)),
    );
    let ext = extend(&current, &keys, &late_cpu);
    assert!(ext.held_out.is_empty(), "{ext:?}");
    assert!(ext.layout.expect("a layout").reads(SeriesId(5)));
    // A late series of a package not bound at the start is still named.
    let mut third = keys.clone();
    third.insert(
        SeriesId(6),
        reference_key("cpu.ppt", EntityKey::cpu_package(2)),
    );
    let ext = extend(&current, &keys, &third);
    assert_eq!(
        ext.held_out.into_iter().collect::<Vec<_>>(),
        [EntityKey::cpu_package(2)]
    );
}

/// LE-02 (BC-2681): the extended layout binds a new series of a bound entity at that entity's index, appends a
/// device that ranks after every one of its kind, and leaves out a device that would rank before one already bound
/// and any new processor entity, so no instance index of the start moves. A new series that the classifier does
/// not read, or no new series at all, gives no layout.
#[test]
fn the_extended_layout_never_moves_an_instance_index() {
    let gpu = synth::gpu_entities();
    let [nvme, hdd] = synth::disk_entities();
    let mut next = 0u32;
    let mut add = |keys: &mut HashMap<SeriesId, SeriesKey>, metric: &str, e: &EntityKey| {
        next += 1;
        keys.insert(SeriesId(next), reference_key(metric, e.clone()));
        SeriesId(next)
    };
    let mut keys: HashMap<SeriesId, SeriesKey> = HashMap::new();
    for g in &gpu {
        add(&mut keys, "gpu.util.3d", g);
    }
    for d in [&nvme, &hdd] {
        add(&mut keys, "disk.busy", d);
    }
    add(&mut keys, "cpu.busy", &EntityKey::cpu_logical(0, 0, 0, 0));
    let current = Layout::new(keys.iter().map(|(id, k)| (*id, k)));
    assert!(
        extend(&current, &keys, &keys).layout.is_none(),
        "nothing new"
    );

    // The agent's board power of GPU 0: the same index.
    let mut agent = keys.clone();
    let power = add(&mut agent, "gpu.power.board", &gpu[0]);
    let ext = extend(&current, &keys, &agent);
    assert!(ext.held_out.is_empty(), "{ext:?}");
    let layout = ext.layout.expect("a layout");
    assert!(layout.reads(power));
    assert_eq!(layout.gpus, current.gpus);

    // A USB drive that ranks before the bound drives is left out; one that ranks after them takes index 2.
    let first = EntityKey::disk("0 USB stick", "7").expect("disk");
    let last = EntityKey::disk("Z USB stick", "8").expect("disk");
    let mut usb = keys.clone();
    add(&mut usb, "disk.busy", &first);
    let ext = extend(&current, &keys, &usb);
    assert!(ext.layout.is_none(), "only the left-out drive is new");
    assert_eq!(ext.held_out.into_iter().collect::<Vec<_>>(), [first]);
    let mut usb = keys.clone();
    let appended = add(&mut usb, "disk.busy", &last);
    let layout = extend(&current, &keys, &usb).layout.expect("a layout");
    assert!(layout.reads(appended));
    assert_eq!(layout.disks, [nvme, hdd, last]);

    // A new logical processor is left out; a series the classifier does not read changes nothing.
    let mut cpu = keys.clone();
    add(&mut cpu, "cpu.busy", &EntityKey::cpu_logical(0, 0, 0, 1));
    let ext = extend(&current, &keys, &cpu);
    assert!(ext.layout.is_none() && ext.held_out.len() == 1, "{ext:?}");
    let mut unread = keys.clone();
    unread.insert(
        SeriesId(999),
        metrics::desc("self.handles", EntityKey::system(), "collector")
            .expect("catalogued")
            .key,
    );
    let ext = extend(&current, &keys, &unread);
    assert!(ext.layout.is_none() && ext.held_out.is_empty(), "{ext:?}");
}

/// LV-SR-01: the classifier's rule for a second off the process rows' IDLE grid (`pipeline::judged`) uses the grid
/// the store thins on.
#[test]
fn the_classifier_and_the_store_share_the_process_idle_grid() {
    assert_eq!(
        perfy_analyze::pipeline::PROCESS_IDLE_GRID_US,
        procs::IDLE_GRID_US
    );
}

/// LV-SR-07: the stop line counts the label frames of seconds without a label (the idle gate could not judge them),
/// so a lasting unjudged condition shows in the log, not only as gaps in Timeline.
#[test]
fn the_stop_line_counts_the_seconds_without_a_label() {
    let mut h = Harness::new("analytics-unlabelled", true);
    let memory = perfy_model::log::Memory::default();
    let log = crate::logging::null();
    log.set_level(perfy_model::log::Level::Info);
    log.add_target(
        Box::new(memory.clone()),
        perfy_model::log::Level::Info,
        false,
    );
    h.online().log = Arc::clone(&log);
    for t in 0..6 {
        let s = second(t, 60);
        if t == 3 || t == 4 {
            h.feed(&SecondInput::empty(s.t));
        } else {
            h.feed(&s);
        }
    }
    h.stop();
    assert_eq!(h.counters().unlabelled.load(Ordering::Relaxed), 2);
    let lines = memory.lines().join("\n");
    assert!(
        lines.contains("6 label frame(s) written (2 without a label)"),
        "{lines}"
    );
}

/// EXPORT-PRIVACY (BC-19): the held-out warning named an interface by the first group of its GUID, a stable
/// per-machine token, in the collector log. It names the kind alone; a disk keeps its model, never its serial.
#[test]
fn the_held_out_warning_names_no_part_of_an_interface_guid_or_disk_serial() {
    let net = EntityKey::net("{9f8e7d6c-5b4a-4321-8fed-cba987654321}").expect("net");
    assert_eq!(held_out_text(&net), "net");
    let disk = EntityKey::disk("Example SSD", "SERIAL0042").expect("disk");
    assert_eq!(held_out_text(&disk), "disk Example SSD");
    assert_eq!(held_out_text(&EntityKey::memory()), "mem");
}

/// BC-3334 (item 560): every store writer of perfy-collector's tests commits without a flush ([`no_flush`] after it,
/// or a helper of its own under `tests/`) or says why it keeps `FULL`; a new test writer that forgets it fails here,
/// not only slowly.
#[test]
fn every_test_writer_commits_without_a_flush_or_says_why_not() {
    use perfy_testkit::sources::{flushing_store_writers, rust_files};
    let sources = rust_files(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")),
        &["src", "tests"],
    );
    assert!(
        sources.iter().any(|s| s.path == "src/analytics_tests.rs"),
        "the scan reads the crate's sources"
    );
    let found = flushing_store_writers(&sources, &["Writer::new", "Writer::resume"], &[]);
    assert_eq!(
        found,
        Vec::<String>::new(),
        "call no_flush after each writer below, or mark it `// keeps FULL: <reason>` on its line or the 3 lines above (docs/dev/testing.md section 4)"
    );
}
