//! ADVICE-BG measure (docs/dev/overhead.md): the Advice evaluation's part times on a 14-day store of a user who
//! games every evening and runs a local AI model every afternoon, with process rows each second, written directly
//! (no replay). N3C-F11: it also runs eight 20-minute all-core loads a day (CPU_ALL episodes, the package clock,
//! Tctl and cHTC each second, and the stored reference clock), so the cool-start read of X.cooling reads its 100
//! runs. The `slow_` test asserts that the evaluation ends within the background worker's 60 s deadline and prints
//! its parts; with `PERFY_ADVICE_MEASURE_DIR` set it keeps the store there, dated up to the current time, for a
//! release console host to measure (`<dir>\data` is the data directory).

use crate::advice_timing;
use perfy_analyze::label::State;
use perfy_analyze::synth;
use perfy_analyze::workload::Workload;
use perfy_collect::groups::LABEL_GROUP;
use perfy_model::frame::{GroupFrame, GroupId, Sample, SampleFlags};
use perfy_model::identity::EntityKey;
use perfy_model::inventory::Snapshot;
use perfy_model::metrics;
use perfy_model::process::{Activity, OtherBucket, ProcessRow, ProcessSection, ProcessTick};
use perfy_model::time::Timestamp;
use perfy_store::db::{Access, open};
use perfy_store::jobs::JobPolicy;
use perfy_store::labels::{EpisodeRow, SessionRow};
use perfy_store::view::StoreView;
use perfy_store::writer::{StagePolicy, Writer};
use std::path::Path;
use std::sync::Arc;

const DAY: i64 = 86_400;
const H: i64 = 3_600;
const GIB: u64 = 1 << 30;
/// Days of data.
const DAYS: i64 = 14;
/// Background processes of each second besides the game, the AI runtime and the browser.
const PROCS: u64 = 24;
/// The fixed end of the test's store (2026-10-14 00:00 UTC).
const END: i64 = 1_791_936_000;

/// The workload of second `t` (UTC): GAME 19:00-23:00, AI 14:00-16:00, OTHER otherwise.
fn workload_at(t: i64) -> Workload {
    match t.rem_euclid(DAY) / H {
        19..=22 => Workload::Game,
        14..=15 => Workload::Ai,
        _ => Workload::Other,
    }
}

/// N3C-F11: the all-core runs start at 5 past these hours (UTC), outside the AI and game hours, and last
/// [`RUN_SECONDS`]: 8 a day, 112 over the 14 days, more than the cool-start read's 100.
const RUN_HOURS: [i64; 8] = [0, 2, 4, 6, 8, 10, 12, 17];
const RUN_SECONDS: i64 = 1200;

/// The start (UTC seconds) of each all-core run of the day of `day` (its 00:00).
fn run_starts(day: i64) -> impl Iterator<Item = i64> {
    RUN_HOURS.iter().map(move |h| day + h * H + 300)
}

/// The seconds since its run's start when `t` is in an all-core run.
fn run_second(t: i64) -> Option<i64> {
    let day = t.div_euclid(DAY) * DAY;
    run_starts(day)
        .map(|s| t - s)
        .find(|k| (0..RUN_SECONDS).contains(k))
}

