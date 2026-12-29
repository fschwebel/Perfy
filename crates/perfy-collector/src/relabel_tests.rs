//! Tests of the relabel planner (RELABEL, DEC-153; analytics.md §11.3, §14). A store written through the online
//! path (the live store, labels of this build) is copied and aged: its labels rewritten as classifier version 4
//! stored them (F10d's capped GAME seconds as LIMITED by CPU_1T), its episodes and sessions of version 4. The relabel
//! gives back the live store's labels, episodes, sessions and rollups exactly, across a block boundary, after an
//! interruption, with seconds whose inputs are gone kept, and in the bytes of the live store.

use super::*;
use crate::analytics::tests::{Harness, T0};
use perfy_analyze::label::{LabelReason, State};
use perfy_analyze::record::{Role, StoredLabel};
use perfy_analyze::score::ResourceKind;
use perfy_analyze::signals::SecondInput;
use perfy_analyze::synth;
use perfy_collect::groups::LABEL_GROUP;
use perfy_model::frame::{GroupFrame, GroupId, Sample};
use perfy_model::inventory::{Item, Snapshot};
use perfy_store::db::{Access, open};
use perfy_store::labels::{EpisodeRow, SessionRow};
use perfy_store::relabel::Applied;
use perfy_store::writer::{StagePolicy, Writer};
use perfy_testkit::TestDir;
use std::path::PathBuf;

#[path = "../../perfy-analyze/tests/common/mod.rs"]
#[allow(dead_code, unused_imports, clippy::all)]
mod fixture_common;

use fixture_common::traces;

const OLD: u32 = 4;
const NOW: u32 = record::CLASSIFIER_VERSION;
const DAY_S: i64 = 86_400;

fn at(s: i64) -> Timestamp {
    Timestamp::from_secs(T0 + s)
}

/// Five minutes of an idle desktop, then F10d (the spin-waiting 60 fps limiter of 2026-10-14), from `start` seconds
/// after T0.
pub(crate) fn f10d(start: i64) -> Vec<SecondInput> {
    let mut out: Vec<SecondInput> = traces::f1()
        .into_iter()
        .take(300)
        .enumerate()
        .map(|(n, mut i)| {
            i.t = at(start + n as i64);
            i
        })
        .collect();
    out.extend(traces::f10d().into_iter().map(|mut i| {
        i.t = at(start + 300 + i.t.micros() / SECOND_US);
        i
    }));
    out
}

/// A writer of the test store (a stage row per hour of ticks: the tests write long runs of labels).
pub(crate) fn writer(path: &Path) -> Writer {
    let policy = StagePolicy {
        interval_us: 3600 * SECOND_US,
        ..StagePolicy::default()
    };
    let w = Writer::resume(open(path, Access::ReadWrite).expect("open"), policy).expect("writer");
    crate::analytics::tests::no_flush(&w);
    w
}

/// The live store of `inputs`: the online classifier of this build through the writer thread, every block sealed;
/// with `daily`, the daily job of the next day also compacts the day and rolls it up.
pub(crate) fn live(name: &str, inputs: &[SecondInput], daily: bool) -> Harness {
    live_with(name, inputs, daily, |_, _| {})
}

/// [`live`], with `more` written by the store's writer before the blocks are sealed.
pub(crate) fn live_with(
    name: &str,
    inputs: &[SecondInput],
    daily: bool,
    more: impl FnOnce(&mut Writer, &Path),
) -> Harness {
    sealed_live(Harness::new(name, true), inputs, daily, more)
}

/// [`live`] with `facts` as the inventory snapshot stored before the start (`None`: no snapshot).
pub(crate) fn live_with_facts(
    name: &str,
    inputs: &[SecondInput],
    facts: Option<Vec<Item>>,
) -> Harness {
    sealed_live(Harness::with_facts(name, facts), inputs, false, |_, _| {})
}

/// Feeds `inputs` to `h`, then seals every block (with `daily`, also the next day's daily job).
fn sealed_live(
    mut h: Harness,
    inputs: &[SecondInput],
    daily: bool,
    more: impl FnOnce(&mut Writer, &Path),
) -> Harness {
    for i in inputs {
        h.feed(i);
    }
    h.stop();
    let path = h.dir.join("perfy.db");
    let mut w = writer(&path);
    more(&mut w, &path);
    let last = inputs.last().map_or(T0, |i| i.t.micros() / SECOND_US);
    let next_day = Timestamp::from_secs((last / DAY_S + 1) * DAY_S + 3600);
    if daily {
        w.run_daily(next_day, &perfy_store::jobs::JobPolicy::default())
            .expect("daily");
    } else {
        w.seal_due(next_day).expect("seal");
    }
    h
}

/// A copy of a closed store.
pub(crate) fn copy(from: &Path, dir: &TestDir) -> PathBuf {
    let to = dir.join("perfy.db");
    std::fs::copy(from, &to).expect("copy");
    for ext in ["-wal", "-shm"] {
        let side = PathBuf::from(format!("{}{ext}", from.display()));
        if side.exists() {
            std::fs::copy(&side, PathBuf::from(format!("{}{ext}", to.display()))).expect("copy");
        }
    }
    to
}

/// Copies the store `db`, whose writers are closed, to `to` as one file: its write-ahead log is folded into it first.
/// The last writer's close folds the log only when no other connection is open, and the replay host can leave its
/// relabel thread reading past its stop (`relabel_worker::STOP_WAIT`), so the log may still hold the last commits
/// (review 510-correctness-1). A reader that keeps the log busy fails the build instead of leaving a template
/// without them.
pub(crate) fn copy_folded(db: &Path, to: &Path) {
    perfy_store::db::checkpoint_truncate(db).unwrap_or_else(|e| {
        panic!(
            "fold the log of {} before its copy: {e}; a connection still reads it",
            db.display()
        )
    });
    std::fs::copy(db, to).expect("template database");
}

/// The start of [`f10d`] in the stores of [`f10d_live`], in seconds after T0: 1500 s before the 04:00 block boundary,
/// so that its 2897 seconds end the 00:00 block (1500 s) and start the 04:00 block (1397 s).
pub(crate) const ACROSS_04: i64 = 4 * 3600 - 1500;

/// The start of [`f10d`] in the store of [`f10d_open_live`], in seconds after T0: 1500 s before the 08:00 block
/// boundary, so that its last 1397 seconds are in the 08:00 block, left open.
pub(crate) const ACROSS_08: i64 = 8 * 3600 - 1500;

/// Copies into `dir` the store of the harness that `build` returns, kept as the template `name`, and returns its
/// database path.
///
/// Item 522: the store is built once per build of the test binary ([`perfy_testkit::template`]) and kept as one file,
/// its log folded first ([`copy_folded`]), so a template serves only tests that read the database alone, not the
/// harness's other state (its live ring, the inputs it gave the classifier). Its tests run one at a time in the
/// nextest test group `group`, so that they wait for its build outside the test threads; a test outside it fails at
/// once (`copy_into`).
fn live_template(
    dir: &TestDir,
    group: &str,
    name: &str,
    build: impl FnOnce() -> Harness,
) -> PathBuf {
    perfy_testkit::template::copy_into(name, &[group], dir.path(), |into| {
        let h = build();
        copy_folded(&h.dir.join("perfy.db"), &into.join("perfy.db"));
    });
    dir.join("perfy.db")
}

/// The live store of F10d across the 04:00 block boundary ([`live`] of [`f10d`] from [`ACROSS_04`]; with `daily`, also
/// the next day's daily job), copied into `dir` from its template ([`live_template`], group `live-f10d`); returns its
/// database path.
pub(crate) fn f10d_live(dir: &TestDir, daily: bool) -> PathBuf {
    let name = if daily {
        "live-f10d-daily"
    } else {
        "live-f10d"
    };
    live_template(dir, "live-f10d", name, || {
        live(name, &f10d(ACROSS_04), daily)
    })
}

/// The live store of [`f10d_with_gap`], copied into `dir` from its template ([`live_template`], group
/// `live-f10d-gap`); returns its database path.
pub(crate) fn f10d_gap_live(dir: &TestDir) -> PathBuf {
    live_template(dir, "live-f10d-gap", "live-f10d-gap", || {
        live("live-f10d-gap", &f10d_with_gap().0, false)
    })
}

/// The live store of F10d across the 08:00 block boundary with the 08:00 block left open ([`live_unsealed`] of
/// [`f10d`] from [`ACROSS_08`]), copied into `dir` from its template ([`live_template`], group `live-f10d-open`);
/// returns its database path.
pub(crate) fn f10d_open_live(dir: &TestDir) -> PathBuf {
    live_template(dir, "live-f10d-open", "live-f10d-open", || {
        live_unsealed("live-f10d-open", &f10d(ACROSS_08))
    })
}

/// Rewrites every label block as classifier version 4 labelled it: version 4, and a CAPPED second LIMITED by
/// CPU_1T for the reason "highest score"; episodes and sessions of version 4, the GAME sessions LIMITED by CPU_1T.
pub(crate) fn age(path: &Path) {
    age_until(path, Timestamp::from_micros(i64::MAX));
}

/// [`age`] for the seconds before `until` and the rows that start before it (the build before an upgrade at
/// `until`).
fn age_until(path: &Path, until: Timestamp) {
    stamp(path, until, OLD, true);
}

/// Rewrites the label blocks as classifier `version` stored them, for the seconds before `until` and the rows that
/// start before it: `version` on every labelled second, episode and session; with `v4`, also the CAPPED seconds as
/// version 4 labelled them ([`age`]). Without it the labels stay this build's (a raise that changes none of them).
pub(crate) fn stamp(path: &Path, until: Timestamp, version: u32, v4: bool) {
    let mut w = writer(path);
    let view = sealed(path).expect("view");
    let labels = view.label_series().expect("labels").expect("some");
    let entries = view.series().expect("catalogue");
    let metric = |id: SeriesId| {
        entries
            .iter()
            .find(|e| e.id == id)
            .map(|e| e.metric.clone())
            .unwrap_or_default()
    };
    let starts: Vec<Timestamp> = view
        .pending_relabel(&labels, u32::MAX)
        .expect("blocks")
        .iter()
        .map(|b| b.start)
        .collect();
    let all_time = (Timestamp::from_micros(0), Timestamp::from_micros(i64::MAX));
    let episodes = view
        .episodes(all_time.0, all_time.1)
        .expect("episodes")
        .rows;
    let sessions = view
        .sessions(all_time.0, all_time.1)
        .expect("sessions")
        .rows;
    drop(view);
    for start in starts {
        let view = sealed(path).expect("view");
        let block = view
            .label_block(&labels, start)
            .expect("read")
            .expect("block");
        let n = block.ticks.len();
        let decoded = |id: SeriesId| -> Vec<ChunkSample> {
            match view.label_chunk(id, start).expect("chunk") {
                Some(b) => perfy_store::chunk::decode_chunk(&b).expect("decode"),
                None => vec![UNSET; n],
            }
        };
        let capped: Vec<bool> = decoded(labels.state)
            .iter()
            .map(|s| v4 && s.value == Some(i64::from(State::Capped.code())))
            .collect();
        let mask: Vec<bool> = block.ticks.iter().map(|t| *t < until).collect();
        let mut rewrite = Rewrite::new(labels.group, start, block.ticks_blob.clone(), u32::MAX);
        for (id, res) in &labels.series {
            let value = |v: f64| store::stored_sample(*res, Some(v));
            let m = metric(*id);
            let aged: Vec<ChunkSample> = decoded(*id)
                .into_iter()
                .zip(&capped)
                .zip(&mask)
                .filter(|(_, keep)| **keep)
                .map(|((s, c), _)| match m.as_str() {
                    "label.version" if s.value.is_some() => value(f64::from(version)),
                    "label.state" if *c => value(f64::from(State::Limited.code())),
                    "label.reason" if *c => value(f64::from(LabelReason::DominantMax.code())),
                    "label.headroom" if *c => UNSET,
                    "label.role.cpu_1t" if *c => value(f64::from(Role::Dominant as u8)),
                    _ => s,
                })
                .collect();
            let old = view.label_chunk(*id, start).expect("chunk");
            if let Patch::Replace(chunk, span) =
                store::patch_chunk(*id, old.as_deref(), &mask, aged).expect("patch")
            {
                let span = span.map(|(a, b)| (block.ticks[a], block.ticks[b]));
                rewrite.chunks.push((*id, chunk, span));
            }
        }
        drop(view);
        rewrite.replace_rows_in = store::runs_of(&block.ticks, &mask, LABEL_GROUP.period_us);
        let in_block = |t: Timestamp| {
            rewrite
                .replace_rows_in
                .iter()
                .any(|(a, b)| t >= *a && t < *b)
        };
        rewrite.episodes = episodes
            .iter()
            .filter(|e| in_block(e.start))
            .map(|e| EpisodeRow {
                version,
                ..e.clone()
            })
            .collect();
        rewrite.sessions = sessions
            .iter()
            .filter(|s| in_block(s.start))
            .map(|s| {
                let mut s = SessionRow {
                    version,
                    ..s.clone()
                };
                if v4 {
                    s.states = vec![(State::Limited.code(), s.seconds)];
                    s.limiters = vec![(ResourceKind::Cpu1T as u8, "cpu:0".to_owned(), s.seconds)];
                }
                s
            })
            .collect();
        assert!(matches!(
            w.relabel_block(&rewrite).expect("age"),
            Applied::Done { .. }
        ));
    }
}

/// What a test host runs at each pacing call.
type PaceHook<'a> = Box<dyn FnMut(&mut Writer, usize) + 'a>;

/// A planner host that never paces and registers through a writer of its own.
struct TestHost<'a> {
    writer: &'a mut Writer,
    /// Pacing calls allowed before the host stops the planner (`None`: never).
    stop_after: Option<usize>,
    paced: usize,
    /// Called at every pacing call with the store's writer and the call's number (from 1).
    hook: Option<PaceHook<'a>>,
    /// The progress reported in the block, in call order.
    progress: Vec<u64>,
    /// `Some`: the plan's kept blocks are freed at every pacing call of the replay, with the bytes freed at each.
    free_kept: Option<Vec<usize>>,
    /// The replay's end ([`Host::replay_ended`]): the bytes of the kept blocks handed over, the count of facts
    /// dropped, and the pacing calls made before it.
    replay_end: Option<(usize, usize, usize)>,
    /// The rows an online classifier holds open ([`Host::open_rows`]; none by default).
    open: OpenRows,
}

impl<'a> TestHost<'a> {
    fn new(writer: &'a mut Writer) -> TestHost<'a> {
        TestHost {
            writer,
            stop_after: None,
            paced: 0,
            hook: None,
            progress: Vec::new(),
            free_kept: None,
            replay_end: None,
            open: OpenRows::default(),
        }
    }
}

impl Host for TestHost<'_> {
    fn pace(&mut self) -> bool {
        self.paced += 1;
        if let Some(hook) = &mut self.hook {
            hook(self.writer, self.paced);
        }
        self.stop_after.is_none_or(|n| self.paced <= n)
    }

    fn pace_keeping(&mut self, kept: &mut Option<DecodedBlocks>) -> bool {
        if let Some(freed) = &mut self.free_kept {
            freed.push(kept.take().map_or(0, |k| k.bytes()));
        }
        self.pace()
    }

    fn replay_ended(&mut self, kept: Option<DecodedBlocks>, facts_dropped: usize) {
        let bytes = kept.map_or(0, |k| k.bytes());
        self.replay_end = Some((bytes, facts_dropped, self.paced));
    }

    fn register(&mut self, desc: &SeriesDesc) -> Result<SeriesId, String> {
        self.writer
            .register_series(desc, LABEL_GROUP.id, Timestamp::from_secs(T0))
            .map_err(|e| e.to_string())
    }

    fn progress(&mut self, ticks: u64) {
        self.progress.push(ticks);
    }

    fn open_rows(&mut self) -> Result<Option<OpenRows>, String> {
        Ok(Some(self.open))
    }
}

/// RELABEL-PROGRESS (DEC-170): the plan reports how far its replay has passed through the block at each pacing
/// check: nothing during the warm-up, then never backwards, never beyond the block's ticks, and most of them by
/// the end of the plan.
#[test]
fn the_plan_reports_its_progress_through_the_block() {
    let dir = TestDir::new("relabel-progress");
    let db = f10d_live(&dir, false);
    age(&db);
    let view = sealed(&db).expect("view");
    let labels = view.label_series().expect("labels").expect("some");
    let block = *view
        .pending_relabel(&labels, NOW)
        .expect("pending")
        .first()
        .expect("a pending block");
    drop(view);
    let mut w = writer(&db);
    let mut host = TestHost::new(&mut w);
    let planned = plan_block(
        &db,
        block.start,
        NOW,
        &ClassifierConfig::default(),
        &mut host,
    )
    .expect("plan");
    assert!(matches!(planned, Planned::Rewrite(..)), "{planned:?}");
    let seen = host.progress;
    assert_eq!(
        (
            seen.first().copied(),
            seen.windows(2).all(|w| w[0] <= w[1]),
            seen.iter().all(|t| *t <= block.tick_count),
            seen.last()
                .copied()
                .is_some_and(|t| t > block.tick_count / 2),
        ),
        (Some(0), true, true, true),
        "{} reports, the last {:?} of {} ticks",
        seen.len(),
        seen.last(),
        block.tick_count
    );
}

pub(crate) fn pending_starts(path: &Path) -> Vec<Timestamp> {
    let view = sealed(path).expect("view");
    let labels = view.label_series().expect("labels").expect("some");
    view.pending_relabel(&labels, NOW)
        .expect("pending")
        .iter()
        .map(|b| b.start)
        .collect()
}

/// Plans and commits one block.
fn relabel_one(path: &Path, start: Timestamp) -> PlanStats {
    let mut w = writer(path);
    let planned = {
        let mut host = TestHost::new(&mut w);
        plan_block(path, start, NOW, &ClassifierConfig::default(), &mut host).expect("plan")
    };
    let Planned::Rewrite(r, stats) = planned else {
        panic!("block {start:?}: {planned:?}");
    };
    assert!(matches!(
        w.relabel_block(&r).expect("relabel"),
        Applied::Done { .. }
    ));
    stats
}

/// Relabels every pending block, newest first, as the worker does; returns the plans' totals.
fn relabel_all(path: &Path) -> PlanStats {
    let mut total = PlanStats::default();
    for start in pending_starts(path) {
        let s = relabel_one(path, start);
        total.relabelled += s.relabelled;
        total.kept += s.kept;
        total.replayed += s.replayed;
        total.unlabelled += s.unlabelled;
    }
    total
}

fn labels(path: &Path, from: Timestamp, to: Timestamp) -> Vec<StoredLabel> {
    let view = StoreView::open(path).expect("view");
    crate::timeline::stored(&view, from, to)
        .expect("labels")
        .labels
}

/// The episode and session rows of a store.
type Rows = (Vec<EpisodeRow>, Vec<SessionRow>);

fn rows(path: &Path) -> Rows {
    rows_from(path, Timestamp::from_micros(0))
}

/// The episode and session rows of a store that end after `from` (a read returns a bounded number of rows).
fn rows_from(path: &Path, from: Timestamp) -> Rows {
    let view = StoreView::open(path).expect("view");
    let to = Timestamp::from_micros(i64::MAX);
    let mut e = view.episodes(from, to).expect("episodes").rows;
    e.sort_by(|a, b| (a.start, a.resource, &a.entity).cmp(&(b.start, b.resource, &b.entity)));
    let s = view.sessions(from, to).expect("sessions").rows;
    (e, s)
}

fn spin_capped(labels: &[StoredLabel]) -> usize {
    labels
        .iter()
        .filter(|l| l.state == Some(State::Capped) && l.reason == Some(LabelReason::CappedSpin))
        .count()
}

fn span(inputs: &[SecondInput]) -> (Timestamp, Timestamp) {
    let last = inputs.last().expect("seconds").t;
    (
        inputs[0].t,
        Timestamp::from_micros(last.micros() + SECOND_US),
    )
}

/// F10d across the 04:00 block boundary: the live labels are CAPPED_SPIN; aged to version 4 they are CPU_1T; the
/// relabel gives back the live labels, episodes and sessions exactly, newest block first.
#[test]
fn an_aged_f10d_store_is_relabelled_to_the_live_labels() {
    let inputs = f10d(ACROSS_04);
    let live_dir = TestDir::new("relabel-f10d-live");
    let live_db = f10d_live(&live_dir, false);
    let (from, to) = span(&inputs);
    let reference = labels(&live_db, from, to);
    assert_eq!(reference.len(), inputs.len(), "one live label per second");
    let capped = spin_capped(&reference);
    assert!(capped > 2000, "the live labels are CAPPED_SPIN: {capped}");
    let dir = TestDir::new("relabel-f10d-aged");
    let db = copy(&live_db, &dir);
    age(&db);
    let aged = labels(&db, from, to);
    assert_eq!(spin_capped(&aged), 0);
    assert!(aged.iter().all(|l| l.version == Some(OLD)));
    assert_eq!(
        aged.iter()
            .filter(|l| l.dominant().is_some_and(|d| d.kind == ResourceKind::Cpu1T))
            .count(),
        capped
            + reference
                .iter()
                .filter(|l| l.dominant().is_some_and(|d| d.kind == ResourceKind::Cpu1T))
                .count(),
        "the aged store says CPU_1T where the live one says CAPPED_SPIN"
    );
    assert_eq!(pending_starts(&db), [at(4 * 3600), at(0)], "two 4 h blocks");
    let stats = relabel_all(&db);
    assert_eq!(stats.relabelled, inputs.len() as u64);
    assert_eq!(stats.kept, 0);
    assert_eq!(
        labels(&db, from, to),
        reference,
        "every second as the live classifier labelled it"
    );
    assert_eq!(rows(&db), rows(&live_db), "episodes and sessions");
    assert!(pending_starts(&db).is_empty());
}

/// Security review quarantine-readers-1 (BC-3980): the relabel of F10d's aged store after its daily job, with a damaged
/// page of the `quarantine` table and nothing ever moved. The plan's reads of the table failed; and the apply asks it
/// whether the day's rollups may be written again: inside the write transaction, SQLite would refuse every later write.
/// The relabel gives the live labels and writes the day's rollups again, as with a sound table.
#[test]
fn a_relabel_of_a_store_whose_quarantine_does_not_read_gives_the_live_labels() {
    let (from, to) = span(&f10d(ACROSS_04));
    let dir = TestDir::new("relabel-quarantine-page");
    let db = f10d_live(&dir, true);
    let reference = labels(&db, from, to);
    let rollups = |db: &Path| {
        StoreView::open(db)
            .expect("view")
            .label_rollups(perfy_store::rollup::Level::L2, at(0), at(24 * 3600))
            .expect("rollups")
            .days
    };
    let live = rollups(&db);
    age(&db);
    crate::advice_points_tests::damage_table(&db, "quarantine");
    relabel_all(&db);
    assert_eq!(pending_starts(&db), Vec::<Timestamp>::new());
    assert!(labels(&db, from, to) == reference, "the live labels");
    assert_eq!(rollups(&db), live);
}

/// The listing and the stamp of a raise by one, whatever the raise changes: every block the previous build labelled
/// is pending, and the relabel gives each of its seconds this build's version, with the labels, episodes and sessions
/// of the live store where the two builds' rules agree (F10d's machine). What raise 14 changes is tested by
/// [`the_relabel_scores_a_flash_drive_whose_model_holds_a_double_space_as_flash`].
#[test]
fn the_seconds_of_the_previous_version_are_relabelled_to_this_one() {
    let inputs = f10d(ACROSS_04);
    let live_dir = TestDir::new("relabel-previous-live");
    let live_db = f10d_live(&live_dir, false);
    let (from, to) = span(&inputs);
    let reference = labels(&live_db, from, to);
    let dir = TestDir::new("relabel-previous");
    let db = copy(&live_db, &dir);
    let previous = NOW.checked_sub(1).expect("a raise");
    stamp(&db, Timestamp::from_micros(i64::MAX), previous, false);
    assert!(
        labels(&db, from, to)
            .iter()
            .all(|l| l.version == Some(previous)),
        "stored as the previous build"
    );
    assert_eq!(pending_starts(&db), [at(4 * 3600), at(0)], "both blocks");
    relabel_all(&db);
    assert_eq!(
        (labels(&db, from, to), rows(&db), pending_starts(&db)),
        (reference, rows(&live_db), Vec::new()),
        "every second, episode and session of this version"
    );
}

/// The reference machine's inventory with its second drive (`B Fixture HDD` in its entity key, no NVMe health
/// series) listed as `(model, class)`, or not listed.
pub(crate) fn facts_with_second_drive(listed: Option<(&str, &str)>) -> Vec<Item> {
    let mut items: Vec<Item> = synth::Machine::reference()
        .facts()
        .into_iter()
        .filter(|i| !i.key.starts_with("disk.1."))
        .collect();
    if let Some((model, class)) = listed {
        items.push(Item::new("disk.1.model", model).expect("item"));
        items.push(Item::new("disk.1.class", class).expect("item"));
    }
    items
}

/// Seconds of the copy of [`copy_to_the_second_drive`].
const COPY_S: i64 = 120;

