//! Tests of the relabel worker (RELABEL, DEC-153): the pacer's budget, its pauses and stop, the live-load window,
//! and the worker thread through the writer thread, a planner panic included (the fault battery).

use super::*;
use crate::analytics::tests::T0;
use crate::relabel::tests::{
    age, copy, f10d_live, f10d_open_live, live, pending_starts, widen_label_block,
};
use perfy_analyze::label::Tags;
use perfy_model::time::{Clock, ManualClock};
use perfy_store::writer::Writer;
use perfy_store::writer_thread::{self, ThreadConfig};
use perfy_testkit::TestDir;
use std::sync::atomic::AtomicU32;

/// The longest a test of the live F10d stores waits for a state of the worker (the end of its pass, a pause, a
/// count): less than half of these tests' nextest limit of 60 s (`.config/nextest.toml`, BC-3451), so that a test
/// with two such waits fails with the worker's status when the state never comes, instead of being ended by
/// nextest. A pass over these stores ended within 4 s in the gates of 2026-12-21.
const STATE_WAIT: Duration = Duration::from_secs(25);

fn label(t: i64, state: State, workload: Option<Workload>) -> TickLabel {
    TickLabel {
        t: Timestamp::from_secs(T0 + t),
        state,
        dominant: None,
        on: Vec::new(),
        smoothed: Vec::new(),
        tags: Tags::EMPTY,
        confidence: 1.0,
        reason: None,
        workload,
        headroom: None,
        marks: Vec::new(),
        top: Vec::new(),
        reference_mhz: None,
        game: None,
    }
}

/// A LIMITED second whose bottleneck is `r`.
fn limited_by(r: ResourceId) -> TickLabel {
    TickLabel {
        dominant: Some(r),
        ..label(0, State::Limited, Some(Workload::Build))
    }
}

/// N3R-F16 (option C, accepted from the reviewer's recommendation): GAME and VR seconds, and seconds LIMITED by
/// memory, commit or the store's disk pause the relabel; a second LIMITED by the CPU or by another disk, and calm
/// seconds, do not. RELABEL-PROGRESS (DEC-170): each pause says its kind.
#[test]
fn the_pause_follows_games_vr_and_the_resources_the_relabel_competes_for() {
    let store = EntityKey::disk("Model A", "S1").expect("disk");
    let other = EntityKey::disk("Model B", "S2").expect("disk");
    let bound = [(ResourceId::disk(0), store), (ResourceId::disk(1), other)];
    let live = LiveLoad::new(Some("Model A".to_owned()));
    let (game, vr, limited) = (
        Some(RelabelPause::Game),
        Some(RelabelPause::Vr),
        Some(RelabelPause::Limited),
    );
    let cases = [
        ("idle", label(0, State::Idle, None), None),
        (
            "unconstrained build",
            label(0, State::Unconstrained, Some(Workload::Build)),
            None,
        ),
        ("game", label(0, State::Capped, Some(Workload::Game)), game),
        (
            "limited game",
            TickLabel {
                workload: Some(Workload::Game),
                ..limited_by(ResourceId::MEM)
            },
            game,
        ),
        ("vr", label(0, State::Unconstrained, Some(Workload::Vr)), vr),
        ("mem", limited_by(ResourceId::MEM), limited),
        ("commit", limited_by(ResourceId::COMMIT), limited),
        ("cpu", limited_by(ResourceId::CPU_ALL), None),
        ("store disk", limited_by(ResourceId::disk(0)), limited),
        ("other disk", limited_by(ResourceId::disk(1)), None),
        ("unbound disk", limited_by(ResourceId::disk(2)), limited),
    ];
    let got: Vec<(&str, Option<RelabelPause>)> = cases
        .iter()
        .map(|(name, l, _)| (*name, live.load(l, &bound)))
        .collect();
    let want: Vec<(&str, Option<RelabelPause>)> =
        cases.iter().map(|(name, _, w)| (*name, *w)).collect();
    assert_eq!(got, want);
    assert_eq!(
        LiveLoad::default().load(&limited_by(ResourceId::disk(1)), &bound),
        limited,
        "the store's disk unknown: any disk"
    );
}

/// BC-2952 (item 302): the store's disk is known by its inventory model (`disk.N.model`), which keeps the double space
/// of the drive's ids that its entity key collapses: a second limited by that disk still pauses the relabel, another
/// disk's does not. Compared whole, the store's disk was taken as another.
#[test]
fn the_stores_disk_is_known_whatever_the_whitespace_runs_of_its_model() {
    let store = EntityKey::disk("Model  A", "S1").expect("disk");
    let other = EntityKey::disk("Model B", "S2").expect("disk");
    let bound = [(ResourceId::disk(0), store), (ResourceId::disk(1), other)];
    let live = LiveLoad::new(Some("Model  A".to_owned()));
    assert_eq!(
        live.load(&limited_by(ResourceId::disk(0)), &bound),
        Some(RelabelPause::Limited)
    );
    assert_eq!(live.load(&limited_by(ResourceId::disk(1)), &bound), None);
}

/// RELABEL-PROGRESS (DEC-170): the pause names the kind of the loaded seconds of the last [`LOAD_WINDOW`], a game
/// before a VR app before a LIMITED second, and each kind ends on its own.
#[test]
fn the_pause_names_a_game_then_vr_then_a_limited_second() {
    let live = LiveLoad::default();
    let origin = Instant::now();
    let s = |n: u64| origin + Duration::from_secs(n);
    live.note_at(&limited_by(ResourceId::MEM), &[], s(30));
    live.note_at(&label(0, State::Capped, Some(Workload::Vr)), &[], s(20));
    live.note_at(&label(0, State::Capped, Some(Workload::Game)), &[], s(10));
    assert_eq!(
        [
            live.pause_at(s(10) + LOAD_WINDOW),
            live.pause_at(s(20) + LOAD_WINDOW),
            live.pause_at(s(30) + LOAD_WINDOW),
            live.pause_at(s(31) + LOAD_WINDOW),
        ],
        [
            Some(RelabelPause::Game),
            Some(RelabelPause::Vr),
            Some(RelabelPause::Limited),
            None
        ]
    );
}

/// A loaded second pauses the relabel for [`LOAD_WINDOW`] on the monotonic clock; the label's own time does not
/// count, so a second labelled before a backward step of the system clock (N3R-F16) pauses no longer, and an
/// earlier note does not move the end back.
#[test]
fn a_loaded_second_pauses_for_a_minute_whatever_the_system_clock() {
    let live = LiveLoad::default();
    let origin = Instant::now();
    let s = |n: u64| origin + Duration::from_secs(n);
    live.note_at(&label(0, State::Idle, None), &[], s(1));
    assert_eq!(live.pause_at(s(2)), None, "an IDLE second");
    // Labelled an hour ahead of the clock, which then steps back.
    live.note_at(
        &label(3600, State::Capped, Some(Workload::Game)),
        &[],
        s(10),
    );
    live.note_at(&label(5, State::Capped, Some(Workload::Game)), &[], s(5));
    assert_eq!(
        (
            live.pause_at(s(10) + LOAD_WINDOW),
            live.pause_at(s(11) + LOAD_WINDOW)
        ),
        (Some(RelabelPause::Game), None)
    );
}

/// The store's disk is the inventory disk whose volumes hold the data directory's drive letter.
#[test]
fn the_store_disk_is_found_by_its_drive_letter() {
    let item = |k: &str, v: &str| perfy_model::inventory::Item {
        key: k.to_owned(),
        value: v.to_owned(),
    };
    let snapshot = Snapshot::new(
        Timestamp::from_secs(T0),
        vec![
            item("disk.0.model", "Model A"),
            item("disk.0.volumes", "C: D:"),
            item("disk.1.model", "Model B"),
            item("disk.1.volumes", "E:"),
            item("disk.2.model", "Model C"),
        ],
    )
    .expect("snapshot");
    let model = |p: &str| store_disk_model(&snapshot, Path::new(p));
    assert_eq!(
        [
            model(r"D:\ProgramData\Perfy\perfy.db"),
            model(r"e:\data\perfy.db"),
            model(r"\\?\E:\data\perfy.db"),
            model(r"F:\perfy.db"),
            model(r"\\server\share\perfy.db"),
        ],
        [
            Some("Model A".to_owned()),
            Some("Model B".to_owned()),
            Some("Model B".to_owned()),
            None,
            None
        ]
    );
}

/// The pacer keeps the busy time within its budget: at 20 ms per second, 0.2 s of work takes at least 10 s minus a
/// step, and the CPU time of the thread doing it stays within the budget's share of the wall time. FLAKY-LOAD
/// (BC-2505): the thread's time, not the process's, which `cargo test` charges with every test running beside it.
#[test]
fn the_pacer_keeps_the_work_within_its_budget() {
    let stop = AtomicBool::new(false);
    let never: &PauseCheck<'_> = &|| None;
    let budget = Budget {
        ms_per_s: 20,
        step_ms: 20,
    };
    let mut turn = Turn::new(None);
    let mut pacer = Pacer::new(budget, &stop, never, &mut turn);
    let cpu0 = perfy_win::sched::thread_cpu_time_us().expect("cpu");
    let started = Instant::now();
    let mut worked = Duration::ZERO;
    while worked < Duration::from_millis(200) {
        let t = Instant::now();
        let mut x = 0u64;
        while t.elapsed() < Duration::from_millis(1) {
            x = x.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
        }
        std::hint::black_box(x);
        worked += t.elapsed();
        assert!(pacer.pace());
    }
    assert!(pacer.end_step());
    let wall = started.elapsed();
    let cpu = Duration::from_micros(
        perfy_win::sched::thread_cpu_time_us()
            .expect("cpu")
            .saturating_sub(cpu0),
    );
    assert!(
        wall >= Duration::from_millis(9_500),
        "{wall:?} for {worked:?} of work at 20 ms/s"
    );
    let share = cpu.as_secs_f64() / wall.as_secs_f64();
    assert!(
        share < 0.03,
        "{cpu:?} of CPU over {wall:?} ({:.2} %)",
        share * 100.0
    );
    assert!(pacer.busy >= worked, "{:?} busy for {worked:?}", pacer.busy);
}

