//! Item 543 (BC-3496): the sealed reads hold the rows of one block at a time, not every row of their range. The tests
//! of the reads damage every chunk of a day of six sealed 4 h blocks into a blob far below its size cap and far above
//! the rest of the rows (a damaged or tampered store; the caps of item 518 bound each blob, not a read), read the day,
//! and compare the most bytes of rows the read held at once ([`crate::capped::held`]) with one block's: the reads held
//! the six blocks' rows at once before. The compaction's test reads a day of six valid blocks.

use crate::capped::held;
use crate::chunk::ChunkSample;
use crate::compact::compact_days;
use crate::label_rollup::{self, LabelRead};
use crate::open_block::Columns;
use crate::quarantine::Origin;
use crate::reader::read_series;
use crate::rollup::Level;
use crate::seal::{BLOCK_4H_US, encode_block, insert_block};
use crate::sealed_label_days::{MAX_BYTES, SealedLabelDays};
use crate::testutil::{
    BASE, DAY, LABEL_GROUP, LabelGen, SECOND, classifier_labels, fixture, no_flush,
    register_labels, seal_labels, ts,
};
use crate::writer::{StagePolicy, Writer};
use perfy_model::frame::{GroupId, SampleFlags};
use perfy_model::identity::SeriesId;
use perfy_testkit::TestDir;
use rusqlite::Connection;

/// The size of each damaged chunk.
const DAMAGED: usize = 256 << 10;

/// Replaces the data of every chunk row that `filter` selects with `DAMAGED` zero bytes; returns the rows changed.
fn damage(conn: &Connection, filter: &str) -> usize {
    conn.execute(
        &format!("UPDATE raw_chunk SET data = zeroblob(?1) WHERE {filter}"),
        [i64::try_from(DAMAGED).expect("size")],
    )
    .expect("damage")
}

/// The longest ticks row of the store.
fn longest_ticks(conn: &Connection) -> usize {
    let bytes: i64 = conn
        .query_row("SELECT max(length(data)) FROM raw_ticks", [], |r| r.get(0))
        .expect("ticks");
    usize::try_from(bytes).expect("length")
}

/// Six sealed 4 h blocks of group 1 over the day from `BASE`, one tick a minute (every ticks row of the same length);
/// returns the writer and the group's series.
fn six_blocks(dir: &TestDir) -> (Writer, Vec<SeriesId>) {
    let (w, series) = fixture(dir.path(), StagePolicy::default());
    no_flush(&w);
    let g1 = GroupId(1);
    let ids = series[&g1].clone();
    for start in (0..6).map(|b| BASE + b * BLOCK_4H_US) {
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
        let block = encode_block(g1, ts(start), &ticks, &columns).expect("block");
        insert_block(w.connection(), &block).expect("insert");
    }
    (w, ids)
}

/// The raw reader decodes each block as it fetches it: over a day of six blocks whose chunks of the series read are
/// damaged, it holds one ticks row and one chunk at most, and reports the six chunks.
#[test]
fn the_raw_read_holds_one_block_of_rows_at_a_time() {
    let dir = TestDir::new("sealed-read-memory-raw");
    let (w, ids) = six_blocks(&dir);
    assert_eq!(damage(w.connection(), &format!("series = {}", ids[0].0)), 6);
    let ticks = longest_ticks(w.connection());
    held::reset();
    let read = read_series(w.connection(), None, ids[0], ts(BASE), ts(BASE + DAY)).expect("read");
    let peak = held::peak();
    assert_eq!(read.corrupt.len(), 6, "the six damaged chunks are reported");
    assert_eq!(
        peak,
        DAMAGED + ticks,
        "one block's rows at a time, not the six blocks' {} bytes",
        6 * (DAMAGED + ticks)
    );
}

/// The compaction of a group-day decodes each ticks row as it reads it: over the six blocks of a day, it holds one
/// ticks row at a time, and compacts the day.
#[test]
fn the_compaction_holds_one_ticks_row_at_a_time() {
    let dir = TestDir::new("sealed-read-memory-compact");
    let (w, _) = six_blocks(&dir);
    let ticks = longest_ticks(w.connection());
    held::reset();
    let report = compact_days(w.connection(), ts(BASE + 2 * DAY), ts(BASE)).expect("compact");
    let peak = held::peak();
    assert_eq!(report.group_days, 1, "{report:?}");
    assert_eq!(
        peak,
        ticks,
        "one ticks row at a time, not the six rows' {} bytes",
        6 * ticks
    );
}