/// Writes the store into `data` (the data directory) ending at `now`; returns its view.
fn build(data: &Path, now: i64) -> StoreView {
    std::fs::create_dir_all(data).expect("data directory");
    let db = data.join(crate::datadir::DB_FILE);
    let conn = open(&db, Access::ReadWrite).expect("open");
    let policy = StagePolicy {
        interval_us: 600_000_000,
        max_pending_samples: 1 << 18,
        ..StagePolicy::default()
    };
    let mut w = Writer::new(conn, policy);
    let first = now - DAYS * DAY;
    let snapshot =
        Snapshot::new(Timestamp::from_secs(first), synth::reference_facts()).expect("snapshot");
    w.record_inventory(&snapshot).expect("inventory");
    let (g1, g2) = (crate::analytics::ANALYSED_GROUP, GroupId(2));
    w.register_group(g1, "fast", 1_000_000).expect("group");
    w.register_group(g2, "slow", 5_000_000).expect("group");
    let since = Timestamp::from_secs(first);
    let mut reg = |metric: &str, entity: EntityKey, source: &str, g: GroupId| {
        let d = metrics::desc(metric, entity, source).expect("series");
        w.register_series(&d, g, since).expect("register")
    };
    let gpu = EntityKey::gpu(r"PCI\VEN_1002&DEV_7550&SUBSYS_1&REV_C0\4&1&0&0").expect("gpu");
    let holders: Vec<_> = [
        "gpu.proc.first.pid",
        "gpu.proc.first.local",
        "gpu.proc.first.non_local",
        "gpu.proc.second.pid",
        "gpu.proc.second.local",
        "gpu.proc.second.non_local",
    ]
    .iter()
    .map(|m| reg(m, gpu.clone(), "pdh", g1))
    .collect();
    // N3F-F06 (CP2-10): the integrated GPU of the inventory (gpu.1, 1002:7551) with its 3D use each second, so the
    // deadline test covers D12's read.
    let igpu = EntityKey::gpu(r"PCI\VEN_1002&DEV_7551&SUBSYS_1&REV_C0\4&2&0&0").expect("igpu");
    let igpu_3d = reg("gpu.util.3d", igpu, "pdh", g1);
    let mem: Vec<_> = [
        "mem.commit",
        "mem.commit.limit",
        "mem.total",
        "mem.available",
    ]
    .iter()
    .map(|m| reg(m, EntityKey::memory(), "pdh-mem", g2))
    .collect();
    // N3C-F11: the package clock, Tctl and the cHTC limit each second.
    let cpu: Vec<_> = [
        ("cpu.freq.actual", "pdh-cpu"),
        ("cpu.tctl", "rmsdk"),
        ("cpu.htc.limit", "rmsdk"),
    ]
    .iter()
    .map(|(m, s)| reg(m, EntityKey::cpu_package(0), s, g1))
    .collect();
    // The labels each second in their own group, as the online classifier writes them (analytics.rs `prepare`):
    // the state fields, then a role and a score per resource (commit first, the only one with a role).
    let gl = LABEL_GROUP.id;
    w.register_group(gl, LABEL_GROUP.name, LABEL_GROUP.period_us)
        .expect("label group");
    let mut reg_label = |metric: &str, entity: EntityKey| {
        let d = metrics::desc(metric, entity, "analytics").expect("label series");
        w.register_series(&d, gl, since).expect("register")
    };
    let sys = EntityKey::system;
    let mut labels = vec![
        reg_label("label.state", sys()),
        reg_label("label.workload", sys()),
        reg_label("label.confidence", sys()),
        reg_label("label.tags", sys()),
        reg_label("label.version", sys()),
        reg_label("label.role.commit", EntityKey::memory()),
    ];
    let quiet: Vec<_> = [
        ("label.score.commit", EntityKey::memory()),
        ("label.role.mem", EntityKey::memory()),
        ("label.score.mem", EntityKey::memory()),
        ("label.role.mem_bw", EntityKey::memory()),
        ("label.score.mem_bw", EntityKey::memory()),
        ("label.role.gpu", gpu.clone()),
        ("label.score.gpu", gpu.clone()),
        ("label.role.vram", gpu.clone()),
        ("label.score.vram", gpu.clone()),
    ]
    .into_iter()
    .map(|(m, e)| reg_label(m, e))
    .collect();
    labels.extend(quiet);
    // N3C-F01: the reference clock of the current CPU_ALL run, from its 11th second.
    let reference = reg_label("label.clock.reference", EntityKey::cpu_package(0));
    let sample = |v: f64| Sample {
        value: Some(v),
        flags: SampleFlags::NONE,
    };
    let images: Vec<Arc<str>> = (0..PROCS)
        .map(|k| Arc::from(format!("svc{k}.exe").as_str()))
        .collect();
    let (game, ai, browser): (Arc<str>, Arc<str>, Arc<str>) = (
        Arc::from("game.exe"),
        Arc::from("ollama.exe"),
        Arc::from("browser.exe"),
    );
    let row = |pid: u64, image: &Arc<str>, private: u64| ProcessRow {
        pid,
        create_time: pid as i64,
        parent_pid: 4,
        image: image.clone(),
        cpu_time: Some(156_250),
        working_set: private,
        private_bytes: private,
        io_read_bytes: Some(0),
        io_write_bytes: None,
        threads: 4,
        max_thread_busy: None,
        busiest_thread_id: None,
        saturated_threads: 0,
        gpu: None,
        session: None,
        in_run: false,
        run_render: false,
    };
    let mib = (1u64 << 20) as f64;
    for t in first..now {
        let workload = workload_at(t);
        // The main process holds the most GPU memory while it runs; the browser the second most.
        let (main_pid, main_bytes) = match workload {
            Workload::Game => (
                2000u64,
                10.0 * GIB as f64 + (t.rem_euclid(H) / 6) as f64 * mib,
            ),
            Workload::Ai => (4000, 14.0 * GIB as f64),
            _ => (3000, 0.5 * GIB as f64),
        };
        let values = [main_pid as f64, main_bytes, 0.0, 3000.0, GIB as f64, 0.0];
        let mut rows: Vec<ProcessRow> = images
            .iter()
            .zip(100u64..)
            .map(|(image, pid)| row(pid, image, 64 << 20))
            .collect();
        rows.push(row(3000, &browser, 2 * GIB));
        match workload {
            Workload::Game => rows.push(row(2000, &game, 6 * GIB)),
            Workload::Ai => rows.push(row(4000, &ai, 4 * GIB)),
            _ => {}
        }
        let section = ProcessSection {
            group: g1,
            tick: Timestamp::from_secs(t),
            activity: Activity::Unknown,
            data: ProcessTick {
                rows,
                other: OtherBucket::default(),
                foreground: Some((main_pid, main_pid as i64)),
            },
        };
        // An all-core run: 5.4 GHz for its first 15 s, then 4.8 GHz, Tctl from 60 °C up to 95 °C; idle 3 GHz at
        // 45 °C otherwise; cHTC 95 °C.
        let run = run_second(t);
        let (mhz, tctl) = match run {
            Some(k) => (
                if k < 15 { 5400.0 } else { 4800.0 },
                (60.0 + k as f64).min(95.0),
            ),
            None => (3000.0, 45.0),
        };
        // The integrated GPU draws the desktop: a little 3D use, more while a workload runs.
        let igpu_use = if workload == Workload::Other {
            0.002
        } else {
            0.02
        };
        let mut fast: Vec<(perfy_model::identity::SeriesId, Sample)> = holders
            .iter()
            .zip(values)
            .chain(cpu.iter().zip([mhz * 1e6, tctl, 95.0]))
            .chain(std::iter::once((&igpu_3d, igpu_use)))
            .map(|(id, v)| (*id, sample(v)))
            .collect();
        fast.sort_by_key(|(id, _)| *id);
        w.accept_with_processes(
            &GroupFrame {
                group: g1,
                tick: Timestamp::from_secs(t),
                samples: fast,
            },
            Some(&section),
        )
        .expect("accept");
        // Commit pressure while a game runs (COMMIT ON), 40 % otherwise.
        let pressure = workload == Workload::Game;
        let state = match workload {
            Workload::Other => State::Idle,
            _ => State::Limited,
        };
        let fields = [
            f64::from(state.code()),
            f64::from(workload.code()),
            0.8,
            0.0,
            1.0,
            if pressure { 1.0 } else { 0.0 },
        ];
        let mut label_samples: Vec<(perfy_model::identity::SeriesId, Sample)> = labels
            .iter()
            .zip(fields.into_iter().chain(std::iter::repeat(0.0)))
            .map(|(id, v)| (*id, sample(v)))
            .collect();
        label_samples.push((
            reference,
            Sample {
                value: run.filter(|k| *k >= 10).map(|_| 5400e6),
                flags: SampleFlags::NONE,
            },
        ));
        label_samples.sort_by_key(|(id, _)| *id);
        w.accept(&GroupFrame {
            group: gl,
            tick: Timestamp::from_secs(t),
            samples: label_samples,
        })
        .expect("accept");
        if t.rem_euclid(5) == 0 {
            let limit = 64.0 * GIB as f64;
            let commit = if pressure { 0.95 } else { 0.4 };
            w.accept(&GroupFrame {
                group: g2,
                tick: Timestamp::from_secs(t),
                samples: mem
                    .iter()
                    .zip([commit * limit, limit, 32.0 * GIB as f64, 8.0 * GIB as f64])
                    .map(|(id, v)| (*id, sample(v)))
                    .collect(),
            })
            .expect("accept");
        }
    }
    w.stage().expect("stage");
    let session = |workload: Workload, start: i64, hours: i64, top: &str| SessionRow {
        workload: workload.code(),
        start: Timestamp::from_secs(start),
        end: Timestamp::from_secs(start + hours * H),
        seconds: u32::try_from(hours * H).unwrap_or(u32::MAX),
        version: 1,
        states: vec![(State::Limited.code(), u32::try_from(hours * H).unwrap_or(0))],
        limiters: Vec::new(),
        peaks: Vec::new(),
        means: Vec::new(),
        top: vec![(top.to_owned(), 0.8), ("browser.exe".to_owned(), 0.1)],
        fps_p50: (workload == Workload::Game).then_some(120.0),
        fps_p1: (workload == Workload::Game).then_some(70.0),
        game: None,
    };
    let first_day = first.div_euclid(DAY) * DAY;
    for d in 0..=DAYS {
        let day = first_day + d * DAY;
        for (workload, from, hours, top) in [
            (Workload::Ai, 14, 2, "ollama.exe"),
            (Workload::Game, 19, 4, "game.exe"),
        ] {
            let start = day + from * H;
            if start >= first && start + hours * H <= now {
                assert!(
                    w.record_session(session(workload, start, hours, top)),
                    "session"
                );
            }
        }
        // N3C-F11: a CPU_ALL episode per all-core run.
        for start in run_starts(day).filter(|s| *s >= first && s + RUN_SECONDS <= now) {
            assert!(
                w.record_episode(EpisodeRow {
                    resource: perfy_analyze::score::ResourceKind::CpuAll as u8,
                    entity: EntityKey::cpu_package(0).as_str().to_owned(),
                    start: Timestamp::from_secs(start),
                    end: Timestamp::from_secs(start + RUN_SECONDS),
                    sustained: true,
                    tags: 0,
                    confidence: 0.9,
                    workload: None,
                    version: perfy_analyze::record::CLASSIFIER_VERSION,
                    top: vec![("render.exe".to_owned(), 0.9)],
                }),
                "episode"
            );
        }
    }
    w.stage().expect("stage");
    w.run_daily(Timestamp::from_secs(now), &JobPolicy::default())
        .expect("daily job");
    drop(w);
    StoreView::open(&db).expect("view")
}