/// Regression (BC-2680): a step that spans a sleep of the PC (`Instant` counts the time slept) counts at most
/// `STEP_COUNTED_MAX` as busy time, so the rest after it stays bounded; whole, a 12-day step gave a rest of 228 days
/// at the default budget. A normal step counts its wall time.
#[test]
fn a_step_that_spans_a_sleep_counts_at_most_the_step_bound() {
    let (busy, rest) = step_cost(Duration::from_secs(12 * 86_400), BUDGET);
    assert_eq!(
        (busy, rest),
        (STEP_COUNTED_MAX, STEP_COUNTED_MAX * 19),
        "{rest:?}"
    );
    assert_eq!(
        step_cost(Duration::from_millis(60), BUDGET),
        (Duration::from_millis(60), Duration::from_millis(1_140))
    );
    let zero = Budget {
        ms_per_s: 0,
        step_ms: 0,
    };
    assert_eq!(
        step_cost(Duration::MAX, zero),
        (STEP_COUNTED_MAX, STEP_COUNTED_MAX * 999)
    );
}

/// A pause condition holds the pacer until it ends, without counting as busy time; a stop ends it at once.
#[test]
fn a_pause_holds_the_work_and_a_stop_ends_it() {
    let stop = AtomicBool::new(false);
    let calls = AtomicU32::new(0);
    let paused: &PauseCheck<'_> =
        &|| (calls.fetch_add(1, Ordering::Relaxed) < 2).then_some(RelabelPause::Battery);
    let mut turn = Turn::new(None);
    let mut pacer = Pacer::new(
        Budget {
            ms_per_s: 1000,
            step_ms: 0,
        },
        &stop,
        paused,
        &mut turn,
    );
    let t = Instant::now();
    assert!(pacer.pace());
    assert!(t.elapsed() >= Duration::from_secs(2), "two pause polls");
    assert!(pacer.busy < Duration::from_millis(500), "{:?}", pacer.busy);
    stop.store(true, Ordering::Relaxed);
    assert!(!pacer.pace());
    assert!(!pacer.wait_while_paused());
}

/// Item 563: an Advice evaluation that takes the read turn while the relabel rests between two steps frees the
/// plan's kept blocks (the plan decodes them again at its next read); without one, the plan keeps them.
#[test]
fn an_evaluation_during_a_rest_frees_the_kept_blocks() {
    let kept_after = |evaluate: bool| {
        let turns = Arc::new(crate::read_turns::ReadTurns::default());
        let stop = AtomicBool::new(false);
        // The evaluation runs while the relabel looks at its pause condition, the turn given back.
        let check: &PauseCheck<'_> = &|| {
            if evaluate {
                drop(turns.advice(crate::read_turns::ADVICE_WAIT));
            }
            None
        };
        let mut turn = Turn::new(Some(Arc::clone(&turns)));
        assert!(turn.take(&stop));
        let mut pacer = Pacer::new(
            Budget {
                ms_per_s: 1000,
                step_ms: 0,
            },
            &stop,
            check,
            &mut turn,
        );
        let mut kept = Some(DecodedBlocks::new(1 << 20));
        assert!(pacer.pace_keeping(&mut kept));
        kept.is_some()
    };
    assert_eq!((kept_after(false), kept_after(true)), (true, false));
}

/// The worker relabels an aged store through the writer thread and ends its pass (the Advice trigger); a planner
/// panic (the fault battery: the first pause check inside a plan panics) records that block as kept and the worker
/// goes on with the next; a stop ends the thread.
#[test]
fn the_worker_relabels_through_the_writer_thread_and_survives_a_panic() {
    let dir = TestDir::new("relabel-worker");
    let db = f10d_live(&dir, false);
    age(&db);
    assert_eq!(pending_starts(&db).len(), 2);
    let w = Writer::resume(
        perfy_store::db::open(&db, perfy_store::db::Access::ReadWrite).expect("open"),
        perfy_store::writer::StagePolicy::default(),
    )
    .expect("writer");
    crate::analytics::tests::no_flush(&w);
    let clock: Arc<dyn Clock> = Arc::new(ManualClock::new(Timestamp::from_secs(T0 + 86_400)));
    let handle = writer_thread::spawn(
        w,
        ThreadConfig {
            maintenance_every: None,
            ..ThreadConfig::new(clock)
        },
    )
    .expect("writer thread");
    // The battery check: the first one (before the newest block) passes, the second (inside its plan) panics.
    let calls = Arc::new(AtomicU32::new(0));
    let battery = {
        let calls = Arc::clone(&calls);
        Arc::new(move || {
            assert!(
                calls.fetch_add(1, Ordering::Relaxed) != 1,
                "injected fault: relabel"
            );
            false
        })
    };
    let ended = Arc::new(AtomicBool::new(false));
    let mut worker = Worker::spawn(Options {
        db: db.clone(),
        sender: Arc::new(handle.sender()),
        config: Arc::new(ClassifierConfig::default),
        live: Arc::new(LiveLoad::default()),
        on_battery: battery,
        log: crate::logging::null(),
        budget: Budget {
            ms_per_s: 1000,
            step_ms: 1,
        },
        version: perfy_analyze::record::CLASSIFIER_VERSION,
        on_pass_end: Some({
            let ended = Arc::clone(&ended);
            Box::new(move || ended.store(true, Ordering::Relaxed))
        }),
        idle_wait: Duration::from_millis(100),
        turns: None,
    })
    .expect("worker");
    let deadline = Instant::now() + STATE_WAIT;
    while !ended.load(Ordering::Relaxed) && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(50));
    }
    let status = worker.status();
    worker.stop();
    handle.shutdown().expect("shutdown");
    assert!(ended.load(Ordering::Relaxed), "the pass ended: {status:?}");
    assert_eq!(
        (status.totals.failed, status.totals.blocks),
        (1, 1),
        "{status:?}"
    );
    assert!(
        pending_starts(&db).is_empty(),
        "the block of the panic is kept, the other relabelled"
    );
}

/// A stop ends a worker that waits for older blocks within a few hundred milliseconds.
#[test]
fn a_stop_ends_an_idle_worker_promptly() {
    let dir = TestDir::new("relabel-worker-idle");
    let path = dir.join("perfy.db");
    let w = Writer::resume(
        perfy_store::db::open(&path, perfy_store::db::Access::ReadWrite).expect("open"),
        perfy_store::writer::StagePolicy::default(),
    )
    .expect("writer");
    crate::analytics::tests::no_flush(&w);
    let clock: Arc<dyn Clock> = Arc::new(ManualClock::new(Timestamp::from_secs(T0)));
    let handle = writer_thread::spawn(
        w,
        ThreadConfig {
            maintenance_every: None,
            ..ThreadConfig::new(clock)
        },
    )
    .expect("writer thread");
    let mut worker = Worker::spawn(Options {
        db: path,
        sender: Arc::new(handle.sender()),
        config: Arc::new(ClassifierConfig::default),
        live: Arc::new(LiveLoad::default()),
        on_battery: Arc::new(|| false),
        log: crate::logging::null(),
        budget: BUDGET,
        version: perfy_analyze::record::CLASSIFIER_VERSION,
        on_pass_end: None,
        idle_wait: Duration::from_secs(600),
        turns: None,
    })
    .expect("worker");
    // R477-F9: the worker has listed the store (its progress is set) and waits; `Idle` alone is also the phase of a
    // worker that has not looked yet.
    let looking = Instant::now();
    let status = loop {
        let status = worker.status();
        if status.progress.is_some() || status.last_error.is_some() {
            break status;
        }
        assert!(
            looking.elapsed() < Duration::from_secs(10),
            "the worker lists the store"
        );
        std::thread::sleep(Duration::from_millis(5));
    };
    assert_eq!(
        (
            status.phase,
            status.progress.map(|p| p.left()),
            status.last_error
        ),
        (Phase::Idle, Some(0), None),
        "no label series: nothing to do"
    );
    let t = Instant::now();
    worker.stop();
    assert!(t.elapsed() < Duration::from_secs(2), "{:?}", t.elapsed());
    handle.shutdown().expect("shutdown");
}

/// N3R-F01: `keep` records only the block the plan read. A block compacted since is `Stale` and stays pending.
#[test]
fn keep_records_only_the_block_that_was_planned() {
    let dir = TestDir::new("relabel-keep");
    let db = f10d_live(&dir, false);
    age(&db);
    let planned = planned_block(&db, Timestamp::from_secs(T0))
        .expect("read")
        .expect("block");
    let w = Writer::resume(
        perfy_store::db::open(&db, perfy_store::db::Access::ReadWrite).expect("open"),
        perfy_store::writer::StagePolicy::default(),
    )
    .expect("writer");
    crate::analytics::tests::no_flush(&w);
    let clock: Arc<dyn Clock> =
        Arc::new(ManualClock::new(Timestamp::from_secs(T0 + 86_400 + 3600)));
    let handle = writer_thread::spawn(
        w,
        ThreadConfig {
            maintenance_every: None,
            ..ThreadConfig::new(clock)
        },
    )
    .expect("writer thread");
    // The daily job of the next day compacts the day after the plan read the 00:00 block.
    handle.maintain().expect("maintenance");
    let kept = keep(
        &handle.sender(),
        perfy_analyze::record::CLASSIFIER_VERSION,
        &planned,
    );
    handle.shutdown().expect("shutdown");
    assert_eq!(kept, Ok(Applied::Stale));
    assert_eq!(
        pending_starts(&db),
        [Timestamp::from_secs(T0)],
        "the day block stays pending"
    );
}