/// Five minutes of an idle desktop, then [`COPY_S`] seconds of a copy to the reference machine's second drive at
/// full active time, with a queue and 1 ms of latency, from `start` seconds after T0: seconds that saturate a hard
/// disk (active time) and not a flash drive (latency below 2 ms).
fn copy_to_the_second_drive(start: i64) -> Vec<SecondInput> {
    let mut out: Vec<SecondInput> = traces::f1()
        .into_iter()
        .take(300)
        .enumerate()
        .map(|(n, mut i)| {
            i.t = at(start + n as i64);
            i
        })
        .collect();
    out.extend(fixture_common::trace(COPY_S, |t| {
        let mut i = fixture_common::base(t);
        i.t = at(start + 300 + t);
        i.cpu.busy = Some(0.05);
        if let Some(d) = i.disks.get_mut(1) {
            d.busy = Some(1.0);
            d.queue = Some(1.5);
            d.latency_ms = Some(1.0);
            d.write_latency_ms = Some(1.0);
            d.write_bytes_per_s = Some(400e6);
            d.avg_transfer_bytes = Some(1_048_576.0);
        }
        let mut copy = fixture_common::process(800, "explorer.exe", 0.3);
        copy.io_bytes_per_s = 400e6;
        fixture_common::add(&mut i, [copy]);
        i
    }));
    out
}

/// The stored DISK score of the reference machine's second drive in each of `labels`.
fn second_drive_scores(labels: &[StoredLabel]) -> Vec<Option<f64>> {
    let drive = synth::reference_series()
        .into_iter()
        .map(|d| d.key.entity)
        .filter(|e| e.as_str().starts_with("disk/"))
        .max()
        .expect("two drives");
    labels
        .iter()
        .map(|l| {
            l.resources
                .iter()
                .find(|r| r.kind == ResourceKind::Disk && r.entity == drive)
                .and_then(|r| r.score)
        })
        .collect()
}

/// BC-2952 (item 308): a store labelled by version 13 on a machine whose inventory lists a flash drive with a double
/// space in its model (`B  Fixture  HDD`, class `ssd`; its key holds `B Fixture HDD`). Version 13 compared the models
/// whole, found no facts for the drive and scored its seconds with the hard-disk formula, so a copy at full active
/// time with 1 ms of latency read as saturated; the relabel scores them with the flash formula. The aged store is
/// built as version 13 wrote it: the online classifier of this build over an inventory that does not list the drive
/// (the facts version 13 found for it), the labels stamped version 13, then the snapshot with the double space,
/// stored after it, which the relabel reads.
#[test]
fn the_relabel_scores_a_flash_drive_whose_model_holds_a_double_space_as_flash() {
    let start = 3600;
    let inputs = copy_to_the_second_drive(start);
    let h = live_with_facts(
        "relabel-double-space-live",
        &inputs,
        Some(facts_with_second_drive(None)),
    );
    let dir = TestDir::new("relabel-double-space");
    let db = copy(&h.dir.join("perfy.db"), &dir);
    let previous = NOW.checked_sub(1).expect("a raise");
    stamp(&db, Timestamp::from_micros(i64::MAX), previous, false);
    let listed = Snapshot::new(
        Timestamp::from_micros(T0 * SECOND_US - SECOND_US / 2),
        facts_with_second_drive(Some(("B  Fixture  HDD", "ssd"))),
    )
    .expect("snapshot");
    writer(&db).record_inventory(&listed).expect("inventory");
    let copy_seconds = (at(start + 300), at(start + 300 + COPY_S));
    let saturated = |path: &Path| {
        second_drive_scores(&labels(path, copy_seconds.0, copy_seconds.1))
            .into_iter()
            .filter(|s| s.is_some_and(|s| s >= 0.9))
            .count()
    };
    let aged = saturated(&db);
    relabel_all(&db);
    assert_eq!(
        (aged >= 100, saturated(&db)),
        (true, 0),
        "{aged} of {COPY_S} copy seconds saturated as version 13 scored them"
    );
}

/// The day block of a compacted, rolled-up day: the relabel writes its label rollups and the numeric rollups of its
/// label series again, equal to the live store's; the relabelled store takes the live store's chunk bytes and grows
/// by at most a few pages.
#[test]
fn a_rolled_up_day_gets_the_live_rollups_and_size() {
    let inputs = f10d(3600);
    let h = live("relabel-day-live", &inputs, true);
    let live_db = h.dir.join("perfy.db");
    let dir = TestDir::new("relabel-day-aged");
    let db = copy(&live_db, &dir);
    age(&db);
    let (from, to) = span(&inputs);
    let l1 = |path: &Path| {
        StoreView::open(path)
            .expect("view")
            .label_rollups(perfy_store::rollup::Level::L1, from, to)
            .expect("rollups")
    };
    assert_ne!(l1(&db), l1(&live_db), "the aged rollups are of version 4");
    let before = StoreView::open(&db).expect("view").pages().expect("pages");
    assert_eq!(pending_starts(&db), [at(0)], "one day block");
    relabel_all(&db);
    assert_eq!(l1(&db), l1(&live_db));
    let state = label_series_id(&db, "label.state");
    let numeric = |path: &Path| {
        StoreView::open(path)
            .expect("view")
            .query_series(state, at(0), at(DAY_S), 24)
            .expect("query")
    };
    assert_eq!(
        numeric(&db),
        numeric(&live_db),
        "the L1 tier of label.state"
    );
    let eff = |path: &Path| {
        StoreView::open(path)
            .expect("view")
            .efficiency()
            .expect("efficiency")
    };
    assert_eq!(
        eff(&db).raw_chunks,
        eff(&live_db).raw_chunks,
        "the same chunk rows and bytes"
    );
    let after = StoreView::open(&db).expect("view").pages().expect("pages");
    let used = |p: perfy_store::view::Pages| p.page_count - p.freelist_count;
    assert!(
        used(after) <= used(before) + 2,
        "{} used pages after, {} before",
        used(after),
        used(before)
    );
}

fn label_series_id(db: &Path, metric: &str) -> SeriesId {
    StoreView::open(db)
        .expect("view")
        .series()
        .expect("catalogue")
        .into_iter()
        .find(|e| e.metric == metric && e.group == LABEL_GROUP.id)
        .map(|e| e.id)
        .expect("label series")
}

/// An interruption (the host stops the planner, then the process ends between blocks) leaves what was not
/// committed; a new run relabels the rest and ends where an uninterrupted run ends.
#[test]
fn an_interrupted_relabel_resumes_to_the_same_end() {
    let inputs = f10d(ACROSS_04);
    let live_dir = TestDir::new("relabel-resume-live");
    let live_db = f10d_live(&live_dir, false);
    let dir = TestDir::new("relabel-resume");
    let db = copy(&live_db, &dir);
    age(&db);
    let (from, to) = span(&inputs);
    let aged = labels(&db, from, to);
    let pending = pending_starts(&db);
    {
        let mut w = writer(&db);
        let mut host = TestHost::new(&mut w);
        host.stop_after = Some(5);
        let planned = plan_block(
            &db,
            pending[0],
            NOW,
            &ClassifierConfig::default(),
            &mut host,
        )
        .expect("plan");
        assert!(matches!(planned, Planned::Stopped), "{planned:?}");
    }
    assert_eq!(labels(&db, from, to), aged, "a stopped plan writes nothing");
    relabel_one(&db, pending[0]);
    let half = labels(&db, from, to);
    assert!(
        half.iter()
            .all(|l| (l.t >= pending[0]) == (l.version == Some(NOW))),
        "the newest block only"
    );
    assert_eq!(pending_starts(&db), [pending[1]]);
    relabel_all(&db);
    assert_eq!(labels(&db, from, to), labels(&live_db, from, to));
    assert_eq!(rows(&db), rows(&live_db));
}

/// The labels of version 4 an older build stored from 03:00 to 08:30 without measurements (the 04:00 block holds
/// none at all).
fn labels_without_inputs(w: &mut Writer, db: &Path) {
    let state = label_series_id(db, "label.state");
    let version = label_series_id(db, "label.version");
    let sample = |v: f64| Sample {
        value: Some(v),
        flags: SampleFlags::NONE,
    };
    for s in (3 * 3600)..(8 * 3600 + 1800) {
        let frame = GroupFrame {
            group: LABEL_GROUP.id,
            tick: at(s),
            samples: vec![(state, sample(1.0)), (version, sample(f64::from(OLD)))],
        };
        assert!(w.accept(&frame).expect("frame"));
    }
}

/// Seconds labelled by an older version whose measurements are gone keep their labels; their blocks are recorded
/// as kept and not tried again. Advice's Inputs paragraph (and `doctor`) say how much follows the current rules
/// before, and what is kept after.
#[test]
fn seconds_without_measurements_keep_their_labels() {
    let inputs = f10d(3600);
    let h = live_with(
        "relabel-missing-live",
        &inputs,
        false,
        labels_without_inputs,
    );
    let live_db = h.dir.join("perfy.db");
    let dir = TestDir::new("relabel-missing");
    let db = copy(&live_db, &dir);
    let (from, to) = span(&inputs);
    age(&db);
    let line = |db: &Path| inputs_line(&StoreView::open(db).expect("view"), at(0), at(DAY_S), 30);
    let before = line(&db).expect("a line while older seconds remain");
    assert_eq!(
        before,
        format!(
            "  labels: 0 % of the labelled seconds of the last 30 days follow the current rules (version {NOW}); \
             Perfy relabels the others from the stored measurements, newest first\n"
        )
    );
    assert_eq!(
        line(&live_db)
            .as_deref()
            .map(|l| l.contains("relabels the others")),
        Some(true)
    );
    let stats = relabel_all(&db);
    assert_eq!(stats.relabelled, inputs.len() as u64);
    let kept = 5 * 3600 + 1800;
    assert_eq!(stats.kept, kept as u64);
    assert!(
        pending_starts(&db).is_empty(),
        "kept blocks are not tried again"
    );
    let after = labels(&db, at(3 * 3600), at(8 * 3600 + 1800));
    assert_eq!(after.len(), kept as usize);
    assert!(after.iter().all(|l| l.version == Some(OLD)));
    assert_eq!(labels(&db, from, to), labels(&live_db, from, to));
    let pct = (inputs.len() * 100 / (inputs.len() + kept as usize)) as u64;
    assert_eq!(
        line(&db).expect("a line while older seconds remain"),
        format!(
            "  labels: {pct} % of the labelled seconds of the last 30 days follow the current rules (version {NOW}); \
             {kept} s keep the labels of an older version (Perfy could not redo them)\n"
        )
    );
    let advice = crate::advice_cmd::evaluate(&StoreView::open(&db).expect("view"), at(DAY_S))
        .expect("advice");
    assert!(
        advice
            .inputs
            .contains(&format!("{kept} s keep the labels of an older version")),
        "{}",
        advice.inputs
    );
    let report = crate::doctor::gather(&db, Vec::new(), at(DAY_S));
    assert!(
        crate::doctor::render(&report).contains(&format!("{kept} s keep the labels")),
        "doctor"
    );
}

/// F10d with 20 s without seconds after its first 1500 s (from 01:00).
pub(crate) fn f10d_with_gap() -> (Vec<SecondInput>, Timestamp) {
    let mut inputs = f10d(3600);
    let split = 300 + 1500;
    for i in inputs.iter_mut().skip(split) {
        i.t = Timestamp::from_micros(i.t.micros() + 20 * SECOND_US);
    }
    let resumed = inputs[split].t;
    (inputs, resumed)
}

/// An upgrade: the labels before a gap are of version 4, those after it of this build (written live after the
/// restart). The online classifier of the older build ended its session and episodes at its stop, so the relabel
/// ends them at the gap; without the version change, the gap of 20 s continues them, as in the live store.
#[test]
fn a_version_change_across_a_gap_is_a_restart_of_the_collector() {
    let (inputs, resumed) = f10d_with_gap();
    let live_dir = TestDir::new("relabel-restart-live");
    let live_db = f10d_gap_live(&live_dir);
    let (_, live_sessions) = rows(&live_db);
    assert_eq!(
        live_sessions.len(),
        1,
        "one live session across the 20 s gap"
    );
    // The same gap without an upgrade: the relabel continues the session, as live.
    let dir = TestDir::new("relabel-restart-same");
    let same = copy(&live_db, &dir);
    age(&same);
    relabel_all(&same);
    assert_eq!(rows(&same), rows(&live_db));
    // The upgrade: version 4 before the gap, this build's live labels after it.
    let dir = TestDir::new("relabel-restart-upgrade");
    let db = copy(&live_db, &dir);
    age_until(&db, resumed);
    relabel_all(&db);
    let (_, sessions) = rows(&db);
    let before: Vec<&SessionRow> = sessions.iter().filter(|s| s.start < resumed).collect();
    assert_eq!(before.len(), 1, "{sessions:?}");
    let gap_start = inputs[300 + 1499].t;
    assert_eq!(
        before[0].end,
        Timestamp::from_micros(gap_start.micros() + SECOND_US),
        "the older build's session ends at its stop"
    );
    let (from, _) = span(&inputs);
    assert_eq!(
        labels(&db, from, resumed),
        labels(&live_db, from, resumed),
        "the seconds before the restart as the live classifier labelled them"
    );
}

/// The aged store of the release measurement (analytics.md §14): `PERFY_RELABEL_MEASURE_DIR` names an empty folder
/// that receives `perfy.db`, `PERFY_RELABEL_MEASURE_DAYS` days (1 by default, at most 30) of an idle desktop with
/// F10d games and F2 compiles in turn, written live, compacted, rolled up and aged to version 4, `live\perfy.db`, the
/// same store before aging (a baseline without relabel work), and `idle.ptrace`, 15 min of an idle desktop a day
/// after the last. Without the variable the test does nothing. A release console host replaying the trace at its
/// recorded speed (`--source replay:<folder>\idle.ptrace --replay-speed recorded`; its live labels are IDLE, so the
/// relabel does not pause for them) relabels the store and logs its totals; with `--pipe`, the Advice worker
/// evaluates the window at the same time (N3R-F08).
#[test]
fn slow_relabel_measure_store() {
    let Ok(target) = std::env::var("PERFY_RELABEL_MEASURE_DIR") else {
        return;
    };
    let days: i64 = std::env::var("PERFY_RELABEL_MEASURE_DAYS")
        .ok()
        .and_then(|d| d.parse().ok())
        .unwrap_or(1)
        .clamp(1, 30);
    let idle = traces::f1();
    let game = traces::f10d();
    let compile = traces::f2();
    let mut inputs: Vec<SecondInput> = Vec::new();
    let mut next = 0i64;
    let push = |part: &[SecondInput], out: &mut Vec<SecondInput>, next: &mut i64| {
        for i in part {
            let mut i = i.clone();
            i.t = at(*next);
            out.push(i);
            *next += 1;
        }
    };
    while next < days * DAY_S - 4000 {
        for _ in 0..6 {
            push(&idle, &mut inputs, &mut next);
        }
        push(&game, &mut inputs, &mut next);
        for _ in 0..2 {
            push(&idle, &mut inputs, &mut next);
        }
        push(&compile, &mut inputs, &mut next);
    }
    let h = live("relabel-measure-live", &inputs, true);
    let to = PathBuf::from(target);
    std::fs::create_dir_all(&to).expect("folder");
    let db = to.join("perfy.db");
    std::fs::copy(h.dir.join("perfy.db"), &db).expect("copy");
    // The live store as written, for a baseline run without relabel work.
    std::fs::create_dir_all(to.join("live")).expect("folder");
    std::fs::copy(h.dir.join("perfy.db"), to.join("live").join("perfy.db")).expect("copy");
    age(&db);
    let quiet: Vec<SecondInput> = (0..900usize)
        .map(|n| {
            let mut i = idle[n % idle.len()].clone();
            i.t = at((days + 1) * DAY_S + n as i64);
            i
        })
        .collect();
    let trace_dir = TestDir::new("relabel-measure-trace");
    let trace = crate::analytics::tests::write_trace(&trace_dir, &quiet);
    std::fs::copy(&trace, to.join("idle.ptrace")).expect("trace");
    println!(
        "{} seconds from {} to {}, {} pending block(s)",
        inputs.len(),
        crate::format::utc(inputs[0].t),
        crate::format::utc(inputs[inputs.len() - 1].t),
        pending_starts(&db).len()
    );
}

/// Item 260 (P-F20): a plan whose reads keep their decoded blocks from one slice to the next is the plan whose reads
/// decode them each time: the same rewrite (every label chunk written, the episodes, the sessions, the marks) and
/// the same counts, with the plan's budget and with a budget too small for a block of every series. Over 4 h blocks
/// and over a day compacted into one block.
#[test]
fn a_plan_with_kept_blocks_equals_a_plan_that_decodes_each_read() {
    for daily in [false, true] {
        let dir = TestDir::new("relabel-kept");
        let db = f10d_live(&dir, daily);
        age(&db);
        let mut w = writer(&db);
        let starts = pending_starts(&db);
        assert_eq!(starts.len(), if daily { 1 } else { 2 }, "{starts:?}");
        for start in starts {
            let plans: Vec<String> = [None, Some(KEPT_BLOCKS), Some(64 * 1024)]
                .into_iter()
                .map(|kept| {
                    let mut host = TestHost::new(&mut w);
                    let planned = plan_block_with(
                        &db,
                        start,
                        NOW,
                        &ClassifierConfig::default(),
                        &mut host,
                        PlanLimits {
                            kept,
                            ..PlanLimits::default()
                        },
                    )
                    .expect("plan");
                    format!("{planned:?}")
                })
                .collect();
            assert!(plans[0].starts_with("Rewrite"), "{}", plans[0]);
            assert_eq!(
                (&plans[1], &plans[2]),
                (&plans[0], &plans[0]),
                "daily {daily}, block {start:?}"
            );
        }
    }
}

/// Item 563: a plan whose kept blocks are freed at every pacing point (as when an Advice evaluation takes the read
/// turn at each of them) gives the rewrite and the counts of the plan that keeps them, over a day compacted into one
/// block; the blocks freed held decoded data.
#[test]
fn a_plan_whose_kept_blocks_are_freed_at_each_pause_equals_the_plan_that_keeps_them() {
    let dir = TestDir::new("relabel-kept-freed");
    let db = f10d_live(&dir, true);
    age(&db);
    let mut w = writer(&db);
    let start = *pending_starts(&db).first().expect("the day block");
    let mut plan = |free: bool| {
        let mut host = TestHost::new(&mut w);
        host.free_kept = free.then(Vec::new);
        let planned =
            plan_block(&db, start, NOW, &ClassifierConfig::default(), &mut host).expect("plan");
        (format!("{planned:?}"), host.free_kept.unwrap_or_default())
    };
    let (kept, _) = plan(false);
    let (freed, bytes) = plan(true);
    assert!(kept.starts_with("Rewrite"), "{kept}");
    assert_eq!(
        (&freed, bytes.iter().any(|b| *b > 0)),
        (&kept, true),
        "{} pauses, bytes freed {bytes:?}",
        bytes.len()
    );
}

/// Item 563: at the replay's end the plan hands over its kept blocks, which held decoded data, and drops the facts of
/// the inventory snapshots it read but no stepped second applied (those taken at or after its last second, up to
/// 24 h past the block), before it patches the block's chunks (the patching paces once per label series); a
/// snapshot within the replay is applied, not counted.
#[test]
fn the_kept_blocks_and_the_facts_past_the_replay_are_dropped_before_the_patching() {
    let dir = TestDir::new("relabel-facts-dropped");
    let db = f10d_live(&dir, false);
    age(&db);
    let inputs = f10d(ACROSS_04);
    let last = inputs.last().expect("inputs").t.micros() / SECOND_US - T0;
    let model = |k: i64| format!("Model {k}");
    for k in 0..6 {
        // One snapshot within the replay (applied), five after its end (never applied).
        let s = if k == 0 {
            last - 100
        } else {
            last + 600 + 60 * k
        };
        let snapshot = Snapshot::new(at(s), facts_with_second_drive(Some((&model(k), "ssd"))))
            .expect("snapshot");
        writer(&db).record_inventory(&snapshot).expect("inventory");
    }
    let start = *pending_starts(&db).first().expect("the newest block");
    let mut w = writer(&db);
    let mut host = TestHost::new(&mut w);
    let planned =
        plan_block(&db, start, NOW, &ClassifierConfig::default(), &mut host).expect("plan");
    let Planned::Rewrite(_, stats) = planned else {
        panic!("block {start:?}: {planned:?}");
    };
    let (kept_bytes, facts, paced_before) = host.replay_end.expect("the replay's end");
    assert_eq!(
        (
            stats.facts_dropped,
            facts,
            kept_bytes > 0,
            host.paced > paced_before
        ),
        (5, 5, true, true),
        "{stats:?}, {kept_bytes} bytes kept, paced {paced_before} then {}",
        host.paced
    );
}

/// Item 574 (BC-3496): a plan that reads the block's old label chunks in one view per chunk, or all in one view as
/// before the item, gives the rewrite and the counts of the plan that reads them in views of [`OLD_CHUNKS_READ`]
/// bytes, over two 4 h blocks and over a day compacted into one block.
#[test]
fn a_plan_that_reads_its_old_chunks_in_several_views_equals_the_plan_that_reads_them_in_one() {
    for daily in [false, true] {
        let dir = TestDir::new("relabel-old-chunks");
        let db = f10d_live(&dir, daily);
        age(&db);
        let mut w = writer(&db);
        let starts = pending_starts(&db);
        assert_eq!(starts.len(), if daily { 1 } else { 2 }, "{starts:?}");
        for start in starts {
            let plans: Vec<String> = [OLD_CHUNKS_READ, 0, usize::MAX]
                .into_iter()
                .map(|old_read| {
                    let mut host = TestHost::new(&mut w);
                    let planned = plan_block_with(
                        &db,
                        start,
                        NOW,
                        &ClassifierConfig::default(),
                        &mut host,
                        PlanLimits {
                            old_read,
                            ..PlanLimits::default()
                        },
                    )
                    .expect("plan");
                    format!("{planned:?}")
                })
                .collect();
            assert!(plans[0].starts_with("Rewrite"), "{}", plans[0]);
            assert_eq!(
                (&plans[1], &plans[2]),
                (&plans[0], &plans[0]),
                "daily {daily}, block {start:?}"
            );
        }
    }
}

/// Adds `n` label series to the label group of the store at `db`, as a damaged or tampered catalogue holds them: each a
/// copy of `label.state`'s catalogue row under a source of its own (a key that this build never writes), with a copy
/// of its chunks when `chunks` (values at the relabelled seconds that no column of the replay gives). Returns the
/// series added.
fn add_label_series(db: &Path, n: usize, chunks: bool) -> usize {
    let conn = open(db, Access::ReadWrite).expect("open");
    conn.execute_batch("BEGIN").expect("begin");
    let state: i64 = conn
        .query_row(
            "SELECT s.id FROM series s JOIN metric m ON m.id = s.metric \
             WHERE m.name = 'label.state' AND s.sample_group = ?1",
            [i64::from(LABEL_GROUP.id.0)],
            |r| r.get(0),
        )
        .expect("label.state");
    let mut added = 0;
    for k in 0..n {
        added += conn
            .execute(
                "INSERT INTO series (metric, entity, source, sample_group, scale) \
                 SELECT metric, entity, ?1, sample_group, scale FROM series WHERE id = ?2",
                (format!("crafted-{k}"), state),
            )
            .expect("series");
        if chunks {
            let id = conn.last_insert_rowid();
            conn.execute(
                "INSERT INTO raw_chunk (series, block_start, valid_count, min_value, max_value, data) \
                 SELECT ?1, block_start, valid_count, min_value, max_value, data FROM raw_chunk WHERE series = ?2",
                (id, state),
            )
            .expect("chunks");
        }
    }
    conn.execute_batch("COMMIT").expect("commit");
    added
}

/// Item 613 (BC-3739): a plan that holds a column only for the label series its replay writes gives the rewrite and
/// the counts of the plan that holds one for every label series of the catalogue, as before the item, over two 4 h
/// blocks and over a day compacted into one block, with two label series that the replay never writes and whose
/// chunks hold values at the relabelled seconds (their samples there become unset in both plans).
#[test]
fn a_plan_with_a_column_per_written_series_equals_the_plan_with_a_column_per_catalogue_series() {
    for daily in [false, true] {
        let dir = TestDir::new("relabel-columns-every");
        let db = f10d_live(&dir, daily);
        age(&db);
        assert_eq!(add_label_series(&db, 2, true), 2);
        let mut w = writer(&db);
        let starts = pending_starts(&db);
        assert_eq!(starts.len(), if daily { 1 } else { 2 }, "{starts:?}");
        for start in starts {
            let plans = [true, false].map(|every| {
                columns::set_every_series(every);
                let mut host = TestHost::new(&mut w);
                let planned = plan_block(&db, start, NOW, &ClassifierConfig::default(), &mut host);
                columns::set_every_series(false);
                (format!("{:?}", planned.expect("plan")), columns::held())
            });
            let [(every, every_held), (written, written_held)] = plans;
            assert!(every.starts_with("Rewrite"), "{every}");
            assert_eq!(
                (&written, written_held.0 < every_held.0),
                (&every, true),
                "daily {daily}, block {start:?}: columns {every_held:?} for every series, {written_held:?} written"
            );
        }
    }
}

