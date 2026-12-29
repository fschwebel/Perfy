//! Tests of the store side of the relabel (RELABEL, DEC-153): the pending blocks, the block read, the chunk
//! overlay, the one-transaction rewrite with its episodes, sessions and rollups, kept blocks, a crash before the
//! commit, corrupt rows, the counts by version and the size of a relabelled store.

use super::*;
use crate::db::{self, Access};
use crate::jobs::JobPolicy;
use crate::reader::read_series;
use crate::rollup::Level;
use crate::testutil::{BASE, DAY, HOUR, SECOND, desc, fixture, frame, no_flush, ts};
use crate::writer::{StagePolicy, Writer};
use perfy_testkit::TestDir;
use std::path::Path;

const LABELS: GroupId = GroupId(10);
/// Seconds between two stored labels (keeps the fixture small; a minute holds 6, a 4 h block 1440).
const STEP: i64 = 10 * SECOND;
const OLD: u32 = 4;
const NEW: u32 = 6;

const METRICS: [(&str, f64); 6] = [
    ("label.state", 1.0),
    ("label.workload", 1.0),
    ("label.reason", 1.0),
    ("label.version", 1.0),
    ("label.role.cpu_1t", 1.0),
    ("label.score.cpu_1t", 0.001),
];

/// The text of the refusal of a relabel that is refused as invalid; `None` when it is accepted or fails otherwise.
fn relabel_refusal(w: &mut Writer, rewrite: &Rewrite) -> Option<String> {
    match w.relabel_block(rewrite) {
        Err(crate::writer::WriterError::Relabel(text)) => Some(text),
        _ => None,
    }
}

fn register(w: &mut Writer) -> Vec<(String, SeriesId)> {
    w.register_group(LABELS, "labels", SECOND).expect("group");
    METRICS
        .iter()
        .map(|(m, lsb)| {
            let id = w
                .register_series(&desc(m, *lsb), LABELS, ts(BASE))
                .expect("series");
            ((*m).to_owned(), id)
        })
        .collect()
}

fn busy(t: i64) -> bool {
    ((t - BASE) / SECOND / 600) % 2 == 1
}

/// The label version 4 stored: LIMITED by CPU_1T (state 2, role 3) while busy (every other 10 minutes), IDLE
/// otherwise.
fn old_value(metric: &str, t: i64) -> Option<f64> {
    let busy = busy(t);
    match metric {
        "label.state" => Some(if busy { 2.0 } else { 1.0 }),
        "label.workload" => busy.then_some(1.0),
        "label.reason" => busy.then_some(1.0),
        "label.version" => Some(f64::from(OLD)),
        "label.role.cpu_1t" => Some(if busy { 3.0 } else { 0.0 }),
        "label.score.cpu_1t" => busy.then_some(0.9),
        _ => None,
    }
}

/// The label of the current rules (version 6): CAPPED (state 4, reason 9) while busy, CPU_1T ON but not dominant.
fn new_value(metric: &str, t: i64) -> Option<f64> {
    let busy = busy(t);
    match metric {
        "label.state" => Some(if busy { 4.0 } else { 1.0 }),
        "label.reason" => busy.then_some(9.0),
        "label.version" => Some(f64::from(NEW)),
        "label.role.cpu_1t" => Some(if busy { 1.0 } else { 0.0 }),
        other => old_value(other, t),
    }
}

/// The label of the current rules as the live writer stored it, with `marker` as CPU_1T's score while busy (so
/// that a test can tell the live seconds from the relabelled ones).
fn live_value(metric: &str, t: i64, marker: f64) -> Option<f64> {
    match metric {
        "label.score.cpu_1t" => busy(t).then_some(marker),
        other => new_value(other, t),
    }
}

fn write(
    w: &mut Writer,
    series: &[(String, SeriesId)],
    from: i64,
    to: i64,
    value: impl Fn(&str, i64) -> Option<f64>,
) {
    let mut t = from;
    while t < to {
        let samples: Vec<(SeriesId, Option<f64>, SampleFlags)> = series
            .iter()
            .map(|(m, id)| (*id, value(m, t), SampleFlags::NONE))
            .collect();
        assert!(w.accept(&frame(LABELS, t, &samples)).expect("frame"));
        t += STEP;
    }
}

/// A stage row every hour of ticks: the fixture writes 15 000 frames.
fn policy() -> StagePolicy {
    StagePolicy {
        interval_us: HOUR,
        ..StagePolicy::default()
    }
}

/// Builds the store of [`store_with`] in `dir` and returns its writer, with every sample staged.
fn build(dir: &Path, upgrade: i64, marker: f64) -> Writer {
    let (mut w, _) = fixture(dir, policy());
    no_flush(&w);
    let series = register(&mut w);
    let switch = BASE + upgrade * HOUR;
    let value = |m: &str, t: i64| {
        if t < switch {
            old_value(m, t)
        } else {
            live_value(m, t, marker)
        }
    };
    write(&mut w, &series, BASE, BASE + DAY, value);
    w.run_daily(ts(BASE + DAY + HOUR), &JobPolicy::default())
        .expect("daily");
    write(&mut w, &series, BASE + DAY, BASE + DAY + 21 * HOUR, value);
    w.seal_due(ts(BASE + DAY + 21 * HOUR)).expect("seal");
    w.stage().expect("stage");
    w
}

/// The label series of the store, in the order of [`METRICS`].
fn label_metrics(w: &Writer) -> Vec<(String, SeriesId)> {
    let entries = crate::catalogue::load(w.connection()).expect("catalogue");
    METRICS
        .iter()
        .filter_map(|(m, _)| {
            let e = entries
                .iter()
                .find(|e| e.metric == *m && e.group == LABELS)?;
            Some(((*m).to_owned(), e.id))
        })
        .collect()
}

/// Day 1 compacted into one day block and rolled up; day 2 sealed in 4 h blocks up to 20:00, 20:00 to 21:00 in
/// the open block. The labels of version 4 until `upgrade` (hours from BASE), the live labels of version 6 after
/// (CPU_1T's score `marker` while busy).
///
/// Item 510: built once per test binary ([`perfy_testkit::template`]) and copied into `dir`, where the writer
/// resumes it as after a restart: its stage rows give the open block the samples the building writer held
/// ([`the_copied_template_holds_what_its_writer_held`]).
fn store_with(
    dir: &TestDir,
    upgrade: i64,
    marker: f64,
) -> (Writer, Vec<(String, SeriesId)>, LabelSeries) {
    perfy_testkit::template::copy_into(
        &format!("relabel-{upgrade}-{marker}"),
        &["relabel-template"],
        dir.path(),
        |into| drop(build(into, upgrade, marker)),
    );
    resumed(dir)
}

/// The store copied into `dir`, opened again by a writer as after a restart.
fn resumed(dir: &TestDir) -> (Writer, Vec<(String, SeriesId)>, LabelSeries) {
    let conn = db::open(&dir.join("perfy.db"), Access::ReadWrite).expect("open");
    let w = Writer::resume(conn, policy()).expect("resume");
    crate::testutil::no_flush(&w);
    let series = label_metrics(&w);
    let labels = label_series(w.connection())
        .expect("labels")
        .expect("label series");
    (w, series, labels)
}

/// Version 4 until 12:00 of day 2.
fn store(dir: &TestDir) -> (Writer, Vec<(String, SeriesId)>, LabelSeries) {
    store_with(dir, 36, 0.9)
}

/// The rewrite of a block to the current rules, built as the relabel worker builds it.
fn rewrite(w: &Writer, labels: &LabelSeries, series: &[(String, SeriesId)], start: i64) -> Rewrite {
    let conn = w.connection();
    let block = read_label_block(conn, labels, ts(start))
        .expect("read")
        .expect("block");
    let mask = block.older(NEW);
    let mut out = Rewrite::new(labels.group, ts(start), block.ticks_blob.clone(), NEW);
    out.replace_rows_in = runs_of(&block.ticks, &mask, STEP);
    out.labels_read = Some((
        labels.version,
        chunk_read(conn, labels.version, ts(start)).expect("version chunk"),
    ));
    for (m, id) in series {
        let res = labels
            .series
            .iter()
            .find(|(s, _)| s == id)
            .map(|(_, r)| *r)
            .expect("resolution");
        let new: Vec<ChunkSample> = block
            .ticks
            .iter()
            .zip(&mask)
            .filter(|(_, m)| **m)
            .map(|(t, _)| stored_sample(res, new_value(m, t.micros())))
            .collect();
        let old = label_chunk(conn, *id, ts(start)).expect("chunk");
        match patch_chunk(*id, old.as_deref(), &mask, new).expect("patch") {
            Patch::Unchanged => {}
            Patch::Replace(chunk, span) => out.chunks.push((
                *id,
                chunk,
                span.map(|(a, b)| (block.ticks[a], block.ticks[b])),
            )),
        }
    }
    out
}

fn values(w: &Writer, id: SeriesId, from: i64, to: i64) -> Vec<(i64, Option<f64>)> {
    read_series(w.connection(), None, id, ts(from), ts(to))
        .expect("read")
        .points
        .iter()
        .map(|p| (p.ts.micros(), p.value))
        .collect()
}

/// The pending blocks' starts in hours from BASE.
fn pending(w: &Writer, labels: &LabelSeries, version: u32) -> Vec<i64> {
    pending_blocks(w.connection(), labels, version)
        .expect("pending")
        .iter()
        .map(|b| (b.start.micros() - BASE) / HOUR)
        .collect()
}

/// Item 510: the copied template, resumed, holds what the writer that built it held: every sealed block, the open
/// block (20:00 to 21:00 of day 2) and the series' spans. A difference is told by its first tick (the stores hold
/// 16 200 ticks a side).
#[test]
fn the_copied_template_holds_what_its_writer_held() {
    use crate::testutil::{first_difference, stored};
    let fresh = TestDir::new("relabel-template-fresh");
    let built = build(fresh.path(), 36, 0.9);
    let dir = TestDir::new("relabel-template-copy");
    let (copy, series, _) = store(&dir);
    let spans = |w: &Writer| -> Vec<SeriesSpan> {
        series.iter().map(|(_, id)| w.series_span(*id)).collect()
    };
    assert_eq!(
        (
            first_difference(&stored(&copy), &stored(&built)),
            spans(&copy)
        ),
        (None, spans(&built))
    );
}

/// Item 510 (review 510-tests-1): the templates live beside the test executable, in the build folder, whose path
/// grows with the checkout's, and SQLite opens no path of 260 characters or more. A template whose folder is that
/// long is built and copied as under a short one (before: SQLite could not open its database, "unable to open
/// database file").
#[test]
fn a_template_under_a_long_folder_is_built_and_copied() {
    let base = TestDir::new("relabel-long");
    let root = base.path().join("t".repeat(200));
    let dir = TestDir::new("relabel-long-copy");
    perfy_testkit::template::copy_from(&root, "1-2", "relabel-36-0.9", dir.path(), |into| {
        drop(build(into, 36, 0.9));
    });
    let (w, _, labels) = resumed(&dir);
    assert_eq!(pending(&w, &labels, NEW), [32, 28, 24, 0]);
}

#[test]
fn the_pending_blocks_are_those_with_older_seconds_newest_first() {
    let dir = TestDir::new("relabel-pending");
    let (w, _, labels) = store(&dir);
    assert_eq!(
        pending(&w, &labels, NEW),
        [32, 28, 24, 0],
        "day 2 until 12:00 in 4 h blocks, then day 1's day block; 12:00 to 20:00 is current"
    );
    let all = pending_blocks(w.connection(), &labels, NEW).expect("pending");
    assert_eq!(all[3].tick_count, 8640);
    assert!(
        pending(&w, &labels, OLD).is_empty(),
        "nothing is older than version 4"
    );
}