/// The writer thread with injected refusals: the rewrites of `block` (not its kept record) are refused for a reason
/// that may last, and `full` reports a full disk.
struct Refusing {
    inner: FrameSender,
    block: Timestamp,
    full: AtomicBool,
    calls: AtomicU32,
    refused: AtomicU32,
}

impl Refusing {
    fn new(inner: FrameSender, block: Timestamp, full: bool) -> Arc<Refusing> {
        Arc::new(Refusing {
            inner,
            block,
            full: AtomicBool::new(full),
            calls: AtomicU32::new(0),
            refused: AtomicU32::new(0),
        })
    }
}

impl Committer for Refusing {
    fn relabel(&self, rewrite: Rewrite) -> Result<Applied, RelabelRefusal> {
        self.calls.fetch_add(1, Ordering::Relaxed);
        if rewrite.start == self.block && rewrite.kept_for.is_none() {
            self.refused.fetch_add(1, Ordering::Relaxed);
            return Err(RelabelRefusal::Failed(
                "injected fault: CHECK constraint failed".to_owned(),
            ));
        }
        Committer::relabel(&self.inner, rewrite)
    }

    fn disk_full(&self, _stop: &AtomicBool) -> bool {
        self.full.load(Ordering::Relaxed)
    }

    fn register(&self, desc: &SeriesDesc, stop: &AtomicBool) -> Result<SeriesId, String> {
        Committer::register(&self.inner, desc, stop)
    }
    fn flush(&self, stop: &AtomicBool) -> Result<(), String> {
        Committer::flush(&self.inner, stop)
    }
}

/// An aged store behind a writer thread whose clock is an hour into the next day (its daily job compacts the day),
/// for a worker.
/// Fields drop in order: the writer thread's handle, then the directory (BC-3079).
struct Rig {
    db: PathBuf,
    handle: Option<writer_thread::WriterHandle>,
    ended: Arc<AtomicBool>,
    /// The read turns the worker shares with an Advice evaluation (`None`: no Advice worker).
    turns: Option<Arc<crate::read_turns::ReadTurns>>,
    _dir: TestDir,
}

impl Rig {
    /// The aged F10d store, the 00:00 and 04:00 blocks pending.
    fn new(name: &str) -> Rig {
        Rig::damaged(name, |_| {})
    }

    /// [`Rig::new`], with `damage` done to the store before the writer thread opens it.
    fn damaged(name: &str, damage: impl FnOnce(&Path)) -> Rig {
        let dir = TestDir::new(name);
        let db = f10d_live(&dir, false);
        age(&db);
        assert_eq!(pending_starts(&db).len(), 2);
        damage(&db);
        Rig::open(dir, db)
    }

    fn open(dir: TestDir, db: PathBuf) -> Rig {
        let w = Writer::resume(
            perfy_store::db::open(&db, perfy_store::db::Access::ReadWrite).expect("open"),
            perfy_store::writer::StagePolicy::default(),
        )
        .expect("writer");
        crate::analytics::tests::no_flush(&w);
        let clock: Arc<dyn Clock> =
            Arc::new(ManualClock::new(Timestamp::from_secs(T0 + 86_400 + 3600)));
        let handle = writer_thread::spawn(
            w,
            ThreadConfig {
                maintenance_every: None,
                ..ThreadConfig::new(clock)
            },
        )
        .expect("writer thread");
        Rig {
            _dir: dir,
            db,
            handle: Some(handle),
            ended: Arc::new(AtomicBool::new(false)),
            turns: None,
        }
    }

    fn sender(&self) -> FrameSender {
        self.handle.as_ref().expect("running").sender()
    }

    fn worker(&self, committer: Arc<dyn Committer>) -> Worker {
        self.worker_with(committer, Arc::new(LiveLoad::default()), Arc::new(|| false))
    }

    /// A worker with its live load and battery check.
    fn worker_with(
        &self,
        committer: Arc<dyn Committer>,
        live: Arc<LiveLoad>,
        on_battery: Arc<dyn Fn() -> bool + Send + Sync>,
    ) -> Worker {
        self.worker_logging(committer, live, on_battery, crate::logging::null())
    }

    /// [`Rig::worker_with`] that logs to `log`.
    fn worker_logging(
        &self,
        committer: Arc<dyn Committer>,
        live: Arc<LiveLoad>,
        on_battery: Arc<dyn Fn() -> bool + Send + Sync>,
        log: Arc<perfy_model::log::Logger>,
    ) -> Worker {
        Worker::spawn(Options {
            db: self.db.clone(),
            sender: committer,
            config: Arc::new(ClassifierConfig::default),
            live,
            on_battery,
            log,
            budget: Budget {
                ms_per_s: 1000,
                step_ms: 1,
            },
            version: perfy_analyze::record::CLASSIFIER_VERSION,
            on_pass_end: Some({
                let ended = Arc::clone(&self.ended);
                Box::new(move || ended.store(true, Ordering::Relaxed))
            }),
            idle_wait: Duration::from_millis(100),
            turns: self.turns.clone(),
        })
        .expect("worker")
    }

    /// Waits until the pass ends (at most [`STATE_WAIT`]); true when it did.
    fn wait_for_the_end(&self) -> bool {
        let deadline = Instant::now() + STATE_WAIT;
        while !self.ended.load(Ordering::Relaxed) && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(50));
        }
        self.ended.load(Ordering::Relaxed)
    }

    fn shutdown(&mut self) {
        if let Some(h) = self.handle.take() {
            h.shutdown().expect("shutdown");
        }
    }
}

/// N3R-F05: a rewrite the store refuses for a reason that may last is tried [`REFUSALS`] times, then its block is
/// recorded as failed (kept) and the pass goes on and ends; the other block is relabelled.
#[test]
fn a_rewrite_the_store_keeps_refusing_fails_its_block_and_the_pass_ends() {
    let mut rig = Rig::new("relabel-refused");
    let refusing = Refusing::new(rig.sender(), Timestamp::from_secs(T0 + 4 * 3600), false);
    let mut worker = rig.worker(Arc::clone(&refusing) as Arc<dyn Committer>);
    let ended = rig.wait_for_the_end();
    let status = worker.status();
    worker.stop();
    rig.shutdown();
    assert!(ended, "the pass ended: {status:?}");
    assert_eq!(
        (
            refusing.refused.load(Ordering::Relaxed),
            status.totals.refused,
            status.totals.failed,
            status.totals.blocks
        ),
        (REFUSALS, u64::from(REFUSALS), 1, 1),
        "{status:?}"
    );
    assert!(
        pending_starts(&rig.db).is_empty(),
        "the refused block is kept, the other relabelled"
    );
}

/// N3R-F05: while the writer reports a full disk no block is planned (no busy time, no rewrite sent) and the worker
/// says why it waits; once space returns, the pass runs and ends.
#[test]
fn no_block_is_planned_while_the_disk_is_full() {
    let mut rig = Rig::new("relabel-full");
    let full = Refusing::new(rig.sender(), Timestamp::from_secs(0), true);
    let mut worker = rig.worker(Arc::clone(&full) as Arc<dyn Committer>);
    std::thread::sleep(Duration::from_secs(1));
    let waiting = worker.status();
    let sent = full.calls.load(Ordering::Relaxed);
    full.full.store(false, Ordering::Relaxed);
    let ended = rig.wait_for_the_end();
    let status = worker.status();
    worker.stop();
    rig.shutdown();
    assert_eq!(
        (waiting.phase, waiting.totals.busy, sent),
        (Phase::Paused(RelabelPause::DiskFull), Duration::ZERO, 0),
        "{waiting:?}"
    );
    assert!(
        ended && pending_starts(&rig.db).is_empty(),
        "relabelled once space returned: {status:?}"
    );
}

/// N3R-F10: a block not ready (a session open at the end of the sealed data) that the daily job then merges into its
/// day block is not waited for: the worker relabels the day block and ends the pass. Before the fix the merged
/// block stayed in the worker's list of blocks not ready, and the pass never ended.
#[test]
fn a_block_not_ready_then_compacted_does_not_hold_the_pass() {
    let dir = TestDir::new("relabel-merged");
    let db = f10d_open_live(&dir);
    age(&db);
    assert_eq!(
        pending_starts(&db),
        [Timestamp::from_secs(T0 + 4 * 3600)],
        "the 08:00 block is open"
    );
    let mut rig = Rig::open(dir, db);
    let mut worker = rig.worker(Arc::new(rig.sender()));
    let deadline = Instant::now() + STATE_WAIT;
    while worker.status().totals.not_ready == 0 && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(50));
    }
    let waiting = worker.status();
    rig.handle
        .as_ref()
        .expect("running")
        .maintain()
        .expect("daily job");
    let ended = rig.wait_for_the_end();
    let status = worker.status();
    worker.stop();
    rig.shutdown();
    assert_eq!(
        (
            waiting.totals.not_ready,
            ended,
            pending_starts(&rig.db).is_empty()
        ),
        (1, true, true),
        "{status:?}"
    );
}

/// The writer thread that applies nothing: every rewrite is `Stale`, so the blocks stay pending and the worker plans
/// them again and again (a pass that keeps reading).
struct Discarding(FrameSender);

impl Committer for Discarding {
    fn relabel(&self, _rewrite: Rewrite) -> Result<Applied, RelabelRefusal> {
        Ok(Applied::Stale)
    }

    fn disk_full(&self, _stop: &AtomicBool) -> bool {
        false
    }

