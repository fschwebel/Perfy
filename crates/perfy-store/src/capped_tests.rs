//! Item 518 (BC-3327): the reads of the store's blobs refuse a blob longer than its kind's cap without reading it, and
//! read the other rows. Each test runs alone in a process of its own (`inventory::tests::fresh`), under a SQLite heap
//! limit smaller than the blobs it makes too long: a read that took such a blob whole fails for lack of memory (each
//! test was run once with the caps lifted, and every read it makes failed so).

use crate::chunk::{self, ChunkSample};
use crate::db::{self, Access};
use crate::inventory::tests::fresh;
use crate::label_rollup::{self, LABEL_ROLLUP_KEY, LabelBucket, LabelRollup};
use crate::labels::{
    self,
    tests::{episode, session},
};
use crate::migrate::{self, Blob, Budget, Cursor};
use crate::open_block::Columns;
use crate::quarantine::{CorruptRow, Origin};
use crate::reader::read_series;
use crate::rollup::{self, Level, RollupParams};
use crate::seal::{encode_block, insert_block};
use crate::testutil::{BASE, DAY, HOUR, SECOND, fixture, heap_limit, no_flush, oversize, ts};
use crate::ticks;
use crate::writer::StagePolicy;
use perfy_model::frame::{GroupId, SampleFlags};
use perfy_model::identity::SeriesId;
use perfy_model::units::Resolution;
use perfy_testkit::TestDir;
use rusqlite::Connection;
use std::collections::BTreeMap;

const G1: GroupId = GroupId(1);
/// Below every blob the tests make too long (the ticks cap is 8 478 744 bytes), above what the other reads need.
const LIMIT: i64 = 8 * 1024 * 1024;

/// A row reported as corrupt: its origin, its start in hours from `BASE` and the reason.
fn reported(rows: &[CorruptRow]) -> Vec<(Origin, i64, String)> {
    rows.iter()
        .map(|r| (r.origin, (r.ts.micros() - BASE) / HOUR, r.reason.clone()))
        .collect()
}

/// The points of `series` over the two days of the fixture and the rows the read reported, or its error.
type Read = Result<(usize, Vec<(Origin, i64, String)>), String>;

fn read(conn: &Connection, series: SeriesId) -> Read {
    read_series(conn, None, series, ts(BASE), ts(BASE + 2 * DAY))
        .map(|read| (read.points.len(), reported(&read.corrupt)))
        .map_err(|e| e.to_string())
}

/// Four sealed 4 h blocks of group 1 (00:00 and 04:00 of two days), one tick a minute; then the ticks row of the
/// first block and the chunk of the first series in the third block one byte longer than their caps. Returns the
/// first two series.
fn oversized_store(dir: &TestDir) -> (SeriesId, SeriesId) {
    let (w, series) = fixture(dir.path(), StagePolicy::default());
    no_flush(&w);
    let ids = series[&G1].clone();
    for start in [BASE, BASE + 4 * HOUR, BASE + DAY, BASE + DAY + 4 * HOUR] {
        let ticks: Vec<_> = (0..240).map(|i| ts(start + i * 60 * SECOND)).collect();
        let columns: Columns = ids
            .iter()
            .map(|s| {
                let sample = ChunkSample {
                    value: Some(i64::from(s.0)),
                    flags: SampleFlags::NONE,
                };
                (*s, vec![sample; ticks.len()])
            })
            .collect();
        let block = encode_block(G1, ts(start), &ticks, &columns).expect("block");
        insert_block(w.connection(), &block).expect("insert");
    }
    drop(w);
    let path = dir.join("perfy.db");
    oversize(
        &path,
        &format!(
            "UPDATE raw_ticks SET data = zeroblob(?1) WHERE sample_group = 1 AND block_start = {BASE}"
        ),
        ticks::MAX_BLOB + 1,
    );
    oversize(
        &path,
        &format!(
            "UPDATE raw_chunk SET data = zeroblob(?1) WHERE series = {} AND block_start = {}",
            ids[0].0,
            BASE + DAY
        ),
        chunk::MAX_BLOB + 1,
    );
    (ids[0], ids[1])
}