#[test]
fn a_rewrite_replaces_the_older_ticks_and_the_block_is_done() {
    let dir = TestDir::new("relabel-rewrite");
    let (mut w, series, labels) = store(&dir);
    let start = BASE + DAY + 8 * HOUR;
    let state = series[0].1;
    let before = values(&w, state, start, start + 4 * HOUR);
    let r = rewrite(&w, &labels, &series, start);
    let done = w.relabel_block(&r).expect("relabel");
    assert!(
        matches!(done, Applied::Done { chunks, .. } if chunks > 0),
        "{done:?}"
    );
    let after = values(&w, state, start, start + 4 * HOUR);
    assert_eq!(after.len(), before.len(), "the same ticks");
    for (t, v) in &after {
        assert_eq!(*v, new_value("label.state", *t), "tick {t}");
    }
    let versions = values(&w, labels.version, start, start + 4 * HOUR);
    assert!(versions.iter().all(|(_, v)| *v == Some(f64::from(NEW))));
    assert_eq!(pending(&w, &labels, NEW), [28, 24, 0]);
    let again = rewrite(&w, &labels, &series, start);
    assert!(again.chunks.is_empty(), "nothing older is left");
}

/// A block holding both versions (the upgrade at 10:00 inside the 08:00 block): the older ticks take the new
/// labels, the live ones keep theirs.
#[test]
fn a_block_that_mixes_versions_keeps_its_current_seconds() {
    let dir = TestDir::new("relabel-mixed");
    let (mut w, series, labels) = store_with(&dir, 34, 0.75);
    let start = BASE + DAY + 8 * HOUR;
    let switch = BASE + DAY + 10 * HOUR;
    let block = read_label_block(w.connection(), &labels, ts(start))
        .expect("read")
        .expect("block");
    assert_eq!(
        block.older(NEW).iter().filter(|o| **o).count(),
        720,
        "08:00 to 10:00"
    );
    let r = rewrite(&w, &labels, &series, start);
    w.relabel_block(&r).expect("relabel");
    let score = series[5].1;
    for (t, v) in values(&w, score, start, start + 4 * HOUR) {
        let expected = if t < switch {
            new_value("label.score.cpu_1t", t)
        } else {
            live_value("label.score.cpu_1t", t, 0.75)
        };
        assert_eq!(v, expected, "tick {}", (t - start) / SECOND);
    }
}

#[test]
fn a_rewrite_of_a_block_compacted_since_is_stale_and_writes_nothing() {
    let dir = TestDir::new("relabel-stale");
    let (mut w, series, labels) = store(&dir);
    let start = BASE + DAY;
    let r = rewrite(&w, &labels, &series, start);
    // The daily job of day 3 compacts day 2: the 00:00 block becomes the day block.
    w.run_daily(ts(BASE + 2 * DAY + HOUR), &JobPolicy::default())
        .expect("daily");
    let before = values(&w, series[0].1, start, start + DAY);
    assert_eq!(w.relabel_block(&r).expect("relabel"), Applied::Stale);
    assert_eq!(values(&w, series[0].1, start, start + DAY), before);
}

fn episode(start: i64, version: u32) -> EpisodeRow {
    EpisodeRow {
        resource: 1,
        entity: "cpu:0".to_owned(),
        start: ts(start),
        end: ts(start + 600 * SECOND),
        sustained: true,
        tags: 0,
        confidence: 0.8,
        workload: Some(1),
        version,
        top: Vec::new(),
    }
}

fn session(start: i64, version: u32) -> SessionRow {
    SessionRow {
        workload: 1,
        start: ts(start),
        end: ts(start + 600 * SECOND),
        seconds: 60,
        version,
        states: vec![(2, 60)],
        limiters: vec![(1, "cpu:0".to_owned(), 60)],
        peaks: Vec::new(),
        means: Vec::new(),
        top: Vec::new(),
        fps_p50: None,
        fps_p1: None,
        game: None,
        fps_capped: None,
    }
}

/// The rows that start at a relabelled second and that the rewrite derives again are replaced: those of an older
/// version, and one of the current version at a second relabelled because its version is unknown (its `label.version`
/// chunk moved to quarantine: item 607, BC-3700; before the fix it stayed beside the rewrite's row of the same
/// episode or session). The rows of a second of the current version (not relabelled), of a kept second and of an
/// earlier block stay.
#[test]
fn the_episodes_and_sessions_of_the_relabelled_seconds_are_replaced() {
    let dir = TestDir::new("relabel-rows");
    let (mut w, series, labels) = store(&dir);
    let start = BASE + DAY + 4 * HOUR;
    for (t, v) in [
        (start + HOUR, OLD),
        (start + HOUR + 60 * SECOND, NEW),
        (start + 2 * HOUR, NEW),
        (start - HOUR, OLD),
    ] {
        assert!(w.record_episode(episode(t, v)));
        assert!(w.record_session(session(t, v)));
    }
    // A row of an older version that starts at a kept second (its inputs are gone) stays.
    assert!(w.record_episode(episode(start + 3 * HOUR, OLD)));
    w.stage().expect("stage");
    let mut r = rewrite(&w, &labels, &series, start);
    r.episodes = vec![episode(start + HOUR + 60 * SECOND, NEW)];
    r.sessions = vec![session(start + HOUR + 60 * SECOND, NEW)];
    // The relabelled runs leave out the seconds of 06:00 to 06:01, of the current version, and those of 07:00 to
    // 07:01, kept (their inputs gone).
    let block_last = ts(start + 4 * HOUR - STEP + 1);
    r.replace_rows_in = vec![
        (ts(start), ts(start + 2 * HOUR)),
        (ts(start + 2 * HOUR + 60 * SECOND), ts(start + 3 * HOUR)),
        (ts(start + 3 * HOUR + 60 * SECOND), block_last),
    ];
    let done = w.relabel_block(&r).expect("relabel");
    assert!(
        matches!(
            done,
            Applied::Done {
                rows_deleted: 4,
                rows_inserted: 2,
                ..
            }
        ),
        "{done:?}"
    );
    let conn = w.connection();
    let eps: Vec<(i64, u32)> = labels::episodes(conn, ts(BASE), ts(BASE + 2 * DAY))
        .expect("episodes")
        .rows
        .iter()
        .map(|e| ((e.start.micros() - start) / SECOND, e.version))
        .collect();
    assert_eq!(
        eps,
        [(-3600, OLD), (3660, NEW), (7200, NEW), (10800, OLD)],
        "the rows of the relabelled seconds replaced; the earlier block's, the current second's and the kept one stay"
    );
    let ses: Vec<(i64, u32)> = labels::sessions(conn, ts(BASE), ts(BASE + 2 * DAY))
        .expect("sessions")
        .rows
        .iter()
        .map(|s| ((s.start.micros() - start) / SECOND, s.version))
        .collect();
    assert_eq!(ses, [(-3600, OLD), (3660, NEW), (7200, NEW)]);
}

/// Item 607's review (BC-3720): a row of the current version that starts at a relabelled second stays unless a row of
/// the rewrite of the same key overlaps it. A live row that the replay continued from a second before the run (the
/// live classifier began it again after a restart) is not written again by the rewrite, so deleting it lost it; a row
/// of another resource, entity or workload is another episode or session. A current row of the same key that the
/// rewrite's row overlaps is the same one, derived again, and is replaced.
#[test]
fn a_current_row_that_no_row_of_the_rewrite_replaces_stays() {
    let dir = TestDir::new("relabel-rows-current");
    let (mut w, series, labels) = store(&dir);
    let start = BASE + DAY + 4 * HOUR;
    let other_episode = EpisodeRow {
        entity: "gpu:0".to_owned(),
        ..episode(start + HOUR + 120 * SECOND, NEW)
    };
    let other_session = SessionRow {
        workload: 2,
        ..session(start + HOUR + 120 * SECOND, NEW)
    };
    for t in [start + HOUR / 2, start + HOUR + 300 * SECOND] {
        assert!(w.record_episode(episode(t, NEW)));
        assert!(w.record_session(session(t, NEW)));
    }
    assert!(w.record_episode(other_episode));
    assert!(w.record_session(other_session));
    w.stage().expect("stage");
    let mut r = rewrite(&w, &labels, &series, start);
    r.episodes = vec![episode(start + HOUR + 60 * SECOND, NEW)];
    r.sessions = vec![session(start + HOUR + 60 * SECOND, NEW)];
    r.replace_rows_in = vec![(ts(start), ts(start + 4 * HOUR - STEP + 1))];
    let done = w.relabel_block(&r).expect("relabel");
    let conn = w.connection();
    let eps: Vec<(i64, String)> = labels::episodes(conn, ts(BASE), ts(BASE + 2 * DAY))
        .expect("episodes")
        .rows
        .iter()
        .map(|e| ((e.start.micros() - start) / SECOND, e.entity.clone()))
        .collect();
    let ses: Vec<(i64, u8)> = labels::sessions(conn, ts(BASE), ts(BASE + 2 * DAY))
        .expect("sessions")
        .rows
        .iter()
        .map(|s| ((s.start.micros() - start) / SECOND, s.workload))
        .collect();
    let cpu = || "cpu:0".to_owned();
    let counts = match done {
        Applied::Done {
            rows_deleted,
            rows_inserted,
            ..
        } => Some((rows_deleted, rows_inserted)),
        Applied::Stale => None,
    };
    assert_eq!(
        (counts, eps, ses),
        (
            Some((2, 2)),
            vec![(1800, cpu()), (3660, cpu()), (3720, "gpu:0".to_owned())],
            vec![(1800, 1), (3660, 1), (3720, 2)],
        ),
        "the overlapped row of the same key replaced; the others stay"
    );
}

#[test]
fn a_rewrite_that_does_not_fit_its_block_is_refused_and_writes_nothing() {
    let dir = TestDir::new("relabel-outside");
    let (mut w, series, labels) = store(&dir);
    let start = BASE + DAY + 4 * HOUR;
    let before = values(&w, series[0].1, start, start + 4 * HOUR);
    let mut r = rewrite(&w, &labels, &series, start);
    r.episodes = vec![episode(start + 5 * HOUR, NEW)];
    assert_eq!(
        relabel_refusal(&mut w, &r).as_deref(),
        Some(
            "invalid relabel: a row that does not start at a relabelled second or cannot be stored"
        ),
        "a row of the next block"
    );
    let mut r = rewrite(&w, &labels, &series, start);
    let short = crate::chunk::encode_chunk(&[
        UNSET,
        ChunkSample {
            value: Some(1),
            flags: SampleFlags::NONE,
        },
    ])
    .expect("chunk");
    if let Some((_, Some(c), _)) = r.chunks.first_mut() {
        c.blob = short;
    }
    assert_eq!(
        relabel_refusal(&mut w, &r).as_deref(),
        Some("invalid relabel: a chunk of another block"),
        "a chunk of two samples"
    );
    let other = crate::catalogue::load(w.connection())
        .expect("catalogue")
        .into_iter()
        .find(|e| e.group != LABELS)
        .expect("a series of group 1")
        .id;
    let mut r = rewrite(&w, &labels, &series, start);
    if let Some((id, c, _)) = r.chunks.first_mut() {
        *id = other;
        if let Some(c) = c {
            c.series = other;
        }
    }
    assert_eq!(
        relabel_refusal(&mut w, &r).as_deref(),
        Some("invalid relabel: a series of another group"),
        "a series of another group"
    );
    assert_eq!(values(&w, series[0].1, start, start + 4 * HOUR), before);
}