    fn register(&self, desc: &SeriesDesc, stop: &AtomicBool) -> Result<SeriesId, String> {
        Committer::register(&self.0, desc, stop)
    }
    fn flush(&self, stop: &AtomicBool) -> Result<(), String> {
        Committer::flush(&self.0, stop)
    }
}

/// RELABEL (after N3R-F08): a pass and an Advice evaluation never hold their read phases at the same time. The
/// worker keeps planning the aged store's blocks while evaluations run through the Advice worker's own wrapper
/// (`advice_bg::taking_turns`); inside each evaluation a probe writes a row and checkpoints the WAL in full without
/// waiting, which fails while any read view of the relabel is open. No evaluation finds one, and the relabel
/// still plans its blocks between the evaluations.
#[test]
fn a_pass_and_an_advice_evaluation_never_read_at_the_same_time() {
    use crate::ipc::advice_bg;
    let mut rig = Rig::new("relabel-turns");
    let turns = Arc::new(crate::read_turns::ReadTurns::default());
    rig.turns = Some(Arc::clone(&turns));
    let mut worker = rig.worker(Arc::new(Discarding(rig.sender())));
    let blocked = Arc::new(AtomicU32::new(0));
    let probed = Arc::new(AtomicU32::new(0));
    let probe: advice_bg::Evaluate = {
        let (db, blocked, probed) = (rig.db.clone(), Arc::clone(&blocked), Arc::clone(&probed));
        Arc::new(move |_job: &advice_bg::Job| {
            let conn =
                perfy_store::db::open(&db, perfy_store::db::Access::ReadWrite).expect("open");
            conn.busy_timeout(Duration::ZERO).expect("busy timeout");
            let n = probed.fetch_add(1, Ordering::Relaxed);
            conn.execute(
                "INSERT INTO job_state (name, done_until) VALUES ('test/advice', ?1) \
                 ON CONFLICT (name) DO UPDATE SET done_until = excluded.done_until",
                [i64::from(n)],
            )
            .expect("write");
            let busy: i64 = conn
                .query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |r| r.get(0))
                .expect("checkpoint");
            if busy != 0 {
                blocked.fetch_add(1, Ordering::Relaxed);
            }
            // An evaluation reads for a while.
            std::thread::sleep(Duration::from_millis(20));
            Err((perfy_wire::ui::ErrorCode::Internal, "probe".to_owned()))
        })
    };
    let evaluate = advice_bg::taking_turns(probe, Arc::clone(&turns));
    let job = advice_bg::Job {
        db: rig.db.clone(),
        shared: Arc::new(perfy_store::shared_open::SharedOpenBlock::new()),
        at: Timestamp::from_secs(T0 + 86_400),
        now: Timestamp::from_secs(T0 + 86_400),
        refresh: None,
    };
    let deadline = Instant::now() + STATE_WAIT;
    while (probed.load(Ordering::Relaxed) < 40 || worker.status().totals.stale < 4)
        && Instant::now() < deadline
    {
        let _ = evaluate(&job);
        std::thread::sleep(Duration::from_millis(15));
    }
    let status = worker.status();
    worker.stop();
    rig.shutdown();
    assert_eq!(
        (
            blocked.load(Ordering::Relaxed),
            probed.load(Ordering::Relaxed) >= 40,
            status.totals.stale >= 4
        ),
        (0, true, true),
        "{} evaluations, {status:?}",
        probed.load(Ordering::Relaxed)
    );
}

/// Item 563: the worker's plan lends its kept blocks at its pacing points (`WorkerHost::pace_keeping`), so an
/// Advice evaluation that asks while the worker plans has them freed before it reads, and its timing line says so
/// (the part "relabel blocks freed", or "relabel step (blocks freed)" after a wait for a slice's read). Without that
/// lending no evaluation frees any.
#[test]
fn an_evaluation_during_a_plan_of_the_worker_frees_its_kept_blocks_and_says_so() {
    use crate::ipc::advice_bg;
    let mut rig = Rig::new("relabel-turns-freed");
    let turns = Arc::new(crate::read_turns::ReadTurns::default());
    rig.turns = Some(Arc::clone(&turns));
    let mut worker = rig.worker(Arc::new(Discarding(rig.sender())));
    let probe: advice_bg::Evaluate = Arc::new(|_job: &advice_bg::Job| {
        Err((perfy_wire::ui::ErrorCode::Internal, "probe".to_owned()))
    });
    let evaluate = advice_bg::taking_turns(probe, Arc::clone(&turns));
    let job = advice_bg::Job {
        db: rig.db.clone(),
        shared: Arc::new(perfy_store::shared_open::SharedOpenBlock::new()),
        at: Timestamp::from_secs(T0 + 86_400),
        now: Timestamp::from_secs(T0 + 86_400),
        refresh: None,
    };
    let deadline = Instant::now() + STATE_WAIT;
    let (mut evaluations, mut said) = (0u32, false);
    let mut parts = std::collections::BTreeMap::new();
    while !said && Instant::now() < deadline {
        let (_, timings) = crate::advice_timing::record(|| evaluate(&job));
        evaluations += 1;
        for (name, _) in &timings.parts {
            *parts.entry(*name).or_insert(0u32) += 1;
        }
        said = parts.keys().any(|name| name.contains("blocks freed"));
        std::thread::sleep(Duration::from_millis(5));
    }
    let status = worker.status();
    worker.stop();
    rig.shutdown();
    assert!(
        said,
        "{evaluations} evaluations, parts {parts:?}, {status:?}"
    );
}

/// The writer thread that refuses every registration of a label series (a lasting cause the planner classes as
/// transient, like a damaged page of an input read).
struct NoRegistration(FrameSender);

impl Committer for NoRegistration {
    fn relabel(&self, rewrite: Rewrite) -> Result<Applied, RelabelRefusal> {
        Committer::relabel(&self.0, rewrite)
    }

    fn disk_full(&self, _stop: &AtomicBool) -> bool {
        false
    }

    fn register(&self, _desc: &SeriesDesc, _stop: &AtomicBool) -> Result<SeriesId, String> {
        Err("injected fault: the registration is refused".to_owned())
    }

    fn flush(&self, stop: &AtomicBool) -> Result<(), String> {
        Committer::flush(&self.0, stop)
    }
}

/// N3R-F19: a block whose plans keep meeting a transient error (here every plan needs a label series registered,
/// which the writer refuses) is skipped after [`TRANSIENTS`] errors in a row until the process restarts, so the pass
/// ends; the Advice Inputs line of the process says how many blocks are skipped.
#[test]
fn a_block_that_keeps_meeting_transient_errors_is_skipped_and_the_pass_ends() {
    let mut rig = Rig::new("relabel-transient");
    {
        let conn =
            perfy_store::db::open(&rig.db, perfy_store::db::Access::ReadWrite).expect("open");
        let moved = conn
            .execute(
                "UPDATE series SET sample_group = 1 WHERE metric = \
                 (SELECT id FROM metric WHERE name = 'label.confidence')",
                [],
            )
            .expect("move");
        assert_eq!(moved, 1, "label.confidence is no longer a label series");
    }
    let pending: u64 = listing(&rig.db).blocks.iter().map(|b| b.tick_count).sum();
    let mut worker = rig.worker(Arc::new(NoRegistration(rig.sender())));
    let ended = rig.wait_for_the_end();
    let status = worker.status();
    worker.stop();
    rig.shutdown();
    let line = crate::relabel::inputs_line(
        &perfy_store::view::StoreView::open(&rig.db).expect("view"),
        Timestamp::from_secs(T0),
        Timestamp::from_secs(T0 + 86_400),
        30,
    )
    .unwrap_or_default();
    assert_eq!(
        (
            ended,
            status.totals.transient,
            crate::relabel::skipped_blocks(),
            line.contains("; 2 block(s) of them are skipped until the service restarts"),
            // RELABEL-PROGRESS: the skipped blocks are neither done nor left.
            status.progress.map(|p| (p.left(), p.skipped)),
        ),
        (true, 2 * u64::from(TRANSIENTS), 2, true, Some((0, pending))),
        "{status:?}\n{line}"
    );
}

/// The writer thread that does not commit on request (busy with a long daily job, or stopped).
struct NoFlush(FrameSender);

impl Committer for NoFlush {
    fn relabel(&self, rewrite: Rewrite) -> Result<Applied, RelabelRefusal> {
        Committer::relabel(&self.0, rewrite)
    }

    fn disk_full(&self, _stop: &AtomicBool) -> bool {
        false
    }

    fn register(&self, desc: &SeriesDesc, stop: &AtomicBool) -> Result<SeriesId, String> {
        Committer::register(&self.0, desc, stop)
    }

    fn flush(&self, _stop: &AtomicBool) -> Result<(), String> {
        Err("injected fault: the writer thread did not answer in time".to_owned())
    }
}

/// Item 626's second review (BC-3850), the fault battery: a plan first has the writer commit the rows the online
/// classifier ended (`Host::open_rows`); a writer that does not commit in time makes the plan a transient error, so no
/// block is rewritten without the live rows, each block is skipped after [`TRANSIENTS`] errors in a row, and the pass
/// ends with the error stated.
#[test]
fn a_writer_that_does_not_commit_the_live_rows_makes_each_plan_transient() {
    let mut rig = Rig::new("relabel-no-flush");
    let blocks = listing(&rig.db).blocks.len();
    let mut worker = rig.worker(Arc::new(NoFlush(rig.sender())));
    let ended = rig.wait_for_the_end();
    let status = worker.status();
    worker.stop();
    rig.shutdown();
    assert_eq!(
        (
            ended,
            status.totals.blocks,
            status.totals.transient,
            status
                .last_error
                .as_deref()
                .is_some_and(|e| e.contains("the rows the online classifier holds open")),
            listing(&rig.db).blocks.len(),
        ),
        (
            true,
            0,
            u64::try_from(blocks).expect("count") * u64::from(TRANSIENTS),
            true,
            blocks
        ),
        "{status:?}"
    );
}