/// Under a heap limit below both blobs, the raw reads skip the two rows and report them with the cap as their reason,
/// and read every other block: the reader (the first series loses the first and the third block, the second series
/// the first), the format statistics (two undecodable rows), the compaction (both days left as they are), the
/// migration's plan (two rows of no version). The blob rewrite of the migration moves both rows to quarantine without
/// copying their blobs (an empty blob, the cap in the reason), after which the reader reads the third block's samples
/// of the first series as missing, and reports nothing. The reader failed for lack of memory when it read the blobs
/// whole, and so did the move to quarantine when it copied them.
#[test]
fn oversized_raw_rows_are_refused_without_being_read() {
    const NAME: &str = "capped::read_tests::oversized_raw_rows_are_refused_without_being_read";
    if !fresh::is_child(NAME) {
        return fresh::run(NAME);
    }
    let dir = TestDir::new("capped-raw");
    let (s0, s1) = oversized_store(&dir);
    let conn = db::open(&dir.join("perfy.db"), Access::ReadWrite).expect("open");
    let limit = heap_limit(&conn, LIMIT);
    let reads = (read(&conn, s0), read(&conn, s1));
    let undecodable = crate::format_stats::format_stats(&conn)
        .map(|s| s.undecodable)
        .map_err(|e| e.to_string());
    let compacted = crate::compact::compact_days(&conn, ts(BASE + 2 * DAY), ts(BASE))
        .map(|r| (r.group_days, reported(&r.corrupt)))
        .map_err(|e| e.to_string());
    // The plan counts the two rows as of no version (work: the rewrite moves them to quarantine).
    let planned = migrate::plan(&dir.join("perfy.db"))
        .map(|p| {
            let unread = |blob| p.blobs.get(&(blob, None)).copied();
            (p.to_rewrite(), unread(Blob::Ticks), unread(Blob::Chunk))
        })
        .map_err(|e| e.to_string());
    let (mut cursor, mut report) = (Cursor::START, migrate::Report::default());
    let migrated = migrate::rewrite_pass(&conn, &mut cursor, Budget::UNLIMITED, &mut report)
        .map(|done| (done, report.quarantined.clone()))
        .map_err(|e| e.to_string());
    let quarantined: Vec<(String, String, i64)> = conn
        .prepare("SELECT origin, reason, length(data) FROM quarantine ORDER BY id")
        .expect("prepare")
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
        .expect("query")
        .collect::<Result<_, _>>()
        .expect("rows");
    let after = (read(&conn, s0), read(&conn, s1));
    let ticks_cap = "ticks blob size in bytes exceeds the limit of 8478744";
    let chunk_cap = "chunk blob size in bytes exceeds the limit of 10706972";
    assert_eq!(
        (
            limit,
            reads,
            undecodable,
            compacted,
            planned,
            migrated,
            quarantined,
            after,
        ),
        (
            LIMIT,
            (
                Ok((
                    480,
                    vec![
                        (Origin::RawTicks, 0, ticks_cap.to_owned()),
                        (Origin::RawChunk, 24, chunk_cap.to_owned()),
                    ]
                )),
                Ok((720, vec![(Origin::RawTicks, 0, ticks_cap.to_owned())])),
            ),
            Ok(2),
            Ok((
                0,
                vec![
                    (Origin::RawTicks, 0, ticks_cap.to_owned()),
                    (Origin::RawChunk, 24, chunk_cap.to_owned()),
                ]
            )),
            Ok((2, Some(1), Some(1))),
            Ok((true, BTreeMap::from([(Blob::Chunk, 1), (Blob::Ticks, 1)]))),
            vec![
                ("raw_chunk".to_owned(), format!("migration: {chunk_cap}"), 0),
                ("raw_ticks".to_owned(), format!("migration: {ticks_cap}"), 0),
            ],
            (Ok((720, Vec::new())), Ok((720, Vec::new()))),
        )
    );
}

/// Three sealed 4 h blocks of the classifier's label series (00:00, 04:00 and 08:00, one second a minute); then the
/// ticks row of the first block and the `label.version` chunk of the second one byte longer than their caps.
fn oversized_label_store(dir: &TestDir) {
    use crate::testutil::{LABEL_GROUP, LabelGen, classifier_labels, register_labels, seal_labels};
    let (mut w, _) = fixture(dir.path(), StagePolicy::default());
    no_flush(&w);
    let defs = classifier_labels();
    let ids = register_labels(&mut w, LABEL_GROUP, &defs);
    let version = defs
        .iter()
        .position(|d| d.metric == "label.version")
        .map(|i| ids[i])
        .expect("version");
    seal_labels(
        w.connection(),
        LABEL_GROUP,
        (&ids, &defs),
        &mut LabelGen::new(518),
        (BASE, BASE + 12 * HOUR),
        |t| t % (60 * SECOND) == 0,
    );
    drop(w);
    let path = dir.join("perfy.db");
    oversize(
        &path,
        &format!(
            "UPDATE raw_ticks SET data = zeroblob(?1) WHERE sample_group = {} AND block_start = {BASE}",
            LABEL_GROUP.0
        ),
        ticks::MAX_BLOB + 1,
    );
    oversize(
        &path,
        &format!(
            "UPDATE raw_chunk SET data = zeroblob(?1) WHERE series = {} AND block_start = {}",
            version.0,
            BASE + 4 * HOUR
        ),
        chunk::MAX_BLOB + 1,
    );
}