#[test]
fn the_day_rollups_are_written_again() {
    let dir = TestDir::new("relabel-rollups");
    let (mut w, series, labels) = store(&dir);
    let r = rewrite(&w, &labels, &series, BASE);
    let done = w.relabel_block(&r).expect("relabel");
    assert!(
        matches!(
            done,
            Applied::Done {
                label_rollup: true,
                numeric_rollups: true,
                ..
            }
        ),
        "day 1 was rolled up: {done:?}"
    );
    let conn = w.connection();
    let stored = label_rollup::load(conn, None, Level::L1, ts(BASE), ts(BASE + DAY)).expect("load");
    // Computed again from the relabelled rows, by the implementation before item 507.
    let seconds = crate::label_rollup_reference::read_seconds(conn, None, ts(BASE), ts(BASE + DAY))
        .expect("read");
    let live = crate::label_rollup_reference::compute(
        Level::L1,
        ts(BASE),
        &seconds.seconds,
        &seconds.resources,
    );
    assert_eq!(
        stored.days,
        std::slice::from_ref(&live),
        "the stored rollup is the new labels'"
    );
    assert!(
        live.buckets
            .iter()
            .any(|b| b.combos.iter().any(|(c, _)| c.state == 4)),
        "the new labels are CAPPED"
    );
    assert!(
        live.buckets.iter().all(|b| b.versions == [NEW]),
        "every second of the day is of version 6"
    );
    // The numeric rollups of the label series of the day are those of the new values.
    let state = series[0].1;
    let rolled =
        crate::rollup::load(conn, state, Level::L2, ts(BASE), ts(BASE + DAY)).expect("rollups");
    assert_eq!(rolled.days.len(), 1);
    assert_eq!(
        rolled.days[0].1.rows[1].max, 4,
        "01:00-02:00 holds CAPPED seconds"
    );
}

#[test]
fn a_kept_block_is_not_pending_until_it_changes() {
    let dir = TestDir::new("relabel-kept");
    let (mut w, _, labels) = store(&dir);
    let start = BASE + DAY + 4 * HOUR;
    let (ticks_blob, _) = ticks_row(w.connection(), labels.group, ts(start))
        .expect("ticks")
        .expect("row");
    let kept = Rewrite {
        kept_for: Some(NEW),
        ..Rewrite::new(labels.group, ts(start), ticks_blob, NEW)
    };
    w.relabel_block(&kept).expect("kept");
    assert_eq!(pending(&w, &labels, NEW), [32, 24, 0]);
    let counts = version_counts(
        w.connection(),
        None,
        &labels,
        ts(BASE),
        ts(BASE + 2 * DAY),
        NEW,
    )
    .expect("counts");
    assert_eq!(
        counts,
        VersionCounts {
            current: 2 * 1440,
            older: 8640 + 2 * 1440,
            kept: 1440,
        }
    );
    assert_eq!(
        pending(&w, &labels, NEW + 1),
        [40, 36, 32, 28, 24, 0],
        "a raised version lists it again"
    );
    // Compaction gives day 2 one block with another tick count: the mark no longer applies.
    w.run_daily(ts(BASE + 2 * DAY + HOUR), &JobPolicy::default())
        .expect("daily");
    assert_eq!(pending(&w, &labels, NEW), [24, 0]);
}

#[test]
fn the_counts_by_version_cover_the_open_block() {
    let dir = TestDir::new("relabel-counts");
    let (mut w, series, labels) = store(&dir);
    // 21:00 to 22:00 of day 2 joins 20:00 to 21:00 in the open block: version 4 again until 21:30.
    let back = BASE + DAY + 21 * HOUR + 30 * 60 * SECOND;
    write(
        &mut w,
        &series,
        BASE + DAY + 21 * HOUR,
        BASE + DAY + 22 * HOUR,
        |m, t| {
            if t < back {
                old_value(m, t)
            } else {
                new_value(m, t)
            }
        },
    );
    w.stage().expect("stage");
    let counts = version_counts(
        w.connection(),
        Some(w.block()),
        &labels,
        ts(BASE + 12 * HOUR),
        ts(BASE + 2 * DAY),
        NEW,
    )
    .expect("counts");
    assert_eq!(
        counts,
        VersionCounts {
            current: 2 * 1440 + 360 + 180,
            older: 4320 + 3 * 1440 + 180,
            kept: 0,
        },
        "day 1 from 12:00 and day 2 until 12:00 are older; the sealed 12:00 and 16:00 blocks and the open block's \
         live seconds are current"
    );
}

#[test]
fn a_new_series_gets_its_span_from_the_rewrite() {
    let dir = TestDir::new("relabel-span");
    let (mut w, _, _) = store(&dir);
    let id = w
        .register_series(&desc("label.clock.reference", 500_000.0), LABELS, ts(BASE))
        .expect("series");
    let labels = label_series(w.connection()).expect("labels").expect("some");
    let start = BASE + DAY + 4 * HOUR;
    let block = read_label_block(w.connection(), &labels, ts(start))
        .expect("read")
        .expect("block");
    let mask = block.older(NEW);
    let res = Resolution::new(500_000.0).expect("lsb");
    let new: Vec<ChunkSample> = block
        .ticks
        .iter()
        .map(|_| stored_sample(res, Some(5.4e9)))
        .collect();
    let Patch::Replace(chunk, Some((a, b))) = patch_chunk(id, None, &mask, new).expect("patch")
    else {
        panic!("a new chunk");
    };
    let r = Rewrite {
        chunks: vec![(id, chunk, Some((block.ticks[a], block.ticks[b])))],
        ..Rewrite::new(labels.group, ts(start), block.ticks_blob.clone(), NEW)
    };
    w.relabel_block(&r).expect("relabel");
    let span = w.series_span(id);
    assert_eq!(span.first, Some(ts(start)));
    assert_eq!(span.last, block.ticks.last().copied());
    let stored = crate::catalogue::series_span(w.connection(), id).expect("span");
    assert_eq!(stored, span, "written with the rewrite");
}

/// RELABEL-PROGRESS (DEC-170): the label seconds are the ticks of every sealed label block, the open block left
/// out; a sum beyond `u64` saturates, never an error or a panic.
#[test]
fn the_label_seconds_count_the_sealed_ticks_and_absurd_counts_are_capped() {
    let dir = TestDir::new("relabel-seconds");
    let (w, _, labels) = store(&dir);
    let sealed = label_seconds(w.connection(), &labels).expect("count");
    for start in [BASE, BASE + DAY, BASE + DAY + 4 * HOUR] {
        w.connection()
            .execute(
                "UPDATE raw_ticks SET tick_count = ?2 WHERE sample_group = 10 AND block_start = ?1",
                (start, i64::MAX),
            )
            .expect("update");
    }
    let huge = label_seconds(w.connection(), &labels).expect("count");
    assert_eq!(
        (sealed, huge),
        (8640 + 5 * 1440, u64::MAX),
        "day 1's day block and day 2's five 4 h blocks up to 20:00, one tick per 10 s"
    );
}

#[test]
fn corrupt_label_rows_are_errors_never_panics() {
    let dir = TestDir::new("relabel-corrupt");
    let (w, _, labels) = store(&dir);
    let start = BASE + DAY + 4 * HOUR;
    w.connection()
        .execute(
            "UPDATE raw_chunk SET data = x'50460200' WHERE series = ?1 AND block_start = ?2",
            (i64::from(labels.version.0), start),
        )
        .expect("corrupt");
    assert!(matches!(
        read_label_block(w.connection(), &labels, ts(start)),
        Err(RelabelError::Corrupt(_))
    ));
    assert!(
        version_counts(
            w.connection(),
            None,
            &labels,
            ts(BASE),
            ts(BASE + DAY + 6 * HOUR),
            NEW
        )
        .is_err(),
        "a crossing block that does not decode is an error, not a count"
    );
    w.connection()
        .execute(
            "UPDATE raw_ticks SET data = x'5046030001' WHERE sample_group = 10 AND block_start = ?1",
            [start],
        )
        .expect("corrupt");
    assert!(matches!(
        read_label_block(w.connection(), &labels, ts(start)),
        Err(RelabelError::Corrupt(_))
    ));
    perfy_testkit::check("relabel-patch-garbage", 2000, |rng, _| {
        let n = rng.below(64) as usize + 1;
        let len = rng.below(80) as usize;
        let blob = rng.bytes(len);
        let mask: Vec<bool> = (0..n).map(|_| rng.chance(0.5)).collect();
        let new = (0..n).map(|i| ChunkSample {
            value: Some(i as i64),
            flags: SampleFlags::NONE,
        });
        let _ = patch_chunk(SeriesId(1), Some(&blob), &mask, new);
        Ok(())
    });
}

/// A store whose older labels are all relabelled takes the bytes of a store written live with the new labels: the
/// same chunk rows and blobs; its file grows by at most a few pages (the freed pages are reused).
#[test]
fn the_relabelled_store_takes_the_bytes_of_a_live_one() {
    let dir = TestDir::new("relabel-size");
    let (mut w, series, labels) = store(&dir);
    let live_dir = TestDir::new("relabel-size-live");
    let (live, _, _) = store_with(&live_dir, 0, 0.9);
    let pages = |w: &Writer| -> (i64, i64) {
        let count: i64 = w
            .connection()
            .query_row("PRAGMA page_count", [], |r| r.get(0))
            .expect("pages");
        let free: i64 = w
            .connection()
            .query_row("PRAGMA freelist_count", [], |r| r.get(0))
            .expect("free");
        (count, free)
    };
    let before = pages(&w);
    for b in pending_blocks(w.connection(), &labels, NEW).expect("pending") {
        let r = rewrite(&w, &labels, &series, b.start.micros());
        w.relabel_block(&r).expect("relabel");
    }
    let chunks = |w: &Writer| -> Vec<(String, i64, i64, Vec<u8>)> {
        let mut st = w
            .connection()
            .prepare(
                "SELECT m.name, c.block_start, c.valid_count, c.data FROM raw_chunk c \
                 JOIN series s ON s.id = c.series JOIN metric m ON m.id = s.metric \
                 WHERE s.sample_group = 10 ORDER BY m.name, c.block_start",
            )
            .expect("prepare");
        st.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))
            .expect("query")
            .collect::<Result<_, _>>()
            .expect("rows")
    };
    assert_eq!(
        chunks(&w),
        chunks(&live),
        "the same chunk rows, byte for byte"
    );
    let after = pages(&w);
    let used = |(count, free): (i64, i64)| count - free;
    assert!(
        used(after) <= used(before) + 2,
        "{} used pages after, {} before",
        used(after),
        used(before)
    );
}

const CHILD_DB: &str = "PERFY_STORE_RELABEL_DB";
const CHILD_TEST: &str = "relabel::tests::relabel_child";

/// The child of the crash test: applies the rewrite of the 04:00 block of day 2 to the database named by
/// `PERFY_STORE_RELABEL_DB`.
#[test]
fn relabel_child() {
    let Ok(target) = std::env::var(CHILD_DB) else {
        return; // Only the crash test runs this as its child.
    };
    let conn = db::open(Path::new(&target), Access::ReadWrite).expect("open");
    // keeps FULL: the crash test's child writer.
    let mut w = Writer::resume(conn, StagePolicy::default()).expect("resume");
    let labels = label_series(w.connection()).expect("labels").expect("some");
    let series = label_metrics(&w);
    let r = rewrite(&w, &labels, &series, BASE + DAY + 4 * HOUR);
    let _ = w.relabel_block(&r);
}

/// A crash inside the rewrite's transaction (failpoint `relabel.before_commit`) leaves the block as it was; the
/// next run rewrites it.
#[test]
fn a_crash_before_the_commit_leaves_the_block_as_it_was() {
    let dir = TestDir::new("relabel-crash");
    let (w, series, labels) = store(&dir);
    let start = BASE + DAY + 4 * HOUR;
    let before = values(&w, series[0].1, start, start + 4 * HOUR);
    drop(w);
    let path = dir.join("perfy.db");
    let status = std::process::Command::new(std::env::current_exe().expect("test binary"))
        .args([CHILD_TEST, "--exact", "--nocapture", "--test-threads", "1"])
        .env(CHILD_DB, &path)
        .env(
            crate::failpoint::ENV,
            crate::failpoint::RELABEL_BEFORE_COMMIT,
        )
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .expect("child");
    assert_eq!(status.code(), Some(crate::failpoint::EXIT_CODE));
    let conn = db::open(&path, Access::ReadWrite).expect("open");
    // keeps FULL: the writer after the crash.
    let mut w = Writer::resume(conn, StagePolicy::default()).expect("resume");
    let integrity: String = w
        .connection()
        .query_row("PRAGMA integrity_check", [], |r| r.get(0))
        .expect("integrity");
    assert_eq!(integrity, "ok");
    assert_eq!(values(&w, series[0].1, start, start + 4 * HOUR), before);
    assert_eq!(pending(&w, &labels, NEW), [32, 28, 24, 0]);
    let r = rewrite(&w, &labels, &series, start);
    w.relabel_block(&r).expect("relabel");
    assert_eq!(pending(&w, &labels, NEW), [32, 24, 0]);
}