/// A day of six sealed blocks of the classifier's labels (one second a minute) whose chunks of every label series are
/// damaged; returns the store's connection.
fn damaged_label_day(dir: &TestDir) -> Connection {
    let (mut w, _) = fixture(dir.path(), StagePolicy::default());
    no_flush(&w);
    let defs = classifier_labels();
    let ids = register_labels(&mut w, LABEL_GROUP, &defs);
    seal_labels(
        w.connection(),
        LABEL_GROUP,
        (&ids, &defs),
        &mut LabelGen::new(543),
        (BASE, BASE + DAY),
        |t| t % (60 * SECOND) == 0,
    );
    let rows = damage(
        w.connection(),
        &format!(
            "series IN (SELECT id FROM series WHERE sample_group = {})",
            LABEL_GROUP.0
        ),
    );
    assert!(rows > 6, "{rows}");
    drop(w);
    crate::db::open(&dir.join("perfy.db"), crate::db::Access::ReadWrite).expect("open")
}

/// The day's label rollup read from raw data, with the peak of the bytes of rows held.
fn label_read(conn: &Connection, kept: Option<&SealedLabelDays>) -> (LabelRead, usize) {
    held::reset();
    let read = label_rollup::load_in(conn, None, kept, Level::L1, (ts(BASE), ts(BASE + DAY)))
        .expect("load");
    (read, held::peak())
}

/// The label rollups of a day computed from raw data decode each row as they read it: over a day of six blocks whose
/// input chunks are damaged, the read holds one chunk at most (the ticks rows are shorter), and reports every damaged
/// input chunk.
#[test]
fn the_label_rollup_read_holds_one_row_at_a_time() {
    let dir = TestDir::new("sealed-read-memory-labels");
    let conn = damaged_label_day(&dir);
    assert!(longest_ticks(&conn) < DAMAGED);
    let (read, peak) = label_read(&conn, None);
    assert!(
        read.corrupt.len() > 6 && read.corrupt.iter().all(|r| r.origin == Origin::RawChunk),
        "{:?}",
        read.corrupt.len()
    );
    assert_eq!(
        peak,
        DAMAGED,
        "one chunk at a time, not the {} damaged chunks",
        read.corrupt.len()
    );
}

/// With the readers' kept days, the read also keeps a copy of the rows it computes from (to keep its result), at most
/// [`MAX_BYTES`] of them: over the damaged day it holds at most that bound and the row it decodes.
#[test]
fn the_kept_label_rollup_read_holds_at_most_the_kept_bound_and_one_row() {
    let dir = TestDir::new("sealed-read-memory-labels-kept");
    let conn = damaged_label_day(&dir);
    let kept = SealedLabelDays::default();
    let (read, peak) = label_read(&conn, Some(&kept));
    assert!(read.corrupt.len() > 6, "{:?}", read.corrupt.len());
    assert!(
        peak <= MAX_BYTES + DAMAGED,
        "{peak} bytes held, above the kept bound and one row (the {} damaged chunks take {} bytes)",
        read.corrupt.len(),
        read.corrupt.len() * DAMAGED
    );
}

/// A valid day of six sealed blocks of the classifier's labels (one second a minute); returns the store's connection.
fn label_day(dir: &TestDir) -> Connection {
    let (mut w, _) = fixture(dir.path(), StagePolicy::default());
    no_flush(&w);
    let defs = classifier_labels();
    let ids = register_labels(&mut w, LABEL_GROUP, &defs);
    seal_labels(
        w.connection(),
        LABEL_GROUP,
        (&ids, &defs),
        &mut LabelGen::new(543),
        (BASE, BASE + DAY),
        |t| t % (60 * SECOND) == 0,
    );
    drop(w);
    crate::db::open(&dir.join("perfy.db"), crate::db::Access::ReadWrite).expect("open")
}

/// The longest ticks or chunk row of the store.
fn longest_row(conn: &Connection) -> usize {
    let sql = "SELECT max((SELECT max(length(data)) FROM raw_ticks), (SELECT max(length(data)) FROM raw_chunk))";
    let bytes: i64 = conn.query_row(sql, [], |r| r.get(0)).expect("rows");
    usize::try_from(bytes).expect("length")
}

/// A read answered from the readers' kept days compares the kept rows with the snapshot's one row at a time
/// (`label_rollup::rows_unchanged`): it holds one row at most, not the day's rows.
#[test]
fn the_kept_label_rollup_hit_holds_one_row_at_a_time() {
    let dir = TestDir::new("sealed-read-memory-labels-hit");
    let conn = label_day(&dir);
    let kept = SealedLabelDays::default();
    let _ = label_read(&conn, Some(&kept));
    let (read, peak) = label_read(&conn, Some(&kept));
    assert!(read.corrupt.is_empty(), "{:?}", read.corrupt);
    assert_eq!(
        kept.stats().hits,
        1,
        "the second read is answered from the kept day"
    );
    assert_eq!(peak, longest_row(&conn), "one row at a time");
}