/// The writer thread slow to answer (a long daily job, a disk stall): the flush, or with `check` the full-disk check,
/// waits until `release` is set or the worker stops, then asks the writer.
struct SlowFlush {
    inner: FrameSender,
    /// The full-disk check is the slow request (else the flush).
    check: bool,
    /// Set when the slow request begins.
    entered: AtomicBool,
    release: AtomicBool,
}

impl SlowFlush {
    fn new(inner: FrameSender, check: bool) -> SlowFlush {
        SlowFlush {
            inner,
            check,
            entered: AtomicBool::new(false),
            release: AtomicBool::new(false),
        }
    }

    fn slow(&self, stop: &AtomicBool) {
        self.entered.store(true, Ordering::Release);
        let deadline = Instant::now() + STATE_WAIT;
        while !self.release.load(Ordering::Acquire)
            && !stop.load(Ordering::Acquire)
            && Instant::now() < deadline
        {
            std::thread::sleep(Duration::from_millis(5));
        }
    }
}

impl Committer for SlowFlush {
    fn relabel(&self, rewrite: Rewrite) -> Result<Applied, RelabelRefusal> {
        Committer::relabel(&self.inner, rewrite)
    }

    fn disk_full(&self, stop: &AtomicBool) -> bool {
        if self.check {
            self.slow(stop);
        }
        Committer::disk_full(&self.inner, stop)
    }

    fn register(&self, desc: &SeriesDesc, stop: &AtomicBool) -> Result<SeriesId, String> {
        Committer::register(&self.inner, desc, stop)
    }

    fn flush(&self, stop: &AtomicBool) -> Result<(), String> {
        if !self.check {
            self.slow(stop);
        }
        Committer::flush(&self.inner, stop)
    }
}

/// Whether an Explain asked while the writer is slow to answer the worker's flush (or with `check` its full-disk check)
/// takes its turn within 3 s, once that request began (`None`: it never began; the worker's status in the error).
fn explain_while_the_writer_is_slow(name: &str, check: bool) -> Result<bool, String> {
    let mut rig = Rig::new(name);
    let turns = Arc::new(crate::read_turns::ReadTurns::default());
    rig.turns = Some(Arc::clone(&turns));
    let slow = Arc::new(SlowFlush::new(rig.sender(), check));
    let mut worker = rig.worker(Arc::clone(&slow) as Arc<dyn Committer>);
    let deadline = Instant::now() + STATE_WAIT;
    while !slow.entered.load(Ordering::Acquire) && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(5));
    }
    let entered = slow.entered.load(Ordering::Acquire);
    let took = turns
        .explain(Instant::now() + Duration::from_secs(3))
        .is_some();
    slow.release.store(true, Ordering::Release);
    let status = worker.status();
    worker.stop();
    rig.shutdown();
    if entered {
        Ok(took)
    } else {
        Err(format!("the slow request never began: {status:?}"))
    }
}

/// Item 626's third review (626-correctness-1, BC-2203): the plan gives the read turn back while it waits for the writer
/// to commit the rows the online classifier ended (`WorkerHost::open_rows`), so an Explain asked during that wait takes
/// its turn before its deadline. Before, the flush ran with the turn held, and the Explain waited until its deadline
/// for as long as the writer took to commit.
#[test]
fn a_writer_slow_to_commit_the_live_rows_does_not_hold_the_read_turn() {
    assert_eq!(
        explain_while_the_writer_is_slow("relabel-slow-flush", false),
        Ok(true),
        "an Explain asked during the flush took its turn"
    );
}

/// Item 626's fourth review (turn-1, BC-2203): the worker checks for a full disk before each block without the read
/// turn, so an Explain asked while the writer is slow to answer that check takes its turn before its deadline. Before,
/// the check ran with the turn held, behind a blocking send to the writer's bounded queue, and the Explain waited until
/// its deadline for as long as the writer took to answer.
#[test]
fn a_writer_slow_to_answer_the_full_disk_check_does_not_hold_the_read_turn() {
    assert_eq!(
        explain_while_the_writer_is_slow("relabel-slow-check", true),
        Ok(true),
        "an Explain asked during the full-disk check took its turn"
    );
}

/// Item 626's third review (626-robustness-1, BC-2203): the flush for the live rows never waits for room in the
/// writer's queue unbounded: while the queue is full it asks again every [`QUEUE_RETRY`] and gives up at its timeout
/// with the queue's error, and at once when the worker stops. The full-disk check and a registration go through the
/// same retry (item 626's fourth review, turn-1).
#[test]
fn the_flush_for_the_live_rows_is_bounded_on_a_full_queue() {
    let timeout = Duration::from_millis(400);
    let asked = AtomicU32::new(0);
    let full = |_left: Duration| -> Result<(), String> {
        asked.fetch_add(1, Ordering::Relaxed);
        Err(QUEUE_FULL.to_owned())
    };
    let start = Instant::now();
    let answer = ask_within(full, &AtomicBool::new(false), timeout);
    let took = start.elapsed();
    let stopped_at = Instant::now();
    let stopped = ask_within(full, &AtomicBool::new(true), timeout);
    let stopped_took = stopped_at.elapsed();
    assert_eq!(
        (
            answer.is_err_and(|e| e.starts_with(QUEUE_FULL)),
            took >= timeout && took < timeout + Duration::from_secs(5),
            asked.load(Ordering::Relaxed) >= 3,
            stopped.is_err(),
            stopped_took < timeout,
        ),
        (true, true, true, true, true),
        "(the queue's error, given up at the timeout, asked again, an error on a stop, at once) took {took:?}, asked \
         {asked:?}, stopped after {stopped_took:?}"
    );
}

/// The writer thread over which the online classifier ends its open rows right after each flush: the note it leaves
/// shows none open. A host that read the note after the flush would read none open and miss them (neither committed by
/// that flush nor open in the note it read).
struct NotingFlush {
    inner: FrameSender,
    live: Arc<LiveLoad>,
}

impl Committer for NotingFlush {
    fn relabel(&self, rewrite: Rewrite) -> Result<Applied, RelabelRefusal> {
        Committer::relabel(&self.inner, rewrite)
    }

    fn disk_full(&self, _stop: &AtomicBool) -> bool {
        false
    }

    fn register(&self, desc: &SeriesDesc, stop: &AtomicBool) -> Result<SeriesId, String> {
        Committer::register(&self.inner, desc, stop)
    }

    fn flush(&self, stop: &AtomicBool) -> Result<(), String> {
        let flushed = Committer::flush(&self.inner, stop);
        self.live.note_open(crate::relabel::OpenRows::default());
        flushed
    }
}

/// Item 626's third review (626-tests-1, BC-3850): the worker's host reads the rows the online classifier holds open
/// from the live load the worker was given, before it has the writer commit (`WorkerHost::open_rows`). Over the store of
/// `relabel::tests::a_session_held_open_across_a_crash_tails_gap_makes_the_plan_wait`, the session noted open keeps
/// the 00:00 block pending (not ready), and without the note the block is rewritten. A host that dropped the note, or
/// read it after the flush (the note then shows none open), rewrites the block in both cases.
#[test]
fn the_worker_reads_the_rows_held_open_before_it_flushes_the_writer() {
    let outcome = |name: &str, noted: bool| {
        let crate::relabel::tests::HeldAcross { dir, db, held, .. } =
            crate::relabel::tests::held_open_across(name);
        let mut rig = Rig::open(dir, db);
        let live = Arc::new(LiveLoad::default());
        if noted {
            live.note_open(held);
        }
        let committer = Arc::new(NotingFlush {
            inner: rig.sender(),
            live: Arc::clone(&live),
        });
        let mut worker = rig.worker_with(committer, live, Arc::new(|| false));
        let deadline = Instant::now() + STATE_WAIT;
        let mut status = worker.status();
        while status.totals.blocks + status.totals.not_ready == 0 && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(20));
            status = worker.status();
        }
        worker.stop();
        rig.shutdown();
        (
            held.session.is_some(),
            status.totals.blocks,
            status.totals.not_ready,
        )
    };
    assert_eq!(
        (
            outcome("relabel-worker-open-noted", true),
            outcome("relabel-worker-open-none", false),
        ),
        ((true, 0, 1), (true, 1, 0)),
        "((a session held open, blocks rewritten, blocks not ready) with the note, without it)"
    );
}

/// Item 626's fourth review (openrows-1, BC-3861): an open row noted with a start at or before the floor (the analysed
/// group's last stored tick when the process started) is not on the stored timeline and does not count; one after it
/// does.
#[test]
fn an_open_row_that_starts_at_or_before_the_stored_data_does_not_count() {
    let floor = Timestamp::from_secs(T0 + 3600);
    let live = LiveLoad::default().with_floor(floor);
    let read = |episode: i64, session: i64| {
        live.note_open(crate::relabel::OpenRows {
            episode: Some(Timestamp::from_secs(T0 + episode)),
            session: Some(Timestamp::from_secs(T0 + session)),
        });
        live.open_rows()
    };
    assert_eq!(
        [read(3599, 3600), read(3600, 3601)],
        [
            crate::relabel::OpenRows::default(),
            crate::relabel::OpenRows {
                episode: None,
                session: Some(Timestamp::from_secs(T0 + 3601)),
            },
        ],
        "(an episode before the floor, a session at it), (an episode at it, a session after it)"
    );
}