/// N3R-F03: on a rolled-up day with a sealed row that the label rollups read (here `label.tags`) and that does not
/// decode, the relabel keeps the day's stored label rollups instead of writing them from the rows that still decode;
/// the numeric rollups of the rewritten series, whose own rows decode, are written again.
#[test]
fn a_day_with_a_row_that_does_not_decode_keeps_its_rollups() {
    let dir = TestDir::new("relabel-rollups-kept");
    let (mut w, series, labels) = store(&dir);
    let extra = w
        .register_series(&desc("label.tags", 1.0), LABELS, ts(BASE))
        .expect("series");
    w.connection()
        .execute(
            "INSERT INTO raw_chunk (series, block_start, valid_count, min_value, max_value, data) \
             VALUES (?1, ?2, 1, 0, 0, x'5046020001')",
            (i64::from(extra.0), BASE),
        )
        .expect("a chunk that does not decode");
    let blobs = |w: &Writer| -> Vec<Vec<u8>> {
        let mut st = w
            .connection()
            .prepare("SELECT data FROM label_rollup WHERE day = ?1 ORDER BY level")
            .expect("prepare");
        st.query_map([BASE], |r| r.get(0))
            .expect("query")
            .collect::<Result<_, _>>()
            .expect("rows")
    };
    let before = blobs(&w);
    assert_eq!(before.len(), 2);
    let state_l2 = |w: &Writer| {
        crate::rollup::load(
            w.connection(),
            series[0].1,
            Level::L2,
            ts(BASE),
            ts(BASE + DAY),
        )
        .expect("rollups")
        .days[0]
            .1
            .rows[1]
            .max
    };
    assert_eq!(state_l2(&w), 2, "LIMITED before");
    let r = rewrite(&w, &labels, &series, BASE);
    let done = w.relabel_block(&r).expect("relabel");
    assert!(
        matches!(
            done,
            Applied::Done {
                label_rollup: false,
                numeric_rollups: true,
                rollups_kept: true,
                ..
            }
        ),
        "{done:?}"
    );
    assert_eq!(blobs(&w), before, "the stored label rollups kept");
    assert_eq!(
        state_l2(&w),
        4,
        "label.state's own rows decode: its rollups are the new labels'"
    );
}

/// Item 507: a label series the rollups do not read (`label.headroom`) takes no part in them, so a sealed row of it
/// that does not decode no longer keeps the day's older label rollups: the relabel writes them again, equal to those
/// computed from the relabelled rows.
#[test]
fn a_row_the_label_rollups_do_not_read_does_not_keep_them() {
    let dir = TestDir::new("relabel-rollups-unread");
    let (mut w, series, labels) = store(&dir);
    let extra = w
        .register_series(&desc("label.headroom", 0.001), LABELS, ts(BASE))
        .expect("series");
    w.connection()
        .execute(
            "INSERT INTO raw_chunk (series, block_start, valid_count, min_value, max_value, data) \
             VALUES (?1, ?2, 1, 0, 0, x'5046020001')",
            (i64::from(extra.0), BASE),
        )
        .expect("a chunk that does not decode");
    let r = rewrite(&w, &labels, &series, BASE);
    let done = w.relabel_block(&r).expect("relabel");
    assert!(
        matches!(
            done,
            Applied::Done {
                label_rollup: true,
                ..
            }
        ),
        "{done:?}"
    );
    let conn = w.connection();
    let stored = label_rollup::load(conn, None, Level::L1, ts(BASE), ts(BASE + DAY)).expect("load");
    let seconds = crate::label_rollup_reference::read_seconds(conn, None, ts(BASE), ts(BASE + DAY))
        .expect("read");
    assert_eq!(
        seconds.corrupt.len(),
        1,
        "the headroom's row does not decode"
    );
    let live = crate::label_rollup_reference::compute(
        Level::L1,
        ts(BASE),
        &seconds.seconds,
        &seconds.resources,
    );
    assert_eq!(stored.days, std::slice::from_ref(&live));
}

/// N3R-F04: a rewrite holds the labels its plan read; applied a second time it is `Stale`, and its rows are not
/// inserted again.
#[test]
fn a_second_application_of_a_rewrite_is_stale() {
    let dir = TestDir::new("relabel-twice");
    let (mut w, series, labels) = store(&dir);
    let start = BASE + DAY + 4 * HOUR;
    let mut r = rewrite(&w, &labels, &series, start);
    r.episodes = vec![episode(start + HOUR, NEW)];
    assert!(matches!(
        w.relabel_block(&r).expect("first"),
        Applied::Done {
            rows_inserted: 1,
            ..
        }
    ));
    assert_eq!(w.relabel_block(&r).expect("second"), Applied::Stale);
    let rows = labels::episodes(w.connection(), ts(BASE), ts(BASE + 2 * DAY))
        .expect("episodes")
        .rows;
    assert_eq!(rows.len(), 1, "inserted once");
}

/// N3R-F07: the label group is pinned. Label metrics registered in an input group are not read as labels; a rewrite of
/// another group, or of a series of the label group that is not a label series, is refused before anything is
/// written; such a series is never in the planner's list.
#[test]
fn only_the_label_series_of_the_label_group_are_rewritten() {
    let dir = TestDir::new("relabel-pinned");
    let (mut w, groups) = fixture(dir.path(), StagePolicy::default());
    no_flush(&w);
    for m in [VERSION_METRIC, STATE_METRIC] {
        w.register_series(&desc(m, 1.0), GroupId(1), ts(BASE))
            .expect("series");
    }
    assert_eq!(
        label_series(w.connection()).expect("labels"),
        None,
        "label metrics in group 1 are not the label group"
    );
    drop(w);
    let dir = TestDir::new("relabel-pinned-store");
    let (mut w, series, labels) = store(&dir);
    let start = BASE + DAY + 4 * HOUR;
    let fake = w
        .register_series(&desc("cpu.fake", 1.0), LABELS, ts(BASE))
        .expect("series");
    let labels_now = label_series(w.connection()).expect("labels").expect("some");
    assert!(
        labels_now.series.iter().all(|(id, _)| *id != fake),
        "not a label series"
    );
    assert_eq!(labels_now.series, labels.series);
    let before = values(&w, series[0].1, start, start + 4 * HOUR);
    let mut r = rewrite(&w, &labels, &series, start);
    r.group = GroupId(1);
    assert_eq!(
        relabel_refusal(&mut w, &r).as_deref(),
        Some("invalid relabel: a group other than the label group"),
        "another group"
    );
    let mut r = rewrite(&w, &labels, &series, start);
    if let Some((id, c, _)) = r.chunks.first_mut() {
        *id = fake;
        if let Some(c) = c {
            c.series = fake;
        }
    }
    assert_eq!(
        relabel_refusal(&mut w, &r).as_deref(),
        Some("invalid relabel: a series that is not a label series"),
        "a series that is not a label series"
    );
    let mut r = rewrite(&w, &labels, &series, start);
    r.labels_read = Some((groups[&GroupId(1)][0], ChunkRead::Missing));
    assert_eq!(
        relabel_refusal(&mut w, &r).as_deref(),
        Some("invalid relabel: labels read from a series other than the version"),
        "labels read from another series"
    );
    assert_eq!(values(&w, series[0].1, start, start + 4 * HOUR), before);
}

/// N3R-F06: the search of the episodes and sessions of the relabelled seconds (the older rows, and the current rows a
/// row of the rewrite replaces, item 607), one per table and rewrite since item 614, searches the end index; it never
/// scans the whole table (both are kept forever, so a scan would grow every commit with the store's age). Item 628:
/// each batch starts its search at the row after the last one read (end and id, both in the index), in the index's
/// order, so no batch sorts its rows or reads again those of an end it shares with the previous batch.
#[test]
fn the_row_delete_searches_the_end_index() {
    let dir = TestDir::new("relabel-delete-plan");
    let conn = row_store(&dir);
    assert_eq!(
        row_search_plans(&conn),
        end_index_plans(),
        "one index search each, in the index's order (no sort)"
    );
}

/// The plans (EXPLAIN QUERY PLAN details) of the two searches of [`delete_replaced_rows`], per table.
fn row_search_plans(conn: &Connection) -> Vec<Vec<Vec<String>>> {
    ROW_TABLES
        .into_iter()
        .map(|(table, key)| {
            row_search_sql(table, key)
                .iter()
                .map(|search| {
                    let mut stmt = conn
                        .prepare(&format!("EXPLAIN QUERY PLAN {search}"))
                        .expect("plan");
                    stmt.query_map((ts(BASE).micros(), 7, 4_096), |r| r.get::<_, String>(3))
                        .expect("rows")
                        .collect::<Result<_, _>>()
                        .expect("detail")
                })
                .collect()
        })
        .collect()
}

/// The plans of [`row_search_plans`] on the end indexes: a search of the index in its order, without a sort.
fn end_index_plans() -> Vec<Vec<Vec<String>>> {
    ROW_TABLES
        .into_iter()
        .zip(["episode_end", "workload_session_end"])
        .map(|((table, _), index)| {
            vec![
                vec![format!(
                    "SEARCH {table} USING INDEX {index} (end_ts=? AND rowid>?)"
                )],
                vec![format!("SEARCH {table} USING INDEX {index} (end_ts>?)")],
            ]
        })
        .collect()
}

/// A store at `path` with 1,000 older episodes and 1,000 older sessions that start in the block's first run and end
/// one second apart, then the planner statistics of [`db::plant_unordered_end_statistics`] (both end indexes marked
/// unordered).
fn row_store_with_unordered_statistics(dir: &TestDir) -> std::path::PathBuf {
    let block = BASE + DAY + 4 * HOUR;
    {
        let mut conn = row_store(dir);
        let tx = conn.transaction().expect("tx");
        for i in 0..1_000 {
            let mut e = episode(block, OLD);
            e.end = ts(block + HOUR + i * SECOND);
            labels::insert_episode(&tx, &e).expect("episode");
            let mut s = session(block, OLD);
            s.end = ts(block + HOUR + i * SECOND);
            labels::insert_session(&tx, &s).expect("session");
        }
        tx.commit().expect("commit");
    }
    let path = dir.join("perfy.db");
    db::plant_unordered_end_statistics(&path);
    path
}

/// Item 632 (BC-3800): a store file whose `sqlite_stat1` marks both end indexes as unordered. Opened as it was, SQLite
/// applied the statistic and each search of [`delete_replaced_rows`] scanned its table and sorted it. The writer's open
/// removes the statistics, and a reader opened after it (as the service's readers are) plans both searches on the end
/// index in its order, as the writer does.
#[test]
fn planner_statistics_in_the_file_leave_the_row_searches_on_the_end_index() {
    let dir = TestDir::new("relabel-delete-statistics-plan");
    let path = row_store_with_unordered_statistics(&dir);
    let writer = db::open(&path, Access::ReadWrite).expect("writer");
    let reader = db::open(&path, Access::ReadOnly).expect("reader");
    assert_eq!(
        [row_search_plans(&writer), row_search_plans(&reader)],
        [end_index_plans(), end_index_plans()],
        "writer, then reader: the end index in its order"
    );
}