/// Item 613 (BC-3739): in a store whose catalogue holds 5 000 more label series than this build writes (a damaged or
/// tampered store), the plan of a 4 h block holds the label columns of the plan before they were added, at most
/// [`LABEL_COLUMNS`], and gives the same rewrite; before the item it held one column per label series of the
/// catalogue.
#[test]
fn the_label_columns_of_a_plan_are_those_of_the_series_it_writes() {
    let dir = TestDir::new("relabel-columns-crafted");
    let db = f10d_live(&dir, false);
    age(&db);
    let start = *pending_starts(&db).first().expect("a block");
    let plan = || {
        let mut w = writer(&db);
        let mut host = TestHost::new(&mut w);
        let planned = plan_block(&db, start, NOW, &ClassifierConfig::default(), &mut host);
        (format!("{:?}", planned.expect("plan")), columns::held())
    };
    let (before, held_before) = plan();
    assert_eq!(add_label_series(&db, 5_000, false), 5_000);
    let catalogue = label_block_of(&db, start).0.series.len();
    let (after, held_after) = plan();
    assert!(before.starts_with("Rewrite"), "{before}");
    assert_eq!(
        (after == before, held_after, held_after.0 <= LABEL_COLUMNS),
        (true, held_before, true),
        "{catalogue} label series in the catalogue; columns and bytes {held_before:?} before, {held_after:?} after"
    );
}

/// Rewrites the label block at `start` of the store at `db` as one of `n` ticks 100 ms apart from its start, as a
/// damaged or tampered store holds it: its ticks row, and each label series' chunk as `n` copies of its first sample.
pub(crate) fn widen_label_block(db: &Path, start: Timestamp, n: usize) {
    let conn = open(db, Access::ReadWrite).expect("open");
    let ticks: Vec<Timestamp> = (0..n)
        .map(|i| Timestamp::from_micros(start.micros() + i64::try_from(i).expect("tick") * 100_000))
        .collect();
    let count = i64::try_from(n).expect("count");
    conn.execute(
        "UPDATE raw_ticks SET data = ?1, tick_count = ?2 WHERE sample_group = ?3 AND block_start = ?4",
        (
            perfy_store::ticks::encode_ticks(&ticks).expect("ticks"),
            count,
            i64::from(LABEL_GROUP.id.0),
            start.micros(),
        ),
    )
    .expect("ticks row");
    let chunks: Vec<(i64, Vec<u8>)> = conn
        .prepare(
            "SELECT c.series, c.data FROM raw_chunk c JOIN series s ON s.id = c.series \
             WHERE s.sample_group = ?1 AND c.block_start = ?2",
        )
        .expect("prepare")
        .query_map((i64::from(LABEL_GROUP.id.0), start.micros()), |r| {
            Ok((r.get(0)?, r.get(1)?))
        })
        .expect("query")
        .collect::<Result<_, _>>()
        .expect("chunks");
    for (series, data) in chunks {
        let decoded = perfy_store::chunk::decode_chunk(&data).expect("decode");
        let first = decoded.first().copied().unwrap_or(UNSET);
        let valid = if first.value.is_some() { count } else { 0 };
        conn.execute(
            "UPDATE raw_chunk SET data = ?1, valid_count = ?2, min_value = ?3, max_value = ?3 \
             WHERE series = ?4 AND block_start = ?5",
            (
                perfy_store::chunk::encode_chunk(&vec![first; n]).expect("chunk"),
                valid,
                first.value,
                series,
                start.micros(),
            ),
        )
        .expect("chunk row");
    }
}

/// Item 613 (BC-3856; columns-1 of the security review of 2026-12-28): a label block with more ticks than a day of the
/// 1 s grid ([`LABEL_BLOCK_TICKS`], a damaged or tampered store) is refused as a block that cannot be relabelled, so
/// its labels are kept, before its replay holds a label column for its relabelled seconds; one of a day's ticks is
/// planned (a rewrite). Before, a block of up to 2^20 ticks was replayed, its label columns up to 1 848 567 904 bytes.
#[test]
fn a_label_block_with_more_ticks_than_a_day_keeps_its_labels() {
    let planned = |n: usize| {
        let dir = TestDir::new("relabel-wide-block");
        let db = f10d_live(&dir, false);
        age(&db);
        let start = *pending_starts(&db).first().expect("a block");
        widen_label_block(&db, start, n);
        let mut w = writer(&db);
        let mut host = TestHost::new(&mut w);
        match plan_block(&db, start, NOW, &ClassifierConfig::default(), &mut host) {
            Err(PlanError::Block(e))
                if e.contains(&format!("more than the {LABEL_BLOCK_TICKS}")) =>
            {
                "refused".to_owned()
            }
            Ok(Planned::Rewrite(..)) => "rewrite".to_owned(),
            other => format!("{other:?}"),
        }
    };
    assert_eq!(
        (planned(LABEL_BLOCK_TICKS + 1), planned(LABEL_BLOCK_TICKS)),
        ("refused".to_owned(), "rewrite".to_owned())
    );
}

/// Stamps every other tick of the label block at `start` of the store at `db` with this build's version (its
/// `label.version` chunk rewritten in place), so that a plan relabels every other second and keeps the samples of the
/// seconds between them: each changed chunk of the rewrite then holds samples, with a validity that alternates.
fn refresh_every_other_second(db: &Path, start: Timestamp) {
    let (labels, _) = label_block_of(db, start);
    let current = store::stored_sample(labels.version_resolution, Some(f64::from(NOW)));
    let key = (i64::from(labels.version.0), start.micros());
    let conn = open(db, Access::ReadWrite).expect("open");
    let data: Vec<u8> = conn
        .query_row(
            "SELECT data FROM raw_chunk WHERE series = ?1 AND block_start = ?2",
            key,
            |r| r.get(0),
        )
        .expect("version chunk");
    let samples: Vec<ChunkSample> = perfy_store::chunk::decode_chunk(&data)
        .expect("decode")
        .into_iter()
        .enumerate()
        .map(|(i, s)| {
            if i % 2 == 1 && s.value.is_some() {
                current
            } else {
                s
            }
        })
        .collect();
    let values = || samples.iter().filter_map(|s| s.value);
    conn.execute(
        "UPDATE raw_chunk SET data = ?1, min_value = ?2, max_value = ?3 WHERE series = ?4 AND block_start = ?5",
        (
            perfy_store::chunk::encode_chunk(&samples).expect("chunk"),
            values().min(),
            values().max(),
            key.0,
            key.1,
        ),
    )
    .expect("version row");
}

/// Item 613 (BC-3739; columns-2 of the security review of 2026-12-28): the plan holds the new label chunks of its
/// rewrite, one for each label series of the catalogue whose chunk changes, and refuses as a block that cannot be
/// relabelled (its labels kept) a plan whose new chunks take more than their bound ([`PlanLimits::rewrite_max`],
/// [`REWRITE_CHUNKS_HELD`] in a shipped build). Here the first block the relabel plans in the aged F10d store: its own
/// series take 2 871 bytes (the figure analytics.md section 14 and TM-93 quote); with every other second of the block
/// kept at this build's version and 100 label series added whose chunks hold values at every second, each crafted
/// series gives a new chunk whose samples alternate between unset and kept, and the plan counts at least a validity
/// bitmap of the block's ticks for each beside the slots of the rewrite (item 613's review: with every second
/// relabelled each crafted chunk was emptied, a slot without bytes, so the test passed without the chunks' bytes
/// counted); planned at the bytes its rewrite takes, refused one byte below. Before, nothing counted them: a crafted
/// store of 10 000 series whose samples change at the relabelled seconds made a plan hold about 110 MB.
#[test]
fn a_plan_whose_new_label_chunks_exceed_their_bound_keeps_its_labels() {
    let dir = TestDir::new("relabel-rewrite-bound");
    let db = f10d_live(&dir, false);
    age(&db);
    let start = *pending_starts(&db).first().expect("a block");
    // The rewrite's bytes, and those of the slots of its chunks' vector.
    let plan = |rewrite_max: usize| {
        let mut w = writer(&db);
        let mut host = TestHost::new(&mut w);
        let limits = PlanLimits {
            rewrite_max,
            ..PlanLimits::default()
        };
        match plan_block_with(
            &db,
            start,
            NOW,
            &ClassifierConfig::default(),
            &mut host,
            limits,
        ) {
            Ok(Planned::Rewrite(rewrite, stats)) => Ok((
                usize::try_from(stats.rewrite_bytes).expect("bytes"),
                rewrite.chunks.capacity() * std::mem::size_of::<store::NewChunk>(),
            )),
            Err(PlanError::Block(e)) if e.starts_with("label chunks") => Err(()),
            other => panic!("{other:?}"),
        }
    };
    let (aged, _) = plan(REWRITE_CHUNKS_HELD).expect("planned");
    refresh_every_other_second(&db, start);
    let own = plan(REWRITE_CHUNKS_HELD).expect("planned");
    assert_eq!(add_label_series(&db, 100, true), 100);
    let crafted = plan(REWRITE_CHUNKS_HELD).expect("planned");
    let ticks = label_block_of(&db, start).1.ticks.len();
    let blobs = |(bytes, slots): (usize, usize)| bytes - slots;
    let added = blobs(crafted) - blobs(own);
    assert_eq!(
        (
            aged,
            added >= 100 * ticks.div_ceil(8),
            plan(crafted.0).map(|p| p.0),
            plan(crafted.0 - 1)
        ),
        (2_871, true, Ok(crafted.0), Err(())),
        "rewrite bytes and slots: {own:?} for the store's own series, {crafted:?} with the 100 added; {added} bytes of \
         chunks for {ticks} ticks"
    );
}

/// Item 613: the label series the replay can write, those the engine binds (`record::bind`) on a machine with more
/// GPUs, disks and network interfaces than it scores (each on an entity of its own), are [`LABEL_COLUMNS`], the bound
/// stated beside the plan's held bytes; and that binding holds every resource kind the record stores, so that a kind
/// added to the record without an instance here fails the test (item 613's review: the binding was written out by
/// hand, so a new kind left the test and the bound passing).
#[test]
fn the_label_series_a_replay_can_write_are_the_stated_column_bound() {
    use perfy_analyze::inventory::{GpuKind, Inventory};
    use perfy_analyze::mapper::Layout;
    use perfy_analyze::score::MAX_INSTANCES;
    let many = MAX_INSTANCES + 4;
    let mut inv = Inventory::reference_machine();
    let mut gpu = *inv.gpus.first().expect("a GPU");
    gpu.kind = GpuKind::Discrete;
    let disk = *inv.disks.first().expect("a disk");
    let net = *inv.nets.first().expect("a network interface");
    inv.gpus = vec![gpu; many];
    inv.disks = vec![disk; many];
    inv.nets = vec![net; many];
    let mut layout = Layout::default();
    for i in 0..many {
        layout
            .gpus
            .push(EntityKey::gpu(&format!("PCI\\VEN_0000&DEV_{i:04}")).expect("gpu"));
        layout
            .disks
            .push(EntityKey::disk("Model", &format!("SN-PLACEHOLDER-{i}")).expect("disk"));
        layout
            .nets
            .push(EntityKey::net(&format!("{{00000000-0000-0000-0000-{i:012x}}}")).expect("net"));
    }
    let bound = record::bind(&layout, &inv);
    let kinds: std::collections::BTreeSet<ResourceKind> =
        bound.iter().map(|(r, _)| r.kind).collect();
    let stored: std::collections::BTreeSet<ResourceKind> =
        (0..=u8::MAX).filter_map(record::kind_of_code).collect();
    let keys: std::collections::BTreeSet<SeriesKey> =
        record::series(&bound).into_iter().map(|d| d.key).collect();
    assert_eq!((keys.len(), &kinds), (LABEL_COLUMNS, &stored), "{keys:?}");
}

/// Item 613's review (BC-3736): a label column holds at most [`column_bytes_max`] heap bytes at every length up to
/// the tick cap, for the samples that make it largest: every sample at its 12 bytes, and intervals of unset samples
/// or one sample short of that before such an interval, so that its buffer doubles from a shorter one. Item 613's
/// bound, 12 bytes a sample, was below what a column of 14 400 such samples holds (184 928 bytes, against 172 800).
#[test]
fn a_label_column_holds_at_most_its_stated_bytes_at_every_length() {
    use perfy_store::open_column::MARK_EVERY;
    let largest = |i: usize| ChunkSample {
        value: Some(if i.is_multiple_of(2) {
            1 << 62
        } else {
            -(1 << 62)
        }),
        flags: SampleFlags::CLAMPED,
    };
    let unset = ChunkSample {
        value: None,
        flags: SampleFlags::NONE,
    };
    // Each pattern gives the sample at index `i`.
    let patterns: [(&str, &dyn Fn(usize) -> ChunkSample); 3] = [
        ("every sample at its largest", &largest),
        ("every other interval unset", &|i| {
            if (i / MARK_EVERY).is_multiple_of(2) {
                unset
            } else {
                largest(i)
            }
        }),
        ("every other interval one sample short", &|i| {
            if (i / MARK_EVERY).is_multiple_of(2) && i % MARK_EVERY == MARK_EVERY - 1 {
                unset
            } else {
                largest(i)
            }
        }),
    ];
    let cap = perfy_store::validity::MAX_CHUNK_SAMPLES;
    let mut over = Vec::new();
    let mut at_4h = Vec::new();
    for (name, sample) in patterns {
        let mut column = PackedColumn::new();
        for i in 0..cap {
            column.push(sample(i));
            let len = i + 1;
            if len.is_multiple_of(MARK_EVERY) || len == 14_400 || len == cap {
                let held = column.heap_bytes();
                if held > column_bytes_max(len) {
                    over.push((name, len, held, column_bytes_max(len)));
                }
                if len == 14_400 {
                    at_4h.push((name, held));
                }
            }
        }
    }
    assert_eq!(over, Vec::new(), "held at 14 400 samples: {at_4h:?}");
}

/// The label series of the aged store at `db` and its label block at `start`, read before any of its rows is damaged.
fn label_block_of(db: &Path, start: Timestamp) -> (LabelSeries, store::LabelBlock) {
    let view = sealed(db).expect("view");
    let labels = view
        .label_series()
        .expect("label series")
        .expect("registered");
    let block = view
        .label_block(&labels, start)
        .expect("label block")
        .expect("the block");
    (labels, block)
}

/// Sets the chunks of `series` in the label block at `start` to `bytes` zero bytes each, as a damaged or tampered
/// store holds them; returns how many rows changed.
fn set_label_chunks(db: &Path, start: Timestamp, series: &[SeriesId], bytes: usize) -> usize {
    let conn = open(db, Access::ReadWrite).expect("open");
    let bytes = i64::try_from(bytes).expect("size");
    series
        .iter()
        .map(|id| {
            conn.execute(
                "UPDATE raw_chunk SET data = zeroblob(?1) WHERE series = ?2 AND block_start = ?3",
                (bytes, i64::from(id.0), start.micros()),
            )
            .expect("damage")
        })
        .sum()
}

/// Item 574 (BC-3496): in a damaged or tampered store whose 00:00 block holds four label chunks at their size cap
/// (`chunk::MAX_BLOB`), the `label.version` chunk and three read after it, the read of the block's old chunks holds at
/// most [`OLD_CHUNKS_HELD`] bytes at once, the version chunk the plan keeps from its first view counted (item 604), and
/// gives every label series' chunk in order.
/// The capped chunks read after the version chunk make the bound's worst case: a batch's capped chunk beside the
/// kept version chunk, more than [`OLD_CHUNKS_READ`] and one cap (so the test fails if the kept version chunk is
/// left out of the count). Read in one view, as before the item, the same store holds more than the bound. Four
/// capped chunks are enough to exceed it; capping all 29 chunks of the block would write about 310 MB to the test's
/// store for the same check.
#[test]
fn the_read_of_a_blocks_old_chunks_at_their_cap_holds_at_most_its_bound() {
    let cap = perfy_store::chunk::MAX_BLOB;
    let dir = TestDir::new("relabel-old-chunks-capped");
    let db = f10d_live(&dir, false);
    age(&db);
    let start = at(0);
    let (labels, block) = label_block_of(&db, start);
    let ids: Vec<SeriesId> = labels
        .series
        .iter()
        .map(|(id, _)| *id)
        .collect::<std::collections::BTreeSet<_>>()
        .into_iter()
        .collect();
    // Read in id order: the three chunks after the version chunk, the nearest ones before it when fewer follow.
    let (after, before): (Vec<SeriesId>, Vec<SeriesId>) = ids
        .iter()
        .copied()
        .filter(|id| *id != labels.version)
        .partition(|id| *id > labels.version);
    let mut capped: Vec<SeriesId> = after.into_iter().take(3).collect();
    let more = 3 - capped.len();
    capped.extend(before.into_iter().rev().take(more));
    capped.push(labels.version);
    assert_eq!(set_label_chunks(&db, start, &capped, cap), 4);
    let kept = sealed(&db)
        .expect("view")
        .chunk_read(labels.version, start)
        .expect("version chunk");
    let read = |budget: usize| {
        held::reset();
        let mut given = Vec::new();
        let read = each_old_chunk(&db, &labels, &block, &kept, &ids, budget, |id, old| {
            given.push((id, old.map_or(0, <[u8]>::len)));
            Ok(true)
        })
        .expect("read");
        let OldChunks::Read = read else {
            panic!("{read:?}");
        };
        (held::peak(), given)
    };
    let (peak, given) = read(OLD_CHUNKS_READ);
    let (one_view, ..) = read(usize::MAX);
    let order: Vec<SeriesId> = given.iter().map(|(id, _)| *id).collect();
    assert_eq!(
        (
            peak > OLD_CHUNKS_READ + cap && peak <= OLD_CHUNKS_HELD,
            one_view > OLD_CHUNKS_HELD,
            order == ids,
            given.iter().filter(|(_, len)| *len == cap).count(),
            matches!(&kept, store::ChunkRead::Blob(v) if v.len() == cap),
        ),
        (true, true, true, 4, true),
        "peak {peak}, in one view {one_view}, bound {OLD_CHUNKS_HELD}"
    );
}

/// Item 574 (item 518): a label chunk longer than its size cap, the last chunk of the block in read order (the
/// label series with the highest id that has one, other than the version and the state), is refused unread as a
/// row of the block that does not decode, the same way when the plan reads it in a view of its own after patching
/// the others as when it reads every chunk in one view.
#[test]
fn a_label_chunk_over_its_cap_read_in_a_later_view_is_refused_as_before() {
    let dir = TestDir::new("relabel-old-chunk-over");
    let db = f10d_live(&dir, false);
    age(&db);
    let start = at(0);
    let (labels, _) = label_block_of(&db, start);
    let view = sealed(&db).expect("view");
    let last = labels
        .series
        .iter()
        .map(|(id, _)| *id)
        .filter(|id| *id != labels.version && *id != labels.state)
        .filter(|id| view.label_chunk(*id, start).expect("chunk").is_some())
        .max()
        .expect("a label series with a chunk in the block");
    drop(view);
    assert_eq!(
        set_label_chunks(&db, start, &[last], perfy_store::chunk::MAX_BLOB + 1),
        1
    );
    let mut w = writer(&db);
    let errors: Vec<String> = [0, usize::MAX]
        .into_iter()
        .map(|old_read| {
            let mut host = TestHost::new(&mut w);
            match plan_block_with(
                &db,
                start,
                NOW,
                &ClassifierConfig::default(),
                &mut host,
                PlanLimits {
                    old_read,
                    ..PlanLimits::default()
                },
            ) {
                Err(PlanError::Block(e)) => e,
                other => format!("not a block error: {other:?}"),
            }
        })
        .collect();
    assert_eq!(
        (errors[0].starts_with("label chunk: "), &errors[1]),
        (true, &errors[0]),
        "{errors:?}"
    );
}

/// N3R-F01 (the reviewer's probe): the daily job of the next day compacts the day while the 00:00 block is planned.
/// The plan says the block changed, never that its rows are corrupt; the day block stays pending, and its plan
/// relabels it to the live labels.
#[test]
fn a_block_compacted_during_its_plan_stays_pending() {
    let inputs = f10d(ACROSS_04);
    let live_dir = TestDir::new("relabel-compact-live");
    let live_db = f10d_live(&live_dir, false);
    let dir = TestDir::new("relabel-compact");
    let db = copy(&live_db, &dir);
    age(&db);
    let pending = pending_starts(&db);
    assert_eq!(pending, [at(4 * 3600), at(0)]);
    {
        let mut w = writer(&db);
        let mut host = TestHost::new(&mut w);
        host.hook = Some(Box::new(|w: &mut Writer, call: usize| {
            if call == 1 {
                w.run_daily(at(DAY_S + 3600), &perfy_store::jobs::JobPolicy::default())
                    .expect("daily");
            }
        }));
        let planned =
            plan_block(&db, at(0), NOW, &ClassifierConfig::default(), &mut host).expect("plan");
        assert!(matches!(planned, Planned::Changed), "{planned:?}");
    }
    assert_eq!(pending_starts(&db), [at(0)], "the day block, pending");
    relabel_one(&db, at(0));
    let (from, to) = span(&inputs);
    assert_eq!(labels(&db, from, to), labels(&live_db, from, to));
    assert!(pending_starts(&db).is_empty());
}

/// N3R-F01: a plan that cannot read the store is transient, not a block error.
#[test]
fn a_store_that_cannot_be_read_is_a_transient_error() {
    let dir = TestDir::new("relabel-transient");
    let mut w = writer(&dir.join("perfy.db"));
    let mut host = TestHost::new(&mut w);
    let missing = dir.join("absent").join("perfy.db");
    let e = plan_block(
        &missing,
        at(0),
        NOW,
        &ClassifierConfig::default(),
        &mut host,
    )
    .expect_err("no store");
    assert!(matches!(e, PlanError::Transient(_)), "{e:?}");
}

/// N3R-F02 (the reviewer's probe): at every pacing call the store's writer commits a row and checkpoints the WAL in
/// full; no call finds the checkpoint blocked by a read view of the plan.
#[test]
fn no_read_view_is_open_while_the_plan_paces() {
    let dir = TestDir::new("relabel-wal");
    let db = f10d_live(&dir, false);
    age(&db);
    let blocked = std::cell::RefCell::new(Vec::new());
    let calls = std::cell::Cell::new(0usize);
    {
        let mut w = writer(&db);
        let mut host = TestHost::new(&mut w);
        host.hook = Some(Box::new(|w: &mut Writer, call: usize| {
            calls.set(call);
            w.connection()
                .execute(
                    "INSERT INTO job_state (name, done_until) VALUES ('test/wal', ?1) \
                     ON CONFLICT (name) DO UPDATE SET done_until = excluded.done_until",
                    [i64::try_from(call).unwrap_or(0)],
                )
                .expect("write");
            let busy: i64 = w
                .connection()
                .query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |r| r.get(0))
                .expect("checkpoint");
            if busy != 0 {
                blocked.borrow_mut().push(call);
            }
        }));
        let planned =
            plan_block(&db, at(0), NOW, &ClassifierConfig::default(), &mut host).expect("plan");
        assert!(matches!(planned, Planned::Rewrite(..)), "{planned:?}");
    }
    assert!(calls.get() > 30, "{} pacing calls", calls.get());
    assert!(
        blocked.borrow().is_empty(),
        "checkpoint blocked at calls {:?} of {}",
        blocked.borrow(),
        calls.get()
    );
}

/// N3R-F03 (the reviewer's probe): the 04:00 label block is gone (as quarantine removes it), and an episode and a
/// session of version 4 start at 05:00, another pair of the current version at 05:20. Relabelling the 00:00 block
/// replaces only the rows that start at its relabelled seconds, and past the block only a current-version row that a
/// replay row of its key contains (item 626's review, 626-tests-1): the replay steps no second of the gone block, so
/// none of its rows reaches 05:00, and the rows of 05:00 and 05:20 stay.
#[test]
fn a_missing_label_block_does_not_widen_the_row_delete() {
    let dir = TestDir::new("relabel-gone");
    let db = f10d_live(&dir, false);
    age(&db);
    let later = |db: &Path| {
        let (e, s) = rows(db);
        let n = |starts: Vec<Timestamp>| starts.iter().filter(|t| **t >= at(4 * 3600)).count();
        (
            n(e.iter().map(|e| e.start).collect()),
            n(s.iter().map(|s| s.start).collect()),
        )
    };
    {
        let mut w = writer(&db);
        for (start, version) in [(5 * 3600, OLD), (5 * 3600 + 1200, NOW)] {
            assert!(w.record_episode(EpisodeRow {
                resource: ResourceKind::Cpu1T as u8,
                entity: "cpu/pkg0".to_owned(),
                start: at(start),
                end: at(start + 600),
                sustained: true,
                tags: 0,
                confidence: 0.8,
                workload: Some(2),
                version,
                top: Vec::new(),
            }));
            assert!(w.record_session(SessionRow {
                workload: 2,
                start: at(start),
                end: at(start + 600),
                seconds: 600,
                version,
                states: vec![(State::Limited.code(), 600)],
                limiters: Vec::new(),
                peaks: Vec::new(),
                means: Vec::new(),
                top: Vec::new(),
                fps_p50: None,
                fps_p1: None,
                game: None,
                fps_capped: None,
            }));
        }
        w.stage().expect("stage");
        let block = (T0 + 4 * 3600) * SECOND_US;
        w.connection()
            .execute(
                "DELETE FROM raw_chunk WHERE block_start = ?1 AND series IN \
                 (SELECT id FROM series WHERE sample_group = 10)",
                [block],
            )
            .expect("chunks");
        w.connection()
            .execute(
                "DELETE FROM raw_ticks WHERE sample_group = 10 AND block_start = ?1",
                [block],
            )
            .expect("ticks");
    }
    let before = later(&db);
    assert!(before.0 >= 2 && before.1 >= 2, "{before:?}");
    assert_eq!(pending_starts(&db), [at(0)]);
    relabel_one(&db, at(0));
    assert_eq!(later(&db), before, "the rows of 04:00 and later stay");
}