/// Item 626's fourth review (openrows-1, BC-3861): the wall clock behind the stored records when the service starts
/// (a reset CMOS clock before Windows Time corrects it, a date set back). The online classifier labels ticks the writer
/// refuses and holds open rows that start before the stored data; over the store of
/// `relabel::tests::a_session_held_open_across_a_crash_tails_gap_makes_the_plan_wait`, its session open from 00:00 to
/// past the gap is such a row once the floor read from the store (`stored_floor`, the analysed group's sealed data to
/// 04:15) lies after its start, as `host.rs` reads it. With that floor the worker reads the stop at the crash tail's
/// gap and rewrites the block; before, the row kept the block pending, and in a block whose rows it was not across
/// it hid every stop and engine restart after its start, joining rows across crashes and restarts.
#[test]
fn a_row_held_open_from_before_the_stored_data_does_not_keep_the_block_pending() {
    let crate::relabel::tests::HeldAcross { dir, db, held, .. } =
        crate::relabel::tests::held_open_across("relabel-worker-open-floor");
    // keeps FULL: the writer only reads the floor as host.rs does and is dropped before the rig opens the store.
    let floor = stored_floor(
        &Writer::resume(
            perfy_store::db::open(&db, perfy_store::db::Access::ReadWrite).expect("open"),
            perfy_store::writer::StagePolicy::default(),
        )
        .expect("writer"),
    );
    let mut rig = Rig::open(dir, db);
    let live = Arc::new(LiveLoad::default().with_floor(floor));
    live.note_open(held);
    let mut worker = rig.worker_with(Arc::new(rig.sender()), live, Arc::new(|| false));
    let deadline = Instant::now() + STATE_WAIT;
    let mut status = worker.status();
    while status.totals.blocks + status.totals.not_ready == 0 && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(20));
        status = worker.status();
    }
    worker.stop();
    rig.shutdown();
    assert_eq!(
        (
            held.session.is_some_and(|s| s < floor),
            status.totals.blocks,
            status.totals.not_ready,
        ),
        (true, 1, 0),
        "(a session held open from before the floor, blocks rewritten, blocks not ready) floor {floor:?} held \
         {held:?}"
    );
}

/// Item 626's fifth review (626-robustness-1, BC-3861, BC-3862): the analytics thread gives every open episode start,
/// and the floor applies before the earliest is taken. An episode held open from before the stored data (the wall
/// clock behind the stored records at the start) does not hide the episodes opened after the floor on ticks the
/// writer stored: the earliest of those is noted. Before, the earliest of all was taken first, fell at or before the
/// floor, and no episode counted while the early one stayed open.
#[test]
fn an_episode_held_from_before_the_stored_data_does_not_hide_one_opened_after_it() {
    let floor = Timestamp::from_secs(T0 + 3600);
    let live = LiveLoad::default().with_floor(floor);
    live.note_open_starts(
        [3660, 3540, 3720].map(|s| Timestamp::from_secs(T0 + s)),
        Some(Timestamp::from_secs(T0 + 3590)),
    );
    assert_eq!(
        live.open_rows(),
        crate::relabel::OpenRows {
            episode: Some(Timestamp::from_secs(T0 + 3660)),
            session: None,
        },
        "episodes open from 1 min before the floor, 1 min and 2 min after it; a session from 10 s before it"
    );
}

/// Item 626's fifth review (626-tests-1, BC-2203): the relabel's full-disk check and its series registration on the
/// writer thread's sender do not wait for room in a full queue: they ask again while it is full and end once the
/// relabel stops, the check answering "not full" and the registration an error. A blocking send there (the code before
/// c61b8e395) held the read turn with no time limit; here it never returns while the queue stays full.
#[test]
fn the_full_disk_check_and_a_registration_end_on_a_stop_while_the_writers_queue_is_full() {
    let (sender, queue) = writer_thread::unread(1);
    sender
        .try_event(perfy_store::event::Event::Suspend {
            ts: Timestamp::from_secs(T0),
        })
        .expect("the queue is filled");
    let desc = SeriesDesc {
        key: perfy_model::identity::SeriesKey {
            metric: perfy_model::identity::MetricName::new("label.test").expect("metric"),
            entity: EntityKey::system(),
            source: perfy_model::identity::SourceName::new("synthetic").expect("source"),
        },
        unit: perfy_model::units::Unit::Count,
        kind: perfy_model::identity::SeriesKind::Gauge,
        resolution: perfy_model::units::Resolution::new(1.0).expect("lsb"),
        counter_bits: None,
    };
    let stop = Arc::new(AtomicBool::new(false));
    let (done_tx, done_rx) = std::sync::mpsc::channel();
    let asking = {
        let stop = Arc::clone(&stop);
        std::thread::spawn(move || {
            let full = Committer::disk_full(&sender, &stop);
            let registered = Committer::register(&sender, &desc, &stop);
            let _ = done_tx.send((full, registered.is_err()));
        })
    };
    // Both requests are still asking while the queue stays full (a stop ends them, not an answer).
    let early = done_rx.recv_timeout(Duration::from_millis(300)).ok();
    stop.store(true, Ordering::Release);
    let answered = done_rx.recv_timeout(Duration::from_secs(5)).ok();
    drop(queue);
    let _ = asking.join();
    assert_eq!(
        (early, answered),
        (None, Some((false, true))),
        "(an answer within 300 ms of a full queue, the answers within 5 s of the stop: (disk full, registration failed))"
    );
}

/// Item 626's fifth review (626-tests-2, BC-3861): the floor read from the writer as the process starts
/// (`stored_floor`) is the analysed group's last tick in the open block when that tick is after its sealed-until mark,
/// as after a crash (the staged ticks replayed into the open block), and the latest time when the mark cannot be read
/// (no open row counts). An open row that starts between the sealed mark and the open block's last tick does not
/// count; one after that tick does.
#[test]
fn the_floor_is_the_open_blocks_last_tick_or_the_latest_time_when_the_seal_mark_cannot_be_read() {
    let mut h = crate::analytics::tests::Harness::new("relabel-worker-floor-open-block", true);
    for t in 0..30 {
        h.feed(&crate::analytics::tests::second(t, 1000));
    }
    h.stop();
    // keeps FULL: the writer only reads the floor as host.rs does, and its store is dropped with the test.
    let writer = Writer::resume(
        perfy_store::db::open(&h.dir.join("perfy.db"), perfy_store::db::Access::ReadWrite)
            .expect("open"),
        perfy_store::writer::StagePolicy::default(),
    )
    .expect("writer");
    let unsealed = stored_floor(&writer);
    writer
        .connection()
        .execute(
            "INSERT OR REPLACE INTO job_state (name, done_until) VALUES (?1, ?2)",
            (
                perfy_store::seal::sealed_until_key(crate::analytics::ANALYSED_GROUP),
                Timestamp::from_secs(T0 + 10).micros(),
            ),
        )
        .expect("seal mark");
    let behind_seal = stored_floor(&writer);
    let live = LiveLoad::default().with_floor(behind_seal);
    live.note_open_starts(
        [Timestamp::from_secs(T0 + 20)],
        Some(Timestamp::from_secs(T0 + 30)),
    );
    let open = live.open_rows();
    writer
        .connection()
        .execute("DROP TABLE job_state", [])
        .expect("drop the marks");
    let unreadable = stored_floor(&writer);
    let last = Timestamp::from_secs(T0 + 29);
    assert_eq!(
        (unsealed, behind_seal, open, unreadable),
        (
            last,
            last,
            crate::relabel::OpenRows {
                episode: None,
                session: Some(Timestamp::from_secs(T0 + 30)),
            },
            Timestamp::from_micros(i64::MAX),
        ),
        "(no seal mark, a seal mark at 10 s, the rows open from 20 s and 30 s, an unreadable mark) over ticks 0 to 29 s"
    );
}

/// Sets one row of the label block at `start` to `bytes` zero bytes, as a damaged or tampered store holds it: the ticks
/// row (`metric` `None`) or the chunk of the label series `metric`.
fn oversize_label_row(db: &Path, start: Timestamp, metric: Option<&str>, bytes: usize) {
    let conn = perfy_store::db::open(db, perfy_store::db::Access::ReadWrite).expect("open");
    let (bytes, group) = (
        i64::try_from(bytes).expect("size"),
        i64::from(perfy_store::relabel::LABEL_GROUP_ID.0),
    );
    let changed = match metric {
        None => conn.execute(
            "UPDATE raw_ticks SET data = zeroblob(?1) WHERE sample_group = ?2 AND block_start = ?3",
            (bytes, group, start.micros()),
        ),
        Some(metric) => conn.execute(
            "UPDATE raw_chunk SET data = zeroblob(?1) WHERE block_start = ?3 AND series = \
             (SELECT s.id FROM series s JOIN metric m ON m.id = s.metric WHERE s.sample_group = ?2 \
             AND m.name = ?4)",
            (bytes, group, start.micros(), metric),
        ),
    }
    .expect("oversize");
    assert_eq!(changed, 1, "{metric:?} at {start:?}");
}

/// Item 518: the 04:00 block's `label.version` chunk and the 00:00 block's `label.confidence` chunk one byte longer
/// than a chunk's size cap (refused unread). Neither block can be planned: each is recorded as kept for the version,
/// as a block whose rows do not decode (the kept record of the 04:00 block knows its version chunk by its row and
/// length), and the pass ends with nothing skipped. Before, both refusals were transient errors: each block was
/// planned three times (the 00:00 block replayed in full each time), then skipped until the process restarted,
/// never recorded.
#[test]
fn blocks_whose_label_chunks_exceed_their_cap_are_kept_and_the_pass_ends() {
    let over = perfy_store::chunk::MAX_BLOB + 1;
    let mut rig = Rig::damaged("relabel-oversized-chunks", |db| {
        oversize_label_row(
            db,
            Timestamp::from_secs(T0 + 4 * 3600),
            Some("label.version"),
            over,
        );
        oversize_label_row(db, Timestamp::from_secs(T0), Some("label.confidence"), over);
    });
    let mut worker = rig.worker(Arc::new(rig.sender()));
    let ended = rig.wait_for_the_end();
    let status = worker.status();
    worker.stop();
    rig.shutdown();
    assert_eq!(
        (
            ended,
            status.totals.failed,
            status.totals.transient,
            crate::relabel::skipped_blocks(),
            pending_starts(&rig.db),
        ),
        (true, 2, 0, 0, Vec::new()),
        "{status:?}"
    );
}