/// Item 632 (BC-3800): on the store of [`row_store_with_unordered_statistics`] opened by the writer, the batched delete
/// in batches of 64 rows reads each of the 2,000 rows once and runs no step of a full table scan and no sort (SQLite's
/// statement counters). With the statistic applied, each of its 64 searches (16 batches of two searches per table)
/// sorted its rows and each search of the later ends scanned its table: 16,608 scan steps and 64 sorts, (rows / batch)
/// scans per table, so the cost grew with the square of the rows.
#[test]
fn planner_statistics_in_the_file_keep_the_batched_delete_linear() {
    let dir = TestDir::new("relabel-delete-statistics-work");
    let path = row_store_with_unordered_statistics(&dir);
    let writer = db::open(&path, Access::ReadWrite).expect("writer");
    let block = BASE + DAY + 4 * HOUR;
    let r = row_rewrite(vec![(ts(block), ts(block + STEP))], Vec::new(), Vec::new());
    let done = delete_replaced_rows_in_batches(&writer, &r, block + 4 * HOUR, 64).expect("delete");
    assert_eq!(
        (done.deleted, done.read, done.scan_steps, done.sorts),
        (2_000, 2_000, 0, 0),
        "each row read once, by index searches only"
    );
}

/// A new store holding only what [`delete_replaced_rows`] reads: the episodes and sessions (committed without a
/// flush: no test of durability).
fn row_store(dir: &TestDir) -> Connection {
    let conn = db::open(&dir.join("perfy.db"), Access::ReadWrite).expect("open");
    conn.pragma_update(None, "synchronous", "OFF")
        .expect("no flush");
    conn
}

/// The rewrite of [`delete_replaced_rows`]: the block's runs, and its rows.
fn row_rewrite(
    runs: Vec<(Timestamp, Timestamp)>,
    episodes: Vec<EpisodeRow>,
    sessions: Vec<SessionRow>,
) -> Rewrite {
    let mut r = Rewrite::new(LABEL_GROUP_ID, ts(BASE), Vec::new(), NEW);
    r.replace_rows_in = runs;
    r.episodes = episodes;
    r.sessions = sessions;
    r
}

/// The ids of the rows of both tables, sorted.
fn row_ids(conn: &Connection) -> Vec<(&'static str, i64)> {
    let mut out = Vec::new();
    for (table, _) in ROW_TABLES {
        let mut stmt = conn
            .prepare(&format!("SELECT id FROM {table} ORDER BY id"))
            .expect("ids");
        let ids: Vec<i64> = stmt
            .query_map([], |r| r.get(0))
            .expect("rows")
            .collect::<Result<_, _>>()
            .expect("id");
        out.extend(ids.into_iter().map(|id| (table, id)));
    }
    out
}

/// The delete before item 614, kept as the reference of the differential test: per run, the older rows of each table
/// that start in it, then per row of the rewrite the current rows of its key that start in the run and overlap it;
/// and since item 626, per row of the rewrite the current rows of its key that start at or after `past` and that it
/// contains. Since the correction of item 607 of 2026-12-28 (BC-3720), a current row that starts in a run and ends
/// after the end of the block's last second (`past` - 1 µs + 1 s since 2026-12-29) is deleted only when the latest end
/// of the rewrite's rows of its key (a scan of them all) is at or after its end.
fn per_run_delete(conn: &Connection, rewrite: &Rewrite, past: i64) -> usize {
    let below = i64::from(rewrite.replace_below);
    let last_second_end = past - 1 + LABEL_PERIOD_US;
    let mut deleted = 0;
    let episode_reach = |e: &EpisodeRow| {
        rewrite
            .episodes
            .iter()
            .filter(|o| (o.resource, &o.entity) == (e.resource, &e.entity))
            .map(|o| o.end.micros())
            .max()
            .unwrap_or(i64::MIN)
    };
    let session_reach = |s: &SessionRow| {
        rewrite
            .sessions
            .iter()
            .filter(|o| o.workload == s.workload)
            .map(|o| o.end.micros())
            .max()
            .unwrap_or(i64::MIN)
    };
    let contained = |table: &str, key: &str| {
        format!(
            "DELETE FROM {table} WHERE start_ts >= ?1 AND start_ts >= ?2 AND end_ts <= ?3 AND version >= ?4 AND {key}"
        )
    };
    for e in &rewrite.episodes {
        deleted += conn
            .execute(
                &contained("episode", "resource = ?5 AND entity = ?6"),
                rusqlite::params![
                    past,
                    e.start.micros(),
                    e.end.micros(),
                    below,
                    i64::from(e.resource),
                    e.entity,
                ],
            )
            .expect("contained episodes");
    }
    for s in &rewrite.sessions {
        deleted += conn
            .execute(
                &contained("workload_session", "workload = ?5"),
                rusqlite::params![
                    past,
                    s.start.micros(),
                    s.end.micros(),
                    below,
                    i64::from(s.workload),
                ],
            )
            .expect("contained sessions");
    }
    for (from, to) in &rewrite.replace_rows_in {
        let (from_us, to_us) = (from.micros(), to.micros());
        for (table, _) in ROW_TABLES {
            deleted += conn
                .execute(
                    &format!(
                        "DELETE FROM {table} WHERE end_ts > ?1 AND start_ts >= ?1 AND start_ts < ?2 \
                         AND version < ?3"
                    ),
                    (from_us, to_us, below),
                )
                .expect("older rows");
        }
        let current = |table: &str, key: &str| {
            format!(
                "DELETE FROM {table} WHERE end_ts > ?1 AND start_ts >= ?2 AND start_ts < ?3 AND start_ts < ?4 \
                 AND version >= ?5 AND {key}"
            )
        };
        for e in &rewrite.episodes {
            deleted += conn
                .execute(
                    &current(
                        "episode",
                        "resource = ?6 AND entity = ?7 AND (end_ts <= ?8 OR end_ts <= ?9)",
                    ),
                    rusqlite::params![
                        e.start.micros().max(from_us),
                        from_us,
                        to_us,
                        e.end.micros(),
                        below,
                        i64::from(e.resource),
                        e.entity,
                        last_second_end,
                        episode_reach(e),
                    ],
                )
                .expect("current episodes");
        }
        for s in &rewrite.sessions {
            deleted += conn
                .execute(
                    &current(
                        "workload_session",
                        "workload = ?6 AND (end_ts <= ?7 OR end_ts <= ?8)",
                    ),
                    rusqlite::params![
                        s.start.micros().max(from_us),
                        from_us,
                        to_us,
                        s.end.micros(),
                        below,
                        i64::from(s.workload),
                        last_second_end,
                        session_reach(s),
                    ],
                )
                .expect("current sessions");
        }
    }
    deleted
}

/// Item 614 (BC-3723): a rewrite of 720 runs (every other tick of a 4 h block, the shape of a block whose versions
/// alternate) over a store holding 3,000 episodes and 3,000 sessions that start before the block and end far in the
/// future reads each stored row that ends after the first run's start once, and deletes the rows the per-run delete
/// deleted. The per-run delete searched the end index from each run's start: 720 runs x 6 searches (one per table, and
/// one per row of the rewrite), each of them reading its table's 3,000 rows or so, about 1.3e7 reads.
#[test]
fn a_rewrite_of_many_runs_reads_each_row_once() {
    let dir = TestDir::new("relabel-delete-once");
    let mut conn = row_store(&dir);
    let block = BASE + DAY + 4 * HOUR;
    let ticks: Vec<Timestamp> = (0..4 * HOUR / STEP).map(|i| ts(block + i * STEP)).collect();
    let mask: Vec<bool> = (0..ticks.len()).map(|i| i % 2 == 0).collect();
    let runs = runs_of(&ticks, &mask, STEP);
    assert_eq!(runs.len(), 720, "one run per relabelled tick");
    let far = |mut e: EpisodeRow| {
        e.start = ts(block - HOUR);
        e.end = ts(block + 400 * DAY);
        e
    };
    let tx = conn.transaction().expect("tx");
    for i in 0..3_000 {
        labels::insert_episode(&tx, &far(episode(0, if i % 2 == 0 { OLD } else { NEW })))
            .expect("episode");
        let mut s = session(0, NEW);
        s.start = ts(block - HOUR);
        s.end = ts(block + 400 * DAY);
        labels::insert_session(&tx, &s).expect("session");
    }
    // Rows that start at relabelled seconds: an older one, and a current one that the rewrite's row overlaps.
    for (t, v) in [(block, OLD), (block + 20 * SECOND, NEW)] {
        labels::insert_episode(&tx, &episode(t, v)).expect("episode");
        labels::insert_session(&tx, &session(t, v)).expect("session");
    }
    tx.commit().expect("commit");
    let r = row_rewrite(
        runs,
        vec![
            episode(block + 40 * SECOND, NEW),
            episode(block + 80 * SECOND, NEW),
        ],
        vec![
            session(block + 40 * SECOND, NEW),
            session(block + 80 * SECOND, NEW),
        ],
    );
    let expected = {
        let tx = conn.transaction().expect("tx");
        per_run_delete(&tx, &r, block + 4 * HOUR);
        let ids = row_ids(&tx);
        tx.rollback().expect("rollback");
        ids
    };
    let done = delete_replaced_rows(&conn, &r, block + 4 * HOUR).expect("delete");
    assert_eq!(
        (done.read, done.deleted, row_ids(&conn)),
        (6_004, 4, expected),
        "each row that ends after the first run's start read once; the per-run delete's rows deleted"
    );
}

/// Item 614 (BC-3723): over random runs (in any order, some overlapping or touching) and random stored rows of every
/// version, key and length, the single search deletes exactly the rows the per-run delete deleted, and as many; item
/// 628 (BC-3746): in batches of any size, each row that ends after the first run's start read once.
#[test]
fn the_single_search_deletes_the_rows_of_the_per_run_delete() {
    let dir = TestDir::new("relabel-delete-differential");
    let mut conn = row_store(&dir);
    let block = BASE + DAY + 4 * HOUR;
    let block_end = block + 4 * HOUR;
    let entities = ["cpu:0", "gpu:0"];
    perfy_testkit::check("relabel-row-delete", 300, |rng, _| {
        // Every time on the 10 s grid of the ticks, so that rows start and end at runs' bounds and at each other's.
        let grid = |rng: &mut perfy_testkit::Rng, lo: i64, hi: i64| {
            lo + STEP * rng.range_i64(0, (hi - lo) / STEP)
        };
        let tx = conn.transaction().map_err(|e| e.to_string())?;
        let mut runs = Vec::new();
        for _ in 0..rng.range_i64(0, 12) {
            let a = grid(rng, block, block_end - STEP);
            let b = (a + STEP + grid(rng, 0, HOUR)).min(block_end);
            runs.push((ts(a), ts(b)));
        }
        let mut stored = 0;
        for _ in 0..rng.range_i64(0, 60) {
            let start = grid(rng, block - 2 * HOUR, block_end + HOUR);
            let end = start + STEP + grid(rng, 0, 30 * HOUR);
            let version = [OLD, NEW, NEW + 1][rng.below(3) as usize];
            let mut e = episode(0, version);
            (e.start, e.end) = (ts(start), ts(end));
            e.resource = rng.range_i64(1, 2) as u8;
            e.entity = entities[rng.below(2) as usize].to_owned();
            labels::insert_episode(&tx, &e).map_err(|e| e.to_string())?;
            let mut s = session(0, version);
            (s.start, s.end) = (ts(start), ts(end));
            s.workload = rng.range_i64(1, 2) as u8;
            labels::insert_session(&tx, &s).map_err(|e| e.to_string())?;
            stored += 2;
        }
        // The rewrite's rows start in a run, as `apply` requires.
        let (mut eps, mut ses) = (Vec::new(), Vec::new());
        for _ in 0..rng.range_i64(0, 6) {
            if runs.is_empty() {
                break;
            }
            let Some((a, b)) = runs.get(rng.below(runs.len() as u64) as usize).copied() else {
                break;
            };
            let start = grid(rng, a.micros(), b.micros() - STEP);
            let end = start + STEP + grid(rng, 0, 26 * HOUR);
            let mut e = episode(0, NEW);
            (e.start, e.end) = (ts(start), ts(end));
            e.resource = rng.range_i64(1, 2) as u8;
            e.entity = entities[rng.below(2) as usize].to_owned();
            eps.push(e);
            let mut s = session(0, NEW);
            (s.start, s.end) = (ts(start), ts(end));
            s.workload = rng.range_i64(1, 2) as u8;
            ses.push(s);
        }
        let r = row_rewrite(runs, eps, ses);
        tx.execute("SAVEPOINT reference", [])
            .map_err(|e| e.to_string())?;
        let reference_deleted = per_run_delete(&tx, &r, block_end);
        let reference = row_ids(&tx);
        tx.execute("ROLLBACK TO reference", [])
            .map_err(|e| e.to_string())?;
        // Item 628: batches of a few rows as well as the shipped size, so that batches end inside the rows of one end
        // (the 10 s grid makes many rows share theirs) and between rows to keep and rows to delete.
        let batch = [1, 2, 3, 7, DELETE_BATCH][rng.below(5) as usize];
        // Each row that ends after the first run's start is read once, whatever the batches.
        let first = merged_runs(&r.replace_rows_in).first().map(|(a, _)| *a);
        let mut to_read = 0usize;
        for (table, _) in ROW_TABLES {
            let n = first.map_or(Ok(0), |f| {
                tx.query_row(
                    &format!("SELECT count(*) FROM {table} WHERE end_ts > ?1"),
                    [f],
                    |row| row.get::<_, i64>(0),
                )
                .map_err(|e| e.to_string())
            })?;
            to_read += usize::try_from(n).map_err(|e| e.to_string())?;
        }
        let done = delete_replaced_rows_in_batches(&tx, &r, block_end, batch)
            .map_err(|e| e.to_string())?;
        let found = row_ids(&tx);
        tx.rollback().map_err(|e| e.to_string())?;
        if (done.deleted, done.read, &found) == (reference_deleted, to_read, &reference) {
            Ok(())
        } else {
            Err(format!(
                "{stored} rows, runs {:?}, batches of {batch}: deleted {} and read {} leaving {found:?}, the \
                 per-run delete {reference_deleted} leaving {reference:?}, {to_read} rows to read",
                r.replace_rows_in, done.deleted, done.read
            ))
        }
    });
}