/// Under a heap limit below both blobs, the reads of the label blocks refuse the two rows unread, as rows that do not
/// decode (`RelabelError::Corrupt`, with the cap as the reason), and read the third block: the relabel's block read
/// and its row reads, the identity of the refused version chunk (its row and length), and the label rollup of the
/// day, computed from the sealed rows (the two rows reported, the rest counted). A rewrite of the first block is stale
/// (its ticks row is not one a plan reads), and the kept record of the second, whose version chunk is refused, applies
/// with that identity: the block is no longer pending. Each of these reads failed for lack of memory when it read the
/// blobs whole.
#[test]
fn oversized_label_rows_are_refused_without_being_read() {
    use crate::relabel::{self, Applied, ChunkRead, Rewrite};
    const NAME: &str = "capped::read_tests::oversized_label_rows_are_refused_without_being_read";
    if !fresh::is_child(NAME) {
        return fresh::run(NAME);
    }
    let dir = TestDir::new("capped-labels");
    oversized_label_store(&dir);
    let conn = db::open(&dir.join("perfy.db"), Access::ReadWrite).expect("open");
    let limit = heap_limit(&conn, LIMIT);
    let labels = relabel::label_series(&conn)
        .expect("labels")
        .expect("label series");
    let text = |e: relabel::RelabelError| e.to_string();
    let blocks: Vec<Result<Option<usize>, String>> = [BASE, BASE + 4 * HOUR, BASE + 8 * HOUR]
        .into_iter()
        .map(|start| {
            relabel::read_label_block(&conn, &labels, ts(start))
                .map(|b| b.map(|b| b.ticks.len()))
                .map_err(text)
        })
        .collect();
    let rows = (
        relabel::ticks_row(&conn, labels.group, ts(BASE))
            .map(|r| r.map(|(_, n)| n))
            .map_err(text),
        relabel::label_chunk(&conn, labels.version, ts(BASE + 4 * HOUR))
            .map(|c| c.is_some())
            .map_err(text),
        relabel::ticks_row(&conn, labels.group, ts(BASE + 4 * HOUR))
            .map(|r| r.map(|(_, n)| n))
            .map_err(text),
    );
    let version_read =
        relabel::chunk_read(&conn, labels.version, ts(BASE + 4 * HOUR)).expect("version chunk");
    let identity = match &version_read {
        ChunkRead::Refused { bytes, reason, .. } => Some((*bytes, reason.to_string())),
        _ => None,
    };
    let rollup = label_rollup::load(&conn, None, Level::L1, ts(BASE), ts(BASE + DAY))
        .map(|r| {
            let seconds: u32 = r
                .days
                .iter()
                .flat_map(|d| d.buckets.iter().map(|b| b.seconds))
                .sum();
            (seconds, reported(&r.corrupt))
        })
        .map_err(|e| e.to_string());
    let (second_ticks, _) = relabel::ticks_row(&conn, labels.group, ts(BASE + 4 * HOUR))
        .expect("ticks")
        .expect("row");
    let pending = |conn: &Connection| -> Vec<i64> {
        relabel::pending_blocks(conn, &labels, 99)
            .expect("pending")
            .iter()
            .map(|b| (b.start.micros() - BASE) / HOUR)
            .collect()
    };
    let before = pending(&conn);
    let mut w = crate::writer::Writer::resume(conn, StagePolicy::default()).expect("resume");
    crate::testutil::no_flush(&w);
    let stale = w
        .relabel_block(&Rewrite::new(labels.group, ts(BASE), Vec::new(), 99))
        .map_err(|e| e.to_string());
    let kept = Rewrite {
        kept_for: Some(99),
        labels_read: Some((labels.version, version_read)),
        ..Rewrite::new(labels.group, ts(BASE + 4 * HOUR), second_ticks, 99)
    };
    let recorded = w
        .relabel_block(&kept)
        .map(|a| matches!(a, Applied::Done { .. }))
        .map_err(|e| e.to_string());
    let after = pending(w.connection());
    let ticks_cap = "ticks blob size in bytes exceeds the limit of 8478744";
    let chunk_cap = "chunk blob size in bytes exceeds the limit of 10706972";
    let seconds = |blocks: u32| blocks * 240;
    assert_eq!(
        (
            limit,
            blocks,
            rows,
            identity,
            rollup,
            (stale, recorded),
            (before, after)
        ),
        (
            LIMIT,
            vec![
                Err(format!("corrupt label block: {ticks_cap}")),
                Err(format!("corrupt label block: {chunk_cap}")),
                Ok(Some(240)),
            ],
            (
                Err(format!("corrupt label block: {ticks_cap}")),
                Err(format!("corrupt label block: {chunk_cap}")),
                Ok(Some(240))
            ),
            Some((
                Some(i64::try_from(chunk::MAX_BLOB + 1).expect("length")),
                chunk_cap.to_owned()
            )),
            Ok((
                seconds(2),
                vec![
                    (Origin::RawTicks, 0, ticks_cap.to_owned()),
                    (Origin::RawChunk, 4, chunk_cap.to_owned()),
                ]
            )),
            (Ok(Applied::Stale), Ok(true)),
            (vec![8, 4, 0], vec![8, 0]),
        )
    );
}