/// ADVICE-BG: on 14 days with games and AI sessions and process rows each second, the whole evaluation ends within
/// the worker's 60 s deadline; its parts are printed (and the store kept with `PERFY_ADVICE_MEASURE_DIR`).
#[test]
fn slow_the_advice_of_14_days_of_games_and_ai_ends_within_the_worker_deadline() {
    let keep = std::env::var_os("PERFY_ADVICE_MEASURE_DIR").map(std::path::PathBuf::from);
    let temp = perfy_testkit::TestDir::new("advice-measure-14-days");
    let (root, now) = match &keep {
        Some(dir) => (
            dir.clone(),
            crate::format::utc_now().micros().div_euclid(1_000_000),
        ),
        None => (temp.join("store"), END),
    };
    let built = std::time::Instant::now();
    let view = build(&root.join("data"), now);
    let built = built.elapsed();
    let (e, timings) = advice_timing::record(|| {
        crate::advice_cmd::evaluate(&view, Timestamp::from_secs(now)).expect("advice")
    });
    eprintln!(
        "store written in {built:?}; Advice evaluation {}\n{}",
        timings.line(),
        e.inputs
    );
    assert!(
        timings.total < std::time::Duration::from_secs(60),
        "the Advice evaluation took {:?}",
        timings.total
    );
    // N3F-F06 (CP2-10): D12 read the integrated GPU within the deadline.
    assert!(
        e.inputs.contains("integrated GPU gpu.1 over the last"),
        "{}",
        e.inputs
    );
    // N3C-F11: the cool-start read had its 100 runs to read, each with its stored reference clock.
    let (_, notes) = crate::workload_cmd::telemetry_read(
        &view,
        Timestamp::from_secs(now),
        &crate::advice_cmd::StressHours::default(),
    )
    .expect("telemetry");
    assert_eq!(
        (notes.cool.read, notes.cool.cool, notes.cool.learned),
        (
            crate::workload_cmd::COOL_STARTS_MAX,
            crate::workload_cmd::COOL_STARTS_MAX,
            Some(5400.0)
        ),
        "{:?}",
        notes.cool
    );
}