/// Item 628 (BC-3746): a rewrite whose run holds 15,000 rows to replace (10,000 older episodes and 5,000 older
/// sessions, half of each sharing one end so that a batch ends inside them) and 1,000 current episodes that it keeps
/// deletes the 15,000 in batches: it reads each of the 16,000 rows once and holds at most one batch of ids at a time.
/// Collecting every id before the first delete held 10,000 at once.
#[test]
fn the_rows_to_replace_are_deleted_in_batches() {
    let dir = TestDir::new("relabel-delete-batches");
    let mut conn = row_store(&dir);
    let block = BASE + DAY + 4 * HOUR;
    let end = |i: i64| ts(block + if i % 2 == 0 { HOUR } else { HOUR + i * SECOND });
    let tx = conn.transaction().expect("tx");
    for i in 0..10_000 {
        let mut e = episode(block, OLD);
        e.end = end(i);
        labels::insert_episode(&tx, &e).expect("episode");
    }
    for i in 0..5_000 {
        let mut s = session(block, OLD);
        s.end = end(i);
        labels::insert_session(&tx, &s).expect("session");
    }
    // Current rows that no row of the rewrite overlaps, ending after the older ones: kept.
    for _ in 0..1_000 {
        let mut e = episode(block, NEW);
        e.end = ts(block + 2 * DAY);
        labels::insert_episode(&tx, &e).expect("episode");
    }
    tx.commit().expect("commit");
    let r = row_rewrite(vec![(ts(block), ts(block + STEP))], Vec::new(), Vec::new());
    let done = delete_replaced_rows(&conn, &r, block + 4 * HOUR).expect("delete");
    assert_eq!(
        (
            done.deleted,
            done.read,
            done.most_held,
            row_ids(&conn).len()
        ),
        (15_000, 16_000, DELETE_BATCH, 1_000),
        "the older rows deleted, each row read once, one batch of ids held at most"
    );
}

/// Item 628's review (BC-3746): an `episode_end` index whose entries of ids 5 and 8 are swapped in the file (a damage
/// that `quick_check` accepts) ends the batched delete with SQLITE_CORRUPT. Before the check that each row read comes
/// after the last one, its batches of 4 rows read ids 1-4, then 8, 6, 7, 5, and every later batch sought the rows
/// that end after the 5th, landed on the misplaced 8th again and read the same 4 rows, without end: none of them starts
/// in the run, so none was deleted.
#[test]
fn a_damaged_end_index_ends_the_delete() {
    let dir = TestDir::new("relabel-damaged-end-index");
    let block = BASE + DAY + 4 * HOUR;
    let end = |id: i64| block + id * SECOND;
    {
        let mut conn = row_store(&dir);
        let tx = conn.transaction().expect("tx");
        // Ids 1 to 40, ending one second apart after the run's start; all start before the run, so all are kept.
        for id in 1..=40 {
            let mut e = episode(block - HOUR, NEW);
            e.end = ts(end(id));
            labels::insert_episode(&tx, &e).expect("episode");
        }
        tx.commit().expect("commit");
    }
    let path = dir.join("perfy.db");
    let wal = std::fs::metadata(dir.join("perfy.db-wal")).map_or(0, |m| m.len());
    assert_eq!(
        wal, 0,
        "the last connection checkpointed the log into the file"
    );
    let mut file = std::fs::read(&path).expect("read the file");
    // An index record (end_ts, rowid): header of 3 bytes (its size, an 8-byte integer, a 1-byte integer), the end,
    // the id.
    let record = |id: i64| {
        let mut r = vec![3u8, 6, 1];
        r.extend_from_slice(&end(id).to_be_bytes());
        r.push(u8::try_from(id).expect("small id"));
        r
    };
    let at = |file: &[u8], id: i64| {
        let r = record(id);
        let found: Vec<usize> = file
            .windows(r.len())
            .enumerate()
            .filter(|(_, w)| *w == r.as_slice())
            .map(|(i, _)| i)
            .collect();
        assert_eq!(
            found.len(),
            1,
            "the index record of id {id} once in the file"
        );
        found[0]
    };
    let (a, b) = (at(&file, 5), at(&file, 8));
    let len = record(5).len();
    let (ra, rb) = (record(5), record(8));
    file[a..a + len].copy_from_slice(&rb);
    file[b..b + len].copy_from_slice(&ra);
    std::fs::write(&path, &file).expect("write the file");
    let conn = row_store(&dir);
    let check: String = conn
        .query_row("PRAGMA quick_check", [], |r| r.get(0))
        .expect("quick check");
    let r = row_rewrite(vec![(ts(block), ts(block + STEP))], Vec::new(), Vec::new());
    let outcome = delete_replaced_rows_in_batches(&conn, &r, block + 4 * HOUR, 4)
        .map_err(|e| e.sqlite_error_code());
    assert_eq!(
        (check.as_str(), outcome),
        ("ok", Err(Some(rusqlite::ErrorCode::DatabaseCorrupt))),
        "a damage quick_check accepts; the delete ends with a corruption error"
    );
}

/// Item 633 (BC-3745): the relabel's delete of the kept marks of blocks that are gone (`delete_stale_kept_marks`)
/// tests each `job_state` name by its prefix after its length, which the record header gives: a name of 9 MiB (only a
/// damaged or crafted file holds one; nothing limits the length of a TEXT) is left unread under a SQLite heap limit
/// of 8 MiB, where `substr` loaded it whole. The mark of a block that is gone is deleted, the mark of a block that
/// is there stays, and so does the long name. In a process of its own, as the heap limit is the process's.
#[test]
fn a_long_job_state_name_is_not_read_by_the_delete_of_the_kept_marks() {
    use crate::inventory::tests::fresh;
    const NAME: &str =
        "relabel::tests::a_long_job_state_name_is_not_read_by_the_delete_of_the_kept_marks";
    if !fresh::is_child(NAME) {
        return fresh::run(NAME);
    }
    let dir = TestDir::new("relabel-long-mark-name");
    let (w, _) = fixture(dir.path(), StagePolicy::default());
    no_flush(&w);
    drop(w);
    let (kept, gone, long) = (
        kept_key(ts(BASE), 5),
        kept_key(ts(BASE + HOUR), 7),
        format!("{KEPT_PREFIX}long"),
    );
    {
        let conn = row_store(&dir);
        conn.execute(
            "INSERT INTO raw_ticks (sample_group, block_start, tick_count, data) VALUES (1, ?1, 5, zeroblob(5))",
            [BASE],
        )
        .expect("block");
        for (name, until) in [(&kept, 1), (&gone, 2), (&long, 3)] {
            conn.execute(
                "INSERT INTO job_state (name, done_until) VALUES (?1, ?2)",
                (name, until),
            )
            .expect("mark");
        }
    }
    crate::testutil::oversize(
        &dir.join("perfy.db"),
        &format!(
            "UPDATE job_state SET name = '{long}' || printf('%.*c', ?1, 'x') WHERE name = '{long}'"
        ),
        9 * 1024 * 1024,
    );
    let conn = row_store(&dir);
    let limit = crate::testutil::heap_limit(&conn, 8 * 1024 * 1024);
    let deleted = delete_stale_kept_marks(&conn, GroupId(1)).map_err(|e| e.to_string());
    let left: Vec<i64> = conn
        .prepare(
            "SELECT done_until FROM job_state WHERE done_until IN (1, 2, 3) AND CASE WHEN octet_length(name) > 100 \
             THEN 1 ELSE name LIKE 'relabel/kept/%' END ORDER BY done_until",
        )
        .expect("marks")
        .query_map([], |r| r.get(0))
        .expect("query")
        .collect::<Result<_, _>>()
        .expect("rows");
    assert_eq!((limit, deleted, left), (8 * 1024 * 1024, Ok(1), vec![1, 3]));
}

/// Review 633-correctness-2 (BC-3745): the delete of the stale kept marks builds each block's mark only from an
/// integer start and tick count: a ticks row of the group with a TEXT of 9 MiB in its tick count (only a damaged or
/// crafted file holds one; STRICT checks the types on write only) is not read under a SQLite heap limit of 8 MiB,
/// where the concatenation loaded it whole, once per mark compared, and failed every relabel of the group. The mark of
/// a block that is gone is deleted, the mark of a block that is there stays. In a process of its own, as the heap
/// limit is the process's.
#[test]
fn a_text_tick_count_is_not_read_by_the_delete_of_the_kept_marks() {
    use crate::inventory::tests::fresh;
    const NAME: &str =
        "relabel::tests::a_text_tick_count_is_not_read_by_the_delete_of_the_kept_marks";
    if !fresh::is_child(NAME) {
        return fresh::run(NAME);
    }
    let dir = TestDir::new("relabel-text-tick-count");
    let (w, _) = fixture(dir.path(), StagePolicy::default());
    no_flush(&w);
    drop(w);
    let (kept, gone) = (kept_key(ts(BASE), 5), kept_key(ts(BASE + 2 * HOUR), 7));
    {
        let conn = row_store(&dir);
        for start in [BASE, BASE + HOUR] {
            conn.execute(
                "INSERT INTO raw_ticks (sample_group, block_start, tick_count, data) VALUES (1, ?1, 5, zeroblob(5))",
                [start],
            )
            .expect("block");
        }
        for (name, until) in [(&kept, 101), (&gone, 102)] {
            conn.execute(
                "INSERT INTO job_state (name, done_until) VALUES (?1, ?2)",
                (name, until),
            )
            .expect("mark");
        }
    }
    let changed = crate::testutil::loosened(
        &dir.join("perfy.db"),
        "raw_ticks",
        ("tick_count INTEGER", "tick_count INTEGER"),
        &format!(
            "UPDATE raw_ticks SET tick_count = printf('%.*c', 9437184, 'x') WHERE block_start = {}",
            BASE + HOUR
        ),
    );
    let conn = row_store(&dir);
    let limit = crate::testutil::heap_limit(&conn, 8 * 1024 * 1024);
    let deleted = delete_stale_kept_marks(&conn, GroupId(1)).map_err(|e| e.to_string());
    let left: Vec<i64> = conn
        .prepare(
            "SELECT done_until FROM job_state WHERE done_until IN (101, 102) ORDER BY done_until",
        )
        .expect("marks")
        .query_map([], |r| r.get(0))
        .expect("query")
        .collect::<Result<_, _>>()
        .expect("rows");
    assert_eq!(
        (limit, changed, deleted, left),
        (8 * 1024 * 1024, 1, Ok(1), vec![101])
    );
}