/// Item 613 (BC-3864; refused-1 of the security review of 2026-12-28): the 04:00 block's label block holds more ticks
/// than a day of the 1 s grid (refused as one that cannot be relabelled, with its measurements intact). The block is
/// recorded as kept, and Advice's Inputs line says that Perfy could not redo its labels and that the service log names
/// why; before, it said that the measurements were "gone or unreadable", which is false for a refusal by size.
#[test]
fn a_block_refused_for_its_size_is_kept_and_the_inputs_line_does_not_blame_the_measurements() {
    let start = Timestamp::from_secs(T0 + 4 * 3600);
    let mut rig = Rig::damaged("relabel-refused-size", |db| {
        widen_label_block(db, start, crate::relabel::LABEL_BLOCK_TICKS + 1);
    });
    let mut worker = rig.worker(Arc::new(rig.sender()));
    let ended = rig.wait_for_the_end();
    let status = worker.status();
    worker.stop();
    rig.shutdown();
    let view = perfy_store::view::StoreView::open(&rig.db).expect("view");
    let line = crate::relabel::inputs_line(
        &view,
        Timestamp::from_secs(0),
        Timestamp::from_secs(T0 + 3 * 86_400),
        30,
    )
    .unwrap_or_default();
    assert_eq!(
        (
            ended,
            status.totals.failed,
            line.contains(
                " s keep the labels of an older version (Perfy could not redo them; the service log names why)"
            ),
            line.contains("gone") || line.contains("unreadable"),
        ),
        (true, 1, true, false),
        "{status:?}
{line}"
    );
}

/// Item 518: the 00:00 block's ticks row one byte longer than its size cap (refused unread). The block can be neither
/// planned nor recorded as kept (the record must find that row unchanged): it is failed once and skipped until the
/// process restarts, the 04:00 block is relabelled and the pass ends. Before, the refusal was a transient error,
/// planned three times before the block was skipped.
#[test]
fn a_block_whose_ticks_row_exceeds_its_cap_is_skipped_at_once_and_the_pass_ends() {
    let first = Timestamp::from_secs(T0);
    let mut rig = Rig::damaged("relabel-oversized-ticks", |db| {
        oversize_label_row(db, first, None, perfy_store::ticks::MAX_BLOB + 1);
    });
    let ticks = listing(&rig.db)
        .blocks
        .iter()
        .find(|b| b.start == first)
        .map(|b| b.tick_count);
    let mut worker = rig.worker(Arc::new(rig.sender()));
    let ended = rig.wait_for_the_end();
    let status = worker.status();
    worker.stop();
    rig.shutdown();
    assert_eq!(
        (
            ended,
            (
                status.totals.failed,
                status.totals.transient,
                status.totals.blocks
            ),
            crate::relabel::skipped_blocks(),
            pending_starts(&rig.db),
            status.progress.map(|p| (p.left(), Some(p.skipped))),
        ),
        (true, (1, 0, 1), 1, vec![first], Some((0, ticks))),
        "{status:?}"
    );
}

/// Stores a raw inventory row `data` taken at `secs` after T0 in `db`.
fn inventory_row(db: &Path, secs: i64, data: &[u8]) {
    let conn = perfy_store::db::open(db, perfy_store::db::Access::ReadWrite).expect("open");
    conn.execute(
        "INSERT INTO inventory_snapshot (ts, data) VALUES (?1, ?2)",
        (Timestamp::from_secs(T0 + secs).micros(), data),
    )
    .expect("row");
}

/// Runs a worker on `rig` until its pass ends, logging at the Info level: whether it ended, its status and the lines
/// it logged.
fn logged_pass(rig: &mut Rig) -> (bool, Status, Vec<String>) {
    let memory = perfy_model::log::Memory::default();
    let log = crate::logging::null();
    log.set_level(perfy_model::log::Level::Info);
    log.add_target(
        Box::new(memory.clone()),
        perfy_model::log::Level::Info,
        false,
    );
    let mut worker = rig.worker_logging(
        Arc::new(rig.sender()),
        Arc::new(LiveLoad::default()),
        Arc::new(|| false),
        log,
    );
    let ended = rig.wait_for_the_end();
    let status = worker.status();
    worker.stop();
    rig.shutdown();
    (ended, status, memory.lines())
}

/// Item 517 (BC-3329, 517-correctness-1): an inventory row that does not decode at 03:50, within the replays of both
/// blocks, and one at 06:00 for another reason, after the last second both replays step (04:23) and within the 24 h
/// that their reads of the facts reach. Each block is relabelled from the facts of the snapshot before the 03:50 row,
/// and the worker logs each with that row alone and its reason, and counts both in the pass's totals, where the replay
/// left the rows out without a word. The 06:00 row changed nothing that either replay stepped: counted over the read's
/// whole range, each block named 2 rows with the 06:00 row's reason.
#[test]
fn a_block_replayed_without_an_inventory_snapshot_is_logged_and_counted() {
    let mut rig = Rig::damaged("relabel-facts-left-out", |db| {
        inventory_row(db, 4 * 3600 - 600, &[0x09]);
        inventory_row(db, 6 * 3600, &[0x01, 0x05]);
    });
    let (ended, status, lines) = logged_pass(&mut rig);
    let left_out = |block: &str| {
        let line = format!(
            "block {block} relabelled: 1 stored inventory snapshot(s) could not be read (the newest: invalid data: \
             inventory snapshot version): their machine facts were not applied"
        );
        lines.iter().filter(|l| l.ends_with(&line)).count()
    };
    assert_eq!(
        (
            ended,
            (status.totals.blocks, status.totals.facts_left_out),
            left_out("2026-10-04T04:00:00Z"),
            left_out("2026-10-04T00:00:00Z"),
            lines
                .iter()
                .any(|l| l.contains("2 block(s) replayed without all of their inventory snapshots")),
        ),
        (true, (2, 2), 1, 1, true),
        "{status:?}\n{lines:#?}"
    );
}

/// Item 517 (517-tests-3): a minute of an idle desktop in each of four 4 h blocks from 04:00, and an inventory row that
/// does not decode at 01:00, newer than the snapshot stored before the start and older than every replay's range: it
/// is the snapshot in effect at the start of every block, so each block is replayed without it. The pass's totals
/// count the four blocks, and the worker logs only the first three of the pass ([`LOG_LIMIT`]), not one line per
/// block of a store whose every later block counts the row.
#[test]
fn only_the_first_blocks_of_a_pass_replayed_without_an_inventory_snapshot_are_logged() {
    let inputs: Vec<_> = [4, 8, 12, 16]
        .into_iter()
        .flat_map(|h| {
            crate::relabel::tests::f10d(h * 3600 + 600)
                .into_iter()
                .take(60)
        })
        .collect();
    let h = live("relabel-facts-log-limit-live", &inputs, false);
    let dir = TestDir::new("relabel-facts-log-limit");
    let db = copy(&h.dir.join("perfy.db"), &dir);
    age(&db);
    assert_eq!(pending_starts(&db).len(), 4);
    inventory_row(&db, 3600, &[0x09]);
    let mut rig = Rig::open(dir, db);
    let (ended, status, lines) = logged_pass(&mut rig);
    let logged = lines
        .iter()
        .filter(|l| l.contains(" relabelled: 1 stored inventory snapshot(s) could not be read"))
        .count();
    assert_eq!(
        (
            ended,
            (status.totals.blocks, status.totals.facts_left_out),
            logged
        ),
        (true, (4, 4), 3),
        "{status:?}\n{lines:#?}"
    );
}

/// The listing of `db` for this build's version.
fn listing(db: &Path) -> Listing {
    pending(db, perfy_analyze::record::CLASSIFIER_VERSION).expect("listing")
}

/// RELABEL-PROGRESS (DEC-170): a listing's progress counts the ticks of the pending blocks as left and those of the
/// skipped ones apart, out of every sealed label tick; absurd stored counts saturate and the total is never below
/// what is left.
#[test]
fn the_progress_of_a_listing_counts_pending_and_skipped_ticks() {
    let rig = Rig::new("relabel-progress-listing");
    let found = listing(&rig.db);
    let ticks: Vec<u64> = found.blocks.iter().map(|b| b.tick_count).collect();
    let skipped: HashSet<i64> = found
        .blocks
        .iter()
        .take(1)
        .map(|b| b.start.micros())
        .collect();
    let absurd = Listing {
        blocks: vec![
            PendingBlock {
                start: Timestamp::from_secs(T0),
                tick_count: u64::MAX,
            },
            PendingBlock {
                start: Timestamp::from_secs(T0 + 3600),
                tick_count: 5,
            },
        ],
        sealed_to: None,
        total: 3,
    };
    assert_eq!(
        [
            listed_progress(&found, &HashSet::new()),
            listed_progress(&found, &skipped),
            listed_progress(&absurd, &HashSet::new()),
        ],
        [
            Progress {
                total: found.total,
                pending: ticks.iter().sum(),
                skipped: 0,
                in_block: 0
            },
            Progress {
                total: found.total,
                pending: ticks[1],
                skipped: ticks[0],
                in_block: 0
            },
            Progress {
                total: u64::MAX,
                pending: u64::MAX,
                skipped: 0,
                in_block: 0
            },
        ],
        "{ticks:?} of {}",
        found.total
    );
}

