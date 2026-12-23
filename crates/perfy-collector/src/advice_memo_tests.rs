//! Item 503: Advice evaluations that share the worker's memo of sealed process blocks ([`crate::advice_memo`]) equal
//! fresh evaluations, as an [`Evaluation`] and as the rendered `Advice` reply: on an unchanged store, after more
//! ticks and a new seal, after retention deleted old blocks, when D4's wanted seconds of a kept block changed, and
//! after a failed or an interrupted block read. The memo is used only for sealed blocks, never keeps a failed or
//! interrupted read, and leaves the evaluation's bound of block reads refusing the same hours. Through the worker's
//! evaluation (`advice_bg::memo_evaluate`), a second evaluation reads no sealed block, the old blocks are dropped, and
//! an evaluation as of a time ahead leaves the next one as of now its blocks. A kept block damaged in place under the
//! same identity is answered as it was read (the documented exception).
//!
//! The store: process rows each second in the analysed group (four services of equal size, whose ties the holders
//! break, a browser, prime95.exe 14:00-15:00 UTC and a game 19:00-23:00 UTC), and every 5 s the memory series and
//! the labels with COMMIT ON under both: during the game the commit is at 95 % of its limit (D4's high seconds, whose
//! holders the reads keep); under prime95.exe it is the day's highest in bytes, 96 GiB, but 75 % of a limit grown to
//! 128 GiB, so that the daily peaks of D4 and H1-01 depend on its stress-tool seconds, not on D4's wanted seconds.
//! D4, H1-01 and the cross scan all read process blocks.

use crate::advice_cmd::{
    Evaluation, HourHolders, HourRows, StressHours, evaluate_bounded, evaluate_fresh, evaluate_kept,
};
use crate::advice_memo::{BlockKey, StressMemo, first_hour_read};
use crate::ipc::advice_bg::{Job, memo_evaluate};
use perfy_analyze::label::State;
use perfy_analyze::synth;
use perfy_analyze::workload::Workload;
use perfy_model::frame::{GroupFrame, GroupId, Sample, SampleFlags};
use perfy_model::identity::{EntityKey, SeriesId};
use perfy_model::inventory::Snapshot;
use perfy_model::metrics;
use perfy_model::process::{Activity, OtherBucket, ProcessRow, ProcessSection, ProcessTick};
use perfy_model::time::Timestamp;
use perfy_store::db::{Access, open};
use perfy_store::jobs::JobPolicy;
use perfy_store::shared_open::SharedOpenBlock;
use perfy_store::view::StoreView;
use perfy_store::writer::{StagePolicy, Writer};
use perfy_testkit::TestDir;
use std::path::PathBuf;
use std::sync::Arc;

const DAY: i64 = 86_400;
const H: i64 = 3_600;
const GIB: u64 = 1 << 30;
/// 2026-10-03 00:00 UTC.
const T0: i64 = 1_790_985_600;

fn ts(s: i64) -> Timestamp {
    Timestamp::from_secs(s)
}

/// The UTC hour (since 1970) of the second `s`.
fn hour(s: i64) -> i64 {
    s.div_euclid(H)
}