/// Review 633-correctness-2 (BC-3745): the pending blocks leave out a ticks row of the label group whose tick count
/// is not an integer (a REAL, from a flipped serial type; STRICT checks the types on write only), where
/// `get::<i64>` refused it and failed the whole read, and with it the relabel worker's pass. The other blocks stay.
#[test]
fn the_pending_blocks_leave_out_a_block_whose_tick_count_is_not_an_integer() {
    let dir = TestDir::new("relabel-pending-real-count");
    drop(store(&dir));
    let changed = crate::testutil::loosened(
        &dir.join("perfy.db"),
        "raw_ticks",
        ("tick_count INTEGER", "tick_count INTEGER"),
        &format!(
            "UPDATE raw_ticks SET tick_count = tick_count + 0.5 WHERE sample_group = {} AND block_start = {BASE}",
            LABEL_GROUP_ID.0
        ),
    );
    let (w, _, labels) = resumed(&dir);
    let read = pending_blocks(w.connection(), &labels, NEW)
        .map(|b| {
            b.iter()
                .map(|b| (b.start.micros() - BASE) / HOUR)
                .collect::<Vec<_>>()
        })
        .map_err(|e| e.to_string());
    assert_eq!((changed, read), (1, Ok(vec![32, 28, 24])));
}

/// Item 628 (BC-3745): an episode whose entity is longer than `MAX_TEXT` (here 9 MiB, which only a damaged or crafted
/// file holds: the writer refuses it) is refused by its length, unread, by the three reads of the entity, under a
/// SQLite heap limit of 8 MiB: the episodes read reports it as a row that does not decode and reads the other; the
/// restart rule's read leaves it out; the relabel's delete keeps it (no row of a rewrite has its key) and deletes the
/// older episode of its run. Each of these reads failed for lack of memory when it read the entity whole, and so did
/// the history profile (item 628's review), which summed `length(CAST(entity AS BLOB))`.
#[test]
fn an_oversized_entity_is_refused_without_being_read() {
    use crate::inventory::tests::fresh;
    const NAME: &str = "relabel::tests::an_oversized_entity_is_refused_without_being_read";
    if !fresh::is_child(NAME) {
        return fresh::run(NAME);
    }
    let dir = TestDir::new("relabel-oversized-entity");
    let block = BASE + DAY + 4 * HOUR;
    {
        let conn = row_store(&dir);
        labels::insert_episode(&conn, &episode(block, OLD)).expect("older episode");
        labels::insert_episode(&conn, &episode(block, NEW)).expect("current episode");
    }
    crate::testutil::oversize(
        &dir.join("perfy.db"),
        "UPDATE episode SET entity = printf('%.*c', ?1, 'x') WHERE version = 6",
        9 * 1024 * 1024,
    );
    let conn = row_store(&dir);
    let limit = crate::testutil::heap_limit(&conn, 8 * 1024 * 1024);
    let (from, to) = (ts(block - HOUR), ts(block + HOUR));
    let episodes = labels::episodes(&conn, from, to)
        .map(|r| (r.rows.len(), r.corrupt.len()))
        .map_err(|e| e.to_string());
    let spans = row_spans(&conn, from, to)
        .map(|s| s.len())
        .map_err(|e| e.to_string());
    let mut current = episode(block, NEW);
    current.end = ts(block + 2 * HOUR);
    let r = row_rewrite(
        vec![(ts(block), ts(block + STEP))],
        vec![current],
        Vec::new(),
    );
    let deleted = delete_replaced_rows(&conn, &r, block + 4 * HOUR)
        .map(|d| d.deleted)
        .map_err(|e| e.to_string());
    let left: i64 = conn
        .query_row("SELECT count(*) FROM episode WHERE version = 6", [], |r| {
            r.get(0)
        })
        .expect("left");
    // Item 628's review (BC-3745): the history profile sums the entity's length without reading it.
    let profile = crate::stats::history_profile(&conn, ts(block))
        .map(|_| ())
        .map_err(|e| e.to_string());
    assert_eq!(
        (limit, episodes, spans, deleted, left, profile),
        (8 * 1024 * 1024, Ok((1, 1)), Ok(1), Ok(1), 1, Ok(())),
        "the heap limit set; the oversized row refused by each read, the other read; the older episode deleted; \
         its length summed unread"
    );
}

/// Item 626 (BC-3721): a rewrite whose episode and session run from its block to 2 h past it replaces the rows of the
/// same key past the block that they contain, at the current version (a later block's live rows begun after a restart
/// that the replay did not see, stored twice before the fix); it keeps a row past the block that runs on after the
/// rewrite's row, one of an older version, one of another key, and one that starts in the block outside its runs.
#[test]
fn a_current_row_past_the_block_that_a_rewritten_row_contains_is_replaced() {
    let dir = TestDir::new("relabel-delete-contained");
    let mut conn = row_store(&dir);
    let block = BASE + DAY + 4 * HOUR;
    let past = block + 4 * HOUR;
    let span = |start: i64, end: i64, version: u32, key: u8| {
        let mut e = episode(0, version);
        (e.start, e.end, e.resource) = (ts(start), ts(end), key);
        let mut s = session(0, version);
        (s.start, s.end, s.workload) = (ts(start), ts(end), key);
        (e, s)
    };
    let cases = [
        (
            "contained, current",
            span(past + 60 * SECOND, past + HOUR, NEW, 1),
        ),
        (
            "contained, later version",
            span(past, past + 2 * HOUR, NEW + 1, 1),
        ),
        (
            "runs on after it",
            span(past + HOUR, past + 3 * HOUR, NEW, 1),
        ),
        (
            "older version",
            span(past + 60 * SECOND, past + HOUR, OLD, 1),
        ),
        ("another key", span(past + 60 * SECOND, past + HOUR, NEW, 2)),
        (
            "in the block, outside its runs",
            span(block + 2 * HOUR, block + 3 * HOUR, NEW, 1),
        ),
    ];
    let tx = conn.transaction().expect("tx");
    for (_, (e, s)) in &cases {
        labels::insert_episode(&tx, e).expect("episode");
        labels::insert_session(&tx, s).expect("session");
    }
    tx.commit().expect("commit");
    let (e, s) = span(block, past + 2 * HOUR, NEW, 1);
    let r = row_rewrite(vec![(ts(block), ts(block + HOUR))], vec![e], vec![s]);
    let done = delete_replaced_rows(&conn, &r, past).expect("delete");
    let left: Vec<(i64, i64, u32, u8)> = {
        let mut st = conn
            .prepare("SELECT start_ts, end_ts, version, resource FROM episode")
            .expect("episodes");
        st.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))
            .expect("rows")
            .collect::<Result<_, _>>()
            .expect("episode")
    };
    let kept: Vec<&str> = cases
        .iter()
        .filter(|(_, (e, _))| {
            left.contains(&(e.start.micros(), e.end.micros(), e.version, e.resource))
        })
        .map(|(c, _)| *c)
        .collect();
    let sessions: i64 = conn
        .query_row("SELECT count(*) FROM workload_session", [], |r| r.get(0))
        .expect("sessions");
    assert_eq!(
        (done.deleted, kept, sessions),
        (
            4,
            vec![
                "runs on after it",
                "older version",
                "another key",
                "in the block, outside its runs"
            ],
            4
        ),
        "(rows deleted, episodes kept, sessions kept)"
    );
}

/// Item 607, corrected 2026-12-28 (BC-3720): in a 20:00 block relabelled with unknown versions, a live episode and
/// session of the current version that start at 23:30, in the block's run, and run on to 00:40 of the next day (a
/// current block, never relabelled) stay when the rewrite's rows of their key end at 23:58: the replay's later row of
/// that key starts past the block and is not inserted, so deleting the live rows left 23:58 to 00:40 in no row (42
/// minutes, 40 of them in the next block, whose labels still show the limit). A live row of the same span is replaced
/// when a rewrite's row of its key reaches its end, and a live row that ends in the block, at its last tick + 1 µs or
/// at its last tick + 1 s (the end of its last second: a row open at the stop that ends the block's data, none of its
/// seconds past the block), on the overlap alone (item 607's rule). Before the correction of 2026-12-29, the row that
/// ends at the last tick + 1 s was kept beside the shorter rewritten row (its overlap stored twice); one that ends
/// 1 µs later stays.
#[test]
fn a_current_row_that_runs_on_past_the_block_and_the_rewritten_row_stays() {
    let dir = TestDir::new("relabel-delete-runs-on");
    let mut conn = row_store(&dir);
    let block = BASE + DAY + 20 * HOUR;
    let past = block + 4 * HOUR - STEP + 1;
    let at = |h: i64, m: i64| block + (h - 20) * HOUR + m * 60 * SECOND;
    let span = |start: i64, end: i64, key: u8| {
        let mut e = episode(0, NEW);
        (e.start, e.end, e.resource) = (ts(start), ts(end), key);
        let mut s = session(0, NEW);
        (s.start, s.end, s.workload) = (ts(start), ts(end), key);
        (e, s)
    };
    // (case, live row, rewrite's row of the same key)
    let cases = [
        (
            "runs on past the block and the rewritten row",
            span(at(23, 30), at(24, 40), 1),
            span(at(23, 30), at(23, 58), 1),
        ),
        (
            "runs on past the block, reached by the rewritten row",
            span(at(23, 30), at(24, 40), 2),
            span(at(23, 30), at(24, 50), 2),
        ),
        (
            "ends in the block",
            span(at(23, 30), at(23, 50), 3),
            span(at(23, 30), at(23, 40), 3),
        ),
        (
            "ends at the block's last tick + 1 us",
            span(at(23, 30), past, 4),
            span(at(23, 30), at(23, 40), 4),
        ),
        (
            "ends at the block's last tick + 1 s, the end of its last second",
            span(at(23, 30), past - 1 + SECOND, 5),
            span(at(23, 30), at(23, 40), 5),
        ),
        (
            "ends 1 us after the end of the block's last second",
            span(at(23, 30), past + SECOND, 6),
            span(at(23, 30), at(23, 40), 6),
        ),
    ];
    let tx = conn.transaction().expect("tx");
    for (_, (e, s), _) in &cases {
        labels::insert_episode(&tx, e).expect("episode");
        labels::insert_session(&tx, s).expect("session");
    }
    tx.commit().expect("commit");
    let (eps, ses): (Vec<EpisodeRow>, Vec<SessionRow>) = cases
        .iter()
        .map(|(_, _, rewritten)| rewritten.clone())
        .unzip();
    let r = row_rewrite(vec![(ts(block), ts(past))], eps, ses);
    let done = delete_replaced_rows(&conn, &r, past).expect("delete");
    let kept = |table: &str, key: &str| -> Vec<i64> {
        let mut st = conn
            .prepare(&format!("SELECT {key} FROM {table} ORDER BY {key}"))
            .expect("rows");
        st.query_map([], |r| r.get(0))
            .expect("rows")
            .collect::<Result<_, _>>()
            .expect("key")
    };
    assert_eq!(
        (
            done.deleted,
            kept("episode", "resource"),
            kept("workload_session", "workload")
        ),
        (8, vec![1, 6], vec![1, 6]),
        "(rows deleted, keys of the episodes kept, keys of the sessions kept)"
    );
}