/// RELABEL-PROGRESS (DEC-170): what the self-cost series show of the worker's state: nothing before the first
/// listing; the progress in the block counts as done; a worker idle with blocks left waits, one with nothing left
/// shows no pause; absurd counts give no negative or overflowing value.
#[test]
fn the_published_progress_follows_the_state_and_clamps_absurd_counts() {
    let progress = |total, pending, skipped, in_block| {
        Some(Progress {
            total,
            pending,
            skipped,
            in_block,
        })
    };
    let state = |phase, progress| Status {
        phase,
        progress,
        ..Status::default()
    };
    let note = |done, pending, in_block, pause| {
        Some(RelabelNote {
            done,
            pending,
            in_block,
            pause,
        })
    };
    let cases = [
        state(Phase::Working, None),
        state(Phase::Working, progress(100, 40, 10, 15)),
        state(Phase::Paused(RelabelPause::Game), progress(100, 40, 0, 0)),
        state(Phase::Idle, progress(100, 40, 0, 0)),
        state(Phase::Idle, progress(100, 0, 0, 0)),
        state(Phase::Working, progress(10, 40, 30, 50)),
        state(Phase::Idle, progress(u64::MAX, u64::MAX, u64::MAX, 0)),
    ];
    assert_eq!(
        cases.iter().map(published).collect::<Vec<_>>(),
        [
            None,
            note(65, 25, 15, RelabelPause::None),
            note(60, 40, 0, RelabelPause::Game),
            note(60, 40, 0, RelabelPause::Waiting),
            note(100, 0, 0, RelabelPause::None),
            note(0, 0, 40, RelabelPause::None),
            note(0, u64::MAX, 0, RelabelPause::Waiting),
        ]
    );
}

/// RELABEL-PROGRESS (DEC-170): on a real store the worker starts from the listing, never goes back while it works
/// through the blocks, and ends the pass with nothing left and every sealed tick done.
#[test]
fn the_worker_counts_the_store_down_to_nothing_left() {
    let mut rig = Rig::new("relabel-progress-pass");
    let at_start = listed_progress(&listing(&rig.db), &HashSet::new());
    let mut worker = rig.worker(Arc::new(rig.sender()));
    let mut seen = Vec::new();
    let deadline = Instant::now() + STATE_WAIT;
    while !rig.ended.load(Ordering::Relaxed) && Instant::now() < deadline {
        if let Some(p) = worker.status().progress {
            seen.push(p.left());
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    let status = worker.status();
    worker.stop();
    rig.shutdown();
    assert!(at_start.pending > 0 && at_start.total >= at_start.pending);
    assert_eq!(
        (
            seen.first().is_none_or(|first| *first <= at_start.pending),
            seen.windows(2).all(|w| w[1] <= w[0]),
            status.progress,
            published(&status).map(|n| (n.done, n.pending)),
        ),
        (
            true,
            true,
            Some(Progress {
                pending: 0,
                ..at_start
            }),
            Some((at_start.total, 0)),
        ),
        "{status:?}, {} readings",
        seen.len()
    );
}

/// RELABEL-PROGRESS (DEC-170): a worker held by a game in the last minute, or by the battery, says so with its
/// progress (everything pending still left) and does no work meanwhile.
#[test]
fn a_worker_held_by_a_game_or_the_battery_says_why_with_its_progress() {
    let mut rig = Rig::new("relabel-progress-paused");
    let at_start = listed_progress(&listing(&rig.db), &HashSet::new());
    let game = Arc::new(LiveLoad::default());
    game.note(&label(0, State::Capped, Some(Workload::Game)), &[]);
    let held = |live: Arc<LiveLoad>, battery: bool| {
        let mut worker = rig.worker_with(Arc::new(rig.sender()), live, Arc::new(move || battery));
        let deadline = Instant::now() + STATE_WAIT;
        while matches!(worker.status().phase, Phase::Idle | Phase::Working)
            && Instant::now() < deadline
        {
            std::thread::sleep(Duration::from_millis(10));
        }
        let status = worker.status();
        worker.stop();
        (published(&status), status.totals.busy)
    };
    let by_game = held(game, false);
    let by_battery = held(Arc::new(LiveLoad::default()), true);
    rig.shutdown();
    let note = |pause| {
        Some(RelabelNote {
            done: at_start.done(),
            pending: at_start.pending,
            in_block: 0,
            pause,
        })
    };
    assert_eq!(
        [by_game, by_battery],
        [
            (note(RelabelPause::Game), Duration::ZERO),
            (note(RelabelPause::Battery), Duration::ZERO)
        ]
    );
}

/// Regression (N125-SR-02): the progress the worker published is withdrawn when its thread ends, so the series are
/// not written on as if it still ran; the guard also clears it when the thread unwinds. One process per test
/// (nextest), so the process-wide note is this test's own.
#[test]
fn the_progress_is_withdrawn_when_the_relabel_thread_ends() {
    use perfy_collect::providers::self_cost::{note_relabel, relabel_note};
    let mut rig = Rig::new("relabel-progress-ends");
    let live = Arc::new(LiveLoad::default());
    // Held by a game: the worker publishes its progress, then waits.
    live.note(&label(0, State::Capped, Some(Workload::Game)), &[]);
    let mut worker = rig.worker_with(Arc::new(rig.sender()), live, Arc::new(|| false));
    let deadline = Instant::now() + STATE_WAIT;
    while relabel_note().is_none_or(|n| n.pause != RelabelPause::Game) && Instant::now() < deadline
    {
        std::thread::sleep(Duration::from_millis(10));
    }
    let running = relabel_note().map(|n| n.pause);
    worker.stop();
    let stopped = relabel_note();
    rig.shutdown();
    note_relabel(RelabelNote {
        done: 1,
        pending: 1,
        in_block: 0,
        pause: RelabelPause::None,
    });
    let unwound = std::thread::spawn(|| {
        let _clear = ClearNote;
        panic!("injected fault: the relabel thread");
    })
    .join()
    .is_err();
    assert_eq!(
        (running, stopped, unwound, relabel_note()),
        (Some(RelabelPause::Game), None, true, None)
    );
}

/// Item 255 (P-F03): the worker's waits are parked, not polled every 100 ms. A wait ends at its time; an unpark
/// without a stop does not end it; a stop with an unpark ends a wait of ten minutes at once; and a stop set before
/// the wait is seen without a park.
#[test]
fn a_parked_wait_ends_at_its_time_or_at_once_on_a_stop() {
    let stop = Arc::new(AtomicBool::new(false));
    let t = Instant::now();
    assert!(wait(&stop, Duration::from_millis(150)));
    assert!(
        t.elapsed() >= Duration::from_millis(150),
        "{:?}",
        t.elapsed()
    );
    // An unpark without a stop: the wait goes on to its time.
    let waiter = std::thread::current();
    let poke = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(50));
        waiter.unpark();
    });
    let t = Instant::now();
    assert!(wait(&stop, Duration::from_millis(300)));
    assert!(
        t.elapsed() >= Duration::from_millis(300),
        "{:?}",
        t.elapsed()
    );
    poke.join().expect("poke");
    // A stop with an unpark ends a long wait at once.
    let waiter = std::thread::current();
    let stopper = {
        let stop = Arc::clone(&stop);
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(100));
            stop.store(true, Ordering::Release);
            waiter.unpark();
        })
    };
    let t = Instant::now();
    assert!(!wait(&stop, Duration::from_secs(600)));
    assert!(t.elapsed() < Duration::from_secs(5), "{:?}", t.elapsed());
    stopper.join().expect("stopper");
    // A stop set before the wait: no park.
    let t = Instant::now();
    assert!(!wait(&stop, Duration::from_secs(600)));
    assert!(t.elapsed() < Duration::from_secs(1), "{:?}", t.elapsed());
}

/// Item 255 (P-F03): a worker with nothing to relabel waits parked for its next look at the store, ten minutes
/// later; a stop ends that wait at once (it woke every 100 ms to read the stop flag).
#[test]
fn a_stop_ends_an_idle_worker_at_once() {
    let dir = TestDir::new("relabel-worker-idle");
    let db = dir.join("perfy.db");
    let w = Writer::resume(
        perfy_store::db::open(&db, perfy_store::db::Access::ReadWrite).expect("open"),
        perfy_store::writer::StagePolicy::default(),
    )
    .expect("writer");
    crate::analytics::tests::no_flush(&w);
    let clock: Arc<dyn Clock> = Arc::new(ManualClock::new(Timestamp::from_secs(T0)));
    let handle = writer_thread::spawn(
        w,
        ThreadConfig {
            maintenance_every: None,
            ..ThreadConfig::new(clock)
        },
    )
    .expect("writer thread");
    let mut worker = Worker::spawn(Options {
        db: db.clone(),
        sender: Arc::new(handle.sender()),
        config: Arc::new(ClassifierConfig::default),
        live: Arc::new(LiveLoad::default()),
        on_battery: Arc::new(|| false),
        log: crate::logging::null(),
        budget: BUDGET,
        version: perfy_analyze::record::CLASSIFIER_VERSION,
        on_pass_end: None,
        idle_wait: Duration::from_secs(600),
        turns: None,
    })
    .expect("worker");
    // The first look at the store finds nothing; the worker then waits for the next one.
    let listed = Instant::now();
    while worker.status().progress.is_none() && listed.elapsed() < Duration::from_secs(20) {
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(
        worker.status().progress.is_some(),
        "the store was not listed"
    );
    std::thread::sleep(Duration::from_millis(200));
    let t = Instant::now();
    assert!(
        worker.stop_within(Duration::from_secs(5)),
        "the idle worker did not end"
    );
    assert!(t.elapsed() < Duration::from_secs(2), "{:?}", t.elapsed());
    handle.shutdown().expect("shutdown");
}