/// Seconds of the constant-pressure store: D4's whole window.
const PRESSURE_DAYS: i64 = 7;

/// A store of [`PRESSURE_DAYS`] days with commit at 95 % of its limit every second and [`PROCS`] + 2 process rows
/// each second (1 Hz memory series in the analysed group): every second is one of D4's high seconds.
fn build_pressure(data: &Path, now: i64) -> StoreView {
    std::fs::create_dir_all(data).expect("data directory");
    let db = data.join(crate::datadir::DB_FILE);
    let conn = open(&db, Access::ReadWrite).expect("open");
    let policy = StagePolicy {
        interval_us: 600_000_000,
        max_pending_samples: 1 << 18,
        ..StagePolicy::default()
    };
    let mut w = Writer::new(conn, policy);
    let first = now - PRESSURE_DAYS * DAY;
    let since = Timestamp::from_secs(first);
    let g = crate::analytics::ANALYSED_GROUP;
    w.register_group(g, "fast", 1_000_000).expect("group");
    let mem: Vec<_> = [
        "mem.commit",
        "mem.commit.limit",
        "mem.total",
        "mem.available",
    ]
    .iter()
    .map(|m| {
        let d = metrics::desc(m, EntityKey::memory(), "pdh-mem").expect("series");
        w.register_series(&d, g, since).expect("register")
    })
    .collect();
    let images: Vec<Arc<str>> = (0..PROCS)
        .map(|k| Arc::from(format!("Svc{k}.EXE").as_str()))
        .chain([Arc::from("Game.exe"), Arc::from("browser.exe")])
        .collect();
    let limit = 64.0 * GIB as f64;
    for t in first..now {
        let rows: Vec<ProcessRow> = images
            .iter()
            .zip(100u64..)
            .map(|(image, pid)| ProcessRow {
                pid,
                create_time: pid as i64,
                parent_pid: 4,
                image: image.clone(),
                cpu_time: Some(156_250),
                working_set: pid << 24,
                private_bytes: pid << 24,
                io_read_bytes: Some(0),
                io_write_bytes: None,
                threads: 4,
                max_thread_busy: None,
                busiest_thread_id: None,
                saturated_threads: 0,
                gpu: None,
                session: None,
                in_run: false,
                run_render: false,
            })
            .collect();
        w.accept_with_processes(
            &GroupFrame {
                group: g,
                tick: Timestamp::from_secs(t),
                samples: mem
                    .iter()
                    .zip([0.95 * limit, limit, 32.0 * GIB as f64, 8.0 * GIB as f64])
                    .map(|(id, v)| {
                        (
                            *id,
                            Sample {
                                value: Some(v),
                                flags: SampleFlags::NONE,
                            },
                        )
                    })
                    .collect(),
            },
            Some(&ProcessSection {
                group: g,
                tick: Timestamp::from_secs(t),
                activity: Activity::Unknown,
                data: ProcessTick {
                    rows,
                    other: OtherBucket::default(),
                    foreground: None,
                },
            }),
        )
        .expect("accept");
    }
    w.stage().expect("stage");
    drop(w);
    StoreView::open(&db).expect("view")
}