/// Item 614 (BC-3723): `apply` checks that each row of the rewrite starts in a run by a binary search over the runs
/// joined where they overlap: a row in the second of two overlapping runs given out of order is accepted, one in the
/// gap between two runs is refused.
#[test]
fn the_runs_are_searched_in_any_order_and_overlap() {
    let runs = merged_runs(&[
        (ts(BASE + 100), ts(BASE + 200)),
        (ts(BASE + 10), ts(BASE + 50)),
        (ts(BASE + 40), ts(BASE + 60)),
        (ts(BASE + 200), ts(BASE + 210)),
    ]);
    let found: Vec<bool> = [9, 10, 45, 59, 60, 99, 100, 205, 210]
        .iter()
        .map(|t| in_runs(&runs, BASE + t))
        .collect();
    assert_eq!(
        (runs, found),
        (
            vec![(BASE + 10, BASE + 60), (BASE + 100, BASE + 210)],
            vec![false, true, true, true, false, false, true, true, false],
        )
    );
}

/// N3R-F11 (BC-66): the counts of a block are plain columns outside the blobs' CRC. Chunks that claim `i64::MAX`
/// valid samples count at most their block's ticks, so the counts do not change; with `i64::MAX` ticks as well, the
/// sums saturate instead of panicking (overflow checks are on in release builds).
#[test]
fn stored_counts_near_the_limit_neither_overflow_nor_inflate_the_counts() {
    let dir = TestDir::new("relabel-counts-limit");
    let (w, _, labels) = store(&dir);
    let counts = || {
        version_counts(
            w.connection(),
            None,
            &labels,
            ts(BASE),
            ts(BASE + 2 * DAY),
            NEW,
        )
    };
    let before = counts().expect("counts");
    w.connection()
        .execute("UPDATE raw_chunk SET valid_count = ?1", [i64::MAX])
        .expect("corrupt");
    assert_eq!(
        counts().expect("counts"),
        before,
        "valid counts above the ticks"
    );
    w.connection()
        .execute(
            "UPDATE raw_ticks SET tick_count = ?1 WHERE sample_group = 10",
            [i64::MAX],
        )
        .expect("corrupt");
    assert_eq!(
        counts().ok().map(|c| c.older),
        Some(u64::MAX),
        "four older blocks of i64::MAX ticks"
    );
}

/// N3R-F17: a run of masked ticks ends at a gap longer than the group's period, so it never spans the gap.
#[test]
fn runs_end_at_a_gap_between_ticks() {
    let at = |s: i64| ts(BASE + s * SECOND);
    let ticks: Vec<Timestamp> = [0, 10, 20, 3620, 3630, 3640]
        .iter()
        .map(|s| at(*s))
        .collect();
    let after = |s: i64| ts(BASE + s * SECOND + 1);
    assert_eq!(
        runs_of(&ticks, &[true; 6], STEP),
        [(at(0), after(20)), (at(3620), after(3640))]
    );
}

/// N3R-F18: on a rolled-up day one of whose sealed rows was moved to quarantine after the daily job, the rows left all
/// decode, but the rollups would lose that row's seconds: the relabel keeps the day's stored label and numeric
/// rollups.
#[test]
fn a_day_with_a_quarantined_row_keeps_its_rollups() {
    let dir = TestDir::new("relabel-rollups-quarantined");
    let (mut w, series, labels) = store(&dir);
    let extra = w
        .register_series(&desc("label.headroom", 0.001), LABELS, ts(BASE))
        .expect("series");
    w.connection()
        .execute(
            "INSERT INTO raw_chunk (series, block_start, valid_count, min_value, max_value, data) \
             VALUES (?1, ?2, 1, 0, 0, x'5046020001')",
            (i64::from(extra.0), BASE),
        )
        .expect("a chunk that does not decode");
    let id: i64 = w
        .connection()
        .query_row(
            "SELECT id FROM raw_chunk WHERE series = ?1 AND block_start = ?2",
            (i64::from(extra.0), BASE),
            |r| r.get(0),
        )
        .expect("chunk id");
    let moved = crate::quarantine::move_row(
        w.connection(),
        &crate::quarantine::CorruptRow {
            origin: crate::quarantine::Origin::RawChunk,
            id,
            ts: ts(BASE),
            reason: "test".to_owned(),
        },
    )
    .expect("quarantine");
    assert!(moved.is_some());
    let blobs = |w: &Writer| -> Vec<Vec<u8>> {
        let mut st = w
            .connection()
            .prepare("SELECT data FROM label_rollup WHERE day = ?1 ORDER BY level")
            .expect("prepare");
        st.query_map([BASE], |r| r.get(0))
            .expect("query")
            .collect::<Result<_, _>>()
            .expect("rows")
    };
    let before = blobs(&w);
    let r = rewrite(&w, &labels, &series, BASE);
    let done = w.relabel_block(&r).expect("relabel");
    assert!(
        matches!(
            done,
            Applied::Done {
                label_rollup: false,
                numeric_rollups: false,
                rollups_kept: true,
                ..
            }
        ),
        "{done:?}"
    );
    assert_eq!(blobs(&w), before, "the stored label rollups kept");
}

/// A SQLite failure of `code`.
fn sqlite(code: std::ffi::c_int) -> rusqlite::Error {
    rusqlite::Error::SqliteFailure(rusqlite::ffi::Error::new(code), None)
}

/// Every way the relabel's errors wrap a SQLite error of `code`.
fn wrappings(code: std::ffi::c_int) -> Vec<RelabelError> {
    use crate::db::DbError;
    vec![
        RelabelError::Sqlite(sqlite(code)),
        RelabelError::Catalogue(CatalogueError::Db(DbError::Sqlite(sqlite(code)))),
        RelabelError::Read(ReadError::Sqlite(sqlite(code))),
        RelabelError::Job(JobError::Sqlite(sqlite(code))),
        RelabelError::Job(JobError::Read(ReadError::Sqlite(sqlite(code)))),
        RelabelError::Job(JobError::Rollup(crate::rollup::StoreError::Sqlite(sqlite(
            code,
        )))),
        RelabelError::Job(JobError::Catalogue(CatalogueError::Db(DbError::Sqlite(
            sqlite(code),
        )))),
    ]
}

/// BC-2987 (item 301 review F4): SQLITE_FULL is a full disk however the relabel's error wraps it, the INSERT of the
/// day's rollups written again (`JobError::Rollup`) included, so the block waits for space instead of counting a
/// refusal (three of which keep its older labels); another error is not.
#[test]
fn a_full_disk_is_told_through_every_wrapping() {
    for e in wrappings(rusqlite::ffi::SQLITE_FULL) {
        assert!(e.is_disk_full(), "{e:?}");
    }
    for e in wrappings(rusqlite::ffi::SQLITE_IOERR) {
        assert!(!e.is_disk_full(), "{e:?}");
    }
    for e in [
        RelabelError::Corrupt("ticks".to_owned()),
        RelabelError::Invalid("a chunk of another length"),
        RelabelError::Read(ReadError::UnknownSeries(SeriesId(7))),
    ] {
        assert!(!e.is_disk_full(), "{e:?}");
    }
}

/// Item 607's review (BC-3721): the relabel's restart rule reads the stored episodes and sessions that overlap its
/// range, with a key that is equal exactly for rows of one workload (sessions) or of one resource and entity
/// (episodes). A row that ends at or before the range's start, or starts at or after its end, is not read.
#[test]
fn the_row_spans_are_the_rows_that_overlap_the_range_with_their_keys() {
    let dir = TestDir::new("relabel-row-spans");
    let conn = row_store(&dir);
    let gpu = |e: EpisodeRow| EpisodeRow {
        entity: "gpu:0".to_owned(),
        ..e
    };
    for e in [
        episode(BASE, NEW),
        episode(BASE + HOUR, OLD),
        gpu(episode(BASE + HOUR, NEW)),
        episode(BASE + 3 * HOUR, NEW),
    ] {
        labels::insert_episode(&conn, &e).expect("episode");
    }
    for s in [
        session(BASE + HOUR, NEW),
        SessionRow {
            workload: 2,
            ..session(BASE + HOUR, NEW)
        },
        session(BASE + 2 * HOUR, OLD),
    ] {
        labels::insert_session(&conn, &s).expect("session");
    }
    // The episode of BASE ends at BASE + 600 s, the range's start: not read; the one of BASE + 3 h starts at its end.
    let spans = row_spans(&conn, ts(BASE + 600 * SECOND), ts(BASE + 3 * HOUR)).expect("spans");
    let found: Vec<(bool, i64)> = spans
        .iter()
        .map(|r| (r.session, (r.start.micros() - BASE) / HOUR))
        .collect();
    let key = |session: bool, hour: i64| {
        spans
            .iter()
            .filter(|r| r.session == session && (r.start.micros() - BASE) / HOUR == hour)
            .map(|r| r.key)
            .collect::<Vec<_>>()
    };
    let (episodes_1h, sessions_1h) = (key(false, 1), key(true, 1));
    assert_eq!(
        (
            found,
            episodes_1h.len() == 2 && episodes_1h.first() != episodes_1h.last(),
            sessions_1h.len() == 2 && sessions_1h.first() != sessions_1h.last(),
            key(true, 2)
                .first()
                .is_some_and(|k| sessions_1h.contains(k)),
        ),
        (
            vec![(false, 1), (false, 1), (true, 1), (true, 1), (true, 2)],
            true,
            true,
            true
        )
    );
}

/// Item 607's review (BC-3721, memory bound): the restart rule holds at most [`ROW_SPANS_MAX`] rows of each table,
/// those that end first, whatever the store holds.
#[test]
fn the_row_spans_keep_at_most_their_bound_per_table() {
    let dir = TestDir::new("relabel-row-spans-bound");
    let conn = row_store(&dir);
    let tx = rusqlite::Transaction::new_unchecked(&conn, rusqlite::TransactionBehavior::Immediate)
        .expect("tx");
    let n = i64::try_from(ROW_SPANS_MAX).expect("bound") + 1;
    {
        let mut insert = tx
            .prepare(
                "INSERT INTO workload_session (workload, start_ts, end_ts, seconds, version, summary) \
                 VALUES (1, ?1, ?2, 60, 20, X'')",
            )
            .expect("prepare");
        for i in (0..n).rev() {
            insert
                .execute((BASE, BASE + (i + 1) * SECOND))
                .expect("session");
        }
    }
    tx.commit().expect("commit");
    let spans = row_spans(&conn, ts(BASE), ts(BASE + DAY)).expect("spans");
    assert_eq!(
        (spans.len(), spans.iter().map(|r| r.end).max()),
        (ROW_SPANS_MAX, Some(ts(BASE + (n - 1) * SECOND)))
    );
}

/// The search of [`row_spans`] uses each table's end index (N3R-F06): each row that ends after the range's start is
/// read once, never the whole table, which is kept forever.
#[test]
fn the_row_spans_search_the_end_index() {
    let dir = TestDir::new("relabel-row-spans-plan");
    let conn = row_store(&dir);
    for ((table, key), index) in ROW_TABLES
        .into_iter()
        .zip(["episode_end", "workload_session_end"])
    {
        let sql = format!("EXPLAIN QUERY PLAN {}", row_spans_sql(table, key));
        let mut stmt = conn.prepare(&sql).expect("plan");
        let plan: Vec<String> = stmt
            .query_map((ts(BASE).micros(), ts(BASE + DAY).micros(), 10), |r| {
                r.get::<_, String>(3)
            })
            .expect("rows")
            .collect::<Result<_, _>>()
            .expect("detail");
        assert_eq!(
            plan,
            [format!("SEARCH {table} USING INDEX {index} (end_ts>?)")],
            "{sql}"
        );
    }
}