/// Below the small kinds' oversized blobs of [`oversized_small_rows_are_refused_without_being_read`].
const SMALL_LIMIT: i64 = 2 * 1024 * 1024;
/// Longer than every small kind's cap (the label rollup of L2 has the largest: 2 121 542 bytes) and the limit.
const SMALL_OVERSIZED: usize = 2_200_000;

/// The days of `days` (µs) in days from `BASE`.
fn day_numbers(days: impl IntoIterator<Item = i64>) -> Vec<i64> {
    days.into_iter().map(|t| (t - BASE) / DAY).collect()
}

/// L1 rollups of the first series on three days; histogram edges on the metrics of the second and third series; the
/// stored L2 label rollups of two days, before the `label_rollup` mark; two episodes and two sessions. Then the
/// second day's rollup, the second series' edges, the second day's label rollup, the second episode's top images and
/// the second session's summary hold [`SMALL_OVERSIZED`] bytes. Returns the three series.
fn oversized_small_store(dir: &TestDir) -> [SeriesId; 3] {
    let (w, series) = fixture(dir.path(), StagePolicy::default());
    no_flush(&w);
    let ids = series[&G1].clone();
    let conn = w.connection();
    let resolution = Resolution::new(1.0).expect("lsb");
    for d in 0..3 {
        let day = BASE + d * DAY;
        let samples: Vec<_> = (0..10).map(|i| (ts(day + i * 60 * SECOND), i)).collect();
        let r = rollup::compute(
            Level::L1,
            ts(day),
            &samples,
            resolution,
            &RollupParams::default(),
        );
        rollup::store(conn, ids[0], ts(day), &r).expect("rollup");
    }
    let params = RollupParams {
        hot_threshold: Some(1.0),
        edges: vec![1.0, 2.0],
    };
    for metric in ["g1.s1", "g1.s2"] {
        crate::catalogue::set_rollup_params(conn, metric, &params).expect("edges");
    }
    for d in 0..2 {
        let r = LabelRollup {
            level: Level::L2,
            day: ts(BASE + d * DAY),
            resources: Vec::new(),
            buckets: vec![LabelBucket {
                index: 0,
                seconds: 1,
                ..LabelBucket::default()
            }],
            overlaps_counted: true,
        };
        conn.execute(
            "INSERT INTO label_rollup (level, day, data) VALUES (3600, ?1, ?2)",
            (BASE + d * DAY, label_rollup::encode(&r)),
        )
        .expect("label rollup");
    }
    crate::jobs::set_mark(conn, LABEL_ROLLUP_KEY, ts(BASE + 2 * DAY)).expect("mark");
    for h in 0..2 {
        labels::insert_episode(conn, &episode(h * 3600, 600)).expect("episode");
        labels::insert_session(conn, &session(h * 3600, 600)).expect("session");
    }
    drop(w);
    let path = dir.join("perfy.db");
    for update in [
        format!(
            "UPDATE rollup SET data = zeroblob(?1) WHERE day = {}",
            BASE + DAY
        ),
        "UPDATE metric SET histogram_edges = zeroblob(?1) WHERE name = 'g1.s1'".to_owned(),
        format!(
            "UPDATE label_rollup SET data = zeroblob(?1) WHERE day = {}",
            BASE + DAY
        ),
        "UPDATE episode SET top = zeroblob(?1) WHERE id = 2".to_owned(),
        "UPDATE workload_session SET summary = zeroblob(?1) WHERE id = 2".to_owned(),
    ] {
        oversize(&path, &update, SMALL_OVERSIZED);
    }
    [ids[0], ids[1], ids[2]]
}