/// 245, BC-1110: under 7 days of constant commit pressure every second is one of D4's high seconds, so the reads of
/// process rows keep holders for every second of the blocks they read (within the evaluation's bound of block
/// reads): D4's memory read ends within its time bound and its holders stay within the blocks read. Measured in a
/// debug build on the development PC (`--profile slow`, printed by the test), 2026-11-15: the read took 6.7 s while
/// the holder scan lowered an image name per row of each second, 5.0 s with one key per instance and a reused list
/// per second, and 3.9 s without any holder work (the 16 block reads and the 604 800 high seconds).
#[test]
fn slow_d4_under_seven_days_of_constant_commit_pressure_reads_its_holders_in_bounded_time() {
    let temp = perfy_testkit::TestDir::new("advice-measure-pressure");
    let built = std::time::Instant::now();
    let view = build_pressure(&temp.join("data"), END);
    let built = built.elapsed();
    let hours = crate::advice_cmd::StressHours::default();
    let read = std::time::Instant::now();
    let m =
        crate::advice_cmd::memory_read(&view, Timestamp::from_secs(END), &hours).expect("memory");
    let read = read.elapsed();
    let s = m.expect("a summary");
    eprintln!(
        "store written in {built:?}; D4 memory read {read:?}; {} high seconds, holders of {} ({} images)",
        s.commit_high_seconds,
        s.detail.holder_seconds,
        s.detail.holders.len()
    );
    assert!(read < std::time::Duration::from_secs(20), "{read:?}");
    // Four hours per block read.
    let bound = u64::try_from(hours.blocks()).unwrap_or(0) * 4 * 3_600;
    assert!(
        s.detail.holder_seconds > 0 && s.detail.holder_seconds <= bound,
        "{} of at most {bound}",
        s.detail.holder_seconds
    );
    assert!(s.detail.holders.len() <= 3 * 26, "{:?}", s.detail.holders);
}