/// N3R-F04 (the reviewer's probe): the same plan applied twice (a commit timeout, then the plan queued again) inserts
/// its episodes and sessions once; the second application is `Stale`.
#[test]
fn a_rewrite_applied_twice_is_stale_the_second_time() {
    let dir = TestDir::new("relabel-twice");
    let db = f10d_live(&dir, false);
    age(&db);
    let mut w = writer(&db);
    let planned = {
        let mut host = TestHost::new(&mut w);
        plan_block(&db, at(0), NOW, &ClassifierConfig::default(), &mut host).expect("plan")
    };
    let Planned::Rewrite(r, _) = planned else {
        panic!("{planned:?}");
    };
    assert!(matches!(
        w.relabel_block(&r).expect("first"),
        Applied::Done { .. }
    ));
    let once = rows(&db);
    assert_eq!(w.relabel_block(&r).expect("second"), Applied::Stale);
    assert_eq!(rows(&db), once, "no row inserted twice");
}

/// What a second plan of the aged 00:00 block gave while the store's writer applied the first plan's rewrite R0 at
/// its pacing call `apply_at(k)` (`k`: the pacing calls of the first plan before its replay ended), with the old chunks
/// read in views of about `old_read` bytes (item 604, BC-3690): "changed" ([`Planned::Changed`]), or a rewrite as
/// "stale" or "applied" when the writer applied it after the plan; with the episode and session rows after R0 and at
/// the end.
fn plan_while_a_rewrite_applies(
    name: &str,
    old_read: usize,
    apply_at: impl Fn(usize) -> usize,
) -> (String, Rows, Rows) {
    let dir = TestDir::new(name);
    let db = f10d_live(&dir, false);
    age(&db);
    let mut w = writer(&db);
    let (r0, replay_calls) = {
        let mut host = TestHost::new(&mut w);
        let planned =
            plan_block(&db, at(0), NOW, &ClassifierConfig::default(), &mut host).expect("plan");
        let Planned::Rewrite(r0, _) = planned else {
            panic!("{planned:?}");
        };
        (r0, host.replay_end.map_or(0, |(.., calls)| calls))
    };
    let call = apply_at(replay_calls);
    let after_r0 = std::cell::RefCell::new(None);
    let planned = {
        let mut host = TestHost::new(&mut w);
        host.hook = Some(Box::new(|w: &mut Writer, n: usize| {
            if n == call {
                assert!(matches!(
                    w.relabel_block(&r0).expect("R0"),
                    Applied::Done { .. }
                ));
                *after_r0.borrow_mut() = Some(rows(&db));
            }
        }));
        plan_block_with(
            &db,
            at(0),
            NOW,
            &ClassifierConfig::default(),
            &mut host,
            PlanLimits {
                old_read,
                ..PlanLimits::default()
            },
        )
        .expect("plan")
    };
    let outcome = match planned {
        Planned::Changed => "changed".to_owned(),
        Planned::Rewrite(r, _) => match w.relabel_block(&r).expect("second") {
            Applied::Stale => "stale".to_owned(),
            Applied::Done { .. } => "applied".to_owned(),
        },
        other => format!("{other:?}"),
    };
    let after_r0 = after_r0
        .into_inner()
        .unwrap_or_else(|| panic!("R0 not applied at pacing call {call}"));
    (outcome, after_r0, rows(&db))
}

/// Item 604 (BC-3690): the writer applies a rewrite R0 of the 00:00 block (a commit the worker gave up waiting for)
/// at the first pacing call of a second plan of the same block, during its replay. The second plan computed the
/// block's older seconds before R0: it is listed again or refused, and the block's episodes and sessions are R0's,
/// none inserted twice.
#[test]
fn a_plan_whose_block_is_rewritten_during_its_replay_inserts_no_row_twice() {
    let (outcome, after_r0, end) =
        plan_while_a_rewrite_applies("relabel-rewritten-replay", OLD_CHUNKS_READ, |_| 1);
    assert_eq!(
        (
            outcome.as_str() == "changed" || outcome == "stale",
            end == after_r0
        ),
        (true, true),
        "{outcome}"
    );
}

/// Item 604 (BC-3690): [`a_plan_whose_block_is_rewritten_during_its_replay_inserts_no_row_twice`] with the old
/// chunks read in one view per chunk.
#[test]
fn a_plan_whose_block_is_rewritten_during_its_replay_inserts_no_row_twice_with_a_view_per_chunk() {
    let (outcome, after_r0, end) =
        plan_while_a_rewrite_applies("relabel-rewritten-replay-views", 0, |_| 1);
    assert_eq!(
        (
            outcome.as_str() == "changed" || outcome == "stale",
            end == after_r0
        ),
        (true, true),
        "{outcome}"
    );
}

/// Item 604 (BC-3690): with the old chunks read in one view per chunk, the writer applies R0 after the first view,
/// at the pacing call before the first chunk is patched: the next view finds the block's `label.version` chunk
/// changed, and the plan is listed again rather than patching the later chunks from the state after R0.
#[test]
fn a_block_rewritten_between_two_views_of_its_old_chunks_is_changed() {
    let (outcome, ..) =
        plan_while_a_rewrite_applies("relabel-rewritten-views", 0, |replay| replay + 1);
    assert_eq!(outcome, "changed");
}

/// 322 (review L2, BC-3024): a crash leaves the last two seconds the online classifier read without labels (it was
/// waiting for their look-ahead). The relabel steps them as look-ahead only: the second before them gets the
/// label it had online (busy from second 17, so LIMITED with seconds 18 and 19 in its window), and they stay
/// without a label. Here the store holds the flushed label of a stop at second 17 (UNCONSTRAINED), which the
/// aged copy relabels.
#[test]
fn a_crash_tail_is_look_ahead_for_the_relabel_and_stays_unlabelled() {
    let inputs: Vec<SecondInput> = (0..20)
        .map(|t| crate::analytics::tests::second(t, 17))
        .collect();
    let mut h = Harness::new("relabel-crash-live", true);
    for (k, i) in inputs.iter().enumerate() {
        if k < 18 {
            h.feed(i);
        } else {
            h.feed_unclassified(i);
        }
    }
    let h = sealed_live(h, &[], false, |_, _| {});
    let dir = TestDir::new("relabel-crash");
    let db = copy(&h.dir.join("perfy.db"), &dir);
    let (from, to) = (at(0), at(20));
    assert_eq!(labels(&db, from, to).len(), 18);
    age(&db);
    relabel_all(&db);
    let relabelled = labels(&db, from, to);
    let ticks: Vec<i64> = relabelled
        .iter()
        .map(|l| l.t.micros_since(from) / SECOND_US)
        .collect();
    assert_eq!(
        ticks,
        (0..18).collect::<Vec<_>>(),
        "18 and 19 keep no label"
    );
    assert_eq!(
        relabelled.last().and_then(|l| l.state),
        Some(perfy_analyze::label::State::Limited),
        "second 17 with 18 and 19 in its window"
    );
}

/// 322 (review M1, BC-3024): a short LV-03 stall has inputs and no stored label, as a dropped second; the relabel
/// steps it (the classifier carries its state across, LV-SR-03) instead of reading a gap, so it gives the online
/// labels.
#[test]
fn a_short_stall_is_relabelled_as_the_online_classifier_labelled_it() {
    let inputs = crate::analytics::tests::short_stall_run();
    let h = live("relabel-stall-live", &inputs, false);
    let dir = TestDir::new("relabel-stall");
    let db = copy(&h.dir.join("perfy.db"), &dir);
    let (from, to) = (at(0), at(40));
    let online = labels(&db, from, to);
    assert_eq!(online.len(), 37, "the 3 stall seconds have no label");
    age(&db);
    relabel_all(&db);
    let key = |l: &StoredLabel| (l.t, l.state, l.dominant().map(|d| d.kind));
    let relabelled: Vec<_> = labels(&db, from, to).iter().map(key).collect();
    assert_eq!(relabelled, online.iter().map(key).collect::<Vec<_>>());
}

/// N3R-F07: the store pins the label group to the id the collector registers its label series in, and (BC-3720) to
/// its period, by which the rewrite's row delete finds the end of a block's last second.
#[test]
fn the_store_pins_the_collectors_label_group() {
    assert_eq!(
        (
            perfy_store::relabel::LABEL_GROUP_ID,
            perfy_store::relabel::LABEL_PERIOD_US
        ),
        (LABEL_GROUP.id, LABEL_GROUP.period_us)
    );
}

/// The live store of `inputs` with its last block left open (not sealed), as while the collector runs.
pub(crate) fn live_unsealed(name: &str, inputs: &[SecondInput]) -> Harness {
    let mut h = Harness::new(name, true);
    for i in inputs {
        h.feed(i);
    }
    h.stop();
    h
}

/// N3R-F10: a block that holds an upgrade is not held back by a session that began after it (at a second of the
/// current version, which the rewrite does not own): its older seconds are relabelled although the session is still
/// open at the end of the sealed data. Before the fix the block waited for the end of that session (NotReady).
#[test]
fn a_session_that_began_after_the_upgrade_does_not_hold_the_block() {
    let dir = TestDir::new("relabel-upgrade");
    let db = f10d_open_live(&dir);
    age_until(&db, at(ACROSS_08 + 60));
    let block = at(4 * 3600);
    assert_eq!(pending_starts(&db), [block]);
    let mut w = writer(&db);
    let mut host = TestHost::new(&mut w);
    let planned =
        plan_block(&db, block, NOW, &ClassifierConfig::default(), &mut host).expect("plan");
    let relabelled = match &planned {
        Planned::Rewrite(_, stats) => Some(stats.relabelled),
        _ => None,
    };
    assert_eq!(relabelled, Some(60), "{planned:?}");
}

/// N3R-F11 (BC-66): the Inputs line sums no stored count as an integer. Counts at the limit (saturated by
/// `version_counts`) give a line with the right share instead of a panic in the Advice evaluation or in doctor.
#[test]
fn the_inputs_line_takes_counts_at_the_limit() {
    let counts = perfy_store::relabel::VersionCounts {
        current: u64::MAX,
        older: u64::MAX,
        kept: u64::MAX,
    };
    let line = inputs_text(&counts, 30, NOW, 0).unwrap_or_default();
    assert!(
        line.starts_with("  labels: 33 % of the labelled seconds"),
        "{line}"
    );
}

/// Item 613 (BC-3864; refused-1 of the security review of 2026-12-28): a block is kept for several causes (no stored
/// tick, input that does not decode, a label block too large to replay or to rewrite, a plan that panicked), so the
/// Inputs line's clause for the kept seconds names none of them: it says that Perfy could not redo the labels, without
/// saying that the measurements are gone or unreadable, and without pointing to the service log, which no longer holds
/// the cause for most of the line's 30 days (613-correctness-1, BC-3866).
#[test]
fn the_inputs_line_names_no_cause_for_the_seconds_it_keeps() {
    let counts = perfy_store::relabel::VersionCounts {
        current: 3,
        older: 0,
        kept: 4,
    };
    let line = inputs_text(&counts, 30, NOW, 0).unwrap_or_default();
    assert_eq!(
        line.split_once("; ").map(|(_, clause)| clause),
        Some("4 s keep the labels of an older version (Perfy could not redo them)\n"),
        "{line}"
    );
}

/// Item 577 (BC-3526): the window reads the relabel's share back from the Inputs line this writes, with the clauses
/// of skipped blocks and kept seconds after it; a line without seconds of an older version to relabel gives none.
#[test]
fn the_window_reads_the_share_of_the_inputs_line_while_the_relabel_runs() {
    let counts = |current, older, kept| perfy_store::relabel::VersionCounts {
        current,
        older,
        kept,
    };
    let share = |c, skipped| {
        let line = inputs_text(&c, 30, NOW, skipped).unwrap_or_default();
        perfy_wire::advice::relabel_share_in_line(&line)
    };
    assert_eq!(
        [
            share(counts(7, 2, 1), 0),
            share(counts(7, 2, 1), 3),
            share(counts(0, 5, 0), 0),
            share(counts(9, 0, 1), 0),
        ],
        [Some(70), Some(70), Some(0), None]
    );
}

/// N3R-F17 (the reviewer's probe): two runs of the F10d trace in the 00:00 block, one hour apart, and an episode and a
/// session of version 4 that start in the gap between them. The runs of relabelled seconds end at the gap, so
/// relabelling the block keeps the rows of the gap.
#[test]
fn a_run_of_relabelled_seconds_ends_at_a_gap_between_ticks() {
    let first = f10d(600);
    let n = first.len() as i64;
    let gap = (600 + n, 600 + n + 3600);
    let mut inputs = first;
    inputs.extend(f10d(gap.1));
    let h = live("relabel-gap-live", &inputs, false);
    let dir = TestDir::new("relabel-gap");
    let db = copy(&h.dir.join("perfy.db"), &dir);
    age(&db);
    let in_gap = |db: &Path| {
        let (e, s) = rows(db);
        let n = |starts: Vec<Timestamp>| {
            starts
                .iter()
                .filter(|t| **t >= at(gap.0) && **t < at(gap.1))
                .count()
        };
        (
            n(e.iter().map(|e| e.start).collect()),
            n(s.iter().map(|s| s.start).collect()),
        )
    };
    {
        let mut w = writer(&db);
        let start = at(gap.0 + 1800);
        let end = at(gap.0 + 2400);
        assert!(w.record_episode(EpisodeRow {
            resource: ResourceKind::Cpu1T as u8,
            entity: "cpu/pkg0".to_owned(),
            start,
            end,
            sustained: true,
            tags: 0,
            confidence: 0.8,
            workload: Some(2),
            version: OLD,
            top: Vec::new(),
        }));
        assert!(w.record_session(SessionRow {
            workload: 2,
            start,
            end,
            seconds: 600,
            version: OLD,
            states: vec![(State::Limited.code(), 600)],
            limiters: Vec::new(),
            peaks: Vec::new(),
            means: Vec::new(),
            top: Vec::new(),
            fps_p50: None,
            fps_p1: None,
            game: None,
            fps_capped: None,
        }));
        w.stage().expect("stage");
    }
    let before = in_gap(&db);
    assert_eq!(before, (1, 1));
    assert_eq!(pending_starts(&db), [at(0)]);
    relabel_one(&db, at(0));
    assert_eq!(in_gap(&db), before, "the rows of the gap stay");
}

// LV-SR-04, LV-SR-10, LV-SR-01: the relabel of seconds that lose their label, and of an idle PC without busy time.

/// Ages every label block to version OLD; the ticks in `idle0` (stored without a label by this build) get the
/// label version OLD stored before LV-03: IDLE with confidence 0.
fn age_with_idle0(path: &Path, idle0: &[Timestamp]) {
    let mut w = writer(path);
    let view = sealed(path).expect("view");
    let labels = view.label_series().expect("labels").expect("some");
    let entries = view.series().expect("catalogue");
    let metric = |id: SeriesId| {
        entries
            .iter()
            .find(|e| e.id == id)
            .map(|e| e.metric.clone())
            .unwrap_or_default()
    };
    let starts: Vec<Timestamp> = view
        .pending_relabel(&labels, u32::MAX)
        .expect("blocks")
        .iter()
        .map(|b| b.start)
        .collect();
    drop(view);
    for start in starts {
        let view = sealed(path).expect("view");
        let block = view
            .label_block(&labels, start)
            .expect("read")
            .expect("block");
        let n = block.ticks.len();
        let decoded = |id: SeriesId| -> Vec<ChunkSample> {
            match view.label_chunk(id, start).expect("chunk") {
                Some(b) => perfy_store::chunk::decode_chunk(&b).expect("decode"),
                None => vec![UNSET; n],
            }
        };
        let mask: Vec<bool> = vec![true; n];
        let mut rewrite = Rewrite::new(labels.group, start, block.ticks_blob.clone(), u32::MAX);
        for (id, res) in &labels.series {
            let value = |v: f64| store::stored_sample(*res, Some(v));
            let m = metric(*id);
            let aged: Vec<ChunkSample> = decoded(*id)
                .into_iter()
                .enumerate()
                .map(|(i, s)| {
                    let stalled = idle0.contains(&block.ticks[i]);
                    match m.as_str() {
                        "label.version" if s.value.is_some() || stalled => value(f64::from(OLD)),
                        "label.state" if stalled => value(f64::from(State::Idle.code())),
                        "label.confidence" if stalled => value(0.0),
                        _ => s,
                    }
                })
                .collect();
            let old = view.label_chunk(*id, start).expect("chunk");
            if let Patch::Replace(chunk, span) =
                store::patch_chunk(*id, old.as_deref(), &mask, aged).expect("patch")
            {
                let span = span.map(|(a, b)| (block.ticks[a], block.ticks[b]));
                rewrite.chunks.push((*id, chunk, span));
            }
        }
        drop(view);
        rewrite.replace_rows_in = store::runs_of(&block.ticks, &mask, LABEL_GROUP.period_us);
        assert!(matches!(
            w.relabel_block(&rewrite).expect("age"),
            Applied::Done { .. }
        ));
    }
}

/// LV-SR-04, LV-SR-10: seconds stored as IDLE at confidence 0 by an older version become unlabelled at the relabel,
/// the block is done, the store equals the live one, and the plan counts them.
#[test]
fn older_idle0_seconds_become_unlabelled_and_the_block_is_done() {
    let inputs: Vec<SecondInput> = traces::build_with_stall()
        .into_iter()
        .map(|mut i| {
            i.t = at(1000 + i.t.micros() / SECOND_US);
            i
        })
        .collect();
    let stall: Vec<Timestamp> = (60..63).map(|s| at(1000 + s)).collect();
    let h = live("lv-stall-live", &inputs, false);
    let live_db = h.dir.join("perfy.db");
    let (from, to) = span(&inputs);
    let reference = labels(&live_db, from, to);
    let dir = TestDir::new("lv-stall-aged");
    let db = copy(&live_db, &dir);
    age_with_idle0(&db, &stall);
    let aged = labels(&db, from, to);
    for t in &stall {
        let l = aged.iter().find(|l| l.t == *t).expect("aged idle0 second");
        assert_eq!(l.state, Some(State::Idle));
        assert_eq!(l.version, Some(OLD));
    }
    let line = |db: &Path| inputs_line(&StoreView::open(db).expect("view"), at(0), at(DAY_S), 30);
    let pending = pending_starts(&db);
    assert!(!pending.is_empty());
    let stats = relabel_all(&db);
    assert_eq!(
        stats.unlabelled, 3,
        "the stalled seconds lose their label: {stats:?}"
    );
    assert!(stats.relabelled >= stats.unlabelled);
    let pending_after = pending_starts(&db);
    let after = labels(&db, from, to);
    for t in &stall {
        assert!(
            after.iter().all(|l| l.t != *t),
            "stall second {t:?} still labelled"
        );
    }
    assert_eq!(
        after, reference,
        "the relabelled store equals the live store"
    );
    assert!(
        pending_after.is_empty(),
        "no block pending after the relabel"
    );
    assert_eq!(line(&db), None, "no older second left");
    let again = relabel_all(&db);
    assert_eq!(again, PlanStats::default(), "a second pass finds nothing");
}

/// F1's idle desktop without CPU busy time, from 1000 s after T0 (LV-SR-01): the store keeps its IDLE seconds' process
/// rows on the 10 s grid only.
pub(crate) fn idle_without_busy_time() -> Vec<SecondInput> {
    traces::f1()
        .into_iter()
        .enumerate()
        .map(|(n, mut i)| {
            i.t = at(1000 + n as i64);
            i.cpu.busy = None;
            i.cpu.busy_core = None;
            i
        })
        .collect()
}

/// The live store of [`idle_without_busy_time`] ([`live`]), copied into `dir` from its template ([`live_template`],
/// group `live-idle`; item 528, BC-3333: four tests built it); returns its database path.
pub(crate) fn idle_live(dir: &TestDir) -> PathBuf {
    live_template(dir, "live-idle", "live-idle", || {
        live("live-idle", &idle_without_busy_time(), false)
    })
}

/// The live store of [`compile_with_dpc`] ([`live`]), copied into `dir` from its template ([`live_template`], group
/// `live-dpc`; item 528, BC-3333: three tests built it); returns its database path.
pub(crate) fn dpc_live(dir: &TestDir) -> PathBuf {
    live_template(dir, "live-dpc", "live-dpc", || {
        live("live-dpc", &compile_with_dpc(), false)
    })
}

/// LV-SR-01: an idle desktop without CPU busy time. Online every second has its process section; the store keeps the
/// IDLE seconds' process rows on the 10 s grid only, so the recompute and the relabel see 9 of 10 seconds without busy
/// time and without a process section. Every second keeps its IDLE label online, in the recompute and after a
/// relabel (before the fix: 30 of 300).
#[test]
fn an_idle_pc_without_busy_time_keeps_its_labels_online_and_after_a_relabel() {
    let inputs = idle_without_busy_time();
    let n = inputs.len();
    let live_dir = TestDir::new("lv-nobusy-live");
    let live_db = idle_live(&live_dir);
    let (from, to) = span(&inputs);
    let reference = labels(&live_db, from, to);
    assert_eq!(reference.len(), n, "every second labelled online");
    assert!(reference.iter().all(|l| l.state == Some(State::Idle)));
    let recomputed = {
        let view = StoreView::open(&live_db).expect("view");
        let data = crate::recompute::read(&view, from, to).expect("read");
        data.labels()
            .iter()
            .filter(|(l, _)| l.is_labelled())
            .count()
    };
    assert_eq!(
        recomputed, n,
        "the recompute of the stored data labels every second"
    );
    let dir = TestDir::new("lv-nobusy-aged");
    let db = copy(&live_db, &dir);
    age(&db);
    let stats = relabel_all(&db);
    assert_eq!(stats.unlabelled, 0, "{stats:?}");
    assert_eq!(labels(&db, from, to), reference);
}

/// Makes the stored process block of `group` that starts at `start` undecodable: its row's tick count disagrees with
/// its ticks (T4-F06), as in a damaged row.
pub(crate) fn corrupt_proc_block(db: &Path, group: GroupId, start: Timestamp) {
    let conn = open(db, Access::ReadWrite).expect("open");
    let changed = conn
        .execute(
            "UPDATE proc_block SET tick_count = tick_count + 1 WHERE sample_group = ?1 AND block_start = ?2",
            (i64::from(group.0), start.micros()),
        )
        .expect("corrupt");
    assert_eq!(changed, 1, "one process block of {group:?} at {start:?}");
}

/// Spoils every stored chunk of `metric` (of any series and group) in the block that starts at `start`: the last byte
/// of each, in its checksum, flipped, so that each always changes (BC-3303). Returns how many.
pub(crate) fn spoil_chunks(db: &Path, metric: &str, start: Timestamp) -> usize {
    let conn = open(db, Access::ReadWrite).expect("open");
    let rows: Vec<(i64, Vec<u8>)> = {
        let mut st = conn
            .prepare(
                "SELECT c.id, c.data FROM raw_chunk c JOIN series s ON s.id = c.series JOIN metric m ON m.id = \
                 s.metric WHERE m.name = ?1 AND c.block_start = ?2",
            )
            .expect("prepare");
        st.query_map((metric, start.micros()), |r| Ok((r.get(0)?, r.get(1)?)))
            .expect("chunks")
            .collect::<Result<_, _>>()
            .expect("chunk rows")
    };
    for (id, data) in &rows {
        let mut spoiled = data.clone();
        if let Some(last) = spoiled.last_mut() {
            *last ^= 0xFF;
        }
        conn.execute(
            "UPDATE raw_chunk SET data = ?1 WHERE id = ?2",
            (spoiled, id),
        )
        .expect("spoil");
    }
    rows.len()
}