/// Under a heap limit below the oversized blobs, each read of the small kinds refuses its row unread and answers the
/// others: the rollups (the second day reported with the cap as its reason), the rollup parameters (the second
/// series' edges ignored, as edges that do not decode; the third series' read), the stored label rollups (the second
/// day reported, and computed from raw data: none), the episodes, sessions and longest sessions (the second row
/// reported). The blob rewrite of the migration moves the rollup to quarantine without copying its blob and leaves the
/// summary in place (it has no quarantine origin). Each of these reads failed for lack of memory when it read the
/// blob whole.
#[test]
fn oversized_small_rows_are_refused_without_being_read() {
    const NAME: &str = "capped::read_tests::oversized_small_rows_are_refused_without_being_read";
    if !fresh::is_child(NAME) {
        return fresh::run(NAME);
    }
    let dir = TestDir::new("capped-small");
    let [s0, s1, s2] = oversized_small_store(&dir);
    let conn = db::open(&dir.join("perfy.db"), Access::ReadWrite).expect("open");
    // The writer's page cache (2 000 KiB) is about the limit: the reads take what a reader's would.
    conn.pragma_update(None, "cache_size", -512).expect("cache");
    let limit = heap_limit(&conn, SMALL_LIMIT);
    let text = |e: rusqlite::Error| e.to_string();
    let rollups = rollup::load(&conn, s0, Level::L1, ts(BASE), ts(BASE + 3 * DAY))
        .map(|r| {
            let days = day_numbers(r.days.iter().map(|(d, _)| d.micros()));
            (days, reported(&r.corrupt))
        })
        .map_err(text);
    let params = |s| {
        rollup::series_params(&conn, s)
            .map(|p| p.map(|(_, p)| (p.hot_threshold, p.edges)))
            .map_err(text)
    };
    let params = (params(s1), params(s2));
    let label_rollups = label_rollup::load(&conn, None, Level::L2, ts(BASE), ts(BASE + 2 * DAY))
        .map(|r| {
            (
                day_numbers(r.days.iter().map(|d| d.day.micros())),
                day_numbers(r.corrupt_days.iter().map(|d| d.micros())),
            )
        })
        .map_err(|e| e.to_string());
    let (from, to) = (ts(BASE), ts(BASE + DAY));
    let episodes = labels::episodes(&conn, from, to)
        .map(|r| (r.rows.len(), r.corrupt))
        .map_err(text);
    let sessions = labels::sessions(&conn, from, to)
        .map(|r| (r.rows.len(), r.corrupt))
        .map_err(text);
    let longest = labels::longest_sessions(&conn, from, to, &[3], 10)
        .map(|r| (r.read.rows.len(), r.read.corrupt, r.total))
        .map_err(text);
    let (mut cursor, mut report) = (Cursor::START, migrate::Report::default());
    let migrated = migrate::rewrite_pass(&conn, &mut cursor, Budget::UNLIMITED, &mut report)
        .map(|done| (done, report.quarantined.clone(), report.skipped.clone()))
        .map_err(|e| e.to_string());
    let quarantined: Vec<(String, String, i64)> = conn
        .prepare("SELECT origin, reason, length(data) FROM quarantine ORDER BY id")
        .expect("prepare")
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
        .expect("query")
        .collect::<Result<_, _>>()
        .expect("rows");
    let rollup_cap = "rollup blob size in bytes exceeds the limit of 81674";
    assert_eq!(
        (
            limit,
            rollups,
            params,
            label_rollups,
            (episodes, sessions, longest),
            migrated,
            quarantined
        ),
        (
            SMALL_LIMIT,
            Ok((
                vec![0, 2],
                vec![(Origin::Rollup, 24, rollup_cap.to_owned())]
            )),
            (
                Ok(Some((None, Vec::new()))),
                Ok(Some((Some(1.0), vec![1.0, 2.0])))
            ),
            Ok((vec![0], vec![1])),
            (Ok((1, vec![2])), Ok((1, vec![2])), Ok((1, vec![2], 2))),
            Ok((
                true,
                BTreeMap::from([(Blob::Rollup, 1)]),
                BTreeMap::from([(Blob::SessionSummary, vec![2])])
            )),
            vec![("rollup".to_owned(), format!("migration: {rollup_cap}"), 0)],
        )
    );
}