/// The main process of a second: its PID, image and private bytes.
type Main = (u64, &'static str, u64);

/// What runs in the second `t`: the main process, the commit and its limit (GiB) and the workload label.
fn phase(t: i64) -> (Option<Main>, (f64, f64), Workload) {
    match t.rem_euclid(DAY) / H {
        14 => (
            Some((4000, "prime95.exe", 8 * GIB)),
            (96.0, 128.0),
            Workload::Other,
        ),
        19..=22 => (
            Some((2000, "game.exe", 6 * GIB)),
            (0.95 * 64.0, 64.0),
            Workload::Game,
        ),
        _ => (None, (0.4 * 64.0, 64.0), Workload::Other),
    }
}

fn row(pid: u64, image: &str, private: u64) -> ProcessRow {
    ProcessRow {
        pid,
        create_time: pid as i64,
        parent_pid: 4,
        image: Arc::from(image),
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
    }
}

fn sample(v: f64) -> Sample {
    Sample {
        value: Some(v),
        flags: SampleFlags::NONE,
    }
}

/// A store being written: the writer stays open, so that a test can add ticks, seal and run the daily job between
/// evaluations.
struct Store {
    w: Writer,
    /// A series of the analysed group, so that its frames carry a sample.
    fast: SeriesId,
    mem: Vec<SeriesId>,
    labels: Vec<SeriesId>,
    /// The next second to write.
    next: i64,
    db: PathBuf,
    _dir: TestDir,
}

impl Store {
    fn new(name: &str) -> Store {
        let dir = TestDir::new(name);
        let data = dir.join("data");
        std::fs::create_dir_all(&data).expect("data directory");
        let db = data.join(crate::datadir::DB_FILE);
        let conn = open(&db, Access::ReadWrite).expect("open");
        let policy = StagePolicy {
            interval_us: 600_000_000,
            max_pending_samples: 1 << 18,
            ..StagePolicy::default()
        };
        let mut w = Writer::new(conn, policy);
        crate::analytics::tests::no_flush(&w);
        let snapshot = Snapshot::new(ts(T0), synth::reference_facts()).expect("snapshot");
        w.record_inventory(&snapshot).expect("inventory");
        let (g1, g2) = (crate::analytics::ANALYSED_GROUP, GroupId(2));
        w.register_group(g1, "fast", 1_000_000).expect("group");
        w.register_group(g2, "slow", 5_000_000).expect("group");
        let mut reg = |metric: &str, entity: EntityKey, source: &str, g: GroupId| {
            let d = metrics::desc(metric, entity, source).expect("series");
            w.register_series(&d, g, ts(T0)).expect("register")
        };
        let fast = reg("cpu.freq.actual", EntityKey::cpu_package(0), "pdh-cpu", g1);
        let mem = [
            "mem.commit",
            "mem.commit.limit",
            "mem.total",
            "mem.available",
        ]
        .iter()
        .map(|m| reg(m, EntityKey::memory(), "pdh-mem", g2))
        .collect();
        let sys = EntityKey::system;
        let labels = vec![
            reg("label.state", sys(), "analytics", g2),
            reg("label.workload", sys(), "analytics", g2),
            reg("label.confidence", sys(), "analytics", g2),
            reg("label.tags", sys(), "analytics", g2),
            reg("label.version", sys(), "analytics", g2),
            reg("label.role.commit", EntityKey::memory(), "analytics", g2),
        ];
        Store {
            w,
            fast,
            mem,
            labels,
            next: T0,
            db,
            _dir: dir,
        }
    }

    /// Writes every second up to `until` (excluded) and commits it as stage rows.
    fn write_until(&mut self, until: i64) {
        let (g1, g2) = (crate::analytics::ANALYSED_GROUP, GroupId(2));
        let gib = GIB as f64;
        for t in self.next..until {
            let (main, (commit, limit), workload) = phase(t);
            let mut rows: Vec<ProcessRow> = ["svc0.exe", "svc1.exe", "svc2.exe", "svc3.exe"]
                .iter()
                .zip(100u64..)
                .map(|(image, pid)| row(pid, image, 64 << 20))
                .collect();
            rows.push(row(3000, "browser.exe", 2 * GIB));
            if let Some((pid, image, bytes)) = main {
                rows.push(row(pid, image, bytes));
            }
            let section = ProcessSection {
                group: g1,
                tick: ts(t),
                activity: Activity::Unknown,
                data: ProcessTick {
                    rows,
                    other: OtherBucket::default(),
                    foreground: None,
                },
            };
            let frame = GroupFrame {
                group: g1,
                tick: ts(t),
                samples: vec![(self.fast, sample(3e9))],
            };
            self.w
                .accept_with_processes(&frame, Some(&section))
                .expect("accept");
            if t.rem_euclid(5) == 0 {
                let state = if main.is_some() {
                    State::Limited
                } else {
                    State::Idle
                };
                let on = if main.is_some() { 1.0 } else { 0.0 };
                let mut samples: Vec<(SeriesId, Sample)> = self
                    .mem
                    .iter()
                    .zip([commit * gib, limit * gib, 32.0 * gib, 8.0 * gib])
                    .chain(self.labels.iter().zip([
                        f64::from(state.code()),
                        f64::from(workload.code()),
                        0.8,
                        0.0,
                        1.0,
                        on,
                    ]))
                    .map(|(id, v)| (*id, sample(v)))
                    .collect();
                samples.sort_by_key(|(id, _)| *id);
                self.w
                    .accept(&GroupFrame {
                        group: g2,
                        tick: ts(t),
                        samples,
                    })
                    .expect("accept");
            }
        }
        self.next = self.next.max(until);
        self.w.stage().expect("stage");
    }

    /// The daily job as of `now` (it seals every block before the block of `now`).
    fn daily(&mut self, now: i64, policy: &JobPolicy) {
        self.w.run_daily(ts(now), policy).expect("daily job");
    }

    fn view(&self) -> StoreView {
        StoreView::open(&self.db).expect("view")
    }

    /// Three days of data, sealed and rolled up by the daily job at their end.
    fn three_days(name: &str) -> Store {
        let mut store = Store::new(name);
        store.write_until(T0 + 3 * DAY);
        store.daily(T0 + 3 * DAY, &JobPolicy::default());
        store
    }
}

/// An evaluation and what it read through its stress-tool hours ([`crate::advice_cmd::stress_inputs`]): D4's memory
/// read, the telemetry and its notes. The inputs are compared too, since a rule may leave a difference in them out
/// of its items (H1-01's peaks size a RAM purchase only when one is due).
type Outcome = (
    Evaluation,
    (
        crate::advice_cmd::MemoryRead,
        perfy_analyze::advice::workload_rules::WorkloadTelemetry,
        crate::workload_cmd::ReadNotes,
    ),
);

/// The outcome as of `now` through `hours` on a view of its own, and the evaluation `evaluate` gives.
fn outcome(
    store: &Store,
    now: i64,
    hours: &StressHours,
    evaluate: impl FnOnce(&StoreView) -> Evaluation,
) -> Outcome {
    let view = store.view();
    let inputs = crate::advice_cmd::stress_inputs(&view, ts(now), hours).expect("inputs");
    (evaluate(&view), inputs)
}

/// The outcome as of `now` with `memo` (the evaluation through the worker's entry, `evaluate_kept`, then the inputs
/// through the memo) and a fresh one.
fn kept_and_fresh(store: &Store, now: i64, memo: &Arc<StressMemo>) -> (Outcome, Outcome) {
    let kept = {
        let view = store.view();
        let evaluation = evaluate_kept(&view, ts(now), None, memo, ts(now)).expect("kept");
        let hours = StressHours::with_memo(Arc::clone(memo));
        let inputs = crate::advice_cmd::stress_inputs(&view, ts(now), &hours).expect("inputs");
        (evaluation, inputs)
    };
    let fresh = outcome(store, now, &StressHours::default(), |view| {
        evaluate_fresh(view, ts(now), None).expect("fresh")
    });
    (kept, fresh)
}

/// The `Advice` replies as of `now` rendered with `memo` and without (the worker's and the pool's path).
fn replies(
    store: &Store,
    now: i64,
    memo: &Arc<StressMemo>,
) -> (
    perfy_wire::advice::AdviceReply,
    perfy_wire::advice::AdviceReply,
) {
    let shared = Arc::new(SharedOpenBlock::new());
    let advice = |memo: Option<(&Arc<StressMemo>, Timestamp)>| {
        crate::ipc::advice_wire::advice(&store.db, &shared, ts(now), None, memo).expect("reply")
    };
    (advice(Some((memo, ts(now)))), advice(None))
}

/// The evaluation as of `now` through `hours` on a view of its own.
fn through(store: &Store, now: i64, hours: &StressHours) -> Result<Evaluation, String> {
    evaluate_bounded(&store.view(), ts(now), None, hours)
}

/// An unchanged store evaluated again with the memo gives the fresh evaluation and the fresh reply each time.
#[test]
fn kept_evaluations_of_an_unchanged_store_equal_fresh_ones() {
    let store = Store::three_days("advice-memo-unchanged");
    let memo = Arc::new(StressMemo::default());
    let now = T0 + 3 * DAY;
    let (first, fresh) = kept_and_fresh(&store, now, &memo);
    let (second, _) = kept_and_fresh(&store, now, &memo);
    let (reply, fresh_reply) = replies(&store, now, &memo);
    assert!(
        first == fresh && second == fresh && reply == fresh_reply,
        "{first:?}\n{second:?}\n{fresh:?}"
    );
}

/// After more ticks, while the last 4 h block was still open and once it was sealed, the evaluations with the memo
/// are the fresh ones. At 14:30 and 14:50 of the third day the open block 12:00-16:00 holds prime95.exe's seconds so
/// far, the peak candidates of D4 and H1-01, with no stored row and no wanted second: what an evaluation read of it
/// at 14:30 is not what it holds at 14:50. At 17:00 the block is sealed.
#[test]
fn kept_evaluations_equal_fresh_ones_after_more_ticks_and_a_new_seal() {
    let mut store = Store::new("advice-memo-new-seal");
    let memo = Arc::new(StressMemo::default());
    let mut pairs = Vec::new();
    for now in [
        T0 + 2 * DAY + 14 * H + 1800,
        T0 + 2 * DAY + 14 * H + 3000,
        T0 + 2 * DAY + 17 * H,
    ] {
        store.write_until(now);
        pairs.push(kept_and_fresh(&store, now, &memo));
    }
    let unequal: Vec<usize> = (0..pairs.len())
        .filter(|k| pairs[*k].0 != pairs[*k].1)
        .collect();
    assert!(unequal.is_empty(), "{unequal:?}: {pairs:?}");
}

/// After retention deleted the raw data and process blocks of the first two days, the evaluation with the memo is the
/// fresh one. Their rollups stay, so H1-01 and the cross scan still ask for their hours: H1-01's peak minute of
/// each of these days is prime95.exe's, a stress minute while its rows are stored and an ordinary one once they are
/// deleted, with the same wanted seconds (none) either way.
#[test]
fn kept_evaluations_equal_fresh_ones_after_retention_deleted_old_blocks() {
    let mut store = Store::three_days("advice-memo-retention");
    let memo = Arc::new(StressMemo::default());
    let now = T0 + 3 * DAY;
    let (before, before_fresh) = kept_and_fresh(&store, now, &memo);
    let keep_one_day = JobPolicy {
        raw_days: Some(1),
        ..JobPolicy::default()
    };
    store.daily(now + H, &keep_one_day);
    let (after, after_fresh) = kept_and_fresh(&store, now, &memo);
    assert!(
        before == before_fresh && after == after_fresh,
        "{after:?}\n{after_fresh:?}"
    );
}

/// An evaluation as of 21:00 of the third day wants the high seconds 20:00-21:00 of the block 20:00-24:00 that an
/// evaluation as of the end of the day kept with 20:00-23:00: it reads the block again and is the fresh one.
#[test]
fn kept_evaluations_equal_fresh_ones_when_the_wanted_seconds_of_a_kept_block_changed() {
    let store = Store::three_days("advice-memo-wanted");
    let memo = Arc::new(StressMemo::default());
    let (end, end_fresh) = kept_and_fresh(&store, T0 + 3 * DAY, &memo);
    let (earlier, earlier_fresh) = kept_and_fresh(&store, T0 + 2 * DAY + 21 * H, &memo);
    assert!(
        end == end_fresh && earlier == earlier_fresh,
        "{earlier:?}\n{earlier_fresh:?}"
    );
}

/// An evaluation whose read of the second day's game block fails equals a fresh one with the same failure, and the
/// next evaluation, whose read succeeds, equals a fresh one.
#[test]
fn kept_evaluations_equal_fresh_ones_after_a_failed_block_read() {
    let store = Store::three_days("advice-memo-failed");
    let memo = Arc::new(StressMemo::default());
    let now = T0 + 3 * DAY;
    let failing = hour(T0 + DAY + 19 * H);
    let kept = || StressHours::with_memo(Arc::clone(&memo)).failing_at(failing);
    let fresh = || StressHours::default().failing_at(failing);
    let failed = outcome(&store, now, &kept(), |view| {
        evaluate_bounded(view, ts(now), None, &kept()).expect("kept")
    });
    let failed_fresh = outcome(&store, now, &fresh(), |view| {
        evaluate_bounded(view, ts(now), None, &fresh()).expect("fresh")
    });
    let (next, next_fresh) = kept_and_fresh(&store, now, &memo);
    assert!(
        failed == failed_fresh && next == next_fresh,
        "{failed:?}\n{failed_fresh:?}"
    );
}

/// An evaluation interrupted at the read of the second day's game block (after D4 read the first day's) ends in an
/// error; the next evaluation with the memo equals a fresh one.
#[test]
fn kept_evaluations_equal_fresh_ones_after_an_interrupted_read() {
    let store = Store::three_days("advice-memo-interrupted");
    let memo = Arc::new(StressMemo::default());
    let now = T0 + 3 * DAY;
    let interrupt = perfy_store::interrupt::Interrupt::new();
    let hours = StressHours::with_memo(Arc::clone(&memo))
        .interrupting_at(hour(T0 + DAY + 19 * H), Arc::clone(&interrupt));
    let view = store.view();
    let interrupted = perfy_store::interrupt::scope(&interrupt, || {
        evaluate_bounded(&view, ts(now), None, &hours)
    });
    let (next, next_fresh) = kept_and_fresh(&store, now, &memo);
    assert!(
        interrupted.is_err() && next == next_fresh,
        "{interrupted:?}\n{next:?}\n{next_fresh:?}"
    );
}

/// The second evaluation of an unchanged store takes every sealed block from the memo: it reads none from the store
/// and counts as many block reads as the first.
#[test]
fn a_second_evaluation_of_an_unchanged_store_reads_no_sealed_block() {
    let store = Store::three_days("advice-memo-second");
    let memo = Arc::new(StressMemo::default());
    let now = T0 + 3 * DAY;
    let first = StressHours::with_memo(Arc::clone(&memo));
    through(&store, now, &first).expect("first");
    let second = StressHours::with_memo(Arc::clone(&memo));
    through(&store, now, &second).expect("second");
    assert_eq!(
        (first.decoded() > 0, second.decoded(), second.blocks()),
        (true, 0, first.blocks())
    );
}

/// The bound of block reads: with a budget of 2, hours of two blocks the memo kept still count as two reads, and an
/// hour of a third block (kept too) is not checked, as without the memo; the Inputs line is the same.
#[test]
fn the_memo_leaves_the_bound_of_block_reads_refusing_the_same_hours() {
    let mut store = Store::new("advice-memo-budget");
    store.write_until(T0 + 13 * H);
    let view = store.view();
    let memo = Arc::new(StressMemo::default());
    let all = StressHours::with_memo(Arc::clone(&memo));
    for h in [0, 4, 8] {
        all.get(&view, hour(T0) + h).expect("read");
    }
    let seconds =
        |hours: &StressHours, h: i64| hours.get(&view, hour(T0) + h).map(|r| r.map(|r| r.len()));
    let bounded = StressHours::with_memo(Arc::clone(&memo)).with_budget_of(2);
    let without = StressHours::with_budget(2);
    let asked = |hours: &StressHours| {
        let got: Vec<Result<Option<usize>, String>> =
            [0, 4, 8, 9].iter().map(|h| seconds(hours, *h)).collect();
        (
            got,
            hours.blocks(),
            hours.refused(),
            crate::advice_cmd::stress_bound_line(hours),
        )
    };
    assert_eq!((asked(&bounded), bounded.decoded()), (asked(&without), 0));
}

/// Item 503 (a): a block that the open block still holds is never kept: after more ticks in it, a read through the
/// memo gives its new stress-tool seconds, where its stored identity (none) and its wanted seconds (none) are
/// unchanged.
#[test]
fn a_block_not_sealed_is_never_kept() {
    let mut store = Store::new("advice-memo-open");
    let memo = Arc::new(StressMemo::default());
    let stress_hour = hour(T0 + 14 * H);
    let seconds = |store: &Store| {
        StressHours::with_memo(Arc::clone(&memo))
            .get(&store.view(), stress_hour)
            .expect("read")
            .map_or(0, |r| r.len())
    };
    // prime95.exe from 14:00: half of its hour written, then all of it; the block 12:00-16:00 stays open.
    store.write_until(T0 + 14 * H + 1800);
    let half = seconds(&store);
    store.write_until(T0 + 15 * H);
    let whole = seconds(&store);
    assert_eq!((half, whole, memo.blocks()), (1800, 3600, vec![]));
}

/// Item 503: a block whose read failed (the fault battery) is not kept; the block read after it is.
#[test]
fn a_failed_block_read_is_never_kept() {
    let mut store = Store::new("advice-memo-failed-read");
    store.write_until(T0 + 13 * H);
    let view = store.view();
    let memo = Arc::new(StressMemo::default());
    let hours = StressHours::with_memo(Arc::clone(&memo)).failing_at(hour(T0));
    let failed = hours.get(&view, hour(T0)).is_err();
    hours.get(&view, hour(T0) + 4).expect("read");
    assert_eq!((failed, memo.blocks()), (true, vec![hour(T0) + 4]));
}

/// Item 503: a block whose read was interrupted is not kept, and the evaluation ends with the error.
#[test]
fn an_interrupted_block_read_is_never_kept() {
    let mut store = Store::new("advice-memo-interrupted-read");
    store.write_until(T0 + 13 * H);
    let view = store.view();
    let memo = Arc::new(StressMemo::default());
    let interrupt = perfy_store::interrupt::Interrupt::new();
    let hours = StressHours::with_memo(Arc::clone(&memo))
        .interrupting_at(hour(T0) + 4, Arc::clone(&interrupt));
    let read = perfy_store::interrupt::scope(&interrupt, || {
        (
            hours.get(&view, hour(T0)).is_ok(),
            hours.get(&view, hour(T0) + 4).is_err(),
        )
    });
    assert_eq!((read, memo.blocks()), ((true, true), vec![hour(T0)]));
}

/// Item 503: a read that met a stored block that does not decode is not whole, so it is not kept; the block read
/// after it is.
#[test]
fn a_read_that_met_a_corrupt_block_is_not_kept() {
    let mut store = Store::new("advice-memo-corrupt");
    store.write_until(T0 + 13 * H);
    store
        .w
        .connection()
        .execute(
            "UPDATE proc_block SET tick_count = tick_count + 1 WHERE block_start = ?1",
            [(T0 + 4 * H) * 1_000_000],
        )
        .expect("corrupt");
    let view = store.view();
    let memo = Arc::new(StressMemo::default());
    let hours = StressHours::with_memo(Arc::clone(&memo));
    let _ = hours.get(&view, hour(T0) + 4);
    hours.get(&view, hour(T0)).expect("read");
    assert_eq!(memo.blocks(), vec![hour(T0)]);
}

/// Item 503 (b): a kept block that retention deleted is read again: the memo's results are not given for a block
/// whose stored identity changed.
#[test]
fn a_kept_block_that_retention_deleted_is_read_again() {
    let mut store = Store::three_days("advice-memo-deleted");
    let memo = Arc::new(StressMemo::default());
    let stress_hour = hour(T0 + 14 * H);
    let seconds = |store: &Store| {
        let hours = StressHours::with_memo(Arc::clone(&memo));
        let n = hours
            .get(&store.view(), stress_hour)
            .expect("read")
            .map_or(0, |r| r.len());
        (n, hours.decoded())
    };
    let before = seconds(&store);
    let kept = seconds(&store);
    let keep_one_day = JobPolicy {
        raw_days: Some(1),
        ..JobPolicy::default()
    };
    store.daily(T0 + 3 * DAY + H, &keep_one_day);
    let after = seconds(&store);
    assert_eq!((before, kept, after), ((3600, 1), (3600, 0), (0, 1)));
}

/// Item 503 (review 503B): an interrupt that arrives after a whole read and before the memo keeps it (the deadline
/// passed, the service stops) leaves the read standing and keeps nothing more; the block read before it is kept.
#[test]
fn a_whole_read_interrupted_before_it_is_kept_is_not_kept() {
    let mut store = Store::new("advice-memo-interrupted-after");
    store.write_until(T0 + 13 * H);
    let view = store.view();
    let memo = Arc::new(StressMemo::default());
    let interrupt = perfy_store::interrupt::Interrupt::new();
    let hours = StressHours::with_memo(Arc::clone(&memo))
        .interrupting_after_read_at(hour(T0) + 4, Arc::clone(&interrupt));
    let read = perfy_store::interrupt::scope(&interrupt, || {
        (
            hours.get(&view, hour(T0)).is_ok(),
            hours.get(&view, hour(T0) + 4).is_ok(),
        )
    });
    assert_eq!((read, memo.blocks()), ((true, true), vec![hour(T0)]));
}

/// The worker's job for an evaluation as of `at` when the service's clock reads `now`.
fn job(store: &Store, at: i64, now: i64) -> Job {
    Job {
        db: store.db.clone(),
        shared: Arc::new(SharedOpenBlock::new()),
        at: ts(at),
        now: ts(now),
        refresh: None,
    }
}

/// Item 503 (review 503B): through the worker's evaluation (`memo_evaluate`, the closure the worker runs), a second
/// evaluation of an unchanged store reads no sealed block from the store.
#[test]
fn a_second_evaluation_through_the_worker_reads_no_sealed_block() {
    let store = Store::three_days("advice-memo-worker-second");
    let memo = Arc::new(StressMemo::default());
    let evaluate = memo_evaluate(Arc::clone(&memo));
    let now = T0 + 3 * DAY;
    evaluate(&job(&store, now, now)).expect("first");
    let first = memo.misses();
    evaluate(&job(&store, now, now)).expect("second");
    assert_eq!((first > 0, memo.misses() - first), (true, 0));
}

/// Item 503 (review 503B): each evaluation through the worker first drops the blocks older than any evaluation reads:
/// a block kept before the first hour an evaluation as of now reads is gone afterwards, and the memo then holds what
/// the same evaluation keeps in an empty memo.
#[test]
fn an_evaluation_through_the_worker_drops_the_blocks_older_than_any_evaluation_reads() {
    let store = Store::three_days("advice-memo-worker-cut");
    let now = T0 + 3 * DAY;
    let memo = Arc::new(StressMemo::default());
    let old = first_hour_read(ts(now)) - 4;
    let hours: Vec<HourRows> = (0..4).map(|_| HourRows::new()).collect();
    let holders: Vec<HourHolders> = (0..4).map(|_| HourHolders::default()).collect();
    memo.keep(old, BlockKey::default(), &hours, &holders);
    memo_evaluate(Arc::clone(&memo))(&job(&store, now, now)).expect("evaluation");
    let empty = Arc::new(StressMemo::default());
    memo_evaluate(Arc::clone(&empty))(&job(&store, now, now)).expect("evaluation");
    assert_eq!(memo.blocks(), empty.blocks());
}

/// Item 503 (review 503B-correctness-1): the cut of old blocks follows the service's clock, so an evaluation as of a
/// time 60 days ahead (a timed request) leaves the blocks the next evaluation as of now reads: that one reads no
/// sealed block from the store again.
#[test]
fn an_evaluation_as_of_a_time_ahead_leaves_the_next_one_as_of_now_its_blocks() {
    let store = Store::three_days("advice-memo-worker-ahead");
    let memo = Arc::new(StressMemo::default());
    let evaluate = memo_evaluate(Arc::clone(&memo));
    let now = T0 + 3 * DAY;
    evaluate(&job(&store, now, now)).expect("as of now");
    let read = memo.misses();
    evaluate(&job(&store, now + 60 * DAY, now)).expect("60 days ahead");
    evaluate(&job(&store, now, now)).expect("as of now again");
    assert_eq!((read > 0, memo.misses()), (true, read));
}

/// Item 503, the documented exception (review 503B-correctness-3): a kept block whose stored bytes are damaged in
/// place, its row id, start, counts and length unchanged, is answered from the memo as it was read, nothing decoded,
/// where a read now finds the block undecodable.
#[test]
fn a_kept_block_damaged_in_place_is_answered_as_it_was_read() {
    let store = Store::three_days("advice-memo-damaged");
    let memo = Arc::new(StressMemo::default());
    let stress_hour = hour(T0 + DAY + 14 * H);
    let seconds = |hours: &StressHours| {
        hours
            .get(&store.view(), stress_hour)
            .map(|r| r.map_or(0, |r| r.len()))
    };
    seconds(&StressHours::with_memo(Arc::clone(&memo))).expect("kept");
    let block_start = (T0 + DAY + 12 * H) * 1_000_000;
    let (id, mut blob) = store
        .w
        .connection()
        .query_row(
            "SELECT id, data FROM proc_block WHERE sample_group = 1 AND block_start = ?1",
            [block_start],
            |r| Ok((r.get::<usize, i64>(0)?, r.get::<usize, Vec<u8>>(1)?)),
        )
        .expect("block");
    let last = blob.len() - 1;
    blob[last] ^= 0xFF;
    store
        .w
        .connection()
        .execute("UPDATE proc_block SET data = ?1 WHERE id = ?2", (blob, id))
        .expect("damage");
    let kept = StressHours::with_memo(Arc::clone(&memo));
    let answered = (seconds(&kept), kept.decoded());
    let fresh = seconds(&StressHours::default());
    assert_eq!(
        (answered, fresh == Ok(3600)),
        ((Ok(3600), 0), false),
        "{fresh:?}"
    );
}

/// L3 (BC-977, review 503B-robustness-1): the block that holds the second day's prime95.exe hour does not decode.
/// Its stress minutes, that day's highest, are unknown instead of free of stress tools, so H1-01's highest daily
/// peak stays the game's (60.8 GiB, where prime95.exe's minutes would give 96 GiB) and the Inputs paragraph names
/// the block.
#[test]
fn an_undecodable_block_never_makes_its_stress_minutes_a_memory_peak() {
    let store = Store::three_days("advice-memo-undecodable");
    store
        .w
        .connection()
        .execute(
            "UPDATE proc_block SET tick_count = tick_count + 1 WHERE sample_group = 1 AND block_start = ?1",
            [(T0 + DAY + 12 * H) * 1_000_000],
        )
        .expect("corrupt");
    let now = ts(T0 + 3 * DAY);
    let e = evaluate_fresh(&store.view(), now, None).expect("advice");
    let (_, telemetry, _) =
        crate::advice_cmd::stress_inputs(&store.view(), now, &StressHours::default())
            .expect("inputs");
    let named = e.inputs.contains(
        "peak-candidate minutes unknown, their process rows did not read (process rows: the block of \
         2026-10-04T12:00:00Z does not decode",
    );
    assert_eq!(
        (telemetry.memory_need.map(|p| p.highest), named),
        (Some(65_283_293_184), true),
        "{}",
        e.inputs
    );
}