/// Spoils the stored ticks row of `group`'s block that starts at `start`: the last byte, in its checksum, flipped
/// (BC-3303), so that no sample of the block can be placed.
pub(crate) fn spoil_ticks(db: &Path, group: GroupId, start: Timestamp) {
    let conn = open(db, Access::ReadWrite).expect("open");
    let (id, mut data): (i64, Vec<u8>) = conn
        .query_row(
            "SELECT id, data FROM raw_ticks WHERE sample_group = ?1 AND block_start = ?2",
            (i64::from(group.0), start.micros()),
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .expect("ticks row");
    if let Some(last) = data.last_mut() {
        *last ^= 0xFF;
    }
    conn.execute("UPDATE raw_ticks SET data = ?1 WHERE id = ?2", (data, id))
        .expect("spoil");
}

/// Moves to quarantine with `quarantine::move_row`, as the daily job moves the rows its steps report, every raw row of
/// the block that starts at `start` that a read of the day from `start` reports as not decoding (spoiled by
/// [`spoil_chunks`] or [`spoil_ticks`]), each with the reason the read gives (item 528). Returns how many.
pub(crate) fn move_spoiled(db: &Path, start: Timestamp) -> usize {
    use perfy_store::quarantine::{CorruptRow, move_row};
    let view = StoreView::open(db).expect("view");
    let end = Timestamp::from_micros(start.micros() + DAY_S * SECOND_US);
    let mut rows: Vec<CorruptRow> = Vec::new();
    for e in view.series().expect("catalogue") {
        for c in view.read_series(e.id, start, end).expect("read").corrupt {
            if c.ts == start && !rows.iter().any(|r| r.origin == c.origin && r.id == c.id) {
                rows.push(c);
            }
        }
    }
    drop(view);
    let conn = open(db, Access::ReadWrite).expect("open");
    rows.iter()
        .filter(|r| move_row(&conn, r).expect("move").is_some())
        .count()
}

/// Item 528 (BC-977): F10d across 04:00 in an aged copy, its 04:00 block's `frame.time.p50` chunk undecodable. The
/// first relabel keeps the block's 1397 s; the next daily job moves the chunk to quarantine (its steps read the
/// completed day) and compacts the label day, which is pending again. The second relabel reads the chunk moved to
/// quarantine as one that does not decode, over its 4 h block (the stored block end, BC-3490): the 1397 s keep their
/// labels of version 4 and nothing is relabelled. Before the fix the second relabel rewrote them from the other inputs.
#[test]
fn a_quarantined_sample_chunk_keeps_the_labels_of_its_block_after_the_daily_job() {
    let inputs = f10d(ACROSS_04);
    let dir = TestDir::new("relabel-quarantined-chunk");
    let db = f10d_live(&dir, false);
    age(&db);
    let block = at(4 * 3600);
    assert_eq!(spoil_chunks(&db, "frame.time.p50", block), 1);
    let (_, to) = span(&inputs);
    let aged = labels(&db, block, to);
    let first = relabel_all(&db);
    assert_eq!((first.relabelled, first.kept), (1500, 1397));
    let report = writer(&db)
        .run_daily(at(DAY_S + 3600), &perfy_store::jobs::JobPolicy::default())
        .expect("daily");
    // Two of its steps report the chunk; it moves once.
    let mut quarantined: Vec<(Timestamp, perfy_store::quarantine::Origin)> =
        report.corrupt.iter().map(|c| (c.ts, c.origin)).collect();
    quarantined.dedup();
    let pending = pending_starts(&db);
    let second = relabel_all(&db);
    assert_eq!(
        (
            quarantined,
            pending,
            second.relabelled,
            second.kept,
            labels(&db, block, to) == aged,
            pending_starts(&db),
        ),
        (
            vec![(block, perfy_store::quarantine::Origin::RawChunk)],
            vec![at(0)],
            0,
            1397,
            true,
            Vec::new()
        ),
        "the quarantined chunk's block keeps its labels; the compacted day block is recorded as kept"
    );
}

/// Item 528 (BC-977; the measurement of item 513's review): F10d across 04:00 in an aged copy, its stored
/// `frame.time.p50` chunk of the 04:00 block undecodable. The samples of a series the classifier reads are unknown over
/// the block, not absent: relabelled alone, the block keeps the labels of version 4 of its 1397 s and is recorded as
/// kept. Before the fix the seconds were relabelled from the other inputs (kept 0), and the state of all 1397 s
/// changed.
#[test]
fn an_undecodable_sample_chunk_keeps_the_labels_of_its_block() {
    let inputs = f10d(ACROSS_04);
    let dir = TestDir::new("relabel-undecodable-chunk");
    let db = f10d_live(&dir, false);
    age(&db);
    let block = at(4 * 3600);
    assert_eq!(spoil_chunks(&db, "frame.time.p50", block), 1);
    let (_, to) = span(&inputs);
    let aged = labels(&db, block, to);
    let stats = relabel_one(&db, block);
    assert_eq!(
        (
            stats.kept,
            stats.relabelled,
            labels(&db, block, to) == aged,
            pending_starts(&db)
        ),
        (1397, 0, true, vec![at(0)]),
        "the 04:00 block keeps its labels of version 4 and is no longer pending"
    );
}

/// Item 571 (BC-3454): Explain reads the seconds of a block with an undecodable sample chunk from the series that
/// decode, and the relabel keeps leaving them out. F10d across 04:00 after the next day's daily job (one 00:00 block of
/// each group for the day), in an aged copy, its day's `frame.time.p50` chunk undecodable: relabelled alone, the day
/// keeps the labels of version 4 of its 2897 s and is recorded as kept.
#[test]
fn an_undecodable_sample_chunk_of_a_compacted_day_keeps_the_labels_of_the_day() {
    let inputs = f10d(ACROSS_04);
    let dir = TestDir::new("relabel-undecodable-chunk-day");
    let db = f10d_live(&dir, true);
    age(&db);
    let day = at(0);
    assert_eq!(spoil_chunks(&db, "frame.time.p50", day), 1);
    let (from, to) = span(&inputs);
    let aged = labels(&db, from, to);
    let stats = relabel_one(&db, day);
    assert_eq!(
        (
            stats.kept,
            stats.relabelled,
            labels(&db, from, to) == aged,
            pending_starts(&db)
        ),
        (2897, 0, true, Vec::new()),
        "the day keeps its labels of version 4 and is no longer pending"
    );
}

/// 240 s of the timeline tests' scenario (idle, an all-core compile from 60 s, idle from 180 s) with `% DPC Time` at
/// 20 % and `% Interrupt Time` at 1 %, which only Explain's error lines read (`Layout::feeds_labels`).
pub(crate) fn compile_with_dpc() -> Vec<SecondInput> {
    (0..240)
        .map(|t| {
            let busy_from = if t < 180 { 60 } else { i64::MAX };
            let mut i = crate::analytics::tests::second(t, busy_from);
            i.cpu.dpc_time = Some(0.2);
            i.cpu.interrupt_time = Some(0.01);
            i
        })
        .collect()
}

/// The 10 s group of [`slow_live`] (group 3 of the group table), whose blocks are UTC days (above 1.4 s).
pub(crate) const SLOW_GROUP: GroupId = GroupId(3);

/// The live store of [`compile_with_dpc`] (240 s from T0) on the reference machine without the series of the sources
/// `without`, with a 10 s series of `metric` from `source` on `entity` beside it (`value` at each tick from the first
/// second to the last, in [`SLOW_GROUP`]), every block sealed; returns the harness. The online classifier had no value
/// of that series (it is written after the run), so a relabel that reads it as missing labels as online did.
pub(crate) fn slow_live(
    name: &str,
    without: &[&str],
    series: (&str, &str, EntityKey),
    value: f64,
) -> Harness {
    slow_live_of(name, without, series, value, &compile_with_dpc())
}

/// [`slow_live`] of `inputs` in place of [`compile_with_dpc`].
pub(crate) fn slow_live_of(
    name: &str,
    without: &[&str],
    (metric, source, entity): (&str, &str, EntityKey),
    value: f64,
    inputs: &[SecondInput],
) -> Harness {
    use perfy_model::frame::{GroupFrame, Sample, SampleFlags};
    let (first, last) = (inputs[0].t, inputs[inputs.len() - 1].t);
    sealed_live(Harness::without(name, without), inputs, false, |w, _| {
        w.register_group(SLOW_GROUP, "10s", 10 * SECOND_US)
            .expect("group");
        let desc = perfy_model::metrics::desc(metric, entity, source).expect("desc");
        let id = w.register_series(&desc, SLOW_GROUP, first).expect("series");
        let mut t = first;
        while t <= last {
            let frame = GroupFrame {
                group: SLOW_GROUP,
                tick: t,
                samples: vec![(
                    id,
                    Sample {
                        value: Some(value),
                        flags: SampleFlags::NONE,
                    },
                )],
            };
            assert!(w.accept(&frame).expect("frame"));
            t = Timestamp::from_micros(t.micros() + 10 * SECOND_US);
        }
    })
}

/// Item 571 (BC-3454, BC-977): the seconds that would use the samples of a slower group's block that does not decode,
/// of a series that can change the labels, keep their labels in the relabel, as those of an analysed-group block do. The
/// compile scenario with a 10 s `cpu.ppt.limit` series of the Ryzen Master SDK (its 1 s series left out), in an aged
/// copy, the day block of that
/// series undecodable: its samples (every 10 s from the first second) are used from 10 s after the first; the 230 s
/// from there keep their labels of version 4, the first 10 s are relabelled. Before the fix the series read as missing
/// and all 240 s were relabelled.
#[test]
fn the_seconds_that_use_an_undecodable_slow_block_keep_their_labels() {
    let inputs = compile_with_dpc();
    let h = slow_live(
        "relabel-slow-unread",
        &["rmsdk"],
        ("cpu.ppt.limit", "rmsdk", EntityKey::cpu_package(0)),
        142.0,
    );
    let dir = TestDir::new("relabel-slow-unread-copy");
    let db = copy(&h.dir.join("perfy.db"), &dir);
    age(&db);
    assert_eq!(spoil_chunks(&db, "cpu.ppt.limit", at(0)), 1);
    let (from, to) = span(&inputs);
    let aged = labels(&db, from, to);
    let stats = relabel_one(&db, at(0));
    let after = labels(&db, from, to);
    let kept_equal = aged
        .iter()
        .zip(&after)
        .skip(10)
        .filter(|(a, b)| a == b)
        .count();
    assert_eq!(
        (stats.relabelled, stats.kept, kept_equal),
        (10, 230, 230),
        "the seconds from T0 + 10 s keep their labels of version 4"
    );
}

/// Item 571 (571-tests-1, BC-3454, BC-977): the case of
/// [`the_seconds_that_use_an_undecodable_slow_block_keep_their_labels`] with the `cpu.ppt.limit` chunk moved to
/// quarantine, with the slower group's ticks row of the day spoiled in its place, and with that ticks row moved: each
/// keeps the labels of the same 230 s and relabels the first 10. A ticks row that does not decode or was moved leaves
/// the block's ticks unknown, so every time of the group's 10 s grid in the block counts as an unread sample
/// (`recompute::grid_ticks`); the series' samples lie on that grid. Without the slower groups' quarantine read the moved
/// rows read as the series missing (240 s relabelled), and a grid one second off the samples' ticks gives other counts.
#[test]
fn the_seconds_that_use_a_moved_or_unplaced_slow_block_keep_their_labels() {
    let inputs = compile_with_dpc();
    let h = slow_live(
        "relabel-slow-moved",
        &["rmsdk"],
        ("cpu.ppt.limit", "rmsdk", EntityKey::cpu_package(0)),
        142.0,
    );
    let (from, to) = span(&inputs);
    let relabel = |name: &str, ticks: bool, moved: bool| {
        let dir = TestDir::new(name);
        let db = copy(&h.dir.join("perfy.db"), &dir);
        age(&db);
        if ticks {
            spoil_ticks(&db, SLOW_GROUP, at(0));
        } else {
            assert_eq!(spoil_chunks(&db, "cpu.ppt.limit", at(0)), 1);
        }
        if moved {
            assert!(move_spoiled(&db, at(0)) > 0, "rows moved");
        }
        let aged = labels(&db, from, to);
        let stats = relabel_one(&db, at(0));
        let after = labels(&db, from, to);
        let kept_equal = aged
            .iter()
            .zip(&after)
            .skip(10)
            .filter(|(a, b)| a == b)
            .count();
        (stats.relabelled, stats.kept, kept_equal)
    };
    assert_eq!(
        (
            relabel("relabel-slow-chunk-moved", false, true),
            relabel("relabel-slow-ticks-unread", true, false),
            relabel("relabel-slow-ticks-moved", true, true),
        ),
        ((10, 230, 230), (10, 230, 230), (10, 230, 230))
    );
}

/// Item 571 (BC-3404): a slower group's block that does not decode, of a series no label depends on
/// (`session.interactive`), is read without it and relabelled, as before: every second gets the label the online
/// classifier gave, which did not have the series either.
#[test]
fn an_undecodable_slow_block_of_a_series_no_label_depends_on_is_relabelled() {
    let inputs = compile_with_dpc();
    let h = slow_live(
        "relabel-slow-unread-interactive",
        &["agent"],
        ("session.interactive", "agent", EntityKey::system()),
        1.0,
    );
    let live_db = h.dir.join("perfy.db");
    let (from, to) = span(&inputs);
    let reference = labels(&live_db, from, to);
    let dir = TestDir::new("relabel-slow-unread-interactive-copy");
    let db = copy(&live_db, &dir);
    age(&db);
    assert_eq!(spoil_chunks(&db, "session.interactive", at(0)), 1);
    let stats = relabel_one(&db, at(0));
    assert_eq!(
        (
            stats.relabelled,
            stats.kept,
            labels(&db, from, to) == reference
        ),
        (240, 0, true)
    );
}

/// Item 528 (528-correctness-1, BC-3404): a stored block of the analysed group whose `cpu.dpc` chunk does not decode is
/// relabelled from the other series, as no label depends on that series; only a series that can change the labels
/// leaves the block's seconds out. With every analysed series taken, the block kept its 240 labels of version 4 for
/// the version (relabelled 0, kept 240).
#[test]
fn an_undecodable_chunk_of_a_series_no_label_depends_on_leaves_its_block_relabelled() {
    let inputs = compile_with_dpc();
    let live_dir = TestDir::new("relabel-dpc-unread-live");
    let live_db = dpc_live(&live_dir);
    let (from, to) = span(&inputs);
    let reference = labels(&live_db, from, to);
    let dir = TestDir::new("relabel-dpc-unread");
    let db = copy(&live_db, &dir);
    age(&db);
    assert_eq!(spoil_chunks(&db, "cpu.dpc", at(0)), 1);
    let stats = relabel_one(&db, at(0));
    assert_eq!(
        (
            stats.relabelled,
            stats.kept,
            reference.len(),
            labels(&db, from, to) == reference
        ),
        (240, 0, 240, true),
        "every second relabelled as the live classifier labelled it"
    );
}

/// Item 528 (BC-977): the relabel's read of the stored versions takes a `label.version` block that does not decode as
/// labels it could not read, never as seconds without a label. F10d across 04:00 in an aged copy, the 00:00 block's
/// `label.version` chunk undecodable: relabelled alone, the 04:00 block gets the live labels, its warm-up (03:00 to
/// 04:00, in the 00:00 block) stepped as the online classifier stepped it. Before the fix the warm-up's seconds read as
/// seconds the online queue dropped, a gap, and the block's first seconds were labelled without F10d's history.
#[test]
fn an_undecodable_version_chunk_in_the_warm_up_is_stepped_as_labelled() {
    let inputs = f10d(ACROSS_04);
    let live_dir = TestDir::new("relabel-version-unread-live");
    let live_db = f10d_live(&live_dir, false);
    let dir = TestDir::new("relabel-version-unread");
    let db = copy(&live_db, &dir);
    age(&db);
    assert_eq!(spoil_chunks(&db, "label.version", at(0)), 1);
    let block = at(4 * 3600);
    let (_, to) = span(&inputs);
    let stats = relabel_one(&db, block);
    let live = labels(&live_db, block, to);
    let relabelled = labels(&db, block, to);
    let differ = live.iter().zip(&relabelled).filter(|(a, b)| a != b).count();
    assert_eq!(
        (stats.relabelled, differ, relabelled.len()),
        (1397, 0, 1397),
        "the 04:00 block as the live classifier labelled it"
    );
}

/// Item 528 (528-tests-1, BC-977): the relabel's read of the stored versions takes a label row moved to quarantine as
/// the same row that does not decode in place. F10d across 04:00 in an aged copy, the 04:00 block relabelled alone with
/// its warm-up in the 00:00 block, of which the `label.version` chunk, or the label group's ticks row, does not decode
/// in place or was moved: each moved row gives the relabel of its row in place (the counts and the labels). A moved
/// chunk reads as versions without a value, which the replay steps as labelled seconds; a moved ticks row leaves the
/// block without ticks, so the warm-up's seconds are stepped only through the read of the quarantine: without it they
/// read as seconds the online queue dropped (a gap), and the block's first seconds were labelled without F10d's
/// history.
#[test]
fn a_quarantined_label_row_in_the_warm_up_is_stepped_as_one_that_does_not_decode() {
    let inputs = f10d(ACROSS_04);
    let live_dir = TestDir::new("relabel-label-row-moved-live");
    let live_db = f10d_live(&live_dir, false);
    let block = at(4 * 3600);
    let (_, to) = span(&inputs);
    let relabelled = |name: &str, ticks: bool, moved: bool| {
        let dir = TestDir::new(name);
        let db = copy(&live_db, &dir);
        age(&db);
        if ticks {
            spoil_ticks(&db, LABEL_GROUP.id, at(0));
        } else {
            assert_eq!(spoil_chunks(&db, "label.version", at(0)), 1);
        }
        if moved {
            assert_eq!(move_spoiled(&db, at(0)), 1);
        }
        let stats = relabel_one(&db, block);
        (stats.relabelled, stats.kept, labels(&db, block, to))
    };
    let chunk = (
        relabelled("relabel-version-in-place", false, false),
        relabelled("relabel-version-moved", false, true),
    );
    let ticks = (
        relabelled("relabel-label-ticks-in-place", true, false),
        relabelled("relabel-label-ticks-moved", true, true),
    );
    assert_eq!(
        (&chunk.1, &ticks.1, chunk.0.0),
        (&chunk.0, &ticks.0, 1397),
        "each moved row relabels as the row in place"
    );
}

/// Item 528 (528-correctness-1, BC-977): a label chunk moved to quarantine is unread only while the store holds no
/// sample in its place. F10d across 04:00 with the 00:00 block's `label.version` chunk spoiled and moved: the block is
/// pending (its versions are missing), and the relabel writes a new `label.version` chunk for it. Explain of 04:00:10,
/// whose warm-up lies in that block, then names no block whose labels it could not read. Before the fix the moved row
/// stayed unread until retention deleted it: Explain said "labels not read: label.version: the block of
/// 2026-10-04T00:00:00Z does not decode" over the rewritten block.
#[test]
fn a_quarantined_label_chunk_that_the_relabel_wrote_again_is_read() {
    let dir = TestDir::new("relabel-version-moved-rewritten");
    let db = f10d_live(&dir, false);
    assert_eq!(spoil_chunks(&db, "label.version", at(0)), 1);
    assert_eq!(move_spoiled(&db, at(0)), 1);
    let pending = pending_starts(&db);
    relabel_all(&db);
    let view = StoreView::open(&db).expect("view");
    let text =
        crate::timeline::render_explain(&view, at(4 * 3600 + 10), &ClassifierConfig::default());
    let unread = text.as_ref().map(|t| {
        t.lines()
            .filter(|l| l.starts_with("labels not read: "))
            .count()
    });
    assert_eq!(
        (pending.contains(&at(0)), unread),
        (true, Ok(0)),
        "{text:?}"
    );
}

/// Whether each reader of stored labels over 03:00-04:00 of F10d's store (inside its 00:00 label block) names labels
/// as not read: `query timeline` per second (its note), the pipe's per-second `TimelineNotRead` (its spans), the
/// stored record line of Explain of 03:50, and the block of `label.tags` at 03:50 for a reader of the newest sample
/// (`advice_reads::quarantined_at`); with the texts, for the failure message.
fn names_labels_not_read(db: &Path) -> ((bool, bool, bool, bool), String) {
    use perfy_wire::timeline::{TimelinePer, TimelineRequest};
    let view = StoreView::open(db).expect("view");
    let timeline = crate::timeline::render_timeline(
        &view,
        60,
        at(4 * 3600),
        Some(crate::timeline::Per::Second),
    )
    .unwrap_or_else(|e| e);
    let pipe = crate::ipc::timeline_wire::timeline_not_read(
        db,
        &std::sync::Arc::new(perfy_store::shared_open::SharedOpenBlock::new()),
        &TimelineRequest {
            from: at(3 * 3600),
            to: at(4 * 3600),
            per: TimelinePer::Second,
            workload: None,
        },
    )
    .expect("timeline");
    let explain =
        crate::timeline::render_explain(&view, at(4 * 3600 - 600), &ClassifierConfig::default())
            .unwrap_or_else(|e| e);
    let record = explain
        .lines()
        .find(|l| l.starts_with("stored record: "))
        .unwrap_or_default()
        .to_owned();
    let entries = view.series().expect("catalogue");
    let tags = entries
        .iter()
        .find(|e| e.metric == "label.tags")
        .expect("label.tags");
    let newest = crate::advice_reads::quarantined_at(&view, tags, at(4 * 3600 - 600))
        .expect("quarantined block");
    (
        (
            timeline.lines().any(|l| l.contains("not read")),
            !pipe.not_read.is_empty(),
            record.starts_with("stored record: not read"),
            newest.is_some(),
        ),
        format!("{record}\n{:?}\n{timeline}", pipe.not_read),
    )
}

/// Item 581 (BC-3571, BC-977): F10d's 00:00 `label.version` and `label.tags` chunks moved to quarantine (the pipe
/// reads the runs' fields, tags among them, and not the version). Before the relabel, `query timeline` per second,
/// the pipe's `TimelineNotRead`, Explain's stored record and `quarantined_at` name the block's labels as not read; the
/// moved version makes the block pending, and once the relabel wrote its label series again, none of them does,
/// although the quarantine rows stay, and the store holds the episodes and sessions it held before (item 607). Before
/// the fix they kept naming the rewritten seconds as not read until retention deleted the quarantine rows. A moved
/// `label.state` chunk is not written again: the relabel keeps the
/// seconds whose stored state it cannot read, which hold no sample and stay not read.
#[test]
fn a_moved_label_block_that_the_relabel_wrote_again_is_read_by_the_timeline_and_explain() {
    let dir = TestDir::new("relabel-tags-moved-rewritten");
    let db = f10d_live(&dir, false);
    for metric in ["label.version", "label.tags"] {
        assert_eq!(spoil_chunks(&db, metric, at(0)), 1, "{metric}");
    }
    assert_eq!(move_spoiled(&db, at(0)), 2);
    let (before, before_text) = names_labels_not_read(&db);
    let rows_before = row_spans(&db);
    relabel_all(&db);
    let (after, after_text) = names_labels_not_read(&db);
    // Item 607 (BC-3700): the rewrite's episodes and sessions replace the live ones; they were stored twice.
    let rows_after = row_spans(&db);
    let (episodes, sessions) = rows_starting_at_0(&rows_before);
    assert_eq!(
        (
            before,
            after,
            episodes > 0 && sessions > 0,
            rows_after == rows_before
        ),
        (
            (true, true, true, true),
            (false, false, false, false),
            true,
            true
        ),
        "before:\n{before_text}\nafter:\n{after_text}\nrows before: {rows_before:?}\nrows after: {rows_after:?}"
    );
}

/// Item 607 (BC-3700): the relabel of F10d's 00:00 block with no label chunk moved (the block is not pending), with its
/// `label.version` chunk moved to quarantine, and with its `label.version` and `label.tags` chunks moved. The live
/// classifier wrote the block's episodes and sessions at this build's version; a moved version chunk makes every
/// second of the block one of an unknown version, so the relabel writes the block's labels again with its own rows.
/// Those replace the stored ones: the store holds the same episodes and sessions (start, end, version) after the
/// relabel as before it. Before the fix the rewrite deleted only the rows of a version below this build's, so the
/// episode and the session that run from the block into the 04:00 block were stored twice.
#[test]
fn a_relabel_of_a_block_with_its_version_chunk_moved_replaces_its_episodes_and_sessions() {
    let mut found = Vec::new();
    let cases: [&[&str]; 3] = [&[], &["label.version"], &["label.version", "label.tags"]];
    for moved in cases {
        let dir = TestDir::new(&format!("relabel-double-{}", moved.len()));
        let db = f10d_live(&dir, false);
        for metric in moved {
            assert_eq!(spoil_chunks(&db, metric, at(0)), 1, "{metric}");
        }
        assert_eq!(move_spoiled(&db, at(0)), moved.len());
        let pending = pending_starts(&db).contains(&at(0));
        let before = row_spans(&db);
        relabel_all(&db);
        let after = row_spans(&db);
        let (episodes, sessions) = rows_starting_at_0(&before);
        found.push((
            moved.len(),
            pending,
            episodes > 0 && sessions > 0,
            (before.0.len(), before.1.len()),
            (after.0.len(), after.1.len()),
            before == after,
        ));
    }
    // A row of each kind starts in the block, so the rewrite has rows to delete and write again (607-tests-3).
    assert_eq!(
        found
            .iter()
            .map(|(n, pending, in_block, _, _, same)| (*n, *pending, *in_block, *same))
            .collect::<Vec<_>>(),
        [
            (0, false, true, true),
            (1, true, true, true),
            (2, true, true, true)
        ],
        "(chunks moved, pending, rows starting in the block, (episodes, sessions) before, after, same rows): {found:?}"
    );
}

/// Review 581-correctness-2 (BC-3571, BC-977): F10d's 00:00 `label.version` and `label.workload` chunks moved to
/// quarantine, then the relabel. The relabel writes no workload at a second whose label has none (IDLE, and every label
/// series of an unlabelled second), and the store keeps no record that tells such a tick from one of a chunk no longer
/// stored, so the moved chunk's unknown ticks after the relabel are exactly those without a value: the seconds it wrote
/// with a workload are read, the others stay not read (the side of BC-977: an unknown second is never read as one
/// without the series). Before the relabel every tick of the block is unknown.
#[test]
fn a_moved_label_chunk_keeps_the_ticks_the_relabel_wrote_without_a_value_as_not_read() {
    let dir = TestDir::new("relabel-workload-moved-rewritten");
    let db = f10d_live(&dir, false);
    for metric in ["label.version", "label.workload"] {
        assert_eq!(spoil_chunks(&db, metric, at(0)), 1, "{metric}");
    }
    assert_eq!(move_spoiled(&db, at(0)), 2);
    // The ticks of `label.workload` in the 00:00 block: all of them, those inside an unknown span, and those without a
    // value.
    let ticks = |db: &Path| {
        let view = StoreView::open(db).expect("view");
        let entries = view.series().expect("catalogue");
        let e = entries
            .iter()
            .find(|e| e.metric == "label.workload")
            .expect("label.workload");
        let read =
            crate::advice_reads::read_known(&view, e, at(0), at(4 * 3600)).expect("label.workload");
        let all: Vec<i64> = read.points.iter().map(|p| p.ts.micros()).collect();
        let unread: Vec<i64> = all
            .iter()
            .copied()
            .filter(|t| read.unread.iter().any(|u| u.holds(*t)))
            .collect();
        let empty: Vec<i64> = read
            .points
            .iter()
            .filter(|p| p.value.is_none() && p.flags.is_empty())
            .map(|p| p.ts.micros())
            .collect();
        (all, unread, empty)
    };
    let (all, before, _) = ticks(&db);
    relabel_all(&db);
    let (rewritten, after, empty) = ticks(&db);
    assert_eq!(
        (
            before == all && !all.is_empty(),
            rewritten == all,
            !empty.is_empty() && empty.len() < all.len(),
            after == empty,
        ),
        (true, true, true, true),
        "{} ticks, {} without a value after the relabel, {} unknown",
        all.len(),
        empty.len(),
        after.len()
    );
}

/// The start, end and version of each stored episode and session.
type RowSpans = (
    Vec<(Timestamp, Timestamp, u32)>,
    Vec<(Timestamp, Timestamp, u32)>,
);

fn row_spans(path: &Path) -> RowSpans {
    let (e, s) = rows(path);
    (
        e.iter().map(|e| (e.start, e.end, e.version)).collect(),
        s.iter().map(|s| (s.start, s.end, s.version)).collect(),
    )
}

/// The number of episodes and of sessions that start in F10d's 00:00 block: the rows a relabel of that block deletes
/// and writes again (607-tests-3: with none, a comparison of the rows before and after it tests no delete).
fn rows_starting_at_0(rows: &RowSpans) -> (usize, usize) {
    let in_block = |spans: &[(Timestamp, Timestamp, u32)]| {
        spans
            .iter()
            .filter(|(start, _, _)| *start >= at(0) && *start < at(4 * 3600))
            .count()
    };
    (in_block(&rows.0), in_block(&rows.1))
}

/// The live store of `inputs` with the collector stopped after the second `stop` (seconds after T0) and started again
/// at the next input: the stop ends the open episodes and the open session (`Online::end_input`, as the console host's
/// stop does), and the classifier begins new ones after the restart. The seconds of `dropped` (seconds after T0, a
/// range after the restart) are stored without a label: the online queue dropped them. Every block sealed.
fn restarted_live(
    name: &str,
    inputs: &[SecondInput],
    stop: i64,
    dropped: std::ops::Range<i64>,
) -> Harness {
    let mut h = Harness::new(name, true);
    let (before, after): (Vec<SecondInput>, Vec<SecondInput>) =
        inputs.iter().cloned().partition(|i| i.t <= at(stop));
    for i in &before {
        h.feed(i);
    }
    crate::analytics::tests::end_input_after(&mut h, stop);
    let (gap, after): (Vec<SecondInput>, Vec<SecondInput>) = after
        .into_iter()
        .partition(|i| i.t >= at(dropped.start) && i.t < at(dropped.end));
    let resumed = after.partition_point(|i| i.t < at(dropped.end));
    let (first, rest) = after.split_at(resumed);
    for i in first {
        h.feed(i);
    }
    for i in &gap {
        h.feed_unclassified(i);
    }
    sealed_live(h, rest, false, |_, _| {})
}

/// The live store of `inputs` with the analytics engine restarted after the second `last` (seconds after T0) and,
/// with `dropped`, the seconds before `resumed` stored without a label (the online queue dropped them; without,
/// the classifier takes them): the restart after a caught panic (`Worker::restart`, as an inventory snapshot that
/// changes the facts, the LE-02 rebind and a configuration reload do) ends the open episodes and keeps the open
/// session. Every block sealed.
fn engine_restarted_live(
    name: &str,
    inputs: &[SecondInput],
    last: i64,
    resumed: i64,
    dropped: bool,
) -> Harness {
    let mut h = Harness::new(name, true);
    let (before, after): (Vec<SecondInput>, Vec<SecondInput>) =
        inputs.iter().cloned().partition(|i| i.t <= at(last));
    for i in &before {
        h.feed(i);
    }
    h.inject_panic();
    let (gap, after): (Vec<SecondInput>, Vec<SecondInput>) = after
        .into_iter()
        .partition(|i| dropped && i.t < at(resumed));
    for i in &gap {
        h.feed_unclassified(i);
    }
    sealed_live(h, &after, false, |_, _| {})
}

/// Item 627 (BC-3721, BC-3730): F10d across the 04:00 block boundary, the analytics engine restarted after 03:59:55
/// (a caught panic; an inventory snapshot that changes the facts, the LE-02 rebind and a configuration reload restart
/// it the same way) and the seconds up to 04:00:04 dropped by the online queue, so the stepped seconds have a gap
/// there. The live engine ended its GAME episodes at the restart and began new ones at 04:00:05; the live session
/// went on across the gap. The 00:00 block's `label.version` chunk moved to quarantine (every second of it relabelled)
/// while the 04:00 block is current. Before the fix the episodes split within their merge gap read as a stop of the
/// collector: the replay ended its session at the gap, and the rewrite deleted the live session (its key overlaps)
/// and inserted it cut at 03:59:56, so its 23 minutes after the gap were lost. After the relabel the store holds the
/// live rows, each once. Without dropped seconds the replay continues the episodes the live engine ended (it does not
/// see the restart): the rewrite stores one episode of each key where the live store has two, over the same seconds,
/// and the session as it was.
#[test]
fn an_engine_restart_at_a_gap_of_dropped_seconds_keeps_the_live_session() {
    let (last, resumed) = (4 * 3600 - 5, 4 * 3600 + 5);
    let inputs = f10d(ACROSS_04);
    let mut found = Vec::new();
    for dropped in [true, false] {
        let live = engine_restarted_live(
            &format!("relabel-engine-restart-live-{dropped}"),
            &inputs,
            last,
            resumed,
            dropped,
        );
        let live_db = live.dir.join("perfy.db");
        let live_rows = row_spans(&live_db);
        let dir = TestDir::new(&format!("relabel-engine-restart-{dropped}"));
        let db = copy(&live_db, &dir);
        assert_eq!(spoil_chunks(&db, "label.version", at(0)), 1);
        assert_eq!(move_spoiled(&db, at(0)), 1);
        let pending = pending_starts(&db);
        relabel_all(&db);
        let after = row_spans(&db);
        if after != live_rows {
            eprintln!("dropped {dropped}: live {live_rows:?}\nafter {after:?}");
        }
        // The episodes split at the restart (two rows of one key, the second starting at most 15 s after the first
        // ends), the sessions after the relabel, and the seconds the episodes cover.
        let split = |rows: &[(Timestamp, Timestamp, u32)]| {
            rows.iter().any(|(_, end, _)| {
                *end <= at(last + 1)
                    && rows.iter().any(|(s, _, _)| {
                        *s >= at(last + 1) && s.micros_since(*end) <= 15 * SECOND_US
                    })
            })
        };
        // Without dropped seconds: the two live episodes of the GAME key as one, from the first's start to the
        // second's end.
        let merged = match live_rows.0.as_slice() {
            [(start, _, version), (_, end, _)] => vec![(*start, *end, *version)],
            other => other.to_vec(),
        };
        found.push((
            dropped,
            pending == [at(0)],
            split(&live_rows.0),
            after.1 == live_rows.1,
            if dropped {
                after.0 == live_rows.0
            } else {
                live_rows.0.len() == 2 && after.0 == merged
            },
        ));
    }
    assert_eq!(
        found,
        [
            (true, true, true, true, true),
            (false, true, true, true, true)
        ],
        "(dropped seconds, the 00:00 block pending, the live episodes split at the restart, the sessions kept, the \
         episodes)"
    );
}

/// Item 607's review (findings relabel607-1, 607-correctness-1, 607-robustness-1 and 607-tests-1; BC-3720,
/// BC-3721): F10d across the 04:00 block boundary, the collector stopped at 03:59:55 and started again at 04:00:05
/// (an upgrade that keeps the classifier version, a restart of the service), so the live store holds the GAME episode
/// and session of 00:00 ended at the stop and those the restarted classifier began at 04:00:05, all of the current
/// version. The gap is below both merge gaps, so without a rule for it the replay continues the 00:00 block's episode
/// and session across it, as it does across a gap of the inputs that the live classifier continued too. The cases:
/// the 04:00 block's `label.version` chunk moved to quarantine (its seconds' versions unknown), with the same version
/// and with an upgrade at the restart; every block and row aged to version 4 (a later upgrade), nothing moved; the
/// 00:00 block's chunk moved only; both chunks moved, with the same version and with an upgrade. Before the fix of the
/// key-and-overlap delete the first two lost the restart's rows; before the restart rule of `Replay::step` the aged
/// store lost them too (the 04:00 rewrite owns no row of the continued episode and session and deletes the older live
/// ones), and the last three stored the restart's 23 minutes twice (the 00:00 rewrite carries its rows to 04:23:26
/// beside the live rows of 04:00). After the relabel the store holds the live rows, each once.
#[test]
fn a_relabel_after_a_restart_at_the_block_boundary_keeps_the_live_rows() {
    assert_eq!(
        restart_cases("relabel-restart-boundary", 0..0),
        RESTART_CASES
    );
}

/// Item 627 (BC-3730): the store of [`a_relabel_after_a_restart_at_the_block_boundary_keeps_the_live_rows`] with the
/// seconds 04:00:06 to 04:00:08 dropped by the online queue after the restart (the load of a start), a second gap of
/// the stepped seconds within both merge gaps of the stop. The rows the restarted classifier began after that gap are
/// split within their merge gap from the rows the stop ended, so before the fix both gaps read as stops: the replay
/// ended its rows again at the second one. After the relabel the store holds the live rows, each once, in the six
/// cases.
#[test]
fn a_relabel_after_a_restart_and_a_drop_within_the_merge_gap_keeps_the_live_rows() {
    let resumed = 4 * 3600 + 5;
    assert_eq!(
        restart_cases("relabel-restart-drop", resumed + 1..resumed + 4),
        RESTART_CASES
    );
}

/// What [`restart_cases`] finds when every case keeps the live rows.
const RESTART_CASES: [(&str, bool); 7] = [
    ("live rows starting at 00:00 and 04:00", true),
    ("04:00 moved, same version", true),
    ("04:00 moved, upgrade at the restart", true),
    ("aged, nothing moved", true),
    ("00:00 moved, same version", true),
    ("both moved, same version", true),
    ("both moved, upgrade at the restart", true),
];

/// The six cases of [`a_relabel_after_a_restart_at_the_block_boundary_keeps_the_live_rows`] over the live store of F10d
/// stopped at 03:59:55 and started again at 04:00:05, with the seconds of `dropped` stored without a label: whether
/// the live store has rows starting in both blocks, then for each case whether the relabel rewrote a block and left
/// the live rows.
fn restart_cases(name: &str, dropped: std::ops::Range<i64>) -> Vec<(&'static str, bool)> {
    let (stop, resumed) = (4 * 3600 - 5, 4 * 3600 + 5);
    let inputs = f10d_resumed(stop, resumed);
    let live = restarted_live(&format!("{name}-live"), &inputs, stop, dropped);
    let live_db = live.dir.join("perfy.db");
    let live_rows = row_spans(&live_db);
    let starting = |spans: &[(Timestamp, Timestamp, u32)], from: i64| {
        spans
            .iter()
            .filter(|(start, _, _)| *start >= at(from) && *start < at(from + 4 * 3600))
            .count()
    };
    let mut found = vec![(
        "live rows starting at 00:00 and 04:00",
        starting(&live_rows.0, 0) > 0
            && starting(&live_rows.1, 0) > 0
            && starting(&live_rows.0, 4 * 3600) > 0
            && starting(&live_rows.1, 4 * 3600) > 0,
    )];
    // How the blocks were aged: not at all, before the restart (an upgrade at it), or all (a later upgrade).
    #[derive(Clone, Copy, Debug)]
    enum Aged {
        No,
        BeforeRestart,
        All,
    }
    let cases: [(&str, Aged, &[i64]); 6] = [
        ("04:00 moved, same version", Aged::No, &[4 * 3600]),
        (
            "04:00 moved, upgrade at the restart",
            Aged::BeforeRestart,
            &[4 * 3600],
        ),
        ("aged, nothing moved", Aged::All, &[]),
        ("00:00 moved, same version", Aged::No, &[0]),
        ("both moved, same version", Aged::No, &[0, 4 * 3600]),
        (
            "both moved, upgrade at the restart",
            Aged::BeforeRestart,
            &[0, 4 * 3600],
        ),
    ];
    for (i, (case, aged, moved)) in cases.into_iter().enumerate() {
        let dir = TestDir::new(&format!("{name}-{i}"));
        let db = copy(&live_db, &dir);
        match aged {
            Aged::No => {}
            Aged::BeforeRestart => age_until(&db, at(resumed)),
            Aged::All => age(&db),
        }
        for block in moved {
            assert_eq!(spoil_chunks(&db, "label.version", at(*block)), 1, "{case}");
            assert_eq!(move_spoiled(&db, at(*block)), 1, "{case}");
        }
        let pending = pending_starts(&db);
        relabel_all(&db);
        let after = row_spans(&db);
        found.push((case, !pending.is_empty() && after == live_rows));
        if after != live_rows {
            eprintln!("{name}, {case} ({aged:?}): live {live_rows:?}\nafter {after:?}");
        }
    }
    found
}

/// F10d across the 04:00 block boundary ([`f10d`] from [`ACROSS_04`]) without a second between `stop` and `resumed`
/// (seconds after T0): the inputs after `stop` come `resumed - stop - 1` s later, as after a restart of the collector.
fn f10d_resumed(stop: i64, resumed: i64) -> Vec<SecondInput> {
    f10d(ACROSS_04)
        .into_iter()
        .map(|mut i| {
            if i.t > at(stop) {
                i.t = Timestamp::from_micros(i.t.micros() + (resumed - stop - 1) * SECOND_US);
            }
            i
        })
        .collect()
}

/// A stored row: its table (`true`: a session), its key (sessions: the workload; episodes: the resource and the
/// entity), its start, end and version.
type KeyedRow = (bool, String, Timestamp, Timestamp, u32);

/// The stored episodes and sessions with their keys, sorted.
fn keyed_rows(path: &Path) -> Vec<KeyedRow> {
    keyed_rows_from(path, Timestamp::from_micros(0))
}

/// [`keyed_rows`] of the rows that end after `from`.
fn keyed_rows_from(path: &Path, from: Timestamp) -> Vec<KeyedRow> {
    let (e, s) = rows_from(path, from);
    let mut out: Vec<KeyedRow> = e
        .iter()
        .map(|e| {
            (
                false,
                format!("{}/{}", e.resource, e.entity),
                e.start,
                e.end,
                e.version,
            )
        })
        .chain(
            s.iter()
                .map(|s| (true, s.workload.to_string(), s.start, s.end, s.version)),
        )
        .collect();
    out.sort();
    out
}

/// The rows that overlap another row of their table and key in time: an episode or a session stored twice.
fn doubled(rows: &[KeyedRow]) -> Vec<KeyedRow> {
    rows.iter()
        .enumerate()
        .filter(|(i, a)| {
            rows.iter()
                .enumerate()
                .any(|(j, b)| *i != j && a.0 == b.0 && a.1 == b.1 && a.2 < b.3 && b.2 < a.3)
        })
        .map(|(_, r)| r.clone())
        .collect()
}

/// The seconds the rows of each table and key cover, as spans with those that touch or overlap joined.
fn covered(rows: &[KeyedRow]) -> BTreeMap<(bool, String), Vec<(Timestamp, Timestamp)>> {
    let mut out: BTreeMap<(bool, String), Vec<(Timestamp, Timestamp)>> = BTreeMap::new();
    for (session, key, start, end, _) in rows {
        out.entry((*session, key.clone()))
            .or_default()
            .push((*start, *end));
    }
    for spans in out.values_mut() {
        spans.sort();
        let mut joined: Vec<(Timestamp, Timestamp)> = Vec::new();
        for (s, e) in spans.drain(..) {
            match joined.last_mut() {
                Some(last) if s <= last.1 => last.1 = last.1.max(e),
                _ => joined.push((s, e)),
            }
        }
        *spans = joined;
    }
    out
}

/// Relabels a copy (in `name`'s folder) of the live store `live_db` with the 00:00 block's `label.version` chunk moved
/// to quarantine, while the 04:00 block stays current; returns whether only the 00:00 block was pending, and the rows
/// after the relabel.
fn relabel_with_00_moved(live_db: &Path, name: &str) -> (bool, Vec<KeyedRow>) {
    let dir = TestDir::new(name);
    let db = copy(live_db, &dir);
    assert_eq!(spoil_chunks(&db, "label.version", at(0)), 1);
    assert_eq!(move_spoiled(&db, at(0)), 1);
    let pending = pending_starts(&db) == [at(0)];
    relabel_all(&db);
    (pending, keyed_rows(&db))
}

/// The live store of `inputs` with the collector crashed after the second `stop` (seconds after T0) and started
/// again at the next input ([`Harness::crash`]): the two seconds waiting for their look-ahead have no label, and no
/// row of the episodes and the session open at the crash is stored. Every block sealed.
fn crashed_live(name: &str, inputs: &[SecondInput], stop: i64) -> Harness {
    let mut h = Harness::new(name, true);
    let (before, after): (Vec<SecondInput>, Vec<SecondInput>) =
        inputs.iter().cloned().partition(|i| i.t <= at(stop));
    for i in &before {
        h.feed(i);
    }
    h.crash();
    sealed_live(h, &after, false, |_, _| {})
}

/// Item 626 (BC-3721): F10d across the 04:00 block boundary, the collector crashed after 03:59:55 and started again
/// at 04:00:05. The crash wrote no row of the GAME episodes and session open at 03:59:55, and left the labels of its
/// last two seconds unwritten (a crash's tail, `label_feed`); the restarted classifier began new rows at 04:00:05.
/// The 00:00 block's `label.version` chunk moved to quarantine, the 04:00 block current. No row is split across the
/// gap, so before the fix the replay continued the 00:00 episodes and session across it to 04:23, and the rewrite
/// stored the restart's 23 minutes twice: in its rows and in the live rows of 04:00, which start past the block.
/// After the relabel every live row is kept, no row is stored twice, and the rows the relabel adds (those the crash
/// lost) end at the crash: the session at its last labelled second, 03:59:53 (end 03:59:54), the episodes at its last
/// stored second, 03:59:55 (end 03:59:56), as the replay's engine settles the tail's look-ahead seconds at the stop
/// (item 626's review, 626-correctness-2).
#[test]
fn a_relabel_after_a_crash_at_the_block_boundary_stores_no_row_twice() {
    let (stop, resumed) = (4 * 3600 - 5, 4 * 3600 + 5);
    let live = crashed_live("relabel-crash-live", &f10d_resumed(stop, resumed), stop);
    let live_rows = keyed_rows(&live.dir.join("perfy.db"));
    let (pending, after) = relabel_with_00_moved(&live.dir.join("perfy.db"), "relabel-crash");
    let restarted = |session: bool| {
        live_rows
            .iter()
            .any(|r| r.0 == session && r.2 >= at(resumed) && r.2 < at(resumed + 60))
    };
    let added: Vec<&KeyedRow> = after.iter().filter(|r| !live_rows.contains(r)).collect();
    let added_ends: std::collections::BTreeSet<(bool, Timestamp)> =
        added.iter().map(|r| (r.0, r.3)).collect();
    if !doubled(&after).is_empty() {
        eprintln!("live {live_rows:?}\nafter {after:?}");
    }
    assert_eq!(
        (
            pending,
            restarted(false) && restarted(true),
            doubled(&live_rows),
            doubled(&after),
            live_rows.iter().all(|r| after.contains(r)),
            added_ends,
        ),
        (
            true,
            true,
            vec![],
            vec![],
            true,
            [(false, at(stop + 1)), (true, at(stop - 1))].into(),
        ),
        "(the 00:00 block pending, live rows of both kinds begun at the restart, live rows stored twice, rows stored \
         twice after the relabel, every live row kept, the rows added end at the crash)"
    );
}

/// The live store of F10d across the 04:00 block boundary with the analytics engine rebound after the second `last`
/// (seconds after T0) by the LE-02 rebind (the ADL series registered late, `Worker::rebind`): it ends the open
/// episodes and keeps the session, without a gap. Every block sealed.
fn rebound_live(name: &str, inputs: &[SecondInput], last: i64) -> Harness {
    let mut h = Harness::late(name, &["adl"]);
    let (before, after): (Vec<SecondInput>, Vec<SecondInput>) =
        inputs.iter().cloned().partition(|i| i.t <= at(last));
    for i in &before {
        h.feed(i);
    }
    h.register_late(&["adl"]);
    sealed_live(h, &after, false, |_, _| {})
}

/// Item 626 (BC-3721): F10d across the 04:00 block boundary, the analytics engine restarted after 04:00:02 without a
/// gap: after a caught panic (`Worker::restart`) and by the LE-02 rebind (`Worker::rebind`). The live engine ended
/// its episodes at 04:00:03 and began new ones there, in the 04:00 block; the session went on. The stored rows show no
/// restart without a gap, so the replay of the 00:00 block (its `label.version` chunk moved to quarantine, the 04:00
/// block current) continues the episodes to their end. Before the fix the rewrite replaced only the live episodes
/// that start in the 00:00 block, so the live episodes of 04:00:03 were stored twice: in the replay's rows and in
/// their own. After the relabel no row is stored twice, the sessions are the live ones and the episodes cover the
/// seconds the live ones covered.
#[test]
fn a_relabel_after_an_engine_restart_without_a_gap_past_the_block_stores_no_row_twice() {
    let last = 4 * 3600 + 2;
    let inputs = f10d(ACROSS_04);
    let mut found = Vec::new();
    for how in ["panic", "rebind"] {
        let name = format!("relabel-engine-past-{how}");
        let live = if how == "panic" {
            engine_restarted_live(&format!("{name}-live"), &inputs, last, last + 1, false)
        } else {
            rebound_live(&format!("{name}-live"), &inputs, last)
        };
        let live_rows = keyed_rows(&live.dir.join("perfy.db"));
        let (pending, after) = relabel_with_00_moved(&live.dir.join("perfy.db"), &name);
        // The live episodes of one key split at the restart.
        let split = live_rows.iter().any(|a| {
            !a.0 && a.3 == at(last + 1)
                && live_rows
                    .iter()
                    .any(|b| !b.0 && b.1 == a.1 && b.2 == at(last + 1))
        });
        let sessions = |rows: &[KeyedRow]| rows.iter().filter(|r| r.0).cloned().collect::<Vec<_>>();
        if !doubled(&after).is_empty() || covered(&after) != covered(&live_rows) {
            eprintln!("{how}: live {live_rows:?}\nafter {after:?}");
        }
        found.push((
            how,
            pending,
            split,
            doubled(&after),
            sessions(&after) == sessions(&live_rows),
            covered(&after) == covered(&live_rows),
        ));
    }
    assert_eq!(
        found,
        [
            ("panic", true, true, vec![], true, true),
            ("rebind", true, true, vec![], true, true)
        ],
        "(restart, the 00:00 block pending, the live episodes split at the restart, rows stored twice after the \
         relabel, the sessions kept, the seconds each key covers kept)"
    );
}

/// Item 626 (BC-3721): the store of [`a_relabel_after_a_restart_at_the_block_boundary_keeps_the_live_rows`] (F10d
/// stopped at 03:59:55 and started again at 04:00:05, rows split at the stop) with 65,536 episodes and 65,536 sessions
/// of other keys stored in the hour before the 00:00 block, as a damaged or tampered store may hold: the restart rule
/// reads at most `ROW_SPANS_MAX` rows of each table, those that end first, so it does not see the split rows and the
/// replay of the 00:00 block (its `label.version` chunk moved to quarantine, the 04:00 block current) continues its
/// episodes and session across the stop. Before the fix the rewrite stored the restart's 23 minutes twice (the live
/// rows of 04:00 start past the block). After it no row is stored twice and every second of a live row is still in a
/// row of its key: the rows of the stop and of the restart are joined into the replay's.
#[test]
fn a_relabel_past_the_row_bound_stores_no_row_twice() {
    let (stop, resumed) = (4 * 3600 - 5, 4 * 3600 + 5);
    let live = restarted_live(
        "relabel-row-bound-live",
        &f10d_resumed(stop, resumed),
        stop,
        0..0,
    );
    let live_db = live.dir.join("perfy.db");
    let live_rows = keyed_rows(&live_db);
    let dir = TestDir::new("relabel-row-bound");
    let db = copy(&live_db, &dir);
    {
        let (episodes, sessions) = rows(&db);
        let (Some(e), Some(s)) = (episodes.first(), sessions.first()) else {
            panic!("live rows: {live_rows:?}");
        };
        let mut conn = open(&db, Access::ReadWrite).expect("open");
        let tx = conn.transaction().expect("tx");
        let n = i64::try_from(store::ROW_SPANS_MAX).expect("bound");
        for i in 0..n {
            let start = Timestamp::from_micros(at(-1800).micros() + i * 10);
            let end = Timestamp::from_micros(start.micros() + 5);
            let mut e = e.clone();
            (e.start, e.end, e.resource) = (start, end, e.resource.wrapping_add(1));
            perfy_store::labels::insert_episode(&tx, &e).expect("episode");
            let mut s = s.clone();
            (s.start, s.end, s.workload) = (start, end, s.workload.wrapping_add(1));
            perfy_store::labels::insert_session(&tx, &s).expect("session");
        }
        tx.commit().expect("commit");
    }
    assert_eq!(spoil_chunks(&db, "label.version", at(0)), 1);
    assert_eq!(move_spoiled(&db, at(0)), 1);
    let pending = pending_starts(&db) == [at(0)];
    relabel_all(&db);
    let after = keyed_rows_from(&db, at(0));
    // Every live row within a row of its key after the relabel.
    let kept = live_rows.iter().all(|l| {
        after
            .iter()
            .any(|a| a.0 == l.0 && a.1 == l.1 && a.2 <= l.2 && a.3 >= l.3)
    });
    if !doubled(&after).is_empty() || !kept {
        eprintln!("live {live_rows:?}\nafter {after:?}");
    }
    assert_eq!(
        (pending, doubled(&after), kept, after.len(), live_rows.len()),
        (true, vec![], true, 2, 4),
        "(the 00:00 block pending, rows stored twice after the relabel, every live second kept, rows after, live rows)"
    );
}

/// F10d across the 04:00 block boundary with the seconds of `switch` (seconds after T0) made a short compile: no
/// frames and no Game Mode, and 30 busy `cl.exe` processes beside the game, so that the workload of those seconds is
/// BUILD and not GAME.
fn f10d_switched(switch: std::ops::Range<i64>) -> Vec<SecondInput> {
    use perfy_analyze::signals::{ProcessKey, ProcessSample, ThreadSample};
    f10d(ACROSS_04)
        .into_iter()
        .map(|mut i| {
            if i.t >= at(switch.start) && i.t < at(switch.end) {
                i.frames = None;
                i.session.game_mode = None;
                let procs = i.processes.get_or_insert_with(Vec::new);
                procs.extend((0..30u32).map(|n| ProcessSample {
                    key: ProcessKey {
                        pid: 30_000 + n,
                        create_time: 133_000_000_000_000_000 + i64::from(n),
                    },
                    image: "cl.exe".into(),
                    cpu: 0.99,
                    private_bytes: 300 << 20,
                    top_thread: Some(ThreadSample { tid: 1, busy: 0.99 }),
                    saturated_threads: 1,
                    ..ProcessSample::default()
                }));
            }
            i
        })
        .collect()
}

/// The live store of `inputs` with the seconds of `dropped` (seconds after T0) stored without a label: the online
/// queue dropped them. Every block sealed.
fn dropped_live(name: &str, inputs: &[SecondInput], dropped: std::ops::Range<i64>) -> Harness {
    let mut h = Harness::new(name, true);
    let (before, after): (Vec<SecondInput>, Vec<SecondInput>) =
        inputs.iter().cloned().partition(|i| i.t < at(dropped.end));
    for i in &before {
        if i.t >= at(dropped.start) {
            h.feed_unclassified(i);
        } else {
            h.feed(i);
        }
    }
    sealed_live(h, &after, false, |_, _| {})
}

/// Item 626 (item 607's review; BC-3721): F10d with the seconds 03:50:00 to 03:50:02 dropped by the online queue and a
/// short compile (BUILD) in the 10 s after them, inside the 00:00 block. The live session tracker ended the GAME
/// session at the gap (another workload ends a session at once) and began a new one after the compile, within its
/// merge gap; the live episodes went on across the gap. Every second of the 00:00 block relabelled (its
/// `label.version` chunk moved to quarantine). Before the fix the sessions split within their merge gap read as a stop
/// of the collector, so the replay ended its episodes at the gap and the rewrite replaced each live episode with two.
/// After the relabel the store holds the live rows.
#[test]
fn a_short_switch_of_workload_after_a_gap_is_not_a_stop() {
    let g = 4 * 3600 - 600;
    let live = dropped_live(
        "relabel-switch-live",
        &f10d_switched(g + 3..g + 13),
        g..g + 3,
    );
    let live_rows = keyed_rows(&live.dir.join("perfy.db"));
    let (pending, after) = relabel_with_00_moved(&live.dir.join("perfy.db"), "relabel-switch");
    // The live sessions split within their merge gap across the gap, and an episode across it.
    let sessions_split = live_rows.iter().any(|a| {
        a.0 && a.3 <= at(g)
            && live_rows.iter().any(|b| {
                b.0 && b.1 == a.1 && b.2 > at(g) && b.2.micros_since(a.3) <= 60 * SECOND_US
            })
    });
    let episode_across = live_rows
        .iter()
        .any(|r| !r.0 && r.2 < at(g) && r.3 > at(g + 3));
    if after != live_rows {
        eprintln!("live {live_rows:?}\nafter {after:?}");
    }
    assert_eq!(
        (pending, sessions_split, episode_across, after == live_rows),
        (true, true, true, true),
        "(the 00:00 block pending, the live sessions split at the gap, a live episode across it, the live rows kept)"
    );
}

/// The labels of `[from, to)` without their version: what a relabel to the same rules must give again.
fn labels_unversioned(path: &Path, from: Timestamp, to: Timestamp) -> Vec<StoredLabel> {
    labels(path, from, to)
        .into_iter()
        .map(|l| StoredLabel { version: None, ..l })
        .collect()
}

/// F10d across the 04:00 block boundary ([`f10d`] from [`ACROSS_04`]) with the game's non-local VRAM raised from
/// 0.25 GiB to 2 GiB from the second `from` (seconds after T0) on: a spill, which the VRAM `s` measures against the
/// baseline of the game's run as the top GPU process.
fn f10d_spilled(from: i64) -> Vec<SecondInput> {
    f10d(ACROSS_04)
        .into_iter()
        .map(|mut i| {
            if i.t >= at(from) {
                for p in i.processes.iter_mut().flatten() {
                    for g in &mut p.gpu {
                        g.nonlocal_bytes = 2 << 30;
                    }
                }
            }
            i
        })
        .collect()
}

/// Item 626's review (626-correctness-1, BC-3730): F10d with 100 s from 03:45:00 dropped by the online queue while the
/// ticks went on, inside the 00:00 block, and the game spilling into non-local VRAM after the drop. An unlabelled run
/// longer than the feed's run end (`RUN_END_SECONDS`) is stepped as a tail (`label_feed`), but inside a run of
/// consecutive ticks the collector did not stop: the online classifier saw a gap, reset its smoothing and kept the
/// rest of its state, the game's VRAM baseline among it, so its labels after the drop measure the spill. Every second
/// of the 00:00 block relabelled (its `label.version` chunk moved to quarantine). Before the fix the tail read as a
/// crash, so the replay ended its rows there and started a cold classifier, whose VRAM baseline began at the spilled
/// level. After the relabel the seconds after the drop have the live labels and the sessions are the live ones; the
/// episodes open at the drop end 2 s later than the live ones, at the tail's two look-ahead seconds (a residual,
/// analytics.md section 11.3).
#[test]
fn a_long_drop_inside_a_run_of_ticks_is_not_a_stop() {
    let g = 4 * 3600 - 900;
    let live = dropped_live("relabel-long-drop-live", &f10d_spilled(g + 100), g..g + 100);
    let live_db = live.dir.join("perfy.db");
    let (from, to) = (at(g + 100), at(4 * 3600));
    let live_labels = labels_unversioned(&live_db, from, to);
    let live_rows = keyed_rows(&live_db);
    let dir = TestDir::new("relabel-long-drop");
    let db = copy(&live_db, &dir);
    assert_eq!(spoil_chunks(&db, "label.version", at(0)), 1);
    assert_eq!(move_spoiled(&db, at(0)), 1);
    let pending = pending_starts(&db) == [at(0)];
    relabel_all(&db);
    let after_labels = labels_unversioned(&db, from, to);
    let after_rows = keyed_rows(&db);
    // The residual: the episodes that the drop ended include the tail's two look-ahead seconds.
    let expected: Vec<KeyedRow> = live_rows
        .iter()
        .cloned()
        .map(|mut r| {
            if !r.0 && r.3 == at(g) {
                r.3 = at(g + 2);
            }
            r
        })
        .collect();
    let differ = live_labels
        .iter()
        .zip(&after_labels)
        .filter(|(a, b)| a != b)
        .count();
    if differ > 0 || after_rows != expected {
        eprintln!("{differ} labels differ\nlive {live_rows:?}\nafter {after_rows:?}");
    }
    assert_eq!(
        (
            pending,
            live_labels.len(),
            after_labels == live_labels,
            expected != live_rows,
            after_rows == expected,
        ),
        (true, 900 - 100, true, true, true),
        "(the 00:00 block pending, the labelled seconds after the drop, their live labels kept, an episode ended at \
         the drop, the live rows kept with that episode 2 s longer)"
    );
}

/// Item 626's second review (BC-3850): a row the online classifier holds open since the last stepped second before the
/// gap (1000 s; the gap's first second is 1001 s) or earlier is across the gap, as a stored row is: after a crash's
/// tail, an open session shows no stop, and an open episode no restart, whatever the stored rows split there show. A
/// row open since a later second (begun during the gap or after it) is not across it.
#[test]
fn a_row_held_open_since_the_last_second_before_the_gap_is_across_it() {
    let split_sessions = [
        store::RowSpan {
            session: true,
            key: 1,
            start: at(0),
            end: at(1001),
        },
        store::RowSpan {
            session: true,
            key: 1,
            start: at(1030),
            end: at(2000),
        },
    ];
    let between =
        |crash: bool, rows: &[store::RowSpan], episode: Option<i64>, session: Option<i64>| {
            Restarts::new(rows)
                .with_open(OpenRows {
                    episode: episode.map(at),
                    session: session.map(at),
                })
                .between(None, at(1000), at(1010), crash)
        };
    let cases = [
        ("crash tail, nothing open", between(true, &[], None, None)),
        (
            "crash tail, a session open since 1000 s",
            between(true, &[], None, Some(1000)),
        ),
        (
            "crash tail, a session open since 1001 s",
            between(true, &[], None, Some(1001)),
        ),
        (
            "crash tail, an episode open since 0 s",
            between(true, &[], Some(0), None),
        ),
        (
            "crash tail, an episode open since 1010 s",
            between(true, &[], Some(1010), None),
        ),
        (
            "sessions split, an episode open since 1000 s",
            between(false, &split_sessions, Some(1000), None),
        ),
    ];
    assert_eq!(
        cases,
        [
            ("crash tail, nothing open", Restart::Stop),
            ("crash tail, a session open since 1000 s", Restart::None),
            ("crash tail, a session open since 1001 s", Restart::Stop),
            ("crash tail, an episode open since 0 s", Restart::None),
            ("crash tail, an episode open since 1010 s", Restart::Stop),
            (
                "sessions split, an episode open since 1000 s",
                Restart::None
            ),
        ]
    );
}

/// Item 626's second review (BC-3850): after each message it handles, the online classifier notes the rows it holds
/// open for the relabel (`relabel_worker::LiveLoad::note_open`): the start of its open session and the earliest start
/// of its open episodes, which are the starts of the rows its stop then stores; once stopped it notes none.
#[test]
fn the_online_classifier_notes_the_rows_it_holds_open_until_it_stores_them() {
    let inputs: Vec<SecondInput> = f10d(0).into_iter().take(900).collect();
    let mut h = Harness::new("relabel-open-rows", true);
    for i in &inputs {
        h.feed(i);
    }
    let noted = h.open_rows();
    h.stop();
    let stopped = h.open_rows();
    let rows = keyed_rows(&h.dir.join("perfy.db"));
    // The rows the stop stored: those that end last of their table (the episodes waiting for their merge gap end
    // earlier, and count too: within the merge gap before the last end).
    let last_end = |session: bool| rows.iter().filter(|r| r.0 == session).map(|r| r.3).max();
    let stored_at_stop = |session: bool| {
        let last = last_end(session)?;
        let from = Timestamp::from_micros(
            last.micros() - (perfy_analyze::pipeline::EPISODE_MERGE_GAP_SECONDS + 1) * SECOND_US,
        );
        rows.iter()
            .filter(|r| r.0 == session && r.3 >= if session { last } else { from })
            .map(|r| r.2)
            .min()
    };
    if noted.episode.is_none() || noted.session.is_none() {
        eprintln!("noted {noted:?}\nrows {rows:?}");
    }
    assert_eq!(
        (
            noted,
            noted.session.is_some() && noted.episode.is_some(),
            stopped
        ),
        (
            OpenRows {
                episode: stored_at_stop(false),
                session: stored_at_stop(true),
            },
            true,
            OpenRows::default()
        ),
        "(the open rows noted, a session and an episode open, the open rows noted after the stop)\nrows {rows:?}"
    );
}

/// Item 626's second review (restarts-1, BC-3850): F10d across the 04:00 block boundary, the online queue dropping
/// 04:05:00 and 04:05:01 and no tick stored for 04:05:02 to 04:05:04 (a stall of the inputs), under a GAME session
/// and episodes that the online classifier continued across the gap and still holds open when the relabel plans the
/// 00:00 block (its `label.version` chunk moved to quarantine, the 04:00 block current). They are in no stored row
/// yet (the online classifier writes a row when it ends; here the collector crashes later and writes none), and the
/// sealed data ends at 04:15 while they run on (the seal marks are set back to 04:15, as if the 04:00 block were not
/// sealed yet). The two dropped seconds end their run of ticks, so the replay reads them as a crash's tail. Before the
/// fix the gap after them showed a stop: the replay cut its session and episodes at 04:05:00 and the plan completed,
/// so the live rows, written when they end, were deleted by the rewrite or stored beside the cut ones. With the rows
/// the online classifier holds open, the gap shows no stop, the replay's session runs on to the end of the sealed
/// data and the plan waits (NotReady); with none open (a real crash) it still reads the stop. The test drives the plan
/// directly: on the service a GAME second pauses the relabel for 70 s (`relabel_worker::LOAD_WINDOW`), so the case
/// arises under a session that does not pause it (VM, MEDIA, AI or BUILD); the rule does not depend on the workload.
#[test]
fn a_session_held_open_across_a_crash_tails_gap_makes_the_plan_wait() {
    let HeldAcross {
        dir: _dir,
        db,
        held,
        stored_across,
        set_back,
        gap: g,
    } = held_open_across("relabel-open-across");
    let plan = |rows: OpenRows| {
        let mut w = writer(&db);
        let mut host = TestHost::new(&mut w);
        host.open = rows;
        match plan_block(&db, at(0), NOW, &ClassifierConfig::default(), &mut host) {
            Ok(Planned::Rewrite(r, _)) => {
                format!(
                    "a rewrite, its sessions ending at {:?}",
                    r.sessions.iter().map(|s| s.end).collect::<Vec<_>>()
                )
            }
            other => format!("{other:?}"),
        }
    };
    assert_eq!(
        (
            held.session.is_some_and(|s| s < at(4 * 3600)),
            stored_across,
            set_back >= 2,
            plan(held),
            plan(OpenRows::default()),
        ),
        (
            true,
            false,
            true,
            "Ok(NotReady)".to_owned(),
            format!("a rewrite, its sessions ending at {:?}", [at(g)]),
        ),
        "(a session open from the 00:00 block, a stored row across the gap, the seal marks set back, the plan with the \
         open rows, the plan without)"
    );
}

/// The store of [`a_session_held_open_across_a_crash_tails_gap_makes_the_plan_wait`] (item 626's second review,
/// restarts-1), for a plan or a worker.
pub(crate) struct HeldAcross {
    pub dir: TestDir,
    pub db: PathBuf,
    /// The rows the online classifier held open when the collector crashed.
    pub held: OpenRows,
    /// Whether a stored row of the live store is across the gap.
    pub stored_across: bool,
    /// The seal marks set back to 04:15.
    pub set_back: usize,
    /// The last stepped second before the gap (seconds after T0).
    pub gap: i64,
}

/// Builds [`HeldAcross`] in a directory named `name`: F10d across 04:00, 04:05:00 and 04:05:01 fed without the
/// classifier seeing them, no tick for 04:05:02 to 04:05:04, the open rows read, then a crash (the open rows are never
/// stored) and a seal; in a copy, the 00:00 block's `label.version` chunk spoiled and moved, and the seal marks set
/// back to 04:15.
pub(crate) fn held_open_across(name: &str) -> HeldAcross {
    let g = 4 * 3600 + 300;
    let inputs = f10d_resumed(g + 1, g + 5);
    let mut h = Harness::new(&format!("{name}-live"), true);
    for i in &inputs {
        if i.t >= at(g) && i.t < at(g + 2) {
            h.feed_unclassified(i);
        } else {
            h.feed(i);
        }
    }
    let held = h.open_rows();
    h.crash();
    h.stop();
    let live_db = h.dir.join("perfy.db");
    let last = inputs.last().map_or(T0, |i| i.t.micros() / SECOND_US);
    writer(&live_db)
        .seal_due(Timestamp::from_secs((last / DAY_S + 1) * DAY_S + 3600))
        .expect("seal");
    let dir = TestDir::new(name);
    let db = copy(&live_db, &dir);
    assert_eq!(spoil_chunks(&db, "label.version", at(0)), 1);
    assert_eq!(move_spoiled(&db, at(0)), 1);
    let set_back = open(&db, Access::ReadWrite)
        .expect("open")
        .execute(
            "UPDATE job_state SET done_until = ?1 WHERE name LIKE 'seal/%'",
            [at(g + 600).micros()],
        )
        .expect("seal marks");
    let stored_across = keyed_rows(&live_db)
        .iter()
        .any(|r| r.2 <= at(g + 1) && r.3 > at(g + 5));
    HeldAcross {
        dir,
        db,
        held,
        stored_across,
        set_back,
        gap: g,
    }
}

/// Item 607's review (BC-3721): the stored rows show a stop of the collector in a gap of the stepped seconds when a row
/// of one key ends at most at the gap's first second and another of the same key starts after the gap, at most the
/// table's merge gap later (sessions 60 s, episodes 15 s): the live classifier would have merged them otherwise. One
/// row across the gap, rows of two keys, rows further apart than the merge gap, or a row that ends after the gap's
/// first second show none.
#[test]
fn the_stored_rows_show_a_stop_where_one_key_is_split_within_its_merge_gap() {
    let span = |session: bool, key: u64, start: i64, end: i64| store::RowSpan {
        session,
        key,
        start: at(start),
        end: at(end),
    };
    // Seconds stepped up to 1000 s, then from 1010 s: the gap's first second is 1001 s.
    let between = |before: Option<i64>, rows: &[store::RowSpan]| {
        Restarts::new(rows).between(before.map(at), at(1000), at(1010), false)
    };
    let cases = [
        (
            "session split",
            vec![span(true, 1, 0, 1001), span(true, 1, 1015, 2000)],
        ),
        (
            "session 60 s apart",
            vec![span(true, 1, 0, 1001), span(true, 1, 1061, 2000)],
        ),
        (
            "session 61 s apart",
            vec![span(true, 1, 0, 1001), span(true, 1, 1062, 2000)],
        ),
        (
            "session ended earlier",
            vec![span(true, 1, 0, 980), span(true, 1, 1030, 2000)],
        ),
        ("one session across", vec![span(true, 1, 0, 2000)]),
        (
            "two workloads",
            vec![span(true, 1, 0, 1001), span(true, 2, 1015, 2000)],
        ),
        (
            "a row past the gap",
            vec![span(true, 1, 0, 1012), span(true, 1, 1015, 2000)],
        ),
        (
            "episode 15 s apart",
            vec![span(false, 7, 0, 1001), span(false, 7, 1016, 2000)],
        ),
        (
            "episode 16 s apart",
            vec![span(false, 7, 0, 1001), span(false, 7, 1017, 2000)],
        ),
        (
            "episode and session",
            vec![span(false, 7, 0, 1001), span(true, 7, 1015, 2000)],
        ),
    ];
    let found: Vec<(&str, Restart)> = cases
        .iter()
        .map(|(c, rows)| (*c, between(None, rows)))
        .collect();
    assert_eq!(
        found,
        [
            ("session split", Restart::Stop),
            ("session 60 s apart", Restart::Stop),
            ("session 61 s apart", Restart::None),
            ("session ended earlier", Restart::Stop),
            ("one session across", Restart::None),
            ("two workloads", Restart::None),
            ("a row past the gap", Restart::None),
            ("episode 15 s apart", Restart::Engine),
            ("episode 16 s apart", Restart::None),
            ("episode and session", Restart::None),
        ]
    );
}

/// Item 627 (BC-3730): split sessions show a stop of the collector, split episodes under one session across the gap a
/// restart of the analytics engine (it ends the episodes and keeps the session), and a split shows one restart, at the
/// first gap after the earlier row's end: with an earlier gap of the stepped seconds after 990 s (998 s), a row that
/// ended at 991 s (999 s) or before shows its split there, not at the gap after 1000 s.
#[test]
fn the_stored_rows_tell_an_engine_restart_from_a_stop_and_show_each_at_one_gap() {
    let span = |session: bool, key: u64, start: i64, end: i64| store::RowSpan {
        session,
        key,
        start: at(start),
        end: at(end),
    };
    let between = |before: Option<i64>, rows: &[store::RowSpan]| {
        Restarts::new(rows).between(before.map(at), at(1000), at(1010), false)
    };
    let cases = [
        (
            "episodes and session split",
            None,
            vec![
                span(false, 7, 0, 1001),
                span(false, 7, 1012, 2000),
                span(true, 1, 0, 1001),
                span(true, 1, 1012, 2000),
            ],
        ),
        (
            "episodes split, one session across",
            None,
            vec![
                span(false, 7, 0, 1001),
                span(false, 7, 1012, 2000),
                span(true, 1, 0, 2000),
            ],
        ),
        (
            "session split, a previous gap",
            Some(990),
            vec![span(true, 1, 0, 1001), span(true, 1, 1015, 2000)],
        ),
        (
            "session ended after the previous gap",
            Some(990),
            vec![span(true, 1, 0, 992), span(true, 1, 1015, 2000)],
        ),
        (
            "session ended at the previous gap",
            Some(990),
            vec![span(true, 1, 0, 991), span(true, 1, 1015, 2000)],
        ),
        (
            "episode ended before the previous gap",
            Some(998),
            vec![span(false, 7, 0, 998), span(false, 7, 1010, 2000)],
        ),
    ];
    let found: Vec<(&str, Restart)> = cases
        .iter()
        .map(|(c, before, rows)| (*c, between(*before, rows)))
        .collect();
    assert_eq!(
        found,
        [
            ("episodes and session split", Restart::Stop),
            ("episodes split, one session across", Restart::Engine),
            ("session split, a previous gap", Restart::Stop),
            ("session ended after the previous gap", Restart::Stop),
            ("session ended at the previous gap", Restart::None),
            ("episode ended before the previous gap", Restart::None),
        ]
    );
}

/// Item 626 (BC-3721): a stored row across the gap (begun at or before 1000 s, ended after 1010 s) shows that the live
/// classifier went on there: an episode across it shows no restart whatever the split rows show (a short switch of
/// workload ends a session and begins one of the same workload), a session across it no stop. A gap after a crash's
/// tail shows a stop unless a row is across it. A stop whose restarted classifier began no row of the same key within
/// the merge gap shows nothing (a residual, analytics.md section 11.3).
#[test]
fn a_row_across_a_gap_shows_that_the_classifier_went_on_and_a_crash_tail_a_stop() {
    let span = |session: bool, key: u64, start: i64, end: i64| store::RowSpan {
        session,
        key,
        start: at(start),
        end: at(end),
    };
    let between = |crash: bool, rows: &[store::RowSpan]| {
        Restarts::new(rows).between(None, at(1000), at(1010), crash)
    };
    let cases = [
        (
            "sessions split, an episode across",
            false,
            vec![
                span(true, 1, 0, 1001),
                span(true, 1, 1030, 2000),
                span(false, 7, 0, 2000),
            ],
        ),
        (
            "episodes split, an episode of another key across",
            false,
            vec![
                span(false, 7, 0, 1001),
                span(false, 7, 1012, 2000),
                span(false, 8, 500, 1011),
            ],
        ),
        (
            "an episode that ends at the next second",
            false,
            vec![
                span(true, 1, 0, 1001),
                span(true, 1, 1030, 2000),
                span(false, 7, 0, 1010),
            ],
        ),
        ("crash tail, no row across", true, vec![]),
        (
            "crash tail, rows ended at the crash",
            true,
            vec![span(true, 1, 0, 999), span(false, 7, 0, 999)],
        ),
        (
            "crash tail, a session across",
            true,
            vec![span(true, 1, 0, 2000)],
        ),
        (
            "crash tail, a session across, episodes split",
            true,
            vec![
                span(true, 1, 0, 2000),
                span(false, 7, 0, 1001),
                span(false, 7, 1012, 2000),
            ],
        ),
        (
            "a stop, the next row of the key 61 s later",
            false,
            vec![
                span(true, 1, 0, 1001),
                span(true, 1, 1062, 2000),
                span(false, 7, 0, 1001),
                span(false, 7, 1062, 2000),
            ],
        ),
    ];
    let found: Vec<(&str, Restart)> = cases
        .iter()
        .map(|(c, crash, rows)| (*c, between(*crash, rows)))
        .collect();
    assert_eq!(
        found,
        [
            ("sessions split, an episode across", Restart::None),
            (
                "episodes split, an episode of another key across",
                Restart::None
            ),
            ("an episode that ends at the next second", Restart::Stop),
            ("crash tail, no row across", Restart::Stop),
            ("crash tail, rows ended at the crash", Restart::Stop),
            ("crash tail, a session across", Restart::None),
            (
                "crash tail, a session across, episodes split",
                Restart::Engine
            ),
            ("a stop, the next row of the key 61 s later", Restart::None),
        ]
    );
}

// L3 (BC-977, item 513): F10d across the 04:00 block boundary, the analysed group's stored process block of 04:00
/// undecodable. The process rows of its seconds are unknown, not absent: the relabel keeps their labels of version 4
/// (their block is recorded as kept) and relabels the seconds before 04:00. Before the fix the seconds of the block
/// were relabelled from inputs without process rows (kept 0). The replay steps over the kept seconds as over a gap:
/// the live GAME episode and session, which began at a relabelled second, become this build's rows ending at 04:00
/// (N3R-F03: rows belong to the block of their start), so no row covers the kept seconds (513-tests-5). Advice's
/// Inputs line counts them as kept, for measurements that are gone or unreadable (513-correctness-3).
#[test]
fn an_undecodable_process_block_keeps_its_labels_and_the_rest_is_relabelled() {
    let inputs = f10d(ACROSS_04);
    let live_dir = TestDir::new("relabel-undecodable-live");
    let live_db = f10d_live(&live_dir, false);
    let dir = TestDir::new("relabel-undecodable");
    let db = copy(&live_db, &dir);
    age(&db);
    let block = at(4 * 3600);
    corrupt_proc_block(&db, ANALYSED_GROUP, block);
    let (from, to) = span(&inputs);
    let aged = labels(&db, block, to);
    assert_eq!(aged.len(), 1397, "the seconds of the 04:00 block");
    let stats = relabel_all(&db);
    let versions_before: Vec<Option<u32>> =
        labels(&db, from, block).iter().map(|l| l.version).collect();
    let (live_episodes, live_sessions) = row_spans(&live_db);
    let cut = |rows: Vec<(Timestamp, Timestamp, u32)>| -> Vec<(Timestamp, Timestamp, u32)> {
        rows.into_iter().map(|(s, _, _)| (s, block, NOW)).collect()
    };
    let line = inputs_line(&StoreView::open(&db).expect("view"), at(0), at(DAY_S), 30);
    assert_eq!(
        (
            labels(&db, block, to),
            stats.kept,
            versions_before.iter().all(|v| *v == Some(NOW)),
            stats.relabelled,
            pending_starts(&db),
            row_spans(&db),
            line.is_some_and(|l| l.ends_with(
                "; 1397 s keep the labels of an older version (Perfy could not redo them)\n"
            )),
        ),
        (
            aged,
            1397,
            true,
            1500,
            Vec::new(),
            (cut(live_episodes), cut(live_sessions)),
            true
        ),
        "the 04:00 block keeps its labels; the 1500 s before it are relabelled"
    );
}

/// The rows of `rows` (start, end, version) that overlap a later one of the list.
fn overlaps(rows: &[(Timestamp, Timestamp, u32)]) -> usize {
    rows.iter()
        .enumerate()
        .map(|(i, a)| {
            rows.iter()
                .skip(i + 1)
                .filter(|b| a.0 < b.1 && b.0 < a.1)
                .count()
        })
        .sum()
}

/// Security review recompute-2 (BC-3700), the mirrored case of
/// [`an_undecodable_process_block_keeps_its_labels_and_the_rest_is_relabelled`]: F10d's aged store with the process
/// block of 00:00 undecodable, the block before the one that is relabelled. The GAME session and the episodes of the
/// older version begin in the kept block and run on to 04:23, so they stay. The replay starts cold at 04:00: its own
/// session and episode began there, at a relabelled second, and were stored beside the older ones, 23 minutes in two
/// rows for good. The rewrite now stores no row over the seconds the older ones cover. When the older rows end at
/// 04:10 instead, its rows begin there: every second lies in one row, and the session's counts are those of its own
/// 797 seconds.
#[test]
fn a_relabel_after_a_kept_block_stores_no_row_beside_one_that_runs_on_from_it() {
    let block = at(4 * 3600);
    let ends = [None, Some(at(4 * 3600 + 600))];
    let found: Vec<_> = ends
        .into_iter()
        .map(|end| {
            let dir = TestDir::new("relabel-staying");
            let db = f10d_live(&dir, false);
            age(&db);
            corrupt_proc_block(&db, ANALYSED_GROUP, at(0));
            if let Some(end) = end {
                let conn = open(&db, Access::ReadWrite).expect("open");
                for table in ["episode", "workload_session"] {
                    conn.execute(
                        &format!("UPDATE {table} SET end_ts = ?1 WHERE end_ts > ?1"),
                        [end.micros()],
                    )
                    .expect("shorter rows");
                }
            }
            let aged = row_spans(&db);
            let stats = relabel_all(&db);
            let (episodes, sessions) = row_spans(&db);
            let new = |rows: &[(Timestamp, Timestamp, u32)]| -> Vec<(Timestamp, Timestamp)> {
                rows.iter()
                    .filter(|r| r.2 == NOW)
                    .map(|r| (r.0, r.1))
                    .collect()
            };
            let kept = |rows: &[(Timestamp, Timestamp, u32)]| {
                rows.iter()
                    .filter(|r| r.2 != NOW)
                    .copied()
                    .collect::<Vec<_>>()
            };
            let seconds: Vec<u32> = rows(&db)
                .1
                .iter()
                .filter(|s| s.version == NOW)
                .map(|s| s.seconds)
                .collect();
            (
                (stats.relabelled, stats.kept),
                (kept(&episodes), kept(&sessions)) == aged,
                overlaps(&sessions),
                (new(&episodes), new(&sessions)),
                seconds,
            )
        })
        .collect();
    let end = at(4 * 3600 + 1397);
    let from = at(4 * 3600 + 600);
    assert!(from > block && end > from);
    assert_eq!(
        found,
        [
            ((1397, 1500), true, 0, (Vec::new(), Vec::new()), Vec::new()),
            (
                (1397, 1500),
                true,
                0,
                (vec![(from, end)], vec![(from, end)]),
                vec![797]
            ),
        ]
    );
}

/// Item 513 (513-correctness-1, BC-3401): the next daily job moves the undecodable 04:00 process block to quarantine
/// (its process step reads the completed day) and compacts the label day, whose block is then pending again. The
/// second relabel still leaves the quarantined block's seconds out: they keep their labels of version 4, the block
/// is recorded as kept again, and nothing is relabelled. Before the fix the second relabel rewrote the 1397 s from
/// inputs without process rows (LIMITED/OTHER where the live labels were CAPPED and UNCONSTRAINED GAME).
#[test]
fn a_quarantined_process_block_keeps_its_labels_after_the_daily_job() {
    let inputs = f10d(ACROSS_04);
    let dir = TestDir::new("relabel-quarantined");
    let db = f10d_live(&dir, false);
    age(&db);
    let block = at(4 * 3600);
    corrupt_proc_block(&db, ANALYSED_GROUP, block);
    let (_, to) = span(&inputs);
    let aged = labels(&db, block, to);
    let first = relabel_all(&db);
    assert_eq!((first.relabelled, first.kept), (1500, 1397));
    let report = writer(&db)
        .run_daily(at(DAY_S + 3600), &perfy_store::jobs::JobPolicy::default())
        .expect("daily");
    let quarantined: Vec<Timestamp> = report.corrupt.iter().map(|c| c.ts).collect();
    let pending = pending_starts(&db);
    let second = relabel_all(&db);
    assert_eq!(
        (
            quarantined,
            pending,
            second.relabelled,
            second.kept,
            labels(&db, block, to),
            pending_starts(&db),
        ),
        (vec![block], vec![at(0)], 0, 1397, aged, Vec::new()),
        "the quarantined block's seconds keep their labels; the compacted day block is recorded as kept"
    );
}

/// Writes process rows of `group` (period 1 s) for the 60 s from `start` seconds after T0: that group's own stored
/// process block once sealed.
fn other_group_rows(w: &mut Writer, group: GroupId, start: i64) {
    use perfy_model::process::{Activity, OtherBucket, ProcessRow, ProcessSection, ProcessTick};
    w.register_group(group, "other", SECOND_US).expect("group");
    for s in start..start + 60 {
        let tick = at(s);
        let row = ProcessRow {
            pid: 20,
            create_time: 20,
            parent_pid: 4,
            image: std::sync::Arc::from("other.exe"),
            cpu_time: Some(156_250),
            working_set: 1 << 30,
            private_bytes: 1 << 30,
            io_read_bytes: Some(0),
            io_write_bytes: Some(0),
            threads: 4,
            max_thread_busy: None,
            busiest_thread_id: None,
            saturated_threads: 0,
            gpu: None,
            session: None,
            in_run: false,
            run_render: false,
        };
        let section = ProcessSection {
            group,
            tick,
            activity: Activity::Unknown,
            data: ProcessTick {
                rows: vec![row],
                other: OtherBucket::default(),
                foreground: None,
            },
        };
        let frame = GroupFrame {
            group,
            tick,
            samples: Vec::new(),
        };
        w.accept_with_processes(&frame, Some(&section))
            .expect("accept");
    }
}

/// Moves the process blocks of `[from, to)` that do not decode to quarantine, as the daily job's process step does.
fn quarantine_proc_blocks(db: &Path, from: Timestamp, to: Timestamp) -> usize {
    let corrupt = StoreView::open(db)
        .expect("view")
        .read_procs(from, to)
        .expect("read")
        .corrupt;
    writer(db).quarantine(&corrupt).expect("quarantine")
}

/// L3 (BC-977, item 513): only the analysed group's process blocks count. Another group's process block of 04:00 that
/// does not decode, stored or moved to quarantine (where the store keeps no group: the analysed group's stored block
/// at the same start tells it apart), leaves every input readable, the analysed group's block of 04:00 included: the
/// relabel gives back the live labels exactly and keeps no second.
#[test]
fn another_groups_undecodable_process_block_changes_no_relabelled_label() {
    let inputs = f10d(4 * 3600 - 1500);
    let other = GroupId(2);
    let h = live_with("relabel-other-group-live", &inputs, false, |w, _| {
        other_group_rows(w, other, 4 * 3600 + 100);
    });
    let live_db = h.dir.join("perfy.db");
    let (from, to) = span(&inputs);
    let relabelled = |quarantined: bool| {
        let dir = TestDir::new("relabel-other-group");
        let db = copy(&live_db, &dir);
        age(&db);
        corrupt_proc_block(&db, other, at(4 * 3600));
        if quarantined {
            assert_eq!(quarantine_proc_blocks(&db, from, to), 1);
        }
        let stats = relabel_all(&db);
        (labels(&db, from, to), stats.kept)
    };
    let live_labels = labels(&live_db, from, to);
    assert_eq!(
        (relabelled(false), relabelled(true)),
        ((live_labels.clone(), 0), (live_labels, 0)),
        "every second as the live classifier labelled it"
    );
}

/// What [`Restarts::between`] answered before item 629, by its scan: each stored start in `[next, last + 1 s + merge
/// gap]` tested by a binary search over the sorted ends of its key. The reference of
/// [`the_restart_rule_answers_each_gap_as_the_scan_did`].
fn restart_by_scan(
    rows: &[store::RowSpan],
    before: Option<Timestamp>,
    last: Timestamp,
    next: Timestamp,
    crash_tail: bool,
) -> Restart {
    let gaps = [
        perfy_analyze::pipeline::EPISODE_MERGE_GAP_SECONDS * SECOND_US,
        perfy_analyze::session::MERGE_GAP_SECONDS * SECOND_US,
    ];
    let of = |table: usize| rows.iter().filter(move |r| usize::from(r.session) == table);
    let across = |table: usize| {
        of(table).any(|r| r.start.micros() <= last.micros() && r.end.micros() > next.micros())
    };
    if across(0) {
        return Restart::None;
    }
    let stop = last.micros().saturating_add(SECOND_US);
    let after = before.map(|b| b.micros().saturating_add(SECOND_US));
    let shown = |table: usize| {
        let gap = gaps[table];
        let mut ends: HashMap<u64, Vec<i64>> = HashMap::new();
        for r in of(table) {
            ends.entry(r.key).or_default().push(r.end.micros());
        }
        for e in ends.values_mut() {
            e.sort_unstable();
        }
        let hi = stop.saturating_add(gap);
        of(table)
            .filter(|r| r.start.micros() >= next.micros() && r.start.micros() <= hi)
            .any(|r| {
                ends.get(&r.key).is_some_and(|e| {
                    let i = e.partition_point(|end| *end <= stop);
                    i.checked_sub(1).and_then(|i| e.get(i)).is_some_and(|end| {
                        after.is_none_or(|after| *end > after)
                            && r.start.micros().saturating_sub(*end) <= gap
                    })
                })
            })
    };
    if !across(1) && (crash_tail || shown(1)) {
        Restart::Stop
    } else if shown(0) {
        Restart::Engine
    } else {
        Restart::None
    }
}

/// Item 629 (BC-3723): the restart rule answers each gap by binary searches over arrays built once (the latest start
/// of each row's key within the merge gap after its end, the earliest start from each end on) with the answer of the
/// scan it replaced, over random rows (a few keys, so that rows of one key split, cross and nest; starts after their
/// ends and the ends of the time range among them, as in a damaged or tampered store) and random gaps (sub-second, of
/// whole seconds, around the merge gaps; with and without a previous gap and a crash's tail).
#[test]
fn the_restart_rule_answers_each_gap_as_the_scan_did() {
    let mut shown = [0usize; 3];
    perfy_testkit::check("relabel-restarts-by-search", 30_000, |rng, _| {
        let time = |rng: &mut perfy_testkit::rng::Rng| match rng.below(16) {
            0 => rng.edgy_i64(),
            1..=3 => rng.range_i64(0, 60) * SECOND_US,
            _ => rng.range_i64(0, 60 * SECOND_US),
        };
        let n = rng.below(16);
        let rows: Vec<store::RowSpan> = (0..n)
            .map(|_| {
                let start = time(rng);
                let end = if rng.chance(0.9) {
                    let longest = [2, 20, 90][usize::try_from(rng.below(3)).expect("index")];
                    start.saturating_add(rng.range_i64(0, longest * SECOND_US))
                } else {
                    time(rng)
                };
                store::RowSpan {
                    session: rng.chance(0.5),
                    key: rng.below(4),
                    start: Timestamp::from_micros(start),
                    end: Timestamp::from_micros(end),
                }
            })
            .collect();
        let restarts = Restarts::new(&rows);
        for _ in 0..32 {
            // Half the gaps begin within 2 s of a row's end, where splits show.
            let near = usize::try_from(rng.below(n.max(1)))
                .ok()
                .and_then(|i| rows.get(i));
            let last = match near {
                Some(r) if rng.chance(0.5) => r
                    .end
                    .micros()
                    .saturating_sub(rng.range_i64(0, 2 * SECOND_US)),
                _ => time(rng),
            };
            let step = match rng.below(4) {
                0 => rng.range_i64(1, SECOND_US),
                1 => rng.range_i64(2, 17) * SECOND_US,
                2 => rng.range_i64(1, 80 * SECOND_US),
                _ => time(rng).saturating_sub(last),
            };
            let next = last.saturating_add(step);
            let before = rng
                .chance(0.5)
                .then(|| last.saturating_sub(rng.range_i64(1, 90 * SECOND_US)));
            let crash = rng.chance(0.1);
            let (before, last, next) = (
                before.map(Timestamp::from_micros),
                Timestamp::from_micros(last),
                Timestamp::from_micros(next),
            );
            let found = restarts.between(before, last, next, crash);
            let expected = restart_by_scan(&rows, before, last, next, crash);
            if found != expected {
                return Err(format!(
                    "{found:?} where the scan gives {expected:?}: before {before:?}, last {last:?}, next {next:?}, \
                     crash tail {crash}, rows {rows:?}"
                ));
            }
            shown[match found {
                Restart::None => 0,
                Restart::Engine => 1,
                Restart::Stop => 2,
            }] += 1;
        }
        Ok(())
    });
    // Each answer came up often enough for the comparison to test it.
    if perfy_testkit::prop::whole_campaigns() {
        assert!(
            shown.iter().all(|n| *n >= 500),
            "answers (none, engine, stop): {shown:?}"
        );
    }
}

/// Item 629 (BC-3736, memory bound): the rows the restart rule holds for the whole replay take 32 bytes each, and a bit
/// for each of their two nodes of the tree since item 613 (BC-3857), 2 113 536 bytes per table at `ROW_SPANS_MAX`
/// (analytics.md section 11.3, TM-93); before item 629 they took about 10 MiB for both tables (estimated by the review
/// of items 607 and 614: the sorted starts and a vector of ends per key in a hash map).
#[test]
fn the_restart_rule_holds_32_bytes_and_two_bits_a_row() {
    let n = store::ROW_SPANS_MAX;
    let rows: Vec<store::RowSpan> = (0..2 * n)
        .map(|i| {
            let t = i64::try_from(i / 2).expect("index") * SECOND_US;
            store::RowSpan {
                session: i % 2 == 1,
                key: u64::try_from(i).expect("index"),
                start: Timestamp::from_micros(t),
                end: Timestamp::from_micros(t + SECOND_US),
            }
        })
        .collect();
    assert_eq!(
        (Restarts::new(&rows).held_bytes(), n),
        (2 * 2_113_536, 65_536)
    );
}

/// Item 613 (BC-3857; restarts-1 of the security review of 2026-12-28): a row without a start of its key within the
/// merge gap after its end is told from a row whose key's latest start there is `i64::MIN`, at a gap whose next second
/// is `i64::MIN` (which only a generated gap gives: the replay's next second follows its last one). Before, both were
/// `i64::MIN` in the tree, and the first found an engine restart where the scan found none (replay of
/// `the_restart_rule_answers_each_gap_as_the_scan_did`: `PERFY_TEST_SEED=3972056332599807392
/// PERFY_TEST_CASE=214599`).
#[test]
fn a_row_without_a_later_start_of_its_key_is_told_from_one_at_the_earliest_time() {
    let span = |start: i64, end: i64| store::RowSpan {
        session: false,
        key: 0,
        start: Timestamp::from_micros(start),
        end: Timestamp::from_micros(end),
    };
    let (last, next) = (
        Timestamp::from_micros(-SECOND_US),
        Timestamp::from_micros(i64::MIN),
    );
    // A start after its end (a damaged store), alone; then beside a row of its key that starts and ends at i64::MIN.
    let cases = [
        vec![span(20 * SECOND_US, 0)],
        vec![span(20 * SECOND_US, 0), span(i64::MIN, i64::MIN)],
    ];
    let answers = cases.map(|rows| {
        (
            Restarts::new(&rows).between(None, last, next, false),
            restart_by_scan(&rows, None, last, next, false),
        )
    });
    assert_eq!(
        answers,
        [
            (Restart::None, Restart::None),
            (Restart::Engine, Restart::Engine)
        ]
    );
}

/// Item 613's review (BC-3857): at the first gap of a replay (no previous gap), the window of row ends opens at the
/// earliest time, so a row that ends at `i64::MIN` is in it: its key's next row, starting at the gap's next second
/// within the merge gap, shows an engine restart (which only a generated gap gives). Before, `i64::MIN` stood for
/// "no previous gap" and the window, which drops the rows that end at or before its opening, left that row out: no
/// restart, in the rule and in its reference scan alike.
#[test]
fn a_row_that_ends_at_the_earliest_time_is_in_the_window_of_the_first_gap() {
    let span = |start: i64, end: i64| store::RowSpan {
        session: false,
        key: 0,
        start: Timestamp::from_micros(start),
        end: Timestamp::from_micros(end),
    };
    let rows = [
        span(i64::MIN, i64::MIN),
        span(i64::MIN + SECOND_US, i64::MIN + 2 * SECOND_US),
    ];
    let (last, next) = (
        Timestamp::from_micros(i64::MIN),
        Timestamp::from_micros(i64::MIN + SECOND_US),
    );
    assert_eq!(
        (
            Restarts::new(&rows).between(None, last, next, false),
            restart_by_scan(&rows, None, last, next, false)
        ),
        (Restart::Engine, Restart::Engine)
    );
}

/// Item 629 (BC-3723): a store crafted with 900 ticks 1 ms apart in one second (each a gap of the stepped seconds,
/// labelled by the live classifier, in the idle part of F10d where no stored row is across them) and 20,000 episodes
/// (each of its own entity) and 20,000 sessions (of 255 workloads) starting 1 s after them, within the merge gaps of
/// every one of those gaps. The plan of the 00:00 block asks the restart rule at each dense tick; each answer may read
/// at most 12 values per level of a binary search over a table's rows (180 at 20,000 rows), counted by the plan
/// ([`PlanStats::restart_reads`]): 901 gaps and 92 values a gap, measured. The scan before the item read every stored
/// start up to the merge gap past each gap, with the binary search of its key's ends: 100,000 values a gap, 9.0e7 for
/// the plan (measured with the scan instrumented the same way).
#[test]
fn a_plan_over_dense_ticks_beside_many_rows_reads_a_bounded_number_of_values_per_gap() {
    const DENSE: i64 = 900;
    const ROWS: i64 = 20_000;
    let mut inputs: Vec<SecondInput> = f10d(0).into_iter().take(360).collect();
    let dense: Vec<SecondInput> = (1..=DENSE)
        .filter_map(|k| {
            let mut i = inputs.get(200)?.clone();
            i.t = Timestamp::from_micros(at(200).micros() + k * 1000);
            Some(i)
        })
        .collect();
    let at_201 = inputs.partition_point(|i| i.t <= at(200));
    inputs.splice(at_201..at_201, dense);
    let h = live("relabel-dense-ticks", &inputs, false);
    let db = h.dir.join("perfy.db");
    {
        let (episodes, _) = rows(&db);
        let Some(e) = episodes.first() else {
            panic!("no live episode");
        };
        let mut conn = open(&db, Access::ReadWrite).expect("open");
        let tx = conn.transaction().expect("tx");
        for i in 0..ROWS {
            let start = Timestamp::from_micros(at(202).micros() + i * 10);
            let end = Timestamp::from_micros(start.micros() + 5);
            let mut e = e.clone();
            (e.start, e.end, e.entity) = (start, end, format!("crafted/{i}"));
            perfy_store::labels::insert_episode(&tx, &e).expect("episode");
            let s = SessionRow {
                workload: u8::try_from(i % 255 + 1).expect("workload"),
                start,
                end,
                seconds: 1,
                version: e.version,
                states: Vec::new(),
                limiters: Vec::new(),
                peaks: Vec::new(),
                means: Vec::new(),
                top: Vec::new(),
                fps_p50: None,
                fps_p1: None,
                game: None,
                fps_capped: None,
            };
            perfy_store::labels::insert_session(&tx, &s).expect("session");
        }
        tx.commit().expect("commit");
    }
    age(&db);
    let stats = relabel_one(&db, at(0));
    let per_level = 12 * (u64::from((ROWS as u64).ilog2()) + 1);
    let per_gap = stats.restart_reads / stats.restart_gaps.max(1);
    assert_eq!(
        (stats.restart_gaps >= DENSE as u64, per_gap <= per_level),
        (true, true),
        "{} gaps, {} reads ({per_gap} a gap, bound {per_level})",
        stats.restart_gaps,
        stats.restart_reads
    );
}
